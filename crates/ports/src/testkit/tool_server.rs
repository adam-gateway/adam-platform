//! Cases of the tool server provider suite: the rules every [`ToolServerProvider`](crate::ToolServerProvider) keeps.
//!
//! Every case names its server afresh, so the cases run in parallel against one backend.

use std::collections::BTreeMap;
use std::future::Future;

use crate::testkit::unique;
use crate::{
    Classify, ErrorClass, IpBlock, Peer, Resources, SecretRef, Selector, ToolServerError,
    ToolServerId, ToolServerPeer, ToolServerProvider, ToolServerSpec, ToolServerState,
};

/// A [`ToolServerProvider`] the suite can drive.
pub trait ToolServerProviderUnderTest: ToolServerProvider + 'static {
    /// Every pod of the current spec can serve from now on.
    fn make_ready(&self, server: &ToolServerId) -> impl Future<Output = ()> + Send;
    /// Who may call the server now. `None`: it does not run.
    fn callers(&self, server: &ToolServerId) -> impl Future<Output = Option<Vec<String>>> + Send;
    /// From now on the backend cannot be reached (until `heal`).
    fn break_backend(&self) -> impl Future<Output = ()> + Send;
    /// The backend can be reached again.
    fn heal(&self) -> impl Future<Output = ()> + Send;
}

/// A server that every provider accepts, in a namespace.
pub fn sample_server(namespace: &str) -> ToolServerSpec {
    ToolServerSpec {
        id: ToolServerId {
            namespace: namespace.to_owned(),
            name: unique("search"),
            uid: unique("uid"),
        },
        image: format!(
            "registry.example.test/tools/search@sha256:{}",
            "a".repeat(64)
        ),
        args: vec!["--http".to_owned()],
        env: BTreeMap::from([("LOG_LEVEL".to_owned(), "info".to_owned())]),
        secret_env: BTreeMap::from([("API_KEY".to_owned(), SecretRef::new("search-key", "token"))]),
        port: 8080,
        resources: Resources {
            requests: BTreeMap::from([("cpu".to_owned(), "50m".to_owned())]),
            limits: BTreeMap::from([("memory".to_owned(), "256Mi".to_owned())]),
        },
        runtime_class: None,
        replicas: 1,
        callers: vec!["chat".to_owned()],
        dns: Peer {
            namespaces: Some(Selector {
                match_labels: BTreeMap::from([(
                    "kubernetes.io/metadata.name".to_owned(),
                    "kube-system".to_owned(),
                )]),
                match_expressions: Vec::new(),
            }),
            pods: None,
            cidr: None,
        },
        egress: vec![ToolServerPeer {
            range: IpBlock {
                cidr: "0.0.0.0/0".to_owned(),
                except: vec!["10.0.0.0/8".to_owned()],
            },
            ports: vec![443],
        }],
    }
}

