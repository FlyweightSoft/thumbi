//! Which servers can be installed, and where each comes from. Adding a
//! version (or another system's build) is one entry here.

use super::Kind;

/// How a download is checked before it is unpacked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Checksum {
    /// The SHA-256 the publisher lists.
    Published(&'static str),
    /// The publisher puts `<url>.sha256` beside the archive.
    Beside,
    /// The publisher gives no SHA-256: this is the one of the archive as
    /// first fetched from their own site, so a later change is caught.
    Recorded(&'static str),
}

/// What an archive holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Form {
    /// Programs ready to run, under one top folder.
    Programs,
    /// Source to build here (nobody publishes builds for this system).
    Source,
    /// One program ready to run, with no folder around it.
    Program,
    /// One program ready to run, in the archive's one top folder (beside
    /// its README and license).
    Wrapped,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub kind: Kind,
    pub version: &'static str,
    /// `macos`, `linux` or `windows`; `any` for source.
    pub os: &'static str,
    /// `aarch64` or `x86_64`; `any` for source.
    pub arch: &'static str,
    pub url: &'static str,
    pub checksum: Checksum,
    pub form: Form,
}

const fn programs(
    kind: Kind,
    version: &'static str,
    os: &'static str,
    arch: &'static str,
    url: &'static str,
    checksum: Checksum,
) -> Entry {
    Entry {
        kind,
        version,
        os,
        arch,
        url,
        checksum,
        form: Form::Programs,
    }
}

const fn source(
    kind: Kind,
    version: &'static str,
    url: &'static str,
    sha256: &'static str,
) -> Entry {
    Entry {
        kind,
        version,
        os: "any",
        arch: "any",
        url,
        checksum: Checksum::Published(sha256),
        form: Form::Source,
    }
}

/// A lone program, checked against the SHA-256 its publisher lists.
const fn program(
    kind: Kind,
    version: &'static str,
    os: &'static str,
    arch: &'static str,
    url: &'static str,
    sha256: &'static str,
) -> Entry {
    Entry {
        kind,
        version,
        os,
        arch,
        url,
        checksum: Checksum::Published(sha256),
        form: Form::Program,
    }
}

/// A lone program in a folder of its own, checked against the SHA-256 its
/// publisher lists.
const fn wrapped(
    kind: Kind,
    version: &'static str,
    os: &'static str,
    arch: &'static str,
    url: &'static str,
    sha256: &'static str,
) -> Entry {
    Entry {
        kind,
        version,
        os,
        arch,
        url,
        checksum: Checksum::Published(sha256),
        form: Form::Wrapped,
    }
}

use Checksum::{Beside, Published, Recorded};
use Kind::{Mailpit, MariaDb, Mongo, MySql, Postgres, Redis, S3};

