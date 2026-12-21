//! Running an installed server: its first-time setup, start, stop, and
//! whether it is up. Every server listens on this machine only, and is
//! started detached so it keeps running after the app quits.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::install::quiet;
use super::{Kind, Server, port_taken};

/// How long a server gets to come up or go down.
const PATIENCE: Duration = Duration::from_secs(40);

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Kind {
    /// The program that is the server.
    pub(super) fn program(self) -> &'static str {
        match self {
            Kind::Postgres => "postgres",
            Kind::MySql => "mysqld",
            Kind::MariaDb => "mariadbd",
            Kind::Mongo => "mongod",
            Kind::Redis => "redis-server",
            Kind::Mailpit => "mailpit",
            Kind::S3 => "versitygw",
        }
    }

    /// It puts itself in the background when started; one that doesn't
    /// (MariaDB, Mailpit, the S3 gateway) is put there by `launch`.
    fn detaches(self) -> bool {
        !matches!(self, Kind::MariaDb | Kind::Mailpit | Kind::S3)
    }
}

impl Server {
    fn program(&self, name: &str) -> PathBuf {
        self.programs().join("bin").join(name)
    }

    /// Where the engine keeps its files.
    fn data(&self) -> PathBuf {
        self.folder().join("data")
    }

    fn pid_file(&self) -> PathBuf {
        match self.kind {
            // (PostgreSQL writes its own, first line the pid.)
            Kind::Postgres => self.data().join("postmaster.pid"),
            _ => self.folder().join("server.pid"),
        }
    }

    fn pid(&self) -> Option<i32> {
        let text = std::fs::read_to_string(self.pid_file()).ok()?;
        text.lines().next()?.trim().parse().ok().filter(|p| *p > 1)
    }

    /// The last lines of its log, for an error message.
    fn log_tail(&self) -> String {
        let text = std::fs::read_to_string(self.log()).unwrap_or_default();
        let lines: Vec<&str> = text.lines().rev().take(4).collect();
        lines.into_iter().rev().collect::<Vec<_>>().join("\n")
    }
}

#[cfg(unix)]
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(unix)]
fn ask_to_end(pid: i32) {
    // SAFETY: a plain SIGTERM to a process this app started.
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
}

#[cfg(not(unix))]
fn alive(_pid: i32) -> bool {
    false
}

#[cfg(not(unix))]
fn ask_to_end(_pid: i32) {}

/// The server's process is there and answering on its port.
pub fn running(server: &Server) -> bool {
    server.pid().is_some_and(alive) && port_taken(server.port)
}

/// The server has a process, answering yet or not.
pub fn has_process(server: &Server) -> bool {
    !processes(server).is_empty()
}

/// Make the data folder the first time.
fn setup(server: &Server) -> Result<(), String> {
    let data = server.data();
    std::fs::create_dir_all(server.folder()).map_err(err)?;
    match server.kind {
        Kind::Postgres => {
            if data.join("PG_VERSION").exists() {
                return Ok(());
            }
            let locale = if cfg!(target_os = "macos") {
                "en_US.UTF-8"
            } else {
                "C"
            };
            quiet(
                Command::new(server.program("initdb"))
                    .arg("-D")
                    .arg(&data)
                    .args(["-U", "postgres", "--auth=trust", "--encoding=UTF8"])
                    .arg(format!("--locale={locale}")),
            )
            .map(|_| ())
            .map_err(|e| format!("PostgreSQL's data folder couldn't be made. {e}"))
        }
        Kind::MySql => {
            if data.join("mysql").exists() {
                return Ok(());
            }
            // (It wants to make the folder itself.)
            let _ = std::fs::remove_dir(&data);
            quiet(
                Command::new(server.program("mysqld"))
                    .arg("--no-defaults")
                    .arg("--initialize-insecure")
                    .arg(format!("--basedir={}", server.programs().display()))
                    .arg(format!("--datadir={}", data.display()))
                    .arg(format!("--log-error={}", server.log().display())),
            )
            .map(|_| ())
            .map_err(|e| {
                format!(
                    "MySQL's data folder couldn't be made. {e}\n{}",
                    server.log_tail()
                )
            })
        }
        Kind::MariaDb => {
            if data.join("mysql").exists() {
                return Ok(());
            }
            // Made beside its place and moved there whole, so one cut short
            // isn't taken for a finished one.
            let fresh = server.folder().join("data.new");
            let _ = std::fs::remove_dir_all(&fresh);
            quiet(
                Command::new(server.programs().join("scripts/mariadb-install-db"))
                    // (The script can't take a path with a space in it, as
                    // "Application Support" has: it is run from there.)
                    .current_dir(server.programs())
                    .arg("--no-defaults")
                    // (root signs in over TCP without a password, as for
                    // MySQL; the server listens on this machine only.)
                    .arg("--auth-root-authentication-method=normal")
                    .arg("--skip-test-db")
                    .arg("--basedir=.")
                    .arg(format!("--datadir={}", fresh.display())),
            )
            .map_err(|e| format!("MariaDB's data folder couldn't be made. {e}"))?;
            let _ = std::fs::remove_dir(&data);
            std::fs::rename(&fresh, &data).map_err(err)
        }
        // Its first bucket is a folder in its data (made once; one deleted
        // later stays gone).
        Kind::S3 if !data.exists() => {
            std::fs::create_dir_all(data.join(super::S3_BUCKET)).map_err(err)
        }
        Kind::Mongo | Kind::Redis | Kind::Mailpit | Kind::S3 => {
            std::fs::create_dir_all(&data).map_err(err)
        }
    }
}

