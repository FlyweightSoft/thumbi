//! Cloud Firestore over its REST API: database ids are schemas, root
//! collections are tables. A "table" is a path, so the grid can open
//! anything in the tree:
//!
//! - `users`, `users/ada/orders`: a collection (one row per document);
//! - `**/orders`: a collection group (every collection with that id);
//! - `users/ada#`: a document's fields (one row per field);
//! - `users/ada#address`, `users/ada#items.0`: a map or an array inside it.
//!
//! Values travel as Firestore's own typed JSON (`{"integerValue": "3"}`),
//! called *wire* values here; the grid gets plain JSON made from them.
//! The editor runs SDK-style calls
//! (`db.collection("users").where("age", ">=", 30).limit(10)`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Map, Value, json};

use super::{Db, Driver, Fut, GridOp, WindowReq};
use crate::db::{
    self, DbResult, FilterTerm, FirestoreAuth, GridColumnMeta, ObjectTree, SavedConnection, Stmt,
    WhereClause,
};
use crate::engine::Engine;
use crate::filter::FilterOp;
use crate::objects::{ObjKind, Script};

/// Documents read to infer a collection's columns.
const SAMPLE: i64 = 100;
/// Documents asked for per request when more are wanted.
const PAGE: i64 = 2000;
/// The id column of a collection, and of a collection group (whose ids
/// repeat, so the whole path is the key).
pub const ID_COL: &str = "Document ID";
pub const PATH_COL: &str = "Document Path";
/// Columns of a field table (a document or a map) and of an array.
pub const FIELD_COL: &str = "Field";
pub const TYPE_COL: &str = "Type";
pub const VALUE_COL: &str = "Value";
pub const INDEX_COL: &str = "#";
/// Every Firestore type, as the `Type` column offers them.
pub const TYPES: [&str; 11] = [
    "string",
    "integer",
    "double",
    "boolean",
    "timestamp",
    "map",
    "array",
    "reference",
    "geopoint",
    "bytes",
    "null",
];

const SCOPE: &str = "https://www.googleapis.com/auth/datastore";
const GOOGLE_API: &str = "https://firestore.googleapis.com/v1";

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// ---- Paths ---------------------------------------------------------------

/// What a table name points at.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Documents of `parent/id` (`parent`: a document path, empty at the
    /// root), or of every collection called `id` below `parent` (`group`).
    Collection {
        parent: String,
        id: String,
        group: bool,
    },
    /// The value at `path` inside document `doc` (empty: all its fields).
    Fields { doc: String, path: Vec<String> },
}

/// A document path as it appears in a table name (`#` and `%` escaped).
fn esc_doc(path: &str) -> String {
    path.replace('%', "%25").replace('#', "%23")
}

fn unesc_doc(path: &str) -> String {
    path.replace("%23", "#").replace("%25", "%")
}

/// `a.b` field path segments; a segment holding `.` or a backtick is
/// written in backticks (`` `a.b` ``, a backtick doubled).
fn split_field_path(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        match c {
            '`' => {
                any = true;
                while let Some(q) = chars.next() {
                    if q == '`' {
                        if chars.peek() == Some(&'`') {
                            chars.next();
                            cur.push('`');
                        } else {
                            break;
                        }
                    } else {
                        cur.push(q);
                    }
                }
            }
            '.' => {
                out.push(std::mem::take(&mut cur));
                any = false;
            }
            c => {
                any = true;
                cur.push(c);
            }
        }
    }
    if any || !cur.is_empty() || !out.is_empty() {
        out.push(cur);
    }
    out
}

