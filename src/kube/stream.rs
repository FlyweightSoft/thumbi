//! Long-running work with a pod: following its logs, a shell in one of its
//! containers, port forwards from this computer, and copying files in and
//! out (through `tar`, as `kubectl cp` does).
//!
//! Everything here runs on the shared tokio runtime and stops when what it
//! hands back ([`Stopper`], [`Shell`], [`Forward`]) is dropped.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{AsyncBufReadExt as _, SinkExt as _, StreamExt as _};
use k8s_openapi::api::core::v1::Pod;
use kube::Client;
use kube::api::{Api, AttachParams, ListParams, LogParams, TerminalSize};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::browse::KindInfo;
use crate::ssh::shell::{In, Out, Shell};

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn kube_err(e: kube::Error) -> String {
    super::error::AppError::from(e).to_string()
}

/// Stops a background task when dropped.
pub struct Stopper(tokio::task::AbortHandle);

impl Drop for Stopper {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn spawn(fut: impl std::future::Future<Output = ()> + Send + 'static) -> Stopper {
    Stopper(crate::db::runtime().spawn(fut).abort_handle())
}

// ---------- which pods, which containers ----------

/// A pod and its containers (init containers last), the one to use first.
#[derive(Clone, Debug, PartialEq)]
pub struct PodContainers {
    pub pod: String,
    pub containers: Vec<String>,
    pub default: String,
}

fn containers_of(pod: &Value) -> PodContainers {
    let names = |path: &str| -> Vec<String> {
        pod.pointer(path)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|c| c.get("name")?.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut containers = names("/spec/containers");
    let default = pod
        .pointer("/metadata/annotations/kubectl.kubernetes.io~1default-container")
        .and_then(Value::as_str)
        .filter(|d| containers.iter().any(|c| c == d))
        .map(str::to_string)
        .or_else(|| containers.first().cloned())
        .unwrap_or_default();
    containers.extend(names("/spec/initContainers"));
    PodContainers {
        pod: pod
            .pointer("/metadata/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        containers,
        default,
    }
}

/// `app=web,tier=db` from a workload's (or a service's) selector.
fn selector_of(v: &Value) -> Option<String> {
    let map = v
        .pointer("/spec/selector/matchLabels")
        .or_else(|| v.pointer("/spec/selector"))
        .and_then(Value::as_object)?;
    let parts: Vec<String> = map
        .iter()
        .filter_map(|(k, v)| Some(format!("{k}={}", v.as_str()?)))
        .collect();
    (!parts.is_empty()).then(|| parts.join(","))
}

fn pod_ready(pod: &Value) -> bool {
    pod.pointer("/status/conditions")
        .and_then(Value::as_array)
        .is_some_and(|c| {
            c.iter().any(|c| {
                c.get("type").and_then(Value::as_str) == Some("Ready")
                    && c.get("status").and_then(Value::as_str) == Some("True")
            })
        })
}

/// The pods behind `name` (a `kind`): the pod itself, or a workload's or
/// service's pods (ready ones first, at most `limit`).
pub async fn pods_of(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
    limit: usize,
) -> Result<Vec<PodContainers>, String> {
    let pods: Api<Pod> = Api::namespaced(client.clone(), namespace);
    if kind.kind == "Pod" {
        let pod = pods.get(name).await.map_err(kube_err)?;
        return Ok(vec![containers_of(
            &serde_json::to_value(pod).map_err(err)?,
        )]);
    }
    let object = kind
        .api(client, namespace)
        .get(name)
        .await
        .map_err(kube_err)?;
    let object = serde_json::to_value(object).map_err(err)?;
    let Some(selector) = selector_of(&object) else {
        return Err(format!("{} “{name}” selects no pods.", kind.kind));
    };
    let list = pods
        .list(&ListParams::default().labels(&selector))
        .await
        .map_err(kube_err)?;
    let mut found: Vec<Value> = list
        .items
        .into_iter()
        .filter_map(|p| serde_json::to_value(p).ok())
        .collect();
    found.sort_by_key(|p| !pod_ready(p));
    if found.is_empty() {
        return Err(format!("No pods are running for {} “{name}”.", kind.kind));
    }
    Ok(found.iter().take(limit).map(containers_of).collect())
}

// ---------- logs ----------

/// A container whose log is followed.
#[derive(Clone, Debug, PartialEq)]
pub struct LogSource {
    pub pod: String,
    pub container: String,
}

pub enum LogMsg {
    /// A line, with its timestamp split off (RFC 3339) when there was one.
    Line {
        source: usize,
        time: String,
        text: String,
    },
    /// That source's log ended (`why`: an error).
    Ended { source: usize, why: Option<String> },
}

/// Split `2026-12-09T10:00:00.123Z the line` into its time and its text.
pub fn split_time(line: &str) -> (&str, &str) {
    match line.split_once(' ') {
        Some((t, rest)) if t.len() >= 20 && t.as_bytes()[4] == b'-' && t.contains('T') => (t, rest),
        _ => ("", line),
    }
}

/// Follow every source's log (or read its previous container's, when
/// `previous`), starting `tail` lines back.
pub fn follow_logs(
    client: Client,
    namespace: String,
    sources: Vec<LogSource>,
    tail: i64,
    previous: bool,
) -> (UnboundedReceiver<LogMsg>, Stopper) {
    let (tx, rx) = unbounded_channel();
    let stopper = spawn(async move {
        let api: Api<Pod> = Api::namespaced(client, &namespace);
        let each = sources.into_iter().enumerate().map(|(source, s)| {
            let (api, tx) = (api.clone(), tx.clone());
            async move {
                let params = LogParams {
                    container: Some(s.container),
                    follow: !previous,
                    previous,
                    tail_lines: Some(tail),
                    timestamps: true,
                    ..Default::default()
                };
                let why = match api.log_stream(&s.pod, &params).await {
                    Ok(stream) => {
                        let mut lines = stream.lines();
                        let mut why = None;
                        while let Some(line) = lines.next().await {
                            match line {
                                Ok(line) => {
                                    let (time, text) = split_time(&line);
                                    let msg = LogMsg::Line {
                                        source,
                                        time: time.to_string(),
                                        text: text.to_string(),
                                    };
                                    if tx.send(msg).is_err() {
                                        return;
                                    }
                                }
                                Err(e) => {
                                    why = Some(e.to_string());
                                    break;
                                }
                            }
                        }
                        why
                    }
                    Err(e) => Some(kube_err(e)),
                };
                let _ = tx.send(LogMsg::Ended { source, why });
            }
        });
        futures::future::join_all(each).await;
    });
    (rx, stopper)
}

// ---------- shell ----------

/// The first shell the container has: bash, else sh.
const SHELL: [&str; 3] = [
    "sh",
    "-c",
    "if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi",
];

/// Why a remote command ended, in a line (`None`: it succeeded).
fn failure(
    status: Option<k8s_openapi::apimachinery::pkg::apis::meta::v1::Status>,
) -> Option<String> {
    let status = status?;
    if status.status.as_deref() == Some("Success") {
        return None;
    }
    let message = status.message.unwrap_or_default();
    if message.contains("executable file not found") || message.contains("no such file") {
        return Some(
            "This container has no shell or tools to run (it may be a distroless image)."
                .to_string(),
        );
    }
    Some(if message.is_empty() {
        status.reason.unwrap_or_else(|| "It failed.".to_string())
    } else {
        message
    })
}

/// A shell in `container` of `pod`, as the terminal view's two queues.
/// Call on the tokio runtime.
pub async fn shell(
    client: Client,
    namespace: &str,
    pod: &str,
    container: &str,
) -> Result<Shell, String> {
    let api: Api<Pod> = Api::namespaced(client, namespace);
    let params = AttachParams::interactive_tty().container(container);
    let mut process = api.exec(pod, SHELL, &params).await.map_err(kube_err)?;
    let mut stdin = process.stdin().ok_or("The shell has no input.")?;
    let mut stdout = process.stdout().ok_or("The shell has no output.")?;
    let mut resize = process.terminal_size();
    let status = process.take_status();
    let (in_tx, mut in_rx) = unbounded_channel::<In>();
    let (out_tx, out_rx) = unbounded_channel::<Out>();
    let (closed_tx, mut closed_rx) = tokio::sync::oneshot::channel::<()>();
    // Keys and sizes from the terminal.
    tokio::spawn(async move {
        while let Some(msg) = in_rx.recv().await {
            match msg {
                In::Data(bytes) => {
                    if stdin.write_all(&bytes).await.is_err() || stdin.flush().await.is_err() {
                        break;
                    }
                }
                In::Resize(width, height) => {
                    if let Some(tx) = resize.as_mut() {
                        let _ = tx.send(TerminalSize { width, height }).await;
                    }
                }
            }
        }
        // The terminal was closed: end the shell.
        let _ = closed_tx.send(());
    });
    // What the shell prints, then why it ended.
    tokio::spawn(async move {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            tokio::select! {
                n = stdout.read(&mut buf) => match n {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out_tx.send(Out::Data(buf[..n].to_vec())).is_err() {
                            process.abort();
                            return;
                        }
                    }
                },
                _ = &mut closed_rx => {
                    process.abort();
                    return;
                }
            }
        }
        let ended = match status {
            Some(status) => tokio::time::timeout(Duration::from_secs(2), status)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let why = failure(ended).unwrap_or_else(|| "The shell ended".to_string());
        let _ = out_tx.send(Out::Closed(why));
    });
    Ok(Shell {
        tx: in_tx,
        rx: out_rx,
    })
}

// ---------- port forwards ----------

/// A port of a pod, a workload's pods or a service, to forward.
#[derive(Clone, Debug, PartialEq)]
pub struct PortChoice {
    pub port: u16,
    /// `http (TCP)`, the container's name for it.
    pub label: String,
}

fn ports_in(containers: Option<&Value>) -> Vec<PortChoice> {
    containers
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|c| {
            c.get("ports")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|p| {
            let port = p.get("containerPort")?.as_u64()? as u16;
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let proto = p.get("protocol").and_then(Value::as_str).unwrap_or("TCP");
            Some(PortChoice {
                port,
                label: if name.is_empty() {
                    proto.to_string()
                } else {
                    format!("{name} ({proto})")
                },
            })
        })
        .collect()
}

/// The ports `object` (a `kind`) declares.
pub fn ports_of(kind: &str, object: &Value) -> Vec<PortChoice> {
    match kind {
        "Pod" => ports_in(object.pointer("/spec/containers")),
        "Service" => object
            .pointer("/spec/ports")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let port = p.get("port")?.as_u64()? as u16;
                let name = p.get("name").and_then(Value::as_str).unwrap_or("");
                let target = p
                    .get("targetPort")
                    .map(|t| t.as_str().map(str::to_string).unwrap_or(t.to_string()))
                    .unwrap_or_default();
                Some(PortChoice {
                    port,
                    label: format!(
                        "{}→ {target}",
                        if name.is_empty() {
                            String::new()
                        } else {
                            format!("{name} ")
                        }
                    ),
                })
            })
            .collect(),
        _ => ports_in(object.pointer("/spec/template/spec/containers")),
    }
}

