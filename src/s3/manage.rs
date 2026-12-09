//! A bucket's settings and an object's history: versioning, earlier
//! versions (listed, downloaded, restored, deleted), lifecycle rules, CORS
//! rules, and uploads left unfinished.
//!
//! The client has no calls for versions or for reading CORS rules back, so
//! those requests are signed here (AWS Signature Version 4).

use s3::serde_types::{
    AbortIncompleteMultipartUpload, BucketLifecycleConfiguration, Expiration, LifecycleFilter,
    LifecycleRule, NoncurrentVersionExpiration, Transition,
};
use sha2::{Digest, Sha256};

use super::{Store, copy_source, ok};

// ---- signing ----

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 64;
    let mut k = if key.len() > BLOCK {
        Sha256::digest(key).to_vec()
    } else {
        key.to_vec()
    };
    k.resize(BLOCK, 0);
    let inner: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let outer: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let mut h = Sha256::new();
    h.update(&inner);
    h.update(data);
    let first = h.finalize();
    let mut h = Sha256::new();
    h.update(&outer);
    h.update(first);
    h.finalize().to_vec()
}

/// RFC 3986 encoding, as Signature Version 4 wants it.
fn encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b'/' if keep_slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// One request to sign.
struct Signed<'a> {
    method: &'a str,
    host: &'a str,
    /// Already as it goes on the wire (each segment encoded).
    path: &'a str,
    query: &'a [(&'a str, &'a str)],
    /// Lower-case names; host, x-amz-date and x-amz-content-sha256 are
    /// added.
    headers: Vec<(String, String)>,
    body: &'a [u8],
}

/// The headers to send (Authorization among them) for `req`, at
/// `amz_date` (`20130524T000000Z`).
fn sign(
    req: &Signed,
    access: &str,
    secret: &str,
    region: &str,
    amz_date: &str,
) -> (Vec<(String, String)>, String) {
    let date = &amz_date[..8];
    let payload = sha256_hex(req.body);
    let mut headers = req.headers.clone();
    headers.push(("host".into(), req.host.to_string()));
    headers.push(("x-amz-content-sha256".into(), payload.clone()));
    headers.push(("x-amz-date".into(), amz_date.to_string()));
    headers.sort();
    let mut query: Vec<(String, String)> = req
        .query
        .iter()
        .map(|(k, v)| (encode(k, false), encode(v, false)))
        .collect();
    query.sort();
    let query = query
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let canonical_headers: String = headers
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect();
    let signed_headers = headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!(
        "{}\n{}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload}",
        req.method, req.path
    );
    let scope = format!("{date}/{region}/s3/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical.as_bytes())
    );
    let key = [region.as_bytes(), b"s3", b"aws4_request"].iter().fold(
        hmac(format!("AWS4{secret}").as_bytes(), date.as_bytes()),
        |k, part| hmac(&k, part),
    );
    let signature = hex::encode(hmac(&key, to_sign.as_bytes()));
    headers.push((
        "authorization".into(),
        format!(
            "AWS4-HMAC-SHA256 Credential={access}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
        ),
    ));
    (headers, query)
}

// ---- reading S3's XML ----

/// The text between `<tag>` and `</tag>`, first found.
fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let from = xml.find(&open)? + open.len();
    let to = xml[from..].find(&close)? + from;
    Some(&xml[from..to])
}

/// Every `<tag>…</tag>`.
fn tags<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let from = i + open.len();
        let Some(len) = rest[from..].find(&close) else {
            break;
        };
        out.push(&rest[from..from + len]);
        rest = &rest[from + len + close.len()..];
    }
    out
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Why S3 refused, from its error body.
fn why(status: u16, body: &str) -> String {
    match (tag(body, "Code"), tag(body, "Message")) {
        (Some(code), Some(message)) => format!("{code}: {}", unescape(message)),
        (Some(code), None) => code.to_string(),
        _ => format!("the store answered {status}"),
    }
}

// ---- what is read ----