fn join_field_path(segs: &[String]) -> String {
    segs.iter()
        .map(|s| {
            if s.is_empty() || s.contains('.') || s.contains('`') {
                format!("`{}`", s.replace('`', "``"))
            } else {
                s.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

pub fn parse_target(table: &str) -> DbResult<Target> {
    let table = table.trim().trim_matches('/');
    if let Some((doc, path)) = table.split_once('#') {
        let doc = unesc_doc(doc);
        if doc.is_empty() || !doc.split('/').count().is_multiple_of(2) {
            return Err(format!("“{doc}” is not a document path"));
        }
        return Ok(Target::Fields {
            doc,
            path: split_field_path(path),
        });
    }
    let table = unesc_doc(table);
    if let Some(id) = table.strip_prefix("**/") {
        if id.is_empty() || id.contains('/') {
            return Err("a collection group is **/collectionId".into());
        }
        return Ok(Target::Collection {
            parent: String::new(),
            id: id.to_string(),
            group: true,
        });
    }
    let parts: Vec<&str> = table.split('/').collect();
    if table.is_empty() || parts.len().is_multiple_of(2) || parts.iter().any(|p| p.is_empty()) {
        return Err(format!(
            "“{table}” is not a collection path (collection/document/collection…)"
        ));
    }
    Ok(Target::Collection {
        parent: parts[..parts.len() - 1].join("/"),
        id: parts[parts.len() - 1].to_string(),
        group: false,
    })
}

/// A table name as a tab title: the last two steps of its path, in words
/// (`ada › address`, `orders (all)`), not the name's own grammar.
pub fn tab_title(table: &str) -> String {
    match parse_target(table) {
        Ok(Target::Collection {
            id, group: true, ..
        }) => format!("{id} (all)"),
        Ok(Target::Collection { parent, id, .. }) => match parent.rsplit('/').next() {
            Some(doc) if !doc.is_empty() => format!("{doc} › {id}"),
            _ => id,
        },
        Ok(Target::Fields { doc, path }) => {
            let id = doc.rsplit('/').next().unwrap_or(&doc).to_string();
            match path.last() {
                Some(last) => format!("{id} › {last}"),
                None => id,
            }
        }
        Err(_) => table.to_string(),
    }
}

/// The table showing document `doc`'s fields, or the value at `path` in it.
pub fn fields_table(doc: &str, path: &[String]) -> String {
    format!("{}#{}", esc_doc(doc), join_field_path(path))
}

/// Subcollection `id` of document `doc` as a table.
pub fn subcollection_table(doc: &str, id: &str) -> String {
    esc_doc(&format!("{doc}/{id}"))
}

/// The document a grid row stands for (collections and groups only).
pub fn row_document(table: &str, columns: &[String], row: &[Value]) -> Option<String> {
    let cell = |name: &str| {
        let ix = columns.iter().position(|c| c == name)?;
        row.get(ix)?.as_str().map(str::to_string)
    };
    match parse_target(table).ok()? {
        Target::Collection { group: true, .. } => cell(PATH_COL),
        Target::Collection { parent, id, .. } => {
            let doc = cell(ID_COL)?;
            Some(if parent.is_empty() {
                format!("{id}/{doc}")
            } else {
                format!("{parent}/{id}/{doc}")
            })
        }
        Target::Fields { doc, path } if path.is_empty() => Some(doc),
        Target::Fields { .. } => None,
    }
}

/// Where a double-click on a cell leads: the table of the document, map or
/// array behind it. `None`: a plain value (edit it in place).
pub fn drill(table: &str, columns: &[String], row: &[Value], col: usize) -> Option<String> {
    let name = columns.get(col)?;
    let nested = |v: &Value| matches!(v, Value::Object(_) | Value::Array(_));
    let cell = |n: &str| columns.iter().position(|c| c == n).and_then(|i| row.get(i));
    match parse_target(table).ok()? {
        Target::Collection { .. } => {
            let doc = row_document(table, columns, row)?;
            if name == ID_COL || name == PATH_COL {
                Some(fields_table(&doc, &[]))
            } else if nested(row.get(col)?) {
                Some(fields_table(&doc, std::slice::from_ref(name)))
            } else {
                None
            }
        }
        Target::Fields { doc, mut path } => {
            if columns.iter().any(|c| c == FIELD_COL) {
                // A map: one row per field.
                if !nested(cell(VALUE_COL)?) {
                    return None;
                }
                path.push(cell(FIELD_COL)?.as_str()?.to_string());
            } else {
                // An array: one row per element.
                path.push(cell(INDEX_COL)?.to_string());
                if name == INDEX_COL || name == TYPE_COL {
                    if !nested(cell(VALUE_COL).unwrap_or(&Value::Null))
                        && columns.iter().any(|c| c == VALUE_COL)
                    {
                        return None;
                    }
                } else if name == VALUE_COL {
                    if !nested(row.get(col)?) {
                        return None;
                    }
                } else {
                    if !nested(row.get(col)?) {
                        return None;
                    }
                    path.push(name.clone());
                }
            }
            Some(fields_table(&doc, &path))
        }
    }
}

/// What a cell's menu can open: (label, table).
pub fn cell_targets(
    table: &str,
    columns: &[String],
    row: &[Value],
    col: usize,
    column_type: &str,
) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let doc = row_document(table, columns, row);
    let is_id = columns
        .get(col)
        .is_some_and(|c| c == ID_COL || c == PATH_COL);
    if let (Some(doc), Ok(Target::Collection { .. })) = (&doc, parse_target(table)) {
        out.push(("Open Document", fields_table(doc, &[])));
    }
    if !is_id && let Some(to) = drill(table, columns, row, col) {
        out.push(("Open as Table", to));
    }
    // A reference: by the column's type, or the row's Type cell.
    let row_type = columns
        .iter()
        .position(|c| c == TYPE_COL)
        .and_then(|i| row.get(i))
        .and_then(Value::as_str);
    let is_value = columns.get(col).is_some_and(|c| c == VALUE_COL);
    let reference = column_type == "reference" || (is_value && row_type == Some("reference"));
    if reference
        && let Some(path) = row.get(col).and_then(Value::as_str)
        && path.split('/').count() % 2 == 0
    {
        out.push(("Open Referenced Document", fields_table(path, &[])));
    }
    out
}

/// The steps from the root to `table`, each with the table it opens
/// (`None`: this one). Collection, document, collection, … then fields.
pub fn crumbs(table: &str) -> Vec<(String, Option<String>)> {
    let Ok(target) = parse_target(table) else {
        return vec![(table.to_string(), None)];
    };
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let walk = |path: &str, out: &mut Vec<(String, Option<String>)>| {
        let mut so_far = String::new();
        for (i, seg) in path.split('/').filter(|s| !s.is_empty()).enumerate() {
            if !so_far.is_empty() {
                so_far.push('/');
            }
            so_far.push_str(seg);
            let opens = if i % 2 == 0 {
                esc_doc(&so_far)
            } else {
                fields_table(&so_far, &[])
            };
            out.push((seg.to_string(), Some(opens)));
        }
    };
    match target {
        Target::Collection {
            id, group: true, ..
        } => {
            out.push((format!("{id} (all collections)"), None));
            return out;
        }
        Target::Collection { parent, id, .. } => {
            walk(&parent, &mut out);
            out.push((id, None));
        }
        Target::Fields { doc, path } => {
            walk(&doc, &mut out);
            for i in 0..path.len() {
                out.push((path[i].clone(), Some(fields_table(&doc, &path[..=i]))));
            }
        }
    }
    if let Some(last) = out.last_mut() {
        last.1 = None;
    }
    out
}

/// One URL path segment.
fn url_seg(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn url_path(path: &str) -> String {
    path.split('/').map(url_seg).collect::<Vec<_>>().join("/")
}

/// A field name as a query / mask field path (backticks unless plain).
fn mask_seg(name: &str) -> String {
    let plain = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    if plain {
        name.to_string()
    } else {
        format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`"))
    }
}

// ---- Wire values ---------------------------------------------------------

pub fn type_name(w: &Value) -> &'static str {
    let Some((k, _)) = w.as_object().and_then(|o| o.iter().next()) else {
        return "null";
    };
    match k.as_str() {
        "stringValue" => "string",
        "integerValue" => "integer",
        "doubleValue" => "double",
        "booleanValue" => "boolean",
        "timestampValue" => "timestamp",
        "mapValue" => "map",
        "arrayValue" => "array",
        "referenceValue" => "reference",
        "geoPointValue" => "geopoint",
        "bytesValue" => "bytes",
        _ => "null",
    }
}

/// A reference as a path below the database (`users/ada`).
pub fn short_ref(full: &str) -> &str {
    full.split_once("/documents/").map_or(full, |(_, p)| p)
}

fn empty_map() -> Value {
    json!({"mapValue": {"fields": {}}})
}

/// The elements of an array value.
fn elements(w: &Value) -> &[Value] {
    w.pointer("/arrayValue/values")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The fields of a map value.
fn map_fields(w: &Value) -> Option<&Map<String, Value>> {
    w.pointer("/mapValue/fields").and_then(Value::as_object)
}

/// A wire value as the grid's JSON: timestamps as RFC 3339, references as
/// paths, bytes as `\x…`, geopoints as `{latitude, longitude}`.
pub fn display(w: &Value) -> Value {
    let Some((k, v)) = w.as_object().and_then(|o| o.iter().next()) else {
        return Value::Null;
    };
    match k.as_str() {
        "integerValue" => v
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .map(Value::from)
            .unwrap_or_else(|| v.clone()),
        "doubleValue" | "booleanValue" | "stringValue" | "timestampValue" => v.clone(),
        "referenceValue" => Value::String(short_ref(v.as_str().unwrap_or("")).to_string()),
        "bytesValue" => {
            let raw = base64::engine::general_purpose::STANDARD
                .decode(v.as_str().unwrap_or(""))
                .unwrap_or_default();
            super::hex(&raw)
        }
        "geoPointValue" => json!({
            "latitude": v.get("latitude").and_then(Value::as_f64).unwrap_or(0.0),
            "longitude": v.get("longitude").and_then(Value::as_f64).unwrap_or(0.0),
        }),
        "arrayValue" => Value::Array(elements(w).iter().map(display).collect()),
        "mapValue" => Value::Object(
            map_fields(w)
                .map(|f| f.iter().map(|(k, v)| (k.clone(), display(v))).collect())
                .unwrap_or_default(),
        ),
        _ => Value::Null,
    }
}

fn parse_time(t: &str) -> Option<String> {
    let t = t.trim();
    let fmt =
        |d: chrono::DateTime<chrono::Utc>| d.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(t) {
        return Some(fmt(d.with_timezone(&chrono::Utc)));
    }
    for f in ["%Y-%m-%d %H:%M:%S%.f%#z", "%Y-%m-%d %H:%M:%S%.f%:z"] {
        if let Ok(d) = chrono::DateTime::parse_from_str(t, f) {
            return Some(fmt(d.with_timezone(&chrono::Utc)));
        }
    }
    for f in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(d) = chrono::NaiveDateTime::parse_from_str(t, f) {
            return Some(fmt(d.and_utc()));
        }
    }
    chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
        .ok()
        .map(|d| fmt(d.and_hms_opt(0, 0, 0).unwrap().and_utc()))
}

fn bytes_wire(t: &str) -> DbResult<Value> {
    let t = t.trim();
    let raw = if let Some(h) = t.strip_prefix("\\x") {
        hex::decode(h).map_err(|_| "bytes: expected \\x followed by hex digits".to_string())?
    } else {
        base64::engine::general_purpose::STANDARD
            .decode(t)
            .map_err(|_| "bytes: expected \\x… hex or base64".to_string())?
    };
    Ok(json!({"bytesValue": base64::engine::general_purpose::STANDARD.encode(raw)}))
}

fn geo_wire(lat: f64, lng: f64) -> DbResult<Value> {
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lng) {
        return Err("geopoint: latitude is -90…90 and longitude -180…180".into());
    }
    Ok(json!({"geoPointValue": {"latitude": lat, "longitude": lng}}))
}

fn double_wire(f: f64) -> Value {
    if f.is_nan() {
        json!({"doubleValue": "NaN"})
    } else if f.is_infinite() {
        json!({"doubleValue": if f > 0.0 { "Infinity" } else { "-Infinity" }})
    } else {
        json!({"doubleValue": f})
    }
}

/// Converters that need to know which database references live in.
#[derive(Clone)]
struct Scope {
    /// `projects/p/databases/d/documents`
    root: String,
}

impl Scope {
    fn reference(&self, t: &str) -> DbResult<Value> {
        let t = t.trim().trim_matches('/');
        let path = short_ref(t);
        if path.is_empty() || !path.split('/').count().is_multiple_of(2) {
            return Err(format!(
                "reference: “{t}” is not a document path (collection/document)"
            ));
        }
        Ok(json!({"referenceValue": format!("{}/{path}", self.root)}))
    }

    /// Plain JSON as a wire value. `hint`: the value being replaced, so a
    /// timestamp, reference, bytes or geopoint edited as JSON keeps its type.
    /// `{"$timestamp": …}`, `{"$ref": …}`, `{"$geo": [lat, lng]}` and
    /// `{"$bytes": …}` name a type outright.
    fn decode_json(&self, v: &Value, hint: Option<&Value>) -> DbResult<Value> {
        let hinted = hint.map(type_name).unwrap_or("");
        Ok(match v {
            Value::Null => json!({"nullValue": null}),
            Value::Bool(b) => json!({"booleanValue": b}),
            Value::Number(n) => match n.as_i64() {
                Some(i) if hinted == "double" => double_wire(i as f64),
                Some(i) => json!({"integerValue": i.to_string()}),
                None => double_wire(n.as_f64().unwrap_or(0.0)),
            },
            Value::String(s) => match hinted {
                "timestamp" => match parse_time(s) {
                    Some(t) => json!({"timestampValue": t}),
                    None => json!({"stringValue": s}),
                },
                "reference" => self
                    .reference(s)
                    .unwrap_or_else(|_| json!({"stringValue": s})),
                "bytes" if s.starts_with("\\x") => bytes_wire(s)?,
                _ => json!({"stringValue": s}),
            },
            Value::Array(a) => {
                let old = hint.map(elements).unwrap_or(&[]);
                let values = a
                    .iter()
                    .enumerate()
                    .map(|(i, x)| self.decode_json(x, old.get(i)))
                    .collect::<DbResult<Vec<_>>>()?;
                json!({"arrayValue": {"values": values}})
            }
            Value::Object(m) => {
                if m.len() == 1 {
                    let (k, x) = m.iter().next().unwrap();
                    match (k.as_str(), x) {
                        ("$timestamp", Value::String(s)) => {
                            let t = parse_time(s).ok_or(format!("bad timestamp {s}"))?;
                            return Ok(json!({"timestampValue": t}));
                        }
                        ("$ref", Value::String(s)) => return self.reference(s),
                        ("$bytes", Value::String(s)) => return bytes_wire(s),
                        ("$geo", Value::Array(a)) if a.len() == 2 => {
                            return geo_wire(
                                a[0].as_f64().ok_or("bad latitude")?,
                                a[1].as_f64().ok_or("bad longitude")?,
                            );
                        }
                        _ => {}
                    }
                }
                if hinted == "geopoint"
                    && m.len() == 2
                    && let (Some(lat), Some(lng)) = (
                        m.get("latitude").and_then(Value::as_f64),
                        m.get("longitude").and_then(Value::as_f64),
                    )
                {
                    return geo_wire(lat, lng);
                }
                let old = hint.and_then(map_fields);
                let mut fields = Map::new();
                for (k, x) in m {
                    fields.insert(k.clone(), self.decode_json(x, old.and_then(|o| o.get(k)))?);
                }
                json!({"mapValue": {"fields": fields}})
            }
        })
    }

    /// Text without a type to go by: JSON when it reads as JSON (a number,
    /// `true`, `null`, `{…}`, `[…]`, `"quoted"`), else a string.
    fn infer(&self, text: &str, hint: Option<&Value>) -> DbResult<Value> {
        match serde_json::from_str::<Value>(text.trim()) {
            Ok(v) => self.decode_json(&v, hint),
            Err(_) => Ok(json!({"stringValue": text})),
        }
    }

    /// Grid text as a value of Firestore type `ty` (`None`: null).
    fn typed(&self, text: Option<&str>, ty: &str, hint: Option<&Value>) -> DbResult<Value> {
        let Some(t) = text else {
            return Ok(json!({"nullValue": null}));
        };
        let tt = t.trim();
        Ok(match ty {
            "string" => json!({"stringValue": t}),
            "integer" => {
                let n: i64 = tt.parse().map_err(|_| format!("“{t}” is not an integer"))?;
                json!({"integerValue": n.to_string()})
            }
            "double" => double_wire(match tt {
                "NaN" => f64::NAN,
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ => tt.parse().map_err(|_| format!("“{t}” is not a number"))?,
            }),
            "boolean" => match tt.to_lowercase().as_str() {
                "true" | "t" | "1" | "yes" => json!({"booleanValue": true}),
                "false" | "f" | "0" | "no" => json!({"booleanValue": false}),
                _ => return Err(format!("“{t}” is not true or false")),
            },
            "timestamp" => json!({"timestampValue": parse_time(tt).ok_or(format!(
                "“{t}” is not a timestamp (2026-01-31 12:00:00 or RFC 3339)"
            ))?}),
            "reference" => self.reference(tt)?,
            "geopoint" => {
                if let Some((a, b)) = tt.split_once(',')
                    && let (Ok(lat), Ok(lng)) = (a.trim().parse(), b.trim().parse())
                {
                    geo_wire(lat, lng)?
                } else {
                    let v: Value = serde_json::from_str(tt)
                        .map_err(|_| "geopoint: type it as latitude, longitude".to_string())?;
                    let g = self.decode_json(&v, Some(&json!({"geoPointValue": {}})))?;
                    if type_name(&g) != "geopoint" {
                        return Err("geopoint: type it as latitude, longitude".into());
                    }
                    g
                }
            }
            "bytes" => bytes_wire(tt)?,
            "map" | "array" => {
                let v: Value = if tt.is_empty() {
                    if ty == "map" { json!({}) } else { json!([]) }
                } else {
                    serde_json::from_str(tt).map_err(|e| format!("not valid JSON: {e}"))?
                };
                let w = self.decode_json(&v, hint)?;
                if type_name(&w) != ty {
                    return Err(format!("expected a JSON {ty}"));
                }
                w
            }
            "null" if tt.is_empty() || tt == "null" => json!({"nullValue": null}),
            _ => self.infer(t, hint)?,
        })
    }

    /// A value as another type (the `Type` column was changed).
    fn convert(&self, w: &Value, ty: &str) -> DbResult<Value> {
        if type_name(w) == ty {
            return Ok(w.clone());
        }
        match ty {
            "null" => Ok(json!({"nullValue": null})),
            "map" => Ok(empty_map()),
            "array" => Ok(json!({"arrayValue": {"values": []}})),
            _ => {
                let shown = display(w);
                let text = match &shown {
                    Value::Null => String::new(),
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                self.typed(Some(&text), ty, None).or_else(|e| {
                    // Nothing to carry over: the type's empty value.
                    match ty {
                        "integer" => Ok(json!({"integerValue": "0"})),
                        "double" => Ok(double_wire(0.0)),
                        "boolean" => Ok(json!({"booleanValue": false})),
                        "timestamp" => Ok(json!({"timestampValue": parse_time(
                            &chrono::Utc::now().to_rfc3339()
                        )
                        .unwrap_or_default()})),
                        "geopoint" => geo_wire(0.0, 0.0),
                        "bytes" => Ok(json!({"bytesValue": ""})),
                        _ => Err(e),
                    }
                })
            }
        }
    }
}

/// The value at `path` in a document's fields (numbers index arrays).
fn value_at<'a>(root: &'a Value, path: &[String]) -> Option<&'a Value> {
    let mut cur = root;
    for seg in path {
        cur = match type_name(cur) {
            "map" => map_fields(cur)?.get(seg)?,
            "array" => elements(cur).get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn value_at_mut<'a>(root: &'a mut Value, path: &[String]) -> Option<&'a mut Value> {
    let mut cur = root;
    for seg in path {
        cur = match type_name(cur) {
            "map" => cur
                .pointer_mut("/mapValue/fields")?
                .as_object_mut()?
                .get_mut(seg)?,
            "array" => cur
                .pointer_mut("/arrayValue/values")?
                .as_array_mut()?
                .get_mut(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// A map value's fields, created when the map is written as `{}`.
fn fields_mut(w: &mut Value) -> Option<&mut Map<String, Value>> {
    let m = w.get_mut("mapValue")?.as_object_mut()?;
    m.entry("fields")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
}

fn elements_mut(w: &mut Value) -> Option<&mut Vec<Value>> {
    let a = w.get_mut("arrayValue")?.as_object_mut()?;
    a.entry("values")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
}

/// How a nested value is laid out as a table.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    /// One row per field: Field, Type, Value.
    Map,
    /// An array of maps: #, then every key.
    Records,
    /// Any other array: #, Type, Value.
    List,
}

fn layout_of(w: &Value) -> DbResult<Layout> {
    match type_name(w) {
        "map" => Ok(Layout::Map),
        "array" => {
            let e = elements(w);
            if !e.is_empty() && e.iter().all(|x| type_name(x) == "map") {
                Ok(Layout::Records)
            } else {
                Ok(Layout::List)
            }
        }
        t => Err(format!("a {t} has nothing inside to show as a table")),
    }
}

/// (name, type) per column of the union of `maps`' fields, first seen first.
fn union_shape<'a>(maps: impl Iterator<Item = &'a Map<String, Value>>) -> Vec<(String, String)> {
    let mut order: Vec<String> = Vec::new();
    let mut types: HashMap<String, Vec<&'static str>> = HashMap::new();
    for m in maps {
        for (k, v) in m {
            if !order.contains(k) {
                order.push(k.clone());
            }
            let t = type_name(v);
            let seen = types.entry(k.clone()).or_default();
            if t != "null" && !seen.contains(&t) {
                seen.push(t);
            }
        }
    }
    order
        .into_iter()
        .map(|k| {
            let t = match types.get(&k).map(Vec::as_slice) {
                Some([one]) => (*one).to_string(),
                Some([]) | None => "null".to_string(),
                // Whole and fractional numbers together are still numbers.
                Some(many) if many.iter().all(|t| matches!(*t, "integer" | "double")) => {
                    "double".to_string()
                }
                Some(_) => "mixed".to_string(),
            };
            (k, t)
        })
        .collect()
}

fn grid_type(t: &str) -> &'static str {
    match t {
        "integer" => "int8",
        "double" => "float8",
        "boolean" => "bool",
        "timestamp" => "timestamptz",
        "map" | "array" | "geopoint" => "json",
        "bytes" => "bytea",
        _ => "text",
    }
}

fn meta(name: &str, ty: &str, pk: bool) -> GridColumnMeta {
    GridColumnMeta {
        name: name.to_string(),
        pg_type: grid_type(ty).to_string(),
        sql_type: ty.to_string(),
        nullable: !pk,
        default: None,
        comment: None,
        is_pk: pk,
        foreign_key: None,
        enum_values: if name == TYPE_COL {
            TYPES.iter().map(|t| t.to_string()).collect()
        } else {
            Vec::new()
        },
    }
}

// ---- Editor syntax -------------------------------------------------------

/// A relaxed JavaScript literal parser giving wire values: unquoted keys,
/// single quotes, trailing commas, `new Date("…")`, `Timestamp("…")`,
/// `GeoPoint(lat, lng)`, `doc("users/ada")`, `Bytes("…")`, `deleteField()`.
struct Js<'a> {
    s: &'a [u8],
    i: usize,
    scope: &'a Scope,
}

/// What `deleteField()` parses to (never sent: update() removes the field).
fn delete_marker() -> Value {
    json!({"$delete": true})
}

impl<'a> Js<'a> {
    fn new(s: &'a str, scope: &'a Scope) -> Self {
        Js {
            s: s.as_bytes(),
            i: 0,
            scope,
        }
    }
    fn ws(&mut self) {
        while self.i < self.s.len() {
            match self.s[self.i] {
                b' ' | b'\t' | b'\n' | b'\r' => self.i += 1,
                b'/' if self.s.get(self.i + 1) == Some(&b'/') => {
                    while self.i < self.s.len() && self.s[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, c: u8) -> DbResult<()> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(format!(
                "expected '{}' at {}",
                c as char,
                self.rest().chars().take(20).collect::<String>()
            ))
        }
    }
    fn rest(&self) -> &'a str {
        std::str::from_utf8(&self.s[self.i.min(self.s.len())..]).unwrap_or("")
    }
    fn word(&mut self) -> String {
        self.ws();
        let start = self.i;
        while self.i < self.s.len()
            && (self.s[self.i].is_ascii_alphanumeric() || matches!(self.s[self.i], b'_' | b'$'))
        {
            self.i += 1;
        }
        String::from_utf8_lossy(&self.s[start..self.i]).into_owned()
    }
    fn string(&mut self) -> DbResult<String> {
        let q = self.peek().ok_or("expected a string")?;
        if q != b'"' && q != b'\'' && q != b'`' {
            return Err(format!(
                "expected a quoted string at {}",
                self.rest().chars().take(20).collect::<String>()
            ));
        }
        self.i += 1;
        let mut out = Vec::new();
        while self.i < self.s.len() {
            let c = self.s[self.i];
            self.i += 1;
            if c == q {
                return String::from_utf8(out).map_err(err);
            }
            if c == b'\\' && self.i < self.s.len() {
                let e = self.s[self.i];
                self.i += 1;
                match e {
                    b'n' => out.push(b'\n'),
                    b't' => out.push(b'\t'),
                    b'r' => out.push(b'\r'),
                    b'u' => {
                        let h =
                            std::str::from_utf8(&self.s[self.i..(self.i + 4).min(self.s.len())])
                                .unwrap_or("");
                        let ch = u32::from_str_radix(h, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .ok_or("bad \\u escape")?;
                        self.i += 4;
                        out.extend(ch.to_string().as_bytes());
                    }
                    other => out.push(other),
                }
            } else {
                out.push(c);
            }
        }
        Err("unterminated string".into())
    }
    fn number(&mut self) -> DbResult<Value> {
        self.ws();
        let start = self.i;
        self.i += 1;
        while self.i < self.s.len()
            && matches!(
                self.s[self.i],
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
            )
        {
            self.i += 1;
        }
        let t = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("0");
        Ok(match t.parse::<i64>() {
            Ok(n) => json!({"integerValue": n.to_string()}),
            Err(_) => double_wire(t.parse().map_err(|_| format!("bad number {t}"))?),
        })
    }
    fn value(&mut self) -> DbResult<Value> {
        match self.peek().ok_or("unexpected end")? {
            b'{' => {
                self.i += 1;
                let mut fields = Map::new();
                while !self.eat(b'}') {
                    let key = match self.peek() {
                        Some(b'"' | b'\'' | b'`') => self.string()?,
                        _ => self.word(),
                    };
                    if key.is_empty() {
                        return Err(format!("expected a key at {}", self.i));
                    }
                    self.expect(b':')?;
                    fields.insert(key, self.value()?);
                    if !self.eat(b',') {
                        self.expect(b'}')?;
                        break;
                    }
                }
                Ok(json!({"mapValue": {"fields": fields}}))
            }
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                while !self.eat(b']') {
                    a.push(self.value()?);
                    if !self.eat(b',') {
                        self.expect(b']')?;
                        break;
                    }
                }
                Ok(json!({"arrayValue": {"values": a}}))
            }
            b'"' | b'\'' | b'`' => Ok(json!({"stringValue": self.string()?})),
            c if c == b'-' || c.is_ascii_digit() => self.number(),
            _ => {
                let w = self.word();
                match w.as_str() {
                    "true" => Ok(json!({"booleanValue": true})),
                    "false" => Ok(json!({"booleanValue": false})),
                    "null" => Ok(json!({"nullValue": null})),
                    "NaN" => Ok(double_wire(f64::NAN)),
                    "new" => self.value(),
                    "" => Err(format!(
                        "unexpected '{}'",
                        self.rest().chars().next().unwrap_or(' ')
                    )),
                    // db.doc("…"), firebase.firestore.Timestamp(…), FieldValue.delete()
                    _ if self.peek() == Some(b'.') => {
                        self.i += 1;
                        if w == "FieldValue" {
                            let f = self.word();
                            self.args()?;
                            return match f.as_str() {
                                "delete" => Ok(delete_marker()),
                                other => Err(format!("FieldValue.{other}() isn't supported")),
                            };
                        }
                        self.value()
                    }
                    f => {
                        let args = self.args()?;
                        let text = |i: usize| match args.get(i).map(display) {
                            Some(Value::String(s)) => s,
                            Some(Value::Null) | None => String::new(),
                            Some(other) => other.to_string(),
                        };
                        let num = |i: usize| {
                            args.get(i)
                                .map(display)
                                .and_then(|v| v.as_f64())
                                .ok_or(format!("{f}(): expected a number"))
                        };
                        match f {
                            "Date" | "Timestamp" | "ISODate" | "fromDate" | "now" => {
                                if args.is_empty() {
                                    return Ok(json!({"timestampValue": parse_time(
                                        &chrono::Utc::now().to_rfc3339()
                                    )
                                    .unwrap_or_default()}));
                                }
                                // A number is milliseconds since 1970.
                                if type_name(&args[0]) == "integer" {
                                    let ms = num(0)? as i64;
                                    let d = chrono::DateTime::from_timestamp_millis(ms)
                                        .ok_or("bad date")?;
                                    return Ok(json!({"timestampValue": parse_time(
                                        &d.to_rfc3339()
                                    )
                                    .unwrap_or_default()}));
                                }
                                let t = text(0);
                                parse_time(&t)
                                    .map(|t| json!({"timestampValue": t}))
                                    .ok_or_else(|| format!("bad date {t}"))
                            }
                            "GeoPoint" => geo_wire(num(0)?, num(1)?),
                            "doc" | "Ref" | "ref" | "DocumentReference" => {
                                self.scope.reference(&text(0))
                            }
                            "Bytes" | "fromBase64String" => bytes_wire(&text(0)),
                            "Int" | "Long" => text(0)
                                .parse::<i64>()
                                .map(|n| json!({"integerValue": n.to_string()}))
                                .map_err(err),
                            "Double" => Ok(double_wire(num(0)?)),
                            "deleteField" => Ok(delete_marker()),
                            other => Err(format!("unknown function {other}()")),
                        }
                    }
                }
            }
        }
    }
    /// `(a, b, …)` call arguments.
    fn args(&mut self) -> DbResult<Vec<Value>> {
        self.expect(b'(')?;
        let mut out = Vec::new();
        while !self.eat(b')') {
            out.push(self.value()?);
            if !self.eat(b',') {
                self.expect(b')')?;
                break;
            }
        }
        Ok(out)
    }
}

/// An editor call: `db.collection("users").where(…).limit(5)`, taken apart.
#[derive(Debug, Default, PartialEq)]
pub struct Call {
    /// `collection`, `collectionGroup` or `doc` and its path; `None` for
    /// calls on the database (`listCollections()`).
    pub source: Option<(String, String)>,
    /// Everything after it, in order: (method, wire arguments).
    pub chain: Vec<(String, Vec<Value>)>,
}

fn parse_call(src: &str, scope: &Scope) -> DbResult<Call> {
    let src = src.trim().trim_end_matches(';').trim();
    let mut p = Js::new(src, scope);
    let mut steps: Vec<(String, Vec<Value>)> = Vec::new();
    loop {
        let name = p.word();
        if name.is_empty() {
            return Err(
                "Start with db.collection(\"…\"), db.collectionGroup(\"…\") or db.doc(\"…\")"
                    .into(),
            );
        }
        let args = if p.peek() == Some(b'(') {
            Some(p.args()?)
        } else {
            None
        };
        match args {
            Some(a) => steps.push((name, a)),
            // `db`, `firestore`, `await` … prefixes.
            None if steps.is_empty() => {}
            None => return Err(format!("expected ( ) after {name}")),
        }
        if !p.eat(b'.') {
            // `await db…`
            if steps.is_empty() && p.peek().is_some() {
                continue;
            }
            break;
        }
    }
    if p.peek().is_some() {
        return Err(format!("unexpected text: {}", p.rest()));
    }
    if steps.is_empty() {
        return Err(
            "Start with db.collection(\"…\"), db.collectionGroup(\"…\") or db.doc(\"…\")".into(),
        );
    }
    let mut call = Call::default();
    let mut steps = steps.into_iter().peekable();
    // collection("a").doc("b").collection("c") builds one path.
    let mut path = String::new();
    let mut kind = String::new();
    while let Some((name, args)) = steps.peek() {
        let arg = || match args.first().map(display) {
            Some(Value::String(s)) => Ok(s.trim_matches('/').to_string()),
            _ => Err(format!("{name}(): expected a path in quotes")),
        };
        match name.as_str() {
            "collection" | "doc" => {
                let a = arg()?;
                path = if path.is_empty() {
                    a
                } else {
                    format!("{path}/{a}")
                };
                kind = name.clone();
            }
            "collectionGroup" => {
                path = arg()?;
                kind = name.clone();
            }
            _ => break,
        }
        steps.next();
    }
    if !kind.is_empty() {
        call.source = Some((kind, path));
    }
    call.chain = steps.collect();
    Ok(call)
}

/// The filter bar's terms as an editor query, for its "Query" button:
/// `db.collection("users").where("age", ">=", 30).limit(300)`. Filters the
/// editor has no call for are left out.
pub fn filter_query(table: &str, filter: Option<&WhereClause>) -> String {
    let quote = |s: &str| Value::String(s.to_string()).to_string();
    let mut out = match parse_target(table) {
        Ok(Target::Collection {
            id, group: true, ..
        }) => format!("db.collectionGroup({})", quote(&id)),
        Ok(Target::Collection { parent, id, .. }) if parent.is_empty() => {
            format!("db.collection({})", quote(&id))
        }
        Ok(Target::Collection { parent, id, .. }) => {
            format!("db.collection({})", quote(&format!("{parent}/{id}")))
        }
        Ok(Target::Fields { doc, .. }) => return format!("db.doc({}).get()", quote(&doc)),
        Err(_) => return String::new(),
    };
    // Numbers, booleans and null as they are; anything else as text.
    let lit = |text: &str| {
        let t = text.trim();
        if t.parse::<f64>().is_ok() || matches!(t, "true" | "false" | "null") {
            t.to_string()
        } else {
            quote(t)
        }
    };
    let list = |text: &str| {
        let items: Vec<String> = crate::filter::split_list(text)
            .iter()
            .map(|x| lit(x))
            .collect();
        format!("[{}]", items.join(", "))
    };
    for FilterTerm { column, op, value } in filter.map(|w| w.terms.as_slice()).unwrap_or(&[]) {
        let field = if column == ID_COL || column == PATH_COL {
            quote("documentId")
        } else {
            quote(&mask_seg(column))
        };
        let mut add = |op: &str, v: String| {
            out.push_str(&format!("\n  .where({field}, {}, {v})", quote(op)));
        };
        match op {
            FilterOp::Eq => add("==", lit(value)),
            FilterOp::Ne => add("!=", lit(value)),
            FilterOp::Lt => add("<", lit(value)),
            FilterOp::Gt => add(">", lit(value)),
            FilterOp::Le => add("<=", lit(value)),
            FilterOp::Ge => add(">=", lit(value)),
            FilterOp::In => add("in", list(value)),
            FilterOp::NotIn => add("not-in", list(value)),
            FilterOp::IsNull => add("==", "null".into()),
            FilterOp::IsNotNull => add("!=", "null".into()),
            FilterOp::Contains => add("array-contains", lit(value)),
            FilterOp::Between => {
                if let [lo, hi] = crate::filter::split_list(value).as_slice() {
                    add(">=", lit(lo));
                    add("<=", lit(hi));
                }
            }
            _ => {}
        }
    }
    out.push_str("\n  .limit(300)");
    out
}

fn op_name(op: &str) -> DbResult<&'static str> {
    Ok(match op.trim().to_lowercase().as_str() {
        "==" | "=" | "===" => "EQUAL",
        "!=" | "<>" | "!==" => "NOT_EQUAL",
        "<" => "LESS_THAN",
        "<=" => "LESS_THAN_OR_EQUAL",
        ">" => "GREATER_THAN",
        ">=" => "GREATER_THAN_OR_EQUAL",
        "in" => "IN",
        "not-in" | "not in" => "NOT_IN",
        "array-contains" => "ARRAY_CONTAINS",
        "array-contains-any" => "ARRAY_CONTAINS_ANY",
        other => {
            return Err(format!(
                "“{other}” is not a Firestore operator (==, !=, <, <=, >, >=, in, not-in, \
                 array-contains, array-contains-any)"
            ));
        }
    })
}

fn field_ref(path: &str) -> Value {
    json!({"fieldPath": path})
}

fn field_filter(field: &str, op: &str, value: Value) -> Value {
    // Firestore spells "is null" / "is NaN" as their own filters.
    if matches!(op, "EQUAL" | "NOT_EQUAL") {
        let unary = match (type_name(&value), value.get("doubleValue")) {
            ("null", _) => Some(if op == "EQUAL" {
                "IS_NULL"
            } else {
                "IS_NOT_NULL"
            }),
            (_, Some(Value::String(s))) if s == "NaN" => Some(if op == "EQUAL" {
                "IS_NAN"
            } else {
                "IS_NOT_NAN"
            }),
            _ => None,
        };
        if let Some(u) = unary {
            return json!({"unaryFilter": {"op": u, "field": field_ref(field)}});
        }
    }
    json!({"fieldFilter": {"field": field_ref(field), "op": op, "value": value}})
}

fn all_of(mut filters: Vec<Value>) -> Option<Value> {
    match filters.len() {
        0 => None,
        1 => filters.pop(),
        _ => Some(json!({"compositeFilter": {"op": "AND", "filters": filters}})),
    }
}

/// A typed filter row: `age >= 30 AND tags array-contains "new"`.
fn parse_raw_filter(
    src: &str,
    scope: &Scope,
    ids: &dyn Fn(&str) -> Option<Value>,
) -> DbResult<Vec<Value>> {
    let mut p = Js::new(src, scope);
    let mut out = Vec::new();
    loop {
        // Field: a quoted name or a dotted path.
        let field = match p.peek() {
            Some(b'"' | b'\'') => mask_seg(&p.string()?),
            _ => {
                p.ws();
                let start = p.i;
                while p.i < p.s.len()
                    && !matches!(p.s[p.i], b' ' | b'\t' | b'\n' | b'=' | b'<' | b'>' | b'!')
                {
                    if p.s[p.i] == b'`' {
                        p.i += 1;
                        while p.i < p.s.len() && p.s[p.i] != b'`' {
                            p.i += 1;
                        }
                    }
                    p.i += 1;
                }
                String::from_utf8_lossy(&p.s[start..p.i.min(p.s.len())]).into_owned()
            }
        };
        if field.is_empty() {
            return Err("filter: expected a field name".into());
        }
        // Operator: symbols, or a word (in, not-in, array-contains…).
        p.ws();
        let start = p.i;
        if matches!(p.s.get(p.i), Some(b'=' | b'<' | b'>' | b'!')) {
            while matches!(p.s.get(p.i), Some(b'=' | b'<' | b'>' | b'!')) {
                p.i += 1;
            }
        } else {
            while p.i < p.s.len() && (p.s[p.i].is_ascii_alphabetic() || p.s[p.i] == b'-') {
                p.i += 1;
            }
        }
        let mut op = String::from_utf8_lossy(&p.s[start..p.i]).to_lowercase();
        if op == "is" {
            op = "==".into();
            let save = p.i;
            if p.word().eq_ignore_ascii_case("not") {
                op = "!=".into();
            } else {
                p.i = save;
            }
        }
        if op == "not" {
            let w = p.word();
            op = format!("not-{}", w.to_lowercase());
        }
        let op = op_name(&op)?;
        let value = p.value()?;
        let value = match (field.as_str(), display(&value)) {
            ("__name__", Value::String(s)) if type_name(&value) == "string" => {
                ids(&s).unwrap_or(value)
            }
            _ => value,
        };
        out.push(field_filter(&field, op, value));
        let save = p.i;
        let w = p.word();
        if w.eq_ignore_ascii_case("and") || p.eat(b'&') {
            p.eat(b'&');
            continue;
        }
        p.i = save;
        if p.peek().is_some() {
            return Err(format!(
                "filter: unexpected “{}” (join conditions with AND)",
                p.rest()
            ));
        }
        return Ok(out);
    }
}

/// `ORDER BY "a" DESC, "b"` → [(a, true), (b, false)].
fn sort_keys(order: Option<&str>) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let Some(o) = order else {
        return out;
    };
    for part in o.trim().trim_start_matches("ORDER BY").split(", ") {
        let part = part.trim();
        let desc = part.ends_with(" DESC");
        let name = part
            .trim_end_matches(" DESC")
            .trim_end_matches(" ASC")
            .trim();
        let name = name
            .strip_prefix('"')
            .and_then(|n| n.strip_suffix('"'))
            .unwrap_or(name)
            .replace("\"\"", "\"");
        if !name.is_empty() {
            out.push((name, desc));
        }
    }
    out
}

// ---- Errors --------------------------------------------------------------

/// A Firestore error as something to act on. A missing index comes with
/// the console link that creates it.
pub fn friendly(status: &str, message: &str) -> String {
    let m = message.trim();
    if m.contains("requires an index") || m.contains("requires a COLLECTION_GROUP") {
        let link = m
            .split_whitespace()
            .find(|w| w.starts_with("https://"))
            .map(|l| l.trim_end_matches(['.', ',']));
        return match link {
            Some(l) => format!(
                "This query needs an index that doesn't exist yet. Create it here, wait for it \
                 to finish building, then run the query again:\n{l}"
            ),
            None => format!(
                "This query needs an index that doesn't exist yet (Firebase console ▸ Firestore \
                 ▸ Indexes). {m}"
            ),
        };
    }
    match status {
        "PERMISSION_DENIED" => format!(
            "Permission denied: {m}. The account needs a Firestore role such as Cloud Datastore \
             User (roles/datastore.user) on this project."
        ),
        "UNAUTHENTICATED" => format!("Not signed in: {m}"),
        "NOT_FOUND" if m.contains("database") || m.contains("Database") => format!(
            "{m} Check the project id and the database id (the first database is “(default)”)."
        ),
        "" => m.to_string(),
        // The status stays readable for what callers and people look for
        // (NOT_FOUND, ALREADY_EXISTS, FAILED_PRECONDITION…).
        _ => format!("{m} [{status}]"),
    }
}

fn api_error(http: u16, body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let e = match &v {
        Value::Array(a) => a.iter().find_map(|x| x.get("error")),
        other => other.get("error"),
    };
    match e {
        Some(e) => friendly(
            e.get("status").and_then(Value::as_str).unwrap_or(""),
            e.get("message").and_then(Value::as_str).unwrap_or(body),
        ),
        None if body.trim().is_empty() => format!("Firestore answered HTTP {http}"),
        None => format!(
            "Firestore answered HTTP {http}: {}",
            body.chars().take(300).collect::<String>()
        ),
    }
}

// ---- Client --------------------------------------------------------------

enum Auth {
    /// The emulator takes any token; `owner` skips its security rules.
    Emulator,
    ServiceAccount {
        email: String,
        key_id: Option<String>,
        key: Box<rsa::RsaPrivateKey>,
        token_uri: String,
    },
    /// The user's own Google sign-in (gcloud's application-default file).
    User {
        client_id: String,
        client_secret: String,
        refresh_token: String,
        quota_project: Option<String>,
    },
}

struct Inner {
    http: reqwest::Client,
    /// `https://firestore.googleapis.com/v1` or the emulator's `/v1`.
    base: String,
    project: String,
    auth: Auth,
    token: tokio::sync::Mutex<Option<(String, Instant)>>,
    /// The database id the sidebar shows; editor calls run there.
    current: Mutex<String>,
    /// Sampled (column, type) per `database|table`.
    shapes: super::Shapes,
    /// Documents of the pages last shown, by `database|path`: the document
    /// view reads them here instead of fetching each again.
    docs: Mutex<HashMap<String, Value>>,
}

#[derive(Clone)]
pub struct Firestore(Arc<Inner>);

#[path = "firestore_transfer.rs"]
pub mod transfer;

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// A new document id the way the SDKs make one: 20 random letters / digits.
fn auto_id() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::new();
    let mut b = [0u8; 40];
    rsa::rand_core::RngCore::fill_bytes(&mut rsa::rand_core::OsRng, &mut b);
    for x in b {
        // 62 * 4 = 248: bytes above would favour the first letters.
        if x < 248 && out.len() < 20 {
            out.push(ALPHABET[(x % 62) as usize] as char);
        }
    }
    while out.len() < 20 {
        out.push('0');
    }
    out
}

