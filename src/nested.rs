//! Tables inside a document (MongoDB): the names the grid opens them by.
//!
//! A grid's "table" is a name, so a place inside one document gets a name
//! too, and the grid can open it like any collection:
//!
//! - `orders`: the collection (one row per document);
//! - `orders$long:7$`: document 7 alone (one row, a column per field, the
//!   objects inside it flattened into dotted columns);
//! - `orders$long:7$items`, `orders$long:7$items.0.gift`: an object or an
//!   array inside it.
//!
//! `$` cannot be in a collection name, so it separates the three parts:
//! collection, the document's `_id` (its BSON type, then its text) and the
//! path. Nothing here talks to a database: the driver reads the document
//! and lays the value out (`drivers::mongo`); the app moves between names
//! (`app_nested`).

use serde_json::Value;

/// An array's rows: one per item, numbered from 0 (an array of objects
/// has a column per field after it, any other array these two).
pub const INDEX_COL: &str = "#";
pub const TYPE_COL: &str = "Type";
pub const VALUE_COL: &str = "Value";
/// The column a document is found by.
pub const ID_COL: &str = "_id";

const SEP: char = '$';

/// What a table name stands for.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub collection: String,
    /// `None`: the collection itself.
    pub doc: Option<DocRef>,
}

/// A place inside one document.
#[derive(Debug, Clone, PartialEq)]
pub struct DocRef {
    /// The `_id`'s BSON type (`objectId`, `long`, `string`, …).
    pub id_type: String,
    /// The `_id` as the grid shows it.
    pub id: String,
    /// Field names and array positions from the document down; empty: the
    /// document itself.
    pub path: Vec<String>,
}

/// `%`, `$` and (in a path step) `.` have a meaning in a name.
fn esc(s: &str, step: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => out.push_str("%25"),
            SEP => out.push_str("%24"),
            '.' if step => out.push_str("%2E"),
            c => out.push(c),
        }
    }
    out
}

fn unesc(s: &str) -> String {
    s.replace("%2E", ".")
        .replace("%24", "$")
        .replace("%25", "%")
}

pub fn parse(table: &str) -> Target {
    let mut parts = table.splitn(3, SEP);
    let collection = parts.next().unwrap_or_default().to_string();
    let (Some(id), Some(path)) = (parts.next(), parts.next()) else {
        return Target {
            collection: table.to_string(),
            doc: None,
        };
    };
    let (id_type, id) = id.split_once(':').unwrap_or(("string", id));
    Target {
        collection,
        doc: Some(DocRef {
            id_type: id_type.to_string(),
            id: unesc(id),
            path: path
                .split('.')
                .filter(|s| !s.is_empty())
                .map(unesc)
                .collect(),
        }),
    }
}

/// Is `table` a place inside a document (not a collection)?
pub fn is_nested(table: &str) -> bool {
    parse(table).doc.is_some()
}

/// The name of the table showing `path` inside a document.
pub fn table(collection: &str, id_type: &str, id: &str, path: &[String]) -> String {
    let path: Vec<String> = path.iter().map(|s| esc(s, true)).collect();
    format!(
        "{collection}{SEP}{id_type}:{}{SEP}{}",
        esc(id, false),
        path.join(".")
    )
}

/// Is there a table behind this value? (Nothing is inside an empty one.)
fn nested(v: &Value) -> bool {
    match v {
        Value::Object(m) => !m.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => false,
    }
}

/// A row's `_id` as (BSON type, text). `None`: an id a name cannot carry
/// (an object, a null).
fn row_id(columns: &[String], row: &[Value], id_type: &str) -> Option<(String, String)> {
    let v = row.get(columns.iter().position(|c| c == ID_COL)?)?;
    let (guess, text) = match v {
        Value::String(s) => ("string", s.clone()),
        Value::Number(n) if n.is_f64() => ("double", n.to_string()),
        Value::Number(n) => ("long", n.to_string()),
        Value::Bool(b) => ("bool", b.to_string()),
        _ => return None,
    };
    // A column of several types says nothing about this row's id.
    let ty = match id_type {
        "" | "mixed" | "null" | "object" | "array" => guess,
        ty => ty,
    };
    Some((ty.to_string(), text))
}

