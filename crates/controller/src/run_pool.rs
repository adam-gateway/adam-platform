//! The controller of the run pools (§59b, AD-034): one pass over a `RunEnvironment`, its leases and its pods.
//!
//! What the pool needs next is [`aap_domain::run_pool::plan`]'s to say, and how a pod is made is the
//! [`RunPodProvider`]'s. A pass reads, asks the plan, does what it says in order, and writes what came of it.
//!
//! Three orders matter:
//!
//! * **The leases are read before the pods**, both from the API server. The plan's own page says why.
//! * **A lease is written on its pod before the lease says `Bound`.** A stop between the two is repaired by the next pass.
//! * **A renewal is judged by this clock**: when a pass first sees a new `renewedAt`, never by what the holder wrote.
//!
//! A `RunEnvironment` that asks for what the deployment does not offer gets no new pod, and takes none from work that runs.
//!
//! Who asked for a lease is read from the **holder's pod**: its ServiceAccount, when the pod has the uid the lease names. The
//! API server keeps a holder honest about the pod it names (the chart's admission policy). Without that policy a lease could
//! name somebody else's pod, so the chart never turns this controller on without it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aap_api::{
    LeaseCounts, LeasePhase, PodCounts, RUN_CLEANED_ANNOTATION, RunEnvironment,
    RunEnvironmentStatus, RunLease, RunLeaseStatus, SeenRenewal,
    run_environment_condition as env_c, run_lease_condition as lease_c,
};
use aap_domain::run_pool::{
    Action as Step, DeleteReason, EndReason, Plan, PodState, PoolLease, PoolPod, PoolPolicy, plan,
};
use aap_domain::{RunPodSettings, pool_spec};
use aap_ports::{
    RunPod, RunPodError, RunPodLease, RunPodOwner, RunPodProvider, RunPoolId, RunPoolSpec,
};
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;
use k8s_openapi::jiff::Timestamp;
use kube::api::{DeleteParams, ListParams, Patch, PatchParams, Preconditions};
use kube::runtime::controller::Action;
use kube::{Api, Resource, ResourceExt};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::context::{Clock, FIELD_MANAGER, Retries, failed, system_clock};
use crate::error::Error;
use crate::metrics::{Metrics, name};
use crate::pass::bounded;
use crate::shared::condition;

/// The controller's name in the metrics.
const CONTROLLER: &str = "runenvironment";

/// The finalizer of a `RunEnvironment` and of a `RunLease`.
pub(crate) const FINALIZER: &str = "agents.vymalo.com/run-pool";

/// How often a pool is looked at with nothing having signalled.
pub const RUN_POOL_RESYNC: Duration = Duration::from_secs(60);

/// How soon after a pass that changed something.
const AGAIN: Duration = Duration::from_secs(1);

/// What makes the pods, and what the deployment offers them.
#[derive(Clone)]
pub struct RunPools {
    /// Makes and marks the pods.
    pub provider: Arc<dyn RunPodProvider>,
    /// The deployment's settings of run pods: the size classes, the images, the nodes.
    pub settings: Arc<RunPodSettings>,
}

/// What the controller needs.
pub struct RunPoolContext {
    client: kube::Client,
    metrics: Arc<Metrics>,
    pools: RunPools,
    clock: Clock,
    retries: Retries,
    pass_timeout: Duration,
    tracer: aap_trace::Tracer,
}

impl RunPoolContext {
    /// A context with the real clock and the default limit on a pass.
    pub fn new(client: kube::Client, metrics: Arc<Metrics>, pools: RunPools) -> Self {
        Self {
            client,
            metrics,
            pools,
            clock: system_clock(),
            retries: Retries::default(),
            pass_timeout: crate::options::PASS_TIMEOUT,
            tracer: aap_trace::Tracer::off(),
        }
    }

    /// Make a span of every pass with `tracer` (K5). Off by default.
    #[must_use]
    pub fn with_tracer(mut self, tracer: aap_trace::Tracer) -> Self {
        self.tracer = tracer;
        self
    }

    /// Cut a pass short after `limit`.
    #[must_use]
    pub fn with_pass_timeout(mut self, limit: Duration) -> Self {
        self.pass_timeout = limit;
        self
    }

    /// Take the time from `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }
}

/// A lease and the status it will have.
struct Held {
    lease: RunLease,
    status: RunLeaseStatus,
    requester: Option<String>,
}

impl Held {
    fn ended(&self) -> bool {
        matches!(
            self.status.phase,
            Some(LeasePhase::Expired | LeasePhase::Failed | LeasePhase::Denied)
        )
    }

