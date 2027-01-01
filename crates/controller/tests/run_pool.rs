//! The controller of the run pools, against a fake API server and the in-memory pods: what a holder sees of its lease from the
//! first write to the last, who is refused, and what a stop or a fault in the middle leaves behind.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use aap_api::{RUN_CLEANED_ANNOTATION, RunEnvironment};
use aap_controller::{
    Error, Metrics, Operator, Options, OwnerOf, RUN_POOL_RESYNC, RunPoolContext, RunPools,
    reconcile_run_pool,
};
use aap_domain::RunPodSettings;
use aap_ports::memory::{MemoryRunPodProvider, MemoryStore};
use aap_ports::testkit::RunPodProviderUnderTest;
use aap_ports::{OwnerHandle, RunPod, RunPodPhase, RunPodProvider, RunPoolId};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;
use k8s_openapi::jiff::Timestamp;
use kube::runtime::controller::Action;
use serde_json::{Value, json};
use support::scripted::Scripted;
use support::{Cell, Fake};

const ENVS: &str = "runenvironments";
const LEASES: &str = "runleases";
const START: i64 = 1_798_800_000;

fn settings() -> RunPodSettings {
    let mut s = RunPodSettings::offering(["standard"]);
    let class = s.classes.get_mut("standard").unwrap();
    for (what, much) in [("cpu", "2"), ("ephemeral-storage", "4Gi")] {
        class.limits.insert(what.to_owned(), much.to_owned());
    }
    s
}

fn at(seconds: i64) -> String {
    Timestamp::from_second(seconds).unwrap().to_string()
}

struct World {
    fake: Fake,
    pods: MemoryRunPodProvider,
    now: Arc<Cell<i64>>,
    ctx: Arc<RunPoolContext>,
}

impl World {
    /// A pool of at most `max` pods that keeps `warm` of them, and a coder that may lease.
    fn new(max: u32, warm: u32) -> Self {
        let (fake, pods) = (Fake::new(), MemoryRunPodProvider::new());
        let now = Arc::new(Cell::new(START));
        pods.set_now(START);
        let clock = {
            let now = now.clone();
            Arc::new(move || Time(Timestamp::from_second(now.with(|n| *n)).unwrap()))
        };
        let ctx = RunPoolContext::new(
            fake.client(),
            Arc::new(Metrics::new()),
            RunPools {
                provider: Arc::new(pods.clone()),
                settings: Arc::new(settings()),
            },
        )
        .with_clock(clock);
        fake.put_pod(holder("coder-0", "coder"));
        fake.put(ENVS, environment(max, warm));
        Self {
            fake,
            pods,
            now,
            ctx: Arc::new(ctx),
        }
    }

    async fn pass(&self) -> Result<Action, Error> {
        let env = self.fake.get(ENVS, "team", "pool").expect("the pool");
        let env: RunEnvironment = serde_json::from_value(env).unwrap();
        reconcile_run_pool(Arc::new(env), self.ctx.clone()).await
    }

    /// Passes until one changes nothing, and how long that one waits.
    async fn settle(&self) -> Action {
        for _ in 0..20 {
            let action = self.pass().await.unwrap();
            if action != Action::requeue(Duration::from_secs(1)) {
                return action;
            }
        }
        panic!("the pool never settles");
    }

    fn later(&self, seconds: i64) {
        let now = self.now.with(|n| {
            *n += seconds;
            *n
        });
        self.pods.set_now(now);
    }

    fn id() -> RunPoolId {
        RunPoolId {
            namespace: "team".to_owned(),
            name: "pool".to_owned(),
            uid: "uid-pool".to_owned(),
        }
    }

    async fn list(&self) -> Vec<RunPod> {
        self.pods.list(&Self::id()).await.unwrap()
    }

    async fn all_ready(&self) {
        let now = self.now.with(|n| *n);
        for pod in self.list().await {
            if matches!(pod.phase, RunPodPhase::NotReady { .. }) {
                self.pods.make_ready(&Self::id(), pod.ordinal, now).await;
            }
        }
    }

    fn ask(&self, name: &str, person: &str) {
        self.fake.put(LEASES, lease(name, person));
    }

    /// As the holder does each minute.
    fn renew(&self, name: &str) {
        let mut object = self.fake.get(LEASES, "team", name).unwrap();
        object["spec"]["renewedAt"] = json!(at(self.now.with(|n| *n)));
        self.fake.put(LEASES, object);
    }

