//! The gauges of what the pods of agents use (`podUsage.enabled`), read from metrics-server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use aap_controller::{Metrics, PodUsage, metric, read_pod_usage, watch_pod_usage};
use aap_ports::AlwaysLeader;
use serde_json::{Value, json};
use support::Fake;
use tokio::sync::watch;

fn sample(name: &str, manager: &str, component: &str, usage: &[(&str, &str)]) -> Value {
    let containers: Vec<Value> = usage
        .iter()
        .map(|(cpu, memory)| json!({"name": "c", "usage": {"cpu": cpu, "memory": memory}}))
        .collect();
    json!({
        "apiVersion": "metrics.k8s.io/v1beta1", "kind": "PodMetrics",
        "metadata": {"name": name, "namespace": "team", "labels": {
            "app.kubernetes.io/managed-by": manager,
            "app.kubernetes.io/component": component,
        }},
        "containers": containers,
    })
}

fn cluster() -> Fake {
    let fake = Fake::new();
    // An agent with a sidecar, a second agent, a run pod, and the egress proxy, which is no agent.
    fake.put_pod_metrics(sample(
        "chat-0",
        "aap-operator",
        "agent",
        &[("2500000n", "80Mi"), ("1m", "20Mi")],
    ));
    fake.put_pod_metrics(sample(
        "kombi-0",
        "aap-operator",
        "worker",
        &[("40m", "50Mi")],
    ));
    fake.put_pod_metrics(sample(
        "chat-run-1",
        "adam-agent",
        "run",
        &[("1900m", "1536Mi")],
    ));
    fake.put_pod_metrics(sample(
        "chat-egress",
        "aap-operator",
        "egress",
        &[("1", "1Gi")],
    ));
    fake
}

const MIB: u64 = 1024 * 1024;

#[tokio::test]
async fn the_usage_is_summed_by_kind_and_names_the_largest_pod() {
    let scopes = ["team".to_owned(), "empty".to_owned()];
    let usage = read_pod_usage(&cluster().client(), &scopes).await.unwrap();
    assert_eq!(
        usage["agent"],
        PodUsage {
            pods: 2,
            memory_sum: 150 * MIB,
            memory_max: 100 * MIB,
            cpu_sum: 43,
            cpu_max: 40,
        }
    );
    assert_eq!(usage["run"].pods, 1);
    assert_eq!(usage["run"].memory_max, 1536 * MIB);
    assert_eq!(usage["run"].cpu_max, 1900);
}

#[tokio::test]
async fn the_gauges_appear_while_it_runs_and_go_when_it_stops() {
    let metrics = Arc::new(Metrics::new());
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(watch_pod_usage(
        cluster().client(),
        vec!["team".to_owned()],
        Arc::new(AlwaysLeader::default()),
        metrics.clone(),
        Duration::from_millis(20),
        stopped,
    ));
    let run = || metrics.gauge(metric::POD_USAGE_PODS, &[("kind", "run")]);
    for _ in 0..500 {
        if run().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(run(), Some(1));
    let text = metrics.render();
    assert!(
        text.contains("aap_pod_usage_memory_bytes{kind=\"agent\",stat=\"max\"} 104857600\n"),
        "{text}"
    );
    assert!(!text.contains("chat"), "no pod is named: {text}");

    stop.send(true).unwrap();
    running.await.unwrap();
    assert_eq!(run(), None);
}
