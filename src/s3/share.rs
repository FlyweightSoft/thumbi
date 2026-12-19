//! Sharing and syncing: upload links, links for any time up to a week,
//! "Copy as…" snippets (AWS CLI, .env, Python, JavaScript), comparing a
//! folder on this Mac with one in the store and copying either way, and
//! copying between two stores.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use s3::Region;

use super::{Progress, Store, ok};

/// The longest a signed link can last (S3's own limit).
pub const LINK_MAX: u32 = 7 * 86_400;

/// `90m`, `12h`, `3d`, `1w` (or plain minutes) as seconds; one minute to a
/// week.
pub fn parse_duration(text: &str) -> Result<u32, String> {
    let t = text.trim().to_lowercase();
    let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (number, unit) = t.split_at(split);
    let n: u64 = number
        .parse()
        .map_err(|_| format!("“{text}” is not a time: write 90m, 12h or 3d."))?;
    let scale: u64 = match unit.trim() {
        "" | "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        "w" | "week" | "weeks" => 7 * 86_400,
        other => return Err(format!("“{other}” is not a unit: use m, h, d or w.")),
    };
    let seconds = n.saturating_mul(scale);
    if seconds < 60 {
        return Err("A link lasts a minute at least.".into());
    }
    if seconds > LINK_MAX as u64 {
        return Err("A link lasts a week at most (S3's limit).".into());
    }
    Ok(seconds as u32)
}

/// `3600` as `1 hour`, `90000` as `25 hours`, `259200` as `3 days`.
pub fn duration_text(seconds: u32) -> String {
    let plural = |n: u32, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    if seconds.is_multiple_of(86_400) {
        plural(seconds / 86_400, "day")
    } else if seconds.is_multiple_of(3600) {
        plural(seconds / 3600, "hour")
    } else {
        plural(seconds.div_ceil(60), "minute")
    }
}

/// What a snippet is about.
#[derive(Clone, Debug)]
pub struct Target {
    /// Empty for Amazon S3.
    pub endpoint: String,
    pub region: String,
    pub access_key: String,
    /// Left out (a placeholder) when not given.
    pub secret: Option<String>,
    pub path_style: bool,
    pub bucket: String,
    /// "" = the bucket; a folder's ends with `/`.
    pub key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snippet {
    AwsCli,
    Env,
    Python,
    JavaScript,
}

pub const SNIPPETS: [(Snippet, &str); 4] = [
    (Snippet::AwsCli, "AWS CLI Command"),
    (Snippet::Env, ".env Settings"),
    (Snippet::Python, "Python (boto3)"),
    (Snippet::JavaScript, "JavaScript (AWS SDK)"),
];

impl Target {
    fn url(&self) -> String {
        format!("s3://{}/{}", self.bucket, self.key)
    }

    fn secret(&self) -> &str {
        self.secret.as_deref().unwrap_or("YOUR_SECRET_KEY")
    }

    fn file_name(&self) -> &str {
        super::name_of(&self.key)
    }

    pub fn snippet(&self, kind: Snippet) -> String {
        match kind {
            Snippet::AwsCli => self.cli(),
            Snippet::Env => self.env(),
            Snippet::Python => self.python(),
            Snippet::JavaScript => self.javascript(),
        }
    }

    fn cli(&self) -> String {
        let endpoint = if self.endpoint.is_empty() {
            String::new()
        } else {
            format!(" --endpoint-url {}", self.endpoint)
        };
        let region = format!(" --region {}", self.region);
        if self.key.is_empty() {
            format!("aws s3 ls {}{region}{endpoint}", self.url())
        } else if self.key.ends_with('/') {
            format!(
                "aws s3 sync {} ./{}{region}{endpoint}",
                self.url(),
                self.file_name()
            )
        } else {
            format!(
                "aws s3 cp {} ./{}{region}{endpoint}",
                self.url(),
                self.file_name()
            )
        }
    }

    fn env(&self) -> String {
        let mut lines = vec![
            format!("AWS_ACCESS_KEY_ID={}", self.access_key),
            format!("AWS_SECRET_ACCESS_KEY={}", self.secret()),
            format!("AWS_REGION={}", self.region),
        ];
        if !self.endpoint.is_empty() {
            lines.push(format!("AWS_ENDPOINT_URL={}", self.endpoint));
        }
        if self.path_style {
            lines.push("AWS_S3_FORCE_PATH_STYLE=true".into());
        }
        lines.push(format!("S3_BUCKET={}", self.bucket));
        if !self.key.is_empty() {
            let name = if self.key.ends_with('/') {
                "S3_PREFIX"
            } else {
                "S3_KEY"
            };
            lines.push(format!("{name}={}", self.key));
        }
        lines.join("\n") + "\n"
    }

