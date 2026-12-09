//! Which commands change a cluster, and what to tell the user before one runs.
//!
//! The confirmation is a native dialog in the same process.

use serde::Serialize;

use crate::kube::parser::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Safe,
    Destructive,
}

pub fn classify(cmd: &Command) -> Severity {
    match cmd {
        Command::Get { .. } | Command::Describe { .. } | Command::Logs { .. } | Command::Help => {
            Severity::Safe
        }
        Command::Delete { .. }
        | Command::Scale { .. }
        | Command::RolloutRestart { .. }
        | Command::Apply { .. } => Severity::Destructive,
    }
}

pub fn summarize(cmd: &Command, namespace: &str) -> String {
    match cmd {
        Command::Delete { resource, name } => {
            format!(
                "DELETE {:?} '{}' in namespace '{}'",
                resource, name, namespace
            )
        }
        Command::Scale {
            resource,
            name,
            replicas,
        } => format!(
            "SCALE {:?} '{}' to {} replicas in namespace '{}'",
            resource, name, replicas, namespace
        ),
        Command::RolloutRestart { resource, name } => format!(
            "ROLLOUT RESTART {:?} '{}' in namespace '{}'",
            resource, name, namespace
        ),
        Command::Apply { paste_id } => format!(
            "APPLY pasted manifest '{}' into namespace '{}'",
            paste_id, namespace
        ),
        _ => "safe operation".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kube::parser::{Command, Resource};

    #[test]
    fn classifies_destructive() {
        assert_eq!(
            classify(&Command::Delete {
                resource: Resource::Pods,
                name: "x".into()
            }),
            Severity::Destructive
        );
        assert_eq!(
            classify(&Command::Scale {
                resource: Resource::Deployments,
                name: "x".into(),
                replicas: 0
            }),
            Severity::Destructive
        );
        assert_eq!(
            classify(&Command::RolloutRestart {
                resource: Resource::Deployments,
                name: "x".into()
            }),
            Severity::Destructive
        );
        assert_eq!(
            classify(&Command::Apply {
                paste_id: "p".into()
            }),
            Severity::Destructive
        );
    }

    #[test]
    fn classifies_safe() {
        assert_eq!(
            classify(&Command::Get {
                resource: Resource::Pods,
                name: None
            }),
            Severity::Safe
        );
        assert_eq!(classify(&Command::Help), Severity::Safe);
    }
}