macro_rules! cases {
    ($($(#[$doc:meta])* $name:ident<$p:ident>($arg:ident: $ty:ty) $body:block)*) => {
        $($(#[$doc])* pub async fn $name<$p: ToolServerProviderUnderTest>($arg: $ty) $body)*
    };
}

cases! {
    /// A server starts with no pod that serves, and is ready once its pods are.
    a_server_becomes_ready<P>(p: P) {
        let server = sample_server("team");
        assert_eq!(p.ensure(&server).await.unwrap(), ToolServerState::default());
        p.make_ready(&server.id).await;
        let ready = ToolServerState { ready: 1, settled: true };
        assert_eq!(p.ensure(&server).await.unwrap(), ready);
        assert_eq!(p.ensure(&server).await.unwrap(), ready, "asking again changes nothing");
    }

    /// A new spec is not settled until its own pods serve.
    a_changed_server_is_not_settled<P>(p: P) {
        let mut server = sample_server("team");
        p.ensure(&server).await.unwrap();
        p.make_ready(&server.id).await;
        server.args.push("--verbose".to_owned());
        assert!(!p.ensure(&server).await.unwrap().settled);
        p.make_ready(&server.id).await;
        assert!(p.ensure(&server).await.unwrap().settled);
    }

    /// The callers are the ones of the last spec, and no pod is replaced for them.
    the_callers_follow_the_spec<P>(p: P) {
        let mut server = sample_server("team");
        p.ensure(&server).await.unwrap();
        p.make_ready(&server.id).await;
        assert_eq!(p.callers(&server.id).await, Some(vec!["chat".to_owned()]));
        server.callers = vec!["coder".to_owned(), "writer".to_owned()];
        assert!(p.ensure(&server).await.unwrap().settled);
        assert_eq!(p.callers(&server.id).await, Some(server.callers.clone()));
        server.callers.clear();
        p.ensure(&server).await.unwrap();
        assert_eq!(p.callers(&server.id).await, Some(Vec::new()));
    }

    /// A stopped server does not run, can be stopped again, and can come back.
    a_stopped_server_is_gone<P>(p: P) {
        let server = sample_server("team");
        p.stop(&server.id).await.unwrap();
        p.ensure(&server).await.unwrap();
        p.make_ready(&server.id).await;
        p.stop(&server.id).await.unwrap();
        assert_eq!(p.callers(&server.id).await, None);
        p.stop(&server.id).await.unwrap();
        assert_eq!(p.ensure(&server).await.unwrap(), ToolServerState::default());
    }

    /// A server made again under the same name is another one: it takes nothing and stops nothing of the first.
    another_servers_name_is_refused<P>(p: P) {
        let first = sample_server("team");
        p.ensure(&first).await.unwrap();
        let mut second = first.clone();
        second.id.uid = unique("uid");
        second.callers = vec!["stranger".to_owned()];
        let err = p.ensure(&second).await.unwrap_err();
        assert!(matches!(err, ToolServerError::NameTaken(_)), "{err:?}");
        assert_eq!(err.class(), ErrorClass::Invalid);
        p.stop(&second.id).await.unwrap();
        assert_eq!(p.callers(&first.id).await, Some(first.callers));
    }

    /// A spec no provider may run is refused before anything is made.
    an_invalid_server_is_refused<P>(p: P) {
        let breaks: [fn(&mut ToolServerSpec); 6] = [
            |s| s.id.uid.clear(),
            |s| s.image = "registry.example.test/tools/search:1".to_owned(),
            |s| s.port = 80,
            |s| s.replicas = 0,
            |s| s.resources.limits.clear(),
            |s| s.dns = Peer::default(),
        ];
        for broken in breaks {
            let mut server = sample_server("team");
            broken(&mut server);
            let err = p.ensure(&server).await.unwrap_err();
            assert!(matches!(err, ToolServerError::Invalid(_)), "{err:?}");
            assert_eq!(p.callers(&server.id).await, None);
        }
    }

    /// An outage is told as one, and passes.
    an_unreachable_backend_is_a_transient_error<P>(p: P) {
        let server = sample_server("team");
        p.ensure(&server).await.unwrap();
        p.break_backend().await;
        for err in [p.ensure(&server).await.unwrap_err(), p.stop(&server.id).await.unwrap_err()] {
            assert!(matches!(err, ToolServerError::Unavailable(_)), "{err:?}");
            assert_eq!(err.class(), ErrorClass::Transient);
        }
        p.heal().await;
        p.ensure(&server).await.unwrap();
    }
}

/// Generate one `#[tokio::test]` per case of the tool server provider suite. `$make` is a path to an `async fn() -> Option<P>`
/// where `P: ToolServerProviderUnderTest`; `None` skips the suite, unless `AAP_TEST_REQUIRE_BACKEND=1`, which fails it instead.
#[macro_export]
macro_rules! tool_server_provider_conformance {
    ($make:path) => {
        $crate::tool_server_provider_conformance!(@cases $make;
            a_server_becomes_ready, a_changed_server_is_not_settled, the_callers_follow_the_spec,
            a_stopped_server_is_gone, another_servers_name_is_refused, an_invalid_server_is_refused,
            an_unreachable_backend_is_a_transient_error,
        );
    };
    (@cases $make:path; $($case:ident),* $(,)?) => {
        $(
            #[tokio::test]
            async fn $case() {
                let Some(provider) = $make().await else {
                    $crate::testkit::skipped(&format!("{}: tool server provider not configured", stringify!($case)));
                    return;
                };
                $crate::testkit::tool_server::$case(provider).await;
            }
        )*
    };
}
