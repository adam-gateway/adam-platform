//! `resourceClassRef`, read: an agent that names a `ResourceClass`, itself or through its `AgentEnvironment`, gets exactly what
//! an agent with the same values written inline gets, the digest included. A `RuntimeClass` runs only where the deployment allows it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use aap_api::{AgentEnvironment, ResourceClass};
use aap_domain::{Externals, references, validate_environment, validate_resource_class};
use common::{assert_issue, example, issues_with, must_resolve_with, remove, set};
use serde_json::{Value, json};

const NS: &str = "another-agentic-system";

fn object(kind: &str, name: &str, namespace: &str, spec: &Value) -> Value {
    json!({
        "apiVersion": "agents.vymalo.com/v1alpha1", "kind": kind,
        "metadata": {"name": name, "namespace": namespace}, "spec": spec,
    })
}

fn resources() -> Value {
    json!({"requests": {"cpu": "750m", "memory": "3Gi"}, "limits": {"memory": "5Gi"}})
}

fn class(spec: &Value) -> ResourceClass {
    serde_json::from_value(object("ResourceClass", "medium", NS, spec)).unwrap()
}

fn environment(spec: &Value) -> AgentEnvironment {
    serde_json::from_value(object("AgentEnvironment", "shared", NS, spec)).unwrap()
}

fn allowing(classes: &[&str]) -> Externals {
    let mut externals = Externals::default();
    externals
        .allowed_runtime_classes
        .extend(classes.iter().map(|c| (*c).to_owned()));
    externals
}

fn inline(config: &mut Value, runtime: Option<&str>) {
    set(config, "/spec/environment/resources", resources());
    if let Some(runtime) = runtime {
        set(config, "/spec/environment/runtimeClassName", json!(runtime));
    }
}

fn by_class(config: &mut Value) {
    if config.pointer("/spec/environment/resources").is_some() {
        remove(config, "/spec/environment/resources");
    }
    set(
        config,
        "/spec/environment/resourceClassRef",
        json!({"name": "medium"}),
    );
}

#[test]
fn a_class_gives_what_the_same_values_written_inline_give() {
    for name in ["chat", "coder", "a2a"] {
        for runtime in [None, Some("gvisor")] {
            let mut spec = json!({"resources": resources()});
            if let Some(runtime) = runtime {
                spec["runtimeClassName"] = json!(runtime);
            }
            let written =
                must_resolve_with(name, &allowing(&["gvisor"]), |_, c| inline(c, runtime));
            let externals = allowing(&["gvisor"]).with_resource_class(class(&spec));
            let named = must_resolve_with(name, &externals, |_, c| by_class(c));
            assert_eq!(named, written, "{name} {runtime:?}");

            // Through the environment the config names.
            let (_, config) = example(name);
            let mut shared = config["spec"]["environment"].clone();
            shared.as_object_mut().unwrap().remove("resources");
            shared["resourceClassRef"] = json!({"name": "medium"});
            let externals = externals.with_environment(environment(&shared));
            let through = must_resolve_with(name, &externals, |_, c| {
                set(c, "/spec/environment", json!({}));
                set(c, "/spec/environmentRef", json!({"name": "shared"}));
            });
            assert_eq!(
                through, written,
                "{name} {runtime:?}: through an environment"
            );
        }
    }
}

