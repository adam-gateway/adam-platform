//! The ExternalSecrets that bring an App's key from OpenBao to the agents.
//!
//! An agent mounts a Secret of its own namespace. The key is in OpenBao, and an ExternalSecret copies it there, so each App needs one
//! in each namespace with agents. [`CopyingSecretWriter`] makes them after the write and removes them with the key. **An ExternalSecret
//! names a path and holds no value**, so the API needs no right on Secrets, and what reads OpenBao is the store's own role.

use std::future::Future;

use aap_github_app::{AppSecrets, PRIVATE_KEY_SECRET_KEY, SecretError, SecretPath, SecretWriter};
use kube::Client;
use kube::api::{Api, ApiResource, DeleteParams, DynamicObject, Patch, PatchParams};
use serde_json::{Value, json};

use crate::registry::LABEL;

/// The value of [`LABEL`] on the ExternalSecrets this writer makes.
pub const COPY_LABEL_VALUE: &str = "github-app-key";

/// The field manager of the server-side apply.
const MANAGER: &str = "aap-api";

/// The External Secrets store the copies read from: a `SecretStore` of each namespace, or a `ClusterSecretStore`. Its KV v2 mount is
/// the one the writer writes to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreRef {
    /// `SecretStore` or `ClusterSecretStore`.
    pub kind: String,
    /// Its name.
    pub name: String,
}

/// The two calls the writer needs on the ExternalSecrets of a namespace.
pub trait KeyCopies: Send + Sync {
    /// Make or update the ExternalSecret `object`.
    ///
    /// # Errors
    ///
    /// [`SecretError`].
    fn apply(
        &self,
        namespace: &str,
        name: &str,
        object: &Value,
    ) -> impl Future<Output = Result<(), SecretError>> + Send;

    /// Remove the ExternalSecret `name`, and with it the Secret it owns. One that is gone is no error.
    ///
    /// # Errors
    ///
    /// [`SecretError`].
    fn delete(
        &self,
        namespace: &str,
        name: &str,
    ) -> impl Future<Output = Result<(), SecretError>> + Send;
}

/// The ExternalSecrets of a cluster.
#[derive(Clone)]
pub struct KubeKeyCopies {
    client: Client,
}

impl KubeKeyCopies {
    /// Over `client`.
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    fn api(&self, namespace: &str) -> Api<DynamicObject> {
        let resource = ApiResource {
            group: "external-secrets.io".to_owned(),
            version: "v1".to_owned(),
            api_version: "external-secrets.io/v1".to_owned(),
            kind: "ExternalSecret".to_owned(),
            plural: "externalsecrets".to_owned(),
        };
        Api::namespaced_with(self.client.clone(), namespace, &resource)
    }
}

fn failed(error: &kube::Error, namespace: &str, name: &str) -> SecretError {
    match error {
        kube::Error::Api(status) => SecretError::Refused(format!(
            "the API server answered {} ({}) for the ExternalSecret {name} of {namespace}",
            status.code, status.reason
        )),
        _ => SecretError::Unavailable("the API server cannot be reached".to_owned()),
    }
}

impl KeyCopies for KubeKeyCopies {
    async fn apply(&self, namespace: &str, name: &str, object: &Value) -> Result<(), SecretError> {
        self.api(namespace)
            .patch(
                name,
                &PatchParams::apply(MANAGER).force(),
                &Patch::Apply(object),
            )
            .await
            .map(|_| ())
            .map_err(|e| failed(&e, namespace, name))
    }

    async fn delete(&self, namespace: &str, name: &str) -> Result<(), SecretError> {
        match self
            .api(namespace)
            .delete(name, &DeleteParams::default())
            .await
        {
            Ok(_) => Ok(()),
            Err(kube::Error::Api(status)) if status.code == 404 => Ok(()),
            Err(e) => Err(failed(&e, namespace, name)),
        }
    }
}

/// A [`SecretWriter`] that writes to `inner` and then has the key copied to every namespace with agents.
#[derive(Clone)]
pub struct CopyingSecretWriter<W, C> {
    inner: W,
    copies: C,
    namespaces: Vec<String>,
    store: StoreRef,
}

impl<W: SecretWriter, C: KeyCopies> CopyingSecretWriter<W, C> {
    /// Over `inner`, into `namespaces` through `store`. No namespace: no copy is made, and the deployment makes the ExternalSecrets.
    pub fn new(inner: W, copies: C, namespaces: Vec<String>, store: StoreRef) -> Self {
        Self {
            inner,
            copies,
            namespaces,
            store,
        }
    }

    fn object(&self, namespace: &str, name: &str, path: &SecretPath) -> Value {
        json!({
            "apiVersion": "external-secrets.io/v1",
            "kind": "ExternalSecret",
            "metadata": {
                "name": name,
                "namespace": namespace,
                "labels": {LABEL: COPY_LABEL_VALUE},
            },
            "spec": {
                // GitHub never changes a key, and a removed App's copy goes with this object.
                "refreshInterval": "1h",
                "secretStoreRef": {"kind": self.store.kind, "name": self.store.name},
                "target": {"name": name, "creationPolicy": "Owner", "deletionPolicy": "Delete"},
                "data": [{
                    "secretKey": PRIVATE_KEY_SECRET_KEY,
                    "remoteRef": {"key": path.as_str(), "property": "private_key"},
                }],
            },
        })
    }
}

/// `github-apps/<app_id>/key` to `github-app-<app_id>`, the name `AppRecord::private_key_secret_ref` gives. `None`: not a key's path.
fn copy_of(path: &SecretPath) -> Option<String> {
    path.as_str()
        .strip_prefix("github-apps/")
        .and_then(|rest| rest.strip_suffix("/key"))
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .map(|id| format!("github-app-{id}"))
}

impl<W: SecretWriter, C: KeyCopies> SecretWriter for CopyingSecretWriter<W, C> {
    async fn put(&self, path: &SecretPath, secrets: AppSecrets) -> Result<(), SecretError> {
        self.inner.put(path, secrets).await?;
        let Some(name) = copy_of(path) else {
            return Ok(());
        };
        for namespace in &self.namespaces {
            self.copies
                .apply(namespace, &name, &self.object(namespace, &name, path))
                .await?;
        }
        Ok(())
    }

    async fn remove(&self, path: &SecretPath) -> Result<(), SecretError> {
        if let Some(name) = copy_of(path) {
            for namespace in &self.namespaces {
                self.copies.delete(namespace, &name).await?;
            }
        }
        self.inner.remove(path).await
    }
}
