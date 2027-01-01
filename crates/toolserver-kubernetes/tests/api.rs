//! The provider against a fake API server: the conformance suite of `aap-ports`, and what the suite cannot see of the objects.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use aap_api::tool_server_object;
use aap_ports::testkit::ToolServerProviderUnderTest;
use aap_ports::testkit::tool_server::sample_server;
use aap_ports::{
    ToolServerError, ToolServerId, ToolServerProvider, ToolServerSpec, ToolServerState,
};
use aap_toolserver_kubernetes::KubernetesToolServerProvider;
use futures::future::BoxFuture;
use serde_json::{Value, json};
use support::Fake;

struct Harness {
    provider: KubernetesToolServerProvider,
    fake: Fake,
}

fn harness() -> Harness {
    let fake = Fake::new();
    Harness {
        provider: KubernetesToolServerProvider::new(fake.client()),
        fake,
    }
}

impl Harness {
    fn object(&self, plural: &str, server: &ToolServerId) -> Option<Value> {
        self.fake
            .get(plural, &server.namespace, &tool_server_object(&server.name))
    }
}

impl ToolServerProvider for Harness {
    fn ensure<'a>(
        &'a self,
        server: &'a ToolServerSpec,
    ) -> BoxFuture<'a, Result<ToolServerState, ToolServerError>> {
        self.provider.ensure(server)
    }
    fn stop<'a>(&'a self, server: &'a ToolServerId) -> BoxFuture<'a, Result<(), ToolServerError>> {
        self.provider.stop(server)
    }
}

impl ToolServerProviderUnderTest for Harness {
    async fn make_ready(&self, server: &ToolServerId) {
        let name = tool_server_object(&server.name);
        self.fake
            .edit("deployments", &server.namespace, &name, |d| {
                let (n, generation) = (d["spec"]["replicas"].clone(), &d["metadata"]["generation"]);
                d["status"] = json!({
                    "observedGeneration": generation, "replicas": n, "updatedReplicas": n,
                    "readyReplicas": n,
                });
            });
    }
    async fn callers(&self, server: &ToolServerId) -> Option<Vec<String>> {
        self.object("deployments", server)?;
        let policy = self.object("networkpolicies", server).expect("a policy");
        let Some(rules) = policy["spec"]["ingress"].as_array() else {
            panic!("no `ingress` beside the type Ingress: {policy}");
        };
        let Some(rule) = rules.first() else {
            return Some(Vec::new());
        };
        let expressions = &rule["from"][0]["podSelector"]["matchExpressions"];
        Some(serde_json::from_value(expressions[2]["values"].clone()).unwrap())
    }
    async fn break_backend(&self) {
        self.fake.fail_with(Some(503));
    }
    async fn heal(&self) {
        self.fake.fail_with(None);
    }
}

mod suite {
    async fn make() -> Option<super::Harness> {
        Some(super::harness())
    }
    aap_ports::tool_server_provider_conformance!(make);
}

#[tokio::test]
async fn the_pods_are_closed_by_construction() {
    let h = harness();
    let server = sample_server("team");
    h.ensure(&server).await.unwrap();
    let deployment = h.object("deployments", &server.id).unwrap();
    let pod = &deployment["spec"]["template"]["spec"];
    assert_eq!(pod["automountServiceAccountToken"], false);
    assert_eq!(pod["securityContext"]["runAsNonRoot"], true);
    assert_eq!(
        pod["securityContext"]["seccompProfile"]["type"],
        "RuntimeDefault"
    );
    let container = &pod["containers"][0];
    let security = &container["securityContext"];
    assert_eq!(security["readOnlyRootFilesystem"], true);
    assert_eq!(security["allowPrivilegeEscalation"], false);
    assert_eq!(security["capabilities"]["drop"], json!(["ALL"]));
    assert_eq!(
        container["env"],
        json!([
            { "name": "LOG_LEVEL", "value": "info" },
            { "name": "API_KEY", "valueFrom": { "secretKeyRef": { "name": "search-key", "key": "token" } } },
        ])
    );
    let account = h.object("serviceaccounts", &server.id).unwrap();
    assert_eq!(account["automountServiceAccountToken"], false);
    assert_eq!(pod["serviceAccountName"], account["metadata"]["name"]);
}