/// What a key file / gcloud file gives.
fn auth_from_json(text: &str) -> DbResult<(Auth, Option<String>)> {
    let v: Value = serde_json::from_str(text.trim()).map_err(|_| {
        "The key isn't a JSON file (a service-account key is expected).".to_string()
    })?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    match s("type").as_deref() {
        Some("service_account") => {
            use rsa::pkcs8::DecodePrivateKey;
            let pem = s("private_key").ok_or("The key file has no private_key.")?;
            let key = rsa::RsaPrivateKey::from_pkcs8_pem(&pem)
                .map_err(|e| format!("The key file's private key can't be read: {e}"))?;
            Ok((
                Auth::ServiceAccount {
                    email: s("client_email").ok_or("The key file has no client_email.")?,
                    key_id: s("private_key_id"),
                    key: Box::new(key),
                    token_uri: s("token_uri")
                        .unwrap_or_else(|| "https://oauth2.googleapis.com/token".into()),
                },
                s("project_id"),
            ))
        }
        Some("authorized_user") => Ok((
            Auth::User {
                client_id: s("client_id").ok_or("The gcloud file has no client_id.")?,
                client_secret: s("client_secret").ok_or("The gcloud file has no client_secret.")?,
                refresh_token: s("refresh_token").ok_or("The gcloud file has no refresh_token.")?,
                quota_project: s("quota_project_id"),
            },
            s("quota_project_id"),
        )),
        Some(other) => Err(format!(
            "A “{other}” credential isn't supported; use a service-account key."
        )),
        None => Err("This JSON isn't a Google credential (no \"type\").".into()),
    }
}

