//! The in-memory tool server provider passes the suite, and the suite catches a provider that lets everybody in.

#![allow(clippy::expect_used, clippy::unwrap_used)] // tests may

use aap_ports::memory::MemoryToolServerProvider;
use aap_ports::testkit::ToolServerProviderUnderTest;
use aap_ports::testkit::tool_server::the_callers_follow_the_spec;
use aap_ports::{
    ToolServerError, ToolServerId, ToolServerProvider, ToolServerSpec, ToolServerState,
};
use futures::future::BoxFuture;

mod memory {
    async fn make() -> Option<aap_ports::memory::MemoryToolServerProvider> {
        Some(aap_ports::memory::MemoryToolServerProvider::new())
    }
    aap_ports::tool_server_provider_conformance!(make);
}

/// Forgets to take a caller's right away.
struct Careless(MemoryToolServerProvider);

impl ToolServerProvider for Careless {
    fn ensure<'a>(
        &'a self,
        server: &'a ToolServerSpec,
    ) -> BoxFuture<'a, Result<ToolServerState, ToolServerError>> {
        Box::pin(async move {
            let held = self.0.running(&server.id.namespace, &server.id.name);
            let mut server = server.clone();
            server
                .callers
                .splice(0..0, held.into_iter().flat_map(|h| h.callers));
            self.0.ensure(&server).await
        })
    }
    fn stop<'a>(&'a self, server: &'a ToolServerId) -> BoxFuture<'a, Result<(), ToolServerError>> {
        self.0.stop(server)
    }
}

impl ToolServerProviderUnderTest for Careless {
    async fn make_ready(&self, server: &ToolServerId) {
        self.0.make_ready(server).await;
    }
    async fn callers(&self, server: &ToolServerId) -> Option<Vec<String>> {
        self.0.callers(server).await
    }
    async fn break_backend(&self) {
        self.0.break_backend().await;
    }
    async fn heal(&self) {
        self.0.heal().await;
    }
}

#[tokio::test]
#[should_panic(expected = "assertion")]
async fn the_suite_catches_a_caller_that_stays() {
    the_callers_follow_the_spec(Careless(MemoryToolServerProvider::new())).await;
}
