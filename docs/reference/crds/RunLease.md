---
sidebarTitle: "RunLease"
---

# RunLease

One run's claim on a pod of a RunEnvironment. The agent that runs the work writes it; the operator answers in the status. The operator reads it only with `runPool.enabled`, which is off by default.

The object is `agents.vymalo.com/v1alpha1`, namespaced, kind `RunLease`, plural `runleases`. `spec` is required. The table is the whole schema, one row per field path: `[]` is an array's element, `{}` a map's value. A Kubernetes type's own fields are included, because the CRD admits them.

## `spec`

| Field | Type | Required | Default | Bounds | Description |
|---|---|---|---|---|---|
| <code>spec.environmentRef</code> | object | yes | — | rule: a RunLease keeps its environmentRef | The pool, of the same namespace. |
| <code>spec.environmentRef.name</code> | string | yes | — | minLength <code>1</code>; maxLength <code>253</code> | The `RunEnvironment`'s name. |
| <code>spec.holder</code> | object | yes | — | — | The pod that holds the lease now. Another worker that takes the run over writes itself here. |
| <code>spec.holder.name</code> | string | yes | — | minLength <code>1</code>; maxLength <code>253</code> | The pod's name. |
| <code>spec.holder.uid</code> | string | yes | — | minLength <code>1</code>; maxLength <code>64</code> | The pod's uid: a pod made again under the same name is another holder. |
| <code>spec.owner</code> | object | yes | — | rule: a RunLease keeps its owner | Whom the work is for. A pod serves one owner in its life. |
| <code>spec.owner.id</code> | string | yes | — | minLength <code>1</code>; maxLength <code>128</code> | The platform's own opaque id, never an e-mail address or a login at a code host. |
| <code>spec.owner.kind</code> | string | yes | — | one of <code>"User"</code>, <code>"Org"</code> | A person or an organization. |
| <code>spec.renewedAt</code> | string | no | — | format <code>date-time</code> | When the holder last renewed, by its own clock. The operator looks only at whether it changed. |
| <code>spec.repos</code> | array of object | no | <code>[]</code> | maxItems <code>16</code>; rule: a RunLease's repos may only grow | The repositories of the run, at most 16. The list may only grow. It is a count for the pool and grants nothing: whoever holds the credentials decides what may be cloned. |
| <code>spec.repos[].access</code> | string | yes | — | one of <code>"Read"</code>, <code>"Write"</code> | What the run does with it. |
| <code>spec.repos[].host</code> | string | yes | — | minLength <code>1</code>; maxLength <code>253</code> | The code host, `github.com`. |
| <code>spec.repos[].name</code> | string | yes | — | minLength <code>1</code>; maxLength <code>255</code> | Its name. |
| <code>spec.repos[].owner</code> | string | yes | — | minLength <code>1</code>; maxLength <code>255</code> | Its owner there. |
| <code>spec.runId</code> | string | yes | — | minLength <code>1</code>; maxLength <code>128</code>; rule: a RunLease keeps its runId | The run the work belongs to, as the agent names it. |

::: in-depth The status the operator writes

Only the operator writes `status`; an object a person applies carries none. It is here because `kubectl get -o yaml` shows it.

| Field | Type | Required | Default | Bounds | Description |
|---|---|---|---|---|---|
| <code>status.boundAt</code> | string | no | — | format <code>date-time</code> | When the lease got its pod, by the operator's clock. |
| <code>status.conditions</code> | array of object | no | <code>[]</code> | — | `Assigned` and `HolderAlive`. |
| <code>status.conditions[].lastTransitionTime</code> | string | yes | — | format <code>date-time</code> | lastTransitionTime is the last time the condition transitioned from one status to another. This should be when the underlying condition changed. If that is not known, then using the time when the API field changed is acceptable. |
| <code>status.conditions[].message</code> | string | yes | — | — | message is a human readable message indicating details about the transition. This may be an empty string. |
| <code>status.conditions[].observedGeneration</code> | integer | no | — | format <code>int64</code> | observedGeneration represents the .metadata.generation that the condition was set based upon. For instance, if .metadata.generation is currently 12, but the .status.conditions[x].observedGeneration is 9, the condition is out of date with respect to the curren… |
| <code>status.conditions[].reason</code> | string | yes | — | — | reason contains a programmatic identifier indicating the reason for the condition's last transition. Producers of specific condition types may define expected values and meanings for this field, and whether the values are considered a guaranteed API. The valu… |
| <code>status.conditions[].status</code> | string | yes | — | — | status of the condition, one of True, False, Unknown. |
| <code>status.conditions[].type</code> | string | yes | — | — | type of condition in CamelCase or in foo.example.com/CamelCase. |
| <code>status.directory</code> | string | no | — | — | The lease's own directory in the pod. The holder runs its commands there. |
| <code>status.endedAt</code> | string | no | — | format <code>date-time</code> | When the lease ended (`Expired`, `Failed` or `Denied`). The operator deletes it ten minutes later. |
| <code>status.expiresAt</code> | string | no | — | format <code>date-time</code> | When the lease expires without another renewal. |
| <code>status.phase</code> | string | no | — | one of <code>"Pending"</code>, <code>"Bound"</code>, <code>"Expired"</code>, <code>"Failed"</code>, <code>"Denied"</code> | Where a lease is in its life. |
| <code>status.podName</code> | string | no | — | — | The pod, once `Bound`. |
| <code>status.podNamespace</code> | string | no | — | — | The pod's namespace. |
| <code>status.renewal</code> | object | no | — | — | The `spec.renewedAt` the operator last saw, and when it saw it: liveness is judged by the operator's clock alone. |
| <code>status.renewal.renewedAt</code> | string | no | — | format <code>date-time</code> | The holder's `spec.renewedAt`. Absent: it had written none. |
| <code>status.renewal.seenAt</code> | string | yes | — | format <code>date-time</code> | When the operator first saw that value. |

:::

The CRD itself, with every description whole, is [`deploy/crds/agents.vymalo.com.yaml`](https://github.com/adam-gateway/adam-platform/blob/main/deploy/crds/agents.vymalo.com.yaml).
