//! What a `HostedToolServer` runs as: its object, its size and the deployment's settings.
//!
//! The deployment decides which images and sandboxes may run, and the object chooses among them. Whoever may write the object may
//! start a program in the cluster, so nothing is allowed until the deployment lists it.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use aap_api::{HostedToolServer, ResourceClass, ToolServerEgress};
use aap_ports::{
    IpBlock, Peer, Resources, SecretRef, ToolServerId, ToolServerPeer, ToolServerSpec,
};

use crate::run_pool_spec::dns_peer;
use crate::validate::validate_tool_server;

/// The ranges a wider egress range leaves out: the private networks, the carrier's shared one, this host and the link's own
/// addresses, where a cloud answers with its credentials.
const PRIVATE: [(Ipv4Addr, u8); 6] = [
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
];

/// What the deployment allows of the tool servers it runs (the operator's file key `toolServers`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolServerSettings {
    /// The repositories an image may come from, without a tag or a digest. Empty: no server runs.
    pub allowed_images: BTreeSet<String>,
    /// The namespace of the pods that answer names.
    pub dns_namespace: String,
    /// Their labels.
    pub dns_pod_labels: BTreeMap<String, String>,
    /// The sandbox of a server whose size names none.
    pub runtime_class: Option<String>,
    /// The sandboxes a size may name.
    pub allowed_runtime_classes: BTreeSet<String>,
}

impl ToolServerSettings {
    /// Settings that allow these repositories, and resolve names as most clusters do.
    pub fn allowing(repositories: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            allowed_images: repositories.into_iter().map(Into::into).collect(),
            dns_namespace: "kube-system".to_owned(),
            dns_pod_labels: BTreeMap::from([("k8s-app".to_owned(), "kube-dns".to_owned())]),
            runtime_class: None,
            allowed_runtime_classes: BTreeSet::new(),
        }
    }

    /// What is wrong with the settings, each as a sentence that names the key.
    pub fn problems(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .allowed_images
            .iter()
            .filter(|i| repository(i) != i.as_str() || !is_repository(i))
            .map(|i| {
                format!("allowedImages: {i:?} is not a repository: give registry/path, with no tag, digest or `*`")
            })
            .collect();
        if !crate::syntax::is_dns_label(&self.dns_namespace) {
            out.push(format!(
                "dnsNamespace: {:?} is not a namespace name",
                self.dns_namespace
            ));
        }
        if self.dns_pod_labels.is_empty() {
            out.push("dnsPodLabels: at least one label (the DNS pods)".to_owned());
        }
        out
    }
}

/// Why a server is not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolServerRefusal {
    /// The object breaks a rule. Each is a sentence that names the field.
    Invalid(Vec<String>),
    /// The deployment does not allow the image.
    ImageNotAllowed(String),
    /// The deployment does not allow the sandbox.
    RuntimeClassNotAllowed(String),
}

impl std::fmt::Display for ToolServerRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(problems) => f.write_str(&problems.join("; ")),
            Self::ImageNotAllowed(repository) => write!(
                f,
                "the deployment does not allow images of {repository} (toolServers.allowedImages)"
            ),
            Self::RuntimeClassNotAllowed(class) => write!(
                f,
                "the deployment does not allow the RuntimeClass {class} (agent.allowedRuntimeClasses)"
            ),
        }
    }
}

