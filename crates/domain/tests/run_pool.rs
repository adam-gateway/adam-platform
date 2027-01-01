//! The pool of run pods: each rule by a small case, and the invariants by a pool that lives through random events, with an
//! operator that may stop between any two writes.

#![allow(clippy::expect_used, clippy::unwrap_used)] // tests may

use std::collections::BTreeMap;

use aap_api::{LeaseOwner, LeasePhase, OwnerKind, RunEnvironmentSpec};
use aap_domain::run_pool::{
    Action, DeleteReason, EndReason, KEEP_ENDED_SECONDS, Plan, PodState, PoolLease, PoolPod,
    PoolPolicy, plan,
};
use aap_ports::{RunPod, RunPodOwner, RunPodPhase, RunPodRef, RunPoolId};
use proptest::prelude::*;

const NOW: i64 = 1_000_000;

fn policy(max_pods: u32, min_warm: u32) -> PoolPolicy {
    let spec: RunEnvironmentSpec = serde_json::from_value(serde_json::json!({
        "sizeClass": "small",
        "pool": { "maxPods": max_pods, "minWarm": min_warm },
        "storage": { "podVolume": { "size": "20Gi" } },
        "requesters": [{ "serviceAccount": "coder" }]
    }))
    .unwrap();
    PoolPolicy::of(&spec, "v1")
}

fn owner(id: &str) -> LeaseOwner {
    LeaseOwner {
        kind: OwnerKind::User,
        id: id.to_owned(),
    }
}

/// A ready pod, free since now, that nobody has used.
fn pod(ordinal: u32) -> PoolPod {
    PoolPod {
        ordinal,
        uid: format!("p{ordinal}"),
        state: PodState::Ready,
        owner: None,
        lease: None,
        digest: "v1".to_owned(),
        free_since: Some(NOW),
    }
}

fn owned(ordinal: u32, by: &str, free_since: i64) -> PoolPod {
    PoolPod {
        owner: Some(owner(by)),
        free_since: Some(free_since),
        ..pod(ordinal)
    }
}

/// The pod that serves `lease`.
fn serving(ordinal: u32, lease: &PoolLease) -> PoolPod {
    PoolPod {
        owner: Some(lease.owner.clone()),
        lease: Some(lease.uid.clone()),
        free_since: None,
        ..pod(ordinal)
    }
}

/// A new lease of this owner.
fn lease(uid: &str, by: &str) -> PoolLease {
    PoolLease {
        uid: uid.to_owned(),
        created: NOW,
        owner: owner(by),
        repos: 1,
        requester: Some("coder".to_owned()),
        phase: None,
        renewal_seen: None,
        bound_at: None,
        ended_at: None,
        deleting: false,
        cleaned: false,
    }
}

fn bound(uid: &str, by: &str) -> PoolLease {
    PoolLease {
        phase: Some(LeasePhase::Bound),
        bound_at: Some(NOW),
        ..lease(uid, by)
    }
}

fn assign(lease: &str, pod: u32) -> Action {
    Action::Assign {
        lease: lease.to_owned(),
        pod: format!("p{pod}"),
    }
}

fn delete(pod: u32, reason: DeleteReason) -> Action {
    Action::DeletePod {
        pod: format!("p{pod}"),
        reason,
    }
}

fn end(lease: &str, reason: EndReason) -> Action {
    Action::End {
        lease: lease.to_owned(),
        reason,
    }
}

fn actions(policy: &PoolPolicy, pods: &[PoolPod], leases: &[PoolLease]) -> Vec<Action> {
    plan(policy, pods, leases, NOW).actions
}

#[test]
fn a_pool_that_nobody_uses_does_nothing() {
    assert_eq!(plan(&policy(4, 0), &[], &[], NOW), Plan::default());
}

#[test]
fn a_lease_reuses_its_owners_pod_then_an_unused_one_then_gets_a_new_one() {
    let p = policy(4, 0);
    let pods = [pod(0), owned(1, "ann", NOW)];
    assert_eq!(actions(&p, &pods, &[lease("a", "ann")]), [assign("a", 1)]);
    assert_eq!(actions(&p, &pods, &[lease("b", "bob")]), [assign("b", 0)]);
    assert_eq!(
        actions(&p, &pods[1..], &[lease("b", "bob")]),
        [Action::Create { ordinal: 0 }]
    );
}