/// An object's version (or the marker left by deleting it).
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub id: String,
    pub latest: bool,
    pub modified: String,
    pub size: u64,
    pub etag: String,
    /// A delete marker: the object looks deleted from here on.
    pub deleted: bool,
}

/// A CORS rule.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CorsRule {
    pub origins: Vec<String>,
    pub methods: Vec<String>,
    pub headers: Vec<String>,
    pub expose: Vec<String>,
    pub max_age: Option<u32>,
}

impl CorsRule {
    /// `GET, PUT from https://app.example.com`.
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} from {}",
            self.methods.join(", "),
            self.origins.join(", ")
        );
        if !self.headers.is_empty() {
            s.push_str(&format!(" · headers {}", self.headers.join(", ")));
        }
        if let Some(age) = self.max_age {
            s.push_str(&format!(" · cached {age}s"));
        }
        s
    }

    fn xml(&self) -> String {
        let mut x = String::from("<CORSRule>");
        for (name, list) in [
            ("AllowedOrigin", &self.origins),
            ("AllowedMethod", &self.methods),
            ("AllowedHeader", &self.headers),
            ("ExposeHeader", &self.expose),
        ] {
            for v in list {
                x.push_str(&format!("<{name}>{}</{name}>", escape(v)));
            }
        }
        if let Some(age) = self.max_age {
            x.push_str(&format!("<MaxAgeSeconds>{age}</MaxAgeSeconds>"));
        }
        x.push_str("</CORSRule>");
        x
    }
}

fn parse_cors(xml: &str) -> Vec<CorsRule> {
    tags(xml, "CORSRule")
        .into_iter()
        .map(|r| {
            let all = |name| tags(r, name).into_iter().map(unescape).collect();
            CorsRule {
                origins: all("AllowedOrigin"),
                methods: all("AllowedMethod"),
                headers: all("AllowedHeader"),
                expose: all("ExposeHeader"),
                max_age: tag(r, "MaxAgeSeconds").and_then(|v| v.trim().parse().ok()),
            }
        })
        .collect()
}

fn parse_versions(xml: &str, key: &str) -> (Vec<Version>, Option<(String, String)>) {
    let mut out = Vec::new();
    // Versions and delete markers in the order given (newest first).
    let mut rest = xml;
    loop {
        let v = rest.find("<Version>");
        let d = rest.find("<DeleteMarker>");
        let (at, deleted, name) = match (v, d) {
            (Some(v), Some(d)) if d < v => (d, true, "DeleteMarker"),
            (Some(v), _) => (v, false, "Version"),
            (None, Some(d)) => (d, true, "DeleteMarker"),
            (None, None) => break,
        };
        let close = format!("</{name}>");
        let from = at + name.len() + 2;
        let Some(len) = rest[from..].find(&close) else {
            break;
        };
        let block = &rest[from..from + len];
        rest = &rest[from + len + close.len()..];
        if tag(block, "Key").map(unescape).as_deref() != Some(key) {
            continue;
        }
        out.push(Version {
            id: tag(block, "VersionId").unwrap_or("null").to_string(),
            latest: tag(block, "IsLatest") == Some("true"),
            modified: tag(block, "LastModified").unwrap_or_default().to_string(),
            size: tag(block, "Size").and_then(|s| s.parse().ok()).unwrap_or(0),
            etag: unescape(tag(block, "ETag").unwrap_or_default())
                .trim_matches('"')
                .to_string(),
            deleted,
        });
    }
    let next = (tag(xml, "IsTruncated") == Some("true")).then(|| {
        (
            tag(xml, "NextKeyMarker").map(unescape).unwrap_or_default(),
            tag(xml, "NextVersionIdMarker")
                .unwrap_or_default()
                .to_string(),
        )
    });
    (out, next)
}

/// Said when a store has no lifecycle rules (the local one among them).
pub const NO_LIFECYCLE: &str = "This store has no lifecycle rules (it answers Not Implemented).";

