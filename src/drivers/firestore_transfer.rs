//! Firestore export and import that keep every type.
//!
//! The file is JSON Lines. The first line says where the documents came
//! from; each line after it is one document, its fields in Firestore's own
//! typed encoding (the REST API's `Value`: `integerValue`, `doubleValue`,
//! `timestampValue`, `referenceValue`, `geoPointValue`, `bytesValue`,
//! `nullValue`, `mapValue`, `arrayValue` …), so a round trip changes nothing:
//!
//! ```text
//! {"format":"thumbi-firestore-export","version":1,"project":"p","database":"(default)","root":"users","kind":"collection","subcollections":true}
//! {"path":"users/ada","fields":{"age":{"integerValue":"36"}}}
//! {"path":"users/ada/orders/o-1","fields":{…}}
//! ```
//!
//! Both directions work a page at a time: an export writes each page as it
//! arrives, an import reads the file line by line and writes in batches.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::{Map, Value, json};

use super::{Firestore, Target, err, mask_seg, parse_target, short_ref, url_seg};
use crate::db::{DbResult, WhereClause};

pub const FORMAT: &str = "thumbi-firestore-export";
/// The format tag under the app's earlier name; such files still import.
const LEGACY_FORMAT: &str = "workspace-firestore-export";
pub const EXT: &str = "jsonl";
/// Documents per request, either way. Firestore takes at most 500 writes in
/// a batch; smaller batches keep a request well under its 10 MiB limit.
const PAGE: usize = 200;
/// A batch is sent early once it holds this much.
const BATCH_BYTES: usize = 4 * 1024 * 1024;

/// What a running export or import has done so far, and the way to stop it.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// The first line of an export file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub project: String,
    pub database: String,
    /// The collection the documents were under (empty: paths start at the
    /// database, as in a collection-group export).
    pub root: String,
    /// `collection`, `group` or `document`.
    pub kind: String,
    pub subcollections: bool,
}

impl Header {
    fn line(&self) -> String {
        json!({
            "format": FORMAT,
            "version": 1,
            "project": self.project,
            "database": self.database,
            "root": self.root,
            "kind": self.kind,
            "subcollections": self.subcollections,
        })
        .to_string()
    }

