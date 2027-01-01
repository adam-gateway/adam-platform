//! `plan`: what a pool of run pods needs next (§59b, AD-034 to AD-037).
//!
//! It is pure: the caller hands in the pool's policy, what it saw and the time, and applies the [`Action`]s in order. No
//! state is kept between two calls, so an operator that stops half-way plans again from what the cluster holds.
//!
//! Three rules hold everything up:
//!
//! - **A pod serves one owner in its life.** Its first lease binds it, and it is deleted rather than given to another.
//! - **The pod records its lease, and that record is the truth.** The pod is written first and the lease's status second, so a
//!   stop between the two is repaired by the next plan.
//! - **Only a clean release keeps a pod.** After any other end the pod is deleted, and the lease goes once its pod is gone.
//!
//! **Read the leases first and the pods second**, both from the API server or both as fresh. The other order can show a
//! lease that is `Bound` with a pod that does not record it yet, which reads as a lost pod.

use std::collections::{BTreeMap, BTreeSet};

use aap_api::{LeaseOwner, LeasePhase, OwnerKind, RunEnvironmentSpec};
use aap_ports::{RunPod, RunPodPhase};

/// Seconds an ended lease stays, so that its holder can read why it ended.
pub const KEEP_ENDED_SECONDS: i64 = 600;

/// What a pool allows, from its `RunEnvironment`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolPolicy {
    /// The most pods, whatever their state.
    pub max_pods: u32,
    /// Ready pods kept that no owner has used yet.
    pub min_warm: u32,
    /// Seconds a free pod stays.
    pub idle_ttl: i64,
    /// Seconds without a renewal after which a lease expires.
    pub lease_ttl: i64,
    /// Seconds a lease may hold a pod.
    pub max_duration: i64,
    /// Repositories a lease may name when it asks for a pod.
    pub max_repos: usize,
    /// The ServiceAccounts that may lease.
    pub requesters: BTreeSet<String>,
    /// The digest of what a pod is made from. A free pod with another digest is replaced.
    pub digest: String,
}

impl PoolPolicy {
    /// The policy a `RunEnvironment` declares, for pods made from `digest`.
    #[must_use]
    pub fn of(spec: &RunEnvironmentSpec, digest: impl Into<String>) -> Self {
        Self {
            max_pods: spec.pool.max_pods,
            min_warm: spec.pool.min_warm,
            idle_ttl: spec.pool.idle_ttl_seconds.into(),
            lease_ttl: spec.lease.ttl_seconds.into(),
            max_duration: spec.lease.max_duration_seconds.into(),
            max_repos: spec.lease.max_repos as usize,
            requesters: spec
                .requesters
                .iter()
                .map(|r| r.service_account.clone())
                .collect(),
            digest: digest.into(),
        }
    }
}

/// Where a pod is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PodState {
    /// Made, and not ready.
    Starting,
    /// It can serve.
    Ready,
    /// Being deleted. It still counts against the pool.
    Terminating,
    /// Evicted, failed, on a node that is gone, or not ready in the time its maker allows.
    Lost,
}

/// A pod of the pool, as observed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolPod {
    /// Its number, the last part of its name.
    pub ordinal: u32,
    /// Its uid.
    pub uid: String,
    /// Its state.
    pub state: PodState,
    /// The owner its first lease bound it to.
    pub owner: Option<LeaseOwner>,
    /// The uid of the lease it records.
    pub lease: Option<String>,
    /// What it was made from.
    pub digest: String,
    /// Since when it is free: when it became ready, or when its last lease was released. `None` reads as just now.
    pub free_since: Option<i64>,
}