/// The project a service-account key belongs to (the form fills it in).
pub fn key_project(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    v.get("project_id")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Where `gcloud auth application-default login` keeps its credential.
pub fn gcloud_file() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("GOOGLE_APPLICATION_CREDENTIALS")
        && !p.trim().is_empty()
    {
        return p.into();
    }
    let base = std::env::var("CLOUDSDK_CONFIG")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".config").join("gcloud")))
        .unwrap_or_default();
    base.join("application_default_credentials.json")
}

pub async fn connect(
    conn: &SavedConnection,
    host: String,
    port: u16,
    secret: String,
) -> DbResult<Db> {
    let profile = conn.firestore.clone().unwrap_or_default();
    let database = match conn.database.trim() {
        "" => "(default)".to_string(),
        d => d.to_string(),
    };
    let mut project = conn.user.trim().to_string();
    let (auth, base) = match profile.auth {
        FirestoreAuth::Emulator => (Auth::Emulator, format!("http://{host}:{port}/v1")),
        FirestoreAuth::Key => {
            if secret.trim().is_empty() {
                return Err(
                    "No service-account key is saved for this connection: choose the key file \
                     again."
                        .into(),
                );
            }
            let (auth, key_project) = auth_from_json(&secret)?;
            if project.is_empty() {
                project = key_project.unwrap_or_default();
            }
            (auth, GOOGLE_API.to_string())
        }
        FirestoreAuth::Gcloud => {
            let file = gcloud_file();
            let text = std::fs::read_to_string(&file).map_err(|_| {
                format!(
                    "No Google sign-in found at {}. Run “gcloud auth application-default \
                     login” in a terminal, then connect again.",
                    file.display()
                )
            })?;
            let (auth, quota) = auth_from_json(&text)?;
            if project.is_empty() {
                project = quota.unwrap_or_default();
            }
            (auth, GOOGLE_API.to_string())
        }
    };
    if project.is_empty() {
        return Err("Fill in the project id.".into());
    }
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .user_agent("Thumbi")
        .build()
        .map_err(err)?;
    let fs = Firestore(Arc::new(Inner {
        http,
        base,
        project,
        auth,
        token: Default::default(),
        current: Mutex::new(database.clone()),
        shapes: Default::default(),
        docs: Default::default(),
    }));
    // Signing in and reaching the database, once, with a readable answer.
    let probe = fs.clone();
    db::run_db(async move { probe.collection_ids(&database, "", 1).await.map(|_| ()) }).await?;
    Ok(Db::new(fs))
}

impl Firestore {
    fn current(&self) -> String {
        self.0.current.lock().unwrap().clone()
    }

    fn scope(&self, database: &str) -> Scope {
        Scope {
            root: self.root(database),
        }
    }

    /// `projects/p/databases/d/documents`
    fn root(&self, database: &str) -> String {
        format!("projects/{}/databases/{database}/documents", self.0.project)
    }

    /// The URL of `doc` (empty: the documents root).
    fn url(&self, database: &str, doc: &str) -> String {
        let root = format!(
            "{}/projects/{}/databases/{}/documents",
            self.0.base,
            url_seg(&self.0.project),
            url_seg(database)
        );
        if doc.is_empty() {
            root
        } else {
            format!("{root}/{}", url_path(doc))
        }
    }

    async fn token(&self) -> DbResult<String> {
        if matches!(self.0.auth, Auth::Emulator) {
            return Ok("owner".into());
        }
        let mut slot = self.0.token.lock().await;
        if let Some((t, until)) = slot.as_ref()
            && Instant::now() < *until
        {
            return Ok(t.clone());
        }
        let (uri, form): (String, Vec<(&str, String)>) = match &self.0.auth {
            Auth::Emulator => unreachable!(),
            Auth::ServiceAccount {
                email,
                key_id,
                key,
                token_uri,
            } => {
                use sha2::Digest;
                let now = chrono::Utc::now().timestamp();
                let mut header = json!({"alg": "RS256", "typ": "JWT"});
                if let Some(k) = key_id {
                    header["kid"] = json!(k);
                }
                let claims = json!({
                    "iss": email,
                    "scope": SCOPE,
                    "aud": token_uri,
                    "iat": now,
                    "exp": now + 3600,
                });
                let unsigned = format!(
                    "{}.{}",
                    b64url(header.to_string().as_bytes()),
                    b64url(claims.to_string().as_bytes())
                );
                let digest = sha2::Sha256::digest(unsigned.as_bytes());
                let sig = key
                    .sign(rsa::Pkcs1v15Sign::new::<sha2::Sha256>(), &digest)
                    .map_err(|e| format!("signing in failed: {e}"))?;
                (
                    token_uri.clone(),
                    vec![
                        (
                            "grant_type",
                            "urn:ietf:params:oauth:grant-type:jwt-bearer".to_string(),
                        ),
                        ("assertion", format!("{unsigned}.{}", b64url(&sig))),
                    ],
                )
            }
            Auth::User {
                client_id,
                client_secret,
                refresh_token,
                ..
            } => (
                "https://oauth2.googleapis.com/token".to_string(),
                vec![
                    ("grant_type", "refresh_token".to_string()),
                    ("client_id", client_id.clone()),
                    ("client_secret", client_secret.clone()),
                    ("refresh_token", refresh_token.clone()),
                ],
            ),
        };
        let r = self
            .0
            .http
            .post(&uri)
            .form(&form)
            .send()
            .await
            .map_err(|e| format!("Google sign-in can't be reached: {e}"))?;
        let ok = r.status().is_success();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        if !ok {
            let why = body
                .get("error_description")
                .or_else(|| body.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("no reason given");
            return Err(match &self.0.auth {
                Auth::User { .. } => format!(
                    "Google sign-in was refused ({why}). Run “gcloud auth application-default \
                     login” again."
                ),
                _ => format!(
                    "Google refused the service-account key ({why}). It may have been deleted \
                     or disabled."
                ),
            });
        }
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or("Google sign-in gave no access token")?
            .to_string();
        let ttl = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600);
        *slot = Some((
            token.clone(),
            Instant::now() + Duration::from_secs(ttl.saturating_sub(120)),
        ));
        Ok(token)
    }

