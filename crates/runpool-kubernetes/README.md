# aap-runpool-kubernetes

The Kubernetes `RunPodProvider` of [`aap-ports`](../ports/README.md): it makes, lists, marks and deletes the pods of a
`RunEnvironment`. The operator uses it when `runPool.enabled` is on, and it is off by default. Which pod to make, and who gets it, is decided by
[`aap_domain::run_pool`](../domain/docs/run-pool.md).

```rust,ignore
let provider = KubernetesRunPodProvider::new(client);
provider.prepare(&pool).await?;          // the account and the network policy
provider.create(&pool, 0).await?;        // the pod <pool>-run-0
let pods = provider.list(&pool.id).await?;
provider.assign(&pods[0].id, &lease).await?;
```

## What it makes

For the pool `p`:

| Object | What |
|---|---|
| Pod `p-run-<number>` | One container, kept running by the command of the pool. Its volume is a generic ephemeral volume, so its claim is made and deleted with the pod |
| ServiceAccount `p-run` | No rights and no token. Not made when the pool names an account |
| NetworkPolicy `p-run` | Nothing reaches a pod. A pod reaches the resolver on port 53 and nothing else, so **it has no internet yet** |

Each has an owner reference to the `RunEnvironment` and the label `app.kubernetes.io/managed-by: aap-run-pool`. An object
with the right name that lacks either is not taken, changed or listed.

A pod is closed by construction. It mounts no token and does not run as root. It drops every capability and cannot gain a
privilege. It uses the runtime's default seccomp profile, and has a user namespace of its own unless the pool turns that off.

## What is written on a pod

| Name | Holds |
|---|---|
| label `agents.vymalo.com/run-environment` | The pool |
| label `agents.vymalo.com/run-ordinal` | The pod's number |
| annotation `agents.vymalo.com/run-environment-digest` | What the pod was made from |
| annotation `agents.vymalo.com/run-lease` | The uid of the lease it serves |
| annotation `agents.vymalo.com/run-owner` | Whom it is for, as JSON. One that cannot be read still counts as an owner |
| annotation `agents.vymalo.com/run-freed-at` | When its last lease left it, in seconds since the epoch |

`assign` and `free` name the uid and the version that were listed. The API server answers 409 when the pod changed since, and
the caller gets a `Conflict`. `delete` names the uid, so it never reaches a new pod under an old name.

## What the cluster must grant

In the namespace of the pool:

- `get`, `list`, `create`, `patch` and `delete` on `pods`;
- `get`, `create` and `patch` on `serviceaccounts` and `networkpolicies`.

Nothing on Secrets.

## Tests

`tests/api.rs` runs `run_pod_provider_conformance!` against a fake API server, and checks the objects the suite cannot see.
The fake holds to the name, version and uid rules above. It validates nothing and collects no garbage. The
`shared-kinds-e2e` job runs this crate on a real cluster.