impl PoolPod {
    /// What a provider saw, as the plan reads it, and the time at which a pod that is not ready counts as lost.
    ///
    /// A pod whose owner nobody can read is lost too: it may hold somebody's files, so it goes to nobody.
    #[must_use]
    pub fn of(pod: &RunPod, ready_timeout: i64, now: i64) -> (Self, Option<i64>) {
        let (mut state, since, deadline) = match pod.phase {
            RunPodPhase::NotReady { since } => {
                let deadline = since.saturating_add(ready_timeout);
                if deadline <= now {
                    (PodState::Lost, None, None)
                } else {
                    (PodState::Starting, None, Some(deadline))
                }
            }
            RunPodPhase::Ready { since } => (PodState::Ready, Some(since), None),
            RunPodPhase::Terminating => (PodState::Terminating, None, None),
            RunPodPhase::Ended => (PodState::Lost, None, None),
        };
        let owner = pod.owner.as_ref().and_then(|o| {
            let kind = match o.kind.as_str() {
                "User" => OwnerKind::User,
                "Org" => OwnerKind::Org,
                _ => return None,
            };
            Some(LeaseOwner {
                kind,
                id: o.id.clone(),
            })
        });
        if pod.owner.is_some() && owner.is_none() && state != PodState::Terminating {
            state = PodState::Lost;
        }
        let pod = Self {
            ordinal: pod.ordinal,
            uid: pod.id.uid.clone(),
            state,
            owner,
            lease: pod.lease.clone(),
            digest: pod.digest.clone(),
            free_since: pod.freed_at.or(since),
        };
        (pod, deadline)
    }
}

/// A lease on the pool, as observed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolLease {
    /// Its uid: a lease made again under the same name is another lease.
    pub uid: String,
    /// When it was created. Leases are served in this order.
    pub created: i64,
    /// Whom the work is for.
    pub owner: LeaseOwner,
    /// How many repositories it names.
    pub repos: usize,
    /// The ServiceAccount that asked, when the caller could prove it. `None` is refused.
    pub requester: Option<String>,
    /// `status.phase`.
    pub phase: Option<LeasePhase>,
    /// When the operator last saw a new renewal, by its own clock.
    pub renewal_seen: Option<i64>,
    /// `status.boundAt`.
    pub bound_at: Option<i64>,
    /// `status.endedAt`.
    pub ended_at: Option<i64>,
    /// It has a deletion timestamp, and waits for its finalizer.
    pub deleting: bool,
    /// Its holder says that it stopped every process and wiped the directory.
    pub cleaned: bool,
}

/// Why a pod is deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteReason {
    /// It can serve nobody.
    Lost,
    /// Its lease ended without a clean release.
    Unclean,
    /// The lease it records does not exist.
    Orphaned,
    /// It is free, and made from something else than the pool says now.
    Stale,
    /// It is free, and the pool may have fewer pods than it has.
    OverLimit,
    /// It is free and bound to an owner, and another owner waits.
    MakeRoom,
    /// It was free for too long.
    Idle,
}

/// Why a lease ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// Its holder stopped renewing.
    NotRenewed,
    /// It held its pod for as long as a lease may.
    MaxDuration,
    /// Its pod is gone.
    PodLost,
    /// Who asked is not in `requesters`, or is not known.
    RequesterNotAllowed,
    /// It names more repositories than the pool allows.
    TooManyRepos,
}

impl EndReason {
    /// The phase the lease gets.
    #[must_use]
    pub const fn phase(self) -> LeasePhase {
        match self {
            Self::NotRenewed | Self::MaxDuration => LeasePhase::Expired,
            Self::PodLost => LeasePhase::Failed,
            Self::RequesterNotAllowed | Self::TooManyRepos => LeasePhase::Denied,
        }
    }
}

