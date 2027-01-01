//! The run pod provider suite runs on the in-memory provider, and fails one that is meant to fail.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use aap_ports::memory::MemoryRunPodProvider;
use aap_ports::testkit::RunPodProviderUnderTest;
use aap_ports::testkit::run_pod::{a_pod_that_changed_is_a_conflict, sample_pool};
use aap_ports::{
    RunPod, RunPodError, RunPodLease, RunPodProvider, RunPodRef, RunPoolId, RunPoolSpec,
};
use futures::future::BoxFuture;

mod memory {
    async fn make() -> Option<aap_ports::memory::MemoryRunPodProvider> {
        Some(aap_ports::memory::MemoryRunPodProvider::new())
    }
    aap_ports::run_pod_provider_conformance!(make);
}

/// Marks whatever pod has the uid now, whoever changed it since.
struct Careless(MemoryRunPodProvider);

impl RunPodProvider for Careless {
    fn prepare<'a>(&'a self, pool: &'a RunPoolSpec) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.0.prepare(pool)
    }
    fn list<'a>(&'a self, pool: &'a RunPoolId) -> BoxFuture<'a, Result<Vec<RunPod>, RunPodError>> {
        self.0.list(pool)
    }
    fn create<'a>(
        &'a self,
        pool: &'a RunPoolSpec,
        ordinal: u32,
    ) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.0.create(pool, ordinal)
    }
    fn assign<'a>(
        &'a self,
        pod: &'a RunPodRef,
        lease: &'a RunPodLease,
    ) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            let now = self.0.list(&pod.pool).await?;
            let fresh = now.into_iter().find(|p| p.id.uid == pod.uid).unwrap();
            self.0.assign(&fresh.id, lease).await
        })
    }
    fn free<'a>(&'a self, pod: &'a RunPodRef, at: i64) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.0.free(pod, at)
    }
    fn delete<'a>(&'a self, pod: &'a RunPodRef) -> BoxFuture<'a, Result<(), RunPodError>> {
        self.0.delete(pod)
    }
}

impl RunPodProviderUnderTest for Careless {
    async fn make_ready(&self, pool: &RunPoolId, ordinal: u32, since: i64) {
        self.0.make_ready(pool, ordinal, since).await;
    }
    async fn break_backend(&self) {
        self.0.break_backend().await;
    }
    async fn heal(&self) {
        self.0.heal().await;
    }
}

#[tokio::test]
#[should_panic(expected = "called `Result::unwrap_err()` on an `Ok` value")]
async fn the_suite_fails_a_provider_that_ignores_the_version() {
    a_pod_that_changed_is_a_conflict(Careless(MemoryRunPodProvider::new())).await;
}

#[test]
fn a_pool_is_checked_before_anything_is_made() {
    assert!(sample_pool("ns").check().is_ok());
    let faults: [fn(&mut RunPoolSpec); 9] = [
        |p| p.id.name = "Upper".to_owned(),
        |p| p.id.name = "a.b".to_owned(),
        |p| p.id.uid.clear(),
        |p| p.digest.clear(),
        |p| p.template.image.clear(),
        |p| p.template.command.clear(),
        |p| p.template.mount_path = "work".to_owned(),
        |p| p.template.security.fs_group = 0,
        |p| p.dns.namespaces = None,
    ];
    for (at, fault) in faults.into_iter().enumerate() {
        let mut pool = sample_pool("ns");
        fault(&mut pool);
        assert!(
            matches!(pool.check(), Err(RunPodError::Invalid(_))),
            "fault {at}"
        );
    }
}
