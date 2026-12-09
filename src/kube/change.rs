//! Changing what runs: editing a resource's YAML (checked by the server
//! first, and shown as a diff), rollouts (status, history, rolling back,
//! pausing), nodes (cordon, drain), and labels and annotations.
//!
//! Nothing here asks the user; the view does that before calling in.

use std::time::Duration;

use chrono::Utc;
use k8s_openapi::api::core::v1::{Node, Pod};
use kube::Client;
use kube::api::{
    Api, ApiResource, DynamicObject, EvictParams, GroupVersionKind, ListParams, Patch, PatchParams,
    PostParams,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use super::browse::{self, KindInfo, Tone};

fn kube_err(e: kube::Error) -> String {
    super::error::AppError::from(e).to_string()
}

fn s<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer).and_then(Value::as_str)
}

fn n(v: &Value, pointer: &str) -> i64 {
    v.pointer(pointer).and_then(Value::as_i64).unwrap_or(0)
}

// ---------- the YAML to edit, and diffs ----------

/// What the editor opens: the object without the server's bookkeeping
/// (managed fields, status). `resourceVersion` stays, so a change made
/// meanwhile by someone else is caught instead of overwritten.
pub fn for_editing(v: &Value) -> String {
    let mut v = v.clone();
    if let Some(obj) = v.as_object_mut() {
        obj.remove("status");
    }
    if let Some(meta) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        meta.remove("managedFields");
    }
    serde_norway::to_string(&v).unwrap_or_default()
}

/// The object as compared in a diff: also without what the server changes
/// on every write.
fn for_diff(v: &Value) -> String {
    let mut v = v.clone();
    if let Some(obj) = v.as_object_mut() {
        obj.remove("status");
    }
    if let Some(meta) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        for k in ["managedFields", "resourceVersion", "generation"] {
            meta.remove(k);
        }
    }
    serde_norway::to_string(&v).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Same,
    Added,
    Removed,
}

/// A line of a diff; `Gap` stands for unchanged lines left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLine {
    Line(Change, String),
    Gap(usize),
}

