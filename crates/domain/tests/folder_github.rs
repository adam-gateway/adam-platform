//! An agent folder with the GitHub of its person (`harness.adam.github`, adam-rs#1143): the operator finds the App, and the agent
//! holds its key, a GitHub server beside it and the one caller whose messages may use it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use aap_api::{GithubApp, SecretKeyRef};
use aap_domain::{Externals, ResolvedAgent};
use aap_ports::{Container, EnvValue, ProbeAction, VolumeSource};
use common::{assert_issue, issues_with, must_resolve_with, set, shared_objects};
use serde_json::{Value, json};

const GITHUB: &str = "/spec/harness/adam/github";

fn app(owners: &[&str]) -> GithubApp {
    GithubApp {
        id: "1001".into(),
        owners: Some(owners.iter().map(|o| (*o).to_owned()).collect()),
        installation_id: None,
        private_key_secret_ref: SecretKeyRef {
            name: "github-app-1001".into(),
            key: "private-key".into(),
        },
    }
}

fn externals() -> Externals {
    shared_objects("chat").with_default_image("registry.invalid/agent:tag")
}

/// The chat example with `access`, made by `account-1`.
fn folder(access: &str) -> impl FnOnce(&mut Value, &mut Value) {
    let access = json!({ "access": access });
    move |s, c| {
        set(s, "/spec/account", json!("account-1"));
        set(c, GITHUB, access);
    }
}

fn agent(resolved: &ResolvedAgent) -> &Container {
    &resolved.runtime.workloads[0].container
}

fn variable(resolved: &ResolvedAgent, name: &str) -> Option<String> {
    agent(resolved)
        .env
        .iter()
        .find(|e| e.name == name)
        .map(|e| match &e.value {
            EnvValue::Literal(v) => v.clone(),
            other => panic!("{name} is not a literal: {other:?}"),
        })
}

fn server(resolved: &ResolvedAgent) -> Option<&Container> {
    resolved.runtime.workloads[0]
        .sidecars
        .iter()
        .find(|c| c.name == "github-mcp")
}

#[test]
fn a_folder_uses_the_app_of_its_person_and_nobody_elses_messages_do() {
    let r = must_resolve_with(
        "chat",
        &externals().with_github_app(app(&["alice", "acme"])),
        folder("write"),
    );
    for (name, value) in [
        ("GITHUB_APP_ID", "1001"),
        ("GITHUB_APP_OWNERS", "alice,acme"),
        ("GITHUB_ACCESS", "write"),
        ("GITHUB_ONLY_FOR", "account-1"),
        ("GITHUB_MCP_URL", "http://127.0.0.1:8082"),
    ] {
        assert_eq!(variable(&r, name).as_deref(), Some(value), "{name}");
    }
    let path = variable(&r, "GITHUB_APP_PRIVATE_KEY_PATH").unwrap();
    let workload = &r.runtime.workloads[0];
    let volume = workload
        .volumes
        .iter()
        .find(|v| matches!(&v.source, VolumeSource::SecretFile { secret, .. } if secret.name == "github-app-1001"))
        .expect("the key is a file of the person's Secret");
    let mount = workload
        .container
        .mounts
        .iter()
        .find(|m| m.volume == volume.name)
        .expect("the agent mounts it");
    assert!(mount.read_only && path.starts_with(&mount.path));
}

#[test]
fn a_shared_folder_takes_the_messages_of_every_caller_only_when_its_config_says_so() {
    for (callers, only_for) in [(json!("person"), "account-1"), (json!("everyone"), "*")] {
        let r = must_resolve_with(
            "chat",
            &externals().with_github_app(app(&["alice"])),
            |s, c| {
                folder("write")(s, c);
                set(c, &format!("{GITHUB}/callers"), callers);
            },
        );
        assert_eq!(variable(&r, "GITHUB_ONLY_FOR").as_deref(), Some(only_for));
    }
}

#[test]
fn the_server_beside_a_folder_holds_no_key_and_changes_nothing_when_the_agent_only_reads() {
    for (access, read_only) in [("read", true), ("ask", false), ("write", false)] {
        let r = must_resolve_with(
            "chat",
            &externals().with_github_app(app(&["alice"])),
            folder(access),
        );
        let server = server(&r).expect("a GitHub server");
        assert_eq!(
            server.args.iter().any(|a| a == "--read-only"),
            read_only,
            "{access}"
        );
        assert!(server.env.is_empty() && server.mounts.is_empty());
        assert_eq!(server.image, agent(&r).image);
        // The slim image has no shell to probe a port with.
        let Some(ProbeAction::Exec { command }) = server.probes.startup.as_ref().map(|p| &p.action)
        else {
            panic!("no exec probe");
        };
        assert_eq!(command, &["adam-agent", "probe", "127.0.0.1:8082"]);
    }
}

/// No App, an App installed nowhere, and no account: the agent of somebody who has not connected GitHub, not a broken one.
#[test]
fn without_an_app_or_a_person_the_folder_is_the_one_without_github() {
    let none = must_resolve_with("chat", &externals(), |s, _| {
        set(s, "/spec/account", json!("account-1"));
    });
    for externals in [
        externals(),
        externals().with_github_app(app(&[])),
        externals().with_github_app(app(&[" "])),
    ] {
        let r = must_resolve_with("chat", &externals, folder("write"));
        assert_eq!(r.digest, none.digest);
    }
    let nobody = must_resolve_with(
        "chat",
        &externals().with_github_app(app(&["alice"])),
        |_, c| set(c, GITHUB, json!({"access": "write"})),
    );
    assert!(variable(&nobody, "GITHUB_APP_ID").is_none() && server(&nobody).is_none());
    // An App that a config did not ask for gives nothing.
    let unasked = must_resolve_with(
        "chat",
        &externals().with_github_app(app(&["alice"])),
        |s, _| set(s, "/spec/account", json!("account-1")),
    );
    assert_eq!(unasked.digest, none.digest);
}

#[test]
fn a_second_github_server_and_a_coder_are_refused() {
    let with_app = externals().with_github_app(app(&["alice"]));
    let issues = issues_with("chat", &with_app, |s, c| {
        folder("read")(s, c);
        set(c, "/spec/tools/githubMcp", json!({}));
    });
    assert_issue(&issues, "tools.githubMcp.sidecar", "leave one of the two");
    let issues = issues_with("chat", &with_app, |s, c| {
        folder("read")(s, c);
        set(
            c,
            "/spec/tools/mcpServers/github",
            json!({"url": "https://mcp.example.invalid/mcp"}),
        );
    });
    assert_issue(&issues, "mcpServers[github]", "taken");
    let coder = Externals::default().with_default_image("registry.invalid/agent:tag");
    let issues = issues_with("coder", &coder, |_, c| {
        set(c, GITHUB, json!({"access": "read"}));
    });
    assert_issue(&issues, "harness.adam.github", "coder.github");
}
