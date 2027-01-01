//! The forms of a size (`ResourceClass`) and of a tool server the operator runs (`HostedToolServer`): each writes the example of the
//! repository back, and is refused by field.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use aap_forms::{
    EnvironmentForm, FormError, HostedServerForm, HostedToolServerForm, OfferedKeys,
    ResourceClassForm, SharedChange, ToolServerForm, dependents_after, to_resources,
    validate_environment, validate_hosted_tool_server, validate_resource_class,
    validate_tool_server,
};
use aap_ports::{Kind, Stored};
use serde_json::{Value, json};
use support::*;

fn example(file: &str) -> Vec<Value> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(file);
    std::fs::read_to_string(path)
        .unwrap()
        .split("\n---\n")
        .map(|d| serde_yaml::from_str(d).unwrap())
        .collect()
}

fn object(doc: &Value, kind: Kind) -> Stored {
    stored(
        kind,
        doc["metadata"]["name"].as_str().unwrap(),
        doc["spec"].clone(),
        true,
    )
}

fn class(name: &str, spec: Value) -> Stored {
    stored(Kind::ResourceClass, name, spec, true)
}

fn hosted() -> HostedToolServerForm {
    let doc = &example("hosted-tool-server.yaml")[0];
    let loaded = HostedToolServerForm::load(&object(doc, Kind::HostedToolServer));
    loaded.form().expect("a form").clone()
}

fn keys() -> OfferedKeys {
    OfferedKeys::from_offered(aap_ports::OFFER_LABEL, &[offer("search", "SEARCH_API_KEY")])
}

fn fields<T>(result: Result<T, Vec<FormError>>) -> Vec<String> {
    result
        .err()
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.field)
        .collect()
}

#[test]
fn the_examples_are_forms_that_write_the_same_spec_back() {
    let stored_class = object(&example("resource-class.yaml")[0], Kind::ResourceClass);
    let form = ResourceClassForm::load(&stored_class)
        .form()
        .unwrap()
        .clone();
    assert_eq!(form.draft().spec, stored_class.spec);
    validate_resource_class(&form, NS).unwrap();

    let docs = example("hosted-tool-server.yaml");
    let server = object(&docs[0], Kind::HostedToolServer);
    let typed: aap_api::HostedToolServerSpec = serde_json::from_value(server.spec.clone()).unwrap();
    assert_eq!(hosted().draft().spec, j(&typed));
    validate_hosted_tool_server(&hosted(), NS, &keys(), &[]).unwrap();

    let provider = object(&docs[1], Kind::ToolProvider);
    let form = ToolServerForm::load(&provider).form().unwrap().clone();
    validate_tool_server(&form, NS, &offered()).unwrap();
}

#[test]
fn a_size_is_refused_by_field() {
    let mut form = ResourceClassForm::load(&class(
        "medium",
        json!({ "resources": { "limits": { "memory": "much" } } }),
    ))
    .form()
    .unwrap()
    .clone();
    assert_eq!(
        fields(validate_resource_class(&form, NS)),
        ["resources.limits.memory"]
    );
    form.name = "Medium".to_owned();
    assert!(fields(validate_resource_class(&form, NS)).contains(&"name".to_owned()));
}

