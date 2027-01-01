//! The controller of `HostedToolServer`: judge a server, find the agents that may call it, have its provider run it, and write what
//! happened as the conditions `Accepted` and `Ready`.
//!
//! It runs only when the operator was given [`ToolServers`]. What a server may be is decided by `aap_domain::tool_server_spec`.
//!
//! # A refusal
//!
//! What the deployment does not allow is stopped, so taking an image off the list ends it. A spec that is merely wrong changes
//! nothing: what ran before still runs.
//!
//! # Who may call a server
//!
//! The `AgentService`s of its namespace whose config names, itself or through a universe, a `ToolProvider` that points at it. They are
//! read from the caches on every pass, and a change of any of the four kinds wakes the servers whose callers it changed.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use aap_api::{
    AgentConfig, AgentService, HostedToolServer, HostedToolServerStatus, MAX_USED_BY,
    ResourceClass, ToolProvider, ToolUniverse, tool_server_condition as condition_type,
    tool_server_reason as why,
};
use aap_domain::{ToolServerRefusal, ToolServerSettings, tool_server_spec};
use aap_ports::{ToolServerError, ToolServerId, ToolServerProvider, ToolServerState};
use aap_trace::{Step, step};
use kube::api::{Patch, PatchParams};
use kube::runtime::controller::Action;
use kube::runtime::reflector::{ObjectRef, Store};
use kube::{Api, Resource, ResourceExt};
use serde_json::json;

use crate::context::{Clock, FIELD_MANAGER, Retries, failed, system_clock};
use crate::error::Error;
use crate::metrics::{Metrics, name};
use crate::pass::bounded;
use crate::shared::condition;
use crate::watches::{users_of_provider, users_of_provider_through_universes};

/// The controller's name in the metrics.
const CONTROLLER: &str = "hostedtoolserver";

/// How often a server is looked at with nothing having signalled.
pub const TOOL_SERVER_RESYNC: Duration = Duration::from_secs(300);

/// What runs the tool servers, and what the deployment allows of them.
#[derive(Clone)]
pub struct ToolServers {
    /// Runs them.
    pub provider: Arc<dyn ToolServerProvider>,
    /// What is allowed.
    pub settings: Arc<ToolServerSettings>,
}

/// The caches that say who may call a server.
#[derive(Clone)]
pub struct ToolServerCaches {
    /// The agents.
    pub services: Store<AgentService>,
    /// Their configs.
    pub configs: Store<AgentConfig>,
    /// The universes the configs name.
    pub universes: Store<ToolUniverse>,
    /// The providers that configs and universes name.
    pub providers: Store<ToolProvider>,
}

impl ToolServerCaches {
    /// The agents that may call the server `server` of `namespace`, sorted.
    fn callers(&self, namespace: &str, server: &str) -> Vec<String> {
        let mut out = BTreeSet::new();
        for provider in self.providers.state() {
            let points_here = provider
                .spec
                .mcp
                .server_ref
                .as_ref()
                .is_some_and(|r| r.name == server);
            if !points_here || provider.namespace().as_deref() != Some(namespace) {
                continue;
            }
            let users = users_of_provider(&self.services, &self.configs, &provider);
            let through = users_of_provider_through_universes(
                &self.services,
                &self.configs,
                &self.universes,
                &provider,
            );
            out.extend(users.iter().chain(&through).map(|s| s.name_any()));
        }
        out.into_iter().collect()
    }

    /// The servers of `namespace` whose callers are no longer those of their status.
    pub(crate) fn moved(
        &self,
        servers: &Store<HostedToolServer>,
        namespace: Option<&str>,
    ) -> Vec<ObjectRef<HostedToolServer>> {
        let Some(ns) = namespace else {
            return Vec::new();
        };
        servers
            .state()
            .iter()
            .filter(|s| s.namespace().as_deref() == Some(ns))
            .filter(|s| {
                let (listed, more) = listed(&self.callers(ns, &s.name_any()));
                s.status
                    .as_ref()
                    .is_none_or(|st| st.used_by != listed || st.used_by_more != more)
            })
            .map(|s| ObjectRef::from_obj(&**s))
            .collect()
    }

    async fn ready(&self) -> Result<(), Error> {
        let all = futures::try_join!(
            self.services.wait_until_ready(),
            self.configs.wait_until_ready(),
            self.universes.wait_until_ready(),
            self.providers.wait_until_ready(),
        );
        all.map(drop).map_err(|_| {
            Error::Malformed("a cache of the tool servers stopped before it listed the cluster")
        })
    }
}

