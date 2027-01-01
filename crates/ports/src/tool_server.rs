//! `ToolServerProvider`: runs a tool server and lets its callers in (§32, AD-020).
//!
//! A server is a `HostedToolServer`. Whether the deployment allows it is decided by `aap_domain::tool_server_spec`; a provider only
//! keeps it running, and holds no rule of its own. This crate names no Kubernetes type.
//!
//! Three rules hold for every provider:
//!
//! * **Every call is safe to repeat.** [`ensure`](ToolServerProvider::ensure) makes what is missing and repairs the rest.
//! * **Nobody but the callers gets in**, from before the server starts. With no caller, nobody does.
//! * **What is not the server's is never touched.** A name taken by something else is [`ToolServerError::NameTaken`].

use std::collections::BTreeMap;

use futures::future::BoxFuture;

use crate::{BoxError, Classify, ErrorClass, IpBlock, Peer, Resources, SecretRef};

/// Which server: a `HostedToolServer` by namespace, name and uid. One made again under the same name is another server.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ToolServerId {
    /// The namespace, which its callers share.
    pub namespace: String,
    /// The name.
    pub name: String,
    /// The uid.
    pub uid: String,
}

impl std::fmt::Display for ToolServerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.namespace, self.name)
    }
}

/// What a provider keeps running. The rest is its fixed hardening: a plain user, a read-only root, no token, no capability and no
/// privilege escalation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolServerSpec {
    /// The server.
    pub id: ToolServerId,
    /// The image, with its digest.
    pub image: String,
    /// The arguments of its entrypoint.
    pub args: Vec<String>,
    /// Its plain variables.
    pub env: BTreeMap<String, String>,
    /// Its variables that come from a Secret, by name. Never a value (AD-024).
    pub secret_env: BTreeMap<String, SecretRef>,
    /// The port it listens on.
    pub port: u16,
    /// What it is given and may use.
    pub resources: Resources,
    /// The sandbox, when there is one.
    pub runtime_class: Option<String>,
    /// How many pods.
    pub replicas: u32,
    /// The agents whose pods may call it, by name.
    pub callers: Vec<String>,
    /// Where names are resolved.
    pub dns: Peer,
    /// What else it may connect to.
    pub egress: Vec<ToolServerPeer>,
}

/// Addresses a server may connect to, over TCP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolServerPeer {
    /// The range, and what is left out of it.
    pub range: IpBlock,
    /// The ports.
    pub ports: Vec<u16>,
}

impl ToolServerSpec {
    /// Whether a provider may be asked about it.
    ///
    /// # Errors
    ///
    /// [`ToolServerError::Invalid`] names the first fault.
    pub fn check(&self) -> Result<(), ToolServerError> {
        let bad = |why: &str| Err(ToolServerError::Invalid(why.to_owned()));
        if self.id.name.is_empty() || self.id.uid.is_empty() {
            return bad("the server has no name or no uid");
        }
        if !self.image.contains("@sha256:") {
            return bad("the image has no digest");
        }
        if self.port < 1024 {
            return bad("the port is below 1024, and the server does not run as root");
        }
        if self.replicas == 0 {
            return bad("the server has at least one pod");
        }
        if !self.resources.limits.contains_key("memory") {
            return bad("the server has no memory limit");
        }
        if self.dns.pods.is_none() && self.dns.namespaces.is_none() && self.dns.cidr.is_none() {
            return bad("the resolver the server may reach is not named");
        }
        Ok(())
    }
}

/// How a server is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolServerState {
    /// The pods that can serve, of any spec.
    pub ready: u32,
    /// Every pod is of the current spec and can serve.
    pub settled: bool,
}

/// Keeps tool servers running.
pub trait ToolServerProvider: Send + Sync {
    /// Makes or repairs a server, and says how it is doing.
    fn ensure<'a>(
        &'a self,
        server: &'a ToolServerSpec,
    ) -> BoxFuture<'a, Result<ToolServerState, ToolServerError>>;

    /// Stops a server: no pod of it runs any more. One that does not run, or another's name: nothing happens.
    fn stop<'a>(&'a self, server: &'a ToolServerId) -> BoxFuture<'a, Result<(), ToolServerError>>;
}

/// Why a [`ToolServerProvider`] call failed.
#[derive(Debug, thiserror::Error)]
pub enum ToolServerError {
    /// The spec breaks a rule every provider relies on, or the backend calls it invalid.
    #[error("invalid tool server: {0}")]
    Invalid(String),
    /// Something that is not the server's has the name.
    #[error("{0} exists and is not this server's")]
    NameTaken(String),
    /// The backend could not be reached, or failed for a reason that may pass.
    #[error("the tool server backend is unavailable")]
    Unavailable(#[source] BoxError),
}

impl Classify for ToolServerError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Invalid(_) | Self::NameTaken(_) => ErrorClass::Invalid,
            Self::Unavailable(_) => ErrorClass::Transient,
        }
    }
}