/// The pod and its port that `port` of `name` (a `kind`) leads to: a
/// service's target port on one of its ready pods, a workload's pod.
pub async fn resolve_port(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
    port: u16,
) -> Result<(String, u16), String> {
    if kind.kind == "Pod" {
        return Ok((name.to_string(), port));
    }
    let object = kind
        .api(client.clone(), namespace)
        .get(name)
        .await
        .map_err(kube_err)?;
    let object = serde_json::to_value(object).map_err(err)?;
    let pods = pods_of(client.clone(), kind, namespace, name, 1).await?;
    let pod = pods[0].pod.clone();
    if kind.kind != "Service" {
        return Ok((pod, port));
    }
    let spec = object
        .pointer("/spec/ports")
        .and_then(Value::as_array)
        .and_then(|ports| {
            ports
                .iter()
                .find(|p| p.get("port").and_then(Value::as_u64) == Some(port as u64))
        })
        .ok_or_else(|| format!("Service “{name}” has no port {port}."))?;
    let target = match spec.get("targetPort") {
        None => port,
        Some(Value::Number(n)) => n.as_u64().unwrap_or(port as u64) as u16,
        Some(Value::String(named)) => {
            // A named port: the pod's container port of that name.
            let api: Api<Pod> = Api::namespaced(client, namespace);
            let p = serde_json::to_value(api.get(&pod).await.map_err(kube_err)?).map_err(err)?;
            let found = p
                .pointer("/spec/containers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .flat_map(|c| {
                    c.get("ports")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                })
                .find(|cp| cp.get("name").and_then(Value::as_str) == Some(named.as_str()))
                .and_then(|cp| cp.get("containerPort")?.as_u64());
            found.ok_or_else(|| format!("Pod “{pod}” has no port named “{named}”."))? as u16
        }
        Some(_) => port,
    };
    Ok((pod, target))
}

