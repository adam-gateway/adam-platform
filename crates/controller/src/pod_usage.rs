//! What the pods of agents use now, as the operator's own gauges: memory and processor, by the kind of pod.
//!
//! The loop lists `pods.metrics.k8s.io` (metrics-server) in the namespaces this replica watches and publishes, for
//! `kind` = `agent` (an agent's own pod) and `run` (a run pod, where a run's commands work), how many pods there are,
//! what they use together (`stat="sum"`) and what the largest uses (`stat="max"`). No pod, agent, owner or namespace is
//! a label: none is a closed set (K4). Metrics-server samples, so a short peak between two samples is not seen, and it
//! reports no disk.
//!
//! It runs only while this replica leads, and only when the deployment turned it on (`podUsage.enabled`): the chart
//! grants `list` on `pods.metrics.k8s.io` only then.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aap_domain::quantity_nanos;
use aap_ports::{LeaderElection, Leadership};
use futures::StreamExt;
use kube::Client;
use kube::api::{Api, ApiResource, DynamicObject, ListParams};
use tokio::sync::watch;

use crate::metrics::{Metrics, name};
use aap_meter::metering::{
    AGENT_COMPONENTS, AGENT_MANAGED_BY, COMPONENT_LABEL, MANAGED_BY_LABEL, RUN_COMPONENT,
    RUN_MANAGED_BY,
};

/// How often the usage is read. Metrics-server samples every 15 seconds by default.
pub const POD_USAGE_PERIOD: Duration = Duration::from_secs(30);

/// The kinds of pod, with the labels that select them: a closed set.
const KINDS: [&str; 2] = ["agent", "run"];

/// What the pods of one kind use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PodUsage {
    /// Pods with a sample.
    pub pods: u64,
    /// Memory of all of them, in bytes.
    pub memory_sum: u64,
    /// Memory of the largest.
    pub memory_max: u64,
    /// Processor of all of them, in thousandths of a core.
    pub cpu_sum: u64,
    /// Processor of the busiest.
    pub cpu_max: u64,
}

fn selector(kind: &str) -> String {
    if kind == "run" {
        format!("{MANAGED_BY_LABEL}={RUN_MANAGED_BY},{COMPONENT_LABEL}={RUN_COMPONENT}")
    } else {
        format!(
            "{MANAGED_BY_LABEL}={AGENT_MANAGED_BY},{COMPONENT_LABEL} in ({})",
            AGENT_COMPONENTS.join(",")
        )
    }
}

/// The `resource` of every container of a pod together, in billionths. A text that is no quantity counts as 0.
fn nanos(pod: &DynamicObject, resource: &str) -> u128 {
    pod.data["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| quantity_nanos(c["usage"][resource].as_str()?))
        .fold(0, u128::saturating_add)
}

/// Read what the pods in `scopes` use (a namespace each; an empty string is every namespace), by kind.
///
/// # Errors
///
/// The first listing that fails, as when the cluster has no metrics-server.
pub async fn read_pod_usage(
    client: &Client,
    scopes: &[String],
) -> Result<BTreeMap<&'static str, PodUsage>, kube::Error> {
    let resource = ApiResource {
        group: "metrics.k8s.io".to_owned(),
        version: "v1beta1".to_owned(),
        api_version: "metrics.k8s.io/v1beta1".to_owned(),
        kind: "PodMetrics".to_owned(),
        plural: "pods".to_owned(),
    };
    let mut out = BTreeMap::new();
    for kind in KINDS {
        let mut usage = PodUsage::default();
        let params = ListParams::default().labels(&selector(kind));
        for scope in scopes {
            let api: Api<DynamicObject> = if scope.is_empty() {
                Api::all_with(client.clone(), &resource)
            } else {
                Api::namespaced_with(client.clone(), scope, &resource)
            };
            for pod in api.list(&params).await? {
                let whole = |n: u128| u64::try_from(n).unwrap_or(u64::MAX);
                let memory = whole(nanos(&pod, "memory") / 1_000_000_000);
                let cpu = whole(nanos(&pod, "cpu") / 1_000_000);
                usage.pods += 1;
                usage.memory_sum = usage.memory_sum.saturating_add(memory);
                usage.memory_max = usage.memory_max.max(memory);
                usage.cpu_sum = usage.cpu_sum.saturating_add(cpu);
                usage.cpu_max = usage.cpu_max.max(cpu);
            }
        }
        out.insert(kind, usage);
    }
    Ok(out)
}

fn publish(metrics: &Metrics, usage: &BTreeMap<&'static str, PodUsage>) {
    for (kind, u) in usage {
        let of = |stat| [("kind", *kind), ("stat", stat)];
        metrics.set(name::POD_USAGE_PODS, &[("kind", kind)], u.pods);
        metrics.set(name::POD_USAGE_MEMORY, &of("sum"), u.memory_sum);
        metrics.set(name::POD_USAGE_MEMORY, &of("max"), u.memory_max);
        metrics.set(name::POD_USAGE_CPU, &of("sum"), u.cpu_sum);
        metrics.set(name::POD_USAGE_CPU, &of("max"), u.cpu_max);
    }
}

/// A replica that does not lead, or that cannot read, publishes nothing: a stale sample is not what is true now.
fn clear(metrics: &Metrics) {
    for kind in KINDS {
        metrics.clear(name::POD_USAGE_PODS, &[("kind", kind)]);
        for stat in ["sum", "max"] {
            metrics.clear(name::POD_USAGE_MEMORY, &[("kind", kind), ("stat", stat)]);
            metrics.clear(name::POD_USAGE_CPU, &[("kind", kind), ("stat", stat)]);
        }
    }
}

/// Publish the usage every `period` while this replica leads, until `stop` is true.
pub async fn watch_pod_usage(
    client: Client,
    scopes: Vec<String>,
    leader: Arc<dyn LeaderElection>,
    metrics: Arc<Metrics>,
    period: Duration,
    mut stop: watch::Receiver<bool>,
) {
    let mut changes = leader.following();
    let mut followed = true;
    loop {
        if leader.is_leader() {
            match read_pod_usage(&client, &scopes).await {
                Ok(usage) => publish(&metrics, &usage),
                Err(error) => {
                    clear(&metrics);
                    tracing::warn!("reading what the pods use failed: {error}");
                }
            }
        } else {
            clear(&metrics);
        }
        tokio::select! {
            () = tokio::time::sleep(period) => {}
            _ = stop.wait_for(|s| *s) => {
                clear(&metrics);
                return;
            }
            change = changes.next(), if followed => match change {
                Some(Leadership::Follower) => clear(&metrics),
                Some(Leadership::Leader) => {}
                // The stream is over: poll `is_leader` from here on, as a single replica does.
                None => followed = false,
            },
        }
    }
}
