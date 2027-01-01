//! `resourceClassRef`: a shared `ResourceClass` read into the `resources` and the `runtimeClassName` of an environment (§65).

use aap_api::{AgentConfig, ResourceClass};

use super::{Origins, find};
use crate::externals::Externals;
use crate::syntax::is_dns_subdomain;
use crate::validate::ConfigIssue;

/// Copy the class the environment of `out` names into it, and say which object it came from. It runs after the environment is
/// read, so a class that an `AgentEnvironment` names is read here too. A reference that cannot be read stays, with its issue.
pub(super) fn read(
    externals: &Externals,
    out: &mut AgentConfig,
    origins: &mut Origins,
    issues: &mut Vec<ConfigIssue>,
) {
    let namespace = out.metadata.namespace.clone();
    let environment = &mut out.spec.environment;
    let Some(r) = environment.resource_class_ref.clone() else {
        return;
    };
    let at = match &origins.environment {
        Some(name) => format!("AgentEnvironment {name} spec.resourceClassRef"),
        None => "AgentConfig spec.environment.resourceClassRef".to_owned(),
    };
    let read = if environment.resources.is_some() || environment.runtime_class_name.is_some() {
        Err("resourceClassRef is exclusive with resources and runtimeClassName".to_owned())
    } else if is_dns_subdomain(&r.name) {
        find(
            &externals.resource_classes,
            "ResourceClass",
            &externals.kinds_not_installed,
            &r.name,
            namespace.as_deref(),
            |c: &ResourceClass| &c.metadata,
            "set resources inline",
        )
    } else {
        Err(format!(
            "{:?} is not the name of an object: lower-case letters, digits, `-` and `.`, at most 253 characters",
            r.name
        ))
    };
    match read {
        Ok(class) => {
            environment.resource_class_ref = None;
            environment.resources = Some(class.spec.resources.clone());
            environment
                .runtime_class_name
                .clone_from(&class.spec.runtime_class_name);
            origins.resource_class = Some(r.name);
        }
        Err(message) => issues.push(ConfigIssue { field: at, message }),
    }
}
