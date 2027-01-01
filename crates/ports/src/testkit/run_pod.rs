//! Cases of the run pod provider suite (§59b): the rules every [`RunPodProvider`](crate::RunPodProvider) keeps.
//!
//! Every case names its pool afresh, so the cases run in parallel against one backend.

use std::collections::BTreeMap;
use std::future::Future;

use crate::testkit::unique;
use crate::{
    Classify, ErrorClass, Peer, Placement, Resources, RunPod, RunPodError, RunPodLease,
    RunPodOwner, RunPodPhase, RunPodProvider, RunPodTemplate, RunPoolId, RunPoolSpec, Security,
    Selector,
};

/// A [`RunPodProvider`] the suite can drive.
pub trait RunPodProviderUnderTest: RunPodProvider + 'static {
    /// The pod can serve from now on, since this time.
    fn make_ready(
        &self,
        pool: &RunPoolId,
        ordinal: u32,
        since: i64,
    ) -> impl Future<Output = ()> + Send;
    /// From now on the backend cannot be reached (until `heal`).
    fn break_backend(&self) -> impl Future<Output = ()> + Send;
    /// The backend can be reached again.
    fn heal(&self) -> impl Future<Output = ()> + Send;
}

/// A pool that every provider accepts, in a namespace.
pub fn sample_pool(namespace: &str) -> RunPoolSpec {
    let amounts = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<BTreeMap<_, _>>()
    };
    RunPoolSpec {
        id: RunPoolId {
            namespace: namespace.to_owned(),
            name: unique("pool"),
            uid: unique("uid"),
        },
        digest: "sha256:one".to_owned(),
        template: RunPodTemplate {
            image: "registry.example.test/workspace:1".to_owned(),
            pull_policy: "IfNotPresent".to_owned(),
            container: "run".to_owned(),
            command: vec!["sleep".to_owned(), "infinity".to_owned()],
            env: amounts(&[("CARGO_BUILD_JOBS", "2")]),
            resources: Resources {
                requests: amounts(&[("cpu", "100m")]),
                limits: amounts(&[
                    ("cpu", "2"),
                    ("memory", "2Gi"),
                    ("ephemeral-storage", "4Gi"),
                ]),
            },
            mount_path: "/work".to_owned(),
            volume_size: "20Gi".to_owned(),
            storage_class: None,
            security: Security {
                run_as_user: 10_001,
                run_as_group: 10_001,
                fs_group: 10_001,
                fs_group_change_policy: None,
            },
            user_namespace: true,
            priority_class: "run".to_owned(),
            runtime_class: None,
            placement: Placement::default(),
            service_account: None,
        },
        dns: Peer {
            namespaces: Some(Selector {
                match_labels: amounts(&[("kubernetes.io/metadata.name", "kube-system")]),
                match_expressions: Vec::new(),
            }),
            pods: None,
            cidr: None,
        },
    }
}

fn lease() -> RunPodLease {
    RunPodLease {
        uid: unique("lease"),
        owner: RunPodOwner {
            kind: "User".to_owned(),
            id: unique("owner"),
        },
    }
}

async fn only<P: RunPodProvider>(p: &P, pool: &RunPoolId) -> RunPod {
    let mut pods = p.list(pool).await.unwrap();
    assert_eq!(pods.len(), 1, "one pod: {pods:?}");
    pods.remove(0)
}