    /// One API call; `body` `None` is a GET.
    async fn call(&self, url: String, body: Option<Value>) -> DbResult<Value> {
        let token = self.token().await?;
        let mut req = match &body {
            Some(b) => self.0.http.post(&url).json(b),
            None => self.0.http.get(&url),
        }
        .bearer_auth(token);
        if let Auth::User { quota_project, .. } = &self.0.auth {
            req = req.header(
                "x-goog-user-project",
                quota_project.as_deref().unwrap_or(&self.0.project),
            );
        }
        let r = req.send().await.map_err(|e| {
            if e.is_timeout() {
                "Firestore didn't answer in time.".to_string()
            } else if e.is_connect() {
                match self.0.auth {
                    Auth::Emulator => format!(
                        "The Firestore emulator isn't reachable at {} (is it running?)",
                        self.0.base.trim_end_matches("/v1")
                    ),
                    _ => format!("Firestore can't be reached: {e}"),
                }
            } else {
                format!("Firestore request failed: {e}")
            }
        })?;
        let status = r.status();
        let text = r.text().await.map_err(err)?;
        if !status.is_success() {
            return Err(api_error(status.as_u16(), &text));
        }
        let v: Value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text)
                .map_err(|e| format!("Firestore's answer isn't JSON: {e}"))?
        };
        // A stream of results can carry its error in the middle.
        if let Some(e) = v
            .as_array()
            .and_then(|a| a.iter().find_map(|x| x.get("error")))
        {
            return Err(friendly(
                e.get("status").and_then(Value::as_str).unwrap_or(""),
                e.get("message").and_then(Value::as_str).unwrap_or(""),
            ));
        }
        Ok(v)
    }

    /// Collection ids directly below `doc` (empty: the root collections).
    async fn collection_ids(&self, database: &str, doc: &str, max: usize) -> DbResult<Vec<String>> {
        let url = format!("{}:listCollectionIds", self.url(database, doc));
        let mut out = Vec::new();
        let mut page = String::new();
        loop {
            let mut body = json!({"pageSize": max.min(300)});
            if !page.is_empty() {
                body["pageToken"] = json!(page);
            }
            let r = self.call(url.clone(), Some(body)).await?;
            out.extend(
                r.get("collectionIds")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_string)),
            );
            page = r
                .get("nextPageToken")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if page.is_empty() || out.len() >= max {
                break;
            }
        }
        Ok(out)
    }

    async fn get_doc(&self, database: &str, doc: &str) -> DbResult<Value> {
        let d = self
            .call(self.url(database, doc), None)
            .await
            .map_err(|e| {
                if e.contains("NOT_FOUND") {
                    format!("The document {doc} doesn't exist (deleted elsewhere?)")
                } else {
                    e
                }
            })?;
        self.remember(database, std::slice::from_ref(&d));
        Ok(d)
    }

    fn remember(&self, database: &str, docs: &[Value]) {
        let mut cache = self.0.docs.lock().unwrap();
        if cache.len() + docs.len() > 4000 {
            cache.clear();
        }
        for d in docs {
            if let Some(name) = d.get("name").and_then(Value::as_str) {
                cache.insert(format!("{database}|{}", short_ref(name)), d.clone());
            }
        }
    }

    /// The `from` / parent of a collection target.
    fn query_base(&self, database: &str, parent: &str, id: &str, group: bool) -> (String, Value) {
        (
            self.url(database, parent),
            json!({"from": [{"collectionId": id, "allDescendants": group}]}),
        )
    }

    async fn run_query(
        &self,
        parent_url: &str,
        query: Value,
        database: &str,
    ) -> DbResult<Vec<Value>> {
        let r = self
            .call(
                format!("{parent_url}:runQuery"),
                Some(json!({"structuredQuery": query})),
            )
            .await?;
        let docs: Vec<Value> = r
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.get("document").cloned())
            .collect();
        self.remember(database, &docs);
        Ok(docs)
    }

    async fn run_count(&self, parent_url: &str, query: Value) -> DbResult<i64> {
        let r = self
            .call(
                format!("{parent_url}:runAggregationQuery"),
                Some(json!({"structuredAggregationQuery": {
                    "structuredQuery": query,
                    "aggregations": [{"alias": "n", "count": {}}],
                }})),
            )
            .await?;
        Ok(r.as_array()
            .into_iter()
            .flatten()
            .find_map(|x| x.pointer("/result/aggregateFields/n/integerValue"))
            .and_then(|v| v.as_str().and_then(|s| s.parse().ok()).or(v.as_i64()))
            .unwrap_or(0))
    }

    async fn commit(&self, database: &str, writes: Vec<Value>) -> DbResult<()> {
        let r = self
            .call(
                format!("{}:commit", self.url(database, "")),
                Some(json!({"writes": writes})),
            )
            .await
            .map(|_| ());
        // What was read before the write is stale now.
        self.0.docs.lock().unwrap().clear();
        r
    }

    /// Sampled (name, type) columns of a collection, the id column first.
    async fn shape(&self, database: &str, table: &str) -> DbResult<Vec<(String, String)>> {
        let cache_key = format!("{database}|{table}");
        if let Some(s) = self.0.shapes.lock().unwrap().get(&cache_key) {
            return Ok(s.clone());
        }
        let Target::Collection { parent, id, group } = parse_target(table)? else {
            return Err("not a collection".into());
        };
        let (url, mut q) = self.query_base(database, &parent, &id, group);
        q["limit"] = json!(SAMPLE);
        let docs = self.run_query(&url, q, database).await?;
        let mut shape = vec![(
            if group { PATH_COL } else { ID_COL }.to_string(),
            "id".to_string(),
        )];
        shape.extend(union_shape(
            docs.iter()
                .filter_map(|d| d.get("fields").and_then(Value::as_object)),
        ));
        self.0
            .shapes
            .lock()
            .unwrap()
            .insert(cache_key, shape.clone());
        Ok(shape)
    }

    /// The id column's value as a `__name__` reference.
    fn name_value(&self, database: &str, parent: &str, id: &str, group: bool, text: &str) -> Value {
        let text = text.trim().trim_matches('/');
        let path = if group || text.contains('/') {
            text.to_string()
        } else if parent.is_empty() {
            format!("{id}/{text}")
        } else {
            format!("{parent}/{id}/{text}")
        };
        json!({"referenceValue": format!("{}/{path}", self.root(database))})
    }

    /// The filter bar's terms (or its typed row) as a `where`.
    fn where_of(
        &self,
        database: &str,
        target: (&str, &str, bool),
        filter: &Option<WhereClause>,
        shape: &[(String, String)],
    ) -> DbResult<Option<Value>> {
        let Some(w) = filter else {
            return Ok(None);
        };
        let (parent, id, group) = target;
        let scope = self.scope(database);
        if w.terms.is_empty() {
            if w.sql.trim().is_empty() {
                return Ok(None);
            }
            let raw = w.sql.trim();
            let raw = raw
                .strip_prefix('(')
                .and_then(|r| r.strip_suffix(')'))
                .unwrap_or(raw);
            let ids = |s: &str| Some(self.name_value(database, parent, id, group, s));
            return Ok(all_of(parse_raw_filter(raw, &scope, &ids)?));
        }
        let mut all = Vec::new();
        for FilterTerm { column, op, value } in &w.terms {
            let is_id = column == ID_COL || column == PATH_COL;
            let ty = shape
                .iter()
                .find(|(n, _)| n == column)
                .map(|(_, t)| t.as_str())
                .unwrap_or("mixed");
            let field = if is_id {
                "__name__".to_string()
            } else {
                mask_seg(column)
            };
            let v = |text: &str| -> DbResult<Value> {
                if is_id {
                    Ok(self.name_value(database, parent, id, group, text))
                } else if matches!(ty, "map" | "array" | "mixed" | "null") {
                    scope.infer(text, None)
                } else {
                    scope.typed(Some(text), ty, None)
                }
            };
            let list = |text: &str| -> DbResult<Value> {
                let items = crate::filter::split_list(text)
                    .iter()
                    .map(|x| v(x))
                    .collect::<DbResult<Vec<_>>>()?;
                Ok(json!({"arrayValue": {"values": items}}))
            };
            let cant = |what: &str| -> DbResult<Value> {
                Err(format!(
                    "Firestore can't filter by “{what}”. It has equals, comparisons, in / not \
                     in, “starts with” on text, and “contains” on array fields."
                ))
            };
            let f = match op {
                FilterOp::Eq => field_filter(&field, "EQUAL", v(value)?),
                FilterOp::Ne => field_filter(&field, "NOT_EQUAL", v(value)?),
                FilterOp::Lt => field_filter(&field, "LESS_THAN", v(value)?),
                FilterOp::Gt => field_filter(&field, "GREATER_THAN", v(value)?),
                FilterOp::Le => field_filter(&field, "LESS_THAN_OR_EQUAL", v(value)?),
                FilterOp::Ge => field_filter(&field, "GREATER_THAN_OR_EQUAL", v(value)?),
                FilterOp::In => field_filter(&field, "IN", list(value)?),
                FilterOp::NotIn => field_filter(&field, "NOT_IN", list(value)?),
                FilterOp::IsNull => {
                    json!({"unaryFilter": {"op": "IS_NULL", "field": field_ref(&field)}})
                }
                FilterOp::IsNotNull => {
                    json!({"unaryFilter": {"op": "IS_NOT_NULL", "field": field_ref(&field)}})
                }
                FilterOp::Between => {
                    let items = crate::filter::split_list(value);
                    let [lo, hi] = items.as_slice() else {
                        return Err("between: type two values, separated by a comma".into());
                    };
                    all.push(field_filter(&field, "GREATER_THAN_OR_EQUAL", v(lo)?));
                    field_filter(&field, "LESS_THAN_OR_EQUAL", v(hi)?)
                }
                FilterOp::HasPrefix if is_id || matches!(ty, "string" | "mixed" | "null") => {
                    let hi = format!("{value}\u{f8ff}");
                    let (lo, hi) = if is_id {
                        (v(value)?, v(&hi)?)
                    } else {
                        (json!({"stringValue": value}), json!({"stringValue": hi}))
                    };
                    all.push(field_filter(&field, "GREATER_THAN_OR_EQUAL", lo));
                    field_filter(&field, "LESS_THAN", hi)
                }
                FilterOp::Contains if ty == "array" => {
                    field_filter(&field, "ARRAY_CONTAINS", scope.infer(value, None)?)
                }
                FilterOp::Contains => cant("contains (text search)")?,
                FilterOp::HasPrefix => cant("starts with (on a non-text field)")?,
                FilterOp::NotContains => cant("does not contain")?,
                FilterOp::HasSuffix => cant("ends with")?,
                FilterOp::Like | FilterOp::ILike => cant("LIKE")?,
            };
            all.push(f);
        }
        Ok(all_of(all))
    }

    /// The grid's sort as an `orderBy` (the id ascending is Firestore's own
    /// order: asking for it would only demand more indexes).
    fn order_of(order: Option<&str>) -> Vec<Value> {
        let keys = sort_keys(order);
        if let [(name, false)] = keys.as_slice()
            && (name == ID_COL || name == PATH_COL)
        {
            return Vec::new();
        }
        keys.into_iter()
            .map(|(name, desc)| {
                let field = if name == ID_COL || name == PATH_COL {
                    "__name__".to_string()
                } else {
                    mask_seg(&name)
                };
                json!({
                    "field": field_ref(&field),
                    "direction": if desc { "DESCENDING" } else { "ASCENDING" },
                })
            })
            .collect()
    }

    /// A document as a grid row in `shape`'s column order.
    fn doc_row(doc: &Value, shape: &[(String, String)]) -> Value {
        let name = short_ref(doc.get("name").and_then(Value::as_str).unwrap_or(""));
        let fields = doc.get("fields").and_then(Value::as_object);
        Value::Object(
            shape
                .iter()
                .map(|(k, t)| {
                    let v = if t == "id" {
                        Value::String(if k == PATH_COL {
                            name.to_string()
                        } else {
                            name.rsplit('/').next().unwrap_or("").to_string()
                        })
                    } else {
                        fields
                            .and_then(|f| f.get(k))
                            .map(display)
                            .unwrap_or(Value::Null)
                    };
                    (k.clone(), v)
                })
                .collect(),
        )
    }

    /// A nested value as (columns, rows); rows as grid JSON in column order.
    fn nested_table(value: &Value) -> DbResult<(Vec<GridColumnMeta>, Vec<Value>)> {
        let row = |cells: Vec<(&str, Value)>| {
            Value::Object(cells.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
        };
        Ok(match layout_of(value)? {
            Layout::Map => (
                vec![
                    meta(FIELD_COL, "string", true),
                    meta(TYPE_COL, "string", false),
                    meta(VALUE_COL, "mixed", false),
                ],
                map_fields(value)
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| {
                        row(vec![
                            (FIELD_COL, json!(k)),
                            (TYPE_COL, json!(type_name(v))),
                            (VALUE_COL, display(v)),
                        ])
                    })
                    .collect(),
            ),
            Layout::List => (
                vec![
                    meta(INDEX_COL, "integer", true),
                    meta(TYPE_COL, "string", false),
                    meta(VALUE_COL, "mixed", false),
                ],
                elements(value)
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        row(vec![
                            (INDEX_COL, json!(i)),
                            (TYPE_COL, json!(type_name(v))),
                            (VALUE_COL, display(v)),
                        ])
                    })
                    .collect(),
            ),
            Layout::Records => {
                let shape = union_shape(elements(value).iter().filter_map(map_fields));
                let mut cols = vec![meta(INDEX_COL, "integer", true)];
                cols.extend(shape.iter().map(|(k, t)| meta(k, t, false)));
                let rows = elements(value)
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let f = map_fields(v);
                        let mut m = Map::new();
                        m.insert(INDEX_COL.into(), json!(i));
                        for (k, _) in &shape {
                            m.insert(
                                k.clone(),
                                f.and_then(|f| f.get(k)).map(display).unwrap_or(Value::Null),
                            );
                        }
                        Value::Object(m)
                    })
                    .collect();
                (cols, rows)
            }
        })
    }

    /// The table behind a `doc#path` target, read fresh.
    async fn nested(
        &self,
        database: &str,
        doc: &str,
        path: &[String],
    ) -> DbResult<(Vec<GridColumnMeta>, Vec<Value>)> {
        let d = self.get_doc(database, doc).await?;
        let root = json!({"mapValue": {"fields": d.get("fields").cloned().unwrap_or(json!({}))}});
        let v = value_at(&root, path)
            .ok_or_else(|| format!("{} is no longer in document {doc}", join_field_path(path)))?;
        Self::nested_table(v)
    }

    /// Apply one grid change to the value at `path` inside a document:
    /// read it, change it, write back the top-level fields that differ.
    async fn nested_op(
        &self,
        database: &str,
        doc: &str,
        path: &[String],
        op: &GridOp,
    ) -> DbResult<u64> {
        let scope = self.scope(database);
        let d = self.get_doc(database, doc).await?;
        let before = d.get("fields").cloned().unwrap_or(json!({}));
        let mut root = json!({"mapValue": {"fields": before.clone()}});
        let gone = || format!("{} is no longer in the document", join_field_path(path));
        let target = value_at_mut(&mut root, path).ok_or_else(gone)?;
        let layout = layout_of(target)?;
        let get = |pairs: &[(String, Option<String>)], name: &str| {
            pairs
                .iter()
                .find(|(c, _)| c == name)
                .map(|(_, v)| v.clone())
        };
        let index = |key: &[(String, Option<String>)], len: usize| -> DbResult<usize> {
            let i = get(key, INDEX_COL)
                .flatten()
                .and_then(|t| t.trim().parse::<usize>().ok())
                .ok_or("no element index")?;
            if i >= len {
                return Err("The array changed elsewhere: reload and try again.".into());
            }
            Ok(i)
        };
        match (layout, op) {
            (Layout::Map, GridOp::Insert { values, .. }) => {
                let name = get(values, FIELD_COL)
                    .flatten()
                    .filter(|n| !n.is_empty())
                    .ok_or("Type the new field's name in the Field column.")?;
                let fields = fields_mut(target).ok_or_else(gone)?;
                if fields.contains_key(&name) {
                    return Err(format!("A field named “{name}” already exists."));
                }
                let ty = get(values, TYPE_COL).flatten();
                let text = get(values, VALUE_COL).flatten();
                let v = match (&ty, &text) {
                    (Some(t), Some(x)) => scope.typed(Some(x), t, None)?,
                    (Some(t), None) => scope.convert(&json!({"stringValue": ""}), t)?,
                    (None, Some(x)) => scope.infer(x, None)?,
                    (None, None) => json!({"nullValue": null}),
                };
                fields.insert(name, v);
            }
            (Layout::Map, GridOp::Update { set, key, .. }) => {
                let name = get(key, FIELD_COL).flatten().ok_or("no field name")?;
                let fields = fields_mut(target).ok_or_else(gone)?;
                let mut v = fields
                    .get(&name)
                    .cloned()
                    .ok_or(format!("The field “{name}” is no longer there."))?;
                let ty = get(set, TYPE_COL).flatten();
                match (get(set, VALUE_COL), ty) {
                    (Some(text), Some(t)) => v = scope.typed(text.as_deref(), &t, Some(&v))?,
                    (Some(text), None) => {
                        v = scope.typed(text.as_deref(), type_name(&v), Some(&v))?
                    }
                    (None, Some(t)) => v = scope.convert(&v, &t)?,
                    (None, None) => {}
                }
                match get(set, FIELD_COL).flatten() {
                    Some(new) if new.is_empty() => return Err("A field needs a name.".into()),
                    Some(new) if new != name => {
                        if fields.contains_key(&new) {
                            return Err(format!("A field named “{new}” already exists."));
                        }
                        // Renamed in place: the field keeps its position.
                        let renamed: Map<String, Value> = std::mem::take(fields)
                            .into_iter()
                            .map(|(k, x)| {
                                if k == name {
                                    (new.clone(), v.clone())
                                } else {
                                    (k, x)
                                }
                            })
                            .collect();
                        *fields = renamed;
                    }
                    _ => {
                        fields.insert(name, v);
                    }
                }
            }
            (Layout::Map, GridOp::Delete { key, .. }) => {
                let name = get(key, FIELD_COL).flatten().ok_or("no field name")?;
                fields_mut(target).ok_or_else(gone)?.shift_remove(&name);
            }
            (Layout::List, GridOp::Insert { values, .. }) => {
                let ty = get(values, TYPE_COL).flatten();
                let text = get(values, VALUE_COL).flatten();
                let v = match (&ty, &text) {
                    (Some(t), Some(x)) => scope.typed(Some(x), t, None)?,
                    (Some(t), None) => scope.convert(&json!({"stringValue": ""}), t)?,
                    (None, Some(x)) => scope.infer(x, None)?,
                    (None, None) => json!({"nullValue": null}),
                };
                elements_mut(target).ok_or_else(gone)?.push(v);
            }
            (Layout::List, GridOp::Update { set, key, .. }) => {
                let items = elements_mut(target).ok_or_else(gone)?;
                let i = index(key, items.len())?;
                let mut v = items[i].clone();
                let ty = get(set, TYPE_COL).flatten();
                match (get(set, VALUE_COL), ty) {
                    (Some(text), Some(t)) => v = scope.typed(text.as_deref(), &t, Some(&v))?,
                    (Some(text), None) => {
                        v = scope.typed(text.as_deref(), type_name(&v), Some(&v))?
                    }
                    (None, Some(t)) => v = scope.convert(&v, &t)?,
                    (None, None) => {}
                }
                items[i] = v;
            }
            (Layout::Records, GridOp::Insert { values, .. }) => {
                let shape = union_shape(elements(target).iter().filter_map(map_fields));
                let mut fields = Map::new();
                for (c, text) in values {
                    if c == INDEX_COL {
                        continue;
                    }
                    let ty = shape
                        .iter()
                        .find(|(n, _)| n == c)
                        .map_or("mixed", |(_, t)| t.as_str());
                    fields.insert(c.clone(), scope.typed(text.as_deref(), ty, None)?);
                }
                elements_mut(target)
                    .ok_or_else(gone)?
                    .push(json!({"mapValue": {"fields": fields}}));
            }
            (Layout::Records, GridOp::Update { set, key, .. }) => {
                let shape = union_shape(elements(target).iter().filter_map(map_fields));
                let items = elements_mut(target).ok_or_else(gone)?;
                let i = index(key, items.len())?;
                let fields = fields_mut(&mut items[i]).ok_or_else(gone)?;
                for (c, text) in set {
                    if c == INDEX_COL {
                        return Err("An element's position can't be edited.".into());
                    }
                    let old = fields.get(c).cloned();
                    let ty = match old.as_ref().map(type_name) {
                        Some(t) if t != "null" => t,
                        _ => shape
                            .iter()
                            .find(|(n, _)| n == c)
                            .map_or("mixed", |(_, t)| t.as_str()),
                    };
                    fields.insert(c.clone(), scope.typed(text.as_deref(), ty, old.as_ref())?);
                }
            }
            (Layout::List | Layout::Records, GridOp::Delete { key, .. }) => {
                let items = elements_mut(target).ok_or_else(gone)?;
                let i = index(key, items.len())?;
                items.remove(i);
            }
        }
        let after = root
            .pointer("/mapValue/fields")
            .cloned()
            .unwrap_or(json!({}));
        let (b, a) = (
            before.as_object().cloned().unwrap_or_default(),
            after.as_object().cloned().unwrap_or_default(),
        );
        let mut mask: Vec<String> = Vec::new();
        let mut changed = Map::new();
        for (k, v) in &a {
            if b.get(k) != Some(v) {
                mask.push(mask_seg(k));
                changed.insert(k.clone(), v.clone());
            }
        }
        for k in b.keys() {
            if !a.contains_key(k) {
                mask.push(mask_seg(k));
            }
        }
        // (An empty mask would replace the whole document.)
        if mask.is_empty() {
            return Ok(0);
        }
        let name = format!("{}/{doc}", self.root(database));
        let mut write = json!({
            "update": {"name": name, "fields": changed},
            "updateMask": {"fieldPaths": mask},
        });
        // Only if nobody changed the document since it was read.
        if let Some(t) = d.get("updateTime") {
            write["currentDocument"] = json!({"updateTime": t});
        }
        self.commit(database, vec![write]).await.map_err(|e| {
            if e.contains("FAILED_PRECONDITION") {
                "The document changed elsewhere while you were editing: reload and try again."
                    .to_string()
            } else {
                e
            }
        })?;
        Ok(1)
    }

    /// One grid change to a collection's documents.
    async fn collection_op(
        &self,
        database: &str,
        table: &str,
        target: (&str, &str, bool),
        op: &GridOp,
    ) -> DbResult<u64> {
        let (parent, id, group) = target;
        let scope = self.scope(database);
        let shape = self.shape(database, table).await?;
        let ty = |c: &str| {
            shape
                .iter()
                .find(|(n, _)| n == c)
                .map(|(_, t)| t.clone())
                .unwrap_or_else(|| "mixed".into())
        };
        let doc_of = |key: &[(String, Option<String>)]| -> DbResult<String> {
            let k = key
                .iter()
                .find(|(c, _)| c == ID_COL || c == PATH_COL)
                .and_then(|(_, v)| v.clone())
                .ok_or("this row has no document id")?;
            Ok(if group {
                k
            } else if parent.is_empty() {
                format!("{id}/{k}")
            } else {
                format!("{parent}/{id}/{k}")
            })
        };
        match op {
            GridOp::Insert { values, .. } => {
                if group {
                    return Err(
                        "A collection group spans many collections: open one of them to add a \
                         document."
                            .into(),
                    );
                }
                let mut doc_id = String::new();
                let mut fields = Map::new();
                for (c, text) in values {
                    if c == ID_COL {
                        doc_id = text.clone().unwrap_or_default().trim().to_string();
                        continue;
                    }
                    // A cell left alone isn't a field.
                    let Some(text) = text else { continue };
                    fields.insert(c.clone(), scope.typed(Some(text), &ty(c), None)?);
                }
                if doc_id.contains('/') {
                    return Err("A document id can't contain “/”.".into());
                }
                if doc_id.is_empty() {
                    doc_id = auto_id();
                }
                let doc = doc_of(&[(ID_COL.to_string(), Some(doc_id.clone()))])?;
                self.commit(
                    database,
                    vec![json!({
                        "update": {
                            "name": format!("{}/{doc}", self.root(database)),
                            "fields": fields,
                        },
                        "currentDocument": {"exists": false},
                    })],
                )
                .await
                .map_err(|e| {
                    if e.contains("ALREADY_EXISTS") {
                        format!("A document with the id “{doc_id}” already exists.")
                    } else {
                        e
                    }
                })?;
                Ok(1)
            }
            GridOp::Update { set, key, .. } => {
                let doc = doc_of(key)?;
                if set.iter().any(|(c, _)| c == ID_COL || c == PATH_COL) {
                    return Err(
                        "A document's id can't be changed. Add a document with the new id and \
                         delete this one."
                            .into(),
                    );
                }
                // The values being replaced say which type to keep.
                let old = self.get_doc(database, &doc).await?;
                let old_fields = old.get("fields").and_then(Value::as_object);
                let mut fields = Map::new();
                let mut mask = Vec::new();
                for (c, text) in set {
                    let before = old_fields.and_then(|f| f.get(c));
                    let t = match before.map(type_name) {
                        Some(t) if t != "null" => t.to_string(),
                        _ => ty(c),
                    };
                    fields.insert(c.clone(), scope.typed(text.as_deref(), &t, before)?);
                    mask.push(mask_seg(c));
                }
                self.commit(
                    database,
                    vec![json!({
                        "update": {
                            "name": format!("{}/{doc}", self.root(database)),
                            "fields": fields,
                        },
                        "updateMask": {"fieldPaths": mask},
                        "currentDocument": {"exists": true},
                    })],
                )
                .await
                .map_err(|e| {
                    if e.contains("NOT_FOUND") {
                        format!("The document {doc} no longer exists (deleted elsewhere?)")
                    } else {
                        e
                    }
                })?;
                Ok(1)
            }
            GridOp::Delete { key, .. } => {
                let doc = doc_of(key)?;
                self.commit(
                    database,
                    vec![json!({"delete": format!("{}/{doc}", self.root(database))})],
                )
                .await?;
                Ok(1)
            }
        }
    }

    async fn grid_op(&self, op: GridOp) -> DbResult<u64> {
        let (schema, table) = match &op {
            GridOp::Insert { schema, table, .. }
            | GridOp::Update { schema, table, .. }
            | GridOp::Delete { schema, table, .. } => (
                schema.clone().unwrap_or_else(|| self.current()),
                table.clone(),
            ),
        };
        let n = match parse_target(&table)? {
            Target::Collection { parent, id, group } => {
                self.collection_op(&schema, &table, (&parent, &id, group), &op)
                    .await?
            }
            Target::Fields { doc, path } => self.nested_op(&schema, &doc, &path, &op).await?,
        };
        // New fields are new columns.
        self.0
            .shapes
            .lock()
            .unwrap()
            .remove(&format!("{schema}|{table}"));
        Ok(n)
    }

    /// Delete every document of a collection, 300 at a time. Collections
    /// below those documents stay (Firestore never deletes them along).
    async fn delete_all(&self, database: &str, table: &str) -> DbResult<u64> {
        let Target::Collection {
            parent,
            id,
            group: false,
        } = parse_target(table)?
        else {
            return Err("Only a single collection can be emptied.".into());
        };
        let (url, mut q) = self.query_base(database, &parent, &id, false);
        q["select"] = json!({"fields": [field_ref("__name__")]});
        q["limit"] = json!(300);
        let mut n = 0u64;
        loop {
            let docs = self.run_query(&url, q.clone(), database).await?;
            let writes: Vec<Value> = docs
                .iter()
                .filter_map(|d| d.get("name"))
                .map(|name| json!({"delete": name}))
                .collect();
            if writes.is_empty() {
                break;
            }
            n += writes.len() as u64;
            self.commit(database, writes).await?;
        }
        self.0
            .shapes
            .lock()
            .unwrap()
            .remove(&format!("{database}|{table}"));
        Ok(n)
    }

    /// Run an editor call; rows as JSON objects.
    async fn run_call(&self, src: &str, limit: i64) -> DbResult<Vec<Value>> {
        let database = self.current();
        let scope = self.scope(&database);
        // The sidebar's Truncate / Delete arrive as the SQL every engine
        // gets: a collection is gone once its documents are.
        let upper = src.trim_start().to_uppercase();
        if upper.starts_with("TRUNCATE TABLE ") || upper.starts_with("DROP TABLE ") {
            let (db_name, table) = sql_target(src).ok_or("no collection named")?;
            let n = self
                .delete_all(db_name.as_deref().unwrap_or(&database), &table)
                .await?;
            return Ok(vec![json!({
                "result": format!("{n} document{} deleted from {table}", if n == 1 { "" } else { "s" })
            })]);
        }
        if upper.starts_with("ALTER TABLE ") {
            return Err("Firestore can't rename a collection.".into());
        }
        let call = parse_call(src, &scope)?;
        let one = |text: String| vec![json!({"result": text})];
        let Some((kind, path)) = call.source else {
            return match call.chain.first().map(|(m, _)| m.as_str()) {
                Some("listCollections") => Ok(self
                    .collection_ids(&database, "", 10_000)
                    .await?
                    .into_iter()
                    .map(|c| json!({"collection": c}))
                    .collect()),
                _ => Err(
                    "Start with db.collection(\"…\"), db.collectionGroup(\"…\") or db.doc(\"…\")"
                        .into(),
                ),
            };
        };
        let text_arg = |args: &[Value], i: usize, what: &str| match args.get(i).map(display) {
            Some(Value::String(s)) => Ok(s),
            _ => Err(format!("{what}: expected text in quotes")),
        };
        // update({"a.b": 1}): dotted keys are paths; deleteField() removes.
        let split_update = |arg: Option<&Value>| -> DbResult<(Map<String, Value>, Vec<String>)> {
            let fields = arg
                .and_then(map_fields)
                .ok_or("update(): expected an object")?;
            let mut out = Map::new();
            let mut mask = Vec::new();
            for (k, v) in fields {
                let segs = split_field_path(k);
                mask.push(
                    segs.iter()
                        .map(|s| mask_seg(s))
                        .collect::<Vec<_>>()
                        .join("."),
                );
                if v == &delete_marker() {
                    continue;
                }
                // Nest the value under its path.
                let mut cur = &mut out;
                for (i, s) in segs.iter().enumerate() {
                    if i + 1 == segs.len() {
                        cur.insert(s.clone(), v.clone());
                        break;
                    }
                    let next = cur.entry(s.clone()).or_insert_with(empty_map);
                    if type_name(next) != "map" {
                        *next = empty_map();
                    }
                    cur = fields_mut(next).ok_or("bad field path")?;
                }
            }
            Ok((out, mask))
        };
        if kind == "doc" {
            if path.split('/').count() % 2 != 0 {
                return Err(format!("“{path}” is not a document path"));
            }
            let name = format!("{}/{path}", self.root(&database));
            let (method, args) = call
                .chain
                .first()
                .cloned()
                .unwrap_or_else(|| ("get".into(), Vec::new()));
            return match method.as_str() {
                "get" => {
                    let d = self.get_doc(&database, &path).await?;
                    let mut row = Map::new();
                    row.insert(ID_COL.into(), json!(path.rsplit('/').next()));
                    for (k, v) in d
                        .get("fields")
                        .and_then(Value::as_object)
                        .into_iter()
                        .flatten()
                    {
                        row.insert(k.clone(), display(v));
                    }
                    Ok(vec![Value::Object(row)])
                }
                "listCollections" => Ok(self
                    .collection_ids(&database, &path, 10_000)
                    .await?
                    .into_iter()
                    .map(|c| json!({"collection": c}))
                    .collect()),
                "set" => {
                    let fields = args
                        .first()
                        .and_then(map_fields)
                        .ok_or("set(): expected an object")?
                        .clone();
                    let merge = args
                        .get(1)
                        .map(display)
                        .and_then(|o| o.get("merge").and_then(Value::as_bool))
                        .unwrap_or(false);
                    let mask: Vec<String> = fields.keys().map(|k| mask_seg(k)).collect();
                    let mut w = json!({"update": {"name": name, "fields": fields}});
                    if merge {
                        w["updateMask"] = json!({"fieldPaths": mask});
                    }
                    self.commit(&database, vec![w]).await?;
                    Ok(one(format!("{path} written")))
                }
                "update" => {
                    let (fields, mask) = split_update(args.first())?;
                    self.commit(
                        &database,
                        vec![json!({
                            "update": {"name": name, "fields": fields},
                            "updateMask": {"fieldPaths": mask},
                            "currentDocument": {"exists": true},
                        })],
                    )
                    .await
                    .map_err(|e| {
                        if e.contains("NOT_FOUND") {
                            format!("{path} doesn't exist (update() changes existing documents)")
                        } else {
                            e
                        }
                    })?;
                    Ok(one(format!("{path} updated")))
                }
                "delete" => {
                    self.commit(&database, vec![json!({"delete": name})])
                        .await?;
                    Ok(one(format!("{path} deleted")))
                }
                m => Err(format!("doc().{m}() isn't supported")),
            };
        }
        let group = kind == "collectionGroup";
        let (parent, id) = if group {
            if path.contains('/') {
                return Err("collectionGroup() takes a collection id, not a path".into());
            }
            (String::new(), path.clone())
        } else {
            let parts: Vec<&str> = path.split('/').collect();
            if parts.len().is_multiple_of(2) {
                return Err(format!("“{path}” is not a collection path"));
            }
            (
                parts[..parts.len() - 1].join("/"),
                parts[parts.len() - 1].to_string(),
            )
        };
        let (url, mut q) = self.query_base(&database, &parent, &id, group);
        let mut filters = Vec::new();
        let mut order = Vec::new();
        let mut cap = limit.clamp(1, 100_000);
        let mut terminal = "get".to_string();
        for (method, args) in &call.chain {
            match method.as_str() {
                "where" => {
                    let field = text_arg(args, 0, "where()")?;
                    let op = op_name(&text_arg(args, 1, "where()")?)?;
                    let value = args.get(2).ok_or("where(field, op, value)")?.clone();
                    let (field, value) = if field == "__name__" || field == "documentId" {
                        let v = match display(&value) {
                            Value::String(s) if type_name(&value) == "string" => {
                                self.name_value(&database, &parent, &id, group, &s)
                            }
                            _ => value,
                        };
                        ("__name__".to_string(), v)
                    } else {
                        (field, value)
                    };
                    filters.push(field_filter(&field, op, value));
                }
                "orderBy" => {
                    let field = text_arg(args, 0, "orderBy()")?;
                    let desc = args
                        .get(1)
                        .map(display)
                        .and_then(|d| d.as_str().map(|s| s.eq_ignore_ascii_case("desc")))
                        .unwrap_or(false);
                    order.push(json!({
                        "field": field_ref(if field == "documentId" { "__name__" } else { &field }),
                        "direction": if desc { "DESCENDING" } else { "ASCENDING" },
                    }));
                }
                "limit" => {
                    let n = args.first().map(display).and_then(|v| v.as_i64());
                    cap = cap.min(n.ok_or("limit(n)")?.max(0));
                }
                "offset" => {
                    let n = args.first().map(display).and_then(|v| v.as_i64());
                    q["offset"] = json!(n.ok_or("offset(n)")?.max(0));
                }
                "select" => {
                    let fields: Vec<Value> = args
                        .iter()
                        .filter_map(|a| display(a).as_str().map(field_ref))
                        .collect();
                    q["select"] = json!({"fields": fields});
                }
                "get" | "count" => terminal = method.clone(),
                "add" => {
                    if group {
                        return Err("add() needs one collection, not a collection group".into());
                    }
                    let fields = args
                        .first()
                        .and_then(map_fields)
                        .ok_or("add(): expected an object")?;
                    let new_id = auto_id();
                    self.commit(
                        &database,
                        vec![json!({
                            "update": {
                                "name": format!("{}/{path}/{new_id}", self.root(&database)),
                                "fields": fields,
                            },
                            "currentDocument": {"exists": false},
                        })],
                    )
                    .await?;
                    self.0
                        .shapes
                        .lock()
                        .unwrap()
                        .remove(&format!("{database}|{path}"));
                    return Ok(one(format!("{path}/{new_id} added")));
                }
                m => {
                    return Err(format!(
                        "{m}() isn't supported (where, orderBy, limit, offset, select, get, \
                         count, add)"
                    ));
                }
            }
        }
        if let Some(w) = all_of(filters) {
            q["where"] = w;
        }
        if !order.is_empty() {
            q["orderBy"] = json!(order);
        }
        if terminal == "count" {
            let n = self.run_count(&url, q).await?;
            return Ok(vec![json!({"count": n})]);
        }
        q["limit"] = json!(cap);
        let docs = self.run_query(&url, q, &database).await?;
        let id_col = if group { PATH_COL } else { ID_COL };
        Ok(docs
            .iter()
            .map(|d| {
                let name = short_ref(d.get("name").and_then(Value::as_str).unwrap_or(""));
                let mut row = Map::new();
                row.insert(
                    id_col.into(),
                    json!(if group {
                        name
                    } else {
                        name.rsplit('/').next().unwrap_or("")
                    }),
                );
                for (k, v) in d
                    .get("fields")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    row.insert(k.clone(), display(v));
                }
                Value::Object(row)
            })
            .collect())
    }
}

