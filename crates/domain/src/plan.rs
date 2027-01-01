//! Facts about a pair of objects that validation and resolution both need, computed once so the
//! two cannot disagree.

use std::collections::BTreeMap;

use aap_api::{AgentConfig, HarnessType, RunPods, SecretKeyRef, Tools, Volume};

/// The adam-rs settings of a config, when its harness is adam-rs.
pub fn adam(config: &AgentConfig) -> Option<&aap_api::Adam> {
    config
        .spec
        .harness
        .adam
        .as_ref()
        .filter(|_| config.spec.harness.kind == HarnessType::AdamRs)
}

/// The A2A image's settings of a config, when its harness is an A2A image.
pub fn a2a(config: &AgentConfig) -> Option<&aap_api::A2a> {
    config
        .spec
        .harness
        .a2a
        .as_ref()
        .filter(|_| config.spec.harness.kind == HarnessType::A2a)
}

/// `WORKSPACE_PLACEMENT` as the binary parses it: trimmed and lower-cased; empty is "not set".
pub fn placement(config: &AgentConfig) -> String {
    adam(config)
        .and_then(|a| a.coder.as_ref())
        .and_then(|c| c.workspace_placement.as_deref())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

/// How long the files of a conversation stay on a coder's disk (`coder.keepFiles`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepFiles {
    /// Until the conversation is erased.
    Always,
    /// So many days after its last task.
    Days(u16),
}

/// The most days `coder.keepFiles` may name.
const KEEP_FILES_MAX_DAYS: u16 = 3650;

/// What `coder.keepFiles` says, or `None` when it is absent or no such value (which `validate` refuses).
pub fn keep_files(coder: &aap_api::Coder) -> Option<KeepFiles> {
    let text = coder.keep_files.as_deref()?;
    if text == "always" {
        return Some(KeepFiles::Always);
    }
    let digits = text.strip_suffix('d')?;
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let days = digits.parse().ok()?;
    (days <= KEEP_FILES_MAX_DAYS).then_some(KeepFiles::Days(days))
}

/// Whether the placement pins a run to the worker that first claimed it (`WORKER_ID` is then the pod
/// name, and a restart must not change it).
pub fn pins_runs(placement: &str) -> bool {
    matches!(placement, "affinity" | "isolated")
}

/// The coder's workspace volume, if the config has one.
pub fn work_volume(config: &AgentConfig) -> Option<&Volume> {
    config
        .spec
        .environment
        .volumes
        .iter()
        .find(|v| v.name == crate::contract::WORK_VOLUME)
}

/// The coder's run pods, if the config asks for them (`coder.runPods`, slice D15).
pub fn run_pods(config: &AgentConfig) -> Option<&RunPods> {
    adam(config)
        .and_then(|a| a.coder.as_ref())
        .and_then(|c| c.run_pods.as_ref())
}

/// Whether the container runs the coder: `adam-agent` over the embedded agent (`ADAM_PROFILE=coder`).
pub fn is_coder(config: &AgentConfig) -> bool {
    adam(config).is_some_and(aap_api::Adam::is_coder)
}

/// The port the Service listens on and the agent serves: the A2A image's own, or adam's 8080.
pub fn service_port(config: &AgentConfig) -> u16 {
    a2a(config).map_or(crate::contract::PORT, |a| {
        u16::try_from(a.port)
            .ok()
            .filter(|p| *p != 0)
            .unwrap_or(crate::contract::PORT)
    })
}

/// The header variables of the extra MCP servers: one per distinct Secret key, **named by the key**
/// (`SEARCH_MCP_TOKEN`), as §59a says, and the file refers to it with `${NAME}`. The result maps a
/// variable name to every Secret reference that wants it, so a clash is visible.
pub fn header_vars(tools: &Tools) -> BTreeMap<&str, Vec<&SecretKeyRef>> {
    let mut vars: BTreeMap<&str, Vec<&SecretKeyRef>> = BTreeMap::new();
    for server in tools.mcp_servers.values() {
        for header in server.headers.values() {
            let wanted = vars.entry(header.secret_ref.key.as_str()).or_default();
            if !wanted.contains(&&header.secret_ref) {
                wanted.push(&header.secret_ref);
            }
        }
    }
    vars
}

/// The deployment's activity listener, when this agent gets one (AD-058, ANR-1030a): the deployment names the
/// listener and the harness is adam-rs. **Every adam agent gets it, whether or not it sets `scaling.idleTimeout`**: the
/// drain controller asks a draining revision for its open runs on the same port. An A2A image never gets one: nothing of
/// it says how busy it is.
pub fn activity<'e>(
    config: &AgentConfig,
    externals: &'e crate::externals::Externals,
) -> Option<&'e crate::externals::ActivityExternals> {
    externals
        .activity
        .as_ref()
        .filter(|_| adam(config).is_some())
}

/// The GitHub of an agent folder: the App of its person, what it may do there and whose messages may use it.
#[derive(Clone, Copy, Debug)]
pub struct FolderGithub<'a> {
    /// The App the operator found.
    pub app: &'a aap_api::GithubApp,
    /// What the config lets the agent do.
    pub access: aap_api::GithubAccess,
    /// Whose messages may use it, as the agent reads it: the person (`spec.account` of the service), or `*`.
    pub only_for: &'a str,
}

/// The GitHub this agent folder gets (`harness.adam.github`), or `None`: the config asks for none, the service has no
/// account, or its person has no App that is installed somewhere. None of these is an error: the agent runs without GitHub.
pub fn folder_github<'a>(
    service: &'a aap_api::AgentService,
    config: &'a AgentConfig,
    externals: &'a crate::externals::Externals,
) -> Option<FolderGithub<'a>> {
    let asked = adam(config)
        .filter(|a| !a.is_coder())
        .and_then(|a| a.github.as_ref())?;
    let account = service.spec.account.as_deref().map(str::trim)?;
    let app = externals.github_app.as_ref()?;
    let installed = app.installation_id.is_some()
        || app
            .owners
            .as_ref()
            .is_some_and(|o| o.iter().any(|o| !o.trim().is_empty()));
    (installed && !account.is_empty()).then_some(FolderGithub {
        app,
        access: asked.access,
        only_for: match asked.callers {
            Some(aap_api::GithubCallers::Everyone) => "*",
            Some(aap_api::GithubCallers::Person) | None => account,
        },
    })
}

/// The default address of the service: `http://<name>.<namespace>.svc:<port>/`.
pub fn default_public_url(name: &str, namespace: &str, port: u16) -> String {
    format!("http://{name}.{namespace}.svc:{port}/")
}