#[test]
fn the_pod_used_last_is_reused_so_that_the_others_go_idle() {
    let pods = [owned(0, "ann", NOW - 500), owned(1, "ann", NOW - 5)];
    assert_eq!(
        actions(&policy(4, 0), &pods, &[lease("a", "ann")]),
        [assign("a", 1)]
    );
}

#[test]
fn a_pod_on_its_way_is_counted_so_one_lease_makes_one_pod() {
    let starting = PoolPod {
        state: PodState::Starting,
        ..pod(0)
    };
    let made = plan(&policy(4, 0), &[starting], &[lease("a", "ann")], NOW);
    assert_eq!(made.actions, []);
    assert_eq!(made.waiting, ["a"]);
    assert!(!made.saturated);
}

#[test]
fn a_pod_that_restarts_for_its_owner_is_not_counted_for_another() {
    let restarting = PoolPod {
        state: PodState::Starting,
        ..owned(0, "ann", NOW)
    };
    assert_eq!(
        actions(&policy(4, 0), &[restarting], &[lease("b", "bob")]),
        [Action::Create { ordinal: 1 }]
    );
}

#[test]
fn leases_are_served_in_the_order_they_came() {
    let older = PoolLease {
        created: NOW - 10,
        ..lease("z", "zoe")
    };
    let made = plan(&policy(1, 0), &[pod(0)], &[lease("a", "ann"), older], NOW);
    assert_eq!(made.actions, [assign("z", 0)]);
    assert_eq!(made.waiting, ["a"]);
    assert!(made.saturated);
}

#[test]
fn a_full_pool_drops_the_longest_idle_pod_of_another_owner_and_waits_until_it_is_gone() {
    let p = policy(2, 0);
    let mut pods = [owned(0, "ann", NOW - 5), owned(1, "bob", NOW - 50)];
    let wants = [lease("c", "cid")];
    assert_eq!(
        actions(&p, &pods, &wants),
        [delete(1, DeleteReason::MakeRoom)]
    );
    pods[1].state = PodState::Terminating;
    let made = plan(&p, &pods, &wants, NOW);
    assert_eq!(made.actions, []);
    assert!(made.saturated);
    assert_eq!(
        actions(&p, &pods[..1], &wants),
        [Action::Create { ordinal: 1 }]
    );
}

#[test]
fn a_free_pod_goes_after_its_idle_time_and_not_before() {
    let p = policy(4, 0);
    let early = plan(&p, &[owned(0, "ann", NOW - 899)], &[], NOW);
    assert_eq!(early.actions, []);
    assert_eq!(early.look_again_at, Some(NOW + 1));
    for pod in [owned(0, "ann", NOW - 900), owned(0, "ann", NOW - 9000)] {
        assert_eq!(actions(&p, &[pod], &[]), [delete(0, DeleteReason::Idle)]);
    }
}

#[test]
fn min_warm_keeps_pods_that_nobody_has_used() {
    let p = policy(4, 1);
    assert_eq!(actions(&p, &[], &[]), [Action::Create { ordinal: 0 }]);
    let old = PoolPod {
        free_since: Some(NOW - 9000),
        ..pod(0)
    };
    assert_eq!(actions(&p, std::slice::from_ref(&old), &[]), []);
    // A used pod is not one of them: it stays its owner's, and it still goes.
    assert_eq!(
        actions(&p, &[owned(0, "ann", NOW - 900)], &[]),
        [delete(0, DeleteReason::Idle), Action::Create { ordinal: 1 }]
    );
    // One more than asked for goes, the longest idle.
    let newer = PoolPod {
        free_since: Some(NOW - 1000),
        ..pod(1)
    };
    assert_eq!(
        actions(&p, &[old, newer], &[]),
        [delete(0, DeleteReason::Idle)]
    );
}

