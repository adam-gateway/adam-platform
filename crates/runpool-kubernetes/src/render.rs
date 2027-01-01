//! A pool into the Kubernetes objects it stands for. Pure.

use std::collections::BTreeMap;

use aap_api::RunEnvironment;
use aap_ports::{
    FsGroupChangePolicy, RunPodError, RunPoolId, RunPoolSpec, Selector, SelectorOperator,
};
use aap_runtime_kubernetes::names::MANAGED_BY_LABEL;
use k8s_openapi::api::core::v1::{
    Affinity, Capabilities, Container, EnvVar, EphemeralVolumeSource, PersistentVolumeClaimSpec,
    PersistentVolumeClaimTemplate, Pod, PodSecurityContext, PodSpec, ResourceRequirements,
    SeccompProfile, SecurityContext, ServiceAccount, Volume, VolumeMount,
    VolumeResourceRequirements,
};
use k8s_openapi::api::networking::v1::{
    IPBlock, NetworkPolicy, NetworkPolicyEgressRule, NetworkPolicyPeer, NetworkPolicyPort,
    NetworkPolicySpec,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{
    LabelSelector, LabelSelectorRequirement, ObjectMeta, OwnerReference,
};
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use kube::Resource;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// `app.kubernetes.io/managed-by` of what this provider makes. Not the runtime provider's value, and not that of the run pods
/// an agent makes for itself: both list by theirs, and delete what they don't know.
pub const MANAGED_BY: &str = "aap-run-pool";
/// The label that names the pool.
pub const POOL_LABEL: &str = "agents.vymalo.com/run-environment";
/// The label that holds a pod's number.
pub const ORDINAL_LABEL: &str = "agents.vymalo.com/run-ordinal";
/// The digest of what the pod was made from.
pub const DIGEST_ANNOTATION: &str = "agents.vymalo.com/run-environment-digest";
/// The uid of the lease the pod serves.
pub const LEASE_ANNOTATION: &str = "agents.vymalo.com/run-lease";
/// Whom the pod is for, as JSON.
pub const OWNER_ANNOTATION: &str = "agents.vymalo.com/run-owner";
/// When its last lease left the pod, in seconds since the epoch.
pub const FREED_AT_ANNOTATION: &str = "agents.vymalo.com/run-freed-at";

/// The volume of a pod, and the end of its claim's name.
const WORK: &str = "work";
/// Seconds a pod has to stop.
const GRACE: i64 = 5;
const DNS_PORT: i32 = 53;

/// `<pool>-run-<number>`.
pub fn pod_name(pool: &RunPoolId, ordinal: u32) -> String {
    format!("{}-run-{ordinal}", pool.name)
}

/// `<pool>-run`: the account and the network policy the pods share.
pub fn shared_name(pool: &RunPoolId) -> String {
    format!("{}-run", pool.name)
}

fn labels(pool: &RunPoolId) -> BTreeMap<String, String> {
    BTreeMap::from([
        (MANAGED_BY_LABEL.to_owned(), MANAGED_BY.to_owned()),
        (POOL_LABEL.to_owned(), pool.name.clone()),
    ])
}

/// The label selector of a pool's pods.
pub fn selector(pool: &RunPoolId) -> String {
    format!("{MANAGED_BY_LABEL}={MANAGED_BY},{POOL_LABEL}={}", pool.name)
}

/// Whether the object is this pool's, and not that of one that had its name before.
pub fn is_of(meta: &ObjectMeta, pool: &RunPoolId) -> bool {
    let ours = meta
        .labels
        .as_ref()
        .and_then(|l| l.get(MANAGED_BY_LABEL))
        .is_some_and(|v| v == MANAGED_BY);
    ours && meta
        .owner_references
        .iter()
        .flatten()
        .any(|o| o.controller == Some(true) && o.uid == pool.uid)
}

fn meta(pool: &RunPoolId, name: String) -> ObjectMeta {
    ObjectMeta {
        name: Some(name),
        namespace: Some(pool.namespace.clone()),
        labels: Some(labels(pool)),
        owner_references: Some(vec![OwnerReference {
            api_version: RunEnvironment::api_version(&()).into_owned(),
            kind: RunEnvironment::kind(&()).into_owned(),
            name: pool.name.clone(),
            uid: pool.uid.clone(),
            controller: Some(true),
            block_owner_deletion: None,
        }]),
        ..ObjectMeta::default()
    }
}

/// An account with no rights and no token.
pub fn account(pool: &RunPoolSpec) -> ServiceAccount {
    ServiceAccount {
        metadata: meta(&pool.id, shared_name(&pool.id)),
        automount_service_account_token: Some(false),
        ..ServiceAccount::default()
    }
}

/// Nothing reaches a pod, and a pod reaches the resolver alone.
pub fn network_policy(pool: &RunPoolSpec) -> NetworkPolicy {
    let port = |protocol: &str| NetworkPolicyPort {
        protocol: Some(protocol.to_owned()),
        port: Some(IntOrString::Int(DNS_PORT)),
        end_port: None,
    };
    NetworkPolicy {
        metadata: meta(&pool.id, shared_name(&pool.id)),
        spec: Some(NetworkPolicySpec {
            pod_selector: Some(LabelSelector {
                match_labels: Some(labels(&pool.id)),
                match_expressions: None,
            }),
            policy_types: Some(vec!["Ingress".to_owned(), "Egress".to_owned()]),
            ingress: None,
            egress: Some(vec![NetworkPolicyEgressRule {
                to: Some(vec![NetworkPolicyPeer {
                    namespace_selector: pool.dns.namespaces.as_ref().map(label_selector),
                    pod_selector: pool.dns.pods.as_ref().map(label_selector),
                    ip_block: pool.dns.cidr.as_ref().map(|b| IPBlock {
                        cidr: b.cidr.clone(),
                        except: (!b.except.is_empty()).then(|| b.except.clone()),
                    }),
                }]),
                ports: Some(vec![port("UDP"), port("TCP")]),
            }]),
        }),
    }
}

fn label_selector(s: &Selector) -> LabelSelector {
    LabelSelector {
        match_labels: (!s.match_labels.is_empty()).then(|| s.match_labels.clone()),
        match_expressions: (!s.match_expressions.is_empty()).then(|| {
            s.match_expressions
                .iter()
                .map(|r| LabelSelectorRequirement {
                    key: r.key.clone(),
                    operator: match r.operator {
                        SelectorOperator::In => "In",
                        SelectorOperator::NotIn => "NotIn",
                        SelectorOperator::Exists => "Exists",
                        SelectorOperator::DoesNotExist => "DoesNotExist",
                    }
                    .to_owned(),
                    values: (!r.values.is_empty()).then(|| r.values.clone()),
                })
                .collect()
        }),
    }
}

/// The pod `ordinal`, which serves nobody yet.
///
/// # Errors
///
/// A toleration or the node affinity is not in Kubernetes' spelling.
pub fn pod(pool: &RunPoolSpec, ordinal: u32) -> Result<Pod, RunPodError> {
    let t = &pool.template;
    let mut meta = meta(&pool.id, pod_name(&pool.id, ordinal));
    if let Some(labels) = &mut meta.labels {
        labels.insert(ORDINAL_LABEL.to_owned(), ordinal.to_string());
    }
    meta.annotations = Some(BTreeMap::from([(
        DIGEST_ANNOTATION.to_owned(),
        pool.digest.clone(),
    )]));
    let quantities = |amounts: &BTreeMap<String, String>| {
        (!amounts.is_empty()).then(|| {
            amounts
                .iter()
                .map(|(k, v)| (k.clone(), Quantity(v.clone())))
                .collect::<BTreeMap<_, _>>()
        })
    };
    let container = Container {
        name: t.container.clone(),
        image: Some(t.image.clone()),
        image_pull_policy: Some(t.pull_policy.clone()),
        command: Some(t.command.clone()),
        working_dir: Some(t.mount_path.clone()),
        env: Some(
            t.env
                .iter()
                .map(|(name, value)| EnvVar {
                    name: name.clone(),
                    value: Some(value.clone()),
                    value_from: None,
                })
                .collect(),
        ),
        resources: Some(ResourceRequirements {
            requests: quantities(&t.resources.requests),
            limits: quantities(&t.resources.limits),
            ..ResourceRequirements::default()
        }),
        security_context: Some(SecurityContext {
            allow_privilege_escalation: Some(false),
            capabilities: Some(Capabilities {
                add: None,
                drop: Some(vec!["ALL".to_owned()]),
            }),
            ..SecurityContext::default()
        }),
        volume_mounts: Some(vec![VolumeMount {
            name: WORK.to_owned(),
            mount_path: t.mount_path.clone(),
            ..VolumeMount::default()
        }]),
        ..Container::default()
    };
    let node_affinity = t
        .placement
        .node_affinity
        .as_ref()
        .map(|a| spelled("the node affinity", a))
        .transpose()?;
    let tolerations = t
        .placement
        .tolerations
        .iter()
        .map(|x| spelled("a toleration", x))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Pod {
        metadata: meta,
        spec: Some(PodSpec {
            containers: vec![container],
            volumes: Some(vec![Volume {
                name: WORK.to_owned(),
                ephemeral: Some(EphemeralVolumeSource {
                    volume_claim_template: Some(claim(pool)),
                }),
                ..Volume::default()
            }]),
            service_account_name: Some(
                t.service_account
                    .clone()
                    .unwrap_or_else(|| shared_name(&pool.id)),
            ),
            automount_service_account_token: Some(false),
            enable_service_links: Some(false),
            // `false` is a user namespace of the pod's own. Left out when it is not asked for, as the API server would default it.
            host_users: t.user_namespace.then_some(false),
            security_context: Some(PodSecurityContext {
                run_as_non_root: Some(true),
                run_as_user: Some(t.security.run_as_user),
                run_as_group: Some(t.security.run_as_group),
                fs_group: Some(t.security.fs_group),
                fs_group_change_policy: t.security.fs_group_change_policy.map(|p| {
                    match p {
                        FsGroupChangePolicy::OnRootMismatch => "OnRootMismatch",
                        FsGroupChangePolicy::Always => "Always",
                    }
                    .to_owned()
                }),
                seccomp_profile: Some(SeccompProfile {
                    type_: "RuntimeDefault".to_owned(),
                    localhost_profile: None,
                }),
                ..PodSecurityContext::default()
            }),
            priority_class_name: Some(t.priority_class.clone()),
            runtime_class_name: t.runtime_class.clone(),
            node_selector: (!t.placement.node_selector.is_empty())
                .then(|| t.placement.node_selector.clone()),
            tolerations: (!tolerations.is_empty()).then_some(tolerations),
            affinity: node_affinity.map(|node_affinity| Affinity {
                node_affinity: Some(node_affinity),
                ..Affinity::default()
            }),
            termination_grace_period_seconds: Some(GRACE),
            ..PodSpec::default()
        }),
        status: None,
    })
}

/// The claim Kubernetes makes with the pod and deletes with it.
fn claim(pool: &RunPoolSpec) -> PersistentVolumeClaimTemplate {
    PersistentVolumeClaimTemplate {
        metadata: Some(ObjectMeta {
            labels: Some(labels(&pool.id)),
            ..ObjectMeta::default()
        }),
        spec: PersistentVolumeClaimSpec {
            access_modes: Some(vec!["ReadWriteOnce".to_owned()]),
            storage_class_name: pool.template.storage_class.clone(),
            resources: Some(VolumeResourceRequirements {
                requests: Some(BTreeMap::from([(
                    "storage".to_owned(),
                    Quantity(pool.template.volume_size.clone()),
                )])),
                limits: None,
            }),
            ..PersistentVolumeClaimSpec::default()
        },
    }
}

fn spelled<T: DeserializeOwned>(what: &str, value: &Value) -> Result<T, RunPodError> {
    serde_json::from_value(value.clone())
        .map_err(|e| RunPodError::Invalid(format!("{what} of the pool: {e}")))
}