/// `… TABLE "db"."name" …` → (db, name), as the app quotes them.
fn sql_target(sql: &str) -> Option<(Option<String>, String)> {
    let mut parts: Vec<String> = Vec::new();
    let mut rest = &sql[sql.find('"')?..];
    loop {
        let mut out = String::new();
        let mut chars = rest[1..].char_indices();
        let end = loop {
            let (i, c) = chars.next()?;
            if c == '"' {
                if rest[1 + i + 1..].starts_with('"') {
                    out.push('"');
                    chars.next();
                    continue;
                }
                break 1 + i + 1;
            }
            out.push(c);
        };
        parts.push(out);
        rest = &rest[end..];
        match rest.strip_prefix('.') {
            Some(r) if r.starts_with('"') => rest = r,
            _ => break,
        }
    }
    let table = parts.pop()?;
    Some((parts.pop(), table))
}

/// A grid filter applied to rows already in memory (nested tables).
pub(super) fn keep_row(row: &Value, terms: &[FilterTerm]) -> bool {
    terms.iter().all(|t| {
        let cell = row.get(&t.column).unwrap_or(&Value::Null);
        let text = crate::grid::cell_text(Engine::Firestore.dialect(), cell).to_lowercase();
        let want = t.value.to_lowercase();
        let num = |s: &str| s.trim().parse::<f64>().ok();
        let cmp = || match (num(&text), num(&want)) {
            (Some(a), Some(b)) => a.partial_cmp(&b),
            _ => Some(text.cmp(&want)),
        };
        use std::cmp::Ordering::*;
        match t.op {
            FilterOp::Eq => text == want,
            FilterOp::Ne => text != want,
            FilterOp::Lt => cmp() == Some(Less),
            FilterOp::Gt => cmp() == Some(Greater),
            FilterOp::Le => matches!(cmp(), Some(Less | Equal)),
            FilterOp::Ge => matches!(cmp(), Some(Greater | Equal)),
            FilterOp::IsNull => cell.is_null(),
            FilterOp::IsNotNull => !cell.is_null(),
            FilterOp::Contains | FilterOp::Like | FilterOp::ILike => {
                text.contains(want.trim_matches('%'))
            }
            FilterOp::NotContains => !text.contains(&want),
            FilterOp::HasPrefix => text.starts_with(&want),
            FilterOp::HasSuffix => text.ends_with(&want),
            FilterOp::In | FilterOp::NotIn => {
                let hit = crate::filter::split_list(&t.value)
                    .iter()
                    .any(|x| x.to_lowercase() == text);
                hit == (t.op == FilterOp::In)
            }
            FilterOp::Between => match crate::filter::split_list(&t.value).as_slice() {
                [lo, hi] => {
                    let (lo, hi) = (lo.to_lowercase(), hi.to_lowercase());
                    match (num(&text), num(&lo), num(&hi)) {
                        (Some(v), Some(a), Some(b)) => v >= a && v <= b,
                        _ => text >= lo && text <= hi,
                    }
                }
                _ => true,
            },
        }
    })
}

