# Run a tool server

A `HostedToolServer` runs a tool server (MCP) in the cluster, from an image that the deployment allows. Only the agents that use it can
reach it.

## Before you start

The operator chart must [allow the image](../../../deploy/operator/docs/tool-servers.md). The server must speak MCP over HTTP on one port.

## Write the server

```yaml
apiVersion: agents.vymalo.com/v1alpha1
kind: HostedToolServer
metadata:
  name: search
spec:
  image:
    ref: registry.example.com/tools/search@sha256:<digest>
  port: 8080
  resources:
    limits:
      memory: 256Mi
```

The image is named by its digest. In place of `resources`, `resourceClassRef` names a [shared size](share-a-size.md).

The container runs as a plain user with a read-only disk. It can write to `/tmp` alone.

## Give it a key and a way out

```yaml
spec:
  secretEnv:
    - name: SEARCH_API_KEY
      secretRef:
        name: search
        key: SEARCH_API_KEY
  egress:
    - cidr: 203.0.113.0/24
      ports: [443]
```

With no `egress`, the server reaches nothing but the cluster's DNS. A wide range such as `0.0.0.0/0` leaves out the private networks. To
reach one of those, name it by itself.

After you change a Secret, restart the Deployment `search-tools`. The operator does not read Secrets, so it cannot see the change.

## Give it to an agent

Name the server in a `ToolProvider` of the same namespace, in place of `mcp.url`:

```yaml
apiVersion: agents.vymalo.com/v1alpha1
kind: ToolProvider
metadata:
  name: search
spec:
  title: Search
  mcp:
    serverRef:
      name: search
      path: /mcp
```

Then name the provider in the `AgentConfig`:

```yaml
spec:
  tools:
    allowInsecureHttp: true
    mcpServers:
      search:
        providerRef:
          name: search
```

`allowInsecureHttp` is needed because the address is plain HTTP inside the cluster. A full example is
[`examples/hosted-tool-server.yaml`](../../../examples/hosted-tool-server.yaml).

## Check it

```sh
kubectl get hostedtoolserver search -o yaml
```

| Condition | When it is false |
|---|---|
| `Accepted` | The message says what to change. An image that is not allowed stops the server. Any other mistake leaves the last good version running |
| `Ready` | No replica answers on its port yet. Look at the Deployment `search-tools` |

`status.usedBy` lists the agents that may reach the server.

## Know the limits

- [The Platform API](manage-shared-objects.md) serves the kind at `/v1/hosted-tool-servers`. A write needs `platform:hostedtoolservers.write`. It accepts a server whose image the deployment does not allow: the `Accepted` condition says so.
- One agent's calls are not told apart from another's. Give a server that holds one person's data to that person's agent alone.

The [`HostedToolServer` reference](../../reference/crds/HostedToolServer.md) lists every field.
