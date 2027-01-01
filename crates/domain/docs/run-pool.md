# The pool of run pods

`aap_domain::run_pool::plan` decides what a pool needs next: which lease gets which pod, which pods to make and which to
delete. The controller of [the run pools](../../controller/docs/run-pools.md) calls it. The two kinds it reads are
[`RunEnvironment`](../../../docs/reference/crds/RunEnvironment.md) and
[`RunLease`](../../../docs/reference/crds/RunLease.md).

It is pure. The caller reads the leases first and the pods second, and calls `plan(policy, pods, leases, now)`. It applies
the actions in order. It plans again at the next event, or at `look_again_at`.

`aap_domain::pool_spec` says what the pods are made from. It takes the size, the image and the nodes from the deployment's
run pod settings, and refuses what the deployment does not offer. Its digest changes when a pod would be made differently,
and not when the pool's size or its lease rules change.

## One pass

```mermaid
sequenceDiagram
    participant H as Holder
    participant A as API server
    participant O as Operator
    participant P as plan
    H->>A: create RunLease
    O->>A: read the leases, then the pods
    O->>P: policy, pods, leases, now
    P-->>O: actions, waiting, saturated, look_again_at
    alt a pod is free for this owner
        O->>A: write the lease on the pod
        O->>A: write Bound on the lease
    else the pool has room
        O->>A: create a pod
    else the pool is full
        O->>A: delete an idle pod of another owner, if there is one
    end
    Note over O,A: After a stop between two writes, the next plan goes on from what is stored
```

## A pod's life

```mermaid
stateDiagram-v2
    [*] --> Starting: Create
    Starting --> Unused: ready
    Starting --> Deleted: too slow, or the pool changed
    Unused --> Leased: Assign binds it to the owner
    Unused --> Deleted: Idle and above minWarm, Stale or OverLimit
    Leased --> OwnersFree: Free, after a clean release
    Leased --> Deleted: Unclean, Lost or Orphaned
    OwnersFree --> Leased: Assign to the same owner
    OwnersFree --> Deleted: Idle, MakeRoom, Stale or OverLimit
    Deleted --> [*]
```

## What it holds to

- A pod serves one owner in its life. When another owner needs the room, the pod is deleted.
- The pod's record of its lease is the truth, and the lease's status follows it.
- A pod stays only after a clean release. After any other end it is deleted.
- A lease ends `Denied` when nobody can prove who asked, or when that ServiceAccount is not in `requesters`.
- The requester and the number of repositories are judged before a lease has a pod. A changed pool takes no pod from work
  that runs.
- `minWarm` counts pods that no owner has used. A used pod would not serve another person.
- A pod that is being deleted counts against `maxPods` until it is gone.

[`tests/run_pool.rs`](../tests/run_pool.rs) has a case for each rule. It also runs the plan through random events, with an
operator that stops between any two writes.
