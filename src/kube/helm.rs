//! Helm releases, read the way Helm 3 stores them: one Secret per revision
//! (`owner=helm`, type `helm.sh/release.v1`), whose `release` value is the
//! release as gzipped JSON, base64 encoded (inside the Secret's own base64).
//!
//! Only reading: nothing here installs, upgrades or rolls back.

use std::io::Read as _;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use k8s_openapi::api::core::v1::Secret;
use kube::Client;
use kube::api::{Api, ListParams};
use serde_json::Value;

use super::browse::{Cell, Details, Entry, Fact, Row, Table, Tone};

/// One revision of a release.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub name: String,
    pub namespace: String,
    pub revision: i64,
    pub status: String,
    pub chart: String,
    pub chart_version: String,
    pub app_version: String,
    pub updated: Option<String>,
    pub description: String,
    /// The values set for it (not the chart's defaults).
    pub values: Value,
    pub manifest: String,
    pub notes: String,
}

/// A stored release from the Secret's `release` value (already out of the
/// Secret's own base64).
pub fn decode(raw: &[u8]) -> Result<Release, String> {
    let text = std::str::from_utf8(raw).map_err(|e| e.to_string())?;
    let zipped = base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .map_err(|e| format!("not base64: {e}"))?;
    let mut json = Vec::new();
    // (Old releases were stored without gzip.)
    if zipped.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(&zipped[..])
            .read_to_end(&mut json)
            .map_err(|e| format!("not gzip: {e}"))?;
    } else {
        json = zipped;
    }
    let v: Value = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    let s = |p: &str| {
        v.pointer(p)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    Ok(Release {
        name: s("/name"),
        namespace: s("/namespace"),
        revision: v.pointer("/version").and_then(Value::as_i64).unwrap_or(0),
        status: s("/info/status"),
        chart: s("/chart/metadata/name"),
        chart_version: s("/chart/metadata/version"),
        app_version: s("/chart/metadata/appVersion"),
        updated: v
            .pointer("/info/last_deployed")
            .and_then(Value::as_str)
            .map(str::to_string),
        description: s("/info/description"),
        values: v.pointer("/config").cloned().unwrap_or(Value::Null),
        manifest: s("/manifest"),
        notes: s("/info/notes"),
    })
}

fn status_tone(status: &str) -> Tone {
    match status {
        "deployed" => Tone::Good,
        "superseded" | "uninstalled" => Tone::Muted,
        "failed" => Tone::Bad,
        _ => Tone::Warn,
    }
}

/// Every stored revision in `namespace` ("*": all), newest first per release.
async fn revisions(client: Client, namespace: &str) -> Result<Vec<Release>, String> {
    let api: Api<Secret> = if namespace == "*" {
        Api::all(client)
    } else {
        Api::namespaced(client, namespace)
    };
    let list = api
        .list(&ListParams::default().labels("owner=helm"))
        .await
        .map_err(|e| super::error::AppError::from(e).to_string())?;
    let mut out: Vec<Release> = list
        .items
        .iter()
        .filter(|s| s.type_.as_deref() == Some("helm.sh/release.v1"))
        .filter_map(|s| s.data.as_ref()?.get("release"))
        .filter_map(|raw| decode(&raw.0).ok())
        .collect();
    out.sort_by(|a, b| {
        (&a.namespace, &a.name, b.revision).cmp(&(&b.namespace, &b.name, a.revision))
    });
    Ok(out)
}

/// The latest revision of each release, as the browser's table.
pub fn table(all: &[Release], all_namespaces: bool, now: DateTime<Utc>) -> Table {
    let mut headers = vec!["Chart", "App Version", "Revision", "Status", "Updated"];
    let mut rows: Vec<Row> = Vec::new();
    for r in all {
        if rows
            .last()
            .is_some_and(|x| x.name == r.name && x.namespace == r.namespace)
        {
            continue;
        }
        let mut cells = vec![
            Cell::text(format!("{}-{}", r.chart, r.chart_version)),
            Cell::text(r.app_version.clone()),
            Cell::num(r.revision),
            Cell::text(r.status.clone()).tone(status_tone(&r.status)),
            Cell::age(r.updated.as_deref(), now),
        ];
        if all_namespaces {
            cells.insert(0, Cell::text(r.namespace.clone()).tone(Tone::Muted));
        }
        rows.push(Row {
            name: r.name.clone(),
            namespace: r.namespace.clone(),
            cells,
            labels: Vec::new(),
        });
    }
    if all_namespaces {
        headers.insert(0, "Namespace");
    }
    Table { headers, rows }
}