/// The lines that changed from `a` to `b`, with `context` unchanged lines
/// around each change.
pub fn diff(a: &str, b: &str, context: usize) -> Vec<DiffLine> {
    let a: Vec<&str> = a.lines().collect();
    let b: Vec<&str> = b.lines().collect();
    // Longest common subsequence, from the end.
    let (la, lb) = (a.len(), b.len());
    let mut lcs = vec![vec![0u32; lb + 1]; la + 1];
    for i in (0..la).rev() {
        for j in (0..lb).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut all = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < la || j < lb {
        if i < la && j < lb && a[i] == b[j] {
            all.push((Change::Same, a[i]));
            i += 1;
            j += 1;
        } else if j < lb && (i == la || lcs[i][j + 1] >= lcs[i + 1][j]) {
            all.push((Change::Added, b[j]));
            j += 1;
        } else {
            all.push((Change::Removed, a[i]));
            i += 1;
        }
    }
    // Keep the changes and their context.
    let near: Vec<bool> = (0..all.len())
        .map(|k| {
            let lo = k.saturating_sub(context);
            let hi = (k + context + 1).min(all.len());
            all[lo..hi].iter().any(|(c, _)| *c != Change::Same)
        })
        .collect();
    let mut out = Vec::new();
    let mut skipped = 0;
    for (k, (change, text)) in all.into_iter().enumerate() {
        if near[k] {
            if skipped > 0 {
                out.push(DiffLine::Gap(skipped));
                skipped = 0;
            }
            out.push(DiffLine::Line(change, text.to_string()));
        } else {
            skipped += 1;
        }
    }
    if skipped > 0 && !out.is_empty() {
        out.push(DiffLine::Gap(skipped));
    }
    out
}

/// An edit the server has checked: what would change, and the object to
/// send.
pub struct Preview {
    pub diff: Vec<DiffLine>,
    pub object: Value,
    /// The live object the diff was taken against (as compared): a save
    /// goes ahead only while it is still so.
    pub live: String,
}

fn parse_edit(kind: &KindInfo, name: &str, text: &str) -> Result<Value, String> {
    let v: Value =
        serde_norway::from_str(text).map_err(|e| format!("The YAML doesn't read: {e}"))?;
    if s(&v, "/kind") != Some(kind.kind) {
        return Err(format!("Keep `kind: {}`.", kind.kind));
    }
    if s(&v, "/metadata/name") != Some(name) {
        return Err(format!(
            "Keep `name: {name}` (renaming makes a new {}).",
            kind.kind
        ));
    }
    Ok(v)
}

/// Check an edit with the server (a dry run) and say what would change,
/// against the object as it is now (so a change someone else made since it
/// was opened shows in the diff, as something the edit would undo).
pub async fn preview_edit(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
    text: &str,
) -> Result<Preview, String> {
    let mut object = parse_edit(&kind, name, text)?;
    if kind.namespaced
        && let Some(meta) = object.get_mut("metadata").and_then(Value::as_object_mut)
    {
        meta.insert("namespace".into(), Value::String(namespace.to_string()));
    }
    let api = kind.api(client, if kind.namespaced { namespace } else { "*" });
    let live = api.get(name).await.map_err(kube_err)?;
    let live = serde_json::to_value(live).map_err(|e| e.to_string())?;
    set_version(&mut object, &live);
    let sent: DynamicObject = serde_json::from_value(object.clone()).map_err(|e| e.to_string())?;
    let params = PostParams {
        dry_run: true,
        ..Default::default()
    };
    let result = api.replace(name, &params, &sent).await.map_err(edit_err)?;
    let result = serde_json::to_value(result).map_err(|e| e.to_string())?;
    let live = for_diff(&live);
    Ok(Preview {
        diff: diff(&live, &for_diff(&result), 3),
        object,
        live,
    })
}

/// `object` as a change of `live`'s version.
fn set_version(object: &mut Value, live: &Value) {
    if let (Some(meta), Some(version)) = (
        object.get_mut("metadata").and_then(Value::as_object_mut),
        s(live, "/metadata/resourceVersion"),
    ) {
        meta.insert("resourceVersion".into(), Value::String(version.to_string()));
    }
}

fn edit_err(e: kube::Error) -> String {
    if let kube::Error::Api(ref ae) = e
        && ae.code == 409
    {
        return "It was changed since you reviewed the edit. Review again.".into();
    }
    kube_err(e)
}

/// Save an edit checked by [`preview_edit`], unless the object changed
/// since (its status and version changing on their own don't count).
pub async fn save_edit(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
    mut object: Value,
    reviewed: &str,
) -> Result<String, String> {
    let api = kind.api(client, if kind.namespaced { namespace } else { "*" });
    let live =
        serde_json::to_value(api.get(name).await.map_err(kube_err)?).map_err(|e| e.to_string())?;
    if for_diff(&live) != reviewed {
        return Err("It was changed since you reviewed the edit. Review again.".into());
    }
    set_version(&mut object, &live);
    let sent: DynamicObject = serde_json::from_value(object).map_err(|e| e.to_string())?;
    api.replace(name, &PostParams::default(), &sent)
        .await
        .map_err(edit_err)?;
    Ok(format!("Saved {} “{name}”.", kind.kind.to_lowercase()))
}

// ---------- rollouts ----------

/// A version a workload has run.
#[derive(Clone, Debug, PartialEq)]
pub struct Revision {
    pub number: i64,
    pub age: String,
    pub images: Vec<String>,
    /// `kubernetes.io/change-cause`, when someone wrote one.
    pub cause: String,
    pub current: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rollout {
    /// `3 of 5 updated, 2 available`.
    pub status: String,
    pub tone: Tone,
    pub done: bool,
    pub paused: bool,
    /// Newest first.
    pub revisions: Vec<Revision>,
}

/// Where a workload's rollout stands, from its object.
pub fn rollout_status(kind: &str, v: &Value) -> (String, Tone, bool) {
    if kind == "Deployment" && v.pointer("/spec/paused").and_then(Value::as_bool) == Some(true) {
        let want = v
            .pointer("/spec/replicas")
            .and_then(Value::as_i64)
            .unwrap_or(1);
        return (
            format!(
                "Paused: {} of {want} updated, {} available",
                n(v, "/status/updatedReplicas"),
                n(v, "/status/availableReplicas")
            ),
            Tone::Warn,
            false,
        );
    }
    let stale = n(v, "/status/observedGeneration") < n(v, "/metadata/generation");
    if stale {
        return (
            "Waiting for the controller to see the change…".into(),
            Tone::Warn,
            false,
        );
    }
    match kind {
        "Deployment" => {
            let want = v
                .pointer("/spec/replicas")
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let updated = n(v, "/status/updatedReplicas");
            let available = n(v, "/status/availableReplicas");
            let total = n(v, "/status/replicas");
            let stuck = v
                .pointer("/status/conditions")
                .and_then(Value::as_array)
                .and_then(|c| {
                    c.iter().find(|c| {
                        s(c, "/type") == Some("Progressing")
                            && s(c, "/reason") == Some("ProgressDeadlineExceeded")
                    })
                })
                .map(|c| s(c, "/message").unwrap_or("").to_string());
            if let Some(why) = stuck {
                return (format!("Stuck: {why}"), Tone::Bad, false);
            }
            if updated >= want && available >= want && total <= want {
                (
                    format!("Rolled out: {want} of {want} available"),
                    Tone::Good,
                    true,
                )
            } else if total > updated {
                (
                    format!(
                        "Rolling out: {updated} of {want} updated, {} old still running",
                        total - updated
                    ),
                    Tone::Warn,
                    false,
                )
            } else {
                (
                    format!("Rolling out: {available} of {want} available"),
                    Tone::Warn,
                    false,
                )
            }
        }
        "StatefulSet" => {
            let want = v
                .pointer("/spec/replicas")
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let updated = n(v, "/status/updatedReplicas");
            let ready = n(v, "/status/readyReplicas");
            let same = s(v, "/status/currentRevision") == s(v, "/status/updateRevision");
            if (same || updated >= want) && ready >= want {
                (
                    format!("Rolled out: {ready} of {want} ready"),
                    Tone::Good,
                    true,
                )
            } else {
                (
                    format!("Rolling out: {updated} of {want} updated, {ready} ready"),
                    Tone::Warn,
                    false,
                )
            }
        }
        _ => {
            let want = n(v, "/status/desiredNumberScheduled");
            let updated = n(v, "/status/updatedNumberScheduled");
            let available = n(v, "/status/numberAvailable");
            if updated >= want && available >= want {
                (
                    format!("Rolled out: {available} of {want} available"),
                    Tone::Good,
                    true,
                )
            } else {
                (
                    format!("Rolling out: {updated} of {want} updated, {available} available"),
                    Tone::Warn,
                    false,
                )
            }
        }
    }
}

fn images_of(template: Option<&Value>) -> Vec<String> {
    template
        .and_then(|t| t.pointer("/spec/containers"))
        .and_then(Value::as_array)
        .map(|c| {
            c.iter()
                .filter_map(|c| s(c, "/image").map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn owned_by(v: &Value, uid: &str) -> bool {
    v.pointer("/metadata/ownerReferences")
        .and_then(Value::as_array)
        .is_some_and(|o| o.iter().any(|o| s(o, "/uid") == Some(uid)))
}

fn age_of(v: &Value) -> String {
    s(v, "/metadata/creationTimestamp")
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| browse::age_text((Utc::now() - t.with_timezone(&Utc)).num_seconds().max(0)))
        .unwrap_or_default()
}

fn api_of(
    client: Client,
    namespace: &str,
    group: &str,
    kind: &str,
    plural: &str,
) -> Api<DynamicObject> {
    let ar = ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk(group, "v1", kind), plural);
    Api::namespaced_with(client, namespace, &ar)
}

/// The revisions of a workload (a Deployment's ReplicaSets, or a
/// StatefulSet's / DaemonSet's ControllerRevisions), with the objects they
/// came from, newest first.
async fn revisions(
    client: Client,
    kind: &str,
    namespace: &str,
    workload: &Value,
) -> Result<Vec<(Revision, Value)>, String> {
    let uid = s(workload, "/metadata/uid").unwrap_or("").to_string();
    let mut found = Vec::new();
    if kind == "Deployment" {
        let current = s(
            workload,
            "/metadata/annotations/deployment.kubernetes.io~1revision",
        )
        .and_then(|r| r.parse::<i64>().ok());
        let list = api_of(client, namespace, "apps", "ReplicaSet", "replicasets")
            .list(&ListParams::default())
            .await
            .map_err(kube_err)?;
        for rs in list.items {
            let rs = serde_json::to_value(rs).map_err(|e| e.to_string())?;
            if !owned_by(&rs, &uid) {
                continue;
            }
            let Some(number) = s(
                &rs,
                "/metadata/annotations/deployment.kubernetes.io~1revision",
            )
            .and_then(|r| r.parse::<i64>().ok()) else {
                continue;
            };
            found.push((
                Revision {
                    number,
                    age: age_of(&rs),
                    images: images_of(rs.pointer("/spec/template")),
                    cause: s(&rs, "/metadata/annotations/kubernetes.io~1change-cause")
                        .unwrap_or("")
                        .to_string(),
                    current: Some(number) == current,
                },
                rs,
            ));
        }
    } else {
        let update = s(workload, "/status/updateRevision").map(str::to_string);
        let list = api_of(
            client,
            namespace,
            "apps",
            "ControllerRevision",
            "controllerrevisions",
        )
        .list(&ListParams::default())
        .await
        .map_err(kube_err)?;
        for cr in list.items {
            let cr = serde_json::to_value(cr).map_err(|e| e.to_string())?;
            if !owned_by(&cr, &uid) {
                continue;
            }
            let number = n(&cr, "/revision");
            let name = s(&cr, "/metadata/name").map(str::to_string);
            found.push((
                Revision {
                    number,
                    age: age_of(&cr),
                    images: images_of(cr.pointer("/data/spec/template")),
                    cause: s(&cr, "/metadata/annotations/kubernetes.io~1change-cause")
                        .unwrap_or("")
                        .to_string(),
                    current: update.is_some() && name == update,
                },
                cr,
            ));
        }
        // (A DaemonSet doesn't say which is current: the newest is.)
        if update.is_none()
            && let Some(newest) = found.iter_mut().max_by_key(|(r, _)| r.number)
        {
            newest.0.current = true;
        }
    }
    found.sort_by_key(|(r, _)| std::cmp::Reverse(r.number));
    Ok(found)
}

/// A workload's rollout: where it stands and its history.
pub async fn rollout(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
) -> Result<Rollout, String> {
    let object = kind
        .api(client.clone(), namespace)
        .get(name)
        .await
        .map_err(kube_err)?;
    let object = serde_json::to_value(object).map_err(|e| e.to_string())?;
    let (status, tone, done) = rollout_status(kind.kind, &object);
    let revisions = revisions(client, kind.kind, namespace, &object)
        .await?
        .into_iter()
        .map(|(r, _)| r)
        .collect();
    Ok(Rollout {
        status,
        tone,
        done,
        paused: object.pointer("/spec/paused").and_then(Value::as_bool) == Some(true),
        revisions,
    })
}

/// Go back to `revision` (as `kubectl rollout undo --to-revision` does).
pub async fn undo(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
    revision: i64,
) -> Result<String, String> {
    let api = kind.api(client.clone(), namespace);
    let object =
        serde_json::to_value(api.get(name).await.map_err(kube_err)?).map_err(|e| e.to_string())?;
    let all = revisions(client, kind.kind, namespace, &object).await?;
    let (_, source) = all
        .into_iter()
        .find(|(r, _)| r.number == revision)
        .ok_or_else(|| format!("Revision {revision} is gone."))?;
    if kind.kind == "Deployment" {
        let mut template = source
            .pointer("/spec/template")
            .cloned()
            .ok_or("That revision has no pod template.")?;
        if let Some(labels) = template
            .pointer_mut("/metadata/labels")
            .and_then(Value::as_object_mut)
        {
            labels.remove("pod-template-hash");
        }
        // (The whole template replaced, as the revision had it.)
        if let Some(t) = template.as_object_mut() {
            t.insert("$patch".into(), Value::String("replace".into()));
        }
        let patch = json!({"spec": {"template": template}});
        api.patch(name, &PatchParams::default(), &Patch::Strategic(patch))
            .await
            .map_err(kube_err)?;
    } else {
        let data = source
            .get("data")
            .cloned()
            .ok_or("That revision is empty.")?;
        api.patch(name, &PatchParams::default(), &Patch::Strategic(data))
            .await
            .map_err(kube_err)?;
    }
    Ok(format!("Rolling {name} back to revision {revision}."))
}

/// Pause or resume a Deployment's rollout.
pub async fn set_paused(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
    paused: bool,
) -> Result<String, String> {
    kind.api(client, namespace)
        .patch(
            name,
            &PatchParams::default(),
            &Patch::Merge(json!({"spec": {"paused": paused}})),
        )
        .await
        .map_err(kube_err)?;
    Ok(if paused {
        format!("Paused the rollout of {name}.")
    } else {
        format!("Resumed the rollout of {name}.")
    })
}

// ---------- nodes ----------

/// Mark a node (un)schedulable.
pub async fn cordon(client: Client, node: &str, on: bool) -> Result<String, String> {
    Api::<Node>::all(client)
        .patch(
            node,
            &PatchParams::default(),
            &Patch::Merge(json!({"spec": {"unschedulable": on}})),
        )
        .await
        .map_err(kube_err)?;
    Ok(if on {
        format!("Cordoned {node}: no new pods go there.")
    } else {
        format!("Uncordoned {node}: pods can go there again.")
    })
}

/// A pod on a node being drained.
#[derive(Clone, Debug, PartialEq)]
pub struct PodRef {
    pub namespace: String,
    pub name: String,
    /// `ReplicaSet web-7d4b`, or empty for none.
    pub owner: String,
}

/// What draining a node would do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrainPlan {
    pub node: String,
    /// Moved: evicted, and started again elsewhere by their controller.
    pub moved: Vec<PodRef>,
    /// Evicted with nothing to start them again: gone for good.
    pub lost: Vec<PodRef>,
    /// Moved, but their emptyDir data is lost.
    pub local_data: Vec<PodRef>,
    /// Left alone, with why (DaemonSet, static pod, finished).
    pub skipped: Vec<(PodRef, &'static str)>,
}

impl DrainPlan {
    pub fn evicted(&self) -> impl Iterator<Item = &PodRef> {
        self.moved.iter().chain(&self.local_data).chain(&self.lost)
    }
}

/// Sort a node's pods into what draining does with them.
pub fn plan_drain(node: &str, pods: &[Value]) -> DrainPlan {
    let mut plan = DrainPlan {
        node: node.to_string(),
        ..Default::default()
    };
    for p in pods {
        let owner = p
            .pointer("/metadata/ownerReferences")
            .and_then(Value::as_array)
            .and_then(|o| {
                o.iter()
                    .find(|o| o.get("controller").and_then(Value::as_bool) == Some(true))
                    .or_else(|| o.first())
            });
        let owner_kind = owner.and_then(|o| s(o, "/kind")).unwrap_or("");
        let r = PodRef {
            namespace: s(p, "/metadata/namespace").unwrap_or("").into(),
            name: s(p, "/metadata/name").unwrap_or("").into(),
            owner: owner
                .map(|o| format!("{owner_kind} {}", s(o, "/name").unwrap_or("")))
                .unwrap_or_default(),
        };
        let phase = s(p, "/status/phase").unwrap_or("");
        if p.pointer("/metadata/annotations/kubernetes.io~1config.mirror")
            .is_some()
        {
            plan.skipped.push((r, "static pod"));
        } else if owner_kind == "DaemonSet" {
            plan.skipped.push((r, "DaemonSet"));
        } else if phase == "Succeeded" || phase == "Failed" {
            plan.skipped.push((r, "finished"));
        } else if owner.is_none() {
            plan.lost.push(r);
        } else if p
            .pointer("/spec/volumes")
            .and_then(Value::as_array)
            .is_some_and(|v| v.iter().any(|v| v.get("emptyDir").is_some()))
        {
            plan.local_data.push(r);
        } else {
            plan.moved.push(r);
        }
    }
    plan
}

/// What draining `node` would do.
pub async fn drain_plan(client: Client, node: &str) -> Result<DrainPlan, String> {
    let params = ListParams::default().fields(&format!("spec.nodeName={node}"));
    let pods = Api::<Pod>::all(client)
        .list(&params)
        .await
        .map_err(kube_err)?;
    let pods: Vec<Value> = pods
        .items
        .into_iter()
        .filter_map(|p| serde_json::to_value(p).ok())
        .collect();
    Ok(plan_drain(node, &pods))
}

/// Cordon `node` and evict the plan's pods (waiting while a disruption
/// budget says not yet), saying how it goes on `progress`.
pub async fn drain(
    client: Client,
    plan: DrainPlan,
    progress: UnboundedSender<String>,
) -> Result<String, String> {
    let say = |text: String| {
        let _ = progress.send(text);
    };
    cordon(client.clone(), &plan.node, true).await?;
    say(format!("Cordoned {}.", plan.node));
    let mut failed = Vec::new();
    let pods: Vec<PodRef> = plan.evicted().cloned().collect();
    for p in &pods {
        let api: Api<Pod> = Api::namespaced(client.clone(), &p.namespace);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        loop {
            match api.evict(&p.name, &EvictParams::default()).await {
                Ok(_) => {
                    say(format!("Evicted {}/{}", p.namespace, p.name));
                    break;
                }
                Err(kube::Error::Api(e)) if e.code == 404 => break,
                Err(kube::Error::Api(e)) if e.code == 429 => {
                    if tokio::time::Instant::now() > deadline {
                        failed.push(format!("{}/{} (disruption budget)", p.namespace, p.name));
                        say(format!(
                            "Gave up on {}/{}: its disruption budget still says no.",
                            p.namespace, p.name
                        ));
                        break;
                    }
                    say(format!(
                        "Waiting: the disruption budget of {}/{} says not yet…",
                        p.namespace, p.name
                    ));
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                Err(e) => {
                    let why = kube_err(e);
                    say(format!("Couldn't evict {}/{}: {why}", p.namespace, p.name));
                    failed.push(format!("{}/{}", p.namespace, p.name));
                    break;
                }
            }
        }
    }
    // Wait (a while) for them to be gone.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        let left = drain_plan(client.clone(), &plan.node)
            .await?
            .evicted()
            .filter(|p| pods.contains(p))
            .count();
        if left == 0 {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            say(format!("{left} pods are still stopping."));
            break;
        }
        say(format!("{left} pods still stopping…"));
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    if failed.is_empty() {
        Ok(format!(
            "Drained {}: {} pods moved off.",
            plan.node,
            pods.len()
        ))
    } else {
        Err(format!(
            "Drained {} except {}: {}",
            plan.node,
            failed.len(),
            failed.join(", ")
        ))
    }
}

// ---------- labels and annotations ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetaField {
    Labels,
    Annotations,
}

impl MetaField {
    fn key(self) -> &'static str {
        match self {
            MetaField::Labels => "labels",
            MetaField::Annotations => "annotations",
        }
    }

    pub fn singular(self) -> &'static str {
        match self {
            MetaField::Labels => "label",
            MetaField::Annotations => "annotation",
        }
    }
}

/// `key=value` (or `key=` / `key` for an empty value) as typed.
pub fn parse_pair(text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    let (k, v) = text.split_once('=').unwrap_or((text, ""));
    let (k, v) = (k.trim(), v.trim());
    let name_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 63
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.ends_with(|c: char| c.is_ascii_alphanumeric())
    };
    let (prefix, name) = match k.split_once('/') {
        Some((p, n)) => (Some(p), n),
        None => (None, k),
    };
    if !name_ok(name) || prefix.is_some_and(|p| p.is_empty() || p.len() > 253) {
        return Err(format!(
            "“{k}” isn't a valid key: letters, digits, - _ . (and an optional prefix/)."
        ));
    }
    Ok((k.to_string(), v.to_string()))
}

/// Set (`Some`) or remove (`None`) a label or annotation.
/// Delete one object (in the background, as kubectl does).
pub async fn delete(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
) -> Result<String, String> {
    let api = kind.api(client, if kind.namespaced { namespace } else { "*" });
    api.delete(name, &kube::api::DeleteParams::background())
        .await
        .map_err(kube_err)?;
    Ok(format!("Deleted {} {name}.", kind.kind.to_lowercase()))
}

pub async fn set_meta(
    client: Client,
    kind: KindInfo,
    namespace: &str,
    name: &str,
    field: MetaField,
    key: &str,
    value: Option<String>,
) -> Result<String, String> {
    let patch = json!({"metadata": {field.key(): {key: value.clone()}}});
    kind.api(client, if kind.namespaced { namespace } else { "*" })
        .patch(name, &PatchParams::default(), &Patch::Merge(patch))
        .await
        .map_err(kube_err)?;
    Ok(match value {
        Some(v) => format!("Set {} {key}={v}.", field.singular()),
        None => format!("Removed {} {key}.", field.singular()),
    })
}

#[cfg(test)]
mod tests {
    use super::{Change, DiffLine, diff, for_editing, parse_pair, plan_drain, rollout_status};
    use crate::kube::browse::Tone;
    use k8s_openapi::api::core::v1::Node;
    use kube::api::{Api, ListParams, Patch, PatchParams};
    use serde_json::json;

    #[test]
    fn diffs_show_changes_with_context() {
        let a = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let b = "a\nb\nc\nD\ne\nf\ng\nh\nextra\n";
        let d = diff(a, b, 1);
        assert_eq!(
            d,
            vec![
                DiffLine::Gap(2),
                DiffLine::Line(Change::Same, "c".into()),
                DiffLine::Line(Change::Added, "D".into()),
                DiffLine::Line(Change::Removed, "d".into()),
                DiffLine::Line(Change::Same, "e".into()),
                DiffLine::Gap(2),
                DiffLine::Line(Change::Same, "h".into()),
                DiffLine::Line(Change::Added, "extra".into()),
            ]
        );
        assert!(diff(a, a, 3).is_empty());
    }

    #[test]
    fn editing_drops_bookkeeping_but_keeps_the_version() {
        let v = json!({"kind": "ConfigMap", "metadata": {"name": "x", "resourceVersion": "7",
            "managedFields": [{}]}, "data": {"k": "v"}, "status": {}});
        let y = for_editing(&v);
        assert!(
            y.contains("resourceVersion") && !y.contains("managedFields") && !y.contains("status")
        );
    }

    #[test]
    fn rollouts_and_drains_read_right() {
        let d = json!({"metadata": {"generation": 3}, "spec": {"replicas": 3},
            "status": {"observedGeneration": 3, "replicas": 4, "updatedReplicas": 2, "availableReplicas": 3}});
        let (text, tone, done) = rollout_status("Deployment", &d);
        assert_eq!(
            (text.as_str(), tone, done),
            (
                "Rolling out: 2 of 3 updated, 2 old still running",
                Tone::Warn,
                false
            )
        );
        let d = json!({"metadata": {"generation": 3}, "spec": {"replicas": 3},
            "status": {"observedGeneration": 3, "replicas": 3, "updatedReplicas": 3, "availableReplicas": 3}});
        assert!(rollout_status("Deployment", &d).2);
        let pods = [
            json!({"metadata": {"name": "web", "namespace": "a", "ownerReferences": [{"kind": "ReplicaSet", "name": "web-1", "controller": true}]}, "status": {"phase": "Running"}}),
            json!({"metadata": {"name": "solo", "namespace": "a"}, "status": {"phase": "Running"}}),
            json!({"metadata": {"name": "proxy", "namespace": "kube-system", "ownerReferences": [{"kind": "DaemonSet", "name": "p", "controller": true}]}, "status": {"phase": "Running"}}),
            json!({"metadata": {"name": "cache", "namespace": "a", "ownerReferences": [{"kind": "StatefulSet", "name": "c", "controller": true}]},
                   "spec": {"volumes": [{"name": "tmp", "emptyDir": {}}]}, "status": {"phase": "Running"}}),
        ];
        let plan = plan_drain("n1", &pods);
        assert_eq!(plan.moved[0].name, "web");
        assert_eq!(plan.lost[0].name, "solo");
        assert_eq!(plan.local_data[0].name, "cache");
        assert_eq!(plan.skipped[0].1, "DaemonSet");
        assert_eq!(plan.evicted().count(), 3);
    }

    #[test]
    fn label_pairs_are_checked() {
        assert_eq!(
            parse_pair(" app = web ").unwrap(),
            ("app".into(), "web".into())
        );
        assert_eq!(
            parse_pair("example.com/team=core").unwrap().0,
            "example.com/team"
        );
        assert_eq!(parse_pair("flag").unwrap(), ("flag".into(), String::new()));
        assert!(parse_pair("bad key=x").is_err());
        assert!(parse_pair("-x=1").is_err());
    }

    /// Against a throwaway cluster (see browse's `reads_a_real_cluster`)
    /// running the `box` deployment of the Batch 2 notes.
    #[test]
    fn works_with_a_real_cluster() {
        use crate::kube::browse::KINDS;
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
            let deploy = kind("Deployment");
            let get = |c: kube::Client| async move {
                serde_json::to_value(deploy.api(c, "default").get("box").await.unwrap()).unwrap()
            };

            // Edit: a dry run shows the diff, then save; a stale copy is refused.
            // (In case an earlier run stopped half way.)
            super::set_paused(client.clone(), deploy, "default", "box", false).await.unwrap();
            let before = get(client.clone()).await;
            let r0 = n(&before, "/spec/replicas");
            let text = super::for_editing(&before);
            let edited = text.replacen(&format!("replicas: {r0}"), &format!("replicas: {}", r0 + 1), 1);
            let p = super::preview_edit(client.clone(), deploy, "default", "box", &edited).await.unwrap();
            assert!(p.diff.iter().any(|l| matches!(l, super::DiffLine::Line(super::Change::Added, t) if t.contains(&format!("replicas: {}", r0 + 1)))), "{:?}", p.diff);
            assert_eq!(n(&get(client.clone()).await, "/spec/replicas"), r0, "a dry run changes nothing");
            assert!(super::preview_edit(client.clone(), deploy, "default", "box", &edited.replace("name: box\n", "name: other\n")).await.is_err());
            super::save_edit(client.clone(), deploy, "default", "box", p.object.clone(), &p.live).await.unwrap();
            assert_eq!(n(&get(client.clone()).await, "/spec/replicas"), r0 + 1);
            let stale = super::save_edit(client.clone(), deploy, "default", "box", p.object, &p.live).await;
            assert!(stale.unwrap_err().contains("changed since"));

            // Rollouts: a new revision, history, roll back, pause.
            deploy.api(client.clone(), "default")
                .patch("box", &PatchParams::default(), &Patch::Merge(json!({"spec": {"template": {"metadata": {"annotations": {"v": format!("{r0}")}}}}})))
                .await
                .unwrap();
            let mut r = super::rollout(client.clone(), deploy, "default", "box").await.unwrap();
            for _ in 0..30 {
                if r.done && r.revisions.len() >= 2 { break; }
                tokio::time::sleep(Duration::from_secs(2)).await;
                r = super::rollout(client.clone(), deploy, "default", "box").await.unwrap();
            }
            println!("rollout: {} {:?}", r.status, r.revisions.iter().map(|x| (x.number, x.current)).collect::<Vec<_>>());
            assert!(r.done && r.revisions.len() >= 2 && r.revisions[0].current);
            let older = r.revisions[1].number;
            super::undo(client.clone(), deploy, "default", "box", older).await.unwrap();
            let v = get(client.clone()).await;
            assert!(s(&v, "/spec/template/metadata/annotations/v") != Some(format!("{r0}").as_str()), "the old template is back");
            super::set_paused(client.clone(), deploy, "default", "box", true).await.unwrap();
            let r = super::rollout(client.clone(), deploy, "default", "box").await.unwrap();
            assert!(r.paused && r.status.starts_with("Paused"));
            super::set_paused(client.clone(), deploy, "default", "box", false).await.unwrap();

            // Labels and annotations.
            super::set_meta(client.clone(), deploy, "default", "box", super::MetaField::Labels, "team", Some("core".into())).await.unwrap();
            super::set_meta(client.clone(), deploy, "default", "box", super::MetaField::Annotations, "note", Some("hi".into())).await.unwrap();
            let v = get(client.clone()).await;
            assert_eq!(s(&v, "/metadata/labels/team"), Some("core"));
            assert_eq!(s(&v, "/metadata/annotations/note"), Some("hi"));
            super::set_meta(client.clone(), deploy, "default", "box", super::MetaField::Labels, "team", None).await.unwrap();
            assert!(get(client.clone()).await.pointer("/metadata/labels/team").is_none());

            // Nodes: cordon, the drain plan, a drain.
            let nodes = Api::<Node>::all(client.clone()).list(&ListParams::default()).await.unwrap();
            let node = nodes.items[0].metadata.name.clone().unwrap();
            let plan = super::drain_plan(client.clone(), &node).await.unwrap();
            println!("plan: moved {} lost {} local {} skipped {}", plan.moved.len(), plan.lost.len(), plan.local_data.len(), plan.skipped.len());
            assert!(plan.moved.iter().any(|p| p.name.starts_with("box-")));
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let only_box = super::DrainPlan {
                moved: plan.moved.iter().filter(|p| p.name.starts_with("box-")).cloned().collect(),
                lost: vec![],
                local_data: vec![],
                ..plan.clone()
            };
            let done = super::drain(client.clone(), only_box, tx).await;
            while let Ok(line) = rx.try_recv() {
                println!("  drain: {line}");
            }
            println!("drain: {done:?}");
            assert!(done.is_ok());
            let n0 = Api::<Node>::all(client.clone()).get(&node).await.unwrap();
            assert_eq!(n0.spec.unwrap().unschedulable, Some(true));
            super::cordon(client.clone(), &node, false).await.unwrap();

            // Apply: a cluster-wide kind keeps no namespace; another namespace
            // in the file is replaced (and said); a List is its items.
            use crate::kube::executor::{CommandOutput, execute};
            use crate::kube::parser::Command;
            let apply = |ns: &'static str, body: &str| {
                let (c, body) = (client.clone(), body.to_string());
                async move { execute(c, ns, Command::Apply { paste_id: "t".into() }, Some(body)).await }
            };
            let manifest = "apiVersion: rbac.authorization.k8s.io/v1\nkind: ClusterRole\nmetadata: {name: thumbi-test}\nrules: []\n---\napiVersion: v1\nkind: ConfigMap\nmetadata: {name: cm1, namespace: elsewhere}\ndata: {a: b}\n";
            match apply("default", manifest).await {
                Ok(CommandOutput::Ok { message }) => {
                    println!("apply: {message}");
                    assert!(message.contains("clusterrole/thumbi-test") && message.contains("not 'elsewhere'"));
                }
                other => panic!("{other:?}"),
            }
            let list = "apiVersion: v1\nkind: List\nitems:\n- apiVersion: v1\n  kind: ConfigMap\n  metadata: {name: cm2}\n";
            assert!(matches!(apply("default", list).await, Ok(CommandOutput::Ok { .. })));
            let cluster_only = "apiVersion: rbac.authorization.k8s.io/v1\nkind: ClusterRole\nmetadata: {name: thumbi-test2}\nrules: []\n";
            assert!(apply("*", cluster_only).await.is_ok(), "cluster-wide kinds need no namespace");
            let e = apply("*", manifest).await.unwrap_err().to_string();
            println!("apply in all namespaces: {e}");
            assert!(e.contains("pick a namespace") && e.contains("applied before it: clusterrole/thumbi-test"));
        });
    }

    fn n(v: &serde_json::Value, p: &str) -> i64 {
        v.pointer(p)
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0)
    }

    fn s<'a>(v: &'a serde_json::Value, p: &str) -> Option<&'a str> {
        v.pointer(p).and_then(serde_json::Value::as_str)
    }
}