#[test]
fn who_is_not_listed_or_not_known_is_denied() {
    for requester in [None, Some("other".to_owned())] {
        let asks = PoolLease {
            requester,
            ..lease("a", "ann")
        };
        assert_eq!(
            actions(&policy(4, 0), &[pod(0)], &[asks]),
            [end("a", EndReason::RequesterNotAllowed)]
        );
    }
    assert_eq!(EndReason::RequesterNotAllowed.phase(), LeasePhase::Denied);
}

#[test]
fn too_many_repos_are_denied_before_a_pod_is_given_and_not_after() {
    let p = policy(4, 0);
    let asks = |repos, lease| PoolLease { repos, ..lease };
    assert_eq!(
        actions(&p, &[pod(0)], &[asks(8, lease("a", "ann"))]),
        [assign("a", 0)]
    );
    assert_eq!(
        actions(&p, &[pod(0)], &[asks(9, lease("a", "ann"))]),
        [end("a", EndReason::TooManyRepos)]
    );
    let working = asks(9, bound("a", "ann"));
    assert_eq!(actions(&p, &[serving(0, &working)], &[working]), []);
}

#[test]
fn a_lease_expires_when_it_is_not_renewed_or_too_old() {
    let p = policy(4, 0);
    let case = |renewal_seen, bound_at| {
        let held = PoolLease {
            created: NOW - 50_000,
            renewal_seen: Some(renewal_seen),
            bound_at: Some(bound_at),
            ..bound("a", "ann")
        };
        plan(&p, &[serving(0, &held)], &[held], NOW)
    };
    let alive = case(NOW - 179, NOW - 1000);
    assert_eq!(alive.actions, []);
    assert_eq!(alive.look_again_at, Some(NOW + 1));
    assert_eq!(
        case(NOW - 180, NOW - 1000).actions,
        [end("a", EndReason::NotRenewed)]
    );
    assert_eq!(
        case(NOW, NOW - 28_800).actions,
        [end("a", EndReason::MaxDuration)]
    );
    // One that waits and whose holder is gone expires too.
    let forgotten = PoolLease {
        created: NOW - 180,
        ..lease("a", "ann")
    };
    assert_eq!(
        actions(&p, &[], &[forgotten]),
        [end("a", EndReason::NotRenewed)]
    );
}

#[test]
fn an_ended_lease_loses_its_pod_and_stays_readable_for_ten_minutes() {
    let p = policy(4, 0);
    let ended = |ago| PoolLease {
        phase: Some(LeasePhase::Expired),
        ended_at: Some(NOW - ago),
        ..lease("a", "ann")
    };
    let pods = [serving(0, &ended(0))];
    assert_eq!(
        actions(&p, &pods, &[ended(0)]),
        [delete(0, DeleteReason::Unclean)]
    );
    let kept = plan(&p, &[], &[ended(1)], NOW);
    assert_eq!(kept.actions, []);
    assert_eq!(kept.look_again_at, Some(NOW - 1 + KEEP_ENDED_SECONDS));
    assert_eq!(
        actions(&p, &[], &[ended(KEEP_ENDED_SECONDS)]),
        [Action::Forget {
            lease: "a".to_owned()
        }]
    );
}

#[test]
fn a_clean_release_keeps_the_pod_and_any_other_deletes_it() {
    let p = policy(4, 0);
    let released = |cleaned| PoolLease {
        deleting: true,
        cleaned,
        ..bound("a", "ann")
    };
    let pods = [serving(0, &released(true))];
    // The pod first, and the lease once no pod records it.
    assert_eq!(
        actions(&p, &pods, &[released(true)]),
        [Action::Free {
            pod: "p0".to_owned()
        }]
    );
    assert_eq!(
        actions(&p, &[owned(0, "ann", NOW)], &[released(true)]),
        [Action::Release {
            lease: "a".to_owned()
        }]
    );
    assert_eq!(
        actions(&p, &pods, &[released(false)]),
        [delete(0, DeleteReason::Unclean)]
    );
}