/// A running port forward: `localhost:local` to a pod's port. Stops when
/// dropped.
pub struct Forward {
    pub local: u16,
    /// Connections open now.
    pub open: Arc<AtomicUsize>,
    /// The last connection's error.
    pub error: Arc<Mutex<Option<String>>>,
    _stop: Stopper,
}

impl Forward {
    pub fn open_now(&self) -> usize {
        self.open.load(Ordering::Relaxed)
    }

    pub fn last_error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|e| e.clone())
    }
}

/// Listen on `localhost:local` (0: any free port) and send each connection
/// to `remote` on `pod`. Call on the tokio runtime.
pub async fn forward(
    client: Client,
    namespace: &str,
    pod: &str,
    remote: u16,
    local: u16,
) -> Result<Forward, String> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", local))
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                format!("Port {local} on this computer is in use; pick another.")
            } else if e.kind() == std::io::ErrorKind::PermissionDenied {
                format!("Port {local} needs administrator rights; pick one above 1024.")
            } else {
                e.to_string()
            }
        })?;
    let local = listener.local_addr().map_err(err)?.port();
    let api: Api<Pod> = Api::namespaced(client, namespace);
    // A wrong pod is said now. (A test tunnel would open a connection to
    // the port, which a server taking one connection at a time would mind.)
    api.get(pod).await.map_err(kube_err)?;
    let open = Arc::new(AtomicUsize::new(0));
    let error = Arc::new(Mutex::new(None));
    let (pod, o, e) = (pod.to_string(), open.clone(), error.clone());
    let stop = spawn(async move {
        // Held here, so stopping the forward ends its connections too.
        let mut connections = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((mut socket, _)) = accepted else { continue };
                    let (api, pod, open, error) = (api.clone(), pod.clone(), o.clone(), e.clone());
                    connections.spawn(async move {
                        open.fetch_add(1, Ordering::Relaxed);
                        let result: Result<(), String> = async {
                            let mut pf = api.portforward(&pod, &[remote]).await.map_err(kube_err)?;
                            let mut upstream = pf.take_stream(remote).ok_or("No tunnel to the pod.")?;
                            let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
                            drop(upstream);
                            if let Some(failed) = pf.take_error(remote)
                                && let Some(why) = failed.await
                            {
                                return Err(why);
                            }
                            Ok(())
                        }
                        .await;
                        if let Err(why) = result
                            && let Ok(mut slot) = error.lock()
                        {
                            *slot = Some(why);
                        }
                        open.fetch_sub(1, Ordering::Relaxed);
                    });
                }
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    });
    Ok(Forward {
        local,
        open,
        error,
        _stop: stop,
    })
}

