# aap-operator (the chart): Run pools

This page is part of [aap-operator (the chart)](../README.md).

## Run pools

A `RunEnvironment` keeps run pods ready. A `RunLease` gets one of them for a time. Turn the pools on beside
[run pods](run-pods.md), whose size classes, images and quota they use:

```yaml
runPods:
  enabled: true
runPool:
  enabled: true
```

**Adam does not ask for a lease yet, and a pod of a pool has no internet.** So the switch is for trying the two kinds, and it is
off by default.

To try it:

1. Apply [`run-environment.yaml`](../../../examples/run-pool/run-environment.yaml), with a size class of yours and the
   ServiceAccount that may lease.
2. Give that account a `Role` with `get`, `create`, `patch` and `delete` on `runleases`. The chart makes none.
3. Create the lease from a pod of that account, with the pod's own name and uid in `spec.holder`.
4. Read `status.podName` of the lease once its phase is `Bound`.

## What the switch adds

| Object | What |
|---|---|
| Rules in the operator's `Role` | The two kinds and their status, `delete` on `runleases`, and `get`, `create` and `patch` on `pods` |
| `ValidatingAdmissionPolicy` `<release>-<namespace>-run-leases` and its binding | A pod makes, changes and deletes its own leases alone. It compares `spec.holder.uid` with the pod the request's token is bound to |

## What to know

- Each ready pod costs its size, all day. `minWarm` is 0 unless you set it.
- The pods count against the quota of run pods, where there is one in the namespace.
- An account with `pods/exec` in the namespace can enter every pod of a pool. Let only accounts that trust each other lease in
  one namespace.
- With `runPods.ownPodsOnly`, an agent's account cannot enter a pod of a pool: the policy lets it into the pods it made alone.
- **Before you turn it off, delete every `RunLease` and `RunEnvironment`.** Each has a finalizer that only a running operator
  takes away.
