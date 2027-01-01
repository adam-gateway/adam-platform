//! A server into the Kubernetes objects it stands for. Pure.

use std::collections::BTreeMap;

use aap_api::{HostedToolServer, tool_server_object};
use aap_ports::annotations::TOOL_SERVER_LABEL;
use aap_ports::{
    Role, Selector, SelectorOperator, ToolServerError, ToolServerId, ToolServerSpec,
    ToolServerState,
};
use aap_runtime_kubernetes::names::{
    COMPONENT_LABEL, INSTANCE_LABEL, MANAGED_BY_LABEL, MANAGED_BY_VALUE, component,
};
use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Service, ServiceAccount};
use k8s_openapi::api::networking::v1::NetworkPolicy;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::Resource;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

/// `app.kubernetes.io/managed-by` of what this provider makes. Not the runtime provider's value, which lists by its own and deletes
/// what it does not know.
pub const MANAGED_BY: &str = "aap-tool-server";

/// Who the container runs as: nobody that an image or a node knows.
const USER: i64 = 65_532;
/// The port of the container and of its Service, by name.
const PORT: &str = "mcp";
/// The Service's port. The address of a server follows from its name (`aap_api::tool_server_url`), so this never changes.
const SERVICE_PORT: u16 = 80;

fn labels(server: &ToolServerId) -> BTreeMap<String, String> {
    BTreeMap::from([
        (MANAGED_BY_LABEL.to_owned(), MANAGED_BY.to_owned()),
        (TOOL_SERVER_LABEL.to_owned(), server.name.clone()),
    ])
}

/// Whether the object is this server's, and not that of one that had its name before.
pub fn is_of(meta: &ObjectMeta, server: &ToolServerId) -> bool {
    let ours = meta
        .labels
        .as_ref()
        .and_then(|l| l.get(MANAGED_BY_LABEL))
        .is_some_and(|v| v == MANAGED_BY);
    ours && meta
        .owner_references
        .iter()
        .flatten()
        .any(|o| o.controller == Some(true) && o.uid == server.uid)
}

fn meta(server: &ToolServerId) -> Value {
    json!({
        "name": tool_server_object(&server.name),
        "namespace": server.namespace,
        "labels": labels(server),
        "ownerReferences": [{
            "apiVersion": HostedToolServer::api_version(&()),
            "kind": HostedToolServer::kind(&()),
            "name": server.name,
            "uid": server.uid,
            "controller": true,
        }],
    })
}

fn typed<K: DeserializeOwned>(object: Value) -> Result<K, ToolServerError> {
    serde_json::from_value(object).map_err(|e| ToolServerError::Invalid(e.to_string()))
}

/// An account with no rights and no token.
pub fn account(server: &ToolServerSpec) -> Result<ServiceAccount, ToolServerError> {
    typed(json!({
        "apiVersion": "v1", "kind": "ServiceAccount",
        "metadata": meta(&server.id),
        "automountServiceAccountToken": false,
    }))
}

/// Port 80 to the container's.
pub fn service(server: &ToolServerSpec) -> Result<Service, ToolServerError> {
    typed(json!({
        "apiVersion": "v1", "kind": "Service",
        "metadata": meta(&server.id),
        "spec": {
            "selector": labels(&server.id),
            "ports": [{ "name": PORT, "port": SERVICE_PORT, "targetPort": PORT, "protocol": "TCP" }],
        },
    }))
}