/// Newest first within an engine.
pub const ENTRIES: &[Entry] = &[
    // PostgreSQL publishes no plain macOS archive; these are the
    // theseus-rs/postgresql-binaries builds, each with its checksum beside it.
    programs(
        Postgres,
        "18.7.0",
        "macos",
        "aarch64",
        "https://github.com/theseus-rs/postgresql-binaries/releases/download/18.7.0/postgresql-18.7.0-aarch64-apple-darwin.tar.gz",
        Beside,
    ),
    programs(
        Postgres,
        "18.7.0",
        "macos",
        "x86_64",
        "https://github.com/theseus-rs/postgresql-binaries/releases/download/18.7.0/postgresql-18.7.0-x86_64-apple-darwin.tar.gz",
        Beside,
    ),
    programs(
        Postgres,
        "17.12.0",
        "macos",
        "aarch64",
        "https://github.com/theseus-rs/postgresql-binaries/releases/download/17.12.0/postgresql-17.12.0-aarch64-apple-darwin.tar.gz",
        Beside,
    ),
    programs(
        Postgres,
        "17.12.0",
        "macos",
        "x86_64",
        "https://github.com/theseus-rs/postgresql-binaries/releases/download/17.12.0/postgresql-17.12.0-x86_64-apple-darwin.tar.gz",
        Beside,
    ),
    programs(
        Postgres,
        "16.16.0",
        "macos",
        "aarch64",
        "https://github.com/theseus-rs/postgresql-binaries/releases/download/16.16.0/postgresql-16.16.0-aarch64-apple-darwin.tar.gz",
        Beside,
    ),
    programs(
        Postgres,
        "16.16.0",
        "macos",
        "x86_64",
        "https://github.com/theseus-rs/postgresql-binaries/releases/download/16.16.0/postgresql-16.16.0-x86_64-apple-darwin.tar.gz",
        Beside,
    ),
    // MySQL's own archives (mysql.com lists only an MD5 for them).
    programs(
        MySql,
        "9.7.2",
        "macos",
        "aarch64",
        "https://cdn.mysql.com/Downloads/MySQL-9.7/mysql-9.7.2-macos15-arm64.tar.gz",
        Recorded("78bd464c0ff6aacee0a19d12bceff45bd57c62813c3e606b72fab2703d3867a6"),
    ),
    programs(
        MySql,
        "8.4.11",
        "macos",
        "aarch64",
        "https://cdn.mysql.com/Downloads/MySQL-8.4/mysql-8.4.11-macos15-arm64.tar.gz",
        Recorded("b96e00493bc3499b9ffd7f08d65c5d64933af0383a8287d9873b64f94c2d6009"),
    ),
    // MariaDB publishes no macOS builds; these are Thumbi's own, made from
    // its source by scripts/build-mariadb.sh.
    programs(
        MariaDb,
        "12.3.4",
        "macos",
        "aarch64",
        "https://github.com/flyweightsoft/thumbi/releases/download/mariadb-12.3.4/mariadb-12.3.4-macos-arm64.tar.gz",
        Published("92bd254e05b09275224452899a655ddaab51f5fb8005f6185b95da3246fbc0b8"),
    ),
    programs(
        MariaDb,
        "11.8.10",
        "macos",
        "aarch64",
        "https://github.com/flyweightsoft/thumbi/releases/download/mariadb-11.8.10/mariadb-11.8.10-macos-arm64.tar.gz",
        Published("fc686cfcf6b7dbe66360b98d43393147efd18946ebe5d2876f7e6e98d53548a0"),
    ),
    // MongoDB's own archives and checksums (downloads.mongodb.org).
    programs(
        Mongo,
        "8.0.38",
        "macos",
        "aarch64",
        "https://fastdl.mongodb.org/osx/mongodb-macos-arm64-8.0.38.tgz",
        Published("5c372533187a7789b6b2f4d7856f0651557dfbed572dbe5f4c23f43578fc74df"),
    ),
    programs(
        Mongo,
        "8.0.38",
        "macos",
        "x86_64",
        "https://fastdl.mongodb.org/osx/mongodb-macos-x86_64-8.0.38.tgz",
        Published("2ae70efb0aaa182477a96f5dc9062ec03d048cf98528d87c20328219020c14c1"),
    ),
    programs(
        Mongo,
        "7.0.48",
        "macos",
        "aarch64",
        "https://fastdl.mongodb.org/osx/mongodb-macos-arm64-7.0.48.tgz",
        Published("e276808c384259de99c39163147d8814f2b42e39ee1283cada29a8753fc3eb04"),
    ),
    programs(
        Mongo,
        "7.0.48",
        "macos",
        "x86_64",
        "https://fastdl.mongodb.org/osx/mongodb-macos-x86_64-7.0.48.tgz",
        Published("990d743ac6c405e0a2713bd5ffc01966b3349a910dbf0ced05eb37484c40e54f"),
    ),
    // Redis publishes source only (checksums: redis/redis-hashes).
    source(
        Redis,
        "8.2.11",
        "https://download.redis.io/releases/redis-8.2.11.tar.gz",
        "fba14b77c4bdcb2d5418b6741fc0cdaac4b78bc73eab9b2e5f3c255d597f16fa",
    ),
    source(
        Redis,
        "7.4.12",
        "https://download.redis.io/releases/redis-7.4.12.tar.gz",
        "56588ee1648539556f2b6cf4e873e3734afbbe40fa952fec2fcd6b6d7dae2924",
    ),
    // Versity S3 Gateway's own builds (Apache-2.0; checksums: the
    // release's asset digests). MinIO publishes no builds any more.
    wrapped(
        S3,
        "1.12.0",
        "macos",
        "aarch64",
        "https://github.com/versity/versitygw/releases/download/v1.12.0/versitygw_v1.12.0_Darwin_arm64.tar.gz",
        "82ac17ed41ab90feff4faf02c4e97ed9ef6bbfa5f20575171376deb54b40f6b3",
    ),
    wrapped(
        S3,
        "1.12.0",
        "macos",
        "x86_64",
        "https://github.com/versity/versitygw/releases/download/v1.12.0/versitygw_v1.12.0_Darwin_x86_64.tar.gz",
        "89f9e40c397aeeff7d83d9452782a42078210df14d29cd00b1d85144eff5aa9a",
    ),
    // Mailpit's own builds (checksums: the release's asset digests).
    program(
        Mailpit,
        "1.34.1",
        "macos",
        "aarch64",
        "https://github.com/axllent/mailpit/releases/download/v1.34.1/mailpit-darwin-arm64.tar.gz",
        "78d38a3a625d52133cc1542fda6f2936eae9e27b21996b89ca777a85d906144e",
    ),
    program(
        Mailpit,
        "1.34.1",
        "macos",
        "x86_64",
        "https://github.com/axllent/mailpit/releases/download/v1.34.1/mailpit-darwin-amd64.tar.gz",
        "85521713bd38f73c6fce2ffdfd756df1644f6e6e294334aa944d485e76c45d56",
    ),
];