pub(super) fn sort_rows(rows: &mut [Value], order: Option<&str>) {
    let keys = sort_keys(order);
    if keys.is_empty() {
        return;
    }
    rows.sort_by(|a, b| {
        for (k, desc) in &keys {
            let (x, y) = (
                a.get(k).unwrap_or(&Value::Null),
                b.get(k).unwrap_or(&Value::Null),
            );
            let o = match (x.as_f64(), y.as_f64()) {
                (Some(p), Some(q)) => p.partial_cmp(&q).unwrap_or(std::cmp::Ordering::Equal),
                _ => crate::grid::cell_text(Engine::Firestore.dialect(), x)
                    .cmp(&crate::grid::cell_text(Engine::Firestore.dialect(), y)),
            };
            if o != std::cmp::Ordering::Equal {
                return if *desc { o.reverse() } else { o };
            }
        }
        std::cmp::Ordering::Equal
    });
}

impl Driver for Firestore {
    fn engine(&self) -> Engine {
        Engine::Firestore
    }
    fn default_schema(&self) -> Option<String> {
        Some(self.current())
    }
    fn row_key(&self) -> bool {
        false
    }
    fn version(&self) -> Fut<String> {
        let this = self.clone();
        Box::pin(async move {
            Ok(match this.0.auth {
                Auth::Emulator => format!("Cloud Firestore emulator ({})", this.0.project),
                _ => format!("Cloud Firestore ({})", this.0.project),
            })
        })
    }
    fn databases(&self) -> Fut<Vec<String>> {
        self.schemas()
    }
    fn schemas(&self) -> Fut<Vec<String>> {
        let this = self.clone();
        Box::pin(async move {
            let cur = this.current();
            if matches!(this.0.auth, Auth::Emulator) {
                return Ok(vec![cur]);
            }
            // Listing needs a project-level permission many keys lack: the
            // database being used is always offered.
            let listed = {
                let this = this.clone();
                db::run_logged(
                    "list databases".into(),
                    crate::console::Source::Meta,
                    async move {
                        let url = format!(
                            "{}/projects/{}/databases",
                            this.0.base,
                            url_seg(&this.0.project)
                        );
                        this.call(url, None).await
                    },
                )
                .await
            };
            let mut names: Vec<String> = listed
                .ok()
                .and_then(|v| v.get("databases").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|d| d.get("name").and_then(Value::as_str))
                .filter_map(|n| n.rsplit('/').next().map(str::to_string))
                .collect();
            if !names.contains(&cur) {
                names.push(cur);
            }
            names.sort();
            Ok(names)
        })
    }
    fn objects(&self, schema: String) -> Fut<ObjectTree> {
        let this = self.clone();
        Box::pin(async move {
            *this.0.current.lock().unwrap() = schema.clone();
            let label = format!("listCollectionIds ({schema})");
            db::run_logged(label, crate::console::Source::Meta, async move {
                let mut tables = this.collection_ids(&schema, "", 10_000).await?;
                tables.sort();
                Ok(ObjectTree {
                    tables,
                    ..Default::default()
                })
            })
            .await
        })
    }
    fn columns(&self, schema: String, table: String) -> Fut<Vec<GridColumnMeta>> {
        let this = self.clone();
        Box::pin(async move {
            let target = parse_target(&table)?;
            let label = match &target {
                Target::Collection { .. } => format!("sample {table} (limit {SAMPLE})"),
                Target::Fields { doc, .. } => format!("get {doc}"),
            };
            db::run_logged(label, crate::console::Source::Meta, async move {
                match target {
                    Target::Collection { .. } => {
                        this.0
                            .shapes
                            .lock()
                            .unwrap()
                            .remove(&format!("{schema}|{table}"));
                        Ok(this
                            .shape(&schema, &table)
                            .await?
                            .into_iter()
                            .map(|(name, ty)| {
                                if ty == "id" {
                                    meta(&name, "string", true)
                                } else {
                                    meta(&name, &ty, false)
                                }
                            })
                            .collect())
                    }
                    Target::Fields { doc, path } => Ok(this.nested(&schema, &doc, &path).await?.0),
                }
            })
            .await
        })
    }
    fn count(&self, schema: String, table: String, filter: Option<WhereClause>) -> Fut<i64> {
        let this = self.clone();
        Box::pin(async move {
            let label = format!("count {table}");
            db::run_logged(label, crate::console::Source::Data, async move {
                match parse_target(&table)? {
                    Target::Collection { parent, id, group } => {
                        let shape = this.shape(&schema, &table).await?;
                        let (url, mut q) = this.query_base(&schema, &parent, &id, group);
                        if let Some(w) =
                            this.where_of(&schema, (&parent, &id, group), &filter, &shape)?
                        {
                            q["where"] = w;
                        }
                        this.run_count(&url, q).await
                    }
                    Target::Fields { doc, path } => {
                        let (_, rows) = this.nested(&schema, &doc, &path).await?;
                        let terms = filter.map(|f| f.terms).unwrap_or_default();
                        Ok(rows.iter().filter(|r| keep_row(r, &terms)).count() as i64)
                    }
                }
            })
            .await
        })
    }
    fn window(&self, req: WindowReq) -> Fut<Vec<Value>> {
        let this = self.clone();
        Box::pin(async move {
            let label = format!(
                "query {} offset {} limit {}",
                req.table, req.offset, req.limit
            );
            db::run_logged(label, crate::console::Source::Data, async move {
                let cap = req.limit.max(0);
                let skip = req.offset.max(0);
                match parse_target(&req.table)? {
                    Target::Collection { parent, id, group } => {
                        let shape = this.shape(&req.schema, &req.table).await?;
                        let (url, mut q) = this.query_base(&req.schema, &parent, &id, group);
                        if let Some(w) =
                            this.where_of(&req.schema, (&parent, &id, group), &req.filter, &shape)?
                        {
                            q["where"] = w;
                        }
                        let order = Self::order_of(req.order_by.as_deref());
                        if !order.is_empty() {
                            q["orderBy"] = json!(order);
                        }
                        // A whole collection (an export) comes in pages.
                        let mut rows = Vec::new();
                        while (rows.len() as i64) < cap {
                            let page = PAGE.min(cap - rows.len() as i64);
                            let mut q = q.clone();
                            q["limit"] = json!(page);
                            let at = skip + rows.len() as i64;
                            if at > 0 {
                                q["offset"] = json!(at);
                            }
                            let docs = this.run_query(&url, q, &req.schema).await?;
                            rows.extend(docs.iter().map(|d| Self::doc_row(d, &shape)));
                            if (docs.len() as i64) < page {
                                break;
                            }
                        }
                        Ok(rows)
                    }
                    Target::Fields { doc, path } => {
                        let (_, mut rows) = this.nested(&req.schema, &doc, &path).await?;
                        let terms = req.filter.map(|f| f.terms).unwrap_or_default();
                        rows.retain(|r| keep_row(r, &terms));
                        sort_rows(&mut rows, req.order_by.as_deref());
                        Ok(rows
                            .into_iter()
                            .skip(skip as usize)
                            .take(cap as usize)
                            .collect())
                    }
                }
            })
            .await
        })
    }
    fn query_rows(&self, sql: String, limit: i64) -> Fut<Vec<Value>> {
        let this = self.clone();
        Box::pin(async move {
            let src = super::trim_sql(&sql);
            let label = src.clone();
            let rows = db::run_logged(label, crate::console::Source::Data, async move {
                this.run_call(&src, limit).await
            })
            .await?;
            Ok(super::uniform_rows(rows))
        })
    }
    fn query_columns(&self, sql: String) -> Fut<Vec<String>> {
        let this = self.clone();
        Box::pin(async move {
            let rows = db::run_db(async move { this.run_call(&sql, 1).await }).await;
            Ok(rows
                .ok()
                .and_then(|r| r.first().and_then(|r| r.as_object().cloned()))
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_else(|| vec!["result".into()]))
        })
    }
    fn exec(&self, sql: String) -> Fut<u64> {
        let f = self.query_rows(sql, i64::MAX);
        Box::pin(async move { Ok(f.await?.len() as u64) })
    }
    fn batch(&self, stmts: Vec<Stmt>) -> Fut<u64> {
        let this = self.clone();
        Box::pin(db::run_db(async move {
            // Elements are addressed by position: change them first, then
            // remove from the end, then append, so no position moves under
            // a later statement.
            let mut ops: Vec<(Stmt, Option<GridOp>)> = stmts
                .into_iter()
                .map(|s| {
                    let op = super::parse_grid_stmt(&s);
                    (s, op)
                })
                .collect();
            let rank = |op: &Option<GridOp>| match op {
                Some(GridOp::Update { .. }) => (0, 0),
                Some(GridOp::Delete { key, .. }) => (
                    1,
                    -key.iter()
                        .find(|(c, _)| c == INDEX_COL)
                        .and_then(|(_, v)| v.as_deref()?.parse::<i64>().ok())
                        .unwrap_or(0),
                ),
                Some(GridOp::Insert { .. }) => (2, 0),
                None => (3, 0),
            };
            ops.sort_by_key(|(_, op)| rank(op));
            let mut n = 0;
            for (st, op) in ops {
                let started = std::time::Instant::now();
                let r = match op {
                    Some(op) => this.grid_op(op).await,
                    None => this
                        .run_call(&st.sql, i64::MAX)
                        .await
                        .map(|r| r.len() as u64),
                };
                crate::console::record(
                    &st.sql,
                    started,
                    crate::console::Source::Data,
                    r.as_ref().err().map(String::as_str),
                );
                n += r?;
            }
            Ok(n)
        }))
    }
    fn script(&self, _kind: ObjKind, schema: String, name: String, which: Script) -> Fut<String> {
        let this = self.clone();
        Box::pin(async move {
            let target = match parse_target(&name) {
                Ok(Target::Collection {
                    id, group: true, ..
                }) => {
                    format!("db.collectionGroup({})", json!(id))
                }
                _ => format!("db.collection({})", json!(name)),
            };
            let fields = || async {
                let shape = this.shape(&schema, &name).await.unwrap_or_default();
                shape
                    .into_iter()
                    .filter(|(_, t)| t != "id")
                    .map(|(k, t)| format!("  {}: {}", json!(k), placeholder(&t)))
                    .collect::<Vec<_>>()
                    .join(",\n")
            };
            Ok(match which {
                Script::Select => format!("{target}.limit(100)"),
                Script::Insert => format!("{target}.add({{\n{}\n}})", fields().await),
                Script::Update => format!("db.doc(\"{name}/DOCUMENT_ID\").update({{\n  \n}})"),
                Script::Delete => format!("db.doc(\"{name}/DOCUMENT_ID\").delete()"),
                Script::Drop | Script::Truncate => format!(
                    "// Firestore has no call that empties a collection: delete its documents.\n\
                     {target}.limit(100)"
                ),
                _ => format!(
                    "// A collection exists once it holds a document.\n{target}.add({{\n{}\n}})",
                    fields().await
                ),
            })
        })
    }
    /// A collection query that returns whole documents edits like its grid.
    fn edit_source(
        &self,
        sql: String,
        _schema: String,
        result: Vec<String>,
    ) -> Fut<Result<crate::db::EditSource, String>> {
        let database = self.current();
        let call = parse_call(&super::trim_sql(&sql), &self.scope(&database));
        let table = match &call {
            Ok(Call {
                source: Some((kind, path)),
                chain,
            }) if kind != "doc"
                && chain.iter().all(|(m, _)| {
                    matches!(m.as_str(), "where" | "orderBy" | "limit" | "offset" | "get")
                }) =>
            {
                if kind == "collectionGroup" {
                    format!("**/{path}")
                } else {
                    esc_doc(path)
                }
            }
            _ => {
                return Box::pin(async {
                    Ok(Err(
                        "read-only: only collection queries can be edited".to_string()
                    ))
                });
            }
        };
        let cols = self.columns(database.clone(), table.clone());
        Box::pin(async move {
            let metas = cols.await?;
            let columns: Vec<Option<GridColumnMeta>> = result
                .iter()
                .map(|r| metas.iter().find(|m| &m.name == r).cloned())
                .collect();
            let Some(key) = result.iter().position(|r| r == ID_COL || r == PATH_COL) else {
                return Ok(Err("read-only: no document id in the result".to_string()));
            };
            Ok(Ok(crate::db::EditSource {
                schema: database,
                table,
                columns,
                key: vec![key],
                engine: Engine::Firestore,
            }))
        })
    }
    fn sessions(&self) -> Fut<Vec<Value>> {
        Box::pin(async { Err("Cloud Firestore has no process list".to_string()) })
    }
    fn firestore(&self) -> Option<&Firestore> {
        Some(self)
    }
    fn document(&self, schema: String, doc: String) -> Fut<Value> {
        let this = self.clone();
        Box::pin(db::run_db(async move {
            let cached = this
                .0
                .docs
                .lock()
                .unwrap()
                .get(&format!("{schema}|{doc}"))
                .cloned();
            let (d, collections) = match cached {
                Some(d) => (d, this.collection_ids(&schema, &doc, 1000).await?),
                None => {
                    let (d, c) = futures::join!(
                        this.get_doc(&schema, &doc),
                        this.collection_ids(&schema, &doc, 1000)
                    );
                    (d?, c?)
                }
            };
            Ok(json!({
                "path": doc,
                "fields": d.get("fields").cloned().unwrap_or(json!({})),
                "createTime": d.get("createTime"),
                "updateTime": d.get("updateTime"),
                "collections": collections,
            }))
        }))
    }
}