/// A lifecycle rule in words.
pub fn rule_summary(rule: &LifecycleRule) -> String {
    let mut parts = Vec::new();
    if let Some(e) = &rule.expiration {
        if let Some(days) = e.days {
            parts.push(format!("delete files {days} days after they are made"));
        } else if let Some(date) = &e.date {
            parts.push(format!("delete files on {date}"));
        }
        if e.expired_object_delete_marker == Some(true) {
            parts.push("clear delete markers left alone".into());
        }
    }
    if let Some(n) = &rule.noncurrent_version_expiration
        && let Some(days) = n.noncurrent_days
    {
        parts.push(format!("delete earlier versions after {days} days"));
    }
    for t in rule.transition.iter().flatten() {
        if let (Some(days), Some(class)) = (t.days, &t.storage_class) {
            parts.push(format!("move to {class} after {days} days"));
        }
    }
    if let Some(a) = &rule.abort_incomplete_multipart_upload
        && let Some(days) = a.days_after_initiation
    {
        parts.push(format!("abort unfinished uploads after {days} days"));
    }
    let scope = match rule.filter.as_ref().and_then(|f| f.prefix.clone()) {
        Some(p) if !p.is_empty() => format!("Under {p}: "),
        _ => "Everything: ".into(),
    };
    let off = if rule.status == "Enabled" {
        ""
    } else {
        " (off)"
    };
    let what = if parts.is_empty() {
        "nothing this app can show".to_string()
    } else {
        parts.join(", ")
    };
    format!("{scope}{what}{off}")
}

/// What a new lifecycle rule does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleKind {
    DeleteAfter,
    AbortUploads,
    OldVersions,
    Glacier,
}

pub const RULE_KINDS: [(RuleKind, &str); 4] = [
    (RuleKind::DeleteAfter, "Delete files after N days"),
    (
        RuleKind::OldVersions,
        "Delete earlier versions after N days",
    ),
    (
        RuleKind::AbortUploads,
        "Abort unfinished uploads after N days",
    ),
    (RuleKind::Glacier, "Move to Glacier after N days (Amazon)"),
];

pub fn new_rule(kind: RuleKind, days: u32, prefix: &str) -> LifecycleRule {
    let id = format!(
        "thumbi-{}-{days}d{}",
        match kind {
            RuleKind::DeleteAfter => "delete",
            RuleKind::AbortUploads => "abort",
            RuleKind::OldVersions => "versions",
            RuleKind::Glacier => "glacier",
        },
        if prefix.is_empty() {
            String::new()
        } else {
            format!("-{}", prefix.trim_end_matches('/').replace('/', "-"))
        }
    );
    LifecycleRule {
        abort_incomplete_multipart_upload: (kind == RuleKind::AbortUploads)
            .then(|| AbortIncompleteMultipartUpload::new(Some(days as i32))),
        expiration: (kind == RuleKind::DeleteAfter).then_some(Expiration {
            date: None,
            days: Some(days),
            expired_object_delete_marker: None,
        }),
        filter: Some(LifecycleFilter {
            and: None,
            object_size_greater_than: None,
            object_size_less_than: None,
            prefix: Some(prefix.to_string()),
            tag: None,
        }),
        id: Some(id),
        noncurrent_version_expiration: (kind == RuleKind::OldVersions).then_some({
            NoncurrentVersionExpiration {
                newer_noncurrent_versions: None,
                noncurrent_days: Some(days as i32),
            }
        }),
        noncurrent_version_transition: None,
        status: "Enabled".into(),
        transition: (kind == RuleKind::Glacier)
            .then(|| vec![Transition::new(None, Some(days), Some("GLACIER".into()))]),
    }
}

/// An upload begun and never finished (its parts are kept, and paid for).
#[derive(Clone, Debug, PartialEq)]
pub struct Unfinished {
    pub key: String,
    pub id: String,
    pub started: String,
}

/// `Enabled`, `Suspended`, or never turned on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Versioning {
    Off,
    Enabled,
    Suspended,
}

