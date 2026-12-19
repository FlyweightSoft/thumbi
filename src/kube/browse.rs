//! What the resource browser shows: the kinds in its sidebar, each kind's
//! table (the columns `kubectl get` would show, with a tone for status), and
//! one resource's details (a readable summary, its events, its YAML).
//!
//! Everything is read through the generic API as JSON, so one path serves
//! every kind; nothing here changes the cluster.

use chrono::{DateTime, Utc};
use k8s_openapi::api::core::v1::Event;
use kube::Client;
use kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, ListParams};
use serde_json::Value;

use super::parser::Resource;

/// Where a kind sits in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Workloads,
    Network,
    Config,
    Storage,
    Access,
    Cluster,
    Helm,
    /// Kinds the cluster's CustomResourceDefinitions add.
    Custom,
}

impl Section {
    pub const ALL: [Section; 8] = [
        Section::Workloads,
        Section::Network,
        Section::Config,
        Section::Storage,
        Section::Access,
        Section::Cluster,
        Section::Helm,
        Section::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Workloads => "Workloads",
            Section::Network => "Network",
            Section::Config => "Config",
            Section::Storage => "Storage",
            Section::Access => "Access",
            Section::Cluster => "Cluster",
            Section::Helm => "Helm",
            Section::Custom => "Custom Resources",
        }
    }
}

/// A kind the browser lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KindInfo {
    /// Sidebar label, plural ("Deployments").
    pub label: &'static str,
    pub group: &'static str,
    pub version: &'static str,
    pub kind: &'static str,
    pub plural: &'static str,
    pub namespaced: bool,
    pub section: Section,
    /// What a custom kind's definition asks its table to show. (Kept here:
    /// two clusters may define one kind differently.)
    pub columns: &'static [PrinterColumn],
}

const fn kind(
    label: &'static str,
    group: &'static str,
    version: &'static str,
    kind: &'static str,
    plural: &'static str,
    namespaced: bool,
    section: Section,
) -> KindInfo {
    KindInfo {
        label,
        group,
        version,
        kind,
        plural,
        namespaced,
        section,
        columns: &[],
    }
}

use Section::*;

/// Helm releases: not an API kind (read from Helm's own Secrets).
pub const HELM: KindInfo = kind(
    "Releases",
    "helm.sh",
    "v1",
    "HelmRelease",
    "releases",
    true,
    Helm,
);

pub const KINDS: [KindInfo; 25] = [
    kind("Pods", "", "v1", "Pod", "pods", true, Workloads),
    kind(
        "Deployments",
        "apps",
        "v1",
        "Deployment",
        "deployments",
        true,
        Workloads,
    ),
    kind(
        "StatefulSets",
        "apps",
        "v1",
        "StatefulSet",
        "statefulsets",
        true,
        Workloads,
    ),
    kind(
        "DaemonSets",
        "apps",
        "v1",
        "DaemonSet",
        "daemonsets",
        true,
        Workloads,
    ),
    kind(
        "ReplicaSets",
        "apps",
        "v1",
        "ReplicaSet",
        "replicasets",
        true,
        Workloads,
    ),
    kind("Jobs", "batch", "v1", "Job", "jobs", true, Workloads),
    kind(
        "CronJobs", "batch", "v1", "CronJob", "cronjobs", true, Workloads,
    ),
    kind(
        "Autoscalers",
        "autoscaling",
        "v2",
        "HorizontalPodAutoscaler",
        "horizontalpodautoscalers",
        true,
        Workloads,
    ),
    kind("Services", "", "v1", "Service", "services", true, Network),
    kind(
        "Ingresses",
        "networking.k8s.io",
        "v1",
        "Ingress",
        "ingresses",
        true,
        Network,
    ),
    kind(
        "Endpoints",
        "",
        "v1",
        "Endpoints",
        "endpoints",
        true,
        Network,
    ),
    kind(
        "ConfigMaps",
        "",
        "v1",
        "ConfigMap",
        "configmaps",
        true,
        Config,
    ),
    kind("Secrets", "", "v1", "Secret", "secrets", true, Config),
    kind(
        "Volume Claims",
        "",
        "v1",
        "PersistentVolumeClaim",
        "persistentvolumeclaims",
        true,
        Storage,
    ),
    kind(
        "Volumes",
        "",
        "v1",
        "PersistentVolume",
        "persistentvolumes",
        false,
        Storage,
    ),
    kind(
        "Storage Classes",
        "storage.k8s.io",
        "v1",
        "StorageClass",
        "storageclasses",
        false,
        Storage,
    ),
    kind(
        "Service Accounts",
        "",
        "v1",
        "ServiceAccount",
        "serviceaccounts",
        true,
        Access,
    ),
    kind(
        "Roles",
        "rbac.authorization.k8s.io",
        "v1",
        "Role",
        "roles",
        true,
        Access,
    ),
    kind(
        "Role Bindings",
        "rbac.authorization.k8s.io",
        "v1",
        "RoleBinding",
        "rolebindings",
        true,
        Access,
    ),
    kind(
        "Cluster Roles",
        "rbac.authorization.k8s.io",
        "v1",
        "ClusterRole",
        "clusterroles",
        false,
        Access,
    ),
    kind(
        "Cluster Role Bindings",
        "rbac.authorization.k8s.io",
        "v1",
        "ClusterRoleBinding",
        "clusterrolebindings",
        false,
        Access,
    ),
    kind("Events", "", "v1", "Event", "events", true, Cluster),
    kind("Nodes", "", "v1", "Node", "nodes", false, Cluster),
    kind(
        "Namespaces",
        "",
        "v1",
        "Namespace",
        "namespaces",
        false,
        Cluster,
    ),
    HELM,
];

impl KindInfo {
    /// The same kind in the command language (scale and restart use it).
    pub fn resource(&self) -> Option<Resource> {
        Resource::parse(self.plural).ok()
    }

    fn api_resource(&self) -> ApiResource {
        ApiResource::from_gvk_with_plural(
            &GroupVersionKind::gvk(self.group, self.version, self.kind),
            self.plural,
        )
    }

    /// Its API in `namespace` ("*": every namespace).
    pub(crate) fn api(&self, client: Client, namespace: &str) -> Api<DynamicObject> {
        let ar = self.api_resource();
        if self.namespaced && namespace != "*" {
            Api::namespaced_with(client, namespace, &ar)
        } else {
            Api::all_with(client, &ar)
        }
    }

    /// Can it be scaled / restarted (the actions in its row menu)?
    pub fn scalable(&self) -> bool {
        matches!(self.kind, "Deployment" | "StatefulSet" | "ReplicaSet")
    }

    pub fn restartable(&self) -> bool {
        matches!(self.kind, "Deployment" | "StatefulSet" | "DaemonSet")
    }

    /// Can it be deleted from the browser? (Not nodes, namespaces or events.)
    pub fn deletable(&self) -> bool {
        !matches!(self.kind, "Node" | "Namespace" | "Event") && !self.is_helm()
    }

    /// Helm releases (read only; not an object of the API).
    pub fn is_helm(&self) -> bool {
        self.group == HELM.group
    }

    /// Can its objects be edited (YAML, labels)?
    pub fn editable(&self) -> bool {
        self.kind != "Event" && !self.is_helm()
    }
}

/// How a cell reads at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Muted,
    Good,
    Warn,
    Bad,
}

/// One cell: its text, its tone, and what it sorts by.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub text: String,
    pub tone: Tone,
    /// Numbers sort as numbers; ages by their timestamp.
    pub key: Key,
}

#[derive(Clone, Debug, PartialEq, PartialOrd)]
pub enum Key {
    Num(f64),
    Text(String),
}

impl Cell {
    pub(crate) fn text(text: impl Into<String>) -> Self {
        let text = text.into();
        Cell {
            key: Key::Text(text.to_lowercase()),
            text,
            tone: Tone::Plain,
        }
    }

    pub(crate) fn num(n: i64) -> Self {
        Cell {
            text: n.to_string(),
            tone: Tone::Plain,
            key: Key::Num(n as f64),
        }
    }

    pub(crate) fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// "3d" for a timestamp; older first when sorted ascending.
    pub(crate) fn age(ts: Option<&str>, now: DateTime<Utc>) -> Self {
        match ts.and_then(|t| DateTime::parse_from_rfc3339(t).ok()) {
            Some(t) => {
                let secs = (now - t.with_timezone(&Utc)).num_seconds().max(0);
                Cell {
                    text: age_text(secs),
                    tone: Tone::Muted,
                    key: Key::Num(-(t.timestamp() as f64)),
                }
            }
            None => Cell::text("").tone(Tone::Muted),
        }
    }
}

/// `45s`, `12m`, `5h`, `3d`, `2y` (as kubectl writes ages).
pub fn age_text(secs: i64) -> String {
    match secs {
        s if s < 120 => format!("{s}s"),
        s if s < 3600 * 2 => format!("{}m", s / 60),
        s if s < 86400 * 2 => format!("{}h", s / 3600),
        s if s < 86400 * 365 * 2 => format!("{}d", s / 86400),
        s => format!("{}y", s / (86400 * 365)),
    }
}

/// One resource in a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub name: String,
    /// Empty for cluster-wide kinds.
    pub namespace: String,
    pub cells: Vec<Cell>,
    pub labels: Vec<(String, String)>,
}

/// A kind's table.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub headers: Vec<&'static str>,
    pub rows: Vec<Row>,
}

fn s<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(v, |v, k| v.get(k))?.as_str()
}

fn i(v: &Value, path: &[&str]) -> i64 {
    path.iter()
        .try_fold(v, |v, k| v.get(k))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

fn arr<'a>(v: &'a Value, path: &[&str]) -> &'a [Value] {
    path.iter()
        .try_fold(v, |v, k| v.get(k))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn keys(v: &Value, path: &[&str]) -> usize {
    path.iter()
        .try_fold(v, |v, k| v.get(k))
        .and_then(Value::as_object)
        .map(|m| m.len())
        .unwrap_or(0)
}

/// `ready/desired`, good when they match (and something is wanted).
fn ready_cell(ready: i64, desired: i64) -> Cell {
    let tone = if ready >= desired && desired > 0 {
        Tone::Good
    } else if desired == 0 {
        Tone::Muted
    } else if ready == 0 {
        Tone::Bad
    } else {
        Tone::Warn
    };
    Cell {
        text: format!("{ready}/{desired}"),
        tone,
        key: Key::Num(if desired == 0 {
            1.0
        } else {
            ready as f64 / desired as f64
        }),
    }
}

