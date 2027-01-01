//! `MemoryToolServerProvider`: a [`ToolServerProvider`] that keeps its servers in memory and enforces the rules of the port.

use std::collections::BTreeMap;
use std::sync::Arc;

use futures::future::BoxFuture;

use super::Cell;
use crate::testkit::ToolServerProviderUnderTest;
use crate::{ToolServerError, ToolServerId, ToolServerProvider, ToolServerSpec, ToolServerState};

#[derive(Default)]
struct State {
    /// By namespace and name, as a backend names them.
    servers: BTreeMap<(String, String), (ToolServerSpec, ToolServerState)>,
    broken: bool,
}

impl State {
    fn reach(&self) -> Result<(), ToolServerError> {
        if self.broken {
            return Err(ToolServerError::Unavailable("scripted: unreachable".into()));
        }
        Ok(())
    }
}

fn key(id: &ToolServerId) -> (String, String) {
    (id.namespace.clone(), id.name.clone())
}

/// An in-memory [`ToolServerProvider`]. A server starts not ready, and the test says when it is. Cheap to clone: every clone is a
/// handle on the same servers.
#[derive(Clone, Default)]
pub struct MemoryToolServerProvider {
    state: Arc<Cell<State>>,
}

impl MemoryToolServerProvider {
    /// A provider with no server.
    pub fn new() -> Self {
        Self::default()
    }

    /// What runs under that name.
    pub fn running(&self, namespace: &str, name: &str) -> Option<ToolServerSpec> {
        self.state.with(|s| {
            s.servers
                .get(&(namespace.to_owned(), name.to_owned()))
                .map(|(spec, _)| spec.clone())
        })
    }
}

impl ToolServerProvider for MemoryToolServerProvider {
    fn ensure<'a>(
        &'a self,
        server: &'a ToolServerSpec,
    ) -> BoxFuture<'a, Result<ToolServerState, ToolServerError>> {
        Box::pin(async move {
            server.check()?;
            self.state.with(|s| {
                s.reach()?;
                let held = s
                    .servers
                    .entry(key(&server.id))
                    .or_insert_with(|| (server.clone(), ToolServerState::default()));
                if held.0.id != server.id {
                    return Err(ToolServerError::NameTaken(format!(
                        "the server {}",
                        server.id.name
                    )));
                }
                // Who may call it is no property of its pods.
                let pods = |spec: &ToolServerSpec| ToolServerSpec {
                    callers: Vec::new(),
                    egress: Vec::new(),
                    ..spec.clone()
                };
                if pods(&held.0) != pods(server) {
                    held.1.settled = false;
                }
                held.0 = server.clone();
                Ok(held.1)
            })
        })
    }

    fn stop<'a>(&'a self, server: &'a ToolServerId) -> BoxFuture<'a, Result<(), ToolServerError>> {
        Box::pin(async move {
            self.state.with(|s| {
                s.reach()?;
                if s.servers
                    .get(&key(server))
                    .is_some_and(|(held, _)| held.id == *server)
                {
                    s.servers.remove(&key(server));
                }
                Ok(())
            })
        })
    }
}

impl ToolServerProviderUnderTest for MemoryToolServerProvider {
    async fn make_ready(&self, server: &ToolServerId) {
        self.state.with(|s| {
            if let Some((spec, state)) = s.servers.get_mut(&key(server)) {
                *state = ToolServerState {
                    ready: spec.replicas,
                    settled: true,
                };
            }
        });
    }
    async fn callers(&self, server: &ToolServerId) -> Option<Vec<String>> {
        self.running(&server.namespace, &server.name)
            .map(|s| s.callers)
    }
    async fn break_backend(&self) {
        self.state.with(|s| s.broken = true);
    }
    async fn heal(&self) {
        self.state.with(|s| s.broken = false);
    }
}