/// The pods of the callers reach the server's port, and the server reaches the resolver and its `egress`. No caller: nobody does.
pub fn network_policy(server: &ToolServerSpec) -> Result<NetworkPolicy, ToolServerError> {
    // An agent's own pods. Its run pods carry another `managed-by`, and its egress proxy another component.
    let roles = [Role::All, Role::Worker, Role::ControlPlane].map(component);
    let ingress = if server.callers.is_empty() {
        json!([])
    } else {
        json!([{
            "from": [{ "podSelector": { "matchExpressions": [
                { "key": MANAGED_BY_LABEL, "operator": "In", "values": [MANAGED_BY_VALUE] },
                { "key": COMPONENT_LABEL, "operator": "In", "values": roles },
                { "key": INSTANCE_LABEL, "operator": "In", "values": server.callers },
            ] } }],
            "ports": [{ "protocol": "TCP", "port": server.port }],
        }])
    };
    let mut resolver = Map::new();
    if let Some(s) = &server.dns.namespaces {
        resolver.insert("namespaceSelector".to_owned(), selector(s));
    }
    if let Some(s) = &server.dns.pods {
        resolver.insert("podSelector".to_owned(), selector(s));
    }
    if let Some(b) = &server.dns.cidr {
        resolver.insert(
            "ipBlock".to_owned(),
            json!({ "cidr": b.cidr, "except": b.except }),
        );
    }
    let mut egress = vec![json!({
        "to": [resolver],
        "ports": [{ "protocol": "UDP", "port": 53 }, { "protocol": "TCP", "port": 53 }],
    })];
    egress.extend(server.egress.iter().map(|peer| {
        let ports: Vec<Value> = peer
            .ports
            .iter()
            .map(|port| json!({ "protocol": "TCP", "port": port }))
            .collect();
        json!({
            "to": [{ "ipBlock": { "cidr": peer.range.cidr, "except": peer.range.except } }],
            "ports": ports,
        })
    }));
    typed(json!({
        "apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
        "metadata": meta(&server.id),
        "spec": {
            "podSelector": { "matchLabels": labels(&server.id) },
            "policyTypes": ["Ingress", "Egress"],
            "ingress": ingress,
            "egress": egress,
        },
    }))
}

fn selector(s: &Selector) -> Value {
    let expressions: Vec<Value> = s
        .match_expressions
        .iter()
        .map(|r| {
            let operator = match r.operator {
                SelectorOperator::In => "In",
                SelectorOperator::NotIn => "NotIn",
                SelectorOperator::Exists => "Exists",
                SelectorOperator::DoesNotExist => "DoesNotExist",
            };
            json!({ "key": r.key, "operator": operator, "values": r.values })
        })
        .collect();
    json!({ "matchLabels": s.match_labels, "matchExpressions": expressions })
}

/// The pods.
pub fn deployment(server: &ToolServerSpec) -> Result<Deployment, ToolServerError> {
    let plain = server
        .env
        .iter()
        .map(|(name, value)| json!({ "name": name, "value": value }));
    let secret = server.secret_env.iter().map(|(name, r)| {
        json!({ "name": name, "valueFrom": { "secretKeyRef": { "name": r.name, "key": r.key } } })
    });
    let env: Vec<Value> = plain.chain(secret).collect();
    let mut pod = json!({
        "serviceAccountName": tool_server_object(&server.id.name),
        "automountServiceAccountToken": false,
        "enableServiceLinks": false,
        "securityContext": {
            "runAsNonRoot": true, "runAsUser": USER, "runAsGroup": USER, "fsGroup": USER,
            "seccompProfile": { "type": "RuntimeDefault" },
        },
        "containers": [{
            "name": "server",
            "image": server.image,
            "args": server.args,
            "env": env,
            "ports": [{ "name": PORT, "containerPort": server.port, "protocol": "TCP" }],
            "resources": {
                "requests": server.resources.requests,
                "limits": server.resources.limits,
            },
            "readinessProbe": { "tcpSocket": { "port": PORT }, "periodSeconds": 5 },
            "securityContext": {
                "allowPrivilegeEscalation": false,
                "readOnlyRootFilesystem": true,
                "capabilities": { "drop": ["ALL"] },
            },
            "volumeMounts": [{ "name": "tmp", "mountPath": "/tmp" }],
        }],
        "volumes": [{ "name": "tmp", "emptyDir": { "sizeLimit": "256Mi" } }],
    });
    if let Some(class) = &server.runtime_class {
        pod["runtimeClassName"] = json!(class);
    }
    typed(json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": meta(&server.id),
        "spec": {
            "replicas": server.replicas,
            "selector": { "matchLabels": labels(&server.id) },
            "template": { "metadata": { "labels": labels(&server.id) }, "spec": pod },
        },
    }))
}

/// How the Deployment is doing. Its status counts for the spec only once its controller has seen that spec.
pub fn state(deployment: &Deployment, replicas: u32) -> ToolServerState {
    let Some(status) = &deployment.status else {
        return ToolServerState::default();
    };
    let count = |n: Option<i32>| n.and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    let seen = status.observed_generation >= deployment.metadata.generation;
    let (ready, updated, all) = (
        count(status.ready_replicas),
        count(status.updated_replicas),
        count(status.replicas),
    );
    ToolServerState {
        ready,
        settled: seen && ready >= replicas && updated == replicas && all == replicas,
    }
}
