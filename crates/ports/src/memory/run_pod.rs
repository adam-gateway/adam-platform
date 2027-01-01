//! `MemoryRunPodProvider`: a [`RunPodProvider`] that keeps its pods in memory and enforces the rules of the port.

use std::collections::BTreeMap;
use std::sync::Arc;

use futures::future::BoxFuture;

use super::Cell;
use crate::testkit::RunPodProviderUnderTest;
use crate::{
    RunPod, RunPodError, RunPodLease, RunPodPhase, RunPodProvider, RunPodRef, RunPoolId,
    RunPoolSpec,
};

#[derive(Default)]
struct State {
    /// By pool and number.
    pods: BTreeMap<(RunPoolId, u32), RunPod>,
    prepared: Vec<RunPoolId>,
    made: u64,
    version: u64,
    now: i64,
    broken: bool,
}

impl State {
    fn reach(&self) -> Result<(), RunPodError> {
        if self.broken {
            return Err(RunPodError::Unavailable("scripted: unreachable".into()));
        }
        Ok(())
    }

    /// The pod that was listed, as it is now.
    fn held(&mut self, pod: &RunPodRef) -> Result<&mut RunPod, RunPodError> {
        self.reach()?;
        self.version += 1;
        let version = self.version.to_string();
        let held = self
            .pods
            .values_mut()
            .find(|p| p.id == *pod)
            .ok_or_else(|| RunPodError::Conflict(pod.name.clone()))?;
        held.id.version = version;
        Ok(held)
    }
}

/// An in-memory [`RunPodProvider`]. A pod starts not ready, and the test says when it is. Cheap to clone: every clone is a
/// handle on the same pods.
#[derive(Clone, Default)]
pub struct MemoryRunPodProvider {
    state: Arc<Cell<State>>,
}

impl MemoryRunPodProvider {
    /// A provider with no pod.
    pub fn new() -> Self {
        Self::default()
    }

    /// The time the pods are made and marked at.
    pub fn set_now(&self, now: i64) {
        self.state.with(|s| s.now = now);
    }

    /// Puts a pod in a phase.
    pub fn set_phase(&self, pool: &RunPoolId, ordinal: u32, phase: RunPodPhase) {
        self.state.with(|s| {
            s.version += 1;
            let version = s.version.to_string();
            if let Some(pod) = s.pods.get_mut(&(pool.clone(), ordinal)) {
                pod.phase = phase;
                pod.id.version = version;
            }
        });
    }

    /// The pools whose shared parts were made.
    pub fn prepared(&self) -> Vec<RunPoolId> {
        self.state.with(|s| s.prepared.clone())
    }
}

impl RunPodProvider for MemoryRunPodProvider {
    fn prepare<'a>(&'a self, pool: &'a RunPoolSpec) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            pool.check()?;
            self.state.with(|s| {
                s.reach()?;
                if !s.prepared.contains(&pool.id) {
                    s.prepared.push(pool.id.clone());
                }
                Ok(())
            })
        })
    }

    fn list<'a>(&'a self, pool: &'a RunPoolId) -> BoxFuture<'a, Result<Vec<RunPod>, RunPodError>> {
        Box::pin(async move {
            self.state.with(|s| {
                s.reach()?;
                Ok(s.pods
                    .values()
                    .filter(|p| p.id.pool == *pool)
                    .cloned()
                    .collect())
            })
        })
    }

    fn create<'a>(
        &'a self,
        pool: &'a RunPoolSpec,
        ordinal: u32,
    ) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            pool.check()?;
            self.state.with(|s| {
                s.reach()?;
                let name = format!("{}-run-{ordinal}", pool.id.name);
                if let Some(held) = s
                    .pods
                    .values()
                    .find(|p| p.id.name == name && p.id.pool.namespace == pool.id.namespace)
                {
                    return if held.id.pool == pool.id {
                        Ok(())
                    } else {
                        Err(RunPodError::NameTaken(name))
                    };
                }
                s.made += 1;
                s.version += 1;
                let pod = RunPod {
                    id: RunPodRef {
                        pool: pool.id.clone(),
                        name,
                        uid: format!("pod-{}", s.made),
                        version: s.version.to_string(),
                    },
                    ordinal,
                    phase: RunPodPhase::NotReady { since: s.now },
                    digest: pool.digest.clone(),
                    lease: None,
                    owner: None,
                    freed_at: None,
                };
                s.pods.insert((pool.id.clone(), ordinal), pod);
                Ok(())
            })
        })
    }

    fn assign<'a>(
        &'a self,
        pod: &'a RunPodRef,
        lease: &'a RunPodLease,
    ) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            self.state.with(|s| {
                let held = s.held(pod)?;
                held.lease = Some(lease.uid.clone());
                held.owner = Some(lease.owner.clone());
                held.freed_at = None;
                Ok(())
            })
        })
    }

    fn free<'a>(&'a self, pod: &'a RunPodRef, at: i64) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            self.state.with(|s| {
                let held = s.held(pod)?;
                held.lease = None;
                held.freed_at = Some(at);
                Ok(())
            })
        })
    }

    fn delete<'a>(&'a self, pod: &'a RunPodRef) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            self.state.with(|s| {
                s.reach()?;
                s.pods.retain(|_, held| held.id.uid != pod.uid);
                Ok(())
            })
        })
    }
}

impl RunPodProviderUnderTest for MemoryRunPodProvider {
    async fn make_ready(&self, pool: &RunPoolId, ordinal: u32, since: i64) {
        self.set_phase(pool, ordinal, RunPodPhase::Ready { since });
    }

    async fn break_backend(&self) {
        self.state.with(|s| s.broken = true);
    }

    async fn heal(&self) {
        self.state.with(|s| s.broken = false);
    }
}