#[tokio::test]
async fn the_service_finds_the_pods_at_the_address_agents_are_given() {
    let h = harness();
    let server = sample_server("team");
    h.ensure(&server).await.unwrap();
    let service = h.object("services", &server.id).unwrap();
    let url = aap_api::tool_server_url("team", &server.id.name, "/mcp");
    let host = format!(
        "{}.{}.svc",
        service["metadata"]["name"].as_str().unwrap(),
        "team"
    );
    assert_eq!(url, format!("http://{host}/mcp"));
    assert_eq!(service["spec"]["ports"][0]["port"], 80);
    let template = &h.object("deployments", &server.id).unwrap()["spec"]["template"];
    assert_eq!(service["spec"]["selector"], template["metadata"]["labels"]);
    let port = &template["spec"]["containers"][0]["ports"][0];
    assert_eq!(port["containerPort"], 8080);
    assert_eq!(service["spec"]["ports"][0]["targetPort"], port["name"]);
}

#[tokio::test]
async fn the_policy_lets_in_the_agents_own_pods_and_out_what_is_listed() {
    let h = harness();
    let server = sample_server("team");
    h.ensure(&server).await.unwrap();
    let spec = h.object("networkpolicies", &server.id).unwrap()["spec"].clone();
    assert_eq!(spec["policyTypes"], json!(["Ingress", "Egress"]));
    assert_eq!(
        spec["ingress"],
        json!([{
            "from": [{ "podSelector": { "matchExpressions": [
                { "key": "app.kubernetes.io/managed-by", "operator": "In", "values": ["aap-operator"] },
                { "key": "app.kubernetes.io/component", "operator": "In", "values": ["agent", "worker", "front"] },
                { "key": "app.kubernetes.io/instance", "operator": "In", "values": ["chat"] },
            ] } }],
            "ports": [{ "protocol": "TCP", "port": 8080 }],
        }])
    );
    let egress = spec["egress"].as_array().unwrap();
    assert_eq!(egress.len(), 2);
    assert_eq!(egress[0]["ports"][0]["port"], 53);
    assert_eq!(
        egress[1],
        json!({
            "to": [{ "ipBlock": { "cidr": "0.0.0.0/0", "except": ["10.0.0.0/8"] } }],
            "ports": [{ "protocol": "TCP", "port": 443 }],
        })
    );
}

/// The policy is there before the pods, and every object goes with its owner.
#[tokio::test]
async fn the_policy_comes_first_and_the_objects_are_owned() {
    let h = harness();
    let server = sample_server("team");
    h.ensure(&server).await.unwrap();
    let made: Vec<String> = h
        .fake
        .calls()
        .into_iter()
        .filter(|c| c.method == "PATCH")
        .map(|c| c.path.split('/').rev().nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(
        made,
        [
            "networkpolicies",
            "serviceaccounts",
            "services",
            "deployments"
        ]
    );
    for plural in made {
        let owner = &h.object(&plural, &server.id).unwrap()["metadata"]["ownerReferences"][0];
        assert_eq!(owner["kind"], "HostedToolServer", "{plural}");
        assert_eq!(owner["uid"], json!(server.id.uid));
    }
}

/// An agent may have a Service of that name.
#[tokio::test]
async fn a_service_of_somebody_else_is_left_alone() {
    let h = harness();
    let server = sample_server("team");
    let name = tool_server_object(&server.id.name);
    h.fake
        .put("services", "team", &name, json!({"spec": {"ports": []}}));
    let before = h.fake.get("services", "team", &name);
    let err = h.ensure(&server).await.unwrap_err();
    assert!(
        matches!(&err, ToolServerError::NameTaken(what) if what.contains("Service")),
        "{err:?}"
    );
    assert_eq!(h.fake.get("services", "team", &name), before);
    assert!(h.object("deployments", &server.id).is_none());
}

/// The numbers of a status the Deployment's controller wrote for the spec before do not count.
#[tokio::test]
async fn an_old_status_is_not_settled() {
    let h = harness();
    let server = sample_server("team");
    h.ensure(&server).await.unwrap();
    h.make_ready(&server.id).await;
    let name = tool_server_object(&server.id.name);
    h.fake.edit("deployments", "team", &name, |d| {
        d["status"]["observedGeneration"] = json!(0);
    });
    let state = h.ensure(&server).await.unwrap();
    assert_eq!((state.ready, state.settled), (1, false));
}
