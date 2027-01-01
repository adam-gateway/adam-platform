---
sidebarTitle: "HostedToolServer"
---

# HostedToolServer

A tool server the operator runs in the cluster. A ToolProvider points at it with spec.mcp.serverRef, and agents name that ToolProvider. Off unless the deployment sets toolServers.enabled.

The object is `agents.vymalo.com/v1alpha1`, namespaced, kind `HostedToolServer`, plural `hostedtoolservers`. `spec` is required. The table is the whole schema, one row per field path: `[]` is an array's element, `{}` a map's value. A Kubernetes type's own fields are included, because the CRD admits them.

## `spec`

| Field | Type | Required | Default | Bounds | Description |
|---|---|---|---|---|---|
| <code>spec.args</code> | array of string | no | — | maxItems <code>64</code> | The arguments of the image's entrypoint, at most 64. |
| <code>spec.egress</code> | array of object | no | — | maxItems <code>16</code> | Where the server may connect to, at most 16. Empty: it resolves names and reaches nothing. A network policy knows addresses, not host names. |
| <code>spec.egress[].cidr</code> | string | yes | — | maxLength <code>18</code>; rule: egress[].cidr is an IPv4 range, such as 203.0.113.0/24 | An IPv4 range (`203.0.113.0/24`). The private ranges inside a wider one are left out of it, so `0.0.0.0/0` is the internet and not the cluster. To reach a private address, name a range that is itself private. |
| <code>spec.egress[].ports</code> | array of integer | yes | — | minItems <code>1</code>; maxItems <code>8</code> | The TCP ports, 1 to 8 of them. |
| <code>spec.env</code> | map of string | no | — | maxProperties <code>64</code> | Plain variables, at most 64. Never a secret: use `secretEnv`. |
| <code>spec.image</code> | object | yes | — | — | What runs. |
| <code>spec.image.ref</code> | string | yes | — | maxLength <code>512</code>; rule: image.ref ends with the digest of the image: @sha256: and 64 hexadecimal digits | The image with its digest (`registry/repository@sha256:…`). The deployment must allow the repository. |
| <code>spec.port</code> | integer | yes | — | format <code>uint16</code>; minimum <code>1024</code>; maximum <code>65535</code> | The port the server listens on, 1024 to 65535: it does not run as root. |
| <code>spec.replicas</code> | integer | no | <code>1</code> | format <code>uint8</code>; minimum <code>1</code>; maximum <code>5</code> | How many pods, 1 to 5. Two or more only for a server that keeps nothing in memory between calls. |
| <code>spec.resourceClassRef</code> | object | no | — | — | The `ResourceClass` of this namespace that gives the size and the sandbox. |
| <code>spec.resourceClassRef.name</code> | string | yes | — | minLength <code>1</code> | Name of the referenced object. |
| <code>spec.resources</code> | object | no | — | — | CPU and memory of the container. Exclusive with `resourceClassRef`; one of the two gives a memory limit. |
| <code>spec.resources.claims</code> | array of object | no | — | — | Claims lists the names of resources, defined in spec.resourceClaims, that are used by this container. This is an alpha field and requires enabling the DynamicResourceAllocation feature gate. This field is immutable. It can only be set for containers. |
| <code>spec.resources.claims[].name</code> | string | yes | — | — | Name must match the name of one entry in pod.spec.resourceClaims of the Pod where this field is used. It makes that resource available inside a container. |
| <code>spec.resources.claims[].request</code> | string | no | — | — | Request is the name chosen for a request in the referenced claim. If empty, everything from the claim is made available, otherwise only the result of this request. |
| <code>spec.resources.limits</code> | map of — | no | — | — | Limits describes the maximum amount of compute resources allowed. More info: https://kubernetes.io/docs/concepts/configuration/manage-resources-containers/ |
| <code>spec.resources.requests</code> | map of — | no | — | — | Requests describes the minimum amount of compute resources required. If Requests is omitted for a container, it defaults to Limits if that is explicitly specified, otherwise to an implementation-defined value. Requests cannot exceed Limits. More info: https:/… |
| <code>spec.secretEnv</code> | array of object | no | — | maxItems <code>32</code> | Variables whose value is a key of a Secret of this namespace, at most 32. The operator copies the reference and never reads the value (AD-024). A name is in one of `env` and `secretEnv`, once. |
| <code>spec.secretEnv[].name</code> | string | yes | — | minLength <code>1</code> | The variable's name. |
| <code>spec.secretEnv[].secretRef</code> | object | yes | — | — | The Secret key that holds the value. |
| <code>spec.secretEnv[].secretRef.key</code> | string | yes | — | minLength <code>1</code> | Key inside the Secret. |
| <code>spec.secretEnv[].secretRef.name</code> | string | yes | — | minLength <code>1</code> | Name of the Secret. |
| <code>spec.transport</code> | string | no | — | one of <code>"streamable-http"</code> | The transports a provider's MCP server is reached over. A closed enum: a stdio server is a process the agent starts, not a provider. |

::: in-depth The status the operator writes

Only the operator writes `status`; an object a person applies carries none. It is here because `kubectl get -o yaml` shows it.

| Field | Type | Required | Default | Bounds | Description |
|---|---|---|---|---|---|
| <code>status.conditions</code> | array of object | no | <code>[]</code> | — | `Accepted` (the deployment runs it) and `Ready` (every pod can serve). The reasons are in [`tool_server_reason`]. |
| <code>status.conditions[].lastTransitionTime</code> | string | yes | — | format <code>date-time</code> | lastTransitionTime is the last time the condition transitioned from one status to another. This should be when the underlying condition changed. If that is not known, then using the time when the API field changed is acceptable. |
| <code>status.conditions[].message</code> | string | yes | — | — | message is a human readable message indicating details about the transition. This may be an empty string. |
| <code>status.conditions[].observedGeneration</code> | integer | no | — | format <code>int64</code> | observedGeneration represents the .metadata.generation that the condition was set based upon. For instance, if .metadata.generation is currently 12, but the .status.conditions[x].observedGeneration is 9, the condition is out of date with respect to the curren… |
| <code>status.conditions[].reason</code> | string | yes | — | — | reason contains a programmatic identifier indicating the reason for the condition's last transition. Producers of specific condition types may define expected values and meanings for this field, and whether the values are considered a guaranteed API. The valu… |
| <code>status.conditions[].status</code> | string | yes | — | — | status of the condition, one of True, False, Unknown. |
| <code>status.conditions[].type</code> | string | yes | — | — | type of condition in CamelCase or in foo.example.com/CamelCase. |
| <code>status.observedGeneration</code> | integer | no | — | format <code>int64</code> | The `metadata.generation` the controller last judged. |
| <code>status.readyReplicas</code> | integer | no | <code>0</code> | format <code>uint32</code>; minimum <code>0</code> | The pods that can serve now. |
| <code>status.usedBy</code> | array of string | no | <code>[]</code> | — | The `AgentService`s whose config reaches the server through a `ToolProvider`, sorted, at most 64. Only the pods of these agents and of those counted in `usedByMore` may call it. |
| <code>status.usedByMore</code> | integer | no | — | format <code>int32</code> | How many agents are not in `usedBy` (absent when there are at most 64). |

:::

The CRD itself, with every description whole, is [`deploy/crds/agents.vymalo.com.yaml`](https://github.com/adam-gateway/adam-platform/blob/main/deploy/crds/agents.vymalo.com.yaml).
