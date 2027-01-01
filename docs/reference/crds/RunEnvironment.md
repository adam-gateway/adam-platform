---
sidebarTitle: "RunEnvironment"
---

# RunEnvironment

A pool of pods where an agent's work runs, kept ready and limited by the operator. An agent asks for a pod with a RunLease. The operator reads it only with `runPool.enabled`, which is off by default.

The object is `agents.vymalo.com/v1alpha1`, namespaced, kind `RunEnvironment`, plural `runenvironments`. `spec` is required. The table is the whole schema, one row per field path: `[]` is an array's element, `{}` a map's value. A Kubernetes type's own fields are included, because the CRD admits them.

## `spec`

| Field | Type | Required | Default | Bounds | Description |
|---|---|---|---|---|---|
| <code>spec.containers</code> | object | no | <code>{"mode":"None"}</code> | — | Whether a pod offers a container daemon. |
| <code>spec.containers.mode</code> | string | no | <code>"None"</code> | one of <code>"None"</code> | `None`, the only mode served. |
| <code>spec.image</code> | object | no | — | — | The image of the run container. Absent: the operator's default workspace image. |
| <code>spec.image.ref</code> | string | yes | — | minLength <code>1</code> | The reference: a tag, or a tag and a digest. |
| <code>spec.isolation</code> | object | no | <code>{"mode":"PodPerLease","userNamespace":true}</code> | — | What keeps one lease from another. |
| <code>spec.isolation.mode</code> | string | no | <code>"PodPerLease"</code> | one of <code>"PodPerLease"</code> | `PodPerLease`, the only mode served. |
| <code>spec.isolation.userNamespace</code> | boolean | no | <code>true</code> | — | The pod has a user namespace of its own (`hostUsers: false`, AD-048). Turn it off only on a cluster that lacks them. |
| <code>spec.lease</code> | object | no | <code>{"maxDurationSeconds":28800,"maxRepos":8,"renewSeconds":60,"ttlSeconds":180}</code> | rule: lease.ttlSeconds is at least twice lease.renewSeconds; rule: lease.maxDurationSeconds is at least lease.ttlSeconds | How long a lease lives, and what it may hold. |
| <code>spec.lease.maxDurationSeconds</code> | integer | no | <code>28800</code> | format <code>uint32</code>; minimum <code>30</code>; maximum <code>604800</code> | The most seconds a lease holds a pod, renewed or not, up to 7 days. |
| <code>spec.lease.maxRepos</code> | integer | no | <code>8</code> | format <code>uint32</code>; minimum <code>1</code>; maximum <code>16</code> | The most repositories of one lease, 1 to 16. |
| <code>spec.lease.renewSeconds</code> | integer | no | <code>60</code> | format <code>uint32</code>; minimum <code>10</code>; maximum <code>1800</code> | How often the holder renews, in seconds: a hint to the holder. |
| <code>spec.lease.ttlSeconds</code> | integer | no | <code>180</code> | format <code>uint32</code>; minimum <code>30</code>; maximum <code>3600</code> | Seconds without a renewal after which a lease expires, 30 to 3600. |
| <code>spec.pool</code> | object | yes | — | rule: pool.minWarm is at most pool.maxPods | How many pods there are, and how long a free one stays. |
| <code>spec.pool.idleTTLSeconds</code> | integer | no | <code>900</code> | format <code>uint32</code>; minimum <code>60</code>; maximum <code>86400</code> | Seconds a free pod stays, 60 to 86400. The pods of `minWarm` stay longer. |
| <code>spec.pool.maxPods</code> | integer | yes | — | format <code>uint32</code>; minimum <code>1</code>; maximum <code>64</code> | The most pods at once, 1 to 64, whatever their state. |
| <code>spec.pool.minWarm</code> | integer | no | <code>0</code> | format <code>uint32</code>; minimum <code>0</code>; maximum <code>64</code> | Pods kept ready that no owner has used yet, 0 to 64. A pod that has served an owner is that owner's and does not count: it would not make another person's first lease any faster. |
| <code>spec.requesters</code> | array of object | yes | — | maxItems <code>16</code>; rule: requesters names at least one ServiceAccount: nobody else may lease | Who may lease a pod, 1 to 16. A pool that names nobody would serve nobody, so an empty list is refused. |
| <code>spec.requesters[].serviceAccount</code> | string | yes | — | minLength <code>1</code>; maxLength <code>253</code> | A ServiceAccount of the same namespace. |
| <code>spec.scheduling</code> | object | no | <code>{}</code> | — | Which nodes the pods may go to, beside what the size class and the deployment say. |
| <code>spec.scheduling.nodeSelector</code> | map of string | no | — | maxProperties <code>16</code> | Labels a node must have, at most 16. |
| <code>spec.scheduling.tolerations</code> | array of object | no | — | maxItems <code>16</code> | Taints the pods accept, at most 16. |
| <code>spec.scheduling.tolerations[].effect</code> | string | no | — | — | Effect indicates the taint effect to match. Empty means match all taint effects. When specified, allowed values are NoSchedule, PreferNoSchedule and NoExecute. |
| <code>spec.scheduling.tolerations[].key</code> | string | no | — | — | Key is the taint key that the toleration applies to. Empty means match all taint keys. If the key is empty, operator must be Exists; this combination means to match all values and all keys. |
| <code>spec.scheduling.tolerations[].operator</code> | string | no | — | — | Operator represents a key's relationship to the value. Valid operators are Exists and Equal. Defaults to Equal. Exists is equivalent to wildcard for value, so that a pod can tolerate all taints of a particular category. |
| <code>spec.scheduling.tolerations[].tolerationSeconds</code> | integer | no | — | format <code>int64</code> | TolerationSeconds represents the period of time the toleration (which must be of effect NoExecute, otherwise this field is ignored) tolerates the taint. By default, it is not set, which means tolerate the taint forever (do not evict). Zero and negative values… |
| <code>spec.scheduling.tolerations[].value</code> | string | no | — | — | Value is the taint value the toleration matches to. If the operator is Exists, the value should be empty, otherwise just a regular string. |
| <code>spec.securityContext</code> | object | no | <code>{"fsGroup":10001,"runAsGroup":10001,"runAsUser":10001}</code> | — | The numbers the run container runs as. |
| <code>spec.securityContext.fsGroup</code> | integer | no | <code>10001</code> | format <code>int64</code>; minimum <code>1</code> | The group of the volume's files. |
| <code>spec.securityContext.runAsGroup</code> | integer | no | <code>10001</code> | format <code>int64</code>; minimum <code>1</code> | The group. |
| <code>spec.securityContext.runAsUser</code> | integer | no | <code>10001</code> | format <code>int64</code>; minimum <code>1</code> | The user. |
| <code>spec.serviceAccountName</code> | string | no | — | minLength <code>1</code>; maxLength <code>253</code> | A ServiceAccount you manage. Absent: the operator makes one. Its token is never mounted in a run pod. |
| <code>spec.sizeClass</code> | string | yes | — | minLength <code>1</code>; maxLength <code>63</code> | A size class of the operator chart's `runPodClasses`, by name: CPU, memory, disk and, for a sandbox, the runtime class. |
| <code>spec.storage</code> | object | yes | — | — | Where the files of a lease are. |
| <code>spec.storage.mode</code> | string | no | <code>"PodVolume"</code> | one of <code>"PodVolume"</code> | `PodVolume`, the only mode served. |
| <code>spec.storage.mountPath</code> | string | no | <code>"/work"</code> | maxLength <code>253</code>; rule: storage.mountPath is an absolute path: it starts with `/`; rule: storage.mountPath cannot change | Where the volume is mounted, an absolute path. It cannot change: the files of a parked run name it. |
| <code>spec.storage.podVolume</code> | object | yes | — | — | The volume each pod gets, made and deleted with it. |
| <code>spec.storage.podVolume.size</code> | string | yes | — | maxLength <code>16</code>; rule: storage.podVolume.size is a whole number of Mi, Gi or Ti, such as 20Gi | Its size, in whole `Mi`, `Gi` or `Ti`. |
| <code>spec.storage.podVolume.storageClassName</code> | string | no | — | minLength <code>1</code>; maxLength <code>253</code> | The StorageClass, which also says how the volume is replicated. Absent: the cluster's default. |