// ---------- copying files ----------

/// Run `command` in the container with `input` on its stdin (when some),
/// its stdout written to `output`; the error it printed when it fails.
async fn run_piped(
    api: &Api<Pod>,
    pod: &str,
    container: &str,
    command: Vec<String>,
    input: Option<&mut (dyn tokio::io::AsyncRead + Unpin + Send)>,
    output: Option<&mut (dyn tokio::io::AsyncWrite + Unpin + Send)>,
) -> Result<u64, String> {
    let params = AttachParams::default()
        .container(container)
        .stdin(input.is_some())
        .stdout(output.is_some())
        .stderr(true);
    let mut process = api.exec(pod, command, &params).await.map_err(kube_err)?;
    let status = process.take_status();
    let mut stderr = process.stderr();
    let errors = async {
        let mut text = String::new();
        if let Some(stderr) = stderr.as_mut() {
            let _ = stderr.read_to_string(&mut text).await;
        }
        text
    };
    let mut copied = 0u64;
    let work = async {
        if let (Some(input), Some(mut stdin)) = (input, process.stdin()) {
            copied = tokio::io::copy(input, &mut stdin).await.map_err(err)?;
            stdin.flush().await.map_err(err)?;
            // (Closing stdin would close the whole stream before the command
            // has finished; the command reads a known number of bytes.)
            std::mem::forget(stdin);
        }
        if let (Some(output), Some(mut stdout)) = (output, process.stdout()) {
            copied = tokio::io::copy(&mut stdout, output).await.map_err(err)?;
            output.flush().await.map_err(err)?;
        }
        Ok::<(), String>(())
    };
    let (worked, errors) = futures::join!(work, errors);
    worked?;
    let ended = match status {
        Some(status) => tokio::time::timeout(Duration::from_secs(60), status)
            .await
            .map_err(|_| "The container did not answer.".to_string())?,
        None => None,
    };
    process.abort();
    match failure(ended) {
        None => Ok(copied),
        Some(why) => {
            let said = errors.trim();
            Err(if said.is_empty() {
                why
            } else {
                said.to_string()
            })
        }
    }
}