/// A pod's status as `kubectl get pods` says it (CrashLoopBackOff, …).
pub fn pod_status(pod: &Value) -> (String, Tone) {
    if s(pod, &["metadata", "deletionTimestamp"]).is_some() {
        return ("Terminating".into(), Tone::Warn);
    }
    let phase = s(pod, &["status", "phase"]).unwrap_or("Unknown");
    // A container's own reason says more than the phase.
    let statuses = arr(pod, &["status", "initContainerStatuses"])
        .iter()
        .chain(arr(pod, &["status", "containerStatuses"]));
    for c in statuses {
        if let Some(reason) = s(c, &["state", "waiting", "reason"]) {
            let tone = match reason {
                "ContainerCreating" | "PodInitializing" => Tone::Warn,
                _ => Tone::Bad,
            };
            return (reason.into(), tone);
        }
        if let Some(reason) = s(c, &["state", "terminated", "reason"])
            && reason != "Completed"
        {
            return (reason.into(), Tone::Bad);
        }
    }
    let tone = match phase {
        "Running" | "Succeeded" => Tone::Good,
        "Pending" => Tone::Warn,
        "Failed" | "Unknown" => Tone::Bad,
        _ => Tone::Plain,
    };
    let text = if phase == "Succeeded" {
        "Completed"
    } else {
        phase
    };
    (text.into(), tone)
}

fn node_ready(node: &Value) -> bool {
    arr(node, &["status", "conditions"])
        .iter()
        .any(|c| s(c, &["type"]) == Some("Ready") && s(c, &["status"]) == Some("True"))
}

fn phase_tone(phase: &str) -> Tone {
    match phase {
        "Bound" | "Available" => Tone::Good,
        "Pending" | "Released" => Tone::Warn,
        "Lost" | "Failed" => Tone::Bad,
        _ => Tone::Plain,
    }
}

