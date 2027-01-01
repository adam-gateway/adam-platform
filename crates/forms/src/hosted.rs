//! The form of a `HostedToolServer` (§32): a tool server the operator runs. Agents do not name it: a tool server form does, with
//! [`hostedServer`](crate::ToolServerForm::hosted_server).

use std::collections::BTreeMap;

use aap_api::{
    HostedToolServer, HostedToolServerSpec, NameRef, SecretEnv, ToolServerEgress, ToolServerImage,
};
use aap_ports::{Kind, SharedDraft, Stored};
use k8s_openapi::api::core::v1::ResourceRequirements;
use serde::{Deserialize, Serialize};

use crate::represent::Loaded;
use crate::resources::json;
use crate::reuse::{loaded, meta, read};
use crate::secret::SecretPick;

/// A variable of the server whose value is a key of a Secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecretEnvForm {
    /// The variable's name.
    pub name: String,
    /// The Secret key that holds the value: **a reference** to an offered key.
    pub secret: SecretPick,
}

/// The hosted tool server form (`HostedToolServer`): one container that speaks MCP over Streamable HTTP. Whether the deployment
/// runs such servers, and this image, is the operator's to say: the object's `Accepted` condition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostedToolServerForm {
    /// The object's name, `^[a-z][a-z0-9-]{0,49}$`. Fixed after the create.
    pub name: String,
    /// The image with its digest (`registry/repository@sha256:…`).
    pub image: String,
    /// The port the server listens on, 1024 to 65535.
    pub port: u16,
    /// The arguments of the image's entrypoint, at most 64.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Plain variables, at most 64. Never a secret: `secretEnv` is for those.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Variables from a Secret, at most 32, which need `platform:secrets.pick`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_env: Vec<SecretEnvForm>,
    /// CPU and memory, with a memory limit. Exactly one of `resources` and `resourceClass`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourceRequirements>,
    /// The `ResourceClass` that gives the size and the sandbox. Exactly one of `resources` and `resourceClass`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_class: Option<String>,
    /// How many pods, 1 to 5.
    #[serde(default = "one")]
    pub replicas: u8,
    /// Where the server may connect to, at most 16 ranges. Empty: nowhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub egress: Vec<ToolServerEgress>,
}

fn one() -> u8 {
    1
}

impl HostedToolServerForm {
    /// The secret keys the form names, each with its form field.
    pub fn secret_picks(&self) -> Vec<(String, &SecretPick)> {
        self.secret_env
            .iter()
            .enumerate()
            .map(|(i, e)| (format!("secretEnv[{i}].secret"), &e.secret))
            .collect()
    }

    fn spec(&self) -> HostedToolServerSpec {
        HostedToolServerSpec {
            image: ToolServerImage {
                reference: self.image.clone(),
            },
            port: self.port,
            transport: None,
            args: self.args.clone(),
            env: self.env.clone(),
            secret_env: self
                .secret_env
                .iter()
                .map(|e| SecretEnv {
                    name: e.name.clone(),
                    secret_ref: e.secret.to_ref(),
                })
                .collect(),
            resources: self.resources.clone(),
            resource_class_ref: self
                .resource_class
                .as_ref()
                .map(|name| NameRef { name: name.clone() }),
            replicas: self.replicas,
            egress: self.egress.clone(),
        }
    }

    /// The object, in `namespace`, carrying the label of the dashboard.
    pub fn to_resource(&self, namespace: &str) -> HostedToolServer {
        let mut object = HostedToolServer::new(&self.name, self.spec());
        object.metadata = meta(&self.name, namespace);
        object
    }

    /// What to give [`AgentObjects::put_shared`](aap_ports::AgentObjects::put_shared).
    pub fn draft(&self) -> SharedDraft {
        SharedDraft {
            name: self.name.clone(),
            spec: json(&self.spec()),
        }
    }

    /// Read a stored `HostedToolServer` as a form, or say why not.
    pub fn load(object: &Stored) -> Loaded<Self> {
        let spec: HostedToolServerSpec = match read(Kind::HostedToolServer, object) {
            Ok(spec) => spec,
            Err(reasons) => return Loaded::yaml_only(object.owner(), reasons),
        };
        let form = Self {
            name: object.name.clone(),
            image: spec.image.reference.clone(),
            port: spec.port,
            args: spec.args.clone(),
            env: spec.env.clone(),
            secret_env: spec
                .secret_env
                .iter()
                .map(|e| SecretEnvForm {
                    name: e.name.clone(),
                    secret: SecretPick::from_ref(&e.secret_ref),
                })
                .collect(),
            resources: spec.resources.clone(),
            resource_class: spec.resource_class_ref.as_ref().map(|r| r.name.clone()),
            replicas: spec.replicas,
            egress: spec.egress.clone(),
        };
        loaded(Kind::HostedToolServer, object, &spec, form, |f| {
            json(&f.spec())
        })
    }
}