fn placeholder(t: &str) -> &'static str {
    match t {
        "integer" => "0",
        "double" => "0.0",
        "boolean" => "false",
        "timestamp" => "new Date()",
        "map" => "{}",
        "array" => "[]",
        "reference" => "doc(\"collection/id\")",
        "geopoint" => "GeoPoint(0, 0)",
        "null" => "null",
        _ => "\"\"",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            root: "projects/p/databases/(default)/documents".into(),
        }
    }

    #[test]
    fn table_names_are_paths() {
        assert_eq!(
            parse_target("users/ada/orders").unwrap(),
            Target::Collection {
                parent: "users/ada".into(),
                id: "orders".into(),
                group: false
            }
        );
        assert_eq!(
            parse_target("**/orders").unwrap(),
            Target::Collection {
                parent: "".into(),
                id: "orders".into(),
                group: true
            }
        );
        assert_eq!(
            parse_target("users/a%23b#items.0.`x.y`").unwrap(),
            Target::Fields {
                doc: "users/a#b".into(),
                path: vec!["items".into(), "0".into(), "x.y".into()]
            }
        );
        assert_eq!(
            fields_table("users/a#b", &["items".into(), "x.y".into()]),
            "users/a%23b#items.`x.y`"
        );
        assert!(parse_target("users/ada").is_err());
        assert!(parse_target("users#x").is_err());
    }

    #[test]
    fn double_click_drills_into_what_is_nested() {
        let cols: Vec<String> = [ID_COL, "name", "address"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let row = vec![json!("ada"), json!("Ada"), json!({"city": "London"})];
        assert_eq!(drill("users", &cols, &row, 0).unwrap(), "users/ada#");
        assert_eq!(drill("users", &cols, &row, 1), None);
        assert_eq!(drill("users", &cols, &row, 2).unwrap(), "users/ada#address");
        let cols: Vec<String> = [FIELD_COL, TYPE_COL, VALUE_COL]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let row = vec![json!("items"), json!("array"), json!([{"sku": 1}])];
        assert_eq!(
            drill("users/ada#", &cols, &row, 2).unwrap(),
            "users/ada#items"
        );
        let cols: Vec<String> = [INDEX_COL, "sku", "dims"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let row = vec![json!(1), json!("x"), json!({"w": 2})];
        assert_eq!(
            drill("users/ada#items", &cols, &row, 2).unwrap(),
            "users/ada#items.1.dims"
        );
        assert_eq!(
            drill("users/ada#items", &cols, &row, 0).unwrap(),
            "users/ada#items.1"
        );
        assert_eq!(drill("users/ada#items", &cols, &row, 1), None);
        let c = crumbs("users/ada/orders/o1#items.1");
        let labels: Vec<&str> = c.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["users", "ada", "orders", "o1", "items", "1"]);
        assert_eq!(c[1].1.as_deref(), Some("users/ada#"));
        assert_eq!(c[2].1.as_deref(), Some("users/ada/orders"));
        assert_eq!(c[5].1, None);
    }

    #[test]
    fn values_keep_their_firestore_types() {
        let s = scope();
        assert_eq!(
            s.typed(Some("42"), "integer", None).unwrap(),
            json!({"integerValue": "42"})
        );
        assert!(s.typed(Some("4x"), "integer", None).is_err());
        assert_eq!(
            s.typed(Some("2026-01-31 12:00:00"), "timestamp", None)
                .unwrap(),
            json!({"timestampValue": "2026-01-31T12:00:00Z"})
        );
        assert_eq!(
            s.typed(Some("users/ada"), "reference", None).unwrap(),
            json!({"referenceValue": "projects/p/databases/(default)/documents/users/ada"})
        );
        assert_eq!(
            s.typed(Some("51.5, -0.12"), "geopoint", None).unwrap(),
            json!({"geoPointValue": {"latitude": 51.5, "longitude": -0.12}})
        );
        assert_eq!(
            s.typed(Some("\\xdead"), "bytes", None).unwrap(),
            json!({"bytesValue": "3q0="})
        );
        assert_eq!(
            s.typed(None, "string", None).unwrap(),
            json!({"nullValue": null})
        );
        // JSON edited in place keeps the types that JSON can't spell.
        let old = json!({"mapValue": {"fields": {
            "at": {"timestampValue": "2020-01-01T00:00:00Z"},
            "owner": {"referenceValue": "projects/p/databases/(default)/documents/users/ada"},
            "price": {"doubleValue": 2.5},
        }}});
        let shown = display(&old);
        assert_eq!(shown["owner"], json!("users/ada"));
        let mut edited = shown.clone();
        edited["price"] = json!(3);
        edited["note"] = json!("x");
        let back = s.decode_json(&edited, Some(&old)).unwrap();
        assert_eq!(type_name(&back["mapValue"]["fields"]["at"]), "timestamp");
        assert_eq!(type_name(&back["mapValue"]["fields"]["owner"]), "reference");
        assert_eq!(
            back["mapValue"]["fields"]["price"],
            json!({"doubleValue": 3.0})
        );
        assert_eq!(type_name(&back["mapValue"]["fields"]["note"]), "string");
        assert_eq!(
            s.infer("{\"$geo\": [1, 2]}", None).unwrap(),
            json!({"geoPointValue": {"latitude": 1.0, "longitude": 2.0}})
        );
        assert_eq!(
            s.infer("hello", None).unwrap(),
            json!({"stringValue": "hello"})
        );
    }

    #[test]
    fn editor_calls_parse() {
        let s = scope();
        let c = parse_call(
            "db.collection('users').where('age', '>=', 30).orderBy('age', 'desc').limit(5)",
            &s,
        )
        .unwrap();
        assert_eq!(c.source, Some(("collection".into(), "users".into())));
        assert_eq!(c.chain.len(), 3);
        assert_eq!(c.chain[0].1[2], json!({"integerValue": "30"}));
        let c = parse_call(
            "db.collection(\"users\").doc(\"ada\").collection(\"orders\").get();",
            &s,
        )
        .unwrap();
        assert_eq!(
            c.source,
            Some(("collection".into(), "users/ada/orders".into()))
        );
        let c = parse_call(
            "db.doc('users/ada').update({ at: new Date('2026-01-02'), 'a.b': deleteField(), \
             where: GeoPoint(1, 2), owner: doc('users/bob'), })",
            &s,
        )
        .unwrap();
        assert_eq!(c.source, Some(("doc".into(), "users/ada".into())));
        let f = map_fields(&c.chain[0].1[0]).unwrap();
        assert_eq!(type_name(&f["at"]), "timestamp");
        assert_eq!(type_name(&f["where"]), "geopoint");
        assert_eq!(type_name(&f["owner"]), "reference");
        assert_eq!(f["a.b"], delete_marker());
        assert!(parse_call("users", &s).is_err());
        let f = parse_raw_filter(
            "age >= 30 AND tags array-contains \"new\" and status in ['a', 'b'] AND x == null",
            &s,
            &|_| None,
        )
        .unwrap();
        assert_eq!(f.len(), 4);
        assert_eq!(f[1]["fieldFilter"]["op"], json!("ARRAY_CONTAINS"));
        assert_eq!(f[3]["unaryFilter"]["op"], json!("IS_NULL"));
    }

    #[test]
    fn a_missing_index_reads_as_what_to_do() {
        let m = friendly(
            "FAILED_PRECONDITION",
            "The query requires an index. You can create it here: \
             https://console.firebase.google.com/v1/r/project/p/firestore/indexes?create_composite=abc",
        );
        assert!(m.starts_with("This query needs an index"), "{m}");
        assert!(m.ends_with("create_composite=abc"), "{m}");
        let body = r#"[{"error": {"code": 400, "status": "FAILED_PRECONDITION",
            "message": "The query requires an index. You can create it here: https://x.test/i"}}]"#;
        assert!(api_error(400, body).contains("https://x.test/i"));
    }

    /// Everything the workspace does, against the emulator
    /// (`firebase emulators:start --only firestore`, port 8085).
    #[test]
    fn live_firestore() {
        if !super::super::live::reachable(8085) {
            return;
        }
        let rt = crate::db::runtime();
        let mut c = super::super::live::conn(Engine::Firestore, 8085, "demo-workspace", "");
        c.firestore = Some(crate::db::FirestoreProfile {
            auth: FirestoreAuth::Emulator,
        });
        let db = rt
            .block_on(super::super::connect(
                &c,
                c.host.clone(),
                c.port,
                String::new(),
            ))
            .expect("connect");
        let d = db.driver();
        let schema = d.default_schema().unwrap();
        let run = |q: &str| rt.block_on(d.query_rows(q.to_string(), 100));
        let coll = format!("it_{}", auto_id());
        // Typed writes from the editor.
        run(&format!(
            "db.doc('{coll}/ada').set({{name: 'Ada', age: 36, score: 9.5, admin: true, \
             born: new Date('1815-12-10'), home: GeoPoint(51.5, -0.12), boss: doc('{coll}/bob'), \
             tags: ['math', 'engines'], address: {{city: 'London', zip: 'N1'}}, \
             items: [{{sku: 'a', qty: 1}}, {{sku: 'b', qty: 2}}]}})"
        ))
        .expect("set");
        run(&format!(
            "db.doc('{coll}/bob').set({{name: 'Bob', age: 25}})"
        ))
        .expect("set bob");
        run(&format!(
            "db.collection('{coll}').doc('ada').collection('orders').add({{total: 12}})"
        ))
        .expect("add order");
        let tree = rt.block_on(d.objects(schema.clone())).expect("objects");
        assert!(tree.tables.contains(&coll), "{:?}", tree.tables);
        // The collection as a table.
        let cols = rt
            .block_on(d.columns(schema.clone(), coll.clone()))
            .expect("columns");
        let ty = |n: &str| cols.iter().find(|c| c.name == n).unwrap().sql_type.clone();
        assert_eq!(cols[0].name, ID_COL);
        assert!(cols[0].is_pk);
        assert_eq!(ty("age"), "integer");
        assert_eq!(ty("born"), "timestamp");
        assert_eq!(ty("home"), "geopoint");
        assert_eq!(ty("boss"), "reference");
        assert_eq!(ty("items"), "array");
        assert_eq!(
            rt.block_on(d.count(schema.clone(), coll.clone(), None))
                .unwrap(),
            2
        );
        let window = |table: &str, filter: Option<WhereClause>, order: Option<&str>| {
            rt.block_on(d.window(WindowReq {
                schema: schema.clone(),
                table: table.to_string(),
                filter,
                order_by: order.map(str::to_string),
                with_key: false,
                limit: 50,
                offset: 0,
            }))
        };
        let rows = window(&coll, None, Some("ORDER BY \"Document ID\"")).expect("window");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][ID_COL], json!("ada"));
        assert_eq!(rows[0]["boss"], json!(format!("{coll}/bob")));
        assert_eq!(rows[0]["address"]["city"], json!("London"));
        // Filter + order.
        let term = |column: &str, op: FilterOp, value: &str| {
            Some(WhereClause {
                sql: "x".into(),
                params: vec![],
                terms: vec![FilterTerm {
                    column: column.into(),
                    op,
                    value: value.into(),
                }],
            })
        };
        let rows = window(
            &coll,
            term("age", FilterOp::Gt, "30"),
            Some("ORDER BY \"age\" DESC"),
        )
        .expect("filtered");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], json!("Ada"));
        let rows = window(&coll, term("tags", FilterOp::Contains, "math"), None).unwrap();
        assert_eq!(rows.len(), 1);
        let rows = window(&coll, term(ID_COL, FilterOp::Eq, "bob"), None).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(window(&coll, term("name", FilterOp::HasSuffix, "a"), None).is_err());
        let raw = Some(WhereClause {
            sql: "age >= 30 AND admin == true".into(),
            ..Default::default()
        });
        assert_eq!(window(&coll, raw.clone(), None).unwrap().len(), 1);
        assert_eq!(
            rt.block_on(d.count(schema.clone(), coll.clone(), raw))
                .unwrap(),
            1
        );
        // The grid's saves: update, insert, delete.
        let st = |sql: String, p: &[Option<&str>]| Stmt {
            sql,
            params: p.iter().map(|v| v.map(str::to_string)).collect(),
        };
        let q = db.qualified(&schema, &coll);
        rt.block_on(d.batch(vec![
            st(
                format!("UPDATE {q} SET \"age\" = ?, \"born\" = ? WHERE \"Document ID\" = ?"),
                &[Some("37"), Some("1815-12-11 00:00:00"), Some("ada")],
            ),
            st(
                format!("INSERT INTO {q} (\"Document ID\", \"name\", \"age\") VALUES (?, ?, ?)"),
                &[Some("cy"), Some("Cy"), Some("7")],
            ),
            st(
                format!("DELETE FROM {q} WHERE \"Document ID\" = ?"),
                &[Some("bob")],
            ),
        ]))
        .expect("batch");
        let rows = window(&coll, None, None).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["age"], json!(37));
        assert_eq!(rows[0]["born"], json!("1815-12-11T00:00:00Z"));
        assert_eq!(rows[1][ID_COL], json!("cy"));
        assert!(
            rt.block_on(d.batch(vec![st(
                format!("UPDATE {q} SET \"age\" = ? WHERE \"Document ID\" = ?"),
                &[Some("old"), Some("ada")],
            )]))
            .is_err(),
            "text into an integer field is refused"
        );
        // Nested tables: the document, a map, an array of maps.
        let doc_t = format!("{coll}/ada#");
        let cols = rt
            .block_on(d.columns(schema.clone(), doc_t.clone()))
            .unwrap();
        assert_eq!(
            cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            [FIELD_COL, TYPE_COL, VALUE_COL]
        );
        let rows = window(&doc_t, None, None).unwrap();
        let field = |n: &str| {
            rows.iter()
                .find(|r| r[FIELD_COL] == json!(n))
                .unwrap()
                .clone()
        };
        assert_eq!(field("home")[TYPE_COL], json!("geopoint"));
        assert_eq!(field("born")[TYPE_COL], json!("timestamp"));
        let items_t = format!("{coll}/ada#items");
        let cols = rt
            .block_on(d.columns(schema.clone(), items_t.clone()))
            .unwrap();
        assert_eq!(
            cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            [INDEX_COL, "sku", "qty"]
        );
        let qi = db.qualified(&schema, &items_t);
        let qd = db.qualified(&schema, &doc_t);
        let qa = db.qualified(&schema, &format!("{coll}/ada#address"));
        rt.block_on(d.batch(vec![
            st(format!("DELETE FROM {qi} WHERE \"#\" = ?"), &[Some("0")]),
            st(
                format!("UPDATE {qi} SET \"qty\" = ? WHERE \"#\" = ?"),
                &[Some("5"), Some("1")],
            ),
            st(
                format!("INSERT INTO {qi} (\"sku\", \"qty\") VALUES (?, ?)"),
                &[Some("c"), Some("3")],
            ),
            st(
                format!("UPDATE {qa} SET \"Value\" = ? WHERE \"Field\" = ?"),
                &[Some("Paris"), Some("city")],
            ),
            st(
                format!("INSERT INTO {qd} (\"Field\", \"Type\", \"Value\") VALUES (?, ?, ?)"),
                &[Some("seen"), Some("timestamp"), Some("2026-02-03 04:05:06")],
            ),
            st(
                format!("UPDATE {qd} SET \"Type\" = ? WHERE \"Field\" = ?"),
                &[Some("double"), Some("age")],
            ),
            st(
                format!("DELETE FROM {qd} WHERE \"Field\" = ?"),
                &[Some("admin")],
            ),
        ]))
        .expect("nested batch");
        let rows = window(&items_t, None, None).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], json!({"#": 0, "sku": "b", "qty": 5}));
        assert_eq!(rows[1], json!({"#": 1, "sku": "c", "qty": 3}));
        let view = rt
            .block_on(d.document(schema.clone(), format!("{coll}/ada")))
            .expect("document");
        assert_eq!(view["collections"], json!(["orders"]));
        let f = &view["fields"];
        assert_eq!(
            f["address"]["mapValue"]["fields"]["city"],
            json!({"stringValue": "Paris"})
        );
        assert_eq!(f["seen"], json!({"timestampValue": "2026-02-03T04:05:06Z"}));
        assert_eq!(f["age"], json!({"doubleValue": 37.0}));
        assert!(f.get("admin").is_none());
        assert_eq!(type_name(&f["home"]), "geopoint");
        assert_eq!(type_name(&f["boss"]), "reference");
        // Subcollection and collection group.
        let sub = subcollection_table(&format!("{coll}/ada"), "orders");
        assert_eq!(
            rt.block_on(d.count(schema.clone(), sub.clone(), None))
                .unwrap(),
            1
        );
        let rows = run("db.collectionGroup('orders').where('total', '==', 12)").unwrap();
        assert!(rows.iter().any(|r| {
            r[PATH_COL]
                .as_str()
                .is_some_and(|p| p.starts_with(&format!("{coll}/ada/orders/")))
        }));
        let rows = window("**/orders", term("total", FilterOp::Eq, "12"), None).unwrap();
        assert!(!rows.is_empty());
        // Editor: query, count, update with a path, delete.
        let rows = run(&format!(
            "db.collection('{coll}').where('age', '>', 10).orderBy('age', 'desc').limit(1)"
        ))
        .unwrap();
        assert_eq!(rows[0][ID_COL], json!("ada"));
        assert_eq!(
            run(&format!("db.collection('{coll}').count()")).unwrap()[0]["count"],
            json!(2)
        );
        run(&format!(
            "db.doc('{coll}/ada').update({{'address.zip': deleteField(), 'address.country': 'FR'}})"
        ))
        .expect("update path");
        let got = run(&format!("db.doc('{coll}/ada')")).unwrap();
        assert_eq!(got[0]["address"], json!({"city": "Paris", "country": "FR"}));
        let src = rt
            .block_on(d.edit_source(
                format!("db.collection('{coll}').limit(5)"),
                schema.clone(),
                vec![ID_COL.into(), "name".into()],
            ))
            .unwrap()
            .expect("editable");
        assert_eq!(src.table, coll);
        // The sidebar's Truncate empties the collection.
        assert_eq!(
            sql_target("TRUNCATE TABLE \"(default)\".\"a\"\"b/c\" CASCADE"),
            Some((Some("(default)".into()), "a\"b/c".into()))
        );
        rt.block_on(d.exec(format!("TRUNCATE TABLE {q}")))
            .expect("truncate");
        assert_eq!(
            rt.block_on(d.count(schema.clone(), coll.clone(), None))
                .unwrap(),
            0
        );
        for r in run(&format!("db.collection('{coll}/ada/orders')")).unwrap() {
            let id = r[ID_COL].as_str().unwrap();
            run(&format!("db.doc('{coll}/ada/orders/{id}').delete()")).unwrap();
        }
    }
}