/// The names a status lists, and how many it leaves out.
fn listed(callers: &[String]) -> (Vec<String>, i32) {
    let shown: Vec<String> = callers.iter().take(MAX_USED_BY).cloned().collect();
    let more = i32::try_from(callers.len() - shown.len()).unwrap_or(i32::MAX);
    (shown, more)
}

/// The servers whose size is `class`.
pub(crate) fn servers_of_class(
    servers: &Store<HostedToolServer>,
    class: &ResourceClass,
) -> Vec<ObjectRef<HostedToolServer>> {
    let name = class.name_any();
    servers
        .state()
        .iter()
        .filter(|s| s.namespace() == class.namespace())
        .filter(|s| {
            s.spec
                .resource_class_ref
                .as_ref()
                .is_some_and(|r| r.name == name)
        })
        .map(|s| ObjectRef::from_obj(&**s))
        .collect()
}

/// What the controller needs: the API, the provider and the caches.
pub struct ToolServerContext {
    client: kube::Client,
    metrics: Arc<Metrics>,
    clock: Clock,
    retries: Retries,
    pass_timeout: Duration,
    tracer: aap_trace::Tracer,
    servers: ToolServers,
    caches: ToolServerCaches,
}

impl ToolServerContext {
    /// A context with the real clock and the default limit on a pass.
    pub fn new(
        client: kube::Client,
        metrics: Arc<Metrics>,
        servers: ToolServers,
        caches: ToolServerCaches,
    ) -> Self {
        Self {
            client,
            metrics,
            clock: system_clock(),
            retries: Retries::default(),
            pass_timeout: crate::options::PASS_TIMEOUT,
            tracer: aap_trace::Tracer::off(),
            servers,
            caches,
        }
    }

    /// Make a span of every pass with `tracer` (K5). Off by default.
    #[must_use]
    pub fn with_tracer(mut self, tracer: aap_trace::Tracer) -> Self {
        self.tracer = tracer;
        self
    }

    /// Cut a pass short after `limit`.
    #[must_use]
    pub fn with_pass_timeout(mut self, limit: Duration) -> Self {
        self.pass_timeout = limit;
        self
    }
}

/// What the pass found.
enum Verdict {
    Runs(ToolServerState),
    Refused {
        reason: &'static str,
        message: String,
    },
}

async fn judge(
    server: &HostedToolServer,
    namespace: &str,
    callers: Vec<String>,
    ctx: &ToolServerContext,
) -> Result<Verdict, Error> {
    let provider = &ctx.servers.provider;
    let class = match &server.spec.resource_class_ref {
        None => None,
        Some(r) => {
            let api: Api<ResourceClass> = Api::namespaced(ctx.client.clone(), namespace);
            let Some(class) = api.get_opt(&r.name).await? else {
                return Ok(Verdict::Refused {
                    reason: why::RESOURCE_CLASS_NOT_FOUND,
                    message: format!("no ResourceClass named {} in this namespace", r.name),
                });
            };
            Some(class)
        }
    };
    let spec = match tool_server_spec(server, class.as_ref(), callers, &ctx.servers.settings) {
        Ok(spec) => spec,
        Err(refusal) => {
            let reason = match &refusal {
                ToolServerRefusal::Invalid(_) => why::INVALID,
                ToolServerRefusal::ImageNotAllowed(_) => why::IMAGE_NOT_ALLOWED,
                ToolServerRefusal::RuntimeClassNotAllowed(_) => why::RUNTIME_CLASS_NOT_ALLOWED,
            };
            if !matches!(refusal, ToolServerRefusal::Invalid(_)) {
                let id = ToolServerId {
                    namespace: namespace.to_owned(),
                    name: server.name_any(),
                    uid: server.uid().unwrap_or_default(),
                };
                provider.stop(&id).await?;
            }
            return Ok(Verdict::Refused {
                reason,
                message: refusal.to_string(),
            });
        }
    };
    match provider.ensure(&spec).await {
        Ok(state) => Ok(Verdict::Runs(state)),
        Err(e @ ToolServerError::NameTaken(_)) => Ok(Verdict::Refused {
            reason: why::NAME_TAKEN,
            message: e.to_string(),
        }),
        Err(ToolServerError::Invalid(message)) => Ok(Verdict::Refused {
            reason: why::INVALID,
            message,
        }),
        Err(e) => Err(e.into()),
    }
}