    fn parse(line: &str) -> DbResult<Header> {
        let not_ours = || {
            "This isn't a Firestore export made by this app (its first line should name the \
             format)."
                .to_string()
        };
        let v: Value = serde_json::from_str(line.trim()).map_err(|_| not_ours())?;
        if !matches!(
            v.get("format").and_then(Value::as_str),
            Some(FORMAT | LEGACY_FORMAT)
        ) {
            return Err(not_ours());
        }
        match v.get("version").and_then(Value::as_i64) {
            Some(1) => {}
            other => {
                return Err(format!(
                    "This export is version {}, which this app can't read.",
                    other.map(|n| n.to_string()).unwrap_or("?".into())
                ));
            }
        }
        let text = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Ok(Header {
            project: text("project"),
            database: text("database"),
            root: text("root").trim_matches('/').to_string(),
            kind: text("kind"),
            subcollections: v
                .get("subcollections")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
}

/// An export file, looked at before importing it.
#[derive(Clone, Debug)]
pub struct FileInfo {
    pub header: Header,
    pub documents: u64,
}

/// Read the header and count the documents (a pass over the file; nothing
/// is kept).
pub fn inspect(path: &Path) -> DbResult<FileInfo> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines = BufReader::new(file).lines();
    let first = lines
        .next()
        .ok_or("The file is empty.")?
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let header = Header::parse(&first)?;
    let mut documents = 0;
    for line in lines {
        let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
        if !line.trim().is_empty() {
            documents += 1;
        }
    }
    Ok(FileInfo { header, documents })
}

/// What to do with a document whose id is already there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// Leave the existing document as it is.
    Skip,
    /// Replace it with the file's.
    Overwrite,
    /// Set the file's fields, keep the others.
    Merge,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportStats {
    pub written: u64,
    /// Already there, left alone (Skip).
    pub skipped: u64,
    pub failed: u64,
    pub first_error: Option<String>,
    /// References moved from the file's project/database to this one.
    pub refs_rewritten: u64,
    /// References into some other project, left as they were.
    pub refs_foreign: u64,
    pub cancelled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportStats {
    pub documents: u64,
    pub cancelled: bool,
}

/// Where a document of the file goes: `root` swapped for `target`.
fn retarget(path: &str, root: &str, target: &str) -> DbResult<String> {
    if root.is_empty() || root == target {
        return Ok(path.to_string());
    }
    match path
        .strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(rest) => Ok(format!("{target}/{rest}")),
        None => Err(format!(
            "The document {path} isn't under {root}, the collection this file says it holds."
        )),
    }
}

/// Point references at `to` where they pointed at `from` (both
/// `projects/p/databases/d/documents`).
fn rewrite_refs(v: &mut Value, from: &str, to: &str, stats: &mut ImportStats) {
    let Some(obj) = v.as_object_mut() else { return };
    if let Some(Value::String(r)) = obj.get_mut("referenceValue") {
        if let Some(rest) = r.strip_prefix(from).filter(|rest| rest.starts_with('/')) {
            if from != to {
                *r = format!("{to}{rest}");
                stats.refs_rewritten += 1;
            }
        } else if !r.starts_with(to) {
            stats.refs_foreign += 1;
        }
        return;
    }
    if let Some(fields) = obj
        .get_mut("mapValue")
        .and_then(|m| m.get_mut("fields"))
        .and_then(Value::as_object_mut)
    {
        for (_, f) in fields.iter_mut() {
            rewrite_refs(f, from, to, stats);
        }
    }
    if let Some(items) = obj
        .get_mut("arrayValue")
        .and_then(|a| a.get_mut("values"))
        .and_then(Value::as_array_mut)
    {
        for item in items.iter_mut() {
            rewrite_refs(item, from, to, stats);
        }
    }
}

/// The field paths a merge sets: every leaf, so maps merge key by key the
/// way the SDKs' `set(…, {merge: true})` does. An empty map is its own leaf.
fn leaf_paths(fields: &Map<String, Value>, prefix: &str, out: &mut Vec<String>) {
    for (k, v) in fields {
        let path = if prefix.is_empty() {
            mask_seg(k)
        } else {
            format!("{prefix}.{}", mask_seg(k))
        };
        match v
            .get("mapValue")
            .and_then(|m| m.get("fields"))
            .and_then(Value::as_object)
        {
            Some(inner) if !inner.is_empty() => leaf_paths(inner, &path, out),
            _ => out.push(path),
        }
    }
}

struct Exporter<'a> {
    fs: &'a Firestore,
    database: &'a str,
    subcollections: bool,
    out: BufWriter<std::fs::File>,
    progress: &'a Progress,
    written: u64,
}

impl Exporter<'_> {
    fn write(&mut self, doc: &Value) -> DbResult<()> {
        let path = short_ref(doc.get("name").and_then(Value::as_str).unwrap_or(""));
        let empty = json!({});
        let line = json!({
            "path": path,
            "fields": doc.get("fields").unwrap_or(&empty),
        });
        writeln!(self.out, "{line}").map_err(err)?;
        self.written += 1;
        self.progress.done.store(self.written, Ordering::Relaxed);
        Ok(())
    }

    /// A document that was just listed: write it (unless it is only a
    /// placeholder for its subcollections) and go below it.
    async fn document(&mut self, doc: &Value) -> DbResult<()> {
        // A "missing" document has subcollections but no data of its own.
        if doc.get("createTime").is_some() {
            self.write(doc)?;
        }
        if self.subcollections {
            let path = short_ref(doc.get("name").and_then(Value::as_str).unwrap_or("")).to_string();
            self.below(&path).await?;
        }
        Ok(())
    }