#[test]
fn a_lease_fails_when_its_pod_is_gone() {
    let p = policy(4, 0);
    let held = bound("a", "ann");
    let lost = PoolPod {
        state: PodState::Lost,
        ..serving(0, &held)
    };
    assert_eq!(
        actions(&p, &[lost], std::slice::from_ref(&held)),
        [end("a", EndReason::PodLost), delete(0, DeleteReason::Lost)]
    );
    assert_eq!(actions(&p, &[], &[held]), [end("a", EndReason::PodLost)]);
}

#[test]
fn a_stop_between_the_pod_and_the_lease_is_repaired() {
    let p = policy(4, 0);
    let asks = lease("a", "ann");
    assert_eq!(
        actions(&p, &[pod(0), serving(1, &asks)], &[asks]),
        [assign("a", 1)]
    );
    // The lease was deleted meanwhile.
    assert_eq!(
        actions(&p, &[serving(0, &lease("gone", "ann"))], &[]),
        [delete(0, DeleteReason::Orphaned)]
    );
}

#[test]
fn a_changed_pool_replaces_free_pods_and_leaves_work_alone() {
    let mut p = policy(4, 0);
    p.digest = "v2".to_owned();
    let held = bound("a", "ann");
    assert_eq!(
        actions(&p, &[serving(0, &held), pod(1)], &[held]),
        [delete(1, DeleteReason::Stale)]
    );
}

#[test]
fn a_smaller_pool_drops_free_pods_and_never_a_leased_one() {
    let held = bound("a", "ann");
    let other = bound("b", "bob");
    let pods = [serving(0, &held), serving(1, &other), pod(2)];
    assert_eq!(
        actions(&policy(1, 0), &pods, &[held, other]),
        [delete(2, DeleteReason::OverLimit)]
    );
}

// ---------------------------------------------------------------------------------------------
// A pool that lives.

#[derive(Clone, Debug)]
enum Event {
    Ask(u8),
    Renew(usize),
    Release(usize, bool),
    Lose(usize),
    Restart(usize),
    Change,
    Wait(i64),
    /// The operator plans, and stops after this many writes.
    Pass(usize),
}

fn event() -> impl Strategy<Value = Event> {
    prop_oneof![
        3 => (0u8..3).prop_map(Event::Ask),
        2 => (0usize..8).prop_map(Event::Renew),
        3 => (0usize..8, prop::bool::weighted(0.8)).prop_map(|(i, c)| Event::Release(i, c)),
        1 => (0usize..8).prop_map(Event::Lose),
        1 => (0usize..8).prop_map(Event::Restart),
        1 => Just(Event::Change),
        1 => (100i64..400).prop_map(Event::Wait),
        4 => (1i64..5).prop_map(Event::Wait),
        8 => (0usize..8).prop_map(Event::Pass),
    ]
}

struct World {
    policy: PoolPolicy,
    now: i64,
    made: u32,
    pods: Vec<PoolPod>,
    leases: Vec<PoolLease>,
    /// The owner each pod ever had, by uid.
    owners: BTreeMap<String, LeaseOwner>,
}

impl World {
    fn pod(&mut self, uid: &str) -> &mut PoolPod {
        self.pods
            .iter_mut()
            .find(|p| p.uid == uid)
            .expect("the plan names a pod that exists")
    }

    fn lease(&mut self, uid: &str) -> &mut PoolLease {
        self.leases
            .iter_mut()
            .find(|l| l.uid == uid)
            .expect("the plan names a lease that exists")
    }

