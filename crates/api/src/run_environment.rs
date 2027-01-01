//! `RunEnvironment`: a pool of pods where work runs, and its limits (§59b, AD-034, AD-035).
//!
//! It is not an `AgentEnvironment`, which says how an agent's own pods are built: this is the compute an agent's *work* runs
//! on. A mode the platform does not serve yet is no value of its enum, so it is refused and never ignored (as AD-089 does
//! for a tool provider): one lease per pod, a volume of the pod's own, no container daemon.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::Toleration;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Condition;
use kube::{CustomResource, KubeSchema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::Image;

/// The most pods of one pool.
pub const MAX_POOL_PODS: u32 = 64;

/// The most requesters of one pool.
pub const MAX_REQUESTERS: usize = 16;

/// A pool of pods where work runs. The operator makes and owns the pods; an agent asks for one with a `RunLease`. The pods
/// hold no credential and no API token, and their hardening is fixed in code: nothing here can loosen it.
// kube-derive's repeated `printcolumn(type_ = …)` trips this lint (a false positive).
#[allow(clippy::duplicated_attributes)]
#[derive(CustomResource, KubeSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[kube(
    group = "agents.vymalo.com",
    version = "v1alpha1",
    kind = "RunEnvironment",
    plural = "runenvironments",
    namespaced,
    status = "RunEnvironmentStatus",
    derive = "PartialEq",
    doc = "A pool of pods where an agent's work runs, kept ready and limited by the operator. An agent asks for a pod with a RunLease. The operator reads it only with `runPool.enabled`, which is off by default.",
    printcolumn(name = "Size", type_ = "string", json_path = ".spec.sizeClass"),
    printcolumn(name = "Max", type_ = "integer", json_path = ".spec.pool.maxPods"),
    printcolumn(name = "Free", type_ = "integer", json_path = ".status.pods.free"),
    printcolumn(name = "Leased", type_ = "integer", json_path = ".status.pods.leased"),
    printcolumn(
        name = "Age",
        type_ = "date",
        json_path = ".metadata.creationTimestamp"
    )
)]
#[serde(rename_all = "camelCase")]
pub struct RunEnvironmentSpec {
    /// The image of the run container. Absent: the operator's default workspace image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<Image>,

    /// A size class of the operator chart's `runPodClasses`, by name: CPU, memory, disk and, for a sandbox, the runtime class.
    #[schemars(length(min = 1, max = 63))]
    pub size_class: String,

    /// How many pods there are, and how long a free one stays.
    pub pool: RunPool,

    /// How long a lease lives, and what it may hold.
    #[serde(default)]
    pub lease: LeasePolicy,

    /// What keeps one lease from another.
    #[serde(default)]
    pub isolation: RunIsolation,

    /// Whether a pod offers a container daemon.
    #[serde(default)]
    pub containers: RunContainers,

    /// Where the files of a lease are.
    pub storage: RunStorage,

    /// Which nodes the pods may go to, beside what the size class and the deployment say.
    #[serde(default)]
    pub scheduling: RunScheduling,

    /// A ServiceAccount you manage. Absent: the operator makes one. Its token is never mounted in a run pod.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 253))]
    pub service_account_name: Option<String>,

    /// The numbers the run container runs as.
    #[serde(default)]
    pub security_context: RunSecurity,

    /// Who may lease a pod, 1 to 16. A pool that names nobody would serve nobody, so an empty list is refused.
    #[schemars(length(max = MAX_REQUESTERS))]
    #[x_kube(validation = Rule::new("self.size() > 0").message("requesters names at least one ServiceAccount: nobody else may lease"))]
    pub requesters: Vec<Requester>,
}

/// The size of the pool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, KubeSchema)]
#[serde(rename_all = "camelCase")]
#[x_kube(validation = Rule::new("self.minWarm <= self.maxPods").message("pool.minWarm is at most pool.maxPods"))]
pub struct RunPool {
    /// The most pods at once, 1 to 64, whatever their state.
    #[schemars(range(min = 1, max = 64))]
    pub max_pods: u32,