/// MySQL's and MariaDB's socket file (under the app's data folder its path
/// would be too long).
fn socket(server: &Server) -> String {
    format!("/tmp/workspace-mysql-{}.sock", server.port)
}

/// The command that starts the server in the background.
fn start_command(server: &Server) -> Command {
    let (data, log, pid) = (server.data(), server.log(), server.pid_file());
    let port = server.port.to_string();
    match server.kind {
        Kind::Postgres => {
            let mut c = Command::new(server.program("pg_ctl"));
            c.arg("-D").arg(&data).arg("-l").arg(&log);
            c.args(["-w", "-t", "40", "-o"]);
            // TCP on this machine only; no socket file (its path would be
            // too long under the app's data folder).
            c.arg(format!(
                "-p {port} -c listen_addresses=127.0.0.1 -c unix_socket_directories="
            ));
            c.arg("start");
            c
        }
        Kind::MySql => {
            let mut c = Command::new(server.program("mysqld"));
            c.arg("--no-defaults").arg("--daemonize");
            c.arg(format!("--basedir={}", server.programs().display()));
            c.arg(format!("--datadir={}", data.display()));
            c.arg(format!("--port={port}"));
            c.args(["--bind-address=127.0.0.1", "--mysqlx=OFF"]);
            c.arg(format!("--socket={}", socket(server)));
            c.arg(format!("--pid-file={}", pid.display()));
            c.arg(format!("--log-error={}", log.display()));
            c
        }
        Kind::MariaDb => {
            // (Stays in the foreground and logs to its output: see `launch`.)
            let mut c = Command::new(server.program("mariadbd"));
            c.arg("--no-defaults");
            c.arg(format!("--basedir={}", server.programs().display()));
            c.arg(format!("--datadir={}", data.display()));
            c.arg(format!("--port={port}"));
            c.arg("--bind-address=127.0.0.1");
            c.arg(format!("--socket={}", socket(server)));
            // (Not a line for every look at whether its port answers.)
            c.arg("--log-warnings=1");
            c
        }
        Kind::Mongo => {
            let mut c = Command::new(server.program("mongod"));
            c.arg("--dbpath").arg(&data);
            c.args(["--port", &port, "--bind_ip", "127.0.0.1", "--fork"]);
            c.arg("--logpath").arg(&log).arg("--logappend");
            c.arg("--pidfilepath").arg(&pid);
            c
        }
        Kind::Redis => {
            let mut c = Command::new(server.program("redis-server"));
            c.args(["--port", &port, "--bind", "127.0.0.1"]);
            c.arg("--dir").arg(&data);
            c.args(["--daemonize", "yes"]);
            c.arg("--pidfile").arg(&pid);
            c.arg("--logfile").arg(&log);
            c
        }
        Kind::Mailpit => {
            // (Stays in the foreground and logs to its output: see `launch`.)
            let mut c = Command::new(server.program("mailpit"));
            c.arg("--database").arg(data.join("mailpit.db"));
            c.arg("--smtp").arg(format!("127.0.0.1:{port}"));
            let web = server.web_port().unwrap_or_default();
            c.arg("--listen").arg(format!("127.0.0.1:{web}"));
            c
        }
        Kind::S3 => {
            // (Stays in the foreground too.) Buckets are the folders of
            // its data; object metadata is kept in extended attributes.
            let mut c = Command::new(server.program("versitygw"));
            c.arg("--access").arg(super::S3_ACCESS_KEY);
            c.arg("--secret").arg(super::S3_SECRET_KEY);
            c.arg("--region").arg(super::S3_REGION);
            c.arg("--port").arg(format!("127.0.0.1:{port}"));
            c.arg("posix");
            // Earlier versions of files, for buckets with versioning on
            // (beside the data, not in it: the data's folders are buckets).
            let versions = server.folder().join("versions");
            let _ = std::fs::create_dir_all(&versions);
            c.arg("--versioning-dir").arg(&versions);
            c.arg(&data);
            c
        }
    }
}