/// The table of the document a collection row stands for.
pub fn document(table: &str, columns: &[String], row: &[Value], id_type: &str) -> Option<String> {
    let target = parse(table);
    if target.doc.is_some() {
        return None;
    }
    let (ty, id) = row_id(columns, row, id_type)?;
    Some(self::table(&target.collection, &ty, &id, &[]))
}

/// Where a double-click on a cell leads: the table of the document, object
/// or array behind it. `None`: a plain value. `id_type` is the `_id`
/// column's type.
pub fn drill(
    table: &str,
    columns: &[String],
    row: &[Value],
    col: usize,
    id_type: &str,
) -> Option<String> {
    let name = columns.get(col)?;
    let cell = |n: &str| columns.iter().position(|c| c == n).and_then(|i| row.get(i));
    let target = parse(table);
    let Some(DocRef {
        id_type: ty,
        id,
        mut path,
    }) = target.doc
    else {
        // A collection: the row's document, or one of its fields.
        let (ty, id) = row_id(columns, row, id_type)?;
        let path = if name == ID_COL {
            Vec::new()
        } else if nested(row.get(col)?) {
            // (An object's fields are dotted columns: the name is a path.)
            name.split('.').map(str::to_string).collect()
        } else {
            return None;
        };
        return Some(self::table(&target.collection, &ty, &id, &path));
    };
    if columns.iter().any(|c| c == INDEX_COL) {
        // An array: one row per item.
        path.push(cell(INDEX_COL)?.to_string());
        let whole_item = name == INDEX_COL || name == TYPE_COL || name == VALUE_COL;
        if whole_item {
            // Items shown as records have no Value cell: the item is the row.
            if cell(VALUE_COL).is_some_and(|v| !nested(v)) {
                return None;
            }
        } else {
            if !nested(row.get(col)?) {
                return None;
            }
            // (Flattened like a lone object: the name is a path.)
            path.extend(name.split('.').map(str::to_string));
        }
    } else {
        // An object: its one row, a column per field. The objects inside
        // it are laid open as dotted columns (`contact.email`), so a
        // column's name is the steps down to its value.
        if !nested(row.get(col)?) {
            return None;
        }
        path.extend(name.split('.').map(str::to_string));
    }
    Some(self::table(&target.collection, &ty, &id, &path))
}

/// A grid row as the document it shows: dotted columns (an object's fields,
/// laid out as columns) go back inside their object.
pub fn unflatten(columns: &[String], row: &[Value]) -> Value {
    fn put(m: &mut serde_json::Map<String, Value>, steps: &[&str], v: Value) {
        match steps {
            [] => {}
            [last] => {
                // A column of the whole field beside its dotted ones (other
                // rows have a plain value there) says nothing in this row.
                if !(v.is_null() && m.get(*last).is_some_and(Value::is_object)) {
                    m.insert(last.to_string(), v);
                }
            }
            [first, rest @ ..] => {
                let inner = m
                    .entry(first.to_string())
                    .or_insert_with(|| Value::Object(Default::default()));
                if inner.is_null() {
                    *inner = Value::Object(Default::default());
                }
                // A plain value there: this row has nothing below it.
                if let Value::Object(inner) = inner {
                    put(inner, rest, v);
                }
            }
        }
    }
    let mut out = serde_json::Map::new();
    for (name, v) in columns.iter().zip(row) {
        let steps: Vec<&str> = name.split('.').collect();
        put(&mut out, &steps, v.clone());
    }
    Value::Object(out)
}

/// What a cell's menu can open: (label, table).
pub fn cell_targets(
    table: &str,
    columns: &[String],
    row: &[Value],
    col: usize,
    id_type: &str,
) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(doc) = document(table, columns, row, id_type) {
        out.push(("Open Document", doc));
    }
    let is_id = columns.get(col).is_some_and(|c| c == ID_COL) && !is_nested(table);
    if !is_id && let Some(to) = drill(table, columns, row, col, id_type) {
        out.push(("Open as Table", to));
    }
    out
}

/// The steps from the collection to `table`, each with the table it opens
/// (`None`: this one).
pub fn crumbs(table: &str) -> Vec<(String, Option<String>)> {
    let target = parse(table);
    let Some(doc) = target.doc else {
        return vec![(target.collection, None)];
    };
    let at = |path: &[String]| self::table(&target.collection, &doc.id_type, &doc.id, path);
    let mut out = vec![
        (target.collection.clone(), Some(target.collection.clone())),
        (doc.id.clone(), Some(at(&[]))),
    ];
    for i in 0..doc.path.len() {
        out.push((doc.path[i].clone(), Some(at(&doc.path[..=i]))));
    }
    if let Some(last) = out.last_mut() {
        last.1 = None;
    }
    out
}

