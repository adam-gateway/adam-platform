//! A pod as the API server has it into the port's.

use aap_ports::{RunPod, RunPodOwner, RunPodPhase, RunPodRef, RunPoolId};
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;

use crate::render::{
    DIGEST_ANNOTATION, FREED_AT_ANNOTATION, LEASE_ANNOTATION, ORDINAL_LABEL, OWNER_ANNOTATION,
};

fn seconds(t: &Time) -> i64 {
    t.0.as_second()
}

/// A pod of the pool. `None` when it has no uid or no number, which no pod of ours lacks.
pub fn pod(pod: &Pod, pool: &RunPoolId) -> Option<RunPod> {
    let meta = &pod.metadata;
    let annotation = |key: &str| meta.annotations.as_ref().and_then(|a| a.get(key));
    Some(RunPod {
        id: RunPodRef {
            pool: pool.clone(),
            name: meta.name.clone()?,
            uid: meta.uid.clone()?,
            version: meta.resource_version.clone().unwrap_or_default(),
        },
        ordinal: meta.labels.as_ref()?.get(ORDINAL_LABEL)?.parse().ok()?,
        phase: phase(pod),
        digest: annotation(DIGEST_ANNOTATION).cloned().unwrap_or_default(),
        lease: annotation(LEASE_ANNOTATION).cloned(),
        owner: annotation(OWNER_ANNOTATION).map(|o| owner(o)),
        freed_at: annotation(FREED_AT_ANNOTATION).and_then(|t| t.parse().ok()),
    })
}

/// An owner that cannot be read is still an owner: the pod is nobody else's, so it must not look unused.
fn owner(annotation: &str) -> RunPodOwner {
    serde_json::from_str(annotation).unwrap_or_else(|_| RunPodOwner {
        kind: "Unreadable".to_owned(),
        id: annotation.to_owned(),
    })
}

fn phase(pod: &Pod) -> RunPodPhase {
    if pod.metadata.deletion_timestamp.is_some() {
        return RunPodPhase::Terminating;
    }
    let status = pod.status.as_ref();
    if matches!(
        status.and_then(|s| s.phase.as_deref()),
        Some("Failed" | "Succeeded")
    ) {
        return RunPodPhase::Ended;
    }
    let ready = status
        .and_then(|s| s.conditions.as_ref())
        .and_then(|all| all.iter().find(|c| c.type_ == "Ready"));
    let since = ready
        .and_then(|c| c.last_transition_time.as_ref())
        .or(pod.metadata.creation_timestamp.as_ref())
        .map_or(0, seconds);
    if ready.is_some_and(|c| c.status == "True") {
        RunPodPhase::Ready { since }
    } else {
        RunPodPhase::NotReady { since }
    }
}
