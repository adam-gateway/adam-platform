//! The tool servers the operator runs (`toolServers`). Off by default, and then not a key of the operator's file and no right; on, the
//! images it may run and the three rules it needs.

use anyhow::Result;

use super::cases::{Case, refused};
use super::helm::Helm;
use super::{Report, cases};

const OPERATOR: &str = "aap-operator";
const GONE: &str = "toolServers:|hostedtoolservers";
const IMAGES: &str =
    r#"json:toolServers.allowedImages=["registry.example.test:5000/tools/search"]"#;
/// What the switch adds to the Role, and nothing else.
const RULES: [&str; 3] = [
    "[agents.vymalo.com] [hostedtoolservers] [get, list, watch]",
    "[agents.vymalo.com] [hostedtoolservers/status] [patch]",
    "[\"\"] [serviceaccounts] [get, create, patch]",
];

const CASES: &[Case] = &[
    refused(
        "refused: the tool servers with no image allowed",
        "toolServers.allowedImages is required",
        &["toolServers.enabled=true"],
    ),
    refused(
        "refused: an allowed image with a tag",
        "is not a repository",
        &[r#"json:toolServers.allowedImages=["registry.example.test/tools/search:1"]"#],
    ),
    refused(
        "refused: an allowed image with a star",
        "is not a repository",
        &[r#"json:toolServers.allowedImages=["registry.example.test/*"]"#],
    ),
    refused(
        "refused: toolServers.enabled as text",
        "toolServers.enabled must be true or false",
        &["string:toolServers.enabled=true", IMAGES],
    ),
    refused(
        "refused: a key toolServers does not have",
        "toolServers.images is not a setting",
        &["toolServers.images=x"],
    ),
    refused(
        "refused: the tool servers with no DNS pods",
        "toolServers.dnsPodLabels must name at least one label",
        &["json:toolServers.dnsPodLabels=null"],
    ),
];

pub fn run(helm: &Helm, report: &mut Report) -> Result<()> {
    let without = helm.render(&[])?;
    report.check(
        "the tool servers off: no key and no right of theirs, with a list of images too",
        without.lacks(GONE) && helm.render(&[IMAGES])?.lacks(GONE),
    );
    let r = helm.render(&["toolServers.enabled=true", IMAGES])?;
    let mut added = r.doc("Role", OPERATOR).rules();
    for rule in without.doc("Role", OPERATOR).rules() {
        if let Some(at) = added.iter().position(|r| *r == rule) {
            added.remove(at);
        }
    }
    report.check(
        "the tool servers on: the operator is told the images and the DNS pods, and gets the three rules it needs",
        r.doc("ConfigMap", OPERATOR).has(&[
            "^    toolServers:$",
            "^        - registry\\.example\\.test:5000/tools/search$",
            "^      dnsNamespace: \"kube-system\"$",
            "^        k8s-app: kube-dns$",
        ]) && added == RULES,
    );
    cases::run(helm, report, OPERATOR, &[], CASES)
}
