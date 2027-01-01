# Run pools

This page explains what the controller does for a `RunEnvironment` and the `RunLease`s on it. It belongs to
[aap-controller](../README.md). The controller runs only when the operator has `Operator::with_run_pools`, which the chart's
`runPool.enabled` turns on. It is off by default.

`aap_domain::run_pool::plan` decides what a pool needs: [its page](../../domain/docs/run-pool.md). The `RunPodProvider` makes
the pods. `run_pool.rs` reads, asks the plan, does what it says in order, and writes the status.

```mermaid
sequenceDiagram
    participant C as Controller
    participant A as API server
    participant P as RunPodProvider
    participant D as plan
    C->>A: finalizer on the RunEnvironment
    C->>P: prepare (the account and the network policy)
    C->>A: list the leases, finalizer on each
    C->>A: get the holder's pod of each lease that waits
    C->>P: list the pods
    C->>D: policy, pods, leases, now
    D-->>C: actions, look_again_at
    loop each action
        C->>P: assign, free, create or delete a pod
        C->>A: or end, release or delete a lease
    end
    C->>A: status of each lease, then of the RunEnvironment
    Note over C,A: On a 409 the pass stops, and the next one reads again
```

```mermaid
stateDiagram-v2
    [*] --> Pending: the lease is made
    Pending --> Bound: a pod is assigned
    Pending --> Denied: the requester is not allowed, or too many repositories
    Pending --> Expired: not renewed
    Bound --> Expired: not renewed, or held too long
    Bound --> Failed: the pod is lost
    Pending --> Failed: the RunEnvironment is deleted
    Bound --> Failed: the RunEnvironment is deleted
    Denied --> [*]: deleted after a while
    Expired --> [*]: deleted after a while
    Failed --> [*]: deleted after a while
    Bound --> [*]: the holder deletes it
```

* **Who asks.** The controller reads the pod that `spec.holder` names. Its ServiceAccount is the requester, if the pod has the
  uid the lease gives. The chart's admission policy makes sure that a pod names only itself.
* **Renewal.** The holder writes `spec.renewedAt`. The controller notes when it first saw each value, in `status.renewal`, and
  counts from there. The holder's clock does not matter.
* **A clean release.** A holder that killed its processes and emptied its directory sets the annotation
  `agents.vymalo.com/run-cleaned: "true"`, then deletes the lease. The pod stays for the same owner. Without the annotation
  the pod is deleted.
* **A pool the deployment cannot serve.** `Ready` is `False`, reason `ConfigInvalid` or `Refused`. No pod is made and no lease
  is given one. Work that runs goes on.
* **Deleting the pool.** Its leases end as `Failed`, reason `EnvironmentGone`. Its pods go with it, by their owner reference.
* **Finalizers.** Both kinds get `agents.vymalo.com/run-pool`. Delete these objects before you turn the pools off: nothing else
  takes the finalizer away.

[`tests/run_pool.rs`](../tests/run_pool.rs) has a case for each of these.