/// Is `path` a folder in the container?
pub async fn is_folder(
    client: Client,
    namespace: &str,
    pod: &str,
    container: &str,
    path: &str,
) -> Result<bool, String> {
    let api: Api<Pod> = Api::namespaced(client, namespace);
    let test = vec!["test".into(), "-d".into(), path.to_string()];
    match run_piped(&api, pod, container, test, None, None).await {
        Ok(_) => Ok(true),
        Err(e) if e.contains("no shell or tools") => Err(e),
        Err(_) => Ok(false),
    }
}

/// `/a/b/c` → (`/a/b`, `c`).
fn parent_and_name(path: &str) -> (String, String) {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rsplit_once('/') {
        Some(("", name)) => ("/".into(), name.into()),
        Some((parent, name)) => (parent.into(), name.into()),
        None => (".".into(), trimmed.into()),
    }
}

/// Copy `path` out of the container to `to`: a file to that file, a folder
/// into that folder. Returns the bytes received.
pub async fn download(
    client: Client,
    namespace: &str,
    pod: &str,
    container: &str,
    path: &str,
    folder: bool,
    to: PathBuf,
) -> Result<u64, String> {
    let api: Api<Pod> = Api::namespaced(client, namespace);
    if !folder {
        let partial = to.with_extension("thumbi-part");
        let mut file = tokio::fs::File::create(&partial).await.map_err(err)?;
        let cat = vec!["cat".into(), "--".into(), path.to_string()];
        let result = run_piped(&api, pod, container, cat, None, Some(&mut file)).await;
        drop(file);
        return match result {
            Ok(n) => {
                tokio::fs::rename(&partial, &to).await.map_err(err)?;
                Ok(n)
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&partial).await;
                Err(e)
            }
        };
    }
    let (parent, name) = parent_and_name(path);
    let mut untar = tokio::process::Command::new("tar")
        .args(["xf", "-", "-C"])
        .arg(&to)
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Can't run tar on this computer: {e}"))?;
    let mut stdin = untar.stdin.take().ok_or("tar has no input")?;
    let pack = vec![
        "tar".into(),
        "cf".into(),
        "-".into(),
        "-C".into(),
        parent,
        name,
    ];
    let result = run_piped(&api, pod, container, pack, None, Some(&mut stdin)).await;
    drop(stdin);
    let done = untar.wait_with_output().await.map_err(err)?;
    let n = result?;
    if !done.status.success() {
        return Err(String::from_utf8_lossy(&done.stderr).trim().to_string());
    }
    Ok(n)
}