#[test]
fn the_runtime_class_replaces_the_deployments_own() {
    let mut externals = allowing(&["gvisor"]);
    externals.agent_runtime_class = Some("default-sandbox".to_owned());
    let own = must_resolve_with("chat", &externals, |_, _| {});
    let other = must_resolve_with("chat", &externals, |_, c| {
        set(c, "/spec/environment/runtimeClassName", json!("gvisor"));
    });
    let classes = |r: &aap_domain::ResolvedAgent| {
        r.runtime
            .workloads
            .iter()
            .map(|w| w.runtime_class_name.clone().unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert!(classes(&own).iter().all(|c| c == "default-sandbox"));
    assert!(classes(&other).iter().all(|c| c == "gvisor"));
    assert_ne!(own.digest, other.digest, "another sandbox rolls the agent");
    // The deployment's own class needs no entry in the list.
    must_resolve_with("chat", &externals, |_, c| {
        set(
            c,
            "/spec/environment/runtimeClassName",
            json!("default-sandbox"),
        );
    });
}

#[test]
fn a_runtime_class_the_deployment_does_not_allow_is_an_issue_of_the_object_that_asks() {
    let spec = json!({"resources": resources(), "runtimeClassName": "gvisor"});
    let externals = Externals::default().with_resource_class(class(&spec));
    let issues = issues_with("chat", &externals, |_, c| by_class(c));
    assert_issue(
        &issues,
        "ResourceClass medium spec.runtimeClassName",
        "defaults.allowedRuntimeClasses",
    );
    let issues = issues_with("chat", &allowing(&["other"]), |_, c| {
        set(c, "/spec/environment/runtimeClassName", json!("gvisor"));
    });
    assert_issue(
        &issues,
        "AgentConfig spec.environment.runtimeClassName",
        "does not allow",
    );
}

#[test]
fn a_reference_that_cannot_be_read_is_one_issue_where_it_is_written() {
    let at = "AgentConfig spec.environment.resourceClassRef";
    let issues = issues_with("chat", &Externals::default(), |_, c| by_class(c));
    assert_issue(&issues, at, "ResourceClass \"medium\" was not found");

    let elsewhere: ResourceClass = serde_json::from_value(object(
        "ResourceClass",
        "medium",
        "other",
        &json!({"resources": resources()}),
    ))
    .unwrap();
    let issues = issues_with(
        "chat",
        &Externals::default().with_resource_class(elsewhere),
        |_, c| by_class(c),
    );
    assert_issue(&issues, at, "is in namespace \"other\"");

    let here = Externals::default().with_resource_class(class(&json!({"resources": resources()})));
    let issues = issues_with("chat", &here, |_, c| {
        by_class(c);
        set(c, "/spec/environment/resources", resources());
    });
    assert_issue(&issues, at, "exclusive");

    let issues = issues_with(
        "chat",
        &Externals::default().with_kind_not_installed("ResourceClass"),
        |_, c| by_class(c),
    );
    assert_issue(&issues, at, "install the CRDs chart");

    // Named by an environment, the reference is the environment's.
    let through = Externals::default().with_environment(environment(
        &json!({"resourceClassRef": {"name": "medium"}}),
    ));
    let issues = issues_with("chat", &through, |_, c| {
        set(c, "/spec/environment", json!({}));
        set(c, "/spec/environmentRef", json!({"name": "shared"}));
    });
    assert_issue(
        &issues,
        "AgentEnvironment shared spec.resourceClassRef",
        "was not found",
    );
}

#[test]
fn what_is_missing_is_known_also_through_the_environment() {
    let (_, mut config) = example("chat");
    set(&mut config, "/spec/environment", json!({}));
    set(
        &mut config,
        "/spec/environmentRef",
        json!({"name": "shared"}),
    );
    let refs = references(&serde_json::from_value(config).unwrap());
    let with_environment = Externals::default().with_environment(environment(
        &json!({"resourceClassRef": {"name": "medium"}}),
    ));
    assert!(with_environment.lacks(&refs), "the class is not here");
    let complete = with_environment.with_resource_class(class(&json!({"resources": resources()})));
    assert!(!complete.lacks(&refs));
}

#[test]
fn an_object_is_judged_on_its_own() {
    validate_resource_class(&class(&json!({"resources": resources()}))).unwrap();
    let bad = class(&json!({
        "resources": {"requests": {"memory": "a lot"}},
        "runtimeClassName": "Not A Name",
    }));
    let issues = validate_resource_class(&bad).unwrap_err();
    assert_issue(&issues, "ResourceClass medium spec.runtimeClassName", "");
    assert_issue(&issues, "ResourceClass medium spec.resources", "");

    let both = environment(&json!({
        "resourceClassRef": {"name": "medium"}, "resources": resources(),
    }));
    let issues = validate_environment(&both).unwrap_err();
    assert_issue(
        &issues,
        "AgentEnvironment shared spec.resourceClassRef",
        "exclusive",
    );
}