/// Start a server that stays in the foreground: on its own, apart from
/// this app, with its output in its log and its pid written here.
fn launch(server: &Server) -> Result<(), String> {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(server.log())
        .map_err(err)?;
    let mut command = start_command(server);
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(err)?)
        .stderr(log);
    #[cfg(unix)]
    {
        // Its own process group: nothing sent to the app reaches it.
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("{}: {e}", command.get_program().to_string_lossy()))?;
    std::fs::write(server.pid_file(), child.id().to_string()).map_err(err)?;
    // (So one that ends while the app is open leaves no dead process.)
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Start the server and wait until it answers. Blocks; run it off the UI
/// thread.
pub fn start(server: &Server) -> Result<(), String> {
    if running(server) {
        return Ok(());
    }
    if port_taken(server.port) {
        return Err(format!(
            "Port {} is in use by something else. Stop that, or give this server another port.",
            server.port
        ));
    }
    if let Some(web) = server.web_port().filter(|web| port_taken(*web)) {
        return Err(format!(
            "Port {web} (for its inbox) is in use by something else. Stop that, or give this server another port."
        ));
    }
    setup(server)?;
    // One started before that is still coming up (MariaDB, recovering a large
    // database) is waited for: a second would take its place in the pid file.
    let coming_up = !server.kind.detaches()
        && (server.pid()).is_some_and(|pid| alive(pid) && processes(server).contains(&pid));
    let started = if coming_up {
        Ok(())
    } else if server.kind.detaches() {
        quiet(&mut start_command(server)).map(|_| ())
    } else {
        launch(server)
    };
    started.map_err(|e| {
        format!(
            "{} didn't start. {e}\n{}",
            server.title(),
            server.log_tail()
        )
    })?;
    let limit = Instant::now() + PATIENCE;
    while Instant::now() < limit {
        if running(server) {
            return Ok(());
        }
        // One started here that has ended already won't come up.
        if !server.kind.detaches() && !server.pid().is_some_and(alive) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(format!(
        "{} didn't come up.\n{}",
        server.title(),
        server.log_tail()
    ))
}

/// The processes that belong to this server: the one in its pid file and
/// any other started from its programs or on its data folder. A pid file
/// can outlive its server, so a process counts only when its command line
/// names this server's own folders.
fn processes(server: &Server) -> Vec<i32> {
    let (programs, folder) = (
        server.programs().to_string_lossy().to_string(),
        server.folder().to_string_lossy().to_string(),
    );
    let listed = Command::new("ps")
        .args(["-axww", "-o", "pid=,command="])
        .stdin(std::process::Stdio::null())
        .output();
    let Ok(listed) = listed else {
        return Vec::new();
    };
    let mut found: Vec<i32> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim_start().split_once(' ')?;
            let pid: i32 = pid.parse().ok()?;
            let ours = [&programs, &folder].into_iter().any(|path| {
                // The folder itself, not another version that starts the same.
                command.match_indices(path.as_str()).any(|(at, _)| {
                    !command[at + path.len()..]
                        .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-')
                })
            });
            (ours && pid > 1 && pid != std::process::id() as i32).then_some(pid)
        })
        .collect();
    // Some servers retitle themselves (Redis), so their command line
    // names no folder: the pid in the pid file counts when that process
    // is the one listening on this server's port.
    if let Some(pid) = server.pid().filter(|p| alive(*p) && !found.contains(p))
        && listens(pid, server.port)
    {
        found.push(pid);
    }
    found
}

/// Process `pid` is listening on `port`.
fn listens(pid: i32, port: u16) -> bool {
    Command::new("lsof")
        .args(["-a", "-nP", "-p", &pid.to_string()])
        .arg(format!("-iTCP:{port}"))
        .arg("-sTCP:LISTEN")
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
}