    fn release(&self, name: &str, clean: bool) {
        if clean {
            let mut object = self.fake.get(LEASES, "team", name).unwrap();
            object["metadata"]["annotations"] = json!({ RUN_CLEANED_ANNOTATION: "true" });
            self.fake.put(LEASES, object);
        }
        self.fake.delete(LEASES, "team", name);
    }

    fn status(&self, name: &str) -> Value {
        self.fake.get(LEASES, "team", name).unwrap()["status"].clone()
    }

    /// The phase, and the reason of `Assigned`.
    fn says(&self, name: &str) -> (String, String) {
        let s = self.status(name);
        (
            s["phase"].as_str().unwrap_or_default().to_owned(),
            s["conditions"][0]["reason"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    }

    fn pool_says(&self, type_: &str) -> (String, String) {
        let env = self.fake.get(ENVS, "team", "pool").unwrap();
        let all = env["status"]["conditions"].as_array().unwrap().clone();
        let c = all.iter().find(|c| c["type"] == type_).unwrap();
        (
            c["status"].as_str().unwrap().to_owned(),
            c["reason"].as_str().unwrap().to_owned(),
        )
    }
}

fn says(phase: &str, reason: &str) -> (String, String) {
    (phase.to_owned(), reason.to_owned())
}

fn holder(name: &str, account: &str) -> Value {
    json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "namespace": "team", "uid": format!("uid-{name}")},
        "spec": {"serviceAccountName": account, "containers": []}
    })
}

fn environment(max: u32, warm: u32) -> Value {
    json!({
        "apiVersion": "agents.vymalo.com/v1alpha1",
        "kind": "RunEnvironment",
        "metadata": {"name": "pool", "namespace": "team"},
        "spec": {
            "sizeClass": "standard",
            "pool": {"maxPods": max, "minWarm": warm},
            "storage": {"podVolume": {"size": "20Gi"}},
            "requesters": [{"serviceAccount": "coder"}]
        }
    })
}

fn lease(name: &str, person: &str) -> Value {
    json!({
        "apiVersion": "agents.vymalo.com/v1alpha1",
        "kind": "RunLease",
        "metadata": {"name": name, "namespace": "team", "creationTimestamp": at(START)},
        "spec": {
            "environmentRef": {"name": "pool"},
            "runId": name,
            "owner": {"kind": "User", "id": person},
            "repos": [{"host": "github.com", "owner": "acme", "name": "tool", "access": "Write"}],
            "holder": {"name": "coder-0", "uid": "uid-coder-0"}
        }
    })
}

#[tokio::test]
async fn a_lease_gets_a_pod_keeps_it_and_gives_it_back() {
    let w = World::new(2, 0);
    w.ask("run-a", "ada");
    w.settle().await;
    assert_eq!(w.says("run-a"), says("Pending", "WaitingForPod"));
    assert_eq!(
        w.pods.prepared(),
        [World::id()],
        "the policy before the pod"
    );

    w.all_ready().await;
    w.settle().await;
    assert_eq!(w.says("run-a"), says("Bound", "PodAssigned"));
    let status = w.status("run-a");
    assert_eq!(status["podName"], "pool-run-0");
    assert_eq!(status["podNamespace"], "team");
    assert_eq!(status["directory"], "/work/run-a");
    assert_eq!(status["expiresAt"], at(START + 180));
    assert_eq!(w.list().await[0].lease.as_deref(), Some("uid-run-a"));

    w.later(100);
    w.renew("run-a");
    w.settle().await;
    w.later(100);
    w.settle().await;
    assert_eq!(w.says("run-a").0, "Bound", "it was renewed");

    w.release("run-a", true);
    w.settle().await;
    assert_eq!(w.fake.get(LEASES, "team", "run-a"), None);
    let pod = w.list().await.remove(0);
    assert_eq!(pod.lease, None);
    assert_eq!(pod.owner.unwrap().id, "ada", "it is hers for good");
}

#[tokio::test]
async fn a_pod_left_unclean_is_deleted_with_the_lease() {
    let w = World::new(1, 0);
    w.ask("run-a", "ada");
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    w.release("run-a", false);
    w.settle().await;
    assert_eq!(w.fake.get(LEASES, "team", "run-a"), None);
    assert_eq!(w.list().await, []);
}