    /// Applies at most `writes` writes of a plan. An assignment is two.
    fn pass(&mut self, mut writes: usize) -> usize {
        let plan = plan(&self.policy, &self.pods, &self.leases, self.now);
        let now = self.now;
        let steps = plan.actions.len();
        for action in plan.actions {
            if writes == 0 {
                break;
            }
            writes -= 1;
            match action {
                Action::Assign { lease, pod } => {
                    let by = self.lease(&lease).owner.clone();
                    let target = self.pod(&pod);
                    assert_eq!(target.state, PodState::Ready);
                    assert!(target.lease.as_ref().is_none_or(|l| *l == lease));
                    target.owner = Some(by.clone());
                    target.lease = Some(lease.clone());
                    target.free_since = None;
                    let first = self.owners.entry(pod).or_insert_with(|| by.clone());
                    assert_eq!(*first, by, "a pod served two owners");
                    if writes == 0 {
                        break;
                    }
                    writes -= 1;
                    let lease = self.lease(&lease);
                    lease.phase = Some(LeasePhase::Bound);
                    lease.bound_at = Some(now);
                }
                Action::Free { pod } => {
                    let pod = self.pod(&pod);
                    pod.lease = None;
                    pod.free_since = Some(now);
                }
                Action::Create { ordinal } => {
                    assert!(self.pods.iter().all(|p| p.ordinal != ordinal));
                    self.made += 1;
                    self.pods.push(PoolPod {
                        ordinal,
                        uid: format!("made-{}", self.made),
                        state: PodState::Starting,
                        owner: None,
                        lease: None,
                        digest: self.policy.digest.clone(),
                        free_since: None,
                    });
                }
                Action::DeletePod { pod, reason } => {
                    let working = self.pod(&pod).lease.clone();
                    if let Some(l) = self
                        .leases
                        .iter()
                        .find(|l| Some(&l.uid) == working.as_ref())
                    {
                        let live = l.phase == Some(LeasePhase::Bound) && !l.deleting;
                        assert!(
                            !live || reason == DeleteReason::Lost,
                            "{reason:?} took a pod from work that runs"
                        );
                    }
                    self.pod(&pod).state = PodState::Terminating;
                }
                Action::End { lease, reason } => {
                    let lease = self.lease(&lease);
                    lease.phase = Some(reason.phase());
                    lease.ended_at = Some(now);
                }
                Action::Release { lease } => {
                    assert!(
                        self.pods.iter().all(|p| p.lease.as_ref() != Some(&lease)),
                        "a lease was released while a pod records it"
                    );
                    assert!(self.lease(&lease).deleting);
                    self.leases.retain(|l| l.uid != lease);
                }
                Action::Forget { lease } => self.lease(&lease).deleting = true,
            }
            self.check();
        }
        steps
    }

    fn check(&self) {
        assert!(
            self.pods.len() <= self.policy.max_pods as usize,
            "more pods than the pool may have"
        );
        for lease in &self.leases {
            let serving = self
                .pods
                .iter()
                .filter(|p| p.lease.as_ref() == Some(&lease.uid))
                .filter(|p| matches!(p.state, PodState::Starting | PodState::Ready))
                .count();
            assert!(serving <= 1, "one lease holds {serving} pods");
        }
    }

    /// What the cluster does by itself.
    fn cluster(&mut self) {
        let now = self.now;
        self.pods.retain(|p| p.state != PodState::Terminating);
        for pod in &mut self.pods {
            if pod.state == PodState::Starting {
                pod.state = PodState::Ready;
                if pod.lease.is_none() && pod.free_since.is_none() {
                    pod.free_since = Some(now);
                }
            }
        }
    }