/// One step. Each is safe to repeat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Write the lease and its owner on the pod, then `Bound` on the lease.
    Assign {
        /// The lease's uid.
        lease: String,
        /// The pod's uid.
        pod: String,
    },
    /// Take the lease off the pod, and note the time. The pod keeps its owner.
    Free {
        /// The pod's uid.
        pod: String,
    },
    /// Make a pod that nobody owns.
    Create {
        /// Its number.
        ordinal: u32,
    },
    /// Delete a pod, with its uid as the precondition.
    DeletePod {
        /// The pod's uid.
        pod: String,
        /// Why.
        reason: DeleteReason,
    },
    /// Write the lease's end and its time. Its pod is deleted by the next plan.
    End {
        /// The lease's uid.
        lease: String,
        /// Why.
        reason: EndReason,
    },
    /// Remove the finalizer: no pod records this lease any more.
    Release {
        /// The lease's uid.
        lease: String,
    },
    /// Delete a lease that ended long enough ago.
    Forget {
        /// The lease's uid.
        lease: String,
    },
}

/// What to do now, and when to look again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The steps, in order.
    pub actions: Vec<Action>,
    /// The leases that wait for a pod, by uid, in the order they will be served.
    pub waiting: Vec<String>,
    /// More leases wait than the pool has or may make pods for.
    pub saturated: bool,
    /// When time alone changes the plan next. `None`: only an event can.
    pub look_again_at: Option<i64>,
}

/// What a pool needs next.
#[must_use]
pub fn plan(policy: &PoolPolicy, pods: &[PoolPod], leases: &[PoolLease], now: i64) -> Plan {
    let mut work = Work {
        policy,
        now,
        pods: pods.iter().collect(),
        going: BTreeSet::new(),
        plan: Plan::default(),
    };
    work.pods.sort_by_key(|p| p.ordinal);
    let mut leases: Vec<&PoolLease> = leases.iter().collect();
    leases.sort_by(|a, b| (a.created, &a.uid).cmp(&(b.created, &b.uid)));

    let waiting = work.judge_leases(&leases);
    work.judge_pods(&leases);
    let waiting = work.serve(waiting);
    work.size(&waiting);
    work.plan.waiting = waiting.into_iter().map(|l| l.uid.clone()).collect();
    work.plan
}

struct Work<'a> {
    policy: &'a PoolPolicy,
    now: i64,
    pods: Vec<&'a PoolPod>,
    /// Pods that are leaving, or that this plan deletes, frees or assigns: no later step may use them.
    going: BTreeSet<&'a str>,
    plan: Plan,
}

impl<'a> Work<'a> {
    /// Whether `since + after` has passed. If not, the plan is looked at again then.
    fn due(&mut self, since: i64, after: i64) -> bool {
        let at = since.saturating_add(after);
        if at <= self.now {
            return true;
        }
        let next = self.plan.look_again_at.map_or(at, |t| t.min(at));
        self.plan.look_again_at = Some(next);
        false
    }

    fn delete(&mut self, pod: &'a PoolPod, reason: DeleteReason) {
        if pod.state != PodState::Terminating && self.going.insert(&pod.uid) {
            self.plan.actions.push(Action::DeletePod {
                pod: pod.uid.clone(),
                reason,
            });
        }
    }

    fn end(&mut self, lease: &PoolLease, reason: EndReason) {
        self.plan.actions.push(Action::End {
            lease: lease.uid.clone(),
            reason,
        });
    }