#[cfg(unix)]
fn end_now(pid: i32) {
    // SAFETY: SIGKILL to a process found to be this server's own.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn end_now(_pid: i32) {}

/// Wait until none of the server's processes are left.
fn gone(server: &Server, within: Duration) -> bool {
    let limit = Instant::now() + within;
    loop {
        if processes(server).is_empty() {
            return true;
        }
        if Instant::now() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Files a stopped server leaves outside its data: its pid file and
/// MySQL's or MariaDB's socket.
fn sweep(server: &Server) {
    if server.kind != Kind::Postgres {
        let _ = std::fs::remove_file(server.pid_file());
    }
    if matches!(server.kind, Kind::MySql | Kind::MariaDb) {
        let socket = socket(server);
        let _ = std::fs::remove_file(&socket);
        let _ = std::fs::remove_file(format!("{socket}.lock"));
    }
}

/// Stop the server and wait until it is gone. Its data stays. It is asked
/// to shut down cleanly first; one that doesn't is ended.
pub fn stop(server: &Server) -> Result<(), String> {
    if processes(server).is_empty() {
        sweep(server);
        return Ok(());
    }
    if server.kind == Kind::Postgres && server.program("pg_ctl").exists() {
        // (Fast: open connections are closed, nothing is lost.)
        let _ = quiet(
            Command::new(server.program("pg_ctl"))
                .arg("-D")
                .arg(server.data())
                .args(["stop", "-m", "fast", "-w", "-t", "30"]),
        );
    } else if let Some(pid) = server.pid().filter(|p| processes(server).contains(p)) {
        ask_to_end(pid);
    } else {
        for pid in processes(server) {
            ask_to_end(pid);
        }
    }
    if !gone(server, PATIENCE) {
        for pid in processes(server) {
            end_now(pid);
        }
        if !gone(server, Duration::from_secs(10)) {
            return Err(format!("{} couldn't be stopped.", server.title()));
        }
    }
    sweep(server);
    Ok(())
}

/// Remove a server and everything it put on this machine: it is stopped,
/// then its data, log, programs and any half-done download are deleted.
pub fn remove(server: &Server) -> Result<(), String> {
    stop(server)?;
    let root = super::root();
    let folders = [
        server.folder(),
        server.programs(),
        root.join("downloads").join(server.id()),
    ];
    for folder in &folders {
        // (Only ever folders this app made, under its own data folder.)
        if folder.starts_with(&root) && folder.exists() {
            std::fs::remove_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        }
    }
    // The folders that held them, once nothing else is in them.
    for parent in ["data", "programs", "downloads"] {
        let _ = std::fs::remove_dir(root.join(parent));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::servers::Server;
    use crate::servers::catalog;
    use crate::servers::install::{Progress, install};

    /// Install, start, reach with the app's own driver, stop, start again.
    /// Downloads real servers, so it runs only when asked:
    /// `THUMBI_TEST_SERVERS=postgres,redis` with `THUMBI_DATA_DIR` set
    /// to a scratch folder.
    #[test]
    fn installs_and_runs_real_servers() {
        let Ok(which) = std::env::var("THUMBI_TEST_SERVERS") else {
            return;
        };
        assert!(std::env::var_os("THUMBI_DATA_DIR").is_some());
        let mut all: Vec<Server> = Vec::new();
        for entry in catalog::here() {
            let slug = entry.kind.slug();
            if !which
                .split(',')
                .any(|w| w == slug || w == format!("{slug}-{}", entry.version))
            {
                continue;
            }
            let server = Server {
                kind: entry.kind,
                version: entry.version.to_string(),
                // Well away from any server already on this machine.
                port: 21000
                    + entry.kind.usual_port() % 1000
                    + all.iter().filter(|s| s.kind == entry.kind).count() as u16,
            };
            eprintln!("== {} on {}", server.title(), server.port);
            let progress = Progress::default();
            install(&entry, &server, &progress).unwrap();
            eprintln!(
                "   sha256 {}",
                std::fs::read_to_string(server.programs().join(".installed")).unwrap()
            );
            super::start(&server).unwrap();
            assert!(super::running(&server));
            all.push(server);
        }
        // All of them up at once, each reached on its own port.
        let rt = crate::db::runtime();
        let reach = |server: &Server, when: &str| match server.connection() {
            Some(connection) => {
                let said = rt
                    .block_on(crate::db::test_connect(
                        connection,
                        server.secret().unwrap_or_default().to_string(),
                        None,
                    ))
                    .unwrap_or_else(|e| panic!("{}{when}: {e:?}", server.title()));
                eprintln!("   {} answers{when}: {said}", server.title());
            }
            // (No database: its inbox's port answering is the sign.)
            None => assert!(
                server.web_port().is_some_and(crate::servers::port_taken),
                "{}{when}",
                server.title()
            ),
        };
        for server in &all {
            reach(server, "");
        }
        for server in &all {
            super::stop(server).unwrap();
            assert!(!super::running(server));
            // Its data is still there: it starts again without setup.
            super::start(server).unwrap();
            reach(server, " after a restart");
            super::stop(server).unwrap();
            assert!(super::processes(server).is_empty());
        }
        if std::env::var_os("THUMBI_TEST_REMOVE").is_none() {
            return;
        }
        // Removing a running server stops it and leaves nothing behind.
        for server in &all {
            super::start(server).unwrap();
            super::remove(server).unwrap();
            assert!(super::processes(server).is_empty());
            assert!(!crate::servers::port_taken(server.port));
            assert!(!server.folder().exists() && !server.programs().exists());
        }
        crate::servers::tidy(&[]);
        assert!(!crate::servers::root().exists());
    }
}
