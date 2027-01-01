//! The controller of `HostedToolServer`s in a running operator, against a fake API server and the in-memory servers: who may call a
//! server as the objects around it change, what a refusal stops, and what an agent is told where no server runs.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use aap_controller::{Operator, Options, Resync, ToolServers};
use aap_domain::ToolServerSettings;
use aap_ports::OwnerHandle;
use aap_ports::memory::{MemoryStore, MemoryToolServerProvider};
use aap_ports::testkit::ToolServerProviderUnderTest;
use serde_json::{Value, json};
use support::Fake;
use support::scripted::Scripted;
use tokio::sync::oneshot;

const SERVERS: &str = "hostedtoolservers";
const PROVIDERS: &str = "toolproviders";
const UNIVERSES: &str = "tooluniverses";
const CONFIGS: &str = "agentconfigs";
const SERVICES: &str = "agentservices";
const CLASSES: &str = "resourceclasses";
const REPOSITORY: &str = "registry.example.test/tools/search";

struct Running {
    fake: Fake,
    servers: MemoryToolServerProvider,
    done: tokio::task::JoinHandle<()>,
    stop: oneshot::Sender<()>,
}

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for: {what}");
}

/// An operator that runs tool servers of [`REPOSITORY`], or, with `on` false, none.
async fn start(on: bool) -> Running {
    let (fake, servers) = (Fake::new(), MemoryToolServerProvider::new());
    // Far-away timers: what is asserted arrives by a trigger or not at all.
    let far = Duration::from_secs(3600);
    let options = Options {
        resync: Resync {
            settled: far,
            pending: far,
            not_installed: far,
        },
        ..Options::default()
    };
    let mut operator = Operator::new(
        fake.client(),
        Scripted::new(),
        MemoryStore::new(),
        Arc::new(|_| OwnerHandle::none()),
        options,
    );
    if on {
        operator = operator.with_tool_servers(ToolServers {
            provider: Arc::new(servers.clone()),
            settings: Arc::new(ToolServerSettings::allowing([REPOSITORY])),
        });
    }
    let (stop, stopped) = oneshot::channel::<()>();
    let done = tokio::spawn(operator.run(async move {
        let _ = stopped.await;
    }));
    eventually("the watches", || {
        fake.watchers(SERVICES) >= 2
            && fake.watchers(CONFIGS) >= 2
            && fake.watchers(UNIVERSES) >= 1
            && fake.watchers(PROVIDERS) > usize::from(on)
            && fake.watchers(SERVERS) == usize::from(on)
    })
    .await;
    Running {
        fake,
        servers,
        done,
        stop,
    }
}

impl Running {
    fn callers(&self, server: &str) -> Option<Vec<String>> {
        self.servers.running("team", server).map(|s| s.callers)
    }

    /// The status and the reason of a condition.
    fn condition(&self, server: &str, type_: &str) -> Option<(String, String)> {
        let object = self.fake.get(SERVERS, "team", server)?;
        let all = object.pointer("/status/conditions")?.as_array()?.clone();
        let found = all.iter().find(|c| c["type"] == type_)?;
        let text = |key: &str| found[key].as_str().unwrap_or_default().to_owned();
        Some((text("status"), text("reason")))
    }

    async fn refused(&self, server: &str, reason: &str) {
        eventually(reason, || {
            self.condition(server, "Accepted") == Some(("False".to_owned(), reason.to_owned()))
        })
        .await;
    }

    async fn stop(self) {
        let _ = self.stop.send(());
        tokio::time::timeout(Duration::from_secs(20), self.done)
            .await
            .expect("the operator stops")
            .unwrap();
    }
}

fn object(kind: &str, name: &str, spec: Value) -> Value {
    json!({
        "apiVersion": "agents.vymalo.com/v1alpha1", "kind": kind,
        "metadata": { "name": name, "namespace": "team", "uid": format!("uid-{name}") },
        "spec": spec,
    })
}

fn server(name: &str) -> Value {
    object(
        "HostedToolServer",
        name,
        json!({
            "image": { "ref": format!("{REPOSITORY}@sha256:{}", "a".repeat(64)) },
            "port": 8080,
            "resources": { "limits": { "memory": "256Mi" } },
        }),
    )
}

fn provider(server: &str) -> Value {
    object(
        "ToolProvider",
        "search",
        json!({ "title": "Search", "mcp": { "serverRef": { "name": server } } }),
    )
}

