//! An agent's account and the run pods of its own agent alone (`runPods.ownPodsOnly`). Off by default, and then not a key of the
//! operator's file and no second policy; on, one policy with no parameter, over every watched namespace.

use anyhow::Result;

use super::cases::{Case, refused, renders};
use super::helm::Helm;
use super::{Report, cases};

const OPERATOR: &str = "aap-operator";
const POLICY: &str = "aap-operator-another-agentic-system-own-run-pods";
const GONE: &str = "ownPodsOnly:|own-run-pods";
const ON: [&str; 2] = ["runPods.enabled=true", "runPods.ownPodsOnly=true"];

const CASES: &[Case] = &[
    refused(
        "refused: ownPodsOnly without run pods",
        "runPods.ownPodsOnly needs runPods.enabled",
        &["runPods.ownPodsOnly=true"],
    ),
    refused(
        "refused: ownPodsOnly as text",
        "runPods.ownPodsOnly must be true or false",
        &["runPods.enabled=true", "string:runPods.ownPodsOnly=true"],
    ),
    renders("ownPodsOnly beside run pods renders", &ON),
];

pub fn run(helm: &Helm, report: &mut Report) -> Result<()> {
    report.check(
        "ownPodsOnly off: no key of it in the settings and no second policy, with run pods off and on",
        helm.render(&[])?.lacks(GONE) && helm.render(&["runPods.enabled=true"])?.lacks(GONE),
    );
    let r = helm.render(&ON)?;
    let policy = r.doc("ValidatingAdmissionPolicy", POLICY);
    report.check(
        "ownPodsOnly on: the operator is told, and one policy that fails closed, has no parameter, looks at making, deleting and exec, and leaves out the operator's account alone",
        r.doc("ConfigMap", OPERATOR).has(&["^      ownPodsOnly: true$"])
            && policy.has(&[
                "^  failurePolicy: Fail$",
                r#"^        operations: \["CREATE", "DELETE"\]$"#,
                r#"^        operations: \["CONNECT"\]$"#,
                r#""pods/exec""#,
                r"request\.userInfo\.username\.startsWith\('system:serviceaccount:' \+ request\.namespace \+ ':'\)",
                r"request\.userInfo\.username != 'system:serviceaccount:another-agentic-system:aap-operator'",
                r"\^\[0-9a-f\]\{12\}\$",
            ])
            && policy.lacks(&["paramKind"]),
    );
    let binding = r.doc("ValidatingAdmissionPolicyBinding", POLICY);
    report.check(
        "ownPodsOnly on: the binding denies, in the watched namespaces, whether or not an object is there to be a parameter",
        binding.has(&[r#"^  validationActions: \["Deny"\]$"#, "^            - another-agentic-system$"])
            && binding.lacks(&["paramRef"]),
    );
    cases::run(helm, report, OPERATOR, &[], CASES)
}
