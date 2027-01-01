//! `ResourceClass`: its judgement, its users and its pass.

use std::sync::Arc;

use aap_api::{AgentService, ResourceClass, SharedStatus};
use aap_domain::{ConfigIssue, validate_resource_class};
use aap_tool_probe::ProbeOutcome;

use super::{Shared, SharedContext};
use crate::watches::users_of_resource_class;

impl Shared for ResourceClass {
    const CONTROLLER: &'static str = "resourceclass";
    const NAMED_BY_ENVIRONMENTS: bool = true;
    fn judge(&self) -> Result<(), Vec<ConfigIssue>> {
        validate_resource_class(self)
    }
    fn users(&self, ctx: &SharedContext) -> Vec<Arc<AgentService>> {
        users_of_resource_class(&ctx.services, &ctx.configs, ctx.environments.as_ref(), self)
    }
    fn current(&self) -> Option<&SharedStatus> {
        self.status.as_ref()
    }
    async fn probe(&self, _ctx: &SharedContext, _accepted: bool) -> Option<ProbeOutcome> {
        None
    }
}