    fn python(&self) -> String {
        let mut args = vec![
            format!("    aws_access_key_id=\"{}\",", self.access_key),
            format!("    aws_secret_access_key=\"{}\",", self.secret()),
            format!("    region_name=\"{}\",", self.region),
        ];
        if !self.endpoint.is_empty() {
            args.push(format!("    endpoint_url=\"{}\",", self.endpoint));
        }
        if self.path_style {
            args.push(
                "    config=botocore.config.Config(s3={\"addressing_style\": \"path\"}),".into(),
            );
        }
        let head = format!(
            "import boto3{}\n\ns3 = boto3.client(\n    \"s3\",\n{}\n)\n",
            if self.path_style {
                "\nimport botocore.config"
            } else {
                ""
            },
            args.join("\n")
        );
        let body = if self.key.is_empty() || self.key.ends_with('/') {
            format!(
                "for page in s3.get_paginator(\"list_objects_v2\").paginate(\n    Bucket=\"{}\", Prefix=\"{}\"\n):\n    for obj in page.get(\"Contents\", []):\n        print(obj[\"Key\"], obj[\"Size\"])\n",
                self.bucket, self.key
            )
        } else {
            format!(
                "s3.download_file(\"{}\", \"{}\", \"{}\")\n",
                self.bucket,
                self.key,
                self.file_name()
            )
        };
        format!("{head}\n{body}")
    }

    fn javascript(&self) -> String {
        let mut opts = vec![
            format!("  region: \"{}\",", self.region),
            format!(
                "  credentials: {{ accessKeyId: \"{}\", secretAccessKey: \"{}\" }},",
                self.access_key,
                self.secret()
            ),
        ];
        if !self.endpoint.is_empty() {
            opts.push(format!("  endpoint: \"{}\",", self.endpoint));
        }
        if self.path_style {
            opts.push("  forcePathStyle: true,".into());
        }
        let (import, body) = if self.key.is_empty() || self.key.ends_with('/') {
            (
                "ListObjectsV2Command",
                format!(
                    "const out = await s3.send(new ListObjectsV2Command({{ Bucket: \"{}\", Prefix: \"{}\" }}));\nfor (const o of out.Contents ?? []) console.log(o.Key, o.Size);\n",
                    self.bucket, self.key
                ),
            )
        } else {
            (
                "GetObjectCommand",
                format!(
                    "const out = await s3.send(new GetObjectCommand({{ Bucket: \"{}\", Key: \"{}\" }}));\nconst text = await out.Body.transformToString();\n",
                    self.bucket, self.key
                ),
            )
        };
        format!(
            "import {{ S3Client, {import} }} from \"@aws-sdk/client-s3\";\n\nconst s3 = new S3Client({{\n{}\n}});\n\n{body}",
            opts.join("\n")
        )
    }
}

/// A file on one side of a sync: its size and when it changed
/// (`2026-01-31T10:00:00`, UTC).
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    pub size: u64,
    pub modified: String,
}

/// What a sync would do, by path below both folders.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncPlan {
    /// Upload: new here, or changed here since.
    pub push: Vec<(String, u64)>,
    /// Download: new there, or changed there since.
    pub pull: Vec<(String, u64)>,
    /// The same on both sides.
    pub same: usize,
}

/// Like `aws s3 sync`: a file goes across when the other side has none,
/// its size differs, or it changed later than the other side's copy.
pub fn plan_sync(
    local: &std::collections::BTreeMap<String, Side>,
    remote: &std::collections::BTreeMap<String, Side>,
) -> SyncPlan {
    let mut plan = SyncPlan::default();
    let t = |s: &Side| s.modified.get(..19).unwrap_or(&s.modified).to_string();
    for (path, here) in local {
        match remote.get(path) {
            None => plan.push.push((path.clone(), here.size)),
            Some(there) => {
                let differs = here.size != there.size;
                let mut moved = false;
                if differs || t(here) > t(there) {
                    plan.push.push((path.clone(), here.size));
                    moved = true;
                }
                if differs || t(there) > t(here) {
                    plan.pull.push((path.clone(), there.size));
                    moved = true;
                }
                if !moved {
                    plan.same += 1;
                }
            }
        }
    }
    for (path, there) in remote {
        if !local.contains_key(path) {
            plan.pull.push((path.clone(), there.size));
        }
    }
    plan
}

