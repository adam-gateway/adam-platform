//! The pools of ready run pods (`runPool`). Off by default, and then not a key of the operator's file, no right and no policy; on, the
//! rights on the two kinds and on the pods, and the policy that lets a pod write its own leases alone.

use anyhow::Result;

use super::cases::{Case, refused};
use super::helm::Helm;
use super::{Report, cases};

const OPERATOR: &str = "aap-operator";
const POLICY: &str = "aap-operator-another-agentic-system-run-leases";
const GONE: &str = "runPool:|runenvironments|run-leases";
const ON: [&str; 2] = ["runPods.enabled=true", "runPool.enabled=true"];
/// What the switch adds to the Role, and nothing else.
const RULES: [&str; 4] = [
    "[agents.vymalo.com] [runenvironments] [get, list, watch, patch]",
    "[agents.vymalo.com] [runleases] [get, list, watch, patch, delete]",
    "[agents.vymalo.com] [runenvironments/status, runleases/status] [patch]",
    "[\"\"] [pods] [get, create, patch]",
];

const CASES: &[Case] = &[
    refused(
        "refused: the run pools without run pods",
        "runPool.enabled needs runPods.enabled",
        &["runPool.enabled=true"],
    ),
    refused(
        "refused: runPool.enabled as text",
        "runPool.enabled must be true or false",
        &["runPods.enabled=true", "string:runPool.enabled=true"],
    ),
    refused(
        "refused: a key runPool does not have",
        "runPool.minWarm is not a setting",
        &["runPool.minWarm=1"],
    ),
];

pub fn run(helm: &Helm, report: &mut Report) -> Result<()> {
    let without = helm.render(&["runPods.enabled=true"])?;
    report.check(
        "the run pools off: no key, no right and no policy of theirs, with run pods off and on",
        helm.render(&[])?.lacks(GONE) && without.lacks(GONE),
    );
    let r = helm.render(&ON)?;
    let mut added = r.doc("Role", OPERATOR).rules();
    for rule in without.doc("Role", OPERATOR).rules() {
        if let Some(at) = added.iter().position(|r| *r == rule) {
            added.remove(at);
        }
    }
    report.check(
        "the run pools on: the operator is told, and gets the four rules it needs",
        r.doc("ConfigMap", OPERATOR)
            .has(&["^    runPool:$", "^      enabled: true$"])
            && added == RULES,
    );
    let policy = r.doc("ValidatingAdmissionPolicy", POLICY);
    report.check(
        "the run pools on: one policy that fails closed compares the holder with the pod of the token, and leaves out the operator",
        policy.has(&[
            "^  failurePolicy: Fail$",
            r#"^        operations: \["CREATE", "UPDATE", "DELETE"\]$"#,
            r#"^        resources: \["runleases"\]$"#,
            r"request\.userInfo\.username != 'system:serviceaccount:another-agentic-system:aap-operator'",
            r"authentication\.kubernetes\.io/pod-uid",
            r"l\.spec\.holder\.uid == variables\.uids\[0\]",
        ]),
    );
    report.check(
        "the run pools on: the binding denies, in the watched namespaces",
        r.doc("ValidatingAdmissionPolicyBinding", POLICY).has(&[
            r#"^  validationActions: \["Deny"\]$"#,
            "^            - another-agentic-system$",
        ]),
    );
    cases::run(helm, report, OPERATOR, &[], CASES)
}
