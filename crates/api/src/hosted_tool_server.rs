//! `HostedToolServer`: a tool server the operator runs in the cluster (§32).
//!
//! It is the process. A [`ToolProvider`](crate::ToolProvider) stays what agents name, and points at the process with
//! `spec.mcp.serverRef`. The address follows from the two names ([`tool_server_url`]), so no agent reads this kind.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::ResourceRequirements;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Condition;
use kube::{CustomResource, KubeSchema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::common::NameRef;
use crate::config::SecretEnv;

/// The longest name of a server: what is made for it is named `<name>-tools`, which is a DNS label.
pub const MAX_TOOL_SERVER_NAME: usize = 50;

/// The name of everything made for the server `name`: its Deployment, Service, ServiceAccount and NetworkPolicy.
pub fn tool_server_object(name: &str) -> String {
    format!("{name}-tools")
}

/// Where the server `name` of `namespace` answers inside the cluster. Its Service listens on port 80 whatever the port of the
/// container is, so the address follows from the names alone.
pub fn tool_server_url(namespace: &str, name: &str, path: &str) -> String {
    format!("http://{}.{namespace}.svc{path}", tool_server_object(name))
}

/// A tool server the operator runs: one container that speaks MCP over Streamable HTTP. Served only where the deployment turns
/// it on, and only for the images it allows.
// kube-derive's repeated `printcolumn(type_ = …)` trips this lint (a false positive).
#[allow(clippy::duplicated_attributes)]
#[derive(CustomResource, KubeSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[kube(
    group = "agents.vymalo.com",
    version = "v1alpha1",
    kind = "HostedToolServer",
    plural = "hostedtoolservers",
    namespaced,
    status = "HostedToolServerStatus",
    derive = "PartialEq",
    doc = "A tool server the operator runs in the cluster. A ToolProvider points at it with spec.mcp.serverRef, and agents name that ToolProvider. Off unless the deployment sets toolServers.enabled.",
    printcolumn(
        name = "Ready",
        type_ = "string",
        json_path = ".status.conditions[?(@.type=='Ready')].status"
    ),
    printcolumn(
        name = "Image",
        type_ = "string",
        json_path = ".spec.image.ref",
        priority = 1
    ),
    printcolumn(
        name = "Age",
        type_ = "date",
        json_path = ".metadata.creationTimestamp"
    )
)]
#[serde(rename_all = "camelCase")]
#[x_kube(validation = Rule::new("!has(self.resourceClassRef) || !has(self.resources)").message("resourceClassRef is exclusive with resources"))]
pub struct HostedToolServerSpec {
    /// What runs.
    pub image: ToolServerImage,

    /// The port the server listens on, 1024 to 65535: it does not run as root.
    #[schemars(range(min = 1024, max = 65535))]
    pub port: u16,

    /// The transport it speaks. Absent means `streamable-http`, the only one served: a stdio server needs a bridge in front of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<crate::ProviderTransport>,

    /// The arguments of the image's entrypoint, at most 64.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 64))]
    pub args: Vec<String>,

    /// Plain variables, at most 64. Never a secret: use `secretEnv`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(extend("maxProperties" = 64))]
    pub env: BTreeMap<String, String>,

    /// Variables whose value is a key of a Secret of this namespace, at most 32. The operator copies the reference and never reads
    /// the value (AD-024). A name is in one of `env` and `secretEnv`, once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 32))]
    pub secret_env: Vec<SecretEnv>,

    /// CPU and memory of the container. Exclusive with `resourceClassRef`; one of the two gives a memory limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourceRequirements>,

    /// The `ResourceClass` of this namespace that gives the size and the sandbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_class_ref: Option<NameRef>,

    /// How many pods, 1 to 5. Two or more only for a server that keeps nothing in memory between calls.
    #[serde(default = "one")]
    #[schemars(range(min = 1, max = 5))]
    pub replicas: u8,

