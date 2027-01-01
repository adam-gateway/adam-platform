//! The provider against a fake API server: the conformance suite of `aap-ports`, and what the suite cannot see of the objects.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use aap_ports::testkit::RunPodProviderUnderTest;
use aap_ports::testkit::run_pod::sample_pool;
use aap_ports::{
    RunPod, RunPodError, RunPodLease, RunPodOwner, RunPodPhase, RunPodProvider, RunPodRef,
    RunPoolId, RunPoolSpec,
};
use aap_runpool_kubernetes::{KubernetesRunPodProvider, OWNER_ANNOTATION, pod_name, shared_name};
use futures::future::BoxFuture;
use serde_json::{Value, json};
use support::Fake;

struct Harness {
    provider: KubernetesRunPodProvider,
    fake: Fake,
}

fn harness() -> Harness {
    let fake = Fake::new();
    Harness {
        provider: KubernetesRunPodProvider::new(fake.client()),
        fake,
    }
}

impl RunPodProvider for Harness {
    fn prepare<'a>(&'a self, pool: &'a RunPoolSpec) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.provider.prepare(pool)
    }
    fn list<'a>(&'a self, pool: &'a RunPoolId) -> BoxFuture<'a, Result<Vec<RunPod>, RunPodError>> {
        self.provider.list(pool)
    }
    fn create<'a>(
        &'a self,
        pool: &'a RunPoolSpec,
        ordinal: u32,
    ) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.provider.create(pool, ordinal)
    }
    fn assign<'a>(
        &'a self,
        pod: &'a RunPodRef,
        lease: &'a RunPodLease,
    ) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.provider.assign(pod, lease)
    }
    fn free<'a>(&'a self, pod: &'a RunPodRef, at: i64) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.provider.free(pod, at)
    }
    fn delete<'a>(&'a self, pod: &'a RunPodRef) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.provider.delete(pod)
    }
}

fn condition(status: &str, at: &str) -> Value {
    json!({"phase": "Running", "conditions": [
        {"type": "Ready", "status": status, "lastTransitionTime": at}
    ]})
}

impl RunPodProviderUnderTest for Harness {
    async fn make_ready(&self, pool: &RunPoolId, ordinal: u32, since: i64) {
        assert_eq!(since, 1_700_000_000, "the one time the suite uses");
        self.fake
            .edit("pods", &pool.namespace, &pod_name(pool, ordinal), |p| {
                p["status"] = condition("True", "2023-11-14T22:13:20Z");
            });
    }
    async fn break_backend(&self) {
        self.fake.fail_with(Some(503));
    }
    async fn heal(&self) {
        self.fake.fail_with(None);
    }
}

mod suite {
    async fn make() -> Option<super::Harness> {
        Some(super::harness())
    }
    aap_ports::run_pod_provider_conformance!(make);
}

#[tokio::test]
async fn a_pod_is_closed_by_construction() {
    let h = harness();
    let pool = sample_pool("team");
    h.create(&pool, 2).await.unwrap();
    let pod = h.fake.get("pods", "team", &pod_name(&pool.id, 2)).unwrap();
    let spec = &pod["spec"];
    assert_eq!(spec["automountServiceAccountToken"], false);
    assert_eq!(spec["enableServiceLinks"], false);
    assert_eq!(spec["hostUsers"], false);
    assert_eq!(spec["serviceAccountName"], shared_name(&pool.id));
    assert_eq!(spec["securityContext"]["runAsNonRoot"], true);
    assert_eq!(spec["securityContext"]["runAsUser"], 10_001);
    assert_eq!(
        spec["securityContext"]["seccompProfile"]["type"],
        "RuntimeDefault"
    );
    for host in ["hostNetwork", "hostPID", "hostIPC", "nodeName"] {
        assert!(spec[host].is_null(), "{host}");
    }
    let containers = spec["containers"].as_array().unwrap();
    assert_eq!(containers.len(), 1);
    assert_eq!(
        containers[0]["securityContext"],
        json!({"allowPrivilegeEscalation": false, "capabilities": {"drop": ["ALL"]}})
    );
    assert!(containers[0]["env"][0].get("valueFrom").is_none());
    assert_eq!(containers[0]["resources"]["limits"]["memory"], "2Gi");

    let volumes = spec["volumes"].as_array().unwrap();
    assert_eq!(volumes.len(), 1, "its own volume and no other");
    let claim = &volumes[0]["ephemeral"]["volumeClaimTemplate"]["spec"];
    assert_eq!(claim["accessModes"], json!(["ReadWriteOnce"]));
    assert_eq!(claim["resources"]["requests"]["storage"], "20Gi");

    let owner = &pod["metadata"]["ownerReferences"][0];
    assert_eq!(
        (&owner["kind"], &owner["uid"], &owner["controller"]),
        (&json!("RunEnvironment"), &json!(pool.id.uid), &json!(true))
    );
}

#[tokio::test]
async fn the_policy_closes_the_pods_to_everything_but_names() {
    let h = harness();
    let pool = sample_pool("team");
    h.prepare(&pool).await.unwrap();
    let name = shared_name(&pool.id);
    let policy = h.fake.get("networkpolicies", "team", &name).unwrap();
    let spec = &policy["spec"];
    assert_eq!(spec["policyTypes"], json!(["Ingress", "Egress"]));
    assert!(spec["ingress"].is_null());
    let egress = spec["egress"].as_array().unwrap();
    assert_eq!(egress.len(), 1);
    assert_eq!(egress[0]["to"].as_array().unwrap().len(), 1);
    assert_eq!(
        egress[0]["ports"],
        json!([{"protocol": "UDP", "port": 53}, {"protocol": "TCP", "port": 53}])
    );

    h.create(&pool, 0).await.unwrap();
    let pod = h.fake.get("pods", "team", &pod_name(&pool.id, 0)).unwrap();
    for (key, value) in spec["podSelector"]["matchLabels"].as_object().unwrap() {
        assert_eq!(
            &pod["metadata"]["labels"][key], value,
            "the policy selects it"
        );
    }
    let account = h.fake.get("serviceaccounts", "team", &name).unwrap();
    assert_eq!(account["automountServiceAccountToken"], false);
}