    /// Every collection under document `doc`.
    async fn below(&mut self, doc: &str) -> DbResult<()> {
        for id in self.fs.collection_ids(self.database, doc, 10_000).await? {
            if self.progress.cancelled() {
                return Ok(());
            }
            Box::pin(self.collection(doc, &id)).await?;
        }
        Ok(())
    }

    /// All of collection `parent/id`, a page at a time. Listing (not a
    /// query) also shows documents that exist only as parents.
    async fn collection(&mut self, parent: &str, id: &str) -> DbResult<()> {
        let path = if parent.is_empty() {
            id.to_string()
        } else {
            format!("{parent}/{id}")
        };
        let base = format!(
            "{}?pageSize={PAGE}&showMissing={}",
            self.fs.url(self.database, &path),
            self.subcollections
        );
        let mut token = String::new();
        loop {
            if self.progress.cancelled() {
                return Ok(());
            }
            let url = if token.is_empty() {
                base.clone()
            } else {
                format!("{base}&pageToken={}", url_seg(&token))
            };
            let page = self.fs.call(url, None).await?;
            for doc in page
                .get("documents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if self.progress.cancelled() {
                    return Ok(());
                }
                self.document(doc).await?;
            }
            token = page
                .get("nextPageToken")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if token.is_empty() {
                return Ok(());
            }
        }
    }

    /// The documents a filter (or a collection group) selects.
    async fn query(
        &mut self,
        table: &str,
        target: (&str, &str, bool),
        filter: &Option<WhereClause>,
    ) -> DbResult<()> {
        let (parent, id, group) = target;
        let shape = self.fs.shape(self.database, table).await?;
        let (url, mut q) = self.fs.query_base(self.database, parent, id, group);
        if let Some(w) = self.fs.where_of(self.database, target, filter, &shape)? {
            q["where"] = w;
        }
        let mut at = 0usize;
        loop {
            if self.progress.cancelled() {
                return Ok(());
            }
            let mut q = q.clone();
            q["limit"] = json!(PAGE);
            if at > 0 {
                q["offset"] = json!(at);
            }
            let docs = self.fs.run_query(&url, q, self.database).await?;
            for doc in &docs {
                if self.progress.cancelled() {
                    return Ok(());
                }
                self.document(doc).await?;
            }
            at += docs.len();
            if docs.len() < PAGE {
                return Ok(());
            }
        }
    }
}

impl Firestore {
    pub fn project(&self) -> &str {
        &self.0.project
    }

    pub fn is_emulator(&self) -> bool {
        matches!(self.0.auth, super::Auth::Emulator)
    }

