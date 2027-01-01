//! `RunPodProvider`: makes, finds, marks and deletes the pods of a run pool (§59b, AD-034, AD-020).
//!
//! A pool is a `RunEnvironment`. What it needs next is decided by `aap_domain::run_pool`; a provider only does it, and holds
//! no rule of its own. This crate names no Kubernetes type.
//!
//! Four rules hold for every provider:
//!
//! * **Every call is safe to repeat.** A pod that exists is not made twice, and one that is gone is deleted already.
//! * **A pod is named by its uid too.** A pod made again under an old name is another pod: nothing meant for the old one
//!   reaches it.
//! * **A mark is not lost.** [`assign`](RunPodProvider::assign) and [`free`](RunPodProvider::free) are refused
//!   ([`RunPodError::Conflict`]) when the pod changed since it was listed.
//! * **What is not the pool's is never touched.** A name taken by something else is [`RunPodError::NameTaken`].

use std::collections::BTreeMap;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::{BoxError, Classify, ErrorClass, Peer, Placement, Resources, Security};

/// The longest name of a pool: a pod is `<pool>-run-<number>`, and its name is a DNS label.
pub const MAX_POOL_NAME: usize = 50;

/// Which pool: a `RunEnvironment` by namespace, name and uid. One made again under the same name is another pool.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunPoolId {
    /// The namespace, which the pods share.
    pub namespace: String,
    /// The name.
    pub name: String,
    /// The uid.
    pub uid: String,
}

impl std::fmt::Display for RunPoolId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.namespace, self.name)
    }
}

/// What a pool's pods are made from, and what holds for all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunPoolSpec {
    /// The pool.
    pub id: RunPoolId,
    /// The digest of `template`, kept on every pod.
    pub digest: String,
    /// The pods.
    pub template: RunPodTemplate,
    /// Where names are resolved. **It is all a pod may reach**: nothing reaches a pod, and a pod reaches nothing else.
    pub dns: Peer,
}

/// One pod of a pool. The rest is the provider's fixed hardening: no token, not root, no capability, no privilege
/// escalation, the runtime's default seccomp profile, and a volume that lives and dies with the pod.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunPodTemplate {
    /// The image.
    pub image: String,
    /// `IfNotPresent`, `Always` or `Never`.
    pub pull_policy: String,
    /// The container the commands run in.
    pub container: String,
    /// What keeps it running.
    pub command: Vec<String>,
    /// Its variables, never a secret.
    pub env: BTreeMap<String, String>,
    /// What it is given and may use.
    pub resources: Resources,
    /// Where the pod's volume is mounted.
    pub mount_path: String,
    /// The size of the volume (`20Gi`).
    pub volume_size: String,
    /// The storage class of the volume. `None`: the cluster's default.
    pub storage_class: Option<String>,
    /// The ids it runs as.
    pub security: Security,
    /// Whether the pod has a user namespace of its own.
    pub user_namespace: bool,
    /// The priority class.
    pub priority_class: String,
    /// The runtime class, when the deployment names one.
    pub runtime_class: Option<String>,
    /// Where it may run.
    pub placement: Placement,
    /// The account it runs as. `None`: one the provider makes for the pool. Its token is never mounted.
    pub service_account: Option<String>,
}

impl RunPoolSpec {
    /// Whether a provider may be asked about it.
    ///
    /// # Errors
    ///
    /// [`RunPodError::Invalid`] names the first fault.
    pub fn check(&self) -> Result<(), RunPodError> {
        let t = &self.template;
        let bad = |why: &str| Err(RunPodError::Invalid(why.to_owned()));
        let name = &self.id.name;
        let label = !name.is_empty()
            && !name.starts_with('-')
            && !name.ends_with('-')
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !label || name.len() > MAX_POOL_NAME {
            return Err(RunPodError::Invalid(format!(
                "the pool's name {name:?} is not a DNS label of at most {MAX_POOL_NAME} characters, and its pods are named after it"
            )));
        }
        if self.id.uid.is_empty() || self.digest.is_empty() {
            return bad("the pool has no uid or no digest");
        }
        if t.image.is_empty() || t.container.is_empty() || t.command.is_empty() {
            return bad("a run pod has an image, a container name and a command");
        }
        if !t.mount_path.starts_with('/') {
            return bad("the volume's mount path is not absolute");
        }
        if t.security.run_as_user <= 0 || t.security.run_as_group <= 0 || t.security.fs_group <= 0 {
            return bad("a run pod does not run as root");
        }
        for what in ["cpu", "memory", "ephemeral-storage"] {
            if !t.resources.limits.contains_key(what) {
                return Err(RunPodError::Invalid(format!(
                    "a run pod has a limit for {what}"
                )));
            }
        }
        if self.dns.pods.is_none() && self.dns.namespaces.is_none() && self.dns.cidr.is_none() {
            return bad("the resolver a run pod may reach is not named");
        }
        Ok(())
    }
}

