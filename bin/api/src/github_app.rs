//! The GitHub App manifest flow, composed (ADR 0131, decision 8): the one place that names the adapters.
//!
//! The key of an App goes to OpenBao and nowhere else (`aap-github-app-store`); ExternalSecrets bring it to the agents. The
//! record of whose App it is goes to ConfigMaps of the API's namespace. The person's listener has the flow behind the same bearer
//! authenticator as `/v1`; GitHub's redirect back (`/github-app/callback`) has no token, and its signed `state` says whom it is
//! for. The workload listener has it for the orchestrator, which names the person ([`delegated_router`]).

use std::sync::Arc;

use aap_api::permission;
use aap_github_app::{AppRegistry, AppScope, FlowConfig, FlowError, GithubAppFlow, SecretWriter};
use aap_github_app_store::{
    ConfigMapAppRegistry, CopyingSecretWriter, KubeConfigMaps, KubeKeyCopies, OpenBaoSecretWriter,
    StoreRef,
};
use aap_platform_api::PeerCertificate;
use aap_ports::{Authenticator, ClientAuthenticator};
use anyhow::{Context, Result};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Extension, Path, RawQuery, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;

use crate::config::GithubAppSettings;

/// The routes over any two adapters: what the tests run and `build` calls.
pub fn router_over<S, R, A>(config: FlowConfig, secrets: S, registry: R, auth: A) -> Result<Router>
where
    S: SecretWriter + 'static,
    R: AppRegistry + 'static,
    A: Authenticator + 'static,
{
    let flow = GithubAppFlow::new(config, secrets, registry)
        .map_err(|e| anyhow::anyhow!("the GitHub App flow: {e}"))?;
    Ok(aap_github_app::router(flow, auth))
}

/// What the lookup route holds: the registry and the workload authenticator.
struct Lookup<R, W> {
    registry: R,
    auth: W,
}

/// `GET /github-apps/by-hook/{hook}` on the **workload listener** (ADR 0136): the App whose webhook address carries
/// `hook`, which is how the orchestrator finds an App, its owner and the path of its secrets from a delivery.
///
/// **Read only, and the orchestrator's alone.** It is judged by the peer's client certificate, never by a bearer token, and
/// it needs `platform:agents.own`, which only the orchestrator holds (a person's role never does). It answers the
/// registry's record: ids, a slug, the person, the scope and a path in the secret store. **No secret**: the registry holds
/// none, and this route has no other source. A hook that is not one is `404`, and so is an unknown one.
pub fn by_hook_router<R, W>(registry: R, auth: W) -> Router
where
    R: AppRegistry + 'static,
    W: ClientAuthenticator + 'static,
{
    Router::new()
        .route("/github-apps/by-hook/{hook}", get(by_hook::<R, W>))
        // As the orchestrator spells it (`orch-provisioner-platform`), like every other route of this listener.
        .route("/v1/github-apps/by-hook/{hook}", get(by_hook::<R, W>))
        .with_state(Arc::new(Lookup { registry, auth }))
}

fn problem(status: StatusCode, what: &str) -> Response {
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "application/problem+json")],
        serde_json::json!({"title": what, "status": status.as_u16()}).to_string(),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// A hook is what the manifest flow mints: base64url, 128 bits. Anything else is not looked up.