fn status(
    server: &HostedToolServer,
    verdict: &Verdict,
    callers: &[String],
    ctx: &ToolServerContext,
) -> HostedToolServerStatus {
    let generation = server.meta().generation;
    let previous = server.status.as_ref().map_or(&[][..], |s| &s.conditions);
    let now = (ctx.clock)();
    let mk = |type_, holds: bool, reason, message: String| {
        let status = if holds { "True" } else { "False" };
        condition(previous, type_, status, reason, message, generation, &now)
    };
    let wanted = server.spec.replicas;
    let (ready_replicas, conditions) = match verdict {
        Verdict::Runs(state) => (
            state.ready,
            vec![
                mk(
                    condition_type::ACCEPTED,
                    true,
                    why::ACCEPTED,
                    "the deployment runs this server".to_owned(),
                ),
                if state.settled {
                    mk(
                        condition_type::READY,
                        true,
                        why::READY,
                        format!("{wanted} of {wanted} pods can serve"),
                    )
                } else {
                    mk(
                        condition_type::READY,
                        false,
                        why::NOT_READY,
                        format!(
                            "{} of {wanted} pods can serve, or some are still of the spec before",
                            state.ready
                        ),
                    )
                },
            ],
        ),
        Verdict::Refused { reason, message } => (
            0,
            vec![
                mk(condition_type::ACCEPTED, false, reason, message.clone()),
                mk(
                    condition_type::READY,
                    false,
                    why::NOT_ACCEPTED,
                    "the server was not accepted".to_owned(),
                ),
            ],
        ),
    };
    let (used_by, used_by_more) = listed(callers);
    HostedToolServerStatus {
        observed_generation: generation,
        ready_replicas,
        used_by,
        used_by_more,
        conditions,
    }
}

async fn pass(server: &HostedToolServer, ctx: &ToolServerContext) -> Result<Action, Error> {
    let (Some(ns), name_of) = (server.namespace(), server.name_any()) else {
        return Err(Error::Malformed("a HostedToolServer has no namespace"));
    };
    if server.meta().deletion_timestamp.is_some() {
        // What was made has an owner reference to it, and goes with it.
        return Ok(Action::await_change());
    }
    ctx.caches.ready().await?;
    let callers = ctx.caches.callers(&ns, &name_of);
    let verdict = judge(server, &ns, callers.clone(), ctx).await?;
    let status = status(server, &verdict, &callers, ctx);
    if server.status.as_ref() != Some(&status) {
        let api: Api<HostedToolServer> = Api::namespaced(ctx.client.clone(), &ns);
        let body = json!({
            "apiVersion": HostedToolServer::api_version(&()),
            "kind": HostedToolServer::kind(&()),
            "metadata": { "name": name_of },
            "status": status,
        });
        step(
            Step::StatusPatch,
            api.patch_status(
                &name_of,
                &PatchParams::apply(FIELD_MANAGER).force(),
                &Patch::Apply(&body),
            ),
            crate::pass::kube_class_of,
        )
        .await
        .map_err(|e| match e {
            kube::Error::Api(status) if status.code == 404 => Error::StatusNotServed {
                kind: CONTROLLER,
                name: name_of.clone(),
            },
            other => Error::from(other),
        })?;
        ctx.metrics
            .inc(name::STATUS_PATCHES, &[("controller", CONTROLLER)]);
    }
    ctx.retries.succeeded(&key(server));
    ctx.metrics.inc(
        name::RECONCILES,
        &[("controller", CONTROLLER), ("result", "ok")],
    );
    Ok(Action::requeue(TOOL_SERVER_RESYNC))
}

fn key(server: &HostedToolServer) -> String {
    format!(
        "{}/{}",
        server.namespace().unwrap_or_default(),
        server.name_any()
    )
}

/// One pass over a `HostedToolServer`.
///
/// # Errors
///
/// The provider or the API could not be reached, or the status could not be written.
pub async fn reconcile_tool_server(
    server: Arc<HostedToolServer>,
    ctx: Arc<ToolServerContext>,
) -> Result<Action, Error> {
    bounded(
        CONTROLLER,
        &key(&server),
        ctx.pass_timeout,
        &ctx.metrics,
        &ctx.tracer,
        pass(&server, &ctx),
    )
    .await
}

/// The error policy of [`reconcile_tool_server`].
pub fn tool_server_error_policy(
    server: Arc<HostedToolServer>,
    err: &Error,
    ctx: Arc<ToolServerContext>,
) -> Action {
    failed(CONTROLLER, &key(&server), &ctx.retries, &ctx.metrics, err)
}