    fn happens(&mut self, event: Event) {
        let count = self.leases.len();
        let pods = self.pods.len();
        match event {
            Event::Ask(by) => {
                self.made += 1;
                self.leases.push(PoolLease {
                    created: self.now,
                    ..lease(&format!("l{}", self.made), &format!("owner-{by}"))
                });
            }
            Event::Renew(i) if count > 0 => {
                self.leases[i % count].renewal_seen = Some(self.now);
            }
            Event::Release(i, cleaned) if count > 0 => {
                let lease = &mut self.leases[i % count];
                lease.deleting = true;
                lease.cleaned |= cleaned;
            }
            Event::Lose(i) if pods > 0 => self.pods[i % pods].state = PodState::Lost,
            Event::Restart(i) if pods > 0 => {
                let pod = &mut self.pods[i % pods];
                if pod.state == PodState::Ready {
                    pod.state = PodState::Starting;
                }
            }
            Event::Change => self.policy.digest.push('x'),
            Event::Wait(seconds) => {
                self.now += seconds;
                self.cluster();
            }
            Event::Pass(writes) => {
                self.pass(writes);
            }
            _ => {}
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1024, ..ProptestConfig::default() })]
    #[test]
    fn whatever_happens_a_pool_keeps_its_rules_and_settles(
        max_pods in 1u32..5,
        min_warm in 0u32..3,
        events in proptest::collection::vec(event(), 0..80),
    ) {
        let min_warm = min_warm.min(max_pods);
        let mut world = World {
            policy: policy(max_pods, min_warm),
            now: NOW,
            made: 0,
            pods: Vec::new(),
            leases: Vec::new(),
            owners: BTreeMap::new(),
        };
        for event in events {
            world.happens(event);
        }
        // Left alone, it comes to rest: no step is planned again and again.
        let mut steps = 1;
        for _ in 0..40 {
            world.cluster();
            steps = world.pass(usize::MAX);
            if steps == 0 {
                break;
            }
        }
        prop_assert_eq!(steps, 0, "the plan never comes to rest");
        // Who still waits does so because every pod works.
        let waits = world
            .leases
            .iter()
            .any(|l| l.phase.is_none() && !l.deleting);
        let free = world.pods.iter().filter(|p| p.lease.is_none()).count();
        prop_assert!(!waits || (free == 0 && world.pods.len() == max_pods as usize));
        // Much later nobody renewed, so nothing is left but the unused pods.
        for _ in 0..12 {
            world.now += 1000;
            world.cluster();
            world.pass(usize::MAX);
        }
        world.cluster();
        prop_assert!(world.leases.is_empty(), "{:?}", world.leases);
        prop_assert_eq!(world.pods.len(), min_warm as usize);
        prop_assert!(world.pods.iter().all(|p| p.owner.is_none()));
    }
}

// ---------------------------------------------------------------- what a provider saw, as the plan reads it

fn seen(phase: RunPodPhase, owner_kind: Option<&str>) -> RunPod {
    RunPod {
        id: RunPodRef {
            pool: RunPoolId {
                namespace: "n".to_owned(),
                name: "pool".to_owned(),
                uid: "u".to_owned(),
            },
            name: "pool-run-0".to_owned(),
            uid: "p0".to_owned(),
            version: "1".to_owned(),
        },
        ordinal: 0,
        phase,
        digest: "v1".to_owned(),
        lease: None,
        owner: owner_kind.map(|kind| RunPodOwner {
            kind: kind.to_owned(),
            id: "ada".to_owned(),
        }),
        freed_at: None,
    }
}

#[test]
fn a_pod_that_is_not_ready_in_time_is_lost() {
    let since = NOW - 600;
    let waits = PoolPod::of(&seen(RunPodPhase::NotReady { since }, None), 601, NOW);
    assert_eq!(
        (waits.0.state, waits.1),
        (PodState::Starting, Some(NOW + 1))
    );
    let late = PoolPod::of(&seen(RunPodPhase::NotReady { since }, None), 600, NOW);
    assert_eq!((late.0.state, late.1), (PodState::Lost, None));
}

#[test]
fn a_pod_whose_owner_cannot_be_read_serves_nobody() {
    let state = |phase, owner| PoolPod::of(&seen(phase, owner), 600, NOW).0.state;
    let ready = RunPodPhase::Ready { since: NOW };
    assert_eq!(state(ready, Some("User")), PodState::Ready);
    assert_eq!(state(ready, Some("Robot")), PodState::Lost);
    assert_eq!(
        state(RunPodPhase::Terminating, Some("Robot")),
        PodState::Terminating,
        "it is going already"
    );
}

#[test]
fn a_pod_is_free_since_its_last_lease_left_it() {
    let ready = RunPodPhase::Ready { since: NOW - 50 };
    let mut pod = seen(ready, Some("User"));
    assert_eq!(PoolPod::of(&pod, 600, NOW).0.free_since, Some(NOW - 50));
    pod.freed_at = Some(NOW - 5);
    assert_eq!(PoolPod::of(&pod, 600, NOW).0.free_since, Some(NOW - 5));
}