#[test]
fn a_hosted_server_is_refused_by_field() {
    let refused = |change: &dyn Fn(&mut HostedToolServerForm), classes: &[Stored]| {
        let mut form = hosted();
        change(&mut form);
        fields(validate_hosted_tool_server(&form, NS, &keys(), classes))
    };
    assert_eq!(refused(&|f| f.port = 80, &[]), ["port"]);
    assert_eq!(refused(&|f| f.replicas = 6, &[]), ["replicas"]);
    assert_eq!(refused(&|f| f.name = "search-".to_owned(), &[]), ["name"]);
    assert_eq!(
        refused(
            &|f| f.image = "registry.example.invalid/x:1".to_owned(),
            &[]
        ),
        ["image"]
    );
    assert_eq!(
        refused(&|f| f.secret_env[0].secret.key = "OTHER".to_owned(), &[]),
        ["secretEnv[0].secret"]
    );
    assert_eq!(
        refused(&|f| f.egress[0].ports.clear(), &[]),
        ["egress[0].ports"]
    );
    assert_eq!(refused(&|f| f.resources = None, &[]), ["resources"]);

    let sized = |f: &mut HostedToolServerForm| {
        f.resources = None;
        f.resource_class = Some("medium".to_owned());
    };
    assert_eq!(refused(&sized, &[]), ["resourceClass"]);
    let open = class("medium", json!({ "resources": {} }));
    assert_eq!(refused(&sized, &[open]), ["resourceClass"]);
    let limited = class(
        "medium",
        json!({ "resources": { "limits": { "memory": "1Gi" } } }),
    );
    assert!(refused(&sized, std::slice::from_ref(&limited)).is_empty());
    assert_eq!(
        refused(
            &|f| f.resource_class = Some("medium".to_owned()),
            &[limited]
        ),
        ["resourceClass"]
    );
}

#[test]
fn a_tool_server_has_an_address_or_a_hosted_server() {
    let mut form = tool_form("search");
    form.hosted_server = Some(HostedServerForm {
        name: "search".to_owned(),
        path: "/mcp".to_owned(),
    });
    assert!(!fields(validate_tool_server(&form, NS, &offered())).is_empty());
    form.url = String::new();
    validate_tool_server(&form, NS, &offered()).unwrap();
    form.hosted_server = None;
    assert!(!fields(validate_tool_server(&form, NS, &offered())).is_empty());
}

#[test]
fn an_environment_takes_its_size_from_a_class_or_says_it() {
    let mut form: EnvironmentForm =
        serde_json::from_value(json!({ "name": "pods", "resourceClass": "medium" })).unwrap();
    validate_environment(&form, NS).unwrap();
    assert_eq!(
        form.draft().spec["resourceClassRef"],
        json!({ "name": "medium" })
    );
    form.resources =
        Some(serde_json::from_value(json!({ "limits": { "memory": "1Gi" } })).unwrap());
    assert!(!fields(validate_environment(&form, NS)).is_empty());
}

#[test]
fn a_class_edit_that_breaks_an_agent_names_it() {
    // The agent takes its environment from `shared`, which takes its size from `medium`.
    let none = || None;
    let form = share(
        folder_form("chat"),
        [Some("shared".to_owned()), none(), none(), none()],
    );
    let d = defaults()
        .deployment_for(form.kind(), "chat")
        .without_referenced(&form);
    let agent = agent_of(&to_resources(&form, &d, NS), true);
    let size = |spec: Value| class("medium", spec);
    let gateway = stored(
        Kind::ModelEndpoint,
        "gateway",
        model_form("gateway").draft().spec,
        true,
    );
    let environment = stored(
        Kind::AgentEnvironment,
        "shared",
        json!({ "image": { "ref": "registry.invalid/agent:1.0.0" }, "resourceClassRef": { "name": "medium" } }),
        true,
    );
    let referents = aap_forms::externals(&[gateway], &[], None, &[])
        .with_reusable(&[environment], &[], &[], &[])
        .with_resource_classes(&[size(
            json!({ "resources": { "limits": { "memory": "1Gi" } } }),
        )]);
    let load = |spec: Value| {
        ResourceClassForm::load(&size(spec))
            .form()
            .unwrap()
            .to_resource(NS)
    };
    let good = load(json!({ "resources": { "limits": { "memory": "2Gi" } } }));
    let agents = [agent];
    assert!(dependents_after(SharedChange::ResourceClass(&good), &agents, &referents).is_empty());
    let bad = load(json!({ "resources": { "limits": { "memory": "much" } } }));
    let errors = dependents_after(SharedChange::ResourceClass(&bad), &agents, &referents);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].message.contains("chat"), "{errors:?}");
}