    /// Write `table` (a collection, a collection group or one document) to
    /// `file`, with everything below its documents if `subcollections`.
    pub async fn export_typed(
        &self,
        database: &str,
        table: &str,
        filter: Option<WhereClause>,
        subcollections: bool,
        file: PathBuf,
        progress: Arc<Progress>,
    ) -> DbResult<ExportStats> {
        let target = parse_target(table)?;
        let (root, kind) = match &target {
            Target::Collection { group: true, .. } => (String::new(), "group"),
            Target::Collection { parent, id, .. } if parent.is_empty() => {
                (id.clone(), "collection")
            }
            Target::Collection { parent, id, .. } => (format!("{parent}/{id}"), "collection"),
            Target::Fields { doc, path } if path.is_empty() => (
                doc.rsplit_once('/')
                    .map(|(c, _)| c.to_string())
                    .unwrap_or_default(),
                "document",
            ),
            Target::Fields { .. } => {
                return Err(
                    "Only a collection or a whole document can be exported with its types. \
                     Go back to the document, or pick CSV or JSON for this table."
                        .into(),
                );
            }
        };
        let header = Header {
            project: self.0.project.clone(),
            database: database.to_string(),
            root,
            kind: kind.to_string(),
            subcollections,
        };
        let out = std::fs::File::create(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let mut ex = Exporter {
            fs: self,
            database,
            subcollections,
            out: BufWriter::new(out),
            progress: &progress,
            written: 0,
        };
        writeln!(ex.out, "{}", header.line()).map_err(err)?;
        let has_filter = filter
            .as_ref()
            .is_some_and(|w| !w.terms.is_empty() || !w.sql.trim().is_empty());
        let run = match &target {
            Target::Collection { parent, id, group } if *group || has_filter => {
                ex.query(table, (parent, id, *group), &filter).await
            }
            Target::Collection { parent, id, .. } => ex.collection(parent, id).await,
            Target::Fields { doc, .. } => match self.get_doc(database, doc).await {
                Ok(d) => ex.document(&d).await,
                Err(e) => Err(e),
            },
        };
        let flushed = ex.out.flush().map_err(err);
        let stats = ExportStats {
            documents: ex.written,
            cancelled: progress.cancelled(),
        };
        drop(ex);
        if run.is_err() || stats.cancelled {
            // Half a file would import as if it were all of it.
            let _ = std::fs::remove_file(&file);
        }
        run?;
        flushed?;
        Ok(stats)
    }

    /// Send one batch; each write succeeds or fails on its own.
    async fn import_batch(
        &self,
        database: &str,
        writes: Vec<Value>,
        conflict: Conflict,
        stats: &mut ImportStats,
    ) -> DbResult<()> {
        let n = writes.len();
        let r = self
            .call(
                format!("{}:batchWrite", self.url(database, "")),
                Some(json!({"writes": writes})),
            )
            .await?;
        let status = r.get("status").and_then(Value::as_array);
        for i in 0..n {
            let s = status.and_then(|a| a.get(i));
            let code = s
                .and_then(|s| s.get("code"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            match code {
                0 => stats.written += 1,
                // ALREADY_EXISTS: the document was there, and stays.
                6 if conflict != Conflict::Overwrite => stats.skipped += 1,
                _ => {
                    stats.failed += 1;
                    if stats.first_error.is_none() {
                        stats.first_error = Some(
                            s.and_then(|s| s.get("message"))
                                .and_then(Value::as_str)
                                .unwrap_or("the write was refused")
                                .to_string(),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Write the documents of `file` into `database`, those under the
    /// file's root collection going under `target` instead (`None`: where
    /// they were).
    pub async fn import_typed(
        &self,
        database: &str,
        file: PathBuf,
        target: Option<String>,
        conflict: Conflict,
        progress: Arc<Progress>,
    ) -> DbResult<ImportStats> {
        let reader = std::fs::File::open(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let mut lines = BufReader::new(reader).lines();
        let first = lines.next().ok_or("The file is empty.")?.map_err(err)?;
        let header = Header::parse(&first)?;
        let target = target
            .map(|t| t.trim().trim_matches('/').to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| header.root.clone());
        if !header.root.is_empty() && target.split('/').count().is_multiple_of(2) {
            return Err(format!(
                "“{target}” is a document path. Import into a collection, such as users or \
                 users/ada/orders."
            ));
        }
        let from = format!(
            "projects/{}/databases/{}/documents",
            header.project, header.database
        );
        let to = self.root(database);
        let mut stats = ImportStats::default();
        let mut batch: Vec<Value> = Vec::new();
        let mut bytes = 0usize;
        let mut done = 0u64;
        // (Line 1 is the header, read above.)
        for (line_no, line) in (2u64..).zip(lines) {
            let line = line.map_err(err)?;
            if line.trim().is_empty() {
                continue;
            }
            let doc: Value = serde_json::from_str(&line)
                .map_err(|e| format!("Line {line_no} of the file isn't a document: {e}"))?;
            let path = doc
                .get("path")
                .and_then(Value::as_str)
                .map(|p| p.trim_matches('/'))
                .filter(|p| !p.is_empty() && p.split('/').count() % 2 == 0)
                .ok_or_else(|| format!("Line {line_no} of the file has no document path."))?;
            let path = retarget(path, &header.root, &target)?;
            let mut fields = doc.get("fields").cloned().unwrap_or_else(|| json!({}));
            if let Some(map) = fields.as_object_mut() {
                for (_, v) in map.iter_mut() {
                    rewrite_refs(v, &from, &to, &mut stats);
                }
            }
            let mut write = json!({"update": {"name": format!("{to}/{path}"), "fields": fields}});
            match conflict {
                Conflict::Overwrite => {}
                Conflict::Skip => write["currentDocument"] = json!({"exists": false}),
                Conflict::Merge => {
                    let mut mask = Vec::new();
                    if let Some(map) = write["update"]["fields"].as_object() {
                        leaf_paths(map, "", &mut mask);
                    }
                    if mask.is_empty() {
                        // Nothing to set: only create it if it isn't there
                        // (an empty mask would mean "replace everything").
                        write["currentDocument"] = json!({"exists": false});
                    } else {
                        write["updateMask"] = json!({"fieldPaths": mask});
                    }
                }
            }
            bytes += line.len();
            batch.push(write);
            if batch.len() >= PAGE || bytes >= BATCH_BYTES {
                if progress.cancelled() {
                    stats.cancelled = true;
                    break;
                }
                done += batch.len() as u64;
                self.import_batch(database, std::mem::take(&mut batch), conflict, &mut stats)
                    .await?;
                progress.done.store(done, Ordering::Relaxed);
                bytes = 0;
            }
        }
        if !batch.is_empty() && !stats.cancelled {
            if progress.cancelled() {
                stats.cancelled = true;
            } else {
                done += batch.len() as u64;
                self.import_batch(database, batch, conflict, &mut stats)
                    .await?;
                progress.done.store(done, Ordering::Relaxed);
            }
        }
        // What was read or sampled before is stale now.
        self.0.docs.lock().unwrap().clear();
        self.0.shapes.lock().unwrap().clear();
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_move_to_the_collection_chosen() {
        assert_eq!(
            retarget("users/ada", "users", "people").unwrap(),
            "people/ada"
        );
        assert_eq!(
            retarget("users/ada/orders/o1", "users", "t/x/users").unwrap(),
            "t/x/users/ada/orders/o1"
        );
        assert_eq!(
            retarget("a/b/orders/o1", "", "ignored").unwrap(),
            "a/b/orders/o1"
        );
        assert!(retarget("usersx/ada", "users", "people").is_err());
    }

    #[test]
    fn references_follow_the_documents_to_the_new_project() {
        let from = "projects/a/databases/(default)/documents";
        let to = "projects/b/databases/(default)/documents";
        let mut v = json!({"mapValue": {"fields": {
            "boss": {"referenceValue": format!("{from}/users/grace")},
            "list": {"arrayValue": {"values": [
                {"referenceValue": "projects/other/databases/(default)/documents/x/y"},
                {"stringValue": format!("{from}/not-a-reference")},
            ]}},
        }}});
        let mut stats = ImportStats::default();
        rewrite_refs(&mut v, from, to, &mut stats);
        assert_eq!(
            v.pointer("/mapValue/fields/boss/referenceValue").unwrap(),
            &json!(format!("{to}/users/grace"))
        );
        assert_eq!((stats.refs_rewritten, stats.refs_foreign), (1, 1));
        // Text that merely looks like a path is left alone.
        assert_eq!(
            v.pointer("/mapValue/fields/list/arrayValue/values/1/stringValue")
                .unwrap(),
            &json!(format!("{from}/not-a-reference"))
        );
    }

    #[test]
    fn a_merge_names_every_leaf() {
        let fields = json!({
            "name": {"stringValue": "Ada"},
            "address": {"mapValue": {"fields": {
                "city": {"stringValue": "London"},
                "geo": {"mapValue": {"fields": {"lat": {"doubleValue": 51.5}}}},
                "empty": {"mapValue": {}},
            }}},
            "odd key": {"nullValue": null},
        });
        let mut out = Vec::new();
        leaf_paths(fields.as_object().unwrap(), "", &mut out);
        out.sort();
        assert_eq!(
            out,
            vec![
                "`odd key`",
                "address.city",
                "address.empty",
                "address.geo.lat",
                "name"
            ]
        );
    }

    /// Everything in `file` after its header, by path.
    fn docs_of(file: &Path) -> std::collections::BTreeMap<String, Value> {
        std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .skip(1)
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                (v["path"].as_str().unwrap().to_string(), v["fields"].clone())
            })
            .collect()
    }

    /// Export, import (same project, another project, each conflict mode,
    /// cancelled) against the emulator on 8085; skipped when it isn't up.
    #[test]
    fn live_export_and_import_round_trip() {
        use crate::drivers::live;
        use crate::engine::Engine;
        if !live::reachable(8085) {
            return;
        }
        let rt = crate::db::runtime();
        let open = |project: &str| {
            let mut c = live::conn(Engine::Firestore, 8085, project, "");
            c.firestore = Some(crate::db::FirestoreProfile {
                auth: crate::db::FirestoreAuth::Emulator,
            });
            let db = rt
                .block_on(crate::drivers::connect(
                    &c,
                    c.host.clone(),
                    c.port,
                    String::new(),
                ))
                .expect("connect");
            db.driver().firestore().expect("firestore").clone()
        };
        let a = open("demo-workspace");
        let b = open("demo-second");
        let dbid = "(default)";
        let coll = format!("io_{}", super::super::auto_id());
        let root_a = a.root(dbid);
        let doc = |path: &str, fields: Value| json!({"update": {"name": format!("{root_a}/{path}"), "fields": fields}});
        rt.block_on(a.commit(
            dbid,
            vec![
                doc(
                    &format!("{coll}/ada"),
                    json!({
                        "name": {"stringValue": "Ada"},
                        "age": {"integerValue": "36"},
                        "whole": {"doubleValue": 9.0},
                        "big": {"integerValue": "9007199254740993"},
                        "admin": {"booleanValue": true},
                        "nothing": {"nullValue": null},
                        "born": {"timestampValue": "1815-12-10T01:02:03.123456Z"},
                        "home": {"geoPointValue": {"latitude": 51.5, "longitude": -0.12}},
                        "avatar": {"bytesValue": "3q2+7w=="},
                        "boss": {"referenceValue": format!("{root_a}/{coll}/bob")},
                        "elsewhere": {"referenceValue": "projects/other/databases/(default)/documents/x/y"},
                        "address": {"mapValue": {"fields": {
                            "city": {"stringValue": "London"},
                            "empty": {"mapValue": {}},
                        }}},
                        "mixed": {"arrayValue": {"values": [
                            {"integerValue": "1"},
                            {"doubleValue": 1.0},
                            {"stringValue": "1"},
                            {"nullValue": null},
                            {"mapValue": {"fields": {"ref": {"referenceValue": format!("{root_a}/{coll}/bob")}}}},
                        ]}},
                        "none": {"arrayValue": {}},
                    }),
                ),
                doc(&format!("{coll}/bob"), json!({"name": {"stringValue": "Bob"}})),
                doc(&format!("{coll}/ada/orders/o1"), json!({"total": {"doubleValue": 12.5}})),
                doc(
                    &format!("{coll}/ada/orders/o1/events/e1"),
                    json!({"at": {"timestampValue": "2026-12-01T00:00:00Z"}}),
                ),
                // Its parent document doesn't exist.
                doc(&format!("{coll}/ghost/notes/n1"), json!({"text": {"stringValue": "hi"}})),
            ],
        ))
        .expect("seed");

        let dir = std::env::temp_dir().join(format!("fs-io-{coll}"));
        std::fs::create_dir_all(&dir).unwrap();
        let export = |fs: &Firestore, table: &str, sub: bool, name: &str| {
            let file = dir.join(name);
            let stats = rt
                .block_on(fs.export_typed(dbid, table, None, sub, file.clone(), Arc::default()))
                .expect("export");
            (file, stats)
        };
        let import = |fs: &Firestore, file: &Path, target: Option<&str>, how: Conflict| {
            rt.block_on(fs.import_typed(
                dbid,
                file.to_path_buf(),
                target.map(str::to_string),
                how,
                Arc::default(),
            ))
            .expect("import")
        };

        // Export: everything below, the parentless subcollection included.
        let (file, stats) = export(&a, &coll, true, "a.jsonl");
        assert_eq!(stats.documents, 5);
        let info = inspect(&file).expect("inspect");
        assert_eq!(info.documents, 5);
        assert_eq!(info.header.root, coll);
        assert_eq!(info.header.project, "demo-workspace");
        let original = docs_of(&file);
        assert!(original.contains_key(&format!("{coll}/ghost/notes/n1")));
        // Without subcollections: the collection's own documents.
        let (_, flat) = export(&a, &coll, false, "flat.jsonl");
        assert_eq!(flat.documents, 2);
        // One document, with what is below it.
        let (one, stats) = export(
            &a,
            &super::super::fields_table(&format!("{coll}/ada"), &[]),
            true,
            "one.jsonl",
        );
        assert_eq!(stats.documents, 3);
        assert_eq!(inspect(&one).unwrap().header.kind, "document");
        // A filtered export.
        let only = Some(WhereClause {
            sql: "x".into(),
            params: vec![],
            terms: vec![crate::db::FilterTerm {
                column: "name".into(),
                op: crate::filter::FilterOp::Eq,
                value: "Bob".into(),
            }],
        });
        let filtered = dir.join("filtered.jsonl");
        let stats = rt
            .block_on(a.export_typed(dbid, &coll, only, true, filtered.clone(), Arc::default()))
            .expect("filtered export");
        assert_eq!(stats.documents, 1);

        // Into an empty collection of the same project: identical documents.
        let copy = format!("{coll}_copy");
        let stats = import(&a, &file, Some(&copy), Conflict::Skip);
        assert_eq!((stats.written, stats.skipped, stats.failed), (5, 0, 0));
        assert_eq!((stats.refs_rewritten, stats.refs_foreign), (0, 1));
        let (again, _) = export(&a, &copy, true, "copy.jsonl");
        let copied: std::collections::BTreeMap<String, Value> = docs_of(&again)
            .into_iter()
            .map(|(p, f)| (p.replacen(&copy, &coll, 1), f))
            .collect();
        assert_eq!(copied, original);

        // Into another project: identical but for where references point.
        let stats = import(&b, &file, None, Conflict::Overwrite);
        assert_eq!((stats.written, stats.failed), (5, 0));
        assert_eq!((stats.refs_rewritten, stats.refs_foreign), (2, 1));
        let (in_b, _) = export(&b, &coll, true, "b.jsonl");
        let moved: Value = serde_json::from_str(
            &serde_json::to_string(&original)
                .unwrap()
                .replace(&root_a, &b.root(dbid)),
        )
        .unwrap();
        assert_eq!(serde_json::to_value(docs_of(&in_b)).unwrap(), moved);
        let ada = rt
            .block_on(b.get_doc(dbid, &format!("{coll}/ada")))
            .unwrap();
        assert_eq!(
            ada["fields"]["big"],
            json!({"integerValue": "9007199254740993"})
        );
        assert_eq!(ada["fields"]["whole"], json!({"doubleValue": 9.0}));
        assert_eq!(
            ada["fields"]["born"],
            json!({"timestampValue": "1815-12-10T01:02:03.123456Z"})
        );

        // Each way of meeting a document that is already there.
        let root_b = b.root(dbid);
        let change = || {
            rt.block_on(b.commit(
                dbid,
                vec![json!({"update": {
                    "name": format!("{root_b}/{coll}/bob"),
                    "fields": {"name": {"stringValue": "Changed"}, "extra": {"integerValue": "1"}},
                }})],
            ))
            .expect("change")
        };
        let bob = || {
            rt.block_on(b.get_doc(dbid, &format!("{coll}/bob")))
                .unwrap()["fields"]
                .clone()
        };
        change();
        let stats = import(&b, &file, None, Conflict::Skip);
        assert_eq!((stats.written, stats.skipped, stats.failed), (0, 5, 0));
        assert_eq!(bob()["name"], json!({"stringValue": "Changed"}));
        let stats = import(&b, &file, None, Conflict::Merge);
        assert_eq!((stats.written, stats.failed), (5, 0));
        assert_eq!(bob()["name"], json!({"stringValue": "Bob"}));
        assert_eq!(bob()["extra"], json!({"integerValue": "1"}));
        let stats = import(&b, &file, None, Conflict::Overwrite);
        assert_eq!((stats.written, stats.failed), (5, 0));
        assert_eq!(bob(), json!({"name": {"stringValue": "Bob"}}));

        // More than a page each way, and stopping part-way.
        let many = format!("{coll}_many");
        let writes: Vec<Value> = (0..450)
            .map(|i| {
                doc(
                    &format!("{many}/d{i:04}"),
                    json!({"n": {"integerValue": i.to_string()}}),
                )
            })
            .collect();
        rt.block_on(a.commit(dbid, writes)).expect("seed many");
        let (big, stats) = export(&a, &many, true, "many.jsonl");
        assert_eq!(stats.documents, 450);
        let stats = import(&b, &big, None, Conflict::Overwrite);
        assert_eq!(stats.written, 450);
        // Cancelled before it starts: nothing is written.
        let stopped: Arc<Progress> = Arc::default();
        stopped.cancel.store(true, Ordering::Relaxed);
        let target = format!("{many}_never");
        let stats = rt
            .block_on(b.import_typed(
                dbid,
                big.clone(),
                Some(target.clone()),
                Conflict::Overwrite,
                stopped,
            ))
            .unwrap();
        assert!(stats.cancelled);
        assert_eq!(stats.written, 0);
        // Cancelled after the first batch: that batch stays, the rest isn't sent.
        let part: Arc<Progress> = Arc::default();
        let watch = part.clone();
        let watcher = std::thread::spawn(move || {
            while watch.done.load(Ordering::Relaxed) == 0 {
                std::hint::spin_loop();
            }
            watch.cancel.store(true, Ordering::Relaxed);
        });
        let target = format!("{many}_part");
        let stats = rt
            .block_on(b.import_typed(
                dbid,
                big.clone(),
                Some(target.clone()),
                Conflict::Overwrite,
                part,
            ))
            .unwrap();
        watcher.join().unwrap();
        assert!(stats.cancelled);
        assert!(stats.written >= 200 && stats.written < 450, "{stats:?}");
        let (_, there) = export(&b, &target, false, "part.jsonl");
        assert_eq!(there.documents, stats.written);
        // A cancelled export leaves no file behind.
        let stopped: Arc<Progress> = Arc::default();
        stopped.cancel.store(true, Ordering::Relaxed);
        let gone = dir.join("cancelled.jsonl");
        let stats = rt
            .block_on(a.export_typed(dbid, &many, None, true, gone.clone(), stopped))
            .unwrap();
        assert!(stats.cancelled);
        assert!(!gone.exists());

        // Not an export of ours.
        let plain = dir.join("plain.json");
        std::fs::write(&plain, "[{\"id\": 1}]").unwrap();
        assert!(inspect(&plain).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_this_apps_exports_are_read() {
        let h = Header {
            project: "p".into(),
            database: "(default)".into(),
            root: "users".into(),
            kind: "collection".into(),
            subcollections: true,
        };
        assert_eq!(Header::parse(&h.line()).unwrap(), h);
        assert!(Header::parse("[{\"id\": 1}]").is_err());
        assert!(
            Header::parse("{\"format\":\"workspace-firestore-export\",\"version\":2}").is_err()
        );
    }
}