::: in-depth The status the operator writes

Only the operator writes `status`; an object a person applies carries none. It is here because `kubectl get -o yaml` shows it.

| Field | Type | Required | Default | Bounds | Description |
|---|---|---|---|---|---|
| <code>status.conditions</code> | array of object | no | <code>[]</code> | — | `Ready` and `Saturated`. |
| <code>status.conditions[].lastTransitionTime</code> | string | yes | — | format <code>date-time</code> | lastTransitionTime is the last time the condition transitioned from one status to another. This should be when the underlying condition changed. If that is not known, then using the time when the API field changed is acceptable. |
| <code>status.conditions[].message</code> | string | yes | — | — | message is a human readable message indicating details about the transition. This may be an empty string. |
| <code>status.conditions[].observedGeneration</code> | integer | no | — | format <code>int64</code> | observedGeneration represents the .metadata.generation that the condition was set based upon. For instance, if .metadata.generation is currently 12, but the .status.conditions[x].observedGeneration is 9, the condition is out of date with respect to the curren… |
| <code>status.conditions[].reason</code> | string | yes | — | — | reason contains a programmatic identifier indicating the reason for the condition's last transition. Producers of specific condition types may define expected values and meanings for this field, and whether the values are considered a guaranteed API. The valu… |
| <code>status.conditions[].status</code> | string | yes | — | — | status of the condition, one of True, False, Unknown. |
| <code>status.conditions[].type</code> | string | yes | — | — | type of condition in CamelCase or in foo.example.com/CamelCase. |
| <code>status.leases</code> | object | no | <code>{"bound":0,"pending":0}</code> | — | The leases, counted. |
| <code>status.leases.bound</code> | integer | no | <code>0</code> | format <code>uint32</code>; minimum <code>0</code> | Holding one. |
| <code>status.leases.pending</code> | integer | no | <code>0</code> | format <code>uint32</code>; minimum <code>0</code> | Waiting for a pod. |
| <code>status.observedGeneration</code> | integer | no | — | format <code>int64</code> | The `metadata.generation` the operator last judged. |
| <code>status.pods</code> | object | no | <code>{"free":0,"leased":0,"starting":0,"total":0}</code> | — | The pods, counted. |
| <code>status.pods.free</code> | integer | no | <code>0</code> | format <code>uint32</code>; minimum <code>0</code> | Ready, and serving no lease. |
| <code>status.pods.leased</code> | integer | no | <code>0</code> | format <code>uint32</code>; minimum <code>0</code> | Serving a lease. |
| <code>status.pods.starting</code> | integer | no | <code>0</code> | format <code>uint32</code>; minimum <code>0</code> | Not ready yet. |
| <code>status.pods.total</code> | integer | no | <code>0</code> | format <code>uint32</code>; minimum <code>0</code> | All of them. |

:::

The CRD itself, with every description whole, is [`deploy/crds/agents.vymalo.com.yaml`](https://github.com/adam-gateway/adam-platform/blob/main/deploy/crds/agents.vymalo.com.yaml).