    /// Ends, frees and releases what is due. Gives the leases that need a pod, in order.
    fn judge_leases(&mut self, leases: &[&'a PoolLease]) -> Vec<&'a PoolLease> {
        let mut waiting = Vec::new();
        for &lease in leases {
            let recorded: Vec<&'a PoolPod> = self
                .pods
                .iter()
                .copied()
                .filter(|p| p.lease.as_deref() == Some(lease.uid.as_str()))
                .collect();
            let ended = matches!(
                lease.phase,
                Some(LeasePhase::Expired | LeasePhase::Failed | LeasePhase::Denied)
            );
            if lease.deleting || ended {
                self.wind_down(lease, &recorded);
                continue;
            }
            let pod = recorded
                .iter()
                .copied()
                .find(|p| matches!(p.state, PodState::Starting | PodState::Ready));
            let bound = lease.phase == Some(LeasePhase::Bound);
            if let Some(reason) = self.end_of(lease, bound, pod.is_some()) {
                self.end(lease, reason);
            } else if !bound {
                match pod {
                    // The pod was written and the lease was not: the operator stopped between the two.
                    Some(pod) => self.assign(lease, pod),
                    None => waiting.push(lease),
                }
            }
        }
        waiting
    }

    /// A lease that is over: its pod goes first, then the lease.
    fn wind_down(&mut self, lease: &PoolLease, recorded: &[&'a PoolPod]) {
        for &pod in recorded {
            let clean = lease.deleting
                && lease.cleaned
                && lease.phase == Some(LeasePhase::Bound)
                && pod.state == PodState::Ready;
            if !clean {
                self.delete(pod, DeleteReason::Unclean);
            } else if self.going.insert(&pod.uid) {
                self.plan.actions.push(Action::Free {
                    pod: pod.uid.clone(),
                });
            }
        }
        if !recorded.is_empty() {
            return;
        }
        let uid = lease.uid.clone();
        if lease.deleting {
            self.plan.actions.push(Action::Release { lease: uid });
        } else if self.due(lease.ended_at.unwrap_or(lease.created), KEEP_ENDED_SECONDS) {
            self.plan.actions.push(Action::Forget { lease: uid });
        }
    }

    /// Why a live lease must end now, if it must. Who asks and for how much is judged before it has a pod, never after:
    /// a changed pool does not take a pod from work that runs.
    fn end_of(&mut self, lease: &PoolLease, bound: bool, has_pod: bool) -> Option<EndReason> {
        if !bound {
            let allowed = lease
                .requester
                .as_ref()
                .is_some_and(|r| self.policy.requesters.contains(r));
            if !allowed {
                return Some(EndReason::RequesterNotAllowed);
            }
            if lease.repos > self.policy.max_repos {
                return Some(EndReason::TooManyRepos);
            }
        } else if !has_pod {
            return Some(EndReason::PodLost);
        }
        let alive = lease.renewal_seen.unwrap_or(lease.created);
        if self.due(alive, self.policy.lease_ttl) {
            return Some(EndReason::NotRenewed);
        }
        if let Some(at) = lease.bound_at
            && self.due(at, self.policy.max_duration)
        {
            return Some(EndReason::MaxDuration);
        }
        None
    }

    fn assign(&mut self, lease: &PoolLease, pod: &'a PoolPod) {
        // A pod that is not ready keeps the lease it records, and is not offered to another.
        if self.going.insert(&pod.uid) && pod.state == PodState::Ready {
            self.plan.actions.push(Action::Assign {
                lease: lease.uid.clone(),
                pod: pod.uid.clone(),
            });
        }
    }

    /// Deletes the pods that can serve nobody, whatever is asked for.
    fn judge_pods(&mut self, leases: &[&PoolLease]) {
        let known: BTreeSet<&str> = leases.iter().map(|l| l.uid.as_str()).collect();
        for pod in self.pods.clone() {
            match &pod.lease {
                _ if pod.state == PodState::Lost => self.delete(pod, DeleteReason::Lost),
                Some(lease) if !known.contains(lease.as_str()) => {
                    self.delete(pod, DeleteReason::Orphaned);
                }
                None if pod.digest != self.policy.digest => self.delete(pod, DeleteReason::Stale),
                _ => {}
            }
        }
    }

    /// The pods that serve no lease and that no step has touched, the longest idle first.
    fn free(&self, wanted: impl Fn(&PoolPod) -> bool) -> Vec<&'a PoolPod> {
        let mut free: Vec<&'a PoolPod> = self
            .pods
            .iter()
            .copied()
            .filter(|p| p.lease.is_none() && !self.going.contains(p.uid.as_str()))
            .filter(|p| matches!(p.state, PodState::Starting | PodState::Ready) && wanted(p))
            .collect();
        free.sort_by_key(|p| p.free_since.unwrap_or(self.now));
        free
    }

    /// Ready, and no owner has used it.
    fn unused(&self) -> Vec<&'a PoolPod> {
        self.free(|p| p.owner.is_none() && p.state == PodState::Ready)
    }

    /// On its way, and nobody's. A pod that has an owner and is not ready is on its way for that owner only.
    fn starting(&self) -> Vec<&'a PoolPod> {
        self.free(|p| p.owner.is_none() && p.state == PodState::Starting)
    }