#[tokio::test]
async fn a_holder_that_stops_renewing_loses_the_pod_by_this_clock() {
    let w = World::new(1, 0);
    let mut early = lease("run-a", "ada");
    // A holder whose clock is a day ahead gains nothing by it.
    early["spec"]["renewedAt"] = json!(at(START + 86_400));
    w.fake.put(LEASES, early);
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    w.later(181);
    w.settle().await;
    assert_eq!(w.says("run-a"), says("Expired", "NotRenewed"));
    assert_eq!(w.list().await, []);
    w.later(601);
    w.settle().await;
    assert_eq!(w.fake.get(LEASES, "team", "run-a"), None, "forgotten");
}

#[tokio::test]
async fn who_asks_is_read_from_the_holders_pod() {
    let w = World::new(3, 0);
    w.fake.put_pod(holder("other-0", "other"));
    let held_by = |name: &str, pod: &str, uid: &str| {
        let mut l = lease(name, "ada");
        l["spec"]["holder"] = json!({"name": pod, "uid": uid});
        w.fake.put(LEASES, l);
    };
    held_by("wrong-account", "other-0", "uid-other-0");
    held_by("wrong-uid", "coder-0", "uid-older");
    held_by("no-pod", "gone-0", "uid-gone-0");
    w.settle().await;
    for name in ["wrong-account", "wrong-uid", "no-pod"] {
        assert_eq!(
            w.says(name),
            says("Denied", "RequesterNotAllowed"),
            "{name}"
        );
    }
    assert_eq!(w.list().await, [], "nothing was made for them");
}

#[tokio::test]
async fn a_full_pool_says_so_and_makes_no_more() {
    let w = World::new(1, 0);
    w.ask("run-a", "ada");
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    w.ask("run-b", "bob");
    w.settle().await;
    assert_eq!(w.says("run-b"), says("Pending", "PoolFull"));
    assert_eq!(w.pool_says("Saturated"), says("True", "PoolFull"));
    assert_eq!(w.list().await.len(), 1);

    // Her pod is free, and still not his: it goes, and he gets a new one.
    w.release("run-a", true);
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    assert_eq!(w.says("run-b").0, "Bound");
    assert_eq!(w.list().await[0].owner.as_ref().unwrap().id, "bob");
    assert_eq!(w.pool_says("Saturated").0, "False");
}

#[tokio::test]
async fn warm_pods_are_kept_and_counted() {
    let w = World::new(4, 2);
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    let counts = || w.fake.get(ENVS, "team", "pool").unwrap()["status"]["pods"].clone();
    assert_eq!(
        counts(),
        json!({"total": 2, "free": 2, "leased": 0, "starting": 0})
    );
    w.ask("run-a", "ada");
    w.settle().await;
    assert_eq!(w.says("run-a").0, "Bound", "at once");
    assert_eq!(
        counts(),
        json!({"total": 3, "free": 1, "leased": 1, "starting": 1})
    );
}

#[tokio::test]
async fn a_pod_that_never_gets_ready_is_replaced() {
    let w = World::new(1, 1);
    w.settle().await;
    let first = w.list().await.remove(0).id.uid;
    w.later(590);
    assert_eq!(
        w.settle().await,
        Action::requeue(Duration::from_secs(10)),
        "it looks again when the time is up"
    );
    w.later(10);
    w.settle().await;
    assert_ne!(w.list().await.remove(0).id.uid, first);
}

/// A pool whose class or image the deployment took away: what runs goes on, and nothing new starts.
#[tokio::test]
async fn a_pool_the_deployment_cannot_serve_takes_nothing_from_work_that_runs() {
    let w = World::new(3, 1);
    w.ask("run-a", "ada");
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    let before = w.list().await;
    assert_eq!(before.len(), 2, "hers and a warm one");

    let mut env = environment(3, 1);
    env["spec"]["sizeClass"] = json!("huge");
    w.fake.put(ENVS, env);
    w.ask("run-b", "bob");
    w.settle().await;
    assert_eq!(w.pool_says("Ready"), says("False", "ConfigInvalid"));
    assert_eq!(w.says("run-a").0, "Bound");
    assert_eq!(w.says("run-b").0, "Pending");
    assert_eq!(w.list().await, before);
}

