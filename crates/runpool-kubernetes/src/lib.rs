//! The Kubernetes [`RunPodProvider`] (§59b, AD-034, AD-020): bare pods that a `RunEnvironment` owns.
//!
//! For the pool `<pool>` of a namespace it makes:
//!
//! * the pods `<pool>-run-<number>`, each with a volume of its own that is deleted with it. A pod holds no token, runs as
//!   nobody special and may gain nothing;
//! * the ServiceAccount `<pool>-run`, with no rights, unless the pool names an account;
//! * the NetworkPolicy `<pool>-run`: nothing reaches a pod, and a pod reaches the resolver and nothing else.
//!
//! All of them carry an owner reference to the `RunEnvironment`, so they go when it does. What is asked for is decided
//! elsewhere (`aap_domain::run_pool`): this crate holds no rule about who gets which pod.

#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod observe;
mod render;

use std::fmt::Debug;

use aap_ports::{
    RunPod, RunPodError, RunPodLease, RunPodProvider, RunPodRef, RunPoolId, RunPoolSpec,
};
use aap_runtime_kubernetes::names::FIELD_MANAGER;
use futures::future::BoxFuture;
use k8s_openapi::api::core::v1::{Pod, ServiceAccount};
use k8s_openapi::api::networking::v1::NetworkPolicy;
use kube::api::{DeleteParams, ListParams, Patch, PatchParams, PostParams, Preconditions};
use kube::{Api, Client, Resource};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub use render::{
    DIGEST_ANNOTATION, FREED_AT_ANNOTATION, LEASE_ANNOTATION, MANAGED_BY, ORDINAL_LABEL,
    OWNER_ANNOTATION, POOL_LABEL, pod_name, shared_name,
};

/// Makes the pods of run pools with a Kubernetes client.
#[derive(Clone)]
pub struct KubernetesRunPodProvider {
    client: Client,
}

impl KubernetesRunPodProvider {
    /// A provider that speaks to `client`.
    pub const fn new(client: Client) -> Self {
        Self { client }
    }

    fn pods(&self, pool: &RunPoolId) -> Api<Pod> {
        Api::namespaced(self.client.clone(), &pool.namespace)
    }

    /// Applies an object of the pool's, unless the name is somebody else's.
    async fn apply<K>(&self, pool: &RunPoolId, name: &str, object: &K) -> Result<(), RunPodError>
    where
        K: Resource<Scope = kube::core::NamespaceResourceScope, DynamicType = ()>
            + Clone
            + Serialize
            + DeserializeOwned
            + Debug,
    {
        let api: Api<K> = Api::namespaced(self.client.clone(), &pool.namespace);
        if let Some(held) = api.get_opt(name).await.map_err(failed)?
            && !render::is_of(held.meta(), pool)
        {
            return Err(taken::<K>(name));
        }
        api.patch(
            name,
            &PatchParams::apply(FIELD_MANAGER).force(),
            &Patch::Apply(object),
        )
        .await
        .map(drop)
        .map_err(failed)
    }

    /// Changes a pod's annotations, if it is still what was listed. `null` takes one away.
    async fn mark(&self, pod: &RunPodRef, annotations: Value) -> Result<(), RunPodError> {
        let patch = json!({
            "metadata": {
                "uid": pod.uid,
                "resourceVersion": pod.version,
                "annotations": annotations,
            }
        });
        self.pods(&pod.pool)
            .patch(&pod.name, &PatchParams::default(), &Patch::Merge(&patch))
            .await
            .map(drop)
            .map_err(|e| match code(&e) {
                Some(404 | 409) => RunPodError::Conflict(pod.name.clone()),
                _ => failed(e),
            })
    }
}