    /// Pods kept ready that no owner has used yet, 0 to 64. A pod that has served an owner is that owner's and does not
    /// count: it would not make another person's first lease any faster.
    #[serde(default)]
    #[schemars(range(min = 0, max = 64))]
    pub min_warm: u32,

    /// Seconds a free pod stays, 60 to 86400. The pods of `minWarm` stay longer.
    #[serde(default = "idle_ttl", rename = "idleTTLSeconds")]
    #[schemars(range(min = 60, max = 86400))]
    pub idle_ttl_seconds: u32,
}

fn idle_ttl() -> u32 {
    900
}

/// The life of a lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, KubeSchema)]
#[serde(rename_all = "camelCase")]
#[x_kube(validation = Rule::new("self.renewSeconds * 2 <= self.ttlSeconds").message("lease.ttlSeconds is at least twice lease.renewSeconds"))]
#[x_kube(validation = Rule::new("self.maxDurationSeconds >= self.ttlSeconds").message("lease.maxDurationSeconds is at least lease.ttlSeconds"))]
pub struct LeasePolicy {
    /// Seconds without a renewal after which a lease expires, 30 to 3600.
    #[serde(default = "lease_ttl")]
    #[schemars(range(min = 30, max = 3600))]
    pub ttl_seconds: u32,

    /// How often the holder renews, in seconds: a hint to the holder.
    #[serde(default = "lease_renew")]
    #[schemars(range(min = 10, max = 1800))]
    pub renew_seconds: u32,

    /// The most seconds a lease holds a pod, renewed or not, up to 7 days.
    #[serde(default = "lease_max_duration")]
    #[schemars(range(min = 30, max = 604_800))]
    pub max_duration_seconds: u32,

    /// The most repositories of one lease, 1 to 16.
    #[serde(default = "lease_max_repos")]
    #[schemars(range(min = 1, max = 16))]
    pub max_repos: u32,
}

impl Default for LeasePolicy {
    fn default() -> Self {
        Self {
            ttl_seconds: lease_ttl(),
            renew_seconds: lease_renew(),
            max_duration_seconds: lease_max_duration(),
            max_repos: lease_max_repos(),
        }
    }
}

fn lease_ttl() -> u32 {
    180
}

fn lease_renew() -> u32 {
    60
}

fn lease_max_duration() -> u32 {
    28_800
}

fn lease_max_repos() -> u32 {
    8
}

/// How leases are kept apart. A pod never serves two owners, whatever this says (AD-037).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct RunIsolation {
    /// `PodPerLease`, the only mode served.
    pub mode: IsolationMode,

    /// The pod has a user namespace of its own (`hostUsers: false`, AD-048). Turn it off only on a cluster that lacks them.
    pub user_namespace: bool,
}

impl Default for RunIsolation {
    fn default() -> Self {
        Self {
            mode: IsolationMode::PodPerLease,
            user_namespace: true,
        }
    }
}

/// The isolation modes served. A closed enum: `UidPerLease` waits for its isolation tests (P-013).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum IsolationMode {
    /// One lease at a time in a pod.
    #[default]
    PodPerLease,
}

/// A container daemon for the run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContainers {
    /// `None`, the only mode served.
    pub mode: ContainersMode,
}

/// The container modes served. A closed enum: `Build` and `Engine` (AD-043) need a namespace of their own first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ContainersMode {
    /// No daemon.
    #[default]
    None,
}

/// The files of a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, KubeSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunStorage {
    /// `PodVolume`, the only mode served.
    #[serde(default)]
    pub mode: StorageMode,

    /// Where the volume is mounted, an absolute path. It cannot change: the files of a parked run name it.
    #[serde(default = "work")]
    #[schemars(length(max = 253))]
    #[x_kube(validation = Rule::new("self.startsWith('/')").message("storage.mountPath is an absolute path: it starts with `/`"))]
    #[x_kube(validation = Rule::new("self == oldSelf").message("storage.mountPath cannot change"))]
    pub mount_path: String,

    /// The volume each pod gets, made and deleted with it.
    pub pod_volume: PodVolume,
}