macro_rules! cases {
    ($($(#[$doc:meta])* pub async fn $name:ident<$p:ident>($arg:ident: $ty:ty) $body:block)*) => {
        $($(#[$doc])* pub async fn $name<$p: RunPodProviderUnderTest>($arg: $ty) $body)*
    };
}

cases! {
    /// A new pod serves nobody, is not ready, and keeps the digest it was made from.
    pub async fn a_new_pod_serves_nobody<P>(p: P) {
        let pool = sample_pool(&unique("ns"));
        p.prepare(&pool).await.unwrap();
        p.create(&pool, 3).await.unwrap();
        let pod = only(&p, &pool.id).await;
        assert_eq!((pod.ordinal, pod.digest.as_str()), (3, "sha256:one"));
        assert_eq!((&pod.lease, &pod.owner, pod.freed_at), (&None, &None, None));
        assert!(matches!(pod.phase, RunPodPhase::NotReady { .. }), "{:?}", pod.phase);
        assert!(!pod.id.uid.is_empty());
    }

    /// Asking twice, for the shared parts or for a pod, makes one of each.
    pub async fn preparing_and_creating_twice_is_once<P>(p: P) {
        let pool = sample_pool(&unique("ns"));
        p.prepare(&pool).await.unwrap();
        p.prepare(&pool).await.unwrap();
        p.create(&pool, 0).await.unwrap();
        let first = only(&p, &pool.id).await;
        p.create(&pool, 0).await.unwrap();
        assert_eq!(only(&p, &pool.id).await, first);
    }

    /// A pool lists its own pods, by number, and no other pool's.
    pub async fn a_pool_lists_its_own_pods<P>(p: P) {
        let ns = unique("ns");
        let (one, two) = (sample_pool(&ns), sample_pool(&ns));
        for n in [2, 0, 1] {
            p.create(&one, n).await.unwrap();
        }
        p.create(&two, 7).await.unwrap();
        let numbers: Vec<u32> = p.list(&one.id).await.unwrap().iter().map(|p| p.ordinal).collect();
        assert_eq!(numbers, [0, 1, 2]);
        assert_eq!(only(&p, &two.id).await.ordinal, 7);
    }

    /// A pool made again under the same name has no pod of the old one, and cannot take its name.
    pub async fn a_pool_made_again_is_another_pool<P>(p: P) {
        let old = sample_pool(&unique("ns"));
        p.create(&old, 0).await.unwrap();
        let mut new = old.clone();
        new.id.uid = unique("uid");
        assert_eq!(p.list(&new.id).await.unwrap(), []);
        let err = p.create(&new, 0).await.unwrap_err();
        assert!(matches!(err, RunPodError::NameTaken(_)), "{err:?}");
        assert_eq!(only(&p, &old.id).await.ordinal, 0);
    }

    /// A pod is ready since the time it became so.
    pub async fn a_pod_becomes_ready<P>(p: P) {
        let pool = sample_pool(&unique("ns"));
        p.create(&pool, 0).await.unwrap();
        p.make_ready(&pool.id, 0, 1_700_000_000).await;
        assert_eq!(only(&p, &pool.id).await.phase, RunPodPhase::Ready { since: 1_700_000_000 });
    }

    /// A pod records its lease and owner, and keeps the owner when the lease leaves it.
    pub async fn a_freed_pod_keeps_its_owner<P>(p: P) {
        let pool = sample_pool(&unique("ns"));
        p.create(&pool, 0).await.unwrap();
        p.make_ready(&pool.id, 0, 1_700_000_000).await;
        let first = lease();
        p.assign(&only(&p, &pool.id).await.id, &first).await.unwrap();
        let held = only(&p, &pool.id).await;
        assert_eq!(held.lease.as_ref(), Some(&first.uid));
        assert_eq!(held.owner.as_ref(), Some(&first.owner));
        assert_eq!(held.phase, RunPodPhase::Ready { since: 1_700_000_000 });

        p.free(&held.id, 1_700_000_100).await.unwrap();
        let free = only(&p, &pool.id).await;
        assert_eq!((free.lease, free.freed_at), (None, Some(1_700_000_100)));
        assert_eq!(free.owner, Some(first.owner.clone()));

        let second = RunPodLease { uid: unique("lease"), owner: first.owner };
        p.assign(&free.id, &second).await.unwrap();
        let again = only(&p, &pool.id).await;
        assert_eq!((again.lease, again.freed_at), (Some(second.uid), None));
    }

    /// Of two that read the same pod, one marks it. The other is told.
    pub async fn a_pod_that_changed_is_a_conflict<P>(p: P) {
        let pool = sample_pool(&unique("ns"));
        p.create(&pool, 0).await.unwrap();
        let seen = only(&p, &pool.id).await.id;
        let winner = lease();
        p.assign(&seen, &winner).await.unwrap();
        for err in [p.assign(&seen, &lease()).await.unwrap_err(), p.free(&seen, 1).await.unwrap_err()] {
            assert!(matches!(err, RunPodError::Conflict(_)), "{err:?}");
            assert_eq!(err.class(), ErrorClass::Conflict);
        }
        assert_eq!(only(&p, &pool.id).await.lease, Some(winner.uid));
    }

    /// A deleted pod is gone, and deleting it again is fine. A mark on it is refused.
    pub async fn a_deleted_pod_is_gone<P>(p: P) {
        let pool = sample_pool(&unique("ns"));
        p.create(&pool, 0).await.unwrap();
        let pod = only(&p, &pool.id).await.id;
        p.delete(&pod).await.unwrap();
        assert_eq!(p.list(&pool.id).await.unwrap(), []);
        p.delete(&pod).await.unwrap();
        let err = p.assign(&pod, &lease()).await.unwrap_err();
        assert!(matches!(err, RunPodError::Conflict(_)), "{err:?}");
    }

    /// Deleting a pod leaves the one that has its name now, and a pod that changed since is deleted all the same.
    pub async fn a_delete_reaches_that_pod_alone<P>(p: P) {
        let pool = sample_pool(&unique("ns"));
        p.create(&pool, 0).await.unwrap();
        let old = only(&p, &pool.id).await.id;
        p.assign(&old, &lease()).await.unwrap();
        p.delete(&old).await.unwrap();
        p.create(&pool, 0).await.unwrap();
        let new = only(&p, &pool.id).await;
        assert_ne!(new.id.uid, old.uid);
        p.delete(&old).await.unwrap();
        assert_eq!(only(&p, &pool.id).await, new);
    }

    /// A pool that breaks a rule is refused, and nothing is made.
    pub async fn an_invalid_pool_is_refused<P>(p: P) {
        let good = sample_pool(&unique("ns"));
        let mut root = good.clone();
        root.template.security.run_as_user = 0;
        let mut unlimited = good.clone();
        unlimited.template.resources.limits.remove("memory");
        let mut long = good.clone();
        long.id.name = "a".repeat(crate::MAX_POOL_NAME + 1);
        for bad in [root, unlimited, long] {
            for err in [p.prepare(&bad).await.unwrap_err(), p.create(&bad, 0).await.unwrap_err()] {
                assert!(matches!(err, RunPodError::Invalid(_)), "{err:?}");
                assert_eq!(err.class(), ErrorClass::Invalid);
            }
            assert_eq!(p.list(&bad.id).await.unwrap(), []);
        }
    }

    /// A backend that cannot be reached is an error that may pass, never an empty pool.
    pub async fn an_unreachable_backend_is_a_transient_error<P>(p: P) {
        let pool = sample_pool(&unique("ns"));
        p.create(&pool, 0).await.unwrap();
        let pod = only(&p, &pool.id).await;
        p.break_backend().await;
        for err in [
            p.prepare(&pool).await.unwrap_err(),
            p.list(&pool.id).await.unwrap_err(),
            p.create(&pool, 1).await.unwrap_err(),
            p.assign(&pod.id, &lease()).await.unwrap_err(),
            p.free(&pod.id, 1).await.unwrap_err(),
            p.delete(&pod.id).await.unwrap_err(),
        ] {
            assert!(matches!(err, RunPodError::Unavailable(_)), "{err:?}");
            assert_eq!(err.class(), ErrorClass::Transient);
        }
        p.heal().await;
        assert_eq!(only(&p, &pool.id).await, pod);
    }
}

/// Generate one `#[tokio::test]` per case of the run pod provider suite. `$make` is a path to an
/// `async fn() -> Option<P>` where `P: RunPodProviderUnderTest`; `None` skips the suite, unless
/// `AAP_TEST_REQUIRE_BACKEND=1`, which fails it instead.
#[macro_export]
macro_rules! run_pod_provider_conformance {
    ($make:path) => {
        $crate::run_pod_provider_conformance!(@cases $make;
            a_new_pod_serves_nobody, preparing_and_creating_twice_is_once, a_pool_lists_its_own_pods,
            a_pool_made_again_is_another_pool, a_pod_becomes_ready, a_freed_pod_keeps_its_owner,
            a_pod_that_changed_is_a_conflict, a_deleted_pod_is_gone, a_delete_reaches_that_pod_alone,
            an_invalid_pool_is_refused, an_unreachable_backend_is_a_transient_error,
        );
    };
    (@cases $make:path; $($case:ident),* $(,)?) => {
        $(
            #[tokio::test]
            async fn $case() {
                let Some(provider) = $make().await else {
                    $crate::testkit::skipped(&format!("{}: run pod provider not configured", stringify!($case)));
                    return;
                };
                $crate::testkit::run_pod::$case(provider).await;
            }
        )*
    };
}
