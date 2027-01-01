//! `ResourceClass`: the size and the sandbox of an agent's pod, set once and named by the agents and environments that
//! share it (§65).
//!
//! It stands for two fields of an [`Environment`](crate::Environment): `resources` and `runtimeClassName`. A class and the
//! same values written inline are one agent. Run pods do not use it: their sizes are the deployment's `runPodClasses` (AD-031).

use k8s_openapi::api::core::v1::ResourceRequirements;
use kube::{CustomResource, KubeSchema};
use serde::{Deserialize, Serialize};

use crate::status::SharedStatus;

/// A size that agents name instead of repeating its numbers. An `AgentConfig` names it with
/// `spec.environment.resourceClassRef`, and an `AgentEnvironment` with `spec.resourceClassRef`.
// kube-derive's repeated `printcolumn(type_ = …)` trips this lint (a false positive).
#[allow(clippy::duplicated_attributes)]
#[derive(CustomResource, KubeSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[kube(
    group = "agents.vymalo.com",
    version = "v1alpha1",
    kind = "ResourceClass",
    plural = "resourceclasses",
    namespaced,
    status = "SharedStatus",
    derive = "PartialEq",
    doc = "The CPU, memory and sandbox of an agent's pod, set once and named by the AgentConfigs and AgentEnvironments that share it (resourceClassRef).",
    printcolumn(
        name = "CPU",
        type_ = "string",
        json_path = ".spec.resources.requests.cpu"
    ),
    printcolumn(
        name = "Memory",
        type_ = "string",
        json_path = ".spec.resources.requests.memory"
    ),
    printcolumn(
        name = "Runtime",
        type_ = "string",
        json_path = ".spec.runtimeClassName"
    ),
    printcolumn(
        name = "Age",
        type_ = "date",
        json_path = ".metadata.creationTimestamp"
    )
)]
#[serde(rename_all = "camelCase")]
pub struct ResourceClassSpec {
    /// CPU and memory of the agent container.
    pub resources: ResourceRequirements,

    /// The `RuntimeClass` of the pod, such as a gVisor one. The deployment must allow it. Absent: the deployment's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 253))]
    pub runtime_class_name: Option<String>,
}