/// Files below `dir` (hidden ones and `.DS_Store` left out), by path.
pub fn local_files(dir: &Path) -> Result<std::collections::BTreeMap<String, Side>, String> {
    let mut out = std::collections::BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(folder) = todo.pop() {
        let read = std::fs::read_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                todo.push(path);
                continue;
            }
            let rel = path
                .strip_prefix(dir)
                .map_err(|e| e.to_string())?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/");
            let modified = meta
                .modified()
                .ok()
                .map(|t| {
                    chrono::DateTime::<chrono::Utc>::from(t)
                        .format("%Y-%m-%dT%H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            out.insert(
                rel,
                Side {
                    size: meta.len(),
                    modified,
                },
            );
        }
    }
    Ok(out)
}

impl Store {
    /// Where the store is, as a snippet wants it ("" for Amazon S3).
    pub fn endpoint(&self) -> String {
        match &self.region {
            Region::Custom { endpoint, .. } => endpoint.clone(),
            _ => String::new(),
        }
    }

    pub fn region_name(&self) -> String {
        self.region.to_string()
    }

    pub fn access_key(&self) -> String {
        self.credentials.access_key.clone().unwrap_or_default()
    }

    pub fn path_style(&self) -> bool {
        self.path_style
    }

    /// A link to upload one file to `key` (with `curl -T file 'link'`).
    pub async fn upload_link(
        &self,
        bucket: &str,
        key: &str,
        seconds: u32,
    ) -> Result<String, String> {
        self.bucket(bucket)?
            .presign_put(key, seconds, None, None)
            .await
            .map_err(|e| format!("Could not make a link: {e}"))
    }

