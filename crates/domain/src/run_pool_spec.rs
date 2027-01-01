//! What a pool's pods are made from: its `RunEnvironment` and the deployment's settings (§59b, AD-029, AD-031).
//!
//! The deployment decides what a pod may use, and the `RunEnvironment` chooses inside it. An environment picks a size class by
//! name, an image the deployment allows, and nodes among those the deployment allows.

use std::collections::BTreeMap;

use aap_api::RunEnvironmentSpec;
use aap_ports::{
    FsGroupChangePolicy, Peer, Placement, Resources, RunPodTemplate, RunPoolId, RunPoolSpec,
    Security, Selector,
};
use serde_json::json;

use crate::contract::run_pods as rp;
use crate::digest::digest_json;
use crate::run_pods::RunPodSettings;

/// What a provider is asked to make for a pool.
///
/// # Errors
///
/// Everything the `RunEnvironment` asks for that the deployment does not offer, each as a sentence that names the field.
pub fn pool_spec(
    id: RunPoolId,
    env: &RunEnvironmentSpec,
    settings: &RunPodSettings,
) -> Result<RunPoolSpec, Vec<String>> {
    let mut problems = Vec::new();

    let class = settings.classes.get(&env.size_class);
    if class.is_none() {
        problems.push(format!(
            "sizeClass: the deployment has no class {:?}; it has {}",
            env.size_class,
            settings.class_names().join(", ")
        ));
    }
    let image = match &env.image {
        None => settings.image.reference(),
        Some(image) => {
            if !is_allowed(&image.reference, settings) {
                problems.push(format!(
                    "image.ref: the deployment does not allow {:?} for run pods",
                    image.reference
                ));
            }
            image.reference.clone()
        }
    };
    let mut node_selector = settings.node_selector.clone();
    for (key, value) in &env.scheduling.node_selector {
        let fixed = settings.node_selector.get(key).is_some_and(|v| v != value)
            || settings.node_type.label_key == *key;
        if fixed {
            problems.push(format!(
                "scheduling.nodeSelector: the deployment decides {key:?}"
            ));
        }
        node_selector.insert(key.clone(), value.clone());
    }
    let mut tolerations = settings.tolerations.clone();
    for toleration in &env.scheduling.tolerations {
        // A toleration always serialises: it is strings and a number.
        let toleration = serde_json::to_value(toleration).unwrap_or_default();
        if !tolerations.contains(&toleration) {
            tolerations.push(toleration);
        }
    }
    let node_affinity = settings.node_affinity_for_template().unwrap_or_else(|why| {
        problems.push(why);
        None
    });
    let Some(class) = class.filter(|_| problems.is_empty()) else {
        return Err(problems);
    };

    let mut variables = BTreeMap::from([(
        "CARGO_BUILD_JOBS".to_owned(),
        settings.cargo_build_jobs.to_string(),
    )]);
    variables.extend(settings.extra_env.clone());
    let template = RunPodTemplate {
        image,
        pull_policy: settings.image.pull_policy.clone(),
        container: settings.container.clone(),
        command: rp::RUN_COMMAND.iter().map(|&w| w.to_owned()).collect(),
        env: variables,
        resources: Resources {
            requests: class.requests.clone(),
            limits: class.limits.clone(),
        },
        mount_path: env.storage.mount_path.clone(),
        volume_size: env.storage.pod_volume.size.clone(),
        storage_class: env.storage.pod_volume.storage_class_name.clone(),
        security: Security {
            run_as_user: env.security_context.run_as_user,
            run_as_group: env.security_context.run_as_group,
            fs_group: env.security_context.fs_group,
            fs_group_change_policy: Some(FsGroupChangePolicy::OnRootMismatch),
        },
        user_namespace: env.isolation.user_namespace,
        priority_class: settings.priority_class.clone(),
        runtime_class: class
            .runtime_class_name()
            .or_else(|| settings.runtime_class_name())
            .map(str::to_owned),
        placement: Placement {
            node_selector,
            tolerations,
            node_affinity,
        },
        service_account: env.service_account_name.clone(),
    };
    let spec = RunPoolSpec {
        id,
        digest: digest_json(&json!(template)),
        template,
        dns: resolver(settings),
    };
    match spec.check() {
        Ok(()) => Ok(spec),
        Err(why) => Err(vec![why.to_string()]),
    }
}

/// The deployment's image, one it lists, or one under a prefix it lists for the images of repositories.
fn is_allowed(image: &str, settings: &RunPodSettings) -> bool {
    image == settings.image.reference()
        || settings.extra_allowed_images.iter().any(|i| i == image)
        || settings
            .repository_images
            .allowed_prefixes
            .iter()
            .any(|p| image.starts_with(p.trim()))
}

fn resolver(settings: &RunPodSettings) -> Peer {
    let net = &settings.network_policy;
    dns_peer(&net.dns_namespace, &net.dns_pod_labels)
}

/// The pods that answer names: those with these labels, in that namespace.
pub(crate) fn dns_peer(namespace: &str, pod_labels: &BTreeMap<String, String>) -> Peer {
    let labels = |match_labels| {
        Some(Selector {
            match_labels,
            match_expressions: Vec::new(),
        })
    };
    Peer {
        namespaces: labels(BTreeMap::from([(
            "kubernetes.io/metadata.name".to_owned(),
            namespace.to_owned(),
        )])),
        pods: labels(pod_labels.clone()),
        cidr: None,
    }
}
