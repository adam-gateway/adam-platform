# aap-toolserver-kubernetes

The Kubernetes `ToolServerProvider` of [`aap-ports`](../ports/README.md): it runs a `HostedToolServer`. The operator uses it when
`toolServers.enabled` is on, and it is off by default. Which images may run is decided by `aap_domain::tool_server_spec`.

```rust,ignore
let provider = KubernetesToolServerProvider::new(client);
let state = provider.ensure(&server).await?; // makes or repairs the four objects
provider.stop(&server.id).await?;            // deletes the Deployment
```

## What it makes

For the server `s`, four objects named `s-tools`:

| Object | What |
|---|---|
| NetworkPolicy | The pods of the callers reach the server's port. The server reaches the resolver on port 53 and its `egress` |
| ServiceAccount | No rights and no token |
| Service | Port 80 to the container's port, so the address follows from the name |
| Deployment | One container with a read-only root, a plain user, no capability, and an empty `/tmp` of at most 256 MiB |

The policy comes first, so no pod runs without it. With no caller, nobody reaches the server.

Each object has an owner reference to the `HostedToolServer` and the label `app.kubernetes.io/managed-by: aap-tool-server`. An
object with the right name that lacks either is not taken, changed or deleted.

## What the cluster must grant

In the namespace of the server:

- `get`, `create` and `patch` on `networkpolicies`, `serviceaccounts` and `services`;
- `get`, `create`, `patch` and `delete` on `deployments`.

Nothing on Secrets: a variable from a Secret is a reference, which the kubelet reads.

## Tests

`tests/api.rs` runs `tool_server_provider_conformance!` against a fake API server, and checks the objects the suite cannot see.
The fake validates nothing and collects no garbage.