    fn assigned(&mut self, status: &str, reason: &str, message: &str, now: &Time) {
        self.status.conditions = vec![condition(
            &self.status.conditions,
            lease_c::ASSIGNED,
            status,
            reason,
            message.to_owned(),
            self.lease.meta().generation,
            now,
        )];
    }

    fn observed(&self, uid: &str, created: i64) -> PoolLease {
        let at = |t: &Option<Time>| t.as_ref().map(seconds);
        PoolLease {
            uid: uid.to_owned(),
            created,
            owner: self.lease.spec.owner.clone(),
            repos: self.lease.spec.repos.len(),
            requester: self.requester.clone(),
            phase: self.status.phase,
            renewal_seen: self.status.renewal.as_ref().map(|r| seconds(&r.seen_at)),
            bound_at: at(&self.status.bound_at),
            ended_at: at(&self.status.ended_at),
            deleting: self.lease.meta().deletion_timestamp.is_some(),
            cleaned: self
                .lease
                .annotations()
                .get(RUN_CLEANED_ANNOTATION)
                .is_some_and(|v| v == "true"),
        }
    }
}

fn seconds(t: &Time) -> i64 {
    t.0.as_second()
}

fn time(seconds: i64) -> Option<Time> {
    Timestamp::from_second(seconds).ok().map(Time)
}

/// Why no pod is made now.
struct Blocked {
    reason: &'static str,
    message: String,
}

struct Pass<'a> {
    ctx: &'a RunPoolContext,
    namespace: String,
    now: Time,
}

