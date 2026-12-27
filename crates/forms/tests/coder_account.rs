//! A coder with no App of its own: whose GitHub it works with (`githubAccount`), what the person adds to it (`files`), and
//! what the deployment gives every coder made from a form (`defaults.coder.caBundle`, `extraEnv`, `secretEnv`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::BTreeMap;

use aap_api::{ConfigMapKeyRef, SecretEnv, SecretKeyRef};
use aap_forms::{
    AgentForm, AgentKind, AgentKindForm, CoderSettings, Defaults, FormError, GithubAccountForm,
    ImagePolicy, Referents, load_agent, to_resources, validate_agent,
};
use aap_ports::Kind;
use support::*;

fn settings(form: &mut AgentForm) -> &mut CoderSettings {
    match &mut form.agent {
        AgentKindForm::Coder(c) => c,
        other => panic!("not a coder: {other:?}"),
    }
}

/// A coder of a person, with no App and with their instructions.
fn person_coder(account: GithubAccountForm) -> AgentForm {
    let mut form = coder_form("helper");
    form.account = Some("account-1".to_owned());
    let c = settings(&mut form);
    c.github = None;
    c.github_account = Some(account);
    c.files = BTreeMap::from([
        (
            "instructions.md".to_owned(),
            "Answer in French.\n".to_owned(),
        ),
        (
            "skills/tidy/SKILL.md".to_owned(),
            "---\nname: tidy\n---\n".to_owned(),
        ),
    ]);
    form
}

fn with_variables() -> Defaults {
    let mut d = defaults();
    d.coder.ca_bundle = Some(ConfigMapKeyRef {
        name: "private-ca".to_owned(),
        key: "ca.pem".to_owned(),
    });
    d.coder.extra_env = BTreeMap::from([
        ("A2A_BINDINGS".to_owned(), "signed".to_owned()),
        (
            "VERIFY_REPLAY_PREFIX".to_owned(),
            "agent:{name}:".to_owned(),
        ),
    ]);
    d.coder.secret_env = vec![SecretEnv {
        name: "VERIFY_REDIS_URL".to_owned(),
        secret_ref: SecretKeyRef {
            name: "verify-redis".to_owned(),
            key: "url".to_owned(),
        },
    }];
    d
}

fn errors(form: &AgentForm) -> Vec<FormError> {
    let checked = validate_agent(
        form,
        &with_variables().deployment_for(form.kind(), &form.name),
        NS,
        &referents(),
        &offered(),
        &ImagePolicy::any_registry(),
    );
    checked.err().unwrap_or_default()
}

fn referents() -> Referents {
    let classes: Vec<String> = RUN_POD_CLASSES.iter().map(|c| (*c).to_owned()).collect();
    aap_forms::externals(
        &[stored(
            Kind::ModelEndpoint,
            "gateway",
            model_form("gateway").draft().spec,
            true,
        )],
        &[stored(
            Kind::ToolProvider,
            "websearch",
            tool_form("websearch").draft().spec,
            true,
        )],
        None,
        &classes,
    )
}

#[test]
fn a_coder_without_an_app_says_whose_github_it_works_with() {
    for (account, none, optional) in [
        (GithubAccountForm::None, true, None),
        (GithubAccountForm::PersonIfConnected, false, Some(true)),
    ] {
        let form = person_coder(account);
        let d = with_variables().deployment_for(AgentKind::Coder, "helper");
        let spec = to_resources(&form, &d, NS).config.spec;
        let coder = spec.harness.adam.unwrap().coder.unwrap();
        assert!(coder.github.app.is_none(), "{account:?}");
        assert_eq!(coder.github.none.is_some(), none, "{account:?}");
        assert_eq!(coder.github.identity.map(|i| i.optional), optional);
        assert_eq!(
            spec.tools.github_mcp.is_none(),
            none,
            "the sidecar has nobody to act as"
        );
        let added = coder.additions.unwrap().files.unwrap();
        assert_eq!(added["instructions.md"], "Answer in French.\n");
        assert_eq!(errors(&form), [], "{account:?}");
        assert!(!form.names_a_secret(), "a person needs no secrets.pick");
    }
}

