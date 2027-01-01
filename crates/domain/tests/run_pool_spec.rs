//! What a pool's pods are made from, and what the deployment refuses.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use aap_api::RunEnvironmentSpec;
use aap_domain::{RunPodSettings, pool_spec};
use aap_ports::{RunPoolId, RunPoolSpec};
use common::{chart_run_pod_settings, helm_merge};
use serde_json::{Value, json};

fn settings(over: Value) -> RunPodSettings {
    let mut v = chart_run_pod_settings();
    helm_merge(&mut v, &over);
    serde_json::from_value(v).unwrap()
}

fn made(over: Value, settings: &RunPodSettings) -> Result<RunPoolSpec, Vec<String>> {
    let mut v = json!({
        "sizeClass": "standard",
        "pool": { "maxPods": 4 },
        "storage": { "podVolume": { "size": "20Gi" } },
        "requesters": [{ "serviceAccount": "coder" }]
    });
    helm_merge(&mut v, &over);
    let env: RunEnvironmentSpec = serde_json::from_value(v).unwrap();
    let id = RunPoolId {
        namespace: "team".to_owned(),
        name: "coder".to_owned(),
        uid: "u1".to_owned(),
    };
    pool_spec(id, &env, settings)
}

#[test]
fn a_pool_takes_its_image_size_and_resolver_from_the_deployment() {
    let s = settings(json!({}));
    let pool = made(json!({}), &s).unwrap();
    let t = &pool.template;
    assert_eq!(t.image, s.image.reference());
    assert_eq!(t.resources.limits, s.classes["standard"].limits);
    assert_eq!(t.priority_class, s.priority_class);
    assert_eq!(
        (t.mount_path.as_str(), t.volume_size.as_str()),
        ("/work", "20Gi")
    );
    assert!(t.user_namespace);
    assert_eq!(
        pool.dns.pods.unwrap().match_labels,
        s.network_policy.dns_pod_labels
    );
}

#[test]
fn a_class_the_deployment_does_not_have_is_refused_with_the_ones_it_has() {
    let why = made(json!({"sizeClass": "huge"}), &settings(json!({}))).unwrap_err();
    assert_eq!(why.len(), 1);
    assert!(
        why[0].contains("\"huge\"") && why[0].contains("standard"),
        "{why:?}"
    );
}

#[test]
fn an_image_is_the_deployments_to_allow() {
    let image = json!({"image": {"ref": "ghcr.io/acme/tool:1"}});
    let why = made(image.clone(), &settings(json!({}))).unwrap_err();
    assert!(why[0].starts_with("image.ref"), "{why:?}");
    for allowed in [
        json!({"extraAllowedImages": ["ghcr.io/acme/tool:1"]}),
        json!({"repositoryImages": {"allowedPrefixes": ["ghcr.io/acme/"]}}),
    ] {
        let pool = made(image.clone(), &settings(allowed)).unwrap();
        assert_eq!(pool.template.image, "ghcr.io/acme/tool:1");
    }
}

#[test]
fn an_environment_narrows_where_its_pods_go_and_never_widens_it() {
    let s = settings(json!({
        "nodeSelector": {"pool": "runs"},
        "nodeType": {"labelKey": "example.com/type", "admitted": ["small"]}
    }));
    let arch = json!({"scheduling": {"nodeSelector": {"kubernetes.io/arch": "amd64"}}});
    let placement = made(arch, &s).unwrap().template.placement;
    assert_eq!(placement.node_selector["pool"], "runs");
    assert_eq!(placement.node_selector["kubernetes.io/arch"], "amd64");
    assert!(placement.node_affinity.is_some(), "the node type stays");
    for (key, value) in [("pool", "other"), ("example.com/type", "small")] {
        let why = made(json!({"scheduling": {"nodeSelector": {key: value}}}), &s).unwrap_err();
        assert!(why[0].contains(key), "{why:?}");
    }
}

#[test]
fn the_runtime_class_is_the_size_classs_own_or_the_deployments() {
    let s = settings(json!({"runtimeClassName": "sandbox"}));
    let class = |s: &RunPodSettings| made(json!({}), s).unwrap().template.runtime_class;
    assert_eq!(class(&s).as_deref(), Some("sandbox"));
    let own = settings(json!({
        "runtimeClassName": "sandbox",
        "classes": {"standard": {"runtimeClassName": "other"}}
    }));
    assert_eq!(class(&own).as_deref(), Some("other"));
    assert_eq!(class(&settings(json!({}))), None);
}

/// A free pod is replaced when what it is made from changes, and not when the pool's size or its leases' rules do.
#[test]
fn the_digest_follows_the_pod_and_not_the_pool() {
    let s = settings(json!({}));
    let digest = |over| made(over, &s).unwrap().digest;
    let base = digest(json!({}));
    assert_eq!(digest(json!({})), base);
    assert_eq!(digest(json!({"pool": {"maxPods": 9, "minWarm": 2}})), base);
    assert_eq!(digest(json!({"lease": {"ttlSeconds": 300}})), base);
    assert_eq!(
        digest(json!({"requesters": [{"serviceAccount": "other"}]})),
        base
    );
    assert_ne!(
        digest(json!({"storage": {"podVolume": {"size": "30Gi"}}})),
        base
    );
    assert_ne!(
        digest(json!({"securityContext": {"runAsUser": 2000}})),
        base
    );
    let newer = settings(json!({"cargoBuildJobs": 3}));
    assert_ne!(made(json!({}), &newer).unwrap().digest, base);
}

#[test]
fn a_pool_whose_pods_could_not_be_named_is_refused() {
    let s = settings(json!({}));
    let env: RunEnvironmentSpec = serde_json::from_value(json!({
        "sizeClass": "standard",
        "pool": { "maxPods": 1 },
        "storage": { "podVolume": { "size": "1Gi" } },
        "requesters": [{ "serviceAccount": "coder" }]
    }))
    .unwrap();
    for name in ["a.b".to_owned(), "a".repeat(51)] {
        let id = RunPoolId {
            namespace: "team".to_owned(),
            name,
            uid: "u1".to_owned(),
        };
        assert!(pool_spec(id, &env, &s).is_err());
    }
}