fn work() -> String {
    "/work".to_owned()
}

/// The storage modes served. A closed enum: `SharedClaim` (AD-038) is not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum StorageMode {
    /// One `ReadWriteOnce` volume for each pod (AD-045).
    #[default]
    PodVolume,
}

/// A pod's own volume. A change is for the pods made after it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, KubeSchema)]
#[serde(rename_all = "camelCase")]
pub struct PodVolume {
    /// The StorageClass, which also says how the volume is replicated. Absent: the cluster's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 253))]
    pub storage_class_name: Option<String>,

    /// Its size, in whole `Mi`, `Gi` or `Ti`.
    #[schemars(length(max = 16))]
    #[x_kube(validation = Rule::new("self.matches('^[1-9][0-9]*(Mi|Gi|Ti)$')").message("storage.podVolume.size is a whole number of Mi, Gi or Ti, such as 20Gi"))]
    pub size: String,
}

/// Where the pods may go.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct RunScheduling {
    /// Labels a node must have, at most 16.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(extend("maxProperties" = 16))]
    pub node_selector: BTreeMap<String, String>,

    /// Taints the pods accept, at most 16.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 16))]
    pub tolerations: Vec<Toleration>,
}

/// The user and groups of the run container, never root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct RunSecurity {
    /// The user.
    #[schemars(range(min = 1))]
    pub run_as_user: i64,
    /// The group.
    #[schemars(range(min = 1))]
    pub run_as_group: i64,
    /// The group of the volume's files.
    #[schemars(range(min = 1))]
    pub fs_group: i64,
}

impl Default for RunSecurity {
    fn default() -> Self {
        Self {
            run_as_user: 10_001,
            run_as_group: 10_001,
            fs_group: 10_001,
        }
    }
}

/// Who may lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Requester {
    /// A ServiceAccount of the same namespace.
    #[schemars(length(min = 1, max = 253))]
    pub service_account: String,
}

/// What the operator observed of a pool.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunEnvironmentStatus {
    /// The `metadata.generation` the operator last judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_generation: Option<i64>,

    /// The pods, counted.
    #[serde(default)]
    pub pods: PodCounts,

    /// The leases, counted.
    #[serde(default)]
    pub leases: LeaseCounts,

    /// `Ready` and `Saturated`.
    #[serde(default)]
    pub conditions: Vec<Condition>,
}

/// The pods of a pool, by state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct PodCounts {
    /// All of them.
    pub total: u32,
    /// Ready, and serving no lease.
    pub free: u32,
    /// Serving a lease.
    pub leased: u32,
    /// Not ready yet.
    pub starting: u32,
}

/// The leases of a pool, by state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct LeaseCounts {
    /// Waiting for a pod.
    pub pending: u32,
    /// Holding one.
    pub bound: u32,
}

/// Condition types and reasons of a `RunEnvironment`.
pub mod run_environment_condition {
    /// The pool can make pods.
    pub const READY: &str = "Ready";
    /// It can.
    pub const RECONCILED: &str = "Reconciled";
    /// It asks for what the deployment does not offer. Leases that have a pod keep it, and no pod is made.
    pub const CONFIG_INVALID: &str = "ConfigInvalid";
    /// The cluster refused a pod or what the pods share: a quota is full, a policy says no, or a name is taken.
    pub const REFUSED: &str = "Refused";
    /// More leases wait than the pool has or may make pods for.
    pub const SATURATED: &str = "Saturated";
    /// They do.
    pub const POOL_FULL: &str = "PoolFull";
    /// They don't.
    pub const CAPACITY_AVAILABLE: &str = "CapacityAvailable";
}