fn is_hook(hook: &str) -> bool {
    !hook.is_empty()
        && hook.len() <= 64
        && hook
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// What the flow's workload routes hold.
struct Delegated<S, R, W> {
    flow: GithubAppFlow<S, R>,
    auth: W,
}

type Del<S, R, W> = State<Arc<Delegated<S, R, W>>>;

/// The manifest flow on the **workload listener**, for the orchestrator, which has signed the person in and names them:
///
/// | Route | Answers |
/// |---|---|
/// | `POST /v1/github-apps/flows` `{person, kombi?, org?}` | `{manifest, postUrl}` |
/// | `POST /v1/github-apps/flows/complete` `{person, kombi?, code, state}` | the App. A `state` of another person's flow, or of another scope, is `400` |
/// | `GET /v1/github-apps/of?person` | the App and its install page, or `404` |
/// | `DELETE /v1/github-apps/of?person` | `{"forgotten": bool}` |
/// | `GET`, `DELETE /v1/github-apps/kombis/{kombi}?person` | the same, for the App of that agent's own |
///
/// The same right as [`by_hook_router`]: `platform:agents.own`, by certificate. The person is the account the orchestrator writes in
/// `spec.account` of their agents, trimmed and lower-cased as the Platform API writes it. No answer holds a secret.
///
/// Without `kombi` the App is the person's, for all their agents. With it (the agent's name) it is that agent's own, and the operator
/// prefers it to the person's. `GET` answers for exactly the scope asked: an agent without an App of its own is a `404`. An agent's App has a path of its own, so that an
/// API that does not know it yet can never forget the person's App in its place.
pub fn delegated_router<S, R, W>(flow: GithubAppFlow<S, R>, auth: W) -> Router
where
    S: SecretWriter + 'static,
    R: AppRegistry + 'static,
    W: ClientAuthenticator + 'static,
{
    Router::new()
        .route("/v1/github-apps/flows", post(start::<S, R, W>))
        .route("/v1/github-apps/flows/complete", post(complete::<S, R, W>))
        .route(
            "/v1/github-apps/of",
            get(app_of::<S, R, W>).delete(forget::<S, R, W>),
        )
        .route(
            "/v1/github-apps/kombis/{kombi}",
            get(app_of::<S, R, W>).delete(forget::<S, R, W>),
        )
        .with_state(Arc::new(Delegated { flow, auth }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartBody {
    person: String,
    kombi: Option<String>,
    org: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompleteBody {
    person: String,
    kombi: Option<String>,
    code: String,
    state: String,
}

/// The person as the records are keyed. `None`: not one.
fn person_key(raw: &str) -> Option<String> {
    let person = raw.trim().to_lowercase();
    (!person.is_empty() && person.len() <= 256).then_some(person)
}

/// Whose App: the agent's own with a name, the person's without. `None`: not a name.
fn scope_of(kombi: Option<&str>) -> Option<AppScope> {
    match kombi {
        None => Some(AppScope::Person),
        Some(name) => AppScope::parse("kombi", Some(name)).ok(),
    }
}

fn answer(value: &serde_json::Value) -> Response {
    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn flow_problem(error: &FlowError) -> Response {
    let status = match error {
        FlowError::Invalid(_)
        | FlowError::BadState
        | FlowError::ExpiredState
        | FlowError::BadCode => StatusCode::BAD_REQUEST,
        FlowError::Refused(_) => StatusCode::BAD_GATEWAY,
        _ => {
            tracing::warn!(%error, "the GitHub App flow failed");
            StatusCode::SERVICE_UNAVAILABLE
        }
    };
    problem(status, &error.to_string())
}

fn app_json(record: &aap_github_app::AppRecord, install_url: &reqwest::Url) -> serde_json::Value {
    serde_json::json!({
        "appId": record.app_id,
        "slug": record.slug,
        "owner": record.owner_login,
        "createdAt": record.created_at,
        "installUrl": install_url.as_str(),
    })
}

/// The caller holds `platform:agents.own`, or the answer that refuses it.
async fn orchestrator<W: ClientAuthenticator>(
    auth: &W,
    peer: Option<Extension<PeerCertificate>>,
) -> Result<(), Box<Response>> {
    let certificate = peer.and_then(|Extension(peer)| peer.0);
    match auth.authenticate(certificate.as_ref()).await {
        Ok(principal) if principal.holds(permission::AGENTS_OWN) => Ok(()),
        Ok(_) => Err(Box::new(problem(
            StatusCode::FORBIDDEN,
            "the workload may not read Apps",
        ))),
        Err(aap_ports::ClientAuthError::Unavailable(_)) => Err(Box::new(problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "the workload trust is unavailable",
        ))),
        Err(_) => Err(Box::new(problem(
            StatusCode::UNAUTHORIZED,
            "a client certificate is required",
        ))),
    }
}

async fn start<S, R, W>(
    State(held): Del<S, R, W>,
    peer: Option<Extension<PeerCertificate>>,
    body: Bytes,
) -> Response
where
    S: SecretWriter + 'static,
    R: AppRegistry + 'static,
    W: ClientAuthenticator + 'static,
{
    if let Err(refused) = orchestrator(&held.auth, peer).await {
        return *refused;
    }
    let Some((person, scope, org)) = serde_json::from_slice::<StartBody>(&body)
        .ok()
        .and_then(|b| Some((person_key(&b.person)?, scope_of(b.kombi.as_deref())?, b.org)))
    else {
        return problem(
            StatusCode::BAD_REQUEST,
            "the body is {person, kombi?, org?}",
        );
    };
    match held.flow.start(&person, scope, org.as_deref()) {
        Ok(start) => answer(&serde_json::json!({
            "manifest": start.manifest,
            "postUrl": start.post_url.as_str(),
        })),
        Err(e) => flow_problem(&e),
    }
}

async fn complete<S, R, W>(
    State(held): Del<S, R, W>,
    peer: Option<Extension<PeerCertificate>>,
    body: Bytes,
) -> Response
where
    S: SecretWriter + 'static,
    R: AppRegistry + 'static,
    W: ClientAuthenticator + 'static,
{
    if let Err(refused) = orchestrator(&held.auth, peer).await {
        return *refused;
    }
    let Some((person, scope, body)) = serde_json::from_slice::<CompleteBody>(&body)
        .ok()
        .and_then(|b| Some((person_key(&b.person)?, scope_of(b.kombi.as_deref())?, b)))
    else {
        return problem(
            StatusCode::BAD_REQUEST,
            "the body is {person, kombi?, code, state}",
        );
    };
    match held
        .flow
        .complete_for(&person, &scope, &body.code, &body.state)
        .await
    {
        Ok(done) => answer(&app_json(&done.record, &done.install_url)),
        Err(e) => flow_problem(&e),
    }
}

/// The `person` of the query, which holds nothing else, and the scope the path names.
fn whose(kombi: Option<Path<String>>, raw: Option<&str>) -> Option<(String, AppScope)> {
    let mut query = url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes());
    let person = match (query.next(), query.next()) {
        (Some((name, person)), None) if name == "person" => person_key(&person)?,
        _ => return None,
    };
    Some((person, scope_of(kombi.as_deref().map(String::as_str))?))
}

async fn app_of<S, R, W>(
    State(held): Del<S, R, W>,
    peer: Option<Extension<PeerCertificate>>,
    kombi: Option<Path<String>>,
    RawQuery(raw): RawQuery,
) -> Response
where
    S: SecretWriter + 'static,
    R: AppRegistry + 'static,
    W: ClientAuthenticator + 'static,
{
    if let Err(refused) = orchestrator(&held.auth, peer).await {
        return *refused;
    }
    let Some((person, scope)) = whose(kombi, raw.as_deref()) else {
        return problem(StatusCode::BAD_REQUEST, "the query is person");
    };
    match held.flow.install_url(&person, &scope).await {
        Ok(Some((record, url))) => answer(&app_json(&record, &url)),
        Ok(None) => problem(StatusCode::NOT_FOUND, "no such App"),
        Err(e) => flow_problem(&e),
    }
}

async fn forget<S, R, W>(
    State(held): Del<S, R, W>,
    peer: Option<Extension<PeerCertificate>>,
    kombi: Option<Path<String>>,
    RawQuery(raw): RawQuery,
) -> Response
where
    S: SecretWriter + 'static,
    R: AppRegistry + 'static,
    W: ClientAuthenticator + 'static,
{
    if let Err(refused) = orchestrator(&held.auth, peer).await {
        return *refused;
    }
    let Some((person, scope)) = whose(kombi, raw.as_deref()) else {
        return problem(StatusCode::BAD_REQUEST, "the query is person");
    };
    match held.flow.forget(&person, &scope).await {
        Ok(forgotten) => answer(&serde_json::json!({"forgotten": forgotten})),
        Err(e) => flow_problem(&e),
    }
}

async fn by_hook<R, W>(
    State(lookup): State<Arc<Lookup<R, W>>>,
    peer: Option<Extension<PeerCertificate>>,
    Path(hook): Path<String>,
) -> Response
where
    R: AppRegistry + 'static,
    W: ClientAuthenticator + 'static,
{
    let certificate = peer.and_then(|Extension(peer)| peer.0);
    let principal = match lookup.auth.authenticate(certificate.as_ref()).await {
        Ok(principal) => principal,
        Err(aap_ports::ClientAuthError::Unavailable(_)) => {
            return problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "the workload trust is unavailable",
            );
        }
        Err(_) => return problem(StatusCode::UNAUTHORIZED, "a client certificate is required"),
    };
    if !principal.holds(permission::AGENTS_OWN) {
        return problem(StatusCode::FORBIDDEN, "the workload may not read Apps");
    }
    if !is_hook(&hook) {
        return problem(StatusCode::NOT_FOUND, "no such App");
    }
    match lookup.registry.find_by_hook(&hook).await {
        Ok(Some(record)) => {
            let mut response = (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                serde_json::to_vec(&record).unwrap_or_default(),
            )
                .into_response();
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Ok(None) => problem(StatusCode::NOT_FOUND, "no such App"),
        Err(error) => {
            tracing::warn!(%error, "the App registry could not be read");
            problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "the App registry is unavailable",
            )
        }
    }
}

/// The registry over the cluster's ConfigMaps of `namespace`: what the lookup route and the manifest flow share.
#[must_use]
pub fn registry_of(client: kube::Client, namespace: &str) -> ConfigMapAppRegistry<KubeConfigMaps> {
    ConfigMapAppRegistry::new(KubeConfigMaps::new(client, namespace))
}

/// The key store: OpenBao, and the ExternalSecrets that bring each key to the agents.
type KeyStore = CopyingSecretWriter<Arc<OpenBaoSecretWriter>, KubeKeyCopies>;

/// The parts of the flow, over the real adapters: each listener makes its own flow from them.
#[derive(Clone)]
pub struct Parts {
    config: FlowConfig,
    keys: KeyStore,
    registry: ConfigMapAppRegistry<KubeConfigMaps>,
}

impl Parts {
    /// Read `settings`. The state key and the CA bundle are read here, so a missing file stops the API at start.
    ///
    /// # Errors
    ///
    /// A file that cannot be read, a key shorter than 32 bytes, a store setting that is refused.
    pub async fn read(settings: &GithubAppSettings, client: kube::Client) -> Result<Self> {
        let key = tokio::fs::read(&settings.state_key_file)
            .await
            .with_context(|| {
                format!(
                    "reading githubApp.stateKeyFile {}",
                    settings.state_key_file.display()
                )
            })?;
        // A trailing newline is a Secret's, not the key's.
        let key = key.trim_ascii_end().to_vec();
        let mut config = FlowConfig::new(settings.public_url.clone(), key)
            .map_err(|e| anyhow::anyhow!("githubApp.stateKeyFile: {e}"))?;
        config.hook_base.clone_from(&settings.hooks_url);
        config.return_url.clone_from(&settings.return_url);
        config.app_label.clone_from(&settings.app_label);
        if let Some(url) = &settings.github_url {
            config.web_base = url.clone();
        }
        if let Some(url) = &settings.github_api_url {
            config.api_base = url.clone();
        }
        let mut openbao = settings.openbao.clone();
        if let Some(path) = &settings.openbao_ca_file {
            openbao.ca_pem =
                Some(tokio::fs::read(path).await.with_context(|| {
                    format!("reading githubApp.openbao.caFile {}", path.display())
                })?);
        }
        let openbao = OpenBaoSecretWriter::new(openbao)
            .map_err(|e| anyhow::anyhow!("githubApp.openbao: {e}"))?;
        let (namespaces, store) = settings.key_copies.as_ref().map_or_else(
            || (Vec::new(), StoreRef::default()),
            |copies| {
                let store = StoreRef {
                    kind: copies.store.kind.as_str().to_owned(),
                    name: copies.store.name.clone(),
                };
                (copies.namespaces.clone(), store)
            },
        );
        let keys = CopyingSecretWriter::new(
            Arc::new(openbao),
            KubeKeyCopies::new(client.clone()),
            namespaces,
            store,
        );
        Ok(Self {
            config,
            keys,
            registry: registry_of(client, &settings.namespace),
        })
    }

    /// The person's routes, `/github-app/...`.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn person_router<A: Authenticator + 'static>(self, auth: A) -> Result<Router> {
        router_over(self.config, self.keys, self.registry, auth)
    }

    /// The workload listener's routes: the lookup by hook, and the flow for a person the orchestrator names.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn workload_router<W: ClientAuthenticator + Clone + 'static>(
        self,
        auth: W,
    ) -> Result<Router> {
        let flow = GithubAppFlow::new(self.config, self.keys, self.registry.clone())
            .map_err(|e| anyhow::anyhow!("the GitHub App flow: {e}"))?;
        Ok(by_hook_router(self.registry, auth.clone()).merge(delegated_router(flow, auth)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use aap_github_app::{AppRecord, AppScope, MemoryAppRegistry, MemorySecretWriter, SecretPath};
    use aap_ports::memory::MemoryAuthenticator;
    use aap_ports::{Certificate, ClientAuthError, Principal};
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt as _;
    use url::Url;

    use super::*;

    fn config() -> FlowConfig {
        FlowConfig::new(Url::parse("https://platform.example").unwrap(), vec![7; 32]).unwrap()
    }

    #[tokio::test]
    async fn the_routes_answer_a_person_with_a_token_and_nobody_without_one() {
        let auth = MemoryAuthenticator::new().with_token("t", "alice", ["user"]);
        let app = router_over(
            config(),
            MemorySecretWriter::new(),
            MemoryAppRegistry::new(),
            auth,
        )
        .unwrap();

        let post = |token: Option<&str>| {
            let mut r =
                Request::post("/github-app/manifest").header("content-type", "application/json");
            if let Some(t) = token {
                r = r.header("authorization", format!("Bearer {t}"));
            }
            r.body(Body::from(r#"{"scope":"person"}"#)).unwrap()
        };
        assert_eq!(
            app.clone().oneshot(post(None)).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.clone()
                .oneshot(post(Some("wrong")))
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.oneshot(post(Some("t"))).await.unwrap().status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn a_state_key_under_32_bytes_stops_the_api_at_start() {
        let short = FlowConfig::new(Url::parse("https://platform.example").unwrap(), vec![7; 8]);
        assert!(short.is_err());
    }

    /// What the fake reads: the certificate is the text `name`, and a name maps to the permissions of a workload.
    struct Names;

    impl ClientAuthenticator for Names {
        async fn authenticate(
            &self,
            certificate: Option<&Certificate>,
        ) -> Result<Principal, ClientAuthError> {
            let Some(certificate) = certificate else {
                return Err(ClientAuthError::Missing);
            };
            match certificate.as_der() {
                b"orchestrator" => Ok(Principal::new(
                    "spiffe://x/orchestrator",
                    ["platform:agents.own", "platform:agents.read.owner"],
                )),
                b"staff" => Ok(Principal::new(
                    "spiffe://x/staff",
                    ["platform:agents.read.owner"],
                )),
                b"down" => Err(ClientAuthError::Unavailable("trust".into())),
                _ => Err(ClientAuthError::Missing),
            }
        }
    }

    async fn lookup_app() -> Router {
        let registry = MemoryAppRegistry::new();
        registry
            .record(AppRecord {
                person: "alice".to_owned(),
                scope: AppScope::Kombi("coder-1".to_owned()),
                hook: "k3Jx9aQ2mZ7vL0pRtYwUeA".to_owned(),
                app_id: 4242,
                slug: "another-alice-coder".to_owned(),
                owner_login: "alice-org".to_owned(),
                created_at: None,
                secret_path: SecretPath::webhook_of_app(4242),
            })
            .await
            .unwrap();
        by_hook_router(registry, Names)
    }

    async fn get(app: &Router, hook: &str, who: Option<&[u8]>) -> (StatusCode, String) {
        let mut request = Request::get(format!("/github-apps/by-hook/{hook}"))
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(PeerCertificate(who.map(|w| Certificate::new(w.to_vec()))));
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn the_orchestrator_reads_the_record_of_an_app_by_its_hook() {
        let app = lookup_app().await;
        let (status, body) = get(&app, "k3Jx9aQ2mZ7vL0pRtYwUeA", Some(b"orchestrator")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["appId"], 4242);
        assert_eq!(v["person"], "alice");
        assert_eq!(v["slug"], "another-alice-coder");
        assert_eq!(
            v["scope"],
            serde_json::json!({"kind": "kombi", "kombi": "coder-1"})
        );
        assert_eq!(v["secretPath"], "github-apps/4242/webhook");
        assert_eq!(v["hook"], "k3Jx9aQ2mZ7vL0pRtYwUeA");
    }

    #[tokio::test]
    async fn no_certificate_a_workload_without_agents_own_and_a_trust_that_is_down_are_refused() {
        let app = lookup_app().await;
        let hook = "k3Jx9aQ2mZ7vL0pRtYwUeA";
        assert_eq!(get(&app, hook, None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            get(&app, hook, Some(b"stranger")).await.0,
            StatusCode::UNAUTHORIZED
        );
        // The staff service reads agents by owner and holds no `platform:agents.own`: no App is read.
        let (status, body) = get(&app, hook, Some(b"staff")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!body.contains("4242"), "{body}");
        assert_eq!(
            get(&app, hook, Some(b"down")).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn an_unknown_hook_and_a_string_that_is_not_a_hook_are_404() {
        let app = lookup_app().await;
        for hook in ["nope", "..", "a%20b", &"x".repeat(65)] {
            assert_eq!(
                get(&app, hook, Some(b"orchestrator")).await.0,
                StatusCode::NOT_FOUND,
                "{hook}"
            );
        }
    }

    /// The flow for a person the orchestrator names, by its certificate and by nobody else's.
    #[tokio::test]
    async fn the_orchestrator_starts_and_forgets_for_a_person_and_no_one_else_does() {
        let registry = MemoryAppRegistry::new();
        registry
            .record(AppRecord {
                person: "bob".to_owned(),
                scope: AppScope::Person,
                hook: String::new(),
                app_id: 7,
                slug: "another-coder-1".to_owned(),
                owner_login: "bob-gh".to_owned(),
                created_at: None,
                secret_path: SecretPath::webhook_of_app(7),
            })
            .await
            .unwrap();
        let flow = GithubAppFlow::new(config(), MemorySecretWriter::new(), registry).unwrap();
        let app = delegated_router(flow, Names);
        let ask = |method: &str, path: &str, body: &str, who: Option<&[u8]>| {
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .body(Body::from(body.to_owned()))
                .unwrap();
            request
                .extensions_mut()
                .insert(PeerCertificate(who.map(|w| Certificate::new(w.to_vec()))));
            let app = app.clone();
            async move {
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), 1 << 20)
                    .await
                    .unwrap();
                let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
                (status, value)
            }
        };
        let flows = "/v1/github-apps/flows";
        let of_bob = "/v1/github-apps/of?person=Bob";
        let me = Some(b"orchestrator".as_slice());
        for (method, path) in [
            ("POST", flows),
            ("POST", "/v1/github-apps/flows/complete"),
            ("GET", of_bob),
            ("DELETE", of_bob),
            ("GET", "/v1/github-apps/kombis/k-1?person=bob"),
            ("DELETE", "/v1/github-apps/kombis/k-1?person=bob"),
        ] {
            for (who, status) in [
                (None, StatusCode::UNAUTHORIZED),
                (Some(b"staff".as_slice()), StatusCode::FORBIDDEN),
                (Some(b"down".as_slice()), StatusCode::SERVICE_UNAVAILABLE),
            ] {
                assert_eq!(
                    ask(method, path, "{}", who).await.0,
                    status,
                    "{method} {path}"
                );
            }
        }

        let (status, started) = ask("POST", flows, r#"{"person":" Alice "}"#, me).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            started["postUrl"]
                .as_str()
                .unwrap()
                .starts_with("https://github.com/")
        );
        assert_eq!(started["manifest"]["public"], false);
        for bad in ["{}", r#"{"person":" "}"#, r#"{"person":"a","org":"../x"}"#] {
            assert_eq!(
                ask("POST", flows, bad, me).await.0,
                StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }

        // Alice's state, finished in bob's name: refused, and GitHub is not asked.
        let url = Url::parse(started["postUrl"].as_str().unwrap()).unwrap();
        let state = url
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .into_owned();
        let body = serde_json::json!({"person": "bob", "code": "c", "state": state}).to_string();
        let (status, _) = ask("POST", "/v1/github-apps/flows/complete", &body, me).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, found) = ask("GET", of_bob, "", me).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(found["owner"], "bob-gh");
        assert_eq!(
            found["installUrl"],
            "https://github.com/apps/another-coder-1/installations/new"
        );
        // An App of one Kombi's own: asked for by its name, never mixed up with the person's.
        let own = "/v1/github-apps/kombis/k-1?person=bob";
        assert_eq!(ask("GET", own, "", me).await.0, StatusCode::NOT_FOUND);
        assert_eq!(ask("DELETE", own, "", me).await.1["forgotten"], false);
        for bad in ["kombis/K_1?person=bob", "of?person=bob&kombi=k-1"] {
            let path = format!("/v1/github-apps/{bad}");
            for method in ["GET", "DELETE"] {
                assert_eq!(
                    ask(method, &path, "", me).await.0,
                    StatusCode::BAD_REQUEST,
                    "{method} {bad}"
                );
            }
        }
        let (status, started) = ask("POST", flows, r#"{"person":"bob","kombi":"k-1"}"#, me).await;
        assert_eq!(status, StatusCode::OK, "{started}");
        let url = Url::parse(started["postUrl"].as_str().unwrap()).unwrap();
        let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
        for finish in [
            serde_json::json!({"person": "bob", "code": "c", "state": state}),
            serde_json::json!({"person": "bob", "kombi": "k-2", "code": "c", "state": state}),
        ] {
            let (status, _) = ask(
                "POST",
                "/v1/github-apps/flows/complete",
                &finish.to_string(),
                me,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{finish}");
        }

        assert_eq!(ask("DELETE", of_bob, "", me).await.1["forgotten"], true);
        assert_eq!(ask("GET", of_bob, "", me).await.0, StatusCode::NOT_FOUND);
    }
}