/// A table name as a tab title: its last two steps (`WH-04 › manager`).
pub fn title(table: &str) -> String {
    let target = parse(table);
    let Some(doc) = target.doc else {
        return target.collection;
    };
    match doc.path.as_slice() {
        [] => format!("{} › {}", target.collection, doc.id),
        [one] => format!("{} › {one}", doc.id),
        [.., before, last] => format!("{before} › {last}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cols(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_collection_name_is_just_a_collection() {
        for name in ["orders", "orders.items", "orders.archive.2025"] {
            assert_eq!(parse(name).collection, name);
            assert!(!is_nested(name));
            assert_eq!(crumbs(name), [(name.to_string(), None)]);
            assert_eq!(title(name), name);
        }
    }

    #[test]
    fn names_round_trip_with_awkward_ids_and_fields() {
        let path = vec!["a.b".to_string(), "0".to_string(), "50%$".to_string()];
        let name = table("inventory.stock", "string", "x$y:z%", &path);
        assert_eq!(
            parse(&name),
            Target {
                collection: "inventory.stock".into(),
                doc: Some(DocRef {
                    id_type: "string".into(),
                    id: "x$y:z%".into(),
                    path,
                }),
            }
        );
        // The document itself: no path.
        let doc = parse(&table("orders", "long", "7", &[])).doc.unwrap();
        assert!(doc.path.is_empty());
        assert_eq!((doc.id_type.as_str(), doc.id.as_str()), ("long", "7"));
    }

    #[test]
    fn a_collection_row_opens_its_document_or_a_field() {
        let c = cols(&["_id", "city", "manager", "zones"]);
        let row = [
            json!("WH-04"),
            json!("Berlin"),
            json!({"name": "Diego"}),
            json!([{"code": "A"}]),
        ];
        let open = |col| drill("inventory.warehouses", &c, &row, col, "string");
        assert_eq!(open(0).unwrap(), "inventory.warehouses$string:WH-04$");
        assert_eq!(open(1), None);
        assert_eq!(
            open(2).unwrap(),
            "inventory.warehouses$string:WH-04$manager"
        );
        assert_eq!(open(3).unwrap(), "inventory.warehouses$string:WH-04$zones");
    }

    #[test]
    fn dotted_columns_are_paths_into_the_document() {
        // In a collection's grid too: a list under an object opens by path.
        let c = cols(&["_id", "shipping.carrier", "shipping.tracking"]);
        let row = [json!(7), json!("DHL"), json!([{"event": "picked_up"}])];
        assert_eq!(drill("orders", &c, &row, 1, "long"), None);
        assert_eq!(
            drill("orders", &c, &row, 2, "long").unwrap(),
            "orders$long:7$shipping.tracking"
        );
        // And a row copies out as the document it shows.
        let c = cols(&[
            "_id",
            "who.name",
            "who.at.city",
            "tags",
            "note",
            "note.text",
        ]);
        let row = [
            json!(1),
            json!("A"),
            json!("X"),
            json!(["t"]),
            json!("plain"),
            json!(null),
        ];
        assert_eq!(
            unflatten(&c, &row),
            json!({"_id": 1, "who": {"name": "A", "at": {"city": "X"}}, "tags": ["t"], "note": "plain"})
        );
        let row = [
            json!(2),
            json!("B"),
            json!(null),
            json!(null),
            json!(null),
            json!("hi"),
        ];
        assert_eq!(
            unflatten(&c, &row),
            json!({"_id": 2, "who": {"name": "B", "at": {"city": null}}, "tags": null, "note": {"text": "hi"}})
        );
    }

    #[test]
    fn the_id_keeps_the_columns_type() {
        let c = cols(&["_id", "items"]);
        let row = [json!("64f0c0ffee64f0c0ffee64f0"), json!([1, 2])];
        assert_eq!(
            drill("orders", &c, &row, 1, "objectId").unwrap(),
            "orders$objectId:64f0c0ffee64f0c0ffee64f0$items"
        );
        // A mixed column: by the value itself.
        let row = [json!(7), json!([1, 2])];
        assert_eq!(
            drill("orders", &c, &row, 1, "mixed").unwrap(),
            "orders$long:7$items"
        );
        // An id a name cannot carry opens nothing.
        let row = [json!({"a": 1}), json!([1, 2])];
        assert_eq!(drill("orders", &c, &row, 1, "object"), None);
    }

    #[test]
    fn inside_a_document_rows_are_fields_or_items() {
        // An object: one row, and a nested cell goes into that field.
        let c = cols(&["carrier", "address"]);
        let at = "orders$long:7$shipping";
        let row = [json!("DHL"), json!({"city": "Pune"})];
        assert_eq!(drill(at, &c, &row, 0, ""), None);
        assert_eq!(
            drill(at, &c, &row, 1, "").unwrap(),
            "orders$long:7$shipping.address"
        );
        // Objects inside it are flattened, so a column's name is a path.
        let c = cols(&["carrier", "address.city", "address.stops"]);
        let row = [json!("DHL"), json!("Pune"), json!([{"n": 1}])];
        assert_eq!(drill(at, &c, &row, 1, ""), None);
        assert_eq!(
            drill(at, &c, &row, 2, "").unwrap(),
            "orders$long:7$shipping.address.stops"
        );
        // Nothing is behind an empty value.
        assert_eq!(
            drill(at, &c, &[json!("DHL"), json!({}), json!([])], 1, ""),
            None
        );
        assert_eq!(
            drill(at, &c, &[json!("DHL"), json!({}), json!([])], 2, ""),
            None
        );
        // The document itself is such a row too (its id opens nothing more).
        let c = cols(&["_id", "shipping"]);
        let row = [json!(7), json!({"carrier": "DHL"})];
        assert_eq!(drill("orders$long:7$", &c, &row, 0, ""), None);
        assert_eq!(
            drill("orders$long:7$", &c, &row, 1, "").unwrap(),
            "orders$long:7$shipping"
        );

        // An array of plain items.
        let c = cols(&[INDEX_COL, TYPE_COL, VALUE_COL]);
        let at = "orders$long:7$tags";
        assert_eq!(
            drill(at, &c, &[json!(1), json!("string"), json!("vip")], 2, ""),
            None
        );
        assert_eq!(
            drill(at, &c, &[json!(1), json!("array"), json!([1])], 2, "").unwrap(),
            "orders$long:7$tags.1"
        );

        // An array of records: `#` opens the item, a nested cell goes into it.
        let c = cols(&[INDEX_COL, "sku", "gift"]);
        let at = "orders$long:7$items";
        let row = [json!(2), json!("SKU-1"), json!({"wrap": true})];
        assert_eq!(drill(at, &c, &row, 0, "").unwrap(), "orders$long:7$items.2");
        assert_eq!(drill(at, &c, &row, 1, ""), None);
        assert_eq!(
            drill(at, &c, &row, 2, "").unwrap(),
            "orders$long:7$items.2.gift"
        );
        let c = cols(&[INDEX_COL, "sku", "gift.notes"]);
        let row = [json!(2), json!("SKU-1"), json!(["a"])];
        assert_eq!(
            drill(at, &c, &row, 2, "").unwrap(),
            "orders$long:7$items.2.gift.notes"
        );
    }

    #[test]
    fn crumbs_lead_back_out_and_titles_stay_short() {
        let name = "orders$long:7$items.2.gift";
        assert_eq!(
            crumbs(name),
            [
                ("orders".to_string(), Some("orders".to_string())),
                ("7".to_string(), Some("orders$long:7$".to_string())),
                ("items".to_string(), Some("orders$long:7$items".to_string())),
                ("2".to_string(), Some("orders$long:7$items.2".to_string())),
                ("gift".to_string(), None),
            ]
        );
        assert_eq!(title(name), "2 › gift");
        assert_eq!(title("orders$long:7$items"), "7 › items");
        assert_eq!(title("orders$long:7$"), "orders › 7");
    }

    #[test]
    fn the_menu_offers_the_document_and_the_nested_table() {
        let c = cols(&["_id", "manager"]);
        let row = [json!("WH-04"), json!({"name": "Diego"})];
        assert_eq!(
            cell_targets("w", &c, &row, 1, "string"),
            [
                ("Open Document", "w$string:WH-04$".to_string()),
                ("Open as Table", "w$string:WH-04$manager".to_string()),
            ]
        );
        // On the id itself the document is offered once.
        assert_eq!(cell_targets("w", &c, &row, 0, "string").len(), 1);
    }
}
