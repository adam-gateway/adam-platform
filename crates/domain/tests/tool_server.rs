//! What a `HostedToolServer` runs as, and why one is refused.

#![allow(clippy::expect_used, clippy::unwrap_used)] // tests may

use aap_api::{HostedToolServer, ResourceClass};
use aap_domain::{ToolServerRefusal, ToolServerSettings, tool_server_spec};
use aap_ports::{SecretRef, ToolServerSpec};
use serde_json::{Value, json};

const REPOSITORY: &str = "registry.example.test:5000/tools/search";

fn image(name: &str) -> String {
    format!("{name}@sha256:{}", "a".repeat(64))
}

fn server(change: impl FnOnce(&mut Value)) -> HostedToolServer {
    let mut spec = json!({
        "image": { "ref": image(REPOSITORY) },
        "port": 8080,
        "env": { "LOG_LEVEL": "info" },
        "secretEnv": [{ "name": "API_KEY", "secretRef": { "name": "search-key", "key": "token" } }],
        "resources": { "requests": { "cpu": "50m" }, "limits": { "memory": "256Mi" } },
    });
    change(&mut spec);
    serde_json::from_value(json!({
        "apiVersion": "agents.vymalo.com/v1alpha1", "kind": "HostedToolServer",
        "metadata": { "name": "search", "namespace": "team", "uid": "u-1" },
        "spec": spec,
    }))
    .unwrap()
}

fn class(runtime: Option<&str>) -> ResourceClass {
    let mut spec = json!({ "resources": { "limits": { "memory": "1Gi" } } });
    if let Some(name) = runtime {
        spec["runtimeClassName"] = json!(name);
    }
    serde_json::from_value(json!({
        "apiVersion": "agents.vymalo.com/v1alpha1", "kind": "ResourceClass",
        "metadata": { "name": "small", "namespace": "team" },
        "spec": spec,
    }))
    .unwrap()
}

fn settings() -> ToolServerSettings {
    ToolServerSettings::allowing([REPOSITORY])
}

fn judged(server: &HostedToolServer) -> Result<ToolServerSpec, ToolServerRefusal> {
    tool_server_spec(server, None, vec!["chat".to_owned()], &settings())
}

fn problems(change: impl FnOnce(&mut Value)) -> String {
    match judged(&server(change)) {
        Err(ToolServerRefusal::Invalid(problems)) => problems.join("\n"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_server_runs_as_it_says() {
    let spec = judged(&server(|_| {})).unwrap();
    assert_eq!((spec.port, spec.replicas), (8080, 1));
    assert_eq!(spec.callers, ["chat"]);
    assert_eq!(
        spec.secret_env["API_KEY"],
        SecretRef::new("search-key", "token")
    );
    assert_eq!(spec.resources.limits["memory"], "256Mi");
    assert!(spec.egress.is_empty() && spec.runtime_class.is_none());
    assert!(spec.dns.namespaces.is_some() && spec.dns.pods.is_some());
}

#[test]
fn only_a_listed_repository_runs() {
    let refused = |name: &str| {
        let server = server(|s| s["image"]["ref"] = json!(image(name)));
        matches!(judged(&server), Err(ToolServerRefusal::ImageNotAllowed(_)))
    };
    assert!(!refused(REPOSITORY));
    assert!(
        !refused(&format!("{REPOSITORY}:1.2")),
        "a tag is no part of it"
    );
    for other in [
        "registry.example.test:5000/tools/search-evil",
        "registry.example.test:5000/tools/search/more",
        "registry.example.test:5000/tools",
        "registry.example.test/tools/search",
    ] {
        assert!(refused(other), "{other}");
    }
    let nothing = ToolServerSettings::allowing(Vec::<String>::new());
    assert!(matches!(
        tool_server_spec(&server(|_| {}), None, Vec::new(), &nothing),
        Err(ToolServerRefusal::ImageNotAllowed(_))
    ));
}

#[test]
fn a_size_gives_its_memory_and_an_allowed_sandbox() {
    let by_class = server(|s| {
        s.as_object_mut().unwrap().remove("resources");
        s["resourceClassRef"] = json!({ "name": "small" });
    });
    let mut settings = settings();
    settings.runtime_class = Some("default-box".to_owned());
    let run = |class: &ResourceClass, settings: &ToolServerSettings| {
        tool_server_spec(&by_class, Some(class), Vec::new(), settings)
    };
    let spec = run(&class(None), &settings).unwrap();
    assert_eq!(spec.resources.limits["memory"], "1Gi");
    assert_eq!(spec.runtime_class.as_deref(), Some("default-box"));
    assert_eq!(
        run(&class(Some("gvisor")), &settings),
        Err(ToolServerRefusal::RuntimeClassNotAllowed(
            "gvisor".to_owned()
        ))
    );
    settings.allowed_runtime_classes.insert("gvisor".to_owned());
    let spec = run(&class(Some("gvisor")), &settings).unwrap();
    assert_eq!(spec.runtime_class.as_deref(), Some("gvisor"));
}

#[test]
fn a_wide_range_leaves_the_private_ones_out() {
    let ranges = |cidr: &str| {
        let server = server(|s| s["egress"] = json!([{ "cidr": cidr, "ports": [443] }]));
        judged(&server).unwrap().egress.remove(0).range.except
    };
    let all = ranges("0.0.0.0/0");
    assert_eq!(all.len(), 6);
    assert!(all.contains(&"169.254.0.0/16".to_owned()));
    assert_eq!(ranges("160.0.0.0/3"), ["169.254.0.0/16", "172.16.0.0/12"]);
    assert!(ranges("203.0.113.0/24").is_empty());
    assert!(ranges("10.0.0.0/8").is_empty(), "named on purpose");
    assert!(ranges("10.1.2.3/32").is_empty());
}

#[test]
fn what_is_wrong_is_named() {
    for bad in ["10.0.0.1/8", "300.0.0.0/8", "10.0.0.0/33", "10.0.0.0"] {
        let said = problems(|s| s["egress"] = json!([{ "cidr": bad, "ports": [443] }]));
        assert!(said.contains("spec.egress[0].cidr"), "{said}");
    }
    let said = problems(|s| s["env"]["API_KEY"] = json!("x"));
    assert!(said.contains("spec.secretEnv[0].name"), "{said}");
    let said = problems(|s| s["env"] = json!({ "a-b": "x" }));
    assert!(said.contains("spec.env.a-b"), "{said}");
    let said = problems(|s| {
        s["resources"] = json!({ "requests": { "cpu": "1" } });
    });
    assert!(said.contains("limits.memory"), "{said}");
    let mut long = server(|_| {});
    long.metadata.name = Some("a".repeat(51));
    let Err(ToolServerRefusal::Invalid(said)) = judged(&long) else {
        panic!("the name is too long")
    };
    assert!(said[0].contains("metadata.name"), "{said:?}");
}

#[test]
fn the_deployments_list_holds_repositories_only() {
    assert!(settings().problems().is_empty());
    for bad in [
        "registry.example.test/tools/*",
        "registry.example.test/tools/search:1",
        "registry.example.test/tools/",
        "search",
    ] {
        assert_eq!(
            ToolServerSettings::allowing([bad]).problems().len(),
            1,
            "{bad}"
        );
    }
}