    /// Where the server may connect to, at most 16. Empty: it resolves names and reaches nothing. A network policy knows addresses,
    /// not host names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = 16))]
    pub egress: Vec<ToolServerEgress>,
}

fn one() -> u8 {
    1
}

/// The image of a tool server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, KubeSchema)]
pub struct ToolServerImage {
    /// The image with its digest (`registry/repository@sha256:…`). The deployment must allow the repository.
    #[serde(rename = "ref")]
    #[schemars(length(max = 512))]
    #[x_kube(validation = Rule::new("self.matches('^[^@[:space:]]+@sha256:[0-9a-f]{64}$')").message("image.ref ends with the digest of the image: @sha256: and 64 hexadecimal digits"))]
    pub reference: String,
}

/// One range of addresses a tool server may connect to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, KubeSchema)]
pub struct ToolServerEgress {
    /// An IPv4 range (`203.0.113.0/24`). The private ranges inside a wider one are left out of it, so `0.0.0.0/0` is the internet and
    /// not the cluster. To reach a private address, name a range that is itself private.
    #[schemars(length(max = 18))]
    #[x_kube(validation = Rule::new("self.matches('^[0-9]{1,3}([.][0-9]{1,3}){3}/[0-9]{1,2}$')").message("egress[].cidr is an IPv4 range, such as 203.0.113.0/24"))]
    pub cidr: String,

    /// The TCP ports, 1 to 8 of them.
    #[schemars(length(min = 1, max = 8), inner(range(min = 1, max = 65535)))]
    pub ports: Vec<u16>,
}

/// What the operator observed of a `HostedToolServer`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostedToolServerStatus {
    /// The `metadata.generation` the controller last judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_generation: Option<i64>,

    /// The pods that can serve now.
    #[serde(default)]
    pub ready_replicas: u32,

    /// The `AgentService`s whose config reaches the server through a `ToolProvider`, sorted, at most 64. Only the pods of these agents
    /// and of those counted in `usedByMore` may call it.
    #[serde(default)]
    pub used_by: Vec<String>,

    /// How many agents are not in `usedBy` (absent when there are at most 64).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub used_by_more: i32,

    /// `Accepted` (the deployment runs it) and `Ready` (every pod can serve). The reasons are in [`tool_server_reason`].
    #[serde(default)]
    pub conditions: Vec<Condition>,
}

fn is_zero(n: &i32) -> bool {
    *n == 0
}

/// Condition types of a `HostedToolServer`.
pub mod tool_server_condition {
    /// The server passed every check, and the operator keeps it running.
    pub const ACCEPTED: &str = "Accepted";
    /// Every pod of the current spec can serve.
    pub const READY: &str = "Ready";
}

/// Reasons of the conditions of a `HostedToolServer`.
pub mod tool_server_reason {
    /// `Accepted=True`.
    pub const ACCEPTED: &str = "Accepted";
    /// `Accepted=False`: the spec breaks a rule. What ran before still runs.
    pub const INVALID: &str = "Invalid";
    /// `Accepted=False`: the deployment does not allow the image, or no longer. Nothing of the server runs.
    pub const IMAGE_NOT_ALLOWED: &str = "ImageNotAllowed";
    /// `Accepted=False`: the deployment does not allow the `RuntimeClass` of the size. Nothing of the server runs.
    pub const RUNTIME_CLASS_NOT_ALLOWED: &str = "RuntimeClassNotAllowed";
    /// `Accepted=False`: the `ResourceClass` is not in the namespace. What ran before still runs.
    pub const RESOURCE_CLASS_NOT_FOUND: &str = "ResourceClassNotFound";
    /// `Accepted=False`: an object that is not the server's has one of its names.
    pub const NAME_TAKEN: &str = "NameTaken";
    /// `Ready=True`.
    pub const READY: &str = "Ready";
    /// `Ready=False`: pods are on their way, or do not become ready.
    pub const NOT_READY: &str = "NotReady";
    /// `Ready=False`: the spec was not accepted.
    pub const NOT_ACCEPTED: &str = "NotAccepted";
}
