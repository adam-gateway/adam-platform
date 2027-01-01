//! `RunLease`: one run's claim on a pod of a `RunEnvironment` (§59b, AD-036).
//!
//! The holder writes the spec and the operator writes the status, so a holder cannot name the pod it is given. It is a custom
//! resource and not a record (it amends AD-016): there is one for each run, renewed about once a minute.

use k8s_openapi::apimachinery::pkg::apis::meta::v1::{Condition, Time};
use kube::{CustomResource, KubeSchema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The most repositories a lease can ever name. A pool may allow fewer (`lease.maxRepos`).
pub const MAX_LEASE_REPOS: usize = 16;

/// A run's claim on a pod. The holder creates it, renews it and deletes it.
// kube-derive's repeated `printcolumn(type_ = …)` trips this lint (a false positive).
#[allow(clippy::duplicated_attributes)]
#[derive(CustomResource, KubeSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[kube(
    group = "agents.vymalo.com",
    version = "v1alpha1",
    kind = "RunLease",
    plural = "runleases",
    namespaced,
    status = "RunLeaseStatus",
    derive = "PartialEq",
    doc = "One run's claim on a pod of a RunEnvironment. The agent that runs the work writes it; the operator answers in the status. The operator reads it only with `runPool.enabled`, which is off by default.",
    printcolumn(
        name = "Environment",
        type_ = "string",
        json_path = ".spec.environmentRef.name"
    ),
    printcolumn(name = "Phase", type_ = "string", json_path = ".status.phase"),
    printcolumn(name = "Pod", type_ = "string", json_path = ".status.podName"),
    printcolumn(
        name = "Age",
        type_ = "date",
        json_path = ".metadata.creationTimestamp"
    )
)]
#[serde(rename_all = "camelCase")]
pub struct RunLeaseSpec {
    /// The pool, of the same namespace.
    #[x_kube(validation = Rule::new("self == oldSelf").message("a RunLease keeps its environmentRef"))]
    pub environment_ref: RunEnvironmentRef,

    /// The run the work belongs to, as the agent names it.
    #[schemars(length(min = 1, max = 128))]
    #[x_kube(validation = Rule::new("self == oldSelf").message("a RunLease keeps its runId"))]
    pub run_id: String,

    /// Whom the work is for. A pod serves one owner in its life.
    #[x_kube(validation = Rule::new("self == oldSelf").message("a RunLease keeps its owner"))]
    pub owner: LeaseOwner,

    /// The repositories of the run, at most 16. The list may only grow. It is a count for the pool and grants nothing:
    /// whoever holds the credentials decides what may be cloned.
    #[serde(default)]
    #[schemars(length(max = MAX_LEASE_REPOS))]
    #[x_kube(validation = Rule::new("oldSelf.all(r, self.exists(x, x == r))").message("a RunLease's repos may only grow"))]
    pub repos: Vec<LeaseRepo>,

    /// The pod that holds the lease now. Another worker that takes the run over writes itself here.
    pub holder: LeaseHolder,

    /// When the holder last renewed, by its own clock. The operator looks only at whether it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewed_at: Option<Time>,
}

/// A pool, by name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunEnvironmentRef {
    /// The `RunEnvironment`'s name.
    #[schemars(length(min = 1, max = 253))]
    pub name: String,
}

/// Whom the work is for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct LeaseOwner {
    /// A person or an organization.
    pub kind: OwnerKind,
    /// The platform's own opaque id, never an e-mail address or a login at a code host.
    #[schemars(length(min = 1, max = 128))]
    pub id: String,
}

/// The kinds of owner.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
pub enum OwnerKind {
    /// A person.
    User,
    /// An organization.
    Org,
}

/// One repository of a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LeaseRepo {
    /// The code host, `github.com`.
    #[schemars(length(min = 1, max = 253))]
    pub host: String,
    /// Its owner there.
    #[schemars(length(min = 1, max = 255))]
    pub owner: String,
    /// Its name.
    #[schemars(length(min = 1, max = 255))]
    pub name: String,
    /// What the run does with it.
    pub access: RepoAccess,
}

/// What a run does with a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum RepoAccess {
    /// It reads.
    Read,
    /// It reads and pushes.
    Write,
}

/// The pod that holds a lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LeaseHolder {
    /// The pod's name.
    #[schemars(length(min = 1, max = 253))]
    pub name: String,
    /// The pod's uid: a pod made again under the same name is another holder.
    #[schemars(length(min = 1, max = 64))]
    pub uid: String,
}

/// What the operator answered.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunLeaseStatus {
    /// Where the lease is in its life. Absent: the operator has not looked yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<LeasePhase>,

    /// The pod, once `Bound`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod_name: Option<String>,

    /// The pod's namespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod_namespace: Option<String>,

    /// The lease's own directory in the pod. The holder runs its commands there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,

    /// When the lease got its pod, by the operator's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_at: Option<Time>,

    /// The `spec.renewedAt` the operator last saw, and when it saw it: liveness is judged by the operator's clock alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewal: Option<SeenRenewal>,

    /// When the lease expires without another renewal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Time>,

    /// When the lease ended (`Expired`, `Failed` or `Denied`). The operator deletes it ten minutes later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Time>,

    /// `Assigned` and `HolderAlive`.
    #[serde(default)]
    pub conditions: Vec<Condition>,
}

/// A renewal as the operator saw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SeenRenewal {
    /// The holder's `spec.renewedAt`. Absent: it had written none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewed_at: Option<Time>,
    /// When the operator first saw that value.
    pub seen_at: Time,
}

/// Where a lease is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum LeasePhase {
    /// Waiting for a pod.
    Pending,
    /// It has one.
    Bound,
    /// Not renewed in time, or held for too long.
    Expired,
    /// Its pod was lost.
    Failed,
    /// The pool refuses it.
    Denied,
}

/// The annotation by which a holder says that it stopped every process of its run and wiped the directory. `"true"`, written
/// before the lease is deleted. Without it the pod is deleted with the lease.
pub const RUN_CLEANED_ANNOTATION: &str = "agents.vymalo.com/run-cleaned";

/// Condition types and reasons of a `RunLease`.
pub mod run_lease_condition {
    /// The lease has a pod.
    pub const ASSIGNED: &str = "Assigned";
    /// It has one.
    pub const POD_ASSIGNED: &str = "PodAssigned";
    /// A pod is on its way, or one is about to be free.
    pub const WAITING: &str = "WaitingForPod";
    /// Every pod the pool may have is in use.
    pub const POOL_FULL: &str = "PoolFull";
    /// Its `RunEnvironment` is gone.
    pub const ENVIRONMENT_GONE: &str = "EnvironmentGone";
    /// Its holder stopped renewing.
    pub const NOT_RENEWED: &str = "NotRenewed";
    /// It held its pod for as long as a lease may.
    pub const MAX_DURATION: &str = "MaxDuration";
    /// Its pod is gone.
    pub const POD_LOST: &str = "PodLost";
    /// The ServiceAccount that asked is not in `requesters`, or its pod is not there to prove it.
    pub const REQUESTER_NOT_ALLOWED: &str = "RequesterNotAllowed";
    /// It names more repositories than the pool allows.
    pub const TOO_MANY_REPOS: &str = "TooManyRepos";
}