/// A pod as it was when it was listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunPodRef {
    /// The pool it belongs to.
    pub pool: RunPoolId,
    /// Its name.
    pub name: String,
    /// Its uid.
    pub uid: String,
    /// The version that was read. Opaque.
    pub version: String,
}

/// Where a pod is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunPodPhase {
    /// It cannot serve, since this time (seconds since the epoch): it is on its way, or it stopped answering.
    NotReady {
        /// Since when.
        since: i64,
    },
    /// It serves, since this time.
    Ready {
        /// Since when.
        since: i64,
    },
    /// It is being deleted.
    Terminating,
    /// It ended, and will not come back.
    Ended,
}

/// The lease a pod records. The pod is where the truth is: a lease that says otherwise is out of date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunPodLease {
    /// The lease's uid.
    pub uid: String,
    /// Whom the pod is for, for good.
    pub owner: RunPodOwner,
}

/// Whom a pod is for: a kind and an id, neither read by a provider.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RunPodOwner {
    /// `User` or `Org`.
    pub kind: String,
    /// The id.
    pub id: String,
}

/// A pod of a pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunPod {
    /// Which pod.
    pub id: RunPodRef,
    /// Its number in the pool.
    pub ordinal: u32,
    /// Where it is in its life.
    pub phase: RunPodPhase,
    /// What it was made from.
    pub digest: String,
    /// The uid of the lease it records.
    pub lease: Option<String>,
    /// Whom it is for, once a lease had it.
    pub owner: Option<RunPodOwner>,
    /// When its last lease left it.
    pub freed_at: Option<i64>,
}

/// Makes the pods of run pools real.
pub trait RunPodProvider: Send + Sync {
    /// Makes or repairs what the pods of a pool share: their account and their network's limits. **Before the first pod.**
    fn prepare<'a>(&'a self, pool: &'a RunPoolSpec) -> BoxFuture<'a, Result<(), RunPodError>>;

    /// The pods of a pool, by number, read from the source and not from a cache.
    fn list<'a>(&'a self, pool: &'a RunPoolId) -> BoxFuture<'a, Result<Vec<RunPod>, RunPodError>>;

    /// Makes the pod `ordinal`, which serves nobody yet. One that exists is left as it is.
    fn create<'a>(
        &'a self,
        pool: &'a RunPoolSpec,
        ordinal: u32,
    ) -> BoxFuture<'a, Result<(), RunPodError>>;

    /// Writes a lease and its owner on a pod.
    fn assign<'a>(
        &'a self,
        pod: &'a RunPodRef,
        lease: &'a RunPodLease,
    ) -> BoxFuture<'a, Result<(), RunPodError>>;

    /// Takes the lease off a pod, and notes the time. The owner stays.
    fn free<'a>(&'a self, pod: &'a RunPodRef, at: i64) -> BoxFuture<'a, Result<(), RunPodError>>;

    /// Deletes a pod, and its volume with it. One that is gone, or another under its name: nothing happens.
    fn delete<'a>(&'a self, pod: &'a RunPodRef) -> BoxFuture<'a, Result<(), RunPodError>>;
}

/// Why a [`RunPodProvider`] call failed.
#[derive(Debug, thiserror::Error)]
pub enum RunPodError {
    /// The pool breaks a rule every provider relies on.
    #[error("invalid run pool: {0}")]
    Invalid(String),
    /// Something that is not the pool's has the name.
    #[error("{0} exists and is not this pool's")]
    NameTaken(String),
    /// The pod changed since it was listed, or is gone.
    #[error("the pod {0} changed meanwhile")]
    Conflict(String),
    /// The backend refused what was asked: a quota is full, or a policy says no.
    #[error("the backend refused: {0}")]
    Refused(String),
    /// The backend could not be reached, or failed for a reason that may pass.
    #[error("the run pod backend is unavailable")]
    Unavailable(#[source] BoxError),
}

impl Classify for RunPodError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Invalid(_) | Self::NameTaken(_) => ErrorClass::Invalid,
            Self::Conflict(_) => ErrorClass::Conflict,
            // A quota frees itself, and a policy is the deployment's to change.
            Self::Refused(_) | Self::Unavailable(_) => ErrorClass::Transient,
        }
    }
}