impl Pass<'_> {
    fn leases(&self) -> Api<RunLease> {
        Api::namespaced(self.ctx.client.clone(), &self.namespace)
    }

    /// The leases on the pool, each with the finalizer, and with a renewal noted if there is a new one.
    async fn read_leases(&self, pool: &str) -> Result<BTreeMap<String, Held>, Error> {
        let api = self.leases();
        let mut out = BTreeMap::new();
        for lease in api.list(&ListParams::default()).await?.items {
            if lease.spec.environment_ref.name != pool {
                continue;
            }
            let Some(uid) = lease.uid() else {
                return Err(Error::Malformed("a RunLease has no uid"));
            };
            let lease = if lease.meta().deletion_timestamp.is_none() {
                match add_finalizer(&api, lease).await {
                    Ok(lease) => lease,
                    // Gone since the list. One that only changed ends the pass: skipped, its pod would look like nobody's.
                    Err(kube::Error::Api(s)) if s.code == 404 => continue,
                    Err(e) => return Err(e.into()),
                }
            } else {
                lease
            };
            let mut status = lease.status.clone().unwrap_or_default();
            let renewed_at = lease.spec.renewed_at.clone();
            if status
                .renewal
                .as_ref()
                .is_none_or(|r| r.renewed_at != renewed_at)
            {
                status.renewal = Some(SeenRenewal {
                    renewed_at,
                    seen_at: self.now.clone(),
                });
            }
            let mut held = Held {
                lease,
                status,
                requester: None,
            };
            let judged = held.status.phase == Some(LeasePhase::Bound) || held.ended();
            if !judged && held.lease.meta().deletion_timestamp.is_none() {
                held.requester = self.requester(&held.lease).await?;
            }
            out.insert(uid, held);
        }
        Ok(out)
    }

    /// The ServiceAccount of the pod that holds the lease. `None`: no such pod, or another one under its name.
    async fn requester(&self, lease: &RunLease) -> Result<Option<String>, Error> {
        let holder = &lease.spec.holder;
        let pods: Api<Pod> = Api::namespaced(self.ctx.client.clone(), &self.namespace);
        let pod = pods.get_opt(&holder.name).await?;
        Ok(pod
            .filter(|p| p.metadata.uid.as_deref() == Some(holder.uid.as_str()))
            .map(|p| {
                p.spec
                    .and_then(|s| s.service_account_name)
                    .unwrap_or_else(|| "default".to_owned())
            }))
    }

    async fn write_lease(&self, held: &mut Held) -> Result<(), Error> {
        if held.lease.status.as_ref() == Some(&held.status) {
            return Ok(());
        }
        match self.write_status(&held.lease, &held.status).await {
            Ok(()) => {
                held.lease.status = Some(held.status.clone());
                Ok(())
            }
            Err(kube::Error::Api(s)) if s.code == 404 => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// The status as this operator's. The uid is the precondition: an object made again under the name is another.
    async fn write_status<K, S>(&self, object: &K, status: &S) -> Result<(), kube::Error>
    where
        K: Resource<Scope = kube::core::NamespaceResourceScope, DynamicType = ()>
            + Clone
            + DeserializeOwned
            + std::fmt::Debug,
        S: Serialize + Sync,
    {
        let api: Api<K> = Api::namespaced(self.ctx.client.clone(), &self.namespace);
        let name_of = object.name_any();
        let body = json!({
            "apiVersion": K::api_version(&()),
            "kind": K::kind(&()),
            "metadata": { "name": name_of, "uid": object.meta().uid },
            "status": status,
        });
        api.patch_status(
            &name_of,
            &PatchParams::apply(FIELD_MANAGER).force(),
            &Patch::Apply(&body),
        )
        .await?;
        self.ctx
            .metrics
            .inc(name::STATUS_PATCHES, &[("controller", CONTROLLER)]);
        Ok(())
    }

    /// The pool is being deleted: its leases end and go free, and its pods follow it by their owner reference.
    async fn wind_up(&self, env: &RunEnvironment) -> Result<Action, Error> {
        for lease in self.leases().list(&ListParams::default()).await?.items {
            if lease.spec.environment_ref.name != env.name_any() {
                continue;
            }
            let mut held = Held {
                status: lease.status.clone().unwrap_or_default(),
                lease,
                requester: None,
            };
            if !held.ended() {
                held.status.phase = Some(LeasePhase::Failed);
                held.status.ended_at = Some(self.now.clone());
                held.status.expires_at = None;
                held.assigned(
                    "False",
                    lease_c::ENVIRONMENT_GONE,
                    "the RunEnvironment was deleted",
                    &self.now,
                );
                self.write_lease(&mut held).await?;
            }
            remove_finalizer(&self.leases(), &held.lease).await?;
        }
        remove_finalizer(
            &Api::<RunEnvironment>::namespaced(self.ctx.client.clone(), &self.namespace),
            env,
        )
        .await?;
        Ok(Action::await_change())
    }

    /// Does what the plan says. Gives back whether anything changed, and what the cluster refused.
    async fn apply(
        &self,
        plan: &Plan,
        spec: Option<&RunPoolSpec>,
        pods: &[RunPod],
        leases: &mut BTreeMap<String, Held>,
        mount_path: &str,
    ) -> Result<(bool, Option<Blocked>), Error> {
        let provider = &self.ctx.pools.provider;
        let (mut changed, mut refused) = (false, None);
        let pod_of = |uid: &str| pods.iter().find(|p| p.id.uid == uid);
        for step in &plan.actions {
            let done = match step {
                Step::Assign { lease, pod } => {
                    let (Some(held), Some(pod)) = (leases.get_mut(lease), pod_of(pod)) else {
                        continue;
                    };
                    let owner = &held.lease.spec.owner;
                    let mark = RunPodLease {
                        uid: lease.clone(),
                        owner: RunPodOwner {
                            kind: match owner.kind {
                                aap_api::OwnerKind::User => "User",
                                aap_api::OwnerKind::Org => "Org",
                            }
                            .to_owned(),
                            id: owner.id.clone(),
                        },
                    };
                    let done = provider.assign(&pod.id, &mark).await;
                    if done.is_ok() {
                        let directory = format!(
                            "{}/{}",
                            mount_path.trim_end_matches('/'),
                            held.lease.name_any()
                        );
                        held.status.phase = Some(LeasePhase::Bound);
                        held.status.pod_name = Some(pod.id.name.clone());
                        held.status.pod_namespace = Some(self.namespace.clone());
                        held.status.directory = Some(directory);
                        held.status.bound_at = Some(self.now.clone());
                        held.assigned(
                            "True",
                            lease_c::POD_ASSIGNED,
                            "the lease has a pod",
                            &self.now,
                        );
                    }
                    done
                }
                Step::Free { pod } => match pod_of(pod) {
                    Some(pod) => provider.free(&pod.id, seconds(&self.now)).await,
                    None => continue,
                },
                Step::Create { ordinal } => match spec {
                    Some(spec) => provider.create(spec, *ordinal).await,
                    None => continue,
                },
                Step::DeletePod { pod, reason } => match pod_of(pod) {
                    Some(pod) => {
                        tracing::info!(pod = %pod.id.name, pool = %pod.id.pool, ?reason, "a run pod is deleted");
                        provider.delete(&pod.id).await
                    }
                    None => continue,
                },
                Step::End { lease, reason } => {
                    if let Some(held) = leases.get_mut(lease) {
                        end(held, *reason, &self.now);
                        self.write_lease(held).await?;
                    }
                    Ok(())
                }
                Step::Release { lease } => {
                    if let Some(held) = leases.remove(lease) {
                        remove_finalizer(&self.leases(), &held.lease).await?;
                    }
                    Ok(())
                }
                Step::Forget { lease } => {
                    if let Some(held) = leases.get(lease) {
                        self.forget(&held.lease).await?;
                    }
                    Ok(())
                }
            };
            match done {
                Ok(()) => changed = true,
                // The pod is not what was listed: the next pass reads it again.
                Err(RunPodError::Conflict(_)) => changed = true,
                Err(
                    e @ (RunPodError::Refused(_)
                    | RunPodError::Invalid(_)
                    | RunPodError::NameTaken(_)),
                ) => {
                    refused.get_or_insert(Blocked {
                        reason: env_c::REFUSED,
                        message: e.to_string(),
                    });
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok((changed, refused))
    }

    async fn forget(&self, lease: &RunLease) -> Result<(), Error> {
        let params = DeleteParams {
            preconditions: Some(Preconditions {
                uid: lease.uid(),
                resource_version: None,
            }),
            ..DeleteParams::default()
        };
        match self.leases().delete(&lease.name_any(), &params).await {
            Ok(_) => Ok(()),
            Err(kube::Error::Api(s)) if matches!(s.code, 404 | 409) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

fn end(held: &mut Held, reason: EndReason, now: &Time) {
    let (why, message) = match reason {
        EndReason::NotRenewed => (
            lease_c::NOT_RENEWED,
            "the holder stopped renewing the lease",
        ),
        EndReason::MaxDuration => (
            lease_c::MAX_DURATION,
            "the lease held its pod for as long as the RunEnvironment allows",
        ),
        EndReason::PodLost => (lease_c::POD_LOST, "the pod is gone, and its files with it"),
        EndReason::RequesterNotAllowed => (
            lease_c::REQUESTER_NOT_ALLOWED,
            "the ServiceAccount of the holder's pod is not in requesters, or the pod is not there",
        ),
        EndReason::TooManyRepos => (
            lease_c::TOO_MANY_REPOS,
            "the lease names more repositories than lease.maxRepos",
        ),
    };
    held.status.phase = Some(reason.phase());
    held.status.ended_at = Some(now.clone());
    held.status.expires_at = None;
    held.assigned("False", why, message, now);
}

/// Takes out of the plan what a pool that cannot make pods must not do: make one, give out one that may be made from what is
/// no longer allowed, or delete one to replace it.
fn hold_back(plan: &mut Plan, pods: &[PoolPod]) {
    plan.actions.retain(|step| match step {
        Step::Create { .. } => false,
        Step::DeletePod { reason, .. } => {
            !matches!(reason, DeleteReason::Stale | DeleteReason::MakeRoom)
        }
        // A pod that records the lease already is its own.
        Step::Assign { lease, pod } => pods
            .iter()
            .any(|p| p.uid == *pod && p.lease.as_ref() == Some(lease)),
        _ => true,
    });
}

async fn add_finalizer<K>(api: &Api<K>, object: K) -> Result<K, kube::Error>
where
    K: Resource + Clone + DeserializeOwned + Serialize + std::fmt::Debug,
{
    if object.finalizers().iter().any(|f| f == FINALIZER) {
        return Ok(object);
    }
    // As kube's own helper: test what was seen, so that nobody else's finalizer is overwritten.
    let ops = if object.finalizers().is_empty() {
        json!([
            {"op": "test", "path": "/metadata/finalizers", "value": null},
            {"op": "add", "path": "/metadata/finalizers", "value": [FINALIZER]},
        ])
    } else {
        json!([
            {"op": "test", "path": "/metadata/finalizers", "value": object.finalizers()},
            {"op": "add", "path": "/metadata/finalizers/-", "value": FINALIZER},
        ])
    };
    json_patch(api, &object, ops).await
}

async fn remove_finalizer<K>(api: &Api<K>, object: &K) -> Result<(), Error>
where
    K: Resource + Clone + DeserializeOwned + Serialize + std::fmt::Debug,
{
    let Some(at) = object.finalizers().iter().position(|f| f == FINALIZER) else {
        return Ok(());
    };
    let path = format!("/metadata/finalizers/{at}");
    let ops = json!([
        {"op": "test", "path": path, "value": FINALIZER},
        {"op": "remove", "path": path},
    ]);
    match json_patch(api, object, ops).await {
        Ok(_) => Ok(()),
        Err(kube::Error::Api(s)) if s.code == 404 => Ok(()),
        Err(e) => Err(e.into()),
    }
}

async fn json_patch<K>(api: &Api<K>, object: &K, ops: serde_json::Value) -> Result<K, kube::Error>
where
    K: Resource + Clone + DeserializeOwned + Serialize + std::fmt::Debug,
{
    let patch: kube::core::params::Patch<K> =
        Patch::Json(serde_json::from_value(ops).map_err(kube::Error::SerdeError)?);
    api.patch(&object.name_any(), &PatchParams::default(), &patch)
        .await
        .map_err(|e| match e {
            // A failed `test` is a 422: a lost race, not bad input.
            kube::Error::Api(mut s) if s.code == 422 => {
                s.code = 409;
                kube::Error::Api(s)
            }
            other => other,
        })
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The status of the pool, from what the pass read.
fn pool_status(
    env: &RunEnvironment,
    pods: &[PoolPod],
    leases: &BTreeMap<String, Held>,
    saturated: bool,
    blocked: Option<&Blocked>,
    now: &Time,
) -> RunEnvironmentStatus {
    let previous = env.status.clone().unwrap_or_default();
    let generation = env.meta().generation;
    let pods_where = |f: &dyn Fn(&PoolPod) -> bool| count(pods.iter().filter(|p| f(p)).count());
    let leases_in = |phase| {
        count(
            leases
                .values()
                .filter(|l| l.status.phase == Some(phase))
                .count(),
        )
    };
    let mk = |type_, yes: bool, reason, message: String| {
        let status = if yes { "True" } else { "False" };
        condition(
            &previous.conditions,
            type_,
            status,
            reason,
            message,
            generation,
            now,
        )
    };
    RunEnvironmentStatus {
        observed_generation: generation,
        pods: PodCounts {
            total: count(pods.len()),
            free: pods_where(&|p| p.state == PodState::Ready && p.lease.is_none()),
            leased: pods_where(&|p| p.lease.is_some()),
            starting: pods_where(&|p| p.state == PodState::Starting && p.lease.is_none()),
        },
        leases: LeaseCounts {
            pending: leases_in(LeasePhase::Pending),
            bound: leases_in(LeasePhase::Bound),
        },
        conditions: vec![
            match blocked {
                Some(b) => mk(env_c::READY, false, b.reason, b.message.clone()),
                None => mk(
                    env_c::READY,
                    true,
                    env_c::RECONCILED,
                    "the pool can make pods".to_owned(),
                ),
            },
            if saturated {
                mk(
                    env_c::SATURATED,
                    true,
                    env_c::POOL_FULL,
                    "more leases wait than the pool may have pods for".to_owned(),
                )
            } else {
                mk(
                    env_c::SATURATED,
                    false,
                    env_c::CAPACITY_AVAILABLE,
                    "every lease that waits has a pod coming".to_owned(),
                )
            },
        ],
    }
}

async fn pass(env: &RunEnvironment, ctx: &RunPoolContext) -> Result<Action, Error> {
    let (Some(namespace), Some(uid)) = (env.namespace(), env.uid()) else {
        return Err(Error::Malformed(
            "a RunEnvironment has no namespace or no uid",
        ));
    };
    let pass = Pass {
        ctx,
        now: (ctx.clock)(),
        namespace: namespace.clone(),
    };
    if env.meta().deletion_timestamp.is_some() {
        return pass.wind_up(env).await;
    }
    let environments: Api<RunEnvironment> = Api::namespaced(ctx.client.clone(), &namespace);
    add_finalizer(&environments, env.clone()).await?;

    let now = seconds(&pass.now);
    let id = RunPoolId {
        namespace,
        name: env.name_any(),
        uid,
    };
    let settings = &ctx.pools.settings;
    let provider = &ctx.pools.provider;
    let (spec, mut blocked) = match pool_spec(id.clone(), &env.spec, settings) {
        Ok(spec) => match provider.prepare(&spec).await {
            Ok(()) => (Some(spec), None),
            Err(e @ RunPodError::Unavailable(_)) => return Err(e.into()),
            Err(e) => (
                None,
                Some(Blocked {
                    reason: env_c::REFUSED,
                    message: e.to_string(),
                }),
            ),
        },
        Err(problems) => (
            None,
            Some(Blocked {
                reason: env_c::CONFIG_INVALID,
                message: problems.join("; "),
            }),
        ),
    };

    // The leases first: see the top of this file.
    let mut leases = pass.read_leases(&id.name).await?;
    let pods = provider.list(&id).await?;

    let timeout = i64::from(settings.ready_timeout_secs);
    let (seen, deadlines): (Vec<PoolPod>, Vec<Option<i64>>) =
        pods.iter().map(|p| PoolPod::of(p, timeout, now)).unzip();
    let digest = spec.as_ref().map(|s| s.digest.clone()).unwrap_or_default();
    let policy = PoolPolicy::of(&env.spec, digest);
    let observed: Vec<PoolLease> = leases
        .iter()
        .map(|(uid, l)| {
            let created = l.lease.creation_timestamp().as_ref().map_or(now, seconds);
            l.observed(uid, created)
        })
        .collect();
    let mut next = plan(&policy, &seen, &observed, now);
    if spec.is_none() {
        hold_back(&mut next, &seen);
    }
    let (changed, refused) = pass
        .apply(
            &next,
            spec.as_ref(),
            &pods,
            &mut leases,
            &env.spec.storage.mount_path,
        )
        .await?;
    blocked = blocked.or(refused);

    for held in leases.values_mut() {
        let deleting = held.lease.meta().deletion_timestamp.is_some();
        if !held.ended() && !deleting {
            if held.status.phase != Some(LeasePhase::Bound) {
                held.status.phase = Some(LeasePhase::Pending);
                let (reason, message) = if next.saturated {
                    (lease_c::POOL_FULL, "every pod the pool may have is in use")
                } else {
                    (lease_c::WAITING, "a pod is on its way")
                };
                held.assigned("False", reason, message, &pass.now);
            }
            held.status.expires_at = expiry(&held.status, &policy);
        }
        pass.write_lease(held).await?;
    }
    let status = pool_status(
        env,
        &seen,
        &leases,
        next.saturated,
        blocked.as_ref(),
        &pass.now,
    );
    if env.status.as_ref() != Some(&status) {
        pass.write_status(env, &status).await.map_err(|e| match e {
            kube::Error::Api(s) if s.code == 404 => Error::StatusNotServed {
                kind: CONTROLLER,
                name: env.name_any(),
            },
            other => other.into(),
        })?;
    }

    ctx.retries
        .succeeded(&format!("{}/{}", id.namespace, id.name));
    ctx.metrics.inc(
        name::RECONCILES,
        &[("controller", CONTROLLER), ("result", "ok")],
    );
    if changed {
        return Ok(Action::requeue(AGAIN));
    }
    let wait = deadlines
        .into_iter()
        .flatten()
        .chain(next.look_again_at)
        .min()
        .and_then(|at| u64::try_from(at - now).ok())
        .map_or(RUN_POOL_RESYNC, |s| {
            Duration::from_secs(s).clamp(AGAIN, RUN_POOL_RESYNC)
        });
    Ok(Action::requeue(wait))
}

/// When the lease ends if it is not renewed: no later than a lease may hold a pod.
fn expiry(status: &RunLeaseStatus, policy: &PoolPolicy) -> Option<Time> {
    let renewed = status.renewal.as_ref().map(|r| seconds(&r.seen_at))?;
    let by_renewal = renewed.saturating_add(policy.lease_ttl);
    let at = status.bound_at.as_ref().map_or(by_renewal, |b| {
        by_renewal.min(seconds(b).saturating_add(policy.max_duration))
    });
    time(at)
}

fn key(env: &RunEnvironment) -> String {
    format!("{}/{}", env.namespace().unwrap_or_default(), env.name_any())
}

/// One pass over a `RunEnvironment`.
///
/// # Errors
///
/// The API server or the provider could not be reached, or an object changed under the pass.
pub async fn reconcile_run_pool(
    env: Arc<RunEnvironment>,
    ctx: Arc<RunPoolContext>,
) -> Result<Action, Error> {
    bounded(
        CONTROLLER,
        &key(&env),
        ctx.pass_timeout,
        &ctx.metrics,
        &ctx.tracer,
        pass(&env, &ctx),
    )
    .await
}

/// The error policy of [`reconcile_run_pool`].
pub fn run_pool_error_policy(
    env: Arc<RunEnvironment>,
    err: &Error,
    ctx: Arc<RunPoolContext>,
) -> Action {
    failed(CONTROLLER, &key(&env), &ctx.retries, &ctx.metrics, err)
}