#[test]
fn a_coder_gets_the_variables_and_the_ca_of_its_own_defaults() {
    let d = with_variables();
    assert_eq!(d.check(), Vec::<String>::new());
    let form = person_coder(GithubAccountForm::None);
    let r = to_resources(&form, &d.deployment_for(AgentKind::Coder, "helper"), NS);
    assert_eq!(r.config.spec.extra_env["A2A_BINDINGS"], "signed");
    assert_eq!(
        r.config.spec.extra_env["VERIFY_REPLAY_PREFIX"],
        "agent:helper:"
    );
    assert_eq!(r.config.spec.secret_env[0].name, "VERIFY_REDIS_URL");
    let coder = r.config.spec.harness.adam.as_ref().unwrap().coder.as_ref();
    assert_eq!(
        coder.unwrap().ca_bundle.as_ref().unwrap().name,
        "private-ca"
    );
    // A folder agent has its own defaults, and none of these.
    let folder = d.deployment_for(AgentKind::Folder, "chat");
    assert!(folder.extra_env.is_empty() && folder.secret_env.is_empty());

    // The objects are a form again, with those as the deployment's part, so a save loses nothing.
    let loaded = load_agent(&agent_of(&r, true));
    let view = loaded.form().expect("a form");
    assert_eq!(view.form, form);
    assert_eq!(view.deployment.extra_env, r.config.spec.extra_env);
}

#[test]
fn mistakes_of_the_coder_defaults_are_named() {
    let mut d = with_variables();
    d.coder
        .extra_env
        .insert("VERIFY_REDIS_URL".to_owned(), "x".to_owned());
    d.coder.ca_bundle.as_mut().unwrap().key = String::new();
    let said = d.check().join("\n");
    assert!(
        said.contains("defaults.coder.secretEnv[VERIFY_REDIS_URL]"),
        "{said}"
    );
    assert!(said.contains("defaults.coder.caBundle"), "{said}");
}

#[test]
fn a_coder_says_exactly_one_of_an_app_and_an_account() {
    let mut both = coder_form("helper");
    settings(&mut both).github_account = Some(GithubAccountForm::None);
    let mut neither = coder_form("helper");
    settings(&mut neither).github = None;
    for form in [both, neither] {
        let e = errors(&form);
        assert!(e.iter().any(|e| e.field == "agent.github"), "{e:?}");
    }
}

#[test]
fn a_persons_github_needs_the_person() {
    let mut form = person_coder(GithubAccountForm::PersonIfConnected);
    form.account = None;
    let e = errors(&form);
    assert!(e.iter().any(|e| e.field == "account"), "{e:?}");
    let mut form = person_coder(GithubAccountForm::None);
    form.account = None;
    assert_eq!(errors(&form), []);
}

#[test]
fn a_person_adds_instructions_and_skills_and_nothing_else() {
    for path in [
        "mcp.json",
        "card.json",
        ".ca.pem",
        "tools/run.json",
        "skills",
    ] {
        let mut form = person_coder(GithubAccountForm::None);
        settings(&mut form)
            .files
            .insert(path.to_owned(), "x".to_owned());
        let e = errors(&form);
        let field = format!("agent.files[{path}]");
        assert!(e.iter().any(|e| e.field == field), "{path}: {e:?}");
    }
    // Skills with no instructions beside them are no folder adam reads.
    let mut form = person_coder(GithubAccountForm::None);
    settings(&mut form).files.remove("instructions.md");
    let e = errors(&form);
    assert!(e.iter().any(|e| e.field == "agent.files"), "{e:?}");
}

#[test]
fn no_owner_is_named_for_new_repositories_without_an_app() {
    let mut form = person_coder(GithubAccountForm::PersonIfConnected);
    settings(&mut form).create_repo_owners = vec!["someone".to_owned()];
    let e = errors(&form);
    assert!(
        e.iter().any(|e| e.field == "agent.createRepoOwners[0]"),
        "{e:?}"
    );
}

#[test]
fn the_sidecar_comes_back_with_the_account() {
    let d = with_variables();
    let old = person_coder(GithubAccountForm::None);
    let new = person_coder(GithubAccountForm::PersonIfConnected);
    let fresh = d.deployment_for(AgentKind::Coder, "helper");
    let held = fresh.clone().without_referenced(&old);
    assert!(held.github_mcp.is_none());
    assert!(aap_forms::Deployment::reference_dropped(&old, &new));
    assert_eq!(
        held.replaced(&old, &new, &fresh).github_mcp,
        fresh.github_mcp
    );
}

#[test]
fn a_form_with_an_app_is_the_wire_form_it_was() {
    let text = serde_json::to_value(coder_form("coder-me")).unwrap();
    let agent = text["agent"].as_object().unwrap();
    assert!(!agent.contains_key("githubAccount") && !agent.contains_key("files"));
}

#[test]
fn a_folder_form_called_a_coder_is_refused_for_the_github_it_does_not_name() {
    let mut wire = serde_json::to_value(folder_form("chat")).unwrap();
    wire["agent"]["kind"] = "coder".into();
    let form: AgentForm = serde_json::from_value(wire).unwrap();
    let e = errors(&form);
    assert!(e.iter().any(|e| e.field == "agent.github"), "{e:?}");
}