/// The pod is written first, so a stop before the lease's status is repaired, with the same pod.
#[tokio::test]
async fn a_stop_between_the_two_writes_is_repaired() {
    let w = World::new(2, 2);
    w.settle().await;
    w.all_ready().await;
    w.ask("run-a", "ada");
    w.fake
        .fail_path(Some("PATCH"), "runleases/run-a/status", 503);
    assert!(w.pass().await.is_err());
    let marked = |pods: &[RunPod]| -> Vec<String> {
        pods.iter()
            .filter(|p| p.lease.is_some())
            .map(|p| p.id.name.clone())
            .collect()
    };
    let first = marked(&w.list().await);
    assert_eq!(first.len(), 1);

    w.fake.heal_paths();
    w.settle().await;
    assert_eq!(w.says("run-a").0, "Bound");
    assert_eq!(w.status("run-a")["podName"], first[0]);
    assert_eq!(marked(&w.list().await), first);
}

#[tokio::test]
async fn pods_that_cannot_be_listed_end_no_lease() {
    let w = World::new(1, 0);
    w.ask("run-a", "ada");
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    w.pods.break_backend().await;
    assert!(w.pass().await.is_err());
    assert_eq!(w.says("run-a").0, "Bound");
    w.pods.heal().await;
    w.settle().await;
    assert_eq!(w.says("run-a").0, "Bound");
}

#[tokio::test]
async fn deleting_the_pool_ends_its_leases_and_holds_nothing_back() {
    let w = World::new(1, 0);
    w.ask("run-a", "ada");
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    w.fake.delete(ENVS, "team", "pool");
    w.pass().await.unwrap();
    assert_eq!(w.fake.get(ENVS, "team", "pool"), None);
    assert_eq!(w.says("run-a"), says("Failed", "EnvironmentGone"));
    w.release("run-a", false);
    assert_eq!(
        w.fake.get(LEASES, "team", "run-a"),
        None,
        "no finalizer left"
    );
}

#[tokio::test]
async fn a_settled_pool_writes_nothing() {
    let w = World::new(2, 1);
    w.ask("run-a", "ada");
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    w.all_ready().await;
    w.settle().await;
    w.fake.clear_calls();
    assert_eq!(w.settle().await, Action::requeue(RUN_POOL_RESYNC));
    assert!(w.fake.writes().is_empty(), "{:?}", w.fake.writes());
}

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

fn operator(w: &World, on: bool) -> Operator<Scripted, MemoryStore> {
    let owner: OwnerOf = Arc::new(|_| OwnerHandle::none());
    let options = Options {
        watch_namespaces: Some(vec!["team".to_owned()]),
        ..Options::default()
    };
    let operator = Operator::new(
        w.fake.client(),
        Scripted::new(),
        MemoryStore::new(),
        owner,
        options,
    );
    if !on {
        return operator;
    }
    operator.with_run_pools(RunPools {
        provider: Arc::new(w.pods.clone()),
        settings: Arc::new(settings()),
    })
}

/// The wiring: a lease wakes its pool.
#[tokio::test]
async fn a_running_operator_answers_a_lease() {
    let w = World::new(1, 0);
    // The operator reads the real clock: a pod made at `START` would be too late to get ready, and replaced in the next pass.
    w.later(Timestamp::now().as_second() - START);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(operator(&w, true).run(async move {
        let _ = stopped.await;
    }));
    eventually("the watches", || {
        w.fake.watchers_in(ENVS, "team") >= 1 && w.fake.watchers_in(LEASES, "team") >= 1
    })
    .await;
    w.ask("run-a", "ada");
    eventually("the lease to wait", || w.says("run-a").0 == "Pending").await;
    w.pods
        .make_ready(&World::id(), 0, Timestamp::now().as_second())
        .await;
    // The in-memory pods wake nobody, so the holder's next renewal does.
    w.renew("run-a");
    eventually("the lease to be bound", || w.says("run-a").0 == "Bound").await;
    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(20), running)
        .await
        .expect("it stops")
        .unwrap();
}

#[tokio::test]
async fn without_the_switch_nothing_is_watched() {
    let w = World::new(1, 1);
    let off = operator(&w, false);
    assert!(!off.has_run_pools());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(off.run(async move {
        let _ = stopped.await;
    }));
    eventually("the other watches", || {
        w.fake.watchers_in("agentservices", "team") >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        w.fake
            .calls()
            .iter()
            .all(|c| !c.path.contains(ENVS) && !c.path.contains(LEASES))
    );
    assert_eq!(w.list().await, []);
    let _ = stop.send(());
    running.await.unwrap();
}