impl Store {
    /// Send a signed request to `bucket` (path `key`, "" = the bucket).
    async fn request(
        &self,
        method: &str,
        bucket: &str,
        key: &str,
        query: &[(&str, &str)],
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<(u16, String), String> {
        let handle = self.bucket(bucket)?;
        let base = reqwest::Url::parse(&handle.url()).map_err(|e| e.to_string())?;
        let host = match base.port() {
            Some(port) => format!("{}:{port}", base.host_str().unwrap_or_default()),
            None => base.host_str().unwrap_or_default().to_string(),
        };
        let mut path = base.path().trim_end_matches('/').to_string();
        path.push('/');
        path.push_str(&encode(key, true));
        let access = self.credentials.access_key.clone().unwrap_or_default();
        let secret = self.credentials.secret_key.clone().unwrap_or_default();
        let mut headers = headers;
        if let Some(token) = &self.credentials.session_token {
            headers.push(("x-amz-security-token".into(), token.clone()));
        }
        let amz_date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let (signed, query) = sign(
            &Signed {
                method,
                host: &host,
                path: &path,
                query,
                headers,
                body: &body,
            },
            &access,
            &secret,
            &self.region.to_string(),
            &amz_date,
        );
        let url = format!(
            "{}://{host}{path}{}{query}",
            base.scheme(),
            if query.is_empty() { "" } else { "?" }
        );
        let mut req = reqwest::Client::new().request(
            reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?,
            url,
        );
        for (k, v) in signed.into_iter().filter(|(k, _)| k != "host") {
            req = req.header(k, v);
        }
        let answer = req
            .body(body)
            .send()
            .await
            .map_err(|e| format!("Could not reach the store: {e}"))?;
        let status = answer.status().as_u16();
        let text = answer.text().await.unwrap_or_default();
        Ok((status, text))
    }

    /// The request, and its answer when it worked.
    #[allow(clippy::too_many_arguments)]
    async fn request_ok(
        &self,
        what: &str,
        method: &str,
        bucket: &str,
        key: &str,
        query: &[(&str, &str)],
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<String, String> {
        let (status, text) = self
            .request(method, bucket, key, query, headers, body)
            .await?;
        if (200..300).contains(&status) && !text.contains("<Error>") {
            Ok(text)
        } else {
            Err(format!("{what}: {}.", why(status, &text)))
        }
    }

    // ---- versioning ----

    pub async fn versioning(&self, bucket: &str) -> Result<Versioning, String> {
        let xml = self
            .request_ok(
                "Reading versioning",
                "GET",
                bucket,
                "",
                &[("versioning", "")],
                vec![],
                vec![],
            )
            .await?;
        Ok(match tag(&xml, "Status") {
            Some("Enabled") => Versioning::Enabled,
            Some("Suspended") => Versioning::Suspended,
            _ => Versioning::Off,
        })
    }

    pub async fn set_versioning(&self, bucket: &str, on: bool) -> Result<(), String> {
        let body = format!(
            "<VersioningConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Status>{}</Status></VersioningConfiguration>",
            if on { "Enabled" } else { "Suspended" }
        );
        self.request_ok(
            "Changing versioning",
            "PUT",
            bucket,
            "",
            &[("versioning", "")],
            vec![("content-type".into(), "application/xml".into())],
            body.into_bytes(),
        )
        .await
        .map(|_| ())
    }

    /// Every version of `key`, newest first (at most 1000).
    pub async fn versions(&self, bucket: &str, key: &str) -> Result<Vec<Version>, String> {
        let mut all = Vec::new();
        let mut marker: Option<(String, String)> = None;
        loop {
            let mut query: Vec<(&str, &str)> = vec![("versions", ""), ("prefix", key)];
            if let Some((k, v)) = &marker {
                query.push(("key-marker", k));
                query.push(("version-id-marker", v));
            }
            let xml = self
                .request_ok(
                    "Listing versions",
                    "GET",
                    bucket,
                    "",
                    &query,
                    vec![],
                    vec![],
                )
                .await?;
            let (found, next) = parse_versions(&xml, key);
            all.extend(found);
            // (Past this key, or enough.)
            match next {
                Some(next) if next.0 == key && all.len() < 1000 => marker = Some(next),
                _ => return Ok(all),
            }
        }
    }

    /// A link to download one version, for an hour.
    pub async fn version_link(&self, bucket: &str, key: &str, id: &str) -> Result<String, String> {
        let query = std::collections::HashMap::from([("versionId".to_string(), id.to_string())]);
        self.bucket(bucket)?
            .presign_get(key, 3600, Some(query))
            .await
            .map_err(|e| format!("Could not make a link: {e}"))
    }

    /// Make version `id` the current one again (a copy of it on top).
    pub async fn restore_version(&self, bucket: &str, key: &str, id: &str) -> Result<(), String> {
        let source = format!(
            "/{bucket}/{}?versionId={}",
            copy_source(key),
            encode(id, false)
        );
        self.request_ok(
            "Restoring",
            "PUT",
            bucket,
            key,
            &[],
            vec![("x-amz-copy-source".into(), source)],
            vec![],
        )
        .await
        .map(|_| ())
    }

    /// Delete one version for good (or a delete marker: the file is back).
    pub async fn delete_version(&self, bucket: &str, key: &str, id: &str) -> Result<(), String> {
        self.request_ok(
            "Deleting the version",
            "DELETE",
            bucket,
            key,
            &[("versionId", id)],
            vec![],
            vec![],
        )
        .await
        .map(|_| ())
    }

    // ---- CORS ----

    pub async fn cors(&self, bucket: &str) -> Result<Vec<CorsRule>, String> {
        let (status, xml) = self
            .request("GET", bucket, "", &[("cors", "")], vec![], vec![])
            .await?;
        if xml.contains("NoSuchCORSConfiguration") || status == 404 {
            return Ok(Vec::new());
        }
        if !(200..300).contains(&status) {
            return Err(format!("Reading CORS: {}.", why(status, &xml)));
        }
        Ok(parse_cors(&xml))
    }

    /// Replace the CORS rules (none: removed).
    pub async fn set_cors(&self, bucket: &str, rules: &[CorsRule]) -> Result<(), String> {
        if rules.is_empty() {
            return self
                .request_ok(
                    "Removing CORS",
                    "DELETE",
                    bucket,
                    "",
                    &[("cors", "")],
                    vec![],
                    vec![],
                )
                .await
                .map(|_| ());
        }
        let body = format!(
            "<CORSConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{}</CORSConfiguration>",
            rules.iter().map(CorsRule::xml).collect::<String>()
        );
        use base64::Engine as _;
        let md5 = base64::engine::general_purpose::STANDARD.encode(md5::compute(body.as_bytes()).0);
        self.request_ok(
            "Saving CORS",
            "PUT",
            bucket,
            "",
            &[("cors", "")],
            vec![
                ("content-md5".into(), md5),
                ("content-type".into(), "application/xml".into()),
            ],
            body.into_bytes(),
        )
        .await
        .map(|_| ())
    }

    // ---- lifecycle ----

    pub async fn lifecycle(&self, bucket: &str) -> Result<Vec<LifecycleRule>, String> {
        match self.bucket(bucket)?.get_bucket_lifecycle().await {
            Ok(config) => Ok(config.rules),
            Err(e) => {
                let text = e.to_string();
                if text.contains("NoSuchLifecycleConfiguration") || text.contains("404") {
                    Ok(Vec::new())
                } else if text.contains("501") || text.contains("NotImplemented") {
                    Err(NO_LIFECYCLE.into())
                } else {
                    Err(format!("Reading lifecycle rules: {text}"))
                }
            }
        }
    }

    /// Replace the lifecycle rules (none: removed).
    pub async fn set_lifecycle(
        &self,
        bucket: &str,
        rules: Vec<LifecycleRule>,
    ) -> Result<(), String> {
        let handle = self.bucket(bucket)?;
        let answer = if rules.is_empty() {
            handle.delete_bucket_lifecycle().await
        } else {
            handle
                .put_bucket_lifecycle(BucketLifecycleConfiguration::new(rules))
                .await
        }
        .map_err(|e| format!("Saving lifecycle rules: {e}"))?;
        if answer.status_code() == 501 {
            return Err(NO_LIFECYCLE.into());
        }
        ok(answer.status_code(), "Saving lifecycle rules")
    }

    // ---- unfinished uploads ----

    pub async fn unfinished(&self, bucket: &str, prefix: &str) -> Result<Vec<Unfinished>, String> {
        let pages = self
            .bucket(bucket)?
            .list_multiparts_uploads(Some(prefix), None)
            .await
            .map_err(|e| format!("Could not list unfinished uploads: {e}"))?;
        let mut all: Vec<Unfinished> = pages
            .into_iter()
            .flat_map(|p| p.uploads)
            .map(|u| Unfinished {
                key: u.key,
                id: u.id,
                started: u.initiated,
            })
            .collect();
        all.sort_by(|a, b| a.started.cmp(&b.started));
        Ok(all)
    }

    pub async fn abort(&self, bucket: &str, upload: &Unfinished) -> Result<(), String> {
        self.bucket(bucket)?
            .abort_upload(&upload.key, &upload.id)
            .await
            .map_err(|e| format!("Could not abort {}: {e}", upload.key))
    }

    /// Start an upload and leave it (for the tests).
    #[cfg(test)]
    pub async fn leave_unfinished(&self, bucket: &str, key: &str) -> Result<(), String> {
        self.bucket(bucket)?
            .initiate_multipart_upload(key, "text/plain")
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_like_the_aws_example() {
        // "GET Object" in Amazon's Signature Version 4 examples.
        let (headers, _) = sign(
            &Signed {
                method: "GET",
                host: "examplebucket.s3.amazonaws.com",
                path: "/test.txt",
                query: &[],
                headers: vec![("range".into(), "bytes=0-9".into())],
                body: b"",
            },
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "us-east-1",
            "20130524T000000Z",
        );
        let auth = &headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .unwrap()
            .1;
        assert!(
            auth.ends_with(
                "Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
            ),
            "{auth}"
        );
        assert!(auth.contains("SignedHeaders=host;range;x-amz-content-sha256;x-amz-date"));
    }

    #[test]
    fn versions_and_cors_read_from_xml() {
        let xml = r#"<ListVersionsResult><IsTruncated>false</IsTruncated>
            <DeleteMarker><Key>a.txt</Key><VersionId>d1</VersionId><IsLatest>true</IsLatest><LastModified>2026-03-01T00:00:00Z</LastModified></DeleteMarker>
            <Version><Key>a.txt</Key><VersionId>v2</VersionId><IsLatest>false</IsLatest><LastModified>2026-02-01T00:00:00Z</LastModified><ETag>&quot;e2&quot;</ETag><Size>9</Size></Version>
            <Version><Key>a.txt.bak</Key><VersionId>x</VersionId><IsLatest>true</IsLatest><Size>1</Size></Version>
            </ListVersionsResult>"#;
        let (v, next) = parse_versions(xml, "a.txt");
        assert_eq!(v.len(), 2);
        assert!(v[0].deleted && v[0].latest && v[0].id == "d1");
        assert_eq!(
            (v[1].id.as_str(), v[1].size, v[1].etag.as_str()),
            ("v2", 9, "e2")
        );
        assert!(next.is_none());
        let rule = CorsRule {
            origins: vec!["https://a.example".into()],
            methods: vec!["GET".into(), "PUT".into()],
            headers: vec!["*".into()],
            expose: vec![],
            max_age: Some(3000),
        };
        let xml = format!("<CORSConfiguration>{}</CORSConfiguration>", rule.xml());
        assert_eq!(parse_cors(&xml), std::slice::from_ref(&rule));
        assert_eq!(
            rule.summary(),
            "GET, PUT from https://a.example · headers * · cached 3000s"
        );
    }

    #[test]
    fn lifecycle_rules_read_in_words() {
        let r = new_rule(RuleKind::DeleteAfter, 30, "logs/");
        assert_eq!(
            rule_summary(&r),
            "Under logs/: delete files 30 days after they are made"
        );
        assert_eq!(r.id.as_deref(), Some("thumbi-delete-30d-logs"));
        let r = new_rule(RuleKind::AbortUploads, 7, "");
        assert_eq!(
            rule_summary(&r),
            "Everything: abort unfinished uploads after 7 days"
        );
    }
}