#[tokio::test]
async fn an_account_the_pool_names_is_used_and_none_is_made() {
    let h = harness();
    let mut pool = sample_pool("team");
    pool.template.service_account = Some("runs".to_owned());
    h.prepare(&pool).await.unwrap();
    h.create(&pool, 0).await.unwrap();
    assert_eq!(
        h.fake
            .get("serviceaccounts", "team", &shared_name(&pool.id)),
        None
    );
    let pod = h.fake.get("pods", "team", &pod_name(&pool.id, 0)).unwrap();
    assert_eq!(pod["spec"]["serviceAccountName"], "runs");
}

#[tokio::test]
async fn what_somebody_else_made_is_neither_taken_nor_listed() {
    let h = harness();
    let pool = sample_pool("team");
    let (pod, shared) = (pod_name(&pool.id, 0), shared_name(&pool.id));
    h.fake.put("pods", "team", &pod, json!({"spec": {}}));
    h.fake
        .put("networkpolicies", "team", &shared, json!({"spec": {}}));
    let before = h.fake.get("networkpolicies", "team", &shared);
    for err in [
        h.prepare(&pool).await.unwrap_err(),
        h.create(&pool, 0).await.unwrap_err(),
    ] {
        assert!(matches!(err, RunPodError::NameTaken(_)), "{err:?}");
    }
    assert_eq!(h.list(&pool.id).await.unwrap(), []);
    assert_eq!(h.fake.get("networkpolicies", "team", &shared), before);
}

#[tokio::test]
async fn the_phase_is_read_from_the_pod() {
    let h = harness();
    let pool = sample_pool("team");
    let name = pod_name(&pool.id, 0);
    h.create(&pool, 0).await.unwrap();
    let made = 1_798_761_600; // the fake's 2027-01-01T00:00:00Z
    let stopped = 1_798_761_660;
    let cases = [
        (json!(null), RunPodPhase::NotReady { since: made }),
        (
            json!({"phase": "Pending"}),
            RunPodPhase::NotReady { since: made },
        ),
        (
            condition("True", "2027-01-01T00:01:00Z"),
            RunPodPhase::Ready { since: stopped },
        ),
        // A node that stopped answering: the time it did so, not the pod's age.
        (
            condition("Unknown", "2027-01-01T00:01:00Z"),
            RunPodPhase::NotReady { since: stopped },
        ),
        (json!({"phase": "Failed"}), RunPodPhase::Ended),
        (json!({"phase": "Succeeded"}), RunPodPhase::Ended),
    ];
    for (status, phase) in cases {
        h.fake
            .edit("pods", "team", &name, |p| p["status"] = status.clone());
        assert_eq!(h.list(&pool.id).await.unwrap()[0].phase, phase, "{status}");
    }
    h.fake.edit("pods", "team", &name, |p| {
        p["status"] = condition("True", "2027-01-01T00:01:00Z");
        p["metadata"]["deletionTimestamp"] = json!("2027-01-01T00:02:00Z");
    });
    assert_eq!(
        h.list(&pool.id).await.unwrap()[0].phase,
        RunPodPhase::Terminating
    );
}

/// The pod would otherwise look unused, and go to another person.
#[tokio::test]
async fn an_owner_that_cannot_be_read_is_still_an_owner() {
    let h = harness();
    let pool = sample_pool("team");
    h.create(&pool, 0).await.unwrap();
    h.fake.edit("pods", "team", &pod_name(&pool.id, 0), |p| {
        p["metadata"]["annotations"][OWNER_ANNOTATION] = json!("not json");
    });
    let owner = h.list(&pool.id).await.unwrap()[0].owner.clone();
    assert_eq!(
        owner,
        Some(RunPodOwner {
            kind: "Unreadable".to_owned(),
            id: "not json".to_owned()
        })
    );
}

#[tokio::test]
async fn a_refusal_says_what_the_cluster_said() {
    let h = harness();
    let pool = sample_pool("team");
    h.fake.fail_with(Some(403));
    let err = h.create(&pool, 0).await.unwrap_err();
    assert!(
        matches!(&err, RunPodError::Refused(why) if why.contains("on purpose")),
        "{err:?}"
    );
    h.fake.fail_with(Some(422));
    let err = h.create(&pool, 0).await.unwrap_err();
    assert!(matches!(err, RunPodError::Invalid(_)), "{err:?}");
}

#[tokio::test]
async fn a_delete_names_the_uid() {
    let h = harness();
    let pool = sample_pool("team");
    h.create(&pool, 0).await.unwrap();
    let pod = h.list(&pool.id).await.unwrap().remove(0);
    h.delete(&pod.id).await.unwrap();
    let call = h.fake.calls().pop().unwrap();
    assert_eq!(call.method, "DELETE");
    assert!(call.path.ends_with(&pod.id.name));
    assert_eq!(call.body.unwrap()["preconditions"]["uid"], pod.id.uid);
}