    /// Bound to an owner.
    fn owned(&self) -> Vec<&'a PoolPod> {
        self.free(|p| p.owner.is_some())
    }

    /// How many pods stay after this plan.
    fn staying(&self) -> usize {
        let deleted = |uid: &str| {
            self.plan
                .actions
                .iter()
                .any(|a| matches!(a, Action::DeletePod { pod, .. } if pod == uid))
        };
        self.pods
            .iter()
            .filter(|p| p.state != PodState::Terminating && !deleted(&p.uid))
            .count()
    }

    /// Gives the free pods out: the owner's own first, the one used last, so that the others go idle. Gives back the
    /// leases that still wait.
    fn serve(&mut self, waiting: Vec<&'a PoolLease>) -> Vec<&'a PoolLease> {
        let mut left = Vec::new();
        let mut by_owner: BTreeMap<&LeaseOwner, Vec<&'a PoolPod>> = BTreeMap::new();
        for pod in self.owned() {
            if let Some(owner) = &pod.owner
                && pod.state == PodState::Ready
            {
                by_owner.entry(owner).or_default().push(pod);
            }
        }
        for lease in waiting {
            match by_owner.get_mut(&lease.owner).and_then(Vec::pop) {
                Some(pod) => self.assign(lease, pod),
                None => left.push(lease),
            }
        }
        let mut unused = self.unused().into_iter();
        left.retain(|lease| match unused.next() {
            Some(pod) => {
                self.assign(lease, pod);
                false
            }
            None => true,
        });
        left
    }

    /// Makes and deletes pods, so that the pool has what is asked for and no more.
    fn size(&mut self, waiting: &[&PoolLease]) {
        let max = self.policy.max_pods as usize;
        // The pool was made smaller: free pods go, the owned ones first.
        let over = self.staying().saturating_sub(max);
        let free = [self.owned(), self.unused(), self.starting()];
        for pod in free.into_iter().flatten().take(over) {
            self.delete(pod, DeleteReason::OverLimit);
        }

        // What is asked for, less what is on its way. An owner that waits has no free pod left, so every owned one is
        // somebody else's.
        let starting = self.starting().len();
        let missing = waiting.len().saturating_sub(starting);
        let short = (self.staying() + missing).saturating_sub(max);
        for pod in self.owned().into_iter().take(short) {
            self.delete(pod, DeleteReason::MakeRoom);
        }

        // A pod that leaves still counts until it is gone.
        let room = max.saturating_sub(self.pods.len());
        let for_leases = missing.min(room);
        self.plan.saturated = missing > for_leases;

        let min_warm = self.policy.min_warm as usize;
        let mut unused = self.unused();
        let warm = unused.len() + starting.saturating_sub(waiting.len());
        // A pod that is not kept for `minWarm` leaves once it was free for long enough.
        unused.truncate(warm.saturating_sub(min_warm));
        for pod in self.owned().into_iter().chain(unused) {
            if self.due(pod.free_since.unwrap_or(self.now), self.policy.idle_ttl) {
                self.delete(pod, DeleteReason::Idle);
            }
        }

        let for_warmth = min_warm.saturating_sub(warm).min(room - for_leases);
        let used: BTreeSet<u32> = self.pods.iter().map(|p| p.ordinal).collect();
        let ordinals = (0..self.policy.max_pods).filter(|n| !used.contains(n));
        for ordinal in ordinals.take(for_leases + for_warmth) {
            self.plan.actions.push(Action::Create { ordinal });
        }
    }
}