/// The agent `chat`, whose tools are `tools`.
fn agent(tools: Value) -> [(&'static str, Value); 2] {
    let text = include_str!("../../../examples/chat.yaml");
    let docs: Vec<Value> = serde_yaml::Deserializer::from_str(text)
        .map(|d| serde::Deserialize::deserialize(d).unwrap())
        .collect();
    let of = |kind: &str| {
        let mut d = docs.iter().find(|d| d["kind"] == kind).cloned().unwrap();
        d["metadata"]["namespace"] = json!("team");
        d
    };
    let (service, mut config) = (of("AgentService"), of("AgentConfig"));
    for (key, value) in tools.as_object().unwrap() {
        config["spec"][key] = value.clone();
    }
    [(CONFIGS, config), (SERVICES, service)]
}

fn direct() -> Value {
    json!({ "tools": {
        "allowInsecureHttp": true,
        "mcpServers": { "search": { "providerRef": { "name": "search" } } },
    } })
}

#[tokio::test]
async fn the_callers_are_the_agents_that_reach_the_server() {
    let r = start(true).await;
    r.fake.put(SERVERS, server("one"));
    r.fake.put(SERVERS, server("two"));
    eventually("both to run, for nobody", || {
        r.callers("one") == Some(Vec::new()) && r.callers("two") == Some(Vec::new())
    })
    .await;

    r.fake.put(PROVIDERS, provider("one"));
    let [config, service] = agent(direct());
    r.fake.put(config.0, config.1);
    r.fake.put(service.0, service.1);
    let chat = Some(vec!["chat".to_owned()]);
    eventually("the agent to be let in", || r.callers("one") == chat).await;
    eventually("the status to say so", || {
        r.fake.get(SERVERS, "team", "one").unwrap()["status"]["usedBy"] == json!(["chat"])
    })
    .await;

    // Only the provider changes.
    r.fake.put(PROVIDERS, provider("two"));
    eventually("the agent to move to the other server", || {
        r.callers("one") == Some(Vec::new()) && r.callers("two") == chat
    })
    .await;

    // The config names a universe, and the universe the provider.
    r.fake.put(
        UNIVERSES,
        object(
            "ToolUniverse",
            "all",
            json!({ "title": "All", "allowInsecureHttp": true }),
        ),
    );
    let mut through = agent(json!({ "toolUniverseRef": { "name": "all" } }));
    through[0].1["spec"]
        .as_object_mut()
        .unwrap()
        .remove("tools");
    r.fake.put(CONFIGS, through[0].1.clone());
    eventually("the agent to lose the server", || {
        r.callers("two") == Some(Vec::new())
    })
    .await;
    let servers = json!({ "search": { "providerRef": { "name": "search" } } });
    r.fake.put(
        UNIVERSES,
        object(
            "ToolUniverse",
            "all",
            json!({ "title": "All", "allowInsecureHttp": true, "mcpServers": servers }),
        ),
    );
    eventually("the agent to get it through its universe", || {
        r.callers("two") == chat
    })
    .await;

    r.fake.delete(SERVICES, "team", "chat");
    eventually("nobody to be let in again", || {
        r.callers("two") == Some(Vec::new())
    })
    .await;
    r.stop().await;
}

#[tokio::test]
async fn a_server_says_when_it_is_ready() {
    let r = start(true).await;
    r.fake.put(SERVERS, server("one"));
    eventually("accepted and not ready", || {
        r.condition("one", "Accepted") == Some(("True".into(), "Accepted".into()))
            && r.condition("one", "Ready") == Some(("False".into(), "NotReady".into()))
    })
    .await;
    let id = r.servers.running("team", "one").unwrap().id;
    r.servers.make_ready(&id).await;
    // The fake serves no Deployment, whose change would wake the controller: a change of the server does.
    let mut touched = server("one");
    touched["metadata"]["labels"] = json!({ "touched": "yes" });
    r.fake.put(SERVERS, touched);
    eventually("ready", || {
        r.condition("one", "Ready") == Some(("True".into(), "Ready".into()))
    })
    .await;
    let status = r.fake.get(SERVERS, "team", "one").unwrap()["status"].clone();
    assert_eq!(status["readyReplicas"], 1);
    r.stop().await;
}

/// What is wrong leaves what ran; what is forbidden ends it.
#[tokio::test]
async fn a_refusal_stops_what_the_deployment_forbids() {
    let r = start(true).await;
    r.fake.put(SERVERS, server("one"));
    eventually("it runs", || r.callers("one").is_some()).await;

    let mut wrong = server("one");
    wrong["spec"]["egress"] = json!([{ "cidr": "10.0.0.1/8", "ports": [443] }]);
    r.fake.put(SERVERS, wrong);
    r.refused("one", "Invalid").await;
    assert!(r.callers("one").is_some(), "the spec before still runs");

    let mut other = server("one");
    other["spec"]["image"]["ref"] = json!(format!(
        "registry.example.test/other@sha256:{}",
        "a".repeat(64)
    ));
    r.fake.put(SERVERS, other);
    r.refused("one", "ImageNotAllowed").await;
    assert!(r.callers("one").is_none(), "nothing of it runs");

    // A size by name: absent, then there, then with a sandbox nobody allowed.
    let mut sized = server("one");
    sized["spec"].as_object_mut().unwrap().remove("resources");
    sized["spec"]["resourceClassRef"] = json!({ "name": "small" });
    r.fake.put(SERVERS, sized);
    r.refused("one", "ResourceClassNotFound").await;
    let mut class = json!({ "resources": { "limits": { "memory": "128Mi" } } });
    r.fake
        .put(CLASSES, object("ResourceClass", "small", class.clone()));
    eventually("it runs with the size", || {
        r.servers
            .running("team", "one")
            .is_some_and(|s| s.resources.limits["memory"] == "128Mi")
    })
    .await;
    class["runtimeClassName"] = json!("gvisor");
    r.fake.put(CLASSES, object("ResourceClass", "small", class));
    r.refused("one", "RuntimeClassNotAllowed").await;
    assert!(r.callers("one").is_none());
    r.stop().await;
}

#[tokio::test]
async fn where_no_server_runs_an_agent_is_told() {
    let r = start(false).await;
    r.fake.put(PROVIDERS, provider("one"));
    let [config, service] = agent(direct());
    r.fake.put(config.0, config.1);
    r.fake.put(service.0, service.1);
    eventually("the agent to be refused", || {
        r.fake
            .get(SERVICES, "team", "chat")
            .is_some_and(|s| s["status"].to_string().contains("toolServers.enabled"))
    })
    .await;
    assert_eq!(r.fake.watchers(SERVERS), 0);
    r.stop().await;
}