/// `RWO, ROX`.
fn access_modes(modes: &[Value]) -> String {
    modes
        .iter()
        .filter_map(Value::as_str)
        .map(|m| match m {
            "ReadWriteOnce" => "RWO",
            "ReadOnlyMany" => "ROX",
            "ReadWriteMany" => "RWX",
            "ReadWriteOncePod" => "RWOP",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A storage size, sorted by its bytes.
fn quantity_cell(q: Option<&str>) -> Cell {
    match q {
        Some(q) => Cell {
            text: q.to_string(),
            tone: Tone::Plain,
            key: Key::Num(parse_memory(q).unwrap_or(0.)),
        },
        None => Cell::text(""),
    }
}

/// An autoscaler's metrics: `cpu 45%/80%`.
fn hpa_metrics(v: &Value) -> String {
    let current = arr(v, &["status", "currentMetrics"]);
    arr(v, &["spec", "metrics"])
        .iter()
        .map(|m| {
            let name = s(m, &["resource", "name"])
                .or_else(|| s(m, &["pods", "metric", "name"]))
                .or_else(|| s(m, &["object", "metric", "name"]))
                .or_else(|| s(m, &["external", "metric", "name"]))
                .unwrap_or("metric");
            let target = m
                .pointer("/resource/target/averageUtilization")
                .and_then(Value::as_i64)
                .map(|u| format!("{u}%"))
                .or_else(|| {
                    [
                        "/resource/target/averageValue",
                        "/pods/target/averageValue",
                        "/object/target/value",
                        "/external/target/value",
                    ]
                    .iter()
                    .find_map(|p| m.pointer(p).and_then(Value::as_str).map(str::to_string))
                })
                .unwrap_or_else(|| "?".into());
            let now = current
                .iter()
                .find(|c| s(c, &["resource", "name"]) == Some(name))
                .and_then(|c| {
                    c.pointer("/resource/current/averageUtilization")
                        .and_then(Value::as_i64)
                        .map(|u| format!("{u}%"))
                        .or_else(|| {
                            c.pointer("/resource/current/averageValue")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                })
                .unwrap_or_else(|| "<unknown>".into());
            format!("{name} {now}/{target}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A binding's subjects: `User alice, ServiceAccount ci/deployer`.
fn subjects(v: &Value) -> String {
    arr(v, &["subjects"])
        .iter()
        .map(|x| {
            let name = match s(x, &["namespace"]) {
                Some(ns) => format!("{ns}/{}", s(x, &["name"]).unwrap_or("")),
                None => s(x, &["name"]).unwrap_or("").to_string(),
            };
            format!("{} {name}", s(x, &["kind"]).unwrap_or(""))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// How one object becomes its cells.
type CellsOf<'a> = Box<dyn Fn(&Value) -> Vec<Cell> + 'a>;

/// The table of `kind` from listed objects (as JSON), at `now`.
pub fn table(kind: &KindInfo, items: &[Value], all_namespaces: bool, now: DateTime<Utc>) -> Table {
    let created = |v: &Value| Cell::age(s(v, &["metadata", "creationTimestamp"]), now);
    let (headers, cells): (Vec<&'static str>, CellsOf<'_>) = match kind.kind {
        "Pod" => (
            vec!["Ready", "Status", "Restarts", "Age", "Node"],
            Box::new(move |v| {
                let containers = arr(v, &["status", "containerStatuses"]);
                let total = arr(v, &["spec", "containers"]).len() as i64;
                let ready = containers
                    .iter()
                    .filter(|c| c.get("ready").and_then(Value::as_bool) == Some(true))
                    .count() as i64;
                let restarts: i64 = containers.iter().map(|c| i(c, &["restartCount"])).sum();
                let (status, tone) = pod_status(v);
                vec![
                    ready_cell(ready, total),
                    Cell::text(status).tone(tone),
                    Cell::num(restarts).tone(if restarts > 0 {
                        Tone::Warn
                    } else {
                        Tone::Muted
                    }),
                    created(v),
                    Cell::text(s(v, &["spec", "nodeName"]).unwrap_or("")).tone(Tone::Muted),
                ]
            }),
        ),
        "Deployment" => (
            vec!["Ready", "Up-to-date", "Available", "Age"],
            Box::new(move |v| {
                let desired = i(v, &["spec", "replicas"]);
                vec![
                    ready_cell(i(v, &["status", "readyReplicas"]), desired),
                    Cell::num(i(v, &["status", "updatedReplicas"])),
                    Cell::num(i(v, &["status", "availableReplicas"])),
                    created(v),
                ]
            }),
        ),
        "StatefulSet" | "ReplicaSet" => (
            vec!["Ready", "Age"],
            Box::new(move |v| {
                vec![
                    ready_cell(
                        i(v, &["status", "readyReplicas"]),
                        i(v, &["spec", "replicas"]),
                    ),
                    created(v),
                ]
            }),
        ),
        "DaemonSet" => (
            vec!["Desired", "Ready", "Available", "Age"],
            Box::new(move |v| {
                let desired = i(v, &["status", "desiredNumberScheduled"]);
                vec![
                    Cell::num(desired),
                    ready_cell(i(v, &["status", "numberReady"]), desired),
                    Cell::num(i(v, &["status", "numberAvailable"])),
                    created(v),
                ]
            }),
        ),
        "Job" => (
            vec!["Completions", "Status", "Age"],
            Box::new(move |v| {
                let want = v
                    .pointer("/spec/completions")
                    .and_then(Value::as_i64)
                    .unwrap_or(1);
                let done = i(v, &["status", "succeeded"]);
                let failed = i(v, &["status", "failed"]);
                let complete = arr(v, &["status", "conditions"]).iter().any(|c| {
                    s(c, &["type"]) == Some("Complete") && s(c, &["status"]) == Some("True")
                });
                let (status, tone) = if complete {
                    ("Complete", Tone::Good)
                } else if failed > 0 {
                    ("Failing", Tone::Bad)
                } else {
                    ("Running", Tone::Warn)
                };
                vec![
                    ready_cell(done, want),
                    Cell::text(status).tone(tone),
                    created(v),
                ]
            }),
        ),
        "CronJob" => (
            vec!["Schedule", "Suspended", "Last Run", "Age"],
            Box::new(move |v| {
                let suspended = v.pointer("/spec/suspend").and_then(Value::as_bool) == Some(true);
                vec![
                    Cell::text(s(v, &["spec", "schedule"]).unwrap_or("")),
                    Cell::text(if suspended { "Yes" } else { "No" }).tone(if suspended {
                        Tone::Warn
                    } else {
                        Tone::Muted
                    }),
                    Cell::age(s(v, &["status", "lastScheduleTime"]), now),
                    created(v),
                ]
            }),
        ),
        "Service" => (
            vec!["Type", "Cluster IP", "Ports", "Age"],
            Box::new(move |v| {
                let ports = arr(v, &["spec", "ports"])
                    .iter()
                    .map(|p| {
                        let port = i(p, &["port"]);
                        let proto = s(p, &["protocol"]).unwrap_or("TCP");
                        match p.get("nodePort").and_then(Value::as_i64) {
                            Some(node) => format!("{port}:{node}/{proto}"),
                            None => format!("{port}/{proto}"),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                vec![
                    Cell::text(s(v, &["spec", "type"]).unwrap_or("ClusterIP")),
                    Cell::text(s(v, &["spec", "clusterIP"]).unwrap_or("")).tone(Tone::Muted),
                    Cell::text(ports),
                    created(v),
                ]
            }),
        ),
        "Ingress" => (
            vec!["Class", "Hosts", "Address", "Age"],
            Box::new(move |v| {
                let hosts = arr(v, &["spec", "rules"])
                    .iter()
                    .filter_map(|r| s(r, &["host"]))
                    .collect::<Vec<_>>()
                    .join(", ");
                let address = arr(v, &["status", "loadBalancer", "ingress"])
                    .iter()
                    .filter_map(|a| s(a, &["ip"]).or_else(|| s(a, &["hostname"])))
                    .collect::<Vec<_>>()
                    .join(", ");
                vec![
                    Cell::text(s(v, &["spec", "ingressClassName"]).unwrap_or("")),
                    Cell::text(if hosts.is_empty() { "*".into() } else { hosts }),
                    Cell::text(address).tone(Tone::Muted),
                    created(v),
                ]
            }),
        ),
        "ConfigMap" => (
            vec!["Keys", "Age"],
            Box::new(move |v| {
                vec![
                    Cell::num((keys(v, &["data"]) + keys(v, &["binaryData"])) as i64),
                    created(v),
                ]
            }),
        ),
        "Secret" => (
            vec!["Type", "Keys", "Age"],
            Box::new(move |v| {
                vec![
                    Cell::text(s(v, &["type"]).unwrap_or("Opaque")).tone(Tone::Muted),
                    Cell::num(keys(v, &["data"]) as i64),
                    created(v),
                ]
            }),
        ),
        "Event" => (
            vec!["Type", "Reason", "Object", "Message", "Count", "Last Seen"],
            Box::new(move |v| {
                let warning = s(v, &["type"]) == Some("Warning");
                let object = format!(
                    "{}/{}",
                    s(v, &["involvedObject", "kind"])
                        .unwrap_or("")
                        .to_lowercase(),
                    s(v, &["involvedObject", "name"]).unwrap_or("")
                );
                let last = s(v, &["lastTimestamp"])
                    .or_else(|| s(v, &["eventTime"]))
                    .or_else(|| s(v, &["metadata", "creationTimestamp"]));
                vec![
                    Cell::text(s(v, &["type"]).unwrap_or("")).tone(if warning {
                        Tone::Warn
                    } else {
                        Tone::Muted
                    }),
                    Cell::text(s(v, &["reason"]).unwrap_or("")),
                    Cell::text(object),
                    Cell::text(s(v, &["message"]).unwrap_or("").replace('\n', " ")),
                    Cell::num(i(v, &["count"]).max(1)),
                    Cell::age(last, now),
                ]
            }),
        ),
        "Node" => (
            vec!["Status", "Roles", "Version", "Age"],
            Box::new(move |v| {
                let ready = node_ready(v);
                let unschedulable =
                    v.pointer("/spec/unschedulable").and_then(Value::as_bool) == Some(true);
                let status = match (ready, unschedulable) {
                    (true, false) => Cell::text("Ready").tone(Tone::Good),
                    (true, true) => Cell::text("Ready, cordoned").tone(Tone::Warn),
                    (false, _) => Cell::text("NotReady").tone(Tone::Bad),
                };
                let roles = v
                    .pointer("/metadata/labels")
                    .and_then(Value::as_object)
                    .map(|m| {
                        m.keys()
                            .filter_map(|k| k.strip_prefix("node-role.kubernetes.io/"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                vec![
                    status,
                    Cell::text(if roles.is_empty() {
                        "<none>".into()
                    } else {
                        roles
                    })
                    .tone(Tone::Muted),
                    Cell::text(s(v, &["status", "nodeInfo", "kubeletVersion"]).unwrap_or("")),
                    created(v),
                ]
            }),
        ),
        "Namespace" => (
            vec!["Status", "Age"],
            Box::new(move |v| {
                let phase = s(v, &["status", "phase"]).unwrap_or("");
                vec![
                    Cell::text(phase).tone(if phase == "Active" {
                        Tone::Good
                    } else {
                        Tone::Warn
                    }),
                    created(v),
                ]
            }),
        ),
        "PersistentVolumeClaim" => (
            vec!["Status", "Volume", "Capacity", "Access", "Class", "Age"],
            Box::new(move |v| {
                let phase = s(v, &["status", "phase"]).unwrap_or("");
                vec![
                    Cell::text(phase).tone(phase_tone(phase)),
                    Cell::text(s(v, &["spec", "volumeName"]).unwrap_or("")).tone(Tone::Muted),
                    quantity_cell(
                        s(v, &["status", "capacity", "storage"])
                            .or_else(|| s(v, &["spec", "resources", "requests", "storage"])),
                    ),
                    Cell::text(access_modes(arr(v, &["spec", "accessModes"]))),
                    Cell::text(s(v, &["spec", "storageClassName"]).unwrap_or("")),
                    created(v),
                ]
            }),
        ),
        "PersistentVolume" => (
            vec![
                "Status", "Claim", "Capacity", "Access", "Reclaim", "Class", "Age",
            ],
            Box::new(move |v| {
                let phase = s(v, &["status", "phase"]).unwrap_or("");
                let claim = match (
                    s(v, &["spec", "claimRef", "namespace"]),
                    s(v, &["spec", "claimRef", "name"]),
                ) {
                    (Some(ns), Some(n)) => format!("{ns}/{n}"),
                    _ => String::new(),
                };
                vec![
                    Cell::text(phase).tone(phase_tone(phase)),
                    Cell::text(claim),
                    quantity_cell(s(v, &["spec", "capacity", "storage"])),
                    Cell::text(access_modes(arr(v, &["spec", "accessModes"]))),
                    Cell::text(s(v, &["spec", "persistentVolumeReclaimPolicy"]).unwrap_or("")),
                    Cell::text(s(v, &["spec", "storageClassName"]).unwrap_or("")),
                    created(v),
                ]
            }),
        ),
        "StorageClass" => (
            vec!["Provisioner", "Reclaim", "Binding", "Default", "Age"],
            Box::new(move |v| {
                let default = v
                    .pointer("/metadata/annotations/storageclass.kubernetes.io~1is-default-class")
                    .and_then(Value::as_str)
                    == Some("true");
                vec![
                    Cell::text(s(v, &["provisioner"]).unwrap_or("")),
                    Cell::text(s(v, &["reclaimPolicy"]).unwrap_or("Delete")),
                    Cell::text(s(v, &["volumeBindingMode"]).unwrap_or("Immediate")),
                    Cell::text(if default { "Yes" } else { "" }).tone(Tone::Good),
                    created(v),
                ]
            }),
        ),
        "HorizontalPodAutoscaler" => (
            vec!["Target", "Metrics", "Min", "Max", "Replicas", "Age"],
            Box::new(move |v| {
                let target = format!(
                    "{}/{}",
                    s(v, &["spec", "scaleTargetRef", "kind"]).unwrap_or(""),
                    s(v, &["spec", "scaleTargetRef", "name"]).unwrap_or("")
                );
                let current = i(v, &["status", "currentReplicas"]);
                let max = i(v, &["spec", "maxReplicas"]);
                vec![
                    Cell::text(target),
                    Cell::text(hpa_metrics(v)),
                    Cell::num(
                        v.pointer("/spec/minReplicas")
                            .and_then(Value::as_i64)
                            .unwrap_or(1),
                    ),
                    Cell::num(max),
                    Cell::num(current).tone(if current >= max && max > 0 {
                        Tone::Warn
                    } else {
                        Tone::Plain
                    }),
                    created(v),
                ]
            }),
        ),
        "Endpoints" => (
            vec!["Endpoints", "Age"],
            Box::new(move |v| {
                let mut all = Vec::new();
                for subset in arr(v, &["subsets"]) {
                    let ports: Vec<i64> = arr(subset, &["ports"])
                        .iter()
                        .map(|p| i(p, &["port"]))
                        .collect();
                    for a in arr(subset, &["addresses"]) {
                        let ip = s(a, &["ip"]).unwrap_or("");
                        if ports.is_empty() {
                            all.push(ip.to_string());
                        }
                        for p in &ports {
                            all.push(format!("{ip}:{p}"));
                        }
                    }
                }
                let text = match all.len() {
                    0 => "<none>".to_string(),
                    n if n <= 3 => all.join(", "),
                    n => format!("{} + {} more", all[..3].join(", "), n - 3),
                };
                vec![
                    Cell::text(text).tone(if all.is_empty() {
                        Tone::Warn
                    } else {
                        Tone::Plain
                    }),
                    created(v),
                ]
            }),
        ),
        "ServiceAccount" => (vec!["Age"], Box::new(move |v| vec![created(v)])),
        "Role" | "ClusterRole" => (
            vec!["Rules", "Age"],
            Box::new(move |v| vec![Cell::num(arr(v, &["rules"]).len() as i64), created(v)]),
        ),
        "RoleBinding" | "ClusterRoleBinding" => (
            vec!["Role", "Subjects", "Age"],
            Box::new(move |v| {
                vec![
                    Cell::text(format!(
                        "{}/{}",
                        s(v, &["roleRef", "kind"]).unwrap_or(""),
                        s(v, &["roleRef", "name"]).unwrap_or("")
                    )),
                    Cell::text(subjects(v)),
                    created(v),
                ]
            }),
        ),
        _ => {
            // A custom resource: the columns its definition asks for.
            let columns = kind.columns;
            let mut headers: Vec<&'static str> = columns.iter().map(|c| c.name).collect();
            headers.push("Age");
            (
                headers,
                Box::new(move |v| {
                    let mut cells: Vec<Cell> = columns
                        .iter()
                        .map(|c| {
                            let found = json_path(v, c.path);
                            match c.kind {
                                ColumnKind::Date => {
                                    Cell::age(found.first().and_then(|x| x.as_str()), now)
                                }
                                ColumnKind::Number => {
                                    match found.first().and_then(|x| x.as_f64()) {
                                        Some(n) => Cell {
                                            text: found
                                                .first()
                                                .map(|x| value_text(x))
                                                .unwrap_or_default(),
                                            tone: Tone::Plain,
                                            key: Key::Num(n),
                                        },
                                        None => Cell::text(""),
                                    }
                                }
                                ColumnKind::Text => {
                                    let text = found
                                        .iter()
                                        .map(|x| value_text(x))
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    let tone = match text.as_str() {
                                        "True" | "Ready" | "Healthy" | "Succeeded" => Tone::Good,
                                        "False" | "Failed" | "Error" => Tone::Bad,
                                        "Unknown" | "Pending" | "Progressing" => Tone::Warn,
                                        _ => Tone::Plain,
                                    };
                                    Cell::text(text).tone(tone)
                                }
                            }
                        })
                        .collect();
                    cells.push(created(v));
                    cells
                }),
            )
        }
    };
    let mut rows: Vec<Row> = items
        .iter()
        .map(|v| Row {
            name: s(v, &["metadata", "name"]).unwrap_or("").to_string(),
            namespace: s(v, &["metadata", "namespace"]).unwrap_or("").to_string(),
            cells: cells(v),
            labels: labels_of(v),
        })
        .collect();
    // Events read newest first; the rest by name.
    if kind.kind == "Event" {
        rows.sort_by(|a, b| {
            let (ka, kb) = (&a.cells[5].key, &b.cells[5].key);
            kb.partial_cmp(ka)
                .unwrap_or(std::cmp::Ordering::Equal)
                .reverse()
        });
    } else {
        rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    }
    let mut headers = headers;
    if all_namespaces && kind.namespaced {
        headers.insert(0, "Namespace");
        for row in &mut rows {
            row.cells
                .insert(0, Cell::text(row.namespace.clone()).tone(Tone::Muted));
        }
    }
    Table { headers, rows }
}

fn annotations_of(v: &Value) -> Vec<(String, String)> {
    v.pointer("/metadata/annotations")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(k, _)| *k != "kubectl.kubernetes.io/last-applied-configuration")
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn labels_of(v: &Value) -> Vec<(String, String)> {
    v.pointer("/metadata/labels")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// Rows whose name, namespace, cells or labels hold `filter` (any case).
pub fn matches(row: &Row, filter: &str) -> bool {
    let f = filter.trim().to_lowercase();
    if f.is_empty() {
        return true;
    }
    row.name.to_lowercase().contains(&f)
        || row.namespace.to_lowercase().contains(&f)
        || row.cells.iter().any(|c| c.text.to_lowercase().contains(&f))
        || row
            .labels
            .iter()
            .any(|(k, v)| format!("{k}={v}").to_lowercase().contains(&f))
}

/// Sort rows by column `col` (None: by name), ascending or not.
pub fn sort(rows: &mut [Row], col: Option<usize>, ascending: bool) {
    rows.sort_by(|a, b| {
        let ord = match col {
            Some(c) => a
                .cells
                .get(c)
                .map(|x| &x.key)
                .partial_cmp(&b.cells.get(c).map(|x| &x.key))
                .unwrap_or(std::cmp::Ordering::Equal),
            None => a.name.cmp(&b.name),
        };
        if ascending { ord } else { ord.reverse() }
    });
}

/// List `kind` in `namespace` ("*": all), narrowed by a label selector
/// (`app=web,tier!=db`; empty for none).
pub async fn list(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    selector: &str,
) -> Result<Table, String> {
    if kind.is_helm() {
        return super::helm::list(client, namespace).await;
    }
    let mut params = ListParams::default();
    if !selector.trim().is_empty() {
        params = params.labels(selector.trim());
    }
    // Pods and nodes: what they use too, when metrics-server is there.
    let api = kind.api(client.clone(), namespace);
    let (list, used) = futures::join!(
        api.list(&params),
        usage(client.clone(), kind.kind, namespace)
    );
    let list = list.map_err(|e| super::error::AppError::from(e).to_string())?;
    let items: Vec<Value> = list
        .items
        .into_iter()
        .filter_map(|o| serde_json::to_value(o).ok())
        .collect();
    let mut table = table(&kind, &items, namespace == "*", Utc::now());
    if let Some(used) = used {
        add_usage(&mut table, kind.kind, &items, &used);
    }
    Ok(table)
}

/// How many of `kind` there are in `namespace` (for the sidebar).
pub async fn count(client: Client, kind: KindInfo, namespace: &str) -> Result<usize, String> {
    if kind.is_helm() {
        return super::helm::count(client, namespace).await;
    }
    kind.api(client, namespace)
        .list_metadata(&ListParams::default())
        .await
        .map(|l| l.items.len())
        .map_err(|e| e.to_string())
}

// ---------- one resource ----------

/// A line of the summary: a label and its value, with a tone.
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub label: String,
    pub value: String,
    pub tone: Tone,
}

fn fact(label: &str, value: impl Into<String>) -> Fact {
    Fact {
        label: label.into(),
        value: value.into(),
        tone: Tone::Plain,
    }
}

/// A container of a pod (or of a workload's template).
#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    pub name: String,
    pub image: String,
    /// Running / Waiting: reason / Terminated: reason (pods only).
    pub state: String,
    pub tone: Tone,
    pub restarts: i64,
    pub ports: String,
}

/// A condition (`Ready True`), with its reason when it isn't fine.
#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub kind: String,
    pub ok: bool,
    pub detail: String,
}

/// An event about the resource.
#[derive(Clone, Debug, PartialEq)]
pub struct EventLine {
    pub warning: bool,
    pub reason: String,
    pub message: String,
    pub count: i64,
    pub age: String,
}

/// A secret's or config map's entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    /// Decoded (secrets) or as stored (config maps).
    pub value: String,
    pub secret: bool,
}

/// One resource, read for the detail pane.
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub facts: Vec<Fact>,
    pub labels: Vec<(String, String)>,
    /// (Without kubectl's copy of the last applied manifest.)
    pub annotations: Vec<(String, String)>,
    pub containers: Vec<Container>,
    pub conditions: Vec<Condition>,
    pub entries: Vec<Entry>,
    pub events: Vec<EventLine>,
    /// Its YAML, secret values replaced by `••••••` unless asked for.
    pub yaml: String,
    /// The same with secret values shown (secrets only).
    pub yaml_revealed: Option<String>,
}

/// The YAML of `v` without the server's bookkeeping (managedFields).
fn yaml_of(v: &Value) -> String {
    let mut v = v.clone();
    if let Some(meta) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        meta.remove("managedFields");
    }
    serde_norway::to_string(&v).unwrap_or_default()
}

/// What the detail pane shows for `v` (a `kind`), with its `events`.
pub fn details(kind: &KindInfo, v: &Value, events: &[Value], now: DateTime<Utc>) -> Details {
    let mut facts = Vec::new();
    if let Some(ns) = s(v, &["metadata", "namespace"]) {
        facts.push(fact("Namespace", ns));
    }
    if let Some(created) = s(v, &["metadata", "creationTimestamp"]) {
        let age = Cell::age(Some(created), now).text;
        facts.push(fact("Created", format!("{age} ago ({created})")));
    }
    for owner in arr(v, &["metadata", "ownerReferences"]) {
        facts.push(fact(
            "Owned by",
            format!(
                "{} {}",
                s(owner, &["kind"]).unwrap_or(""),
                s(owner, &["name"]).unwrap_or("")
            ),
        ));
    }
    let mut containers = Vec::new();
    match kind.kind {
        "Pod" => {
            let (status, tone) = pod_status(v);
            facts.insert(
                0,
                Fact {
                    tone,
                    ..fact("Status", status)
                },
            );
            for (label, path) in [
                ("Node", &["spec", "nodeName"][..]),
                ("Pod IP", &["status", "podIP"][..]),
                ("QoS", &["status", "qosClass"][..]),
                ("Service account", &["spec", "serviceAccountName"][..]),
            ] {
                if let Some(x) = s(v, path) {
                    facts.push(fact(label, x));
                }
            }
            containers = pod_containers(v);
        }
        "Deployment" | "StatefulSet" | "ReplicaSet" | "DaemonSet" => {
            let desired = if kind.kind == "DaemonSet" {
                i(v, &["status", "desiredNumberScheduled"])
            } else {
                i(v, &["spec", "replicas"])
            };
            let ready = if kind.kind == "DaemonSet" {
                i(v, &["status", "numberReady"])
            } else {
                i(v, &["status", "readyReplicas"])
            };
            let cell = ready_cell(ready, desired);
            facts.insert(
                0,
                Fact {
                    tone: cell.tone,
                    ..fact("Ready", format!("{} pods", cell.text))
                },
            );
            if let Some(strategy) = s(v, &["spec", "strategy", "type"])
                .or_else(|| s(v, &["spec", "updateStrategy", "type"]))
            {
                facts.push(fact("Update strategy", strategy));
            }
            if let Some(sel) = v
                .pointer("/spec/selector/matchLabels")
                .and_then(Value::as_object)
            {
                let sel = sel
                    .iter()
                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join(", ");
                facts.push(fact("Selector", sel));
            }
            containers = template_containers(v);
        }
        "Service" => {
            facts.insert(
                0,
                fact("Type", s(v, &["spec", "type"]).unwrap_or("ClusterIP")),
            );
            if let Some(ip) = s(v, &["spec", "clusterIP"]) {
                facts.push(fact("Cluster IP", ip));
            }
            for p in arr(v, &["spec", "ports"]) {
                let target = p
                    .get("targetPort")
                    .map(|t| t.as_str().map(str::to_string).unwrap_or(t.to_string()))
                    .unwrap_or_default();
                facts.push(fact(
                    "Port",
                    format!(
                        "{}{} → {target} ({})",
                        s(p, &["name"])
                            .map(|n| format!("{n}: "))
                            .unwrap_or_default(),
                        i(p, &["port"]),
                        s(p, &["protocol"]).unwrap_or("TCP")
                    ),
                ));
            }
            if let Some(sel) = v.pointer("/spec/selector").and_then(Value::as_object) {
                let sel = sel
                    .iter()
                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join(", ");
                facts.push(fact("Selector", sel));
            }
        }
        "Node" => {
            let ready = node_ready(v);
            facts.insert(
                0,
                Fact {
                    tone: if ready { Tone::Good } else { Tone::Bad },
                    ..fact("Status", if ready { "Ready" } else { "NotReady" })
                },
            );
            for (label, path) in [
                ("Kubelet", &["status", "nodeInfo", "kubeletVersion"][..]),
                ("OS", &["status", "nodeInfo", "osImage"][..]),
                (
                    "Runtime",
                    &["status", "nodeInfo", "containerRuntimeVersion"][..],
                ),
                ("CPU", &["status", "capacity", "cpu"][..]),
                ("Memory", &["status", "capacity", "memory"][..]),
                ("Pods", &["status", "capacity", "pods"][..]),
            ] {
                if let Some(x) = s(v, path) {
                    facts.push(fact(label, x));
                }
            }
            for a in arr(v, &["status", "addresses"]) {
                facts.push(fact(
                    s(a, &["type"]).unwrap_or("Address"),
                    s(a, &["address"]).unwrap_or(""),
                ));
            }
        }
        "CronJob" => {
            facts.insert(
                0,
                fact("Schedule", s(v, &["spec", "schedule"]).unwrap_or("")),
            );
            if let Some(last) = s(v, &["status", "lastScheduleTime"]) {
                facts.push(fact(
                    "Last run",
                    format!("{} ago", Cell::age(Some(last), now).text),
                ));
            }
        }
        "Job" => containers = template_containers(v),
        "PersistentVolumeClaim" | "PersistentVolume" => {
            let phase = s(v, &["status", "phase"]).unwrap_or("");
            facts.insert(
                0,
                Fact {
                    tone: phase_tone(phase),
                    ..fact("Status", phase)
                },
            );
            for (label, path) in [
                ("Volume", &["spec", "volumeName"][..]),
                ("Capacity", &["status", "capacity", "storage"][..]),
                ("Capacity", &["spec", "capacity", "storage"][..]),
                (
                    "Requested",
                    &["spec", "resources", "requests", "storage"][..],
                ),
                ("Storage class", &["spec", "storageClassName"][..]),
                (
                    "Reclaim policy",
                    &["spec", "persistentVolumeReclaimPolicy"][..],
                ),
                ("Volume mode", &["spec", "volumeMode"][..]),
            ] {
                if let Some(x) = s(v, path) {
                    facts.push(fact(label, x));
                }
            }
            let modes = access_modes(arr(v, &["spec", "accessModes"]));
            if !modes.is_empty() {
                facts.push(fact("Access", modes));
            }
            if let (Some(ns), Some(n)) = (
                s(v, &["spec", "claimRef", "namespace"]),
                s(v, &["spec", "claimRef", "name"]),
            ) {
                facts.push(fact("Claimed by", format!("{ns}/{n}")));
            }
        }
        "HorizontalPodAutoscaler" => {
            facts.insert(
                0,
                fact(
                    "Scales",
                    format!(
                        "{} {}",
                        s(v, &["spec", "scaleTargetRef", "kind"]).unwrap_or(""),
                        s(v, &["spec", "scaleTargetRef", "name"]).unwrap_or("")
                    ),
                ),
            );
            facts.push(fact(
                "Replicas",
                format!(
                    "{} now, {} wanted ({}–{})",
                    i(v, &["status", "currentReplicas"]),
                    i(v, &["status", "desiredReplicas"]),
                    v.pointer("/spec/minReplicas")
                        .and_then(Value::as_i64)
                        .unwrap_or(1),
                    i(v, &["spec", "maxReplicas"])
                ),
            ));
            facts.push(fact("Metrics", hpa_metrics(v)));
        }
        "RoleBinding" | "ClusterRoleBinding" => {
            facts.insert(
                0,
                fact(
                    "Grants",
                    format!(
                        "{} {}",
                        s(v, &["roleRef", "kind"]).unwrap_or(""),
                        s(v, &["roleRef", "name"]).unwrap_or("")
                    ),
                ),
            );
            for x in arr(v, &["subjects"]) {
                let who = match s(x, &["namespace"]) {
                    Some(ns) => format!("{ns}/{}", s(x, &["name"]).unwrap_or("")),
                    None => s(x, &["name"]).unwrap_or("").to_string(),
                };
                facts.push(fact(s(x, &["kind"]).unwrap_or("Subject"), who));
            }
        }
        "Role" | "ClusterRole" => {
            for r in arr(v, &["rules"]) {
                let list = |key: &str| {
                    arr(r, &[key])
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let what = [list("resources"), list("nonResourceURLs")]
                    .into_iter()
                    .filter(|x| !x.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ");
                facts.push(fact("Can", format!("{} {what}", list("verbs"))));
            }
        }
        "Endpoints" => {
            for subset in arr(v, &["subsets"]) {
                for a in arr(subset, &["addresses"]) {
                    let target = match (s(a, &["targetRef", "kind"]), s(a, &["targetRef", "name"]))
                    {
                        (Some(k), Some(n)) => format!(" ({} {n})", k.to_lowercase()),
                        _ => String::new(),
                    };
                    facts.push(fact(
                        "Ready",
                        format!("{}{target}", s(a, &["ip"]).unwrap_or("")),
                    ));
                }
                for a in arr(subset, &["notReadyAddresses"]) {
                    facts.push(Fact {
                        tone: Tone::Warn,
                        ..fact("Not ready", s(a, &["ip"]).unwrap_or(""))
                    });
                }
            }
        }
        _ => {}
    }
    let conditions = arr(v, &["status", "conditions"])
        .iter()
        .map(|c| {
            let ok = s(c, &["status"]) == Some("True");
            let detail = [s(c, &["reason"]), s(c, &["message"])]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(": ");
            Condition {
                kind: s(c, &["type"]).unwrap_or("").into(),
                ok,
                detail,
            }
        })
        .collect();
    let secret = kind.kind == "Secret";
    let mut entries = Vec::new();
    for field in ["data", "binaryData"] {
        if let Some(map) = v.get(field).and_then(Value::as_object) {
            for (k, val) in map {
                let raw = val.as_str().unwrap_or("");
                let value = if secret || field == "binaryData" {
                    decode(raw)
                } else {
                    raw.to_string()
                };
                entries.push(Entry {
                    key: k.clone(),
                    value,
                    secret,
                });
            }
        }
    }
    let mut events: Vec<(i64, EventLine)> = events
        .iter()
        .map(|e| {
            let last = s(e, &["lastTimestamp"])
                .or_else(|| s(e, &["eventTime"]))
                .or_else(|| s(e, &["metadata", "creationTimestamp"]));
            let when = last
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp())
                .unwrap_or(0);
            (
                when,
                EventLine {
                    warning: s(e, &["type"]) == Some("Warning"),
                    reason: s(e, &["reason"]).unwrap_or("").into(),
                    message: s(e, &["message"]).unwrap_or("").trim().into(),
                    count: i(e, &["count"]).max(1),
                    age: Cell::age(last, now).text,
                },
            )
        })
        .collect();
    events.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
    let (yaml, yaml_revealed) = if secret {
        let mut masked = v.clone();
        if let Some(map) = masked.get_mut("data").and_then(Value::as_object_mut) {
            for val in map.values_mut() {
                *val = Value::String("••••••".into());
            }
        }
        if let Some(meta) = masked.get_mut("metadata").and_then(Value::as_object_mut) {
            // (kubectl apply keeps the whole secret here too.)
            if let Some(ann) = meta.get_mut("annotations").and_then(Value::as_object_mut) {
                ann.remove("kubectl.kubernetes.io/last-applied-configuration");
            }
        }
        (yaml_of(&masked), Some(yaml_of(v)))
    } else {
        (yaml_of(v), None)
    };
    Details {
        facts,
        labels: labels_of(v),
        annotations: annotations_of(v),
        containers,
        conditions,
        entries,
        events: events.into_iter().map(|(_, e)| e).collect(),
        yaml,
        yaml_revealed,
    }
}

/// Base64 to text (or a note that it is binary).
fn decode(raw: &str) -> String {
    use base64::Engine as _;
    match base64::engine::general_purpose::STANDARD.decode(raw.trim()) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(e) => format!("({} bytes of binary data)", e.as_bytes().len()),
        },
        Err(_) => raw.to_string(),
    }
}

fn container_ports(c: &Value) -> String {
    arr(c, &["ports"])
        .iter()
        .map(|p| {
            format!(
                "{}/{}",
                i(p, &["containerPort"]),
                s(p, &["protocol"]).unwrap_or("TCP")
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn pod_containers(v: &Value) -> Vec<Container> {
    let statuses = arr(v, &["status", "containerStatuses"]);
    arr(v, &["spec", "containers"])
        .iter()
        .map(|c| {
            let name = s(c, &["name"]).unwrap_or("").to_string();
            let status = statuses.iter().find(|st| s(st, &["name"]) == Some(&name));
            let (state, tone) = match status.and_then(|st| st.get("state")) {
                Some(state) if state.get("running").is_some() => {
                    let ready = status
                        .and_then(|st| st.get("ready"))
                        .and_then(Value::as_bool)
                        == Some(true);
                    if ready {
                        ("Running".to_string(), Tone::Good)
                    } else {
                        ("Running, not ready".to_string(), Tone::Warn)
                    }
                }
                Some(state) => {
                    if let Some(r) = s(state, &["waiting", "reason"]) {
                        (format!("Waiting: {r}"), Tone::Bad)
                    } else if let Some(r) = s(state, &["terminated", "reason"]) {
                        let tone = if r == "Completed" {
                            Tone::Muted
                        } else {
                            Tone::Bad
                        };
                        (format!("Terminated: {r}"), tone)
                    } else {
                        ("Unknown".to_string(), Tone::Muted)
                    }
                }
                None => ("Not started".to_string(), Tone::Muted),
            };
            Container {
                image: s(c, &["image"]).unwrap_or("").into(),
                state,
                tone,
                restarts: status.map(|st| i(st, &["restartCount"])).unwrap_or(0),
                ports: container_ports(c),
                name,
            }
        })
        .collect()
}

fn template_containers(v: &Value) -> Vec<Container> {
    let path = if v.pointer("/spec/jobTemplate").is_some() {
        "/spec/jobTemplate/spec/template/spec/containers"
    } else {
        "/spec/template/spec/containers"
    };
    v.pointer(path)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .map(|c| Container {
            name: s(c, &["name"]).unwrap_or("").into(),
            image: s(c, &["image"]).unwrap_or("").into(),
            state: String::new(),
            tone: Tone::Plain,
            restarts: 0,
            ports: container_ports(c),
        })
        .collect()
}

/// Read one resource and the events about it.
pub async fn read(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
) -> Result<Details, String> {
    if kind.is_helm() {
        return super::helm::read(client, namespace, name).await;
    }
    let ns = if namespace.is_empty() { "*" } else { namespace };
    let object = kind
        .api(client.clone(), ns)
        .get(name)
        .await
        .map_err(|e| super::error::AppError::from(e).to_string())?;
    let value = serde_json::to_value(object).map_err(|e| e.to_string())?;
    // Events are best-effort: not being allowed to read them is fine.
    let selector = format!(
        "involvedObject.name={name},involvedObject.kind={}",
        kind.kind
    );
    let params = ListParams::default().fields(&selector);
    let events_api: Api<Event> = if kind.namespaced && !namespace.is_empty() {
        Api::namespaced(client, namespace)
    } else {
        Api::all(client)
    };
    let events: Vec<Value> = match events_api.list(&params).await {
        Ok(list) => list
            .items
            .into_iter()
            .filter_map(|e| serde_json::to_value(e).ok())
            .collect(),
        Err(_) => Vec::new(),
    };
    Ok(details(&kind, &value, &events, Utc::now()))
}

// ---------- custom resources ----------

/// How a custom resource's column reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnKind {
    Text,
    Number,
    Date,
}

/// A column a CustomResourceDefinition asks for (`additionalPrinterColumns`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrinterColumn {
    pub name: &'static str,
    pub path: &'static str,
    pub kind: ColumnKind,
}

/// The same text, kept for the life of the app (each distinct text once:
/// a custom kind's names live in `KindInfo`'s `&'static str`s).
fn intern(text: &str) -> &'static str {
    static SEEN: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = seen.iter().find(|s| **s == text) {
        return found;
    }
    let kept: &'static str = Box::leak(text.to_string().into_boxed_str());
    seen.push(kept);
    kept
}

/// [`intern`] for a kind's columns.
fn intern_columns(columns: Vec<PrinterColumn>) -> &'static [PrinterColumn] {
    static SEEN: std::sync::Mutex<Vec<&'static [PrinterColumn]>> =
        std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = seen.iter().find(|s| **s == columns.as_slice()) {
        return found;
    }
    let kept: &'static [PrinterColumn] = Box::leak(columns.into_boxed_slice());
    seen.push(kept);
    kept
}

/// A custom kind from its CustomResourceDefinition (and the columns
/// of its table). None for one that serves no version.
pub fn custom_kind(crd: &Value) -> Option<KindInfo> {
    let group = crd.pointer("/spec/group")?.as_str()?;
    let versions = crd.pointer("/spec/versions")?.as_array()?;
    let served: Vec<&Value> = versions
        .iter()
        .filter(|v| v.get("served").and_then(Value::as_bool) != Some(false))
        .collect();
    let version = served
        .iter()
        .find(|v| v.get("storage").and_then(Value::as_bool) == Some(true))
        .or(served.first())?;
    let kind = crd.pointer("/spec/names/kind")?.as_str()?;
    let plural = crd.pointer("/spec/names/plural")?.as_str()?;
    let namespaced = crd.pointer("/spec/scope").and_then(Value::as_str) == Some("Namespaced");
    // "HelmChartConfigs" (the kind's own capitals), else "Policies".
    let label = match plural.strip_prefix(kind.to_lowercase().as_str()) {
        Some(tail) => format!("{kind}{tail}"),
        None => {
            let mut label = plural.to_string();
            if let Some(first) = label.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            label
        }
    };
    let columns: Vec<PrinterColumn> = version
        .get("additionalPrinterColumns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c.get("name")?.as_str()?;
            let path = c.get("jsonPath")?.as_str()?;
            // (Age is always the last column.)
            if name.eq_ignore_ascii_case("age") || path == ".metadata.creationTimestamp" {
                return None;
            }
            let kind = match c.get("type").and_then(Value::as_str) {
                Some("integer" | "number") => ColumnKind::Number,
                Some("date") => ColumnKind::Date,
                _ => ColumnKind::Text,
            };
            Some(PrinterColumn {
                name: intern(name),
                path: intern(path),
                kind,
            })
        })
        .take(6)
        .collect();
    Some(KindInfo {
        label: intern(&label),
        group: intern(group),
        version: intern(version.get("name")?.as_str()?),
        kind: intern(kind),
        plural: intern(plural),
        namespaced,
        section: Section::Custom,
        columns: intern_columns(columns),
    })
}

/// The kinds the cluster's CustomResourceDefinitions add, by label.
pub async fn custom_kinds(client: Client) -> Result<Vec<KindInfo>, String> {
    let crds = KindInfo {
        label: "",
        group: "apiextensions.k8s.io",
        version: "v1",
        kind: "CustomResourceDefinition",
        plural: "customresourcedefinitions",
        namespaced: false,
        section: Section::Custom,
        columns: &[],
    };
    let list = crds
        .api(client, "*")
        .list(&ListParams::default())
        .await
        .map_err(|e| super::error::AppError::from(e).to_string())?;
    let mut kinds: Vec<KindInfo> = list
        .items
        .into_iter()
        .filter_map(|o| serde_json::to_value(o).ok())
        .filter_map(|v| custom_kind(&v))
        .collect();
    kinds.sort_by_key(|k| k.label.to_lowercase());
    Ok(kinds)
}

/// What a printer column's JSONPath finds: `.a.b`, `.a[0]`, `.a[*].b` and
/// `.a[?(@.type=="Ready")].status`.
pub fn json_path<'a>(v: &'a Value, path: &str) -> Vec<&'a Value> {
    let mut current = vec![v];
    let mut rest = path.trim().trim_start_matches('$');
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            let key = &r[..end];
            current = current.into_iter().filter_map(|x| x.get(key)).collect();
            rest = &r[end..];
        } else if let Some(r) = rest.strip_prefix('[') {
            let Some(end) = r.find(']') else { break };
            let inside = &r[..end];
            rest = &r[end + 1..];
            let items = current.into_iter().filter_map(Value::as_array).flatten();
            current = if inside == "*" {
                items.collect()
            } else if let Ok(n) = inside.parse::<usize>() {
                items.skip(n).take(1).collect()
            } else if let Some(cond) = inside
                .strip_prefix("?(@.")
                .and_then(|c| c.strip_suffix(')'))
            {
                let (field, want) = cond.split_once("==").unwrap_or((cond, ""));
                let want = want.trim().trim_matches(['"', '\'']);
                items
                    .filter(|x| x.get(field.trim()).map(value_text).as_deref() == Some(want))
                    .collect()
            } else {
                Vec::new()
            };
        } else {
            break;
        }
    }
    current
}

// ---------- CPU and memory ----------

/// CPU in millicores: `250m`, `1`, `1.5`, `123456789n`, `12u`.
pub fn parse_cpu(q: &str) -> Option<f64> {
    let q = q.trim();
    let (num, scale) = match q.char_indices().last()? {
        (i, 'n') => (&q[..i], 1e-6),
        (i, 'u') => (&q[..i], 1e-3),
        (i, 'm') => (&q[..i], 1.),
        _ => (q, 1000.),
    };
    num.parse::<f64>().ok().map(|n| n * scale)
}

/// Memory (or storage) in bytes: `128974848`, `129e6`, `123Mi`, `1G`.
pub fn parse_memory(q: &str) -> Option<f64> {
    let q = q.trim();
    const UNITS: [(&str, f64); 12] = [
        ("Ki", 1024.),
        ("Mi", 1048576.),
        ("Gi", 1073741824.),
        ("Ti", 1099511627776.),
        ("Pi", 1125899906842624.),
        ("Ei", 1152921504606846976.),
        ("k", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
        ("P", 1e15),
        ("E", 1e18),
    ];
    for (unit, scale) in UNITS {
        if let Some(num) = q.strip_suffix(unit) {
            return num.parse::<f64>().ok().map(|n| n * scale);
        }
    }
    if let Some(num) = q.strip_suffix('m') {
        return num.parse::<f64>().ok().map(|n| n / 1000.);
    }
    q.parse::<f64>().ok()
}

/// `250m` / `1.25` cores.
pub fn cpu_text(milli: f64) -> String {
    if milli < 1000. {
        format!("{}m", milli.round() as i64)
    } else {
        format!("{:.2}", milli / 1000.)
    }
}

/// `512Mi` / `1.2Gi`.
pub fn memory_text(bytes: f64) -> String {
    const MI: f64 = 1048576.;
    if bytes >= 1024. * MI {
        format!("{:.1}Gi", bytes / (1024. * MI))
    } else {
        format!("{}Mi", (bytes / MI).round() as i64)
    }
}

/// What a pod or node uses now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub cpu: f64,
    pub memory: f64,
}

/// Usage by (namespace, name) from metrics-server (None: it isn't there).
pub async fn usage(
    client: Client,
    kind: &str,
    namespace: &str,
) -> Option<std::collections::HashMap<(String, String), Usage>> {
    let (k, plural, namespaced) = match kind {
        "Pod" => ("PodMetrics", "pods", true),
        "Node" => ("NodeMetrics", "nodes", false),
        _ => return None,
    };
    let metrics = KindInfo {
        label: "",
        group: "metrics.k8s.io",
        version: "v1beta1",
        kind: k,
        plural,
        namespaced,
        section: Section::Cluster,
        columns: &[],
    };
    let list = metrics
        .api(client, namespace)
        .list(&ListParams::default())
        .await
        .ok()?;
    let mut out = std::collections::HashMap::new();
    for item in list.items {
        let v = serde_json::to_value(item).ok()?;
        let key = (
            s(&v, &["metadata", "namespace"]).unwrap_or("").to_string(),
            s(&v, &["metadata", "name"]).unwrap_or("").to_string(),
        );
        let mut u = Usage::default();
        let mut add = |usage: &Value| {
            u.cpu += usage
                .get("cpu")
                .and_then(Value::as_str)
                .and_then(parse_cpu)
                .unwrap_or(0.);
            u.memory += usage
                .get("memory")
                .and_then(Value::as_str)
                .and_then(parse_memory)
                .unwrap_or(0.);
        };
        match v.get("containers").and_then(Value::as_array) {
            Some(containers) => containers
                .iter()
                .filter_map(|c| c.get("usage"))
                .for_each(&mut add),
            None => {
                if let Some(usage) = v.get("usage") {
                    add(usage)
                }
            }
        }
        out.insert(key, u);
    }
    Some(out)
}

/// Add CPU and Memory columns from `usage` (nodes: with the share of what
/// they can give).
pub fn add_usage(
    table: &mut Table,
    kind: &str,
    items: &[Value],
    usage: &std::collections::HashMap<(String, String), Usage>,
) {
    let allocatable = |name: &str| {
        items
            .iter()
            .find(|v| s(v, &["metadata", "name"]) == Some(name))
            .map(|v| {
                (
                    s(v, &["status", "allocatable", "cpu"])
                        .and_then(parse_cpu)
                        .unwrap_or(0.),
                    s(v, &["status", "allocatable", "memory"])
                        .and_then(parse_memory)
                        .unwrap_or(0.),
                )
            })
            .unwrap_or((0., 0.))
    };
    // Before Age (and Node, for pods).
    let at = table
        .headers
        .iter()
        .position(|h| *h == "Age")
        .unwrap_or(table.headers.len());
    table.headers.insert(at, "Memory");
    table.headers.insert(at, "CPU");
    for row in &mut table.rows {
        let u = usage
            .get(&(row.namespace.clone(), row.name.clone()))
            .copied();
        let (cpu, mem) = match u {
            None => (
                Cell::text("").tone(Tone::Muted),
                Cell::text("").tone(Tone::Muted),
            ),
            Some(u) if kind == "Node" => {
                let (ac, am) = allocatable(&row.name);
                let share = |used: f64, of: f64, text: String| {
                    let pct = if of > 0. { used / of * 100. } else { 0. };
                    Cell {
                        text: format!("{text} ({pct:.0}%)"),
                        tone: if pct >= 90. {
                            Tone::Bad
                        } else if pct >= 75. {
                            Tone::Warn
                        } else {
                            Tone::Plain
                        },
                        key: Key::Num(pct),
                    }
                };
                (
                    share(u.cpu, ac, cpu_text(u.cpu)),
                    share(u.memory, am, memory_text(u.memory)),
                )
            }
            Some(u) => (
                Cell {
                    text: cpu_text(u.cpu),
                    tone: Tone::Plain,
                    key: Key::Num(u.cpu),
                },
                Cell {
                    text: memory_text(u.memory),
                    tone: Tone::Plain,
                    key: Key::Num(u.memory),
                },
            ),
        };
        // (Headers and cells line up, a namespace column included.)
        let at = at.min(row.cells.len());
        row.cells.insert(at, mem);
        row.cells.insert(at, cpu);
    }
}

// ---------- the overview ----------

/// A node in the overview.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeLine {
    pub name: String,
    pub ready: bool,
    pub cordoned: bool,
    pub cpu: f64,
    pub memory: f64,
    pub pods: usize,
    pub max_pods: usize,
    pub used: Option<Usage>,
}

/// A pod that keeps restarting.
#[derive(Clone, Debug, PartialEq)]
pub struct Restarting {
    pub namespace: String,
    pub name: String,
    pub restarts: i64,
    /// Why it last stopped (`OOMKilled`, `Error`), or its waiting reason.
    pub reason: String,
}

/// A warning event in the overview.
#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    pub object: String,
    pub reason: String,
    pub message: String,
    pub count: i64,
    pub age: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    pub nodes: Vec<NodeLine>,
    pub running: usize,
    pub pending: usize,
    pub failing: usize,
    pub succeeded: usize,
    pub restarting: Vec<Restarting>,
    pub warnings: Vec<Warning>,
    /// metrics-server answered.
    pub metrics: bool,
}

/// The overview from the cluster's nodes, the pods and warning events (of
/// the namespace looked at), and node usage when there is some.
pub fn summarize(
    nodes: &[Value],
    pods: &[Value],
    events: &[Value],
    node_usage: Option<&std::collections::HashMap<(String, String), Usage>>,
    now: DateTime<Utc>,
) -> Overview {
    let mut o = Overview {
        metrics: node_usage.is_some(),
        ..Default::default()
    };
    for n in nodes {
        let name = s(n, &["metadata", "name"]).unwrap_or("").to_string();
        o.nodes.push(NodeLine {
            ready: node_ready(n),
            cordoned: n.pointer("/spec/unschedulable").and_then(Value::as_bool) == Some(true),
            cpu: s(n, &["status", "allocatable", "cpu"])
                .and_then(parse_cpu)
                .unwrap_or(0.),
            memory: s(n, &["status", "allocatable", "memory"])
                .and_then(parse_memory)
                .unwrap_or(0.),
            pods: 0,
            max_pods: s(n, &["status", "allocatable", "pods"])
                .and_then(|p| p.parse().ok())
                .unwrap_or(0),
            used: node_usage.and_then(|u| u.get(&(String::new(), name.clone())).copied()),
            name,
        });
    }
    for p in pods {
        if let Some(node) = s(p, &["spec", "nodeName"])
            && let Some(line) = o.nodes.iter_mut().find(|n| n.name == node)
        {
            line.pods += 1;
        }
        let (_, tone) = pod_status(p);
        match (s(p, &["status", "phase"]).unwrap_or(""), tone) {
            ("Succeeded", _) => o.succeeded += 1,
            (_, Tone::Bad) => o.failing += 1,
            ("Pending", _) | (_, Tone::Warn) => o.pending += 1,
            _ => o.running += 1,
        }
        let statuses = arr(p, &["status", "containerStatuses"]);
        let restarts: i64 = statuses.iter().map(|c| i(c, &["restartCount"])).sum();
        if restarts >= 3 {
            let reason = statuses
                .iter()
                .find_map(|c| {
                    s(c, &["state", "waiting", "reason"])
                        .or_else(|| s(c, &["lastState", "terminated", "reason"]))
                })
                .unwrap_or("")
                .to_string();
            o.restarting.push(Restarting {
                namespace: s(p, &["metadata", "namespace"]).unwrap_or("").into(),
                name: s(p, &["metadata", "name"]).unwrap_or("").into(),
                restarts,
                reason,
            });
        }
    }
    o.restarting.sort_by_key(|r| std::cmp::Reverse(r.restarts));
    o.restarting.truncate(10);
    let mut warnings: Vec<(i64, Warning)> = events
        .iter()
        .filter(|e| s(e, &["type"]) == Some("Warning"))
        .map(|e| {
            let last = s(e, &["lastTimestamp"])
                .or_else(|| s(e, &["eventTime"]))
                .or_else(|| s(e, &["metadata", "creationTimestamp"]));
            let when = last
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp())
                .unwrap_or(0);
            (
                when,
                Warning {
                    object: format!(
                        "{}/{}",
                        s(e, &["involvedObject", "kind"])
                            .unwrap_or("")
                            .to_lowercase(),
                        s(e, &["involvedObject", "name"]).unwrap_or("")
                    ),
                    reason: s(e, &["reason"]).unwrap_or("").into(),
                    message: s(e, &["message"]).unwrap_or("").trim().replace('\n', " "),
                    count: i(e, &["count"]).max(1),
                    age: Cell::age(last, now).text,
                },
            )
        })
        .collect();
    warnings.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
    o.warnings = warnings.into_iter().take(15).map(|(_, w)| w).collect();
    o
}

/// Read the overview of `namespace` ("*": all).
pub async fn overview(client: Client, namespace: &str) -> Result<Overview, String> {
    let kind = |k: &str| {
        KINDS
            .iter()
            .copied()
            .find(|x| x.kind == k)
            .expect("built in")
    };
    let values = |list: kube::core::ObjectList<DynamicObject>| -> Vec<Value> {
        list.items
            .into_iter()
            .filter_map(|o| serde_json::to_value(o).ok())
            .collect()
    };
    let err = |e: kube::Error| super::error::AppError::from(e).to_string();
    let lp = ListParams::default();
    let warnings = ListParams::default().fields("type=Warning");
    let (node_api, pod_api, event_api) = (
        kind("Node").api(client.clone(), "*"),
        kind("Pod").api(client.clone(), namespace),
        kind("Event").api(client.clone(), namespace),
    );
    let (nodes, pods, events, usage) = futures::join!(
        node_api.list(&lp),
        pod_api.list(&lp),
        event_api.list(&warnings),
        usage(client.clone(), "Node", "*"),
    );
    // Not being allowed to list nodes (or events) leaves them out.
    let nodes = nodes.map(values).unwrap_or_default();
    let pods = values(pods.map_err(err)?);
    let events = events.map(values).unwrap_or_default();
    Ok(summarize(
        &nodes,
        &pods,
        &events,
        usage.as_ref(),
        Utc::now(),
    ))
}

#[cfg(test)]
pub fn kind_named(kind: &str) -> Option<KindInfo> {
    KINDS.iter().copied().find(|k| k.kind == kind)
}

#[cfg(test)]
mod tests {
    use super::{
        KINDS, Key, Tone, age_text, details, kind_named, matches, pod_status, sort, table,
    };
    use chrono::{DateTime, Utc};
    use serde_json::json;

    #[test]
    fn reads_quantities_and_paths() {
        use super::{cpu_text, json_path, memory_text, parse_cpu, parse_memory};
        assert_eq!(parse_cpu("250m"), Some(250.));
        assert_eq!(parse_cpu("2"), Some(2000.));
        assert_eq!(parse_cpu("1.5"), Some(1500.));
        assert_eq!(parse_cpu("123456789n"), Some(123.456789));
        assert_eq!(parse_memory("128Mi"), Some(134217728.));
        assert_eq!(parse_memory("1G"), Some(1e9));
        assert_eq!(parse_memory("1024"), Some(1024.));
        assert_eq!(parse_memory("16312860Ki"), Some(16312860. * 1024.));
        assert_eq!(cpu_text(250.), "250m");
        assert_eq!(cpu_text(1500.), "1.50");
        assert_eq!(memory_text(134217728.), "128Mi");
        assert_eq!(memory_text(3. * 1073741824.), "3.0Gi");

        let v = json!({"status": {"conditions": [
            {"type": "Ready", "status": "True"}, {"type": "Synced", "status": "False"}
        ], "n": 3, "list": [{"a": 1}, {"a": 2}]}});
        let texts = |p: &str| {
            json_path(&v, p)
                .into_iter()
                .map(super::value_text)
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(".status.n"), ["3"]);
        assert_eq!(
            texts(r#".status.conditions[?(@.type=="Ready")].status"#),
            ["True"]
        );
        assert_eq!(texts(".status.conditions[1].type"), ["Synced"]);
        assert_eq!(texts(".status.list[*].a"), ["1", "2"]);
        assert!(texts(".nothing.here").is_empty());
    }

    #[test]
    fn finds_custom_kinds_and_their_columns() {
        let crd = json!({"spec": {
        "group": "example.com", "scope": "Namespaced",
        "names": {"kind": "Widget", "plural": "widgets"},
        "versions": [
            {"name": "v1alpha1", "served": true, "storage": false},
            {"name": "v1", "served": true, "storage": true, "additionalPrinterColumns": [
                {"name": "Size", "type": "integer", "jsonPath": ".spec.size"},
                {"name": "Ready", "type": "string", "jsonPath": ".status.conditions[?(@.type==\"Ready\")].status"},
                {"name": "Age", "type": "date", "jsonPath": ".metadata.creationTimestamp"}
            ]}
        ]}});
        let mut policy = crd.clone();
        policy["spec"]["names"] = json!({"kind": "Policy", "plural": "policies"});
        assert_eq!(super::custom_kind(&policy).unwrap().label, "Policies");
        policy["spec"]["names"] =
            json!({"kind": "ETCDSnapshotFile", "plural": "etcdsnapshotfiles"});
        assert_eq!(
            super::custom_kind(&policy).unwrap().label,
            "ETCDSnapshotFiles"
        );
        let kind = super::custom_kind(&crd).unwrap();
        assert_eq!(
            (kind.label, kind.version, kind.plural, kind.namespaced),
            ("Widgets", "v1", "widgets", true)
        );
        let w = json!({"metadata": {"name": "a", "namespace": "x", "creationTimestamp": "2026-12-09T11:00:00Z"},
            "spec": {"size": 4}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}});
        let t = table(&kind, &[w], false, now());
        assert_eq!(t.headers, ["Size", "Ready", "Age"]);
        let texts: Vec<&str> = t.rows[0].cells.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["4", "True", "60m"]);
        assert_eq!(t.rows[0].cells[1].tone, Tone::Good);

        // Another window's cluster defines it otherwise: this one's table
        // stays as it was.
        let mut other = crd.clone();
        other["spec"]["versions"][1]["additionalPrinterColumns"] = json!([
            {"name": "State", "type": "string", "jsonPath": ".status.state"}
        ]);
        let there = super::custom_kind(&other).unwrap();
        let w = json!({"metadata": {"name": "a"}});
        assert_eq!(
            table(&there, std::slice::from_ref(&w), false, now()).headers,
            ["State", "Age"]
        );
        assert_eq!(
            table(&kind, &[w], false, now()).headers,
            ["Size", "Ready", "Age"]
        );
    }

    #[test]
    fn sums_up_the_cluster() {
        use std::collections::HashMap;
        let node = json!({"metadata": {"name": "n1"}, "spec": {"unschedulable": true},
            "status": {"allocatable": {"cpu": "4", "memory": "8Gi", "pods": "110"},
                       "conditions": [{"type": "Ready", "status": "True"}]}});
        let pod = |name: &str, phase: &str, restarts: i64, waiting: Option<&str>| {
            let mut c = json!({"name": "c", "ready": phase == "Running", "restartCount": restarts,
                "state": {"running": {}}});
            if let Some(w) = waiting {
                c["state"] = json!({"waiting": {"reason": w}});
            }
            json!({"metadata": {"name": name, "namespace": "default"}, "spec": {"nodeName": "n1"},
                "status": {"phase": phase, "containerStatuses": [c]}})
        };
        let pods = [
            pod("ok", "Running", 0, None),
            pod("loop", "Running", 12, Some("CrashLoopBackOff")),
            pod("wait", "Pending", 0, None),
            pod("done", "Succeeded", 0, None),
        ];
        let event = json!({"type": "Warning", "reason": "BackOff", "message": "Back-off\nrestarting",
            "count": 5, "lastTimestamp": "2026-12-09T11:59:00Z",
            "involvedObject": {"kind": "Pod", "name": "loop"}});
        let mut used = HashMap::new();
        used.insert(
            (String::new(), "n1".to_string()),
            super::Usage {
                cpu: 1000.,
                memory: 2147483648.,
            },
        );
        let o = super::summarize(&[node], &pods, &[event], Some(&used), now());
        assert_eq!((o.running, o.pending, o.failing, o.succeeded), (1, 1, 1, 1));
        assert_eq!(o.nodes[0].pods, 4);
        assert!(o.nodes[0].cordoned && o.nodes[0].ready);
        assert_eq!(o.nodes[0].cpu, 4000.);
        assert_eq!(o.restarting.len(), 1);
        assert_eq!(o.restarting[0].reason, "CrashLoopBackOff");
        assert_eq!(o.warnings[0].message, "Back-off restarting");
        assert_eq!(o.warnings[0].object, "pod/loop");
        assert!(o.metrics);
    }

    #[test]
    fn adds_usage_columns() {
        use std::collections::HashMap;
        let pod = json!({"metadata": {"name": "p", "namespace": "default", "creationTimestamp": "2026-12-09T11:00:00Z"},
            "status": {"phase": "Running"}});
        let kind = kind_named("Pod").unwrap();
        let mut t = table(&kind, std::slice::from_ref(&pod), true, now());
        let mut used = HashMap::new();
        used.insert(
            ("default".to_string(), "p".to_string()),
            super::Usage {
                cpu: 5.,
                memory: 10485760.,
            },
        );
        super::add_usage(&mut t, "Pod", &[pod], &used);
        assert_eq!(t.headers.len(), t.rows[0].cells.len());
        let at = t.headers.iter().position(|h| *h == "CPU").unwrap();
        assert_eq!(t.rows[0].cells[at].text, "5m");
        assert_eq!(t.rows[0].cells[at + 1].text, "10Mi");
        assert_eq!(t.headers[at + 2], "Age");

        let node = json!({"metadata": {"name": "n1"}, "status": {"allocatable": {"cpu": "2", "memory": "1Gi"}}});
        let nk = kind_named("Node").unwrap();
        let mut t = table(&nk, std::slice::from_ref(&node), false, now());
        let mut used = HashMap::new();
        used.insert(
            (String::new(), "n1".to_string()),
            super::Usage {
                cpu: 1900.,
                memory: 536870912.,
            },
        );
        super::add_usage(&mut t, "Node", &[node], &used);
        let at = t.headers.iter().position(|h| *h == "CPU").unwrap();
        assert_eq!(t.rows[0].cells[at].text, "1.90 (95%)");
        assert_eq!(t.rows[0].cells[at].tone, Tone::Bad);
        assert_eq!(t.rows[0].cells[at + 1].text, "512Mi (50%)");
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-09T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn pod(name: &str, waiting: Option<&str>, restarts: i64) -> serde_json::Value {
        let state = match waiting {
            Some(r) => json!({"waiting": {"reason": r}}),
            None => json!({"running": {}}),
        };
        json!({
            "metadata": {"name": name, "namespace": "shop", "creationTimestamp": "2026-12-06T12:00:00Z",
                         "labels": {"app": "web"}},
            "spec": {"nodeName": "node-1", "containers": [{"name": "app", "image": "web:1"}]},
            "status": {"phase": "Running", "containerStatuses": [
                {"name": "app", "ready": waiting.is_none(), "restartCount": restarts, "state": state}]}
        })
    }

    #[test]
    fn every_kind_has_a_command_name() {
        for kind in KINDS {
            if kind.scalable() || kind.restartable() {
                assert!(kind.resource().is_some(), "{}", kind.kind);
            }
        }
    }

    #[test]
    fn pods_read_like_kubectl() {
        let kind = kind_named("Pod").unwrap();
        let t = table(
            &kind,
            &[
                pod("web-1", None, 0),
                pod("web-2", Some("CrashLoopBackOff"), 7),
            ],
            false,
            now(),
        );
        assert_eq!(t.headers, ["Ready", "Status", "Restarts", "Age", "Node"]);
        let ok = &t.rows[0];
        assert_eq!(ok.name, "web-1");
        assert_eq!(
            (ok.cells[0].text.as_str(), ok.cells[0].tone),
            ("1/1", Tone::Good)
        );
        assert_eq!(
            (ok.cells[1].text.as_str(), ok.cells[1].tone),
            ("Running", Tone::Good)
        );
        assert_eq!(ok.cells[3].text, "3d");
        let bad = &t.rows[1];
        assert_eq!(
            (bad.cells[1].text.as_str(), bad.cells[1].tone),
            ("CrashLoopBackOff", Tone::Bad)
        );
        assert_eq!(
            (bad.cells[2].text.as_str(), bad.cells[2].tone),
            ("7", Tone::Warn)
        );
        // All namespaces: a namespace column first.
        let all = table(&kind, &[pod("web-1", None, 0)], true, now());
        assert_eq!(all.headers[0], "Namespace");
        assert_eq!(all.rows[0].cells[0].text, "shop");
        let terminating =
            json!({"metadata": {"deletionTimestamp": "x"}, "status": {"phase": "Running"}});
        assert_eq!(pod_status(&terminating).0, "Terminating");
    }

    #[test]
    fn filters_and_sorts() {
        let kind = kind_named("Pod").unwrap();
        let mut rows = table(
            &kind,
            &[pod("b", None, 1), pod("a", None, 5), pod("c", None, 0)],
            false,
            now(),
        )
        .rows;
        assert!(
            matches(&rows[0], "APP=web")
                && matches(&rows[0], "node-1")
                && !matches(&rows[0], "zzz")
        );
        sort(&mut rows, Some(2), false);
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        sort(&mut rows, None, true);
        assert_eq!(rows[0].name, "a");
        assert!(matches!(rows[0].cells[2].key, Key::Num(_)));
        assert_eq!(age_text(90), "90s");
        assert_eq!(age_text(7200), "2h");
        assert_eq!(age_text(86400 * 3), "3d");
    }

    #[test]
    fn deployments_and_nodes_have_their_columns() {
        let deploy = json!({"metadata": {"name": "web", "creationTimestamp": "2026-12-09T11:00:00Z"},
            "spec": {"replicas": 3}, "status": {"readyReplicas": 2, "updatedReplicas": 3, "availableReplicas": 2}});
        let t = table(&kind_named("Deployment").unwrap(), &[deploy], false, now());
        assert_eq!(
            (t.rows[0].cells[0].text.as_str(), t.rows[0].cells[0].tone),
            ("2/3", Tone::Warn)
        );
        assert_eq!(t.rows[0].cells[3].text, "60m");
        let node = json!({"metadata": {"name": "n1", "labels": {"node-role.kubernetes.io/control-plane": ""}},
            "status": {"conditions": [{"type": "Ready", "status": "True"}], "nodeInfo": {"kubeletVersion": "v1.31.2"}}});
        let t = table(&kind_named("Node").unwrap(), &[node], false, now());
        assert_eq!(t.rows[0].cells[0].text, "Ready");
        assert_eq!(t.rows[0].cells[1].text, "control-plane");
    }

    #[test]
    fn details_summarise_and_hide_secrets() {
        let kind = kind_named("Pod").unwrap();
        let events = [
            json!({"type": "Warning", "reason": "BackOff", "message": "Back-off restarting",
            "count": 4, "lastTimestamp": "2026-12-09T11:59:00Z"}),
        ];
        let d = details(
            &kind,
            &pod("web-2", Some("CrashLoopBackOff"), 7),
            &events,
            now(),
        );
        assert_eq!(d.facts[0].value, "CrashLoopBackOff");
        assert_eq!(d.containers[0].state, "Waiting: CrashLoopBackOff");
        assert_eq!(d.containers[0].restarts, 7);
        assert!(d.events[0].warning && d.events[0].age == "60s");
        let secret = json!({"kind": "Secret", "metadata": {"name": "db", "managedFields": [{}]},
            "type": "Opaque", "data": {"password": "aHVudGVyMg=="}});
        let d = details(&kind_named("Secret").unwrap(), &secret, &[], now());
        assert_eq!(d.entries[0].value, "hunter2");
        assert!(d.entries[0].secret);
        assert!(!d.yaml.contains("aHVudGVyMg==") && d.yaml.contains("••••••"));
        assert!(!d.yaml.contains("managedFields"));
        assert!(d.yaml_revealed.unwrap().contains("aHVudGVyMg=="));
    }

    /// Against a real (throwaway) cluster, with a kubeconfig's pieces:
    /// THUMBI_TEST_KUBE=<server>, THUMBI_TEST_KUBE_CA / _CERT / _KEY = PEM
    /// files. Lists every kind, reads a pod's details and events, counts.
    #[test]
    fn reads_a_real_cluster() {
        let Ok(server) = std::env::var("THUMBI_TEST_KUBE") else {
            return;
        };
        // (As main does: rustls is built with two backends.)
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
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let cluster = crate::kube::connect(record).await.unwrap();
            let client = cluster.client;
            for kind in KINDS {
                let table = super::list(client.clone(), kind, "*", "").await;
                assert!(table.is_ok(), "{}: {table:?}", kind.label);
                let n = super::count(client.clone(), kind, "*").await.unwrap();
                assert_eq!(n, table.unwrap().rows.len(), "{}", kind.label);
            }
            // Custom kinds (the test sets up a Widget CRD with columns).
            let custom = super::custom_kinds(client.clone()).await.unwrap();
            if let Some(widgets) = custom.iter().find(|k| k.kind == "Widget") {
                let t = super::list(client.clone(), *widgets, "*", "").await.unwrap();
                println!("widgets: {:?} {:?}", t.headers, t.rows.iter().map(|r| r.cells.iter().map(|c| c.text.clone()).collect::<Vec<_>>()).collect::<Vec<_>>());
                assert_eq!(t.headers, ["Namespace", "Size", "Ready", "Age"]);
                assert_eq!(t.rows[0].cells[1].text, "4");
                let d = super::read(client.clone(), *widgets, &t.rows[0].namespace, &t.rows[0].name).await.unwrap();
                assert!(d.yaml.contains("kind: Widget"));
            }
            println!("custom kinds: {:?}", custom.iter().map(|k| k.label).collect::<Vec<_>>());
            // The overview.
            let o = super::overview(client.clone(), "*").await.unwrap();
            println!(
                "overview: {} nodes, {} running, {} pending, {} failing, {} restarting, {} warnings, metrics {}",
                o.nodes.len(), o.running, o.pending, o.failing, o.restarting.len(), o.warnings.len(), o.metrics
            );
            assert!(!o.nodes.is_empty() && o.running > 0);
            // Helm (the test installs a release "site" twice in default).
            let helm = super::list(client.clone(), super::HELM, "*", "").await.unwrap();
            if let Some(row) = helm.rows.iter().find(|r| r.name == "site") {
                let texts: Vec<&str> = row.cells.iter().map(|c| c.text.as_str()).collect();
                println!("helm: {texts:?}");
                let d = super::read(client.clone(), super::HELM, &row.namespace, "site").await.unwrap();
                println!("helm facts: {:?}", d.facts.iter().map(|f| format!("{}: {}", f.label, f.value)).collect::<Vec<_>>());
                assert!(d.yaml.contains("greeting: hello"), "{}", d.yaml);
                assert!(d.facts.iter().any(|f| f.label == "Revision 1"));
            }
            let pod = kind_named("Pod").unwrap();
            let pods = super::list(client.clone(), pod, "kube-system", "")
                .await
                .unwrap();
            assert!(!pods.rows.is_empty(), "k3s runs pods in kube-system");
            let first = &pods.rows[0];
            let d = super::read(client.clone(), pod, &first.namespace, &first.name)
                .await
                .unwrap();
            assert!(!d.containers.is_empty() && d.yaml.contains("kind: Pod"));
            println!(
                "{} · {} containers · {} events · status {}",
                first.name,
                d.containers.len(),
                d.events.len(),
                d.facts[0].value
            );
            // A label selector narrows the list.
            let none = super::list(client.clone(), pod, "*", "thumbi-test=none")
                .await
                .unwrap();
            assert!(none.rows.is_empty());
            let node = kind_named("Node").unwrap();
            let nodes = super::list(client.clone(), node, "*", "").await.unwrap();
            assert_eq!(nodes.rows[0].cells[0].text, "Ready");
        });
    }
}