    /// Files under `prefix`, by path below it.
    pub async fn remote_files(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<std::collections::BTreeMap<String, Side>, String> {
        let handle = self.bucket(bucket)?;
        let mut out = std::collections::BTreeMap::new();
        let mut from = None;
        loop {
            let (page, status) = handle
                .list_page(prefix.to_string(), None, from, None, Some(super::PAGE))
                .await
                .map_err(|e| format!("Could not list {bucket}/{prefix}: {e}"))?;
            ok(status, &format!("Listing {bucket}/{prefix}"))?;
            for o in page.contents {
                if o.key.ends_with('/') {
                    continue;
                }
                let rel = o.key[prefix.len()..].to_string();
                out.insert(
                    rel,
                    Side {
                        size: o.size,
                        modified: o.last_modified,
                    },
                );
            }
            from = page.next_continuation_token.filter(|_| page.is_truncated);
            if from.is_none() {
                return Ok(out);
            }
        }
    }

    /// Upload these paths (below `dir`) to the same paths below `prefix`.
    pub async fn push(
        &self,
        bucket: &str,
        prefix: &str,
        dir: &Path,
        paths: &[String],
        progress: &Arc<Progress>,
    ) -> Result<usize, String> {
        for rel in paths {
            progress.check()?;
            let key = format!("{prefix}{rel}");
            let local: PathBuf = dir.join(rel);
            self.upload_as(
                bucket,
                &local,
                &super::parent(&key),
                Some(super::name_of(&key)),
                progress,
            )
            .await?;
        }
        Ok(paths.len())
    }

    /// Download these paths (below `prefix`) to the same paths below `dir`.
    pub async fn pull(
        &self,
        bucket: &str,
        prefix: &str,
        dir: &Path,
        paths: &[(String, u64)],
        progress: &Arc<Progress>,
    ) -> Result<usize, String> {
        for (rel, size) in paths {
            progress.check()?;
            // Never outside the folder chosen.
            let inside: PathBuf = rel
                .split('/')
                .filter(|p| !p.is_empty() && *p != "." && *p != "..")
                .collect();
            self.download(
                bucket,
                &format!("{prefix}{rel}"),
                *size,
                &dir.join(inside),
                progress,
            )
            .await?;
        }
        Ok(paths.len())
    }

    /// Copy an object or a folder into another store: each object comes
    /// down to a temporary file and goes up again.
    #[allow(clippy::too_many_arguments)]
    pub async fn copy_to_store(
        &self,
        from_bucket: &str,
        from: &str,
        size: u64,
        target: &Store,
        to_bucket: &str,
        to: &str,
        progress: &Arc<Progress>,
    ) -> Result<usize, String> {
        // (One of its own: two windows may copy files of the same name.)
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "thumbi-s3-across-{}-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            super::name_of(from)
        ));
        let _ = tokio::fs::remove_dir_all(&scratch).await;
        // Down (counted), then up (counted again: twice the bytes).
        let count = self
            .download(from_bucket, from, size, &scratch, progress)
            .await?;
        let up = if from.ends_with('/') {
            let files = local_files(&scratch)?;
            let paths: Vec<String> = files.keys().cloned().collect();
            target.push(to_bucket, to, &scratch, &paths, progress).await
        } else {
            target
                .upload_as(
                    to_bucket,
                    &scratch,
                    &super::parent(to),
                    Some(super::name_of(to)),
                    progress,
                )
                .await
        };
        let _ = tokio::fs::remove_dir_all(&scratch).await;
        let _ = tokio::fs::remove_file(&scratch).await;
        up?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn durations_read_in_minutes_hours_days() {
        assert_eq!(parse_duration("90m"), Ok(5400));
        assert_eq!(parse_duration("12 h"), Ok(43_200));
        assert_eq!(parse_duration("3d"), Ok(259_200));
        assert_eq!(parse_duration("1w"), Ok(LINK_MAX));
        assert_eq!(parse_duration("30"), Ok(1800));
        assert!(parse_duration("8d").is_err());
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("0m").is_err());
        assert_eq!(duration_text(259_200), "3 days");
        assert_eq!(duration_text(3600), "1 hour");
        assert_eq!(duration_text(5400), "90 minutes");
    }

    #[test]
    fn snippets_name_the_endpoint_only_when_there_is_one() {
        let mut t = Target {
            endpoint: "http://127.0.0.1:9000".into(),
            region: "us-east-1".into(),
            access_key: "thumbi".into(),
            secret: None,
            path_style: true,
            bucket: "local".into(),
            key: "a/b.txt".into(),
        };
        assert_eq!(
            t.snippet(Snippet::AwsCli),
            "aws s3 cp s3://local/a/b.txt ./b.txt --region us-east-1 --endpoint-url http://127.0.0.1:9000"
        );
        let env = t.snippet(Snippet::Env);
        assert!(env.contains("AWS_SECRET_ACCESS_KEY=YOUR_SECRET_KEY"));
        assert!(env.contains("S3_KEY=a/b.txt") && env.contains("AWS_S3_FORCE_PATH_STYLE=true"));
        assert!(
            t.snippet(Snippet::Python)
                .contains("download_file(\"local\", \"a/b.txt\"")
        );
        assert!(
            t.snippet(Snippet::JavaScript)
                .contains("forcePathStyle: true")
        );
        t.endpoint.clear();
        t.key = "logs/".into();
        assert_eq!(
            t.snippet(Snippet::AwsCli),
            "aws s3 sync s3://local/logs/ ./logs --region us-east-1"
        );
        assert!(!t.snippet(Snippet::Env).contains("ENDPOINT"));
    }

    #[test]
    fn a_sync_moves_new_and_changed_files_each_way() {
        let side = |size, modified: &str| Side {
            size,
            modified: modified.into(),
        };
        let local = BTreeMap::from([
            ("new-here.txt".to_string(), side(1, "2026-01-01T00:00:00")),
            ("same.txt".to_string(), side(5, "2026-01-01T00:00:00")),
            (
                "edited-here.txt".to_string(),
                side(5, "2026-03-01T00:00:00"),
            ),
            (
                "bigger-there.txt".to_string(),
                side(5, "2026-01-01T00:00:00"),
            ),
        ]);
        let remote = BTreeMap::from([
            (
                "new-there.txt".to_string(),
                side(2, "2026-01-01T00:00:00.000Z"),
            ),
            ("same.txt".to_string(), side(5, "2026-01-01T00:00:00.000Z")),
            (
                "edited-here.txt".to_string(),
                side(5, "2026-02-01T00:00:00.000Z"),
            ),
            (
                "bigger-there.txt".to_string(),
                side(9, "2026-01-01T00:00:00.000Z"),
            ),
        ]);
        let plan = plan_sync(&local, &remote);
        let names = |v: &[(String, u64)]| v.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(&plan.push),
            ["bigger-there.txt", "edited-here.txt", "new-here.txt"]
        );
        assert_eq!(names(&plan.pull), ["bigger-there.txt", "new-there.txt"]);
        assert_eq!(plan.same, 1);
    }
}
