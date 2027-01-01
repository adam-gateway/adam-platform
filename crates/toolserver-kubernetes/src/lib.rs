//! The Kubernetes [`ToolServerProvider`] (§32, AD-020): what a `HostedToolServer` runs as.
//!
//! For the server `<name>` it makes four objects, each named `<name>-tools`:
//!
//! * the NetworkPolicy: only the pods of the callers reach the server, which reaches the resolver and its `egress`;
//! * the ServiceAccount, with no rights and no token;
//! * the Service, on port 80 whatever the port of the container is;
//! * the Deployment, whose pods run as nobody special on a read-only root.
//!
//! All of them carry an owner reference to the `HostedToolServer`, so they go when it does. What may run is decided elsewhere
//! (`aap_domain::tool_server_spec`).

#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod render;

use std::fmt::Debug;

use aap_api::tool_server_object;
use aap_ports::{
    ToolServerError, ToolServerId, ToolServerProvider, ToolServerSpec, ToolServerState,
};
use aap_runtime_kubernetes::names::FIELD_MANAGER;
use futures::future::BoxFuture;
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Service, ServiceAccount};
use k8s_openapi::api::networking::v1::NetworkPolicy;
use kube::api::{DeleteParams, Patch, PatchParams, Preconditions};
use kube::{Api, Client, Resource};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use render::MANAGED_BY;

/// Runs tool servers with a Kubernetes client.
#[derive(Clone)]
pub struct KubernetesToolServerProvider {
    client: Client,
}

impl KubernetesToolServerProvider {
    /// A provider that speaks to `client`.
    pub const fn new(client: Client) -> Self {
        Self { client }
    }

    /// Applies an object of the server's, unless the name is somebody else's.
    async fn apply<K>(&self, server: &ToolServerId, object: &K) -> Result<K, ToolServerError>
    where
        K: Resource<Scope = kube::core::NamespaceResourceScope, DynamicType = ()>
            + Clone
            + Serialize
            + DeserializeOwned
            + Debug,
    {
        let name = tool_server_object(&server.name);
        let api: Api<K> = Api::namespaced(self.client.clone(), &server.namespace);
        if let Some(held) = api.get_opt(&name).await.map_err(failed)?
            && !render::is_of(held.meta(), server)
        {
            return Err(ToolServerError::NameTaken(format!(
                "the {} {name}",
                K::kind(&())
            )));
        }
        api.patch(
            &name,
            &PatchParams::apply(FIELD_MANAGER).force(),
            &Patch::Apply(object),
        )
        .await
        .map_err(failed)
    }
}

impl ToolServerProvider for KubernetesToolServerProvider {
    fn ensure<'a>(
        &'a self,
        server: &'a ToolServerSpec,
    ) -> BoxFuture<'a, Result<ToolServerState, ToolServerError>> {
        Box::pin(async move {
            server.check()?;
            let id = &server.id;
            // The policy first: no pod of the server may ever run without it.
            self.apply::<NetworkPolicy>(id, &render::network_policy(server)?)
                .await?;
            self.apply::<ServiceAccount>(id, &render::account(server)?)
                .await?;
            self.apply::<Service>(id, &render::service(server)?).await?;
            let deployment = self
                .apply::<Deployment>(id, &render::deployment(server)?)
                .await?;
            Ok(render::state(&deployment, server.replicas))
        })
    }

    fn stop<'a>(&'a self, server: &'a ToolServerId) -> BoxFuture<'a, Result<(), ToolServerError>> {
        Box::pin(async move {
            let name = tool_server_object(&server.name);
            let api: Api<Deployment> = Api::namespaced(self.client.clone(), &server.namespace);
            let Some(held) = api.get_opt(&name).await.map_err(failed)? else {
                return Ok(());
            };
            if !render::is_of(&held.metadata, server) {
                return Ok(());
            }
            let params = DeleteParams {
                preconditions: Some(Preconditions {
                    uid: held.metadata.uid,
                    resource_version: None,
                }),
                ..DeleteParams::background()
            };
            match api.delete(&name, &params).await {
                Ok(_) => Ok(()),
                // Gone, or the name is another Deployment's now.
                Err(kube::Error::Api(s)) if matches!(s.code, 404 | 409) => Ok(()),
                Err(e) => Err(failed(e)),
            }
        })
    }
}

fn failed(e: kube::Error) -> ToolServerError {
    match &e {
        kube::Error::Api(status) if matches!(status.code, 400 | 422) => {
            ToolServerError::Invalid(status.message.clone())
        }
        _ => ToolServerError::Unavailable(Box::new(e)),
    }
}