impl RunPodProvider for KubernetesRunPodProvider {
    fn prepare<'a>(&'a self, pool: &'a RunPoolSpec) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            pool.check()?;
            let name = shared_name(&pool.id);
            // The policy first: no pod of the pool may ever run without it.
            self.apply::<NetworkPolicy>(&pool.id, &name, &render::network_policy(pool))
                .await?;
            if pool.template.service_account.is_none() {
                self.apply::<ServiceAccount>(&pool.id, &name, &render::account(pool))
                    .await?;
            }
            Ok(())
        })
    }

    fn list<'a>(&'a self, pool: &'a RunPoolId) -> BoxFuture<'a, Result<Vec<RunPod>, RunPodError>> {
        Box::pin(async move {
            let found = self
                .pods(pool)
                .list(&ListParams::default().labels(&render::selector(pool)))
                .await
                .map_err(failed)?;
            let mut pods: Vec<RunPod> = found
                .items
                .iter()
                .filter(|p| render::is_of(&p.metadata, pool))
                .filter_map(|p| observe::pod(p, pool))
                .collect();
            pods.sort_by_key(|p| p.ordinal);
            Ok(pods)
        })
    }

    fn create<'a>(
        &'a self,
        pool: &'a RunPoolSpec,
        ordinal: u32,
    ) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            pool.check()?;
            let pods = self.pods(&pool.id);
            let pod = render::pod(pool, ordinal)?;
            let params = PostParams {
                field_manager: Some(FIELD_MANAGER.to_owned()),
                ..PostParams::default()
            };
            match pods.create(&params, &pod).await {
                Ok(_) => Ok(()),
                Err(e) if code(&e) == Some(409) => {
                    let name = pod_name(&pool.id, ordinal);
                    match pods.get_opt(&name).await.map_err(failed)? {
                        Some(held) if !render::is_of(&held.metadata, &pool.id) => {
                            Err(taken::<Pod>(&name))
                        }
                        // Made already, or gone again since: the next plan sees which.
                        _ => Ok(()),
                    }
                }
                Err(e) => Err(failed(e)),
            }
        })
    }

    fn assign<'a>(
        &'a self,
        pod: &'a RunPodRef,
        lease: &'a RunPodLease,
    ) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            self.mark(
                pod,
                json!({
                    LEASE_ANNOTATION: lease.uid,
                    OWNER_ANNOTATION: json!(lease.owner).to_string(),
                    FREED_AT_ANNOTATION: null,
                }),
            )
            .await
        })
    }

    fn free<'a>(&'a self, pod: &'a RunPodRef, at: i64) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            self.mark(
                pod,
                json!({ LEASE_ANNOTATION: null, FREED_AT_ANNOTATION: at.to_string() }),
            )
            .await
        })
    }

    fn delete<'a>(&'a self, pod: &'a RunPodRef) -> BoxFuture<'a, Result<(), RunPodError>> {
        Box::pin(async move {
            let params = DeleteParams {
                preconditions: Some(Preconditions {
                    uid: Some(pod.uid.clone()),
                    resource_version: None,
                }),
                ..DeleteParams::default()
            };
            match self.pods(&pod.pool).delete(&pod.name, &params).await {
                Ok(_) => Ok(()),
                // Gone, or the name is another pod's now.
                Err(e) if matches!(code(&e), Some(404 | 409)) => Ok(()),
                Err(e) => Err(failed(e)),
            }
        })
    }
}

fn code(e: &kube::Error) -> Option<u16> {
    match e {
        kube::Error::Api(status) => Some(status.code),
        _ => None,
    }
}

fn taken<K: Resource<DynamicType = ()>>(name: &str) -> RunPodError {
    RunPodError::NameTaken(format!("the {} {name}", K::kind(&())))
}

fn failed(e: kube::Error) -> RunPodError {
    match &e {
        kube::Error::Api(status) => match status.code {
            400 | 422 => RunPodError::Invalid(status.message.clone()),
            403 => RunPodError::Refused(status.message.clone()),
            _ => RunPodError::Unavailable(Box::new(e)),
        },
        _ => RunPodError::Unavailable(Box::new(e)),
    }
}