/// One release for the detail pane: its latest revision's facts and its
/// history and notes (Summary), and its values and manifest (YAML).
pub fn details(history: &[&Release], now: DateTime<Utc>) -> Option<Details> {
    let latest = history.first()?;
    let fact = |label: &str, value: String, tone: Tone| Fact {
        label: label.into(),
        value,
        tone,
    };
    let mut facts = vec![
        fact("Namespace", latest.namespace.clone(), Tone::Plain),
        fact("Status", latest.status.clone(), status_tone(&latest.status)),
        fact(
            "Chart",
            format!("{} {}", latest.chart, latest.chart_version),
            Tone::Plain,
        ),
    ];
    if !latest.app_version.is_empty() {
        facts.push(fact("App version", latest.app_version.clone(), Tone::Plain));
    }
    facts.push(fact("Revision", latest.revision.to_string(), Tone::Plain));
    for r in history {
        facts.push(fact(
            &format!("Revision {}", r.revision),
            format!(
                "{}, {} ago: {}  ({} {})",
                r.status,
                Cell::age(r.updated.as_deref(), now).text,
                r.description,
                r.chart,
                r.chart_version
            ),
            if r.revision == latest.revision {
                status_tone(&r.status)
            } else {
                Tone::Muted
            },
        ));
    }
    let values = match &latest.values {
        Value::Null => String::new(),
        Value::Object(m) if m.is_empty() => String::new(),
        v => serde_norway::to_string(v).unwrap_or_default(),
    };
    let yaml = format!(
        "# Values set for revision {} {}\n{values}\n# What it installed\n{}\n",
        latest.revision,
        if values.is_empty() {
            "(none: the chart's defaults)"
        } else {
            ""
        },
        latest.manifest.trim()
    );
    let mut entries = Vec::new();
    if !latest.notes.trim().is_empty() {
        entries.push(Entry {
            key: "Notes".into(),
            value: latest.notes.trim().to_string(),
            secret: false,
        });
    }
    Some(Details {
        facts,
        labels: Vec::new(),
        annotations: Vec::new(),
        containers: Vec::new(),
        conditions: Vec::new(),
        entries,
        events: Vec::new(),
        yaml,
        yaml_revealed: None,
    })
}

pub async fn list(client: Client, namespace: &str) -> Result<Table, String> {
    let all = revisions(client, namespace).await?;
    Ok(table(&all, namespace == "*", Utc::now()))
}

pub async fn count(client: Client, namespace: &str) -> Result<usize, String> {
    Ok(list(client, namespace).await?.rows.len())
}

pub async fn read(client: Client, namespace: &str, name: &str) -> Result<Details, String> {
    let all = revisions(client, namespace).await?;
    let history: Vec<&Release> = all.iter().filter(|r| r.name == name).collect();
    details(&history, Utc::now()).ok_or_else(|| format!("release '{name}' is gone"))
}

#[cfg(test)]
mod tests {
    use super::{decode, details, table};
    use base64::Engine as _;
    use std::io::Write as _;

    fn stored(name: &str, revision: i64, status: &str) -> Vec<u8> {
        let json = serde_json::json!({
            "name": name, "namespace": "web", "version": revision,
            "info": {"status": status, "last_deployed": "2026-01-01T00:00:00Z",
                     "description": "Upgrade complete", "notes": "Visit it."},
            "chart": {"metadata": {"name": "nginx", "version": "1.2.3", "appVersion": "1.27"}},
            "config": {"replicaCount": revision},
            "manifest": "---\nkind: Service\n"
        });
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(json.to_string().as_bytes()).unwrap();
        base64::engine::general_purpose::STANDARD
            .encode(gz.finish().unwrap())
            .into_bytes()
    }

    #[test]
    fn reads_stored_releases() {
        let r = decode(&stored("site", 2, "deployed")).unwrap();
        assert_eq!(
            (r.name.as_str(), r.revision, r.status.as_str()),
            ("site", 2, "deployed")
        );
        assert_eq!(r.chart_version, "1.2.3");
        assert_eq!(r.values["replicaCount"], 2);
        assert!(decode(b"not base64!").is_err());

        let all = vec![
            decode(&stored("site", 2, "deployed")).unwrap(),
            decode(&stored("site", 1, "superseded")).unwrap(),
        ];
        let now = chrono::Utc::now();
        let t = table(&all, false, now);
        assert_eq!(t.rows.len(), 1, "one row per release");
        assert_eq!(t.rows[0].cells[2].text, "2");
        let d = details(&all.iter().collect::<Vec<_>>(), now).unwrap();
        assert!(d.yaml.contains("\nreplicaCount: 2\n"), "{}", d.yaml);
        assert!(d.yaml.contains("kind: Service"));
        assert!(
            d.facts
                .iter()
                .any(|f| f.label == "Revision 1" && f.value.starts_with("superseded"))
        );
        assert_eq!(d.entries[0].key, "Notes");
    }
}