/// What a provider is asked to run for `server`, with the size `class` when the object names one.
///
/// # Errors
///
/// Why the server is refused. What the deployment forbids comes before what is merely wrong.
pub fn tool_server_spec(
    server: &HostedToolServer,
    class: Option<&ResourceClass>,
    callers: Vec<String>,
    settings: &ToolServerSettings,
) -> Result<ToolServerSpec, ToolServerRefusal> {
    let spec = &server.spec;
    let image = &spec.image.reference;
    if !settings.allowed_images.contains(repository(image)) {
        return Err(ToolServerRefusal::ImageNotAllowed(
            repository(image).to_owned(),
        ));
    }
    let runtime_class = match class.and_then(|c| c.spec.runtime_class_name.as_ref()) {
        Some(name) if !settings.allowed_runtime_classes.contains(name) => {
            return Err(ToolServerRefusal::RuntimeClassNotAllowed(name.clone()));
        }
        Some(name) => Some(name.clone()),
        None => settings.runtime_class.clone(),
    };
    let mut problems: Vec<String> = validate_tool_server(server)
        .err()
        .into_iter()
        .flatten()
        .map(|i| format!("{}: {}", i.field, i.message))
        .collect();
    let egress: Vec<ToolServerPeer> = spec.egress.iter().filter_map(peer).collect();
    let size = class.map_or(spec.resources.as_ref(), |c| Some(&c.spec.resources));
    let amounts = |of: Option<&BTreeMap<String, _>>| -> BTreeMap<String, String> {
        of.into_iter()
            .flatten()
            .map(
                |(k, q): (
                    &String,
                    &k8s_openapi::apimachinery::pkg::api::resource::Quantity,
                )| { (k.clone(), q.0.clone()) },
            )
            .collect()
    };
    let resources = Resources {
        requests: amounts(size.and_then(|r| r.requests.as_ref())),
        limits: amounts(size.and_then(|r| r.limits.as_ref())),
    };
    if !resources.limits.contains_key("memory") {
        problems.push(
            "spec.resources.limits.memory: a tool server has a memory limit, its own or that of its ResourceClass"
                .to_owned(),
        );
    }
    if !problems.is_empty() {
        return Err(ToolServerRefusal::Invalid(problems));
    }
    let meta = &server.metadata;
    let out = ToolServerSpec {
        id: ToolServerId {
            namespace: meta.namespace.clone().unwrap_or_default(),
            name: meta.name.clone().unwrap_or_default(),
            uid: meta.uid.clone().unwrap_or_default(),
        },
        image: image.clone(),
        args: spec.args.clone(),
        env: spec.env.clone(),
        secret_env: spec
            .secret_env
            .iter()
            .map(|e| {
                let r = &e.secret_ref;
                (e.name.clone(), SecretRef::new(&r.name, &r.key))
            })
            .collect(),
        port: spec.port,
        resources,
        runtime_class,
        replicas: u32::from(spec.replicas),
        callers,
        dns: dns(settings),
        egress,
    };
    out.check()
        .map_err(|e| ToolServerRefusal::Invalid(vec![e.to_string()]))?;
    Ok(out)
}

fn dns(settings: &ToolServerSettings) -> Peer {
    dns_peer(&settings.dns_namespace, &settings.dns_pod_labels)
}

/// The image without its tag and its digest.
fn repository(image: &str) -> &str {
    let named = image.split_once('@').map_or(image, |(named, _)| named);
    match named.rsplit_once(':') {
        // A colon before the last `/` is the registry's port.
        Some((repository, tag)) if !tag.contains('/') => repository,
        _ => named,
    }
}

/// `registry/path`, in lower case, as images are named.
fn is_repository(s: &str) -> bool {
    s.contains('/')
        && s.split('/').all(|part| {
            !part.is_empty()
                && part.bytes().all(|b| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || matches!(b, b'.' | b'-' | b'_' | b':')
                })
        })
}

/// The range and its ports, without the private ranges inside a wider one. `None`: it is no range.
pub(crate) fn peer(egress: &ToolServerEgress) -> Option<ToolServerPeer> {
    let (address, bits) = egress.cidr.split_once('/')?;
    let (address, bits): (Ipv4Addr, u8) = (address.parse().ok()?, bits.parse().ok()?);
    if bits > 32 || first_of(address, bits) != address {
        return None;
    }
    Some(ToolServerPeer {
        range: IpBlock {
            cidr: format!("{address}/{bits}"),
            except: PRIVATE
                .iter()
                .filter(|(private, size)| bits < *size && first_of(*private, bits) == address)
                .map(|(private, size)| format!("{private}/{size}"))
                .collect(),
        },
        ports: egress.ports.clone(),
    })
}

/// The first address of the range of `bits` that holds `address`.
fn first_of(address: Ipv4Addr, bits: u8) -> Ipv4Addr {
    let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
    Ipv4Addr::from(u32::from(address) & mask)
}