/// The entries a system can use.
pub fn available(os: &str, arch: &str) -> Vec<Entry> {
    ENTRIES
        .iter()
        .copied()
        .filter(|e| (e.os == os || e.os == "any") && (e.arch == arch || e.arch == "any"))
        .collect()
}

/// The entries this computer can use.
pub fn here() -> Vec<Entry> {
    available(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn find(kind: Kind, version: &str) -> Option<Entry> {
    here()
        .into_iter()
        .find(|e| e.kind == kind && e.version == version)
}

#[cfg(test)]
mod tests {
    use super::{ENTRIES, Kind, available};

    #[test]
    fn lists_what_a_system_can_run() {
        let mac = available("macos", "aarch64");
        for kind in Kind::ALL {
            assert!(mac.iter().any(|e| e.kind == kind), "{kind:?}");
        }
        // No build twice for one system, and only https.
        for (i, a) in mac.iter().enumerate() {
            assert!(a.url.starts_with("https://"));
            assert!(
                !mac[i + 1..]
                    .iter()
                    .any(|b| b.kind == a.kind && b.version == a.version)
            );
        }
        // An Intel Mac gets its own PostgreSQL build, and Redis from source.
        let intel = available("macos", "x86_64");
        assert!(
            intel
                .iter()
                .any(|e| e.kind == Kind::Postgres && e.url.contains("x86_64"))
        );
        assert!(intel.iter().any(|e| e.kind == Kind::Redis));
        assert!(
            !intel
                .iter()
                .any(|e| e.url.contains("aarch64") || e.url.contains("arm64"))
        );
        assert!(
            intel
                .iter()
                .any(|e| e.kind == Kind::Mailpit && e.url.contains("amd64"))
        );
        assert!(
            intel
                .iter()
                .any(|e| e.kind == Kind::S3 && e.url.contains("x86_64"))
        );
        // Thumbi's own MariaDB is built for Apple Silicon only.
        assert!(!intel.iter().any(|e| e.kind == Kind::MariaDb));
        // Nothing but source is offered where no build is listed yet.
        assert!(
            available("linux", "x86_64")
                .iter()
                .all(|e| e.kind == Kind::Redis)
        );
        assert!(ENTRIES.len() >= mac.len());
    }
}