/// Copy `from` (a file or a folder on this computer) into the folder `into`
/// in the container. Returns the bytes sent.
pub async fn upload(
    client: Client,
    namespace: &str,
    pod: &str,
    container: &str,
    from: &Path,
    into: &str,
) -> Result<u64, String> {
    let api: Api<Pod> = Api::namespaced(client, namespace);
    let parent = from.parent().ok_or("Pick a file or a folder.")?;
    let name = from.file_name().ok_or("Pick a file or a folder.")?;
    // Packed first, so its size is known: the container reads exactly that
    // much (ending its input would end the whole connection).
    let packed = std::env::temp_dir().join(format!(
        "thumbi-upload-{}-{}.tar",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let result = async {
        let tar = tokio::process::Command::new("tar")
            .arg("cf")
            .arg(&packed)
            .arg("-C")
            .arg(parent)
            .arg(name)
            .env("COPYFILE_DISABLE", "1") // (no macOS ._ files)
            .output()
            .await
            .map_err(|e| format!("Can't run tar on this computer: {e}"))?;
        if !tar.status.success() {
            return Err(String::from_utf8_lossy(&tar.stderr).trim().to_string());
        }
        let size = tokio::fs::metadata(&packed).await.map_err(err)?.len();
        let mut file = tokio::fs::File::open(&packed).await.map_err(err)?;
        let unpack = vec![
            "sh".into(),
            "-c".into(),
            r#"head -c "$0" | tar xf - -C "$1""#.into(),
            size.to_string(),
            into.to_string(),
        ];
        run_piped(&api, pod, container, unpack, Some(&mut file), None).await
    }
    .await;
    let _ = tokio::fs::remove_file(&packed).await;
    result
}

/// `1.4 MB`.
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1000. && unit < UNITS.len() - 1 {
        size /= 1000.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} bytes")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::{containers_of, parent_and_name, ports_of, selector_of, size_text, split_time};
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[test]
    fn reads_pods_and_ports() {
        let pod = json!({"metadata": {"name": "web-1", "annotations":
            {"kubectl.kubernetes.io/default-container": "app"}},
            "spec": {"initContainers": [{"name": "init"}],
                     "containers": [{"name": "proxy"}, {"name": "app", "ports":
                        [{"containerPort": 8080, "name": "http"}]}]}});
        let c = containers_of(&pod);
        assert_eq!(c.containers, ["proxy", "app", "init"]);
        assert_eq!(c.default, "app");
        let ports = ports_of("Pod", &pod);
        assert_eq!(
            (ports[0].port, ports[0].label.as_str()),
            (8080, "http (TCP)")
        );
        let svc = json!({"spec": {"selector": {"app": "web"},
            "ports": [{"port": 80, "targetPort": "http", "name": "web"}]}});
        assert_eq!(ports_of("Service", &svc)[0].label, "web → http");
        assert_eq!(selector_of(&svc).unwrap(), "app=web");
        let deploy = json!({"spec": {"selector": {"matchLabels": {"app": "web"}}}});
        assert_eq!(selector_of(&deploy).unwrap(), "app=web");
    }

    #[test]
    fn splits_times_paths_and_sizes() {
        assert_eq!(
            split_time("2026-12-09T10:00:00.123456789Z hello world"),
            ("2026-12-09T10:00:00.123456789Z", "hello world")
        );
        assert_eq!(split_time("no time here"), ("", "no time here"));
        assert_eq!(parent_and_name("/var/log/"), ("/var".into(), "log".into()));
        assert_eq!(parent_and_name("/etc"), ("/".into(), "etc".into()));
        assert_eq!(size_text(999), "999 bytes");
        assert_eq!(size_text(1_400_000), "1.4 MB");
    }

    /// Against a throwaway cluster (see browse's `reads_a_real_cluster`)
    /// running the `box` deployment and service of the Batch 2 notes.
    #[test]
    fn works_with_a_real_cluster() {
        use crate::kube::browse::KINDS;
        use crate::ssh::shell::{In, Out};
        use std::time::Duration;
        let Ok(server) = std::env::var("THUMBI_TEST_KUBE") else {
            return;
        };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let pem = |var: &str| std::fs::read_to_string(std::env::var(var).unwrap()).unwrap();
        let record = crate::kube::record::ClusterRecord {
            name: "test".into(),
            environment: Default::default(),
            api_server: server,
            ca_pem: pem("THUMBI_TEST_KUBE_CA"),
            auth: crate::kube::record::Auth::ClientCert {
                cert_pem: pem("THUMBI_TEST_KUBE_CERT"),
                key_pem: pem("THUMBI_TEST_KUBE_KEY"),
            },
            default_namespace: "default".into(),
            insecure_skip_tls_verify: false,
            read_only: false,
        };
        let kind = |k: &str| KINDS.iter().copied().find(|x| x.kind == k).unwrap();
        crate::db::runtime().block_on(async {
            let client = crate::kube::connect(record).await.unwrap().client;
            // The deployment's pods.
            let pods = super::pods_of(client.clone(), kind("Deployment"), "default", "box", 8)
                .await
                .unwrap();
            assert_eq!(pods.len(), 2);
            let pod = pods[0].pod.clone();
            assert_eq!(pods[0].default, "main");

            // Logs from both pods, following.
            let sources = pods
                .iter()
                .map(|p| super::LogSource {
                    pod: p.pod.clone(),
                    container: "main".into(),
                })
                .collect();
            let (mut rx, stop) =
                super::follow_logs(client.clone(), "default".into(), sources, 3, false);
            let mut seen = std::collections::HashSet::new();
            let mut lines = 0;
            while lines < 10 {
                match tokio::time::timeout(Duration::from_secs(10), rx.recv())
                    .await
                    .unwrap()
                    .unwrap()
                {
                    super::LogMsg::Line { source, time, text } => {
                        assert!(
                            text.starts_with("tick") && time.ends_with('Z'),
                            "{time} {text}"
                        );
                        seen.insert(source);
                        lines += 1;
                    }
                    super::LogMsg::Ended { why, .. } => panic!("ended: {why:?}"),
                }
            }
            assert_eq!(seen.len(), 2, "lines from both pods");
            drop(stop);

            // A shell: type, read the answer, resize, leave.
            let mut sh = super::shell(client.clone(), "default", &pod, "main")
                .await
                .unwrap();
            sh.tx.send(In::Resize(100, 30)).unwrap();
            sh.tx
                .send(In::Data(b"echo $((6*7)); stty size; exit\n".to_vec()))
                .unwrap();
            let mut out = String::new();
            let closed = loop {
                match tokio::time::timeout(Duration::from_secs(10), sh.rx.recv())
                    .await
                    .unwrap()
                {
                    Some(Out::Data(d)) => out.push_str(&String::from_utf8_lossy(&d)),
                    Some(Out::Closed(why)) => break why,
                    None => break String::new(),
                }
            };
            assert!(out.contains("42") && out.contains("30 100"), "{out}");
            println!("shell ended: {closed}");

            // Port forward through the service's named port.
            let (target, port) =
                super::resolve_port(client.clone(), kind("Service"), "default", "box", 80)
                    .await
                    .unwrap();
            assert_eq!(port, 8080);
            let fwd = super::forward(client.clone(), "default", &target, port, 0)
                .await
                .unwrap();
            for _ in 0..2 {
                let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", fwd.local))
                    .await
                    .unwrap();
                tcp.write_all(b"GET / HTTP/1.0\r\n\r\n").await.unwrap();
                let mut body = String::new();
                tokio::time::timeout(Duration::from_secs(10), tcp.read_to_string(&mut body))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(body.contains("hello"), "{body:?} {:?}", fwd.last_error());
            }
            assert!(
                super::forward(client.clone(), "default", &target, port, fwd.local)
                    .await
                    .is_err()
            );
            drop(fwd);

            // Copy out a file and a folder, and back in.
            let dir = std::env::temp_dir().join(format!("thumbi-cp-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            assert!(
                !super::is_folder(client.clone(), "default", &pod, "main", "/srv/a.txt")
                    .await
                    .unwrap()
            );
            assert!(
                super::is_folder(client.clone(), "default", &pod, "main", "/srv/dir")
                    .await
                    .unwrap()
            );
            let n = super::download(
                client.clone(),
                "default",
                &pod,
                "main",
                "/srv/a.txt",
                false,
                dir.join("a.txt"),
            )
            .await
            .unwrap();
            assert_eq!(
                (n, std::fs::read_to_string(dir.join("a.txt")).unwrap()),
                (6, "hello\n".into())
            );
            super::download(
                client.clone(),
                "default",
                &pod,
                "main",
                "/srv/dir",
                true,
                dir.clone(),
            )
            .await
            .unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.join("dir/sub/b.txt")).unwrap(),
                "deep\n"
            );
            assert!(
                super::download(
                    client.clone(),
                    "default",
                    &pod,
                    "main",
                    "/nope",
                    false,
                    dir.join("x")
                )
                .await
                .is_err()
            );
            assert!(!dir.join("x.thumbi-part").exists());
            std::fs::write(dir.join("up.txt"), "uploaded").unwrap();
            super::upload(
                client.clone(),
                "default",
                &pod,
                "main",
                &dir.join("up.txt"),
                "/tmp",
            )
            .await
            .unwrap();
            super::upload(
                client.clone(),
                "default",
                &pod,
                "main",
                &dir.join("dir"),
                "/tmp",
            )
            .await
            .unwrap();
            super::download(
                client.clone(),
                "default",
                &pod,
                "main",
                "/tmp/up.txt",
                false,
                dir.join("back.txt"),
            )
            .await
            .unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.join("back.txt")).unwrap(),
                "uploaded"
            );
            assert!(
                super::is_folder(client.clone(), "default", &pod, "main", "/tmp/dir/sub")
                    .await
                    .unwrap()
            );
            let bad = super::upload(
                client.clone(),
                "default",
                &pod,
                "main",
                &dir.join("up.txt"),
                "/no/such",
            )
            .await;
            println!("upload to a missing folder: {bad:?}");
            assert!(bad.is_err());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }
}
