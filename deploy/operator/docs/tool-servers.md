# aap-operator (the chart): Tool servers

This page is part of [aap-operator (the chart)](../README.md).

## Tool servers

A `HostedToolServer` is a tool server that the operator runs in the cluster. Turn the kind on, and list the image repositories that
may run:

```yaml
toolServers:
  enabled: true
  allowedImages:
    - registry.example.com/tools/search
```

It is off by default. [Run a tool server](../../../docs/guides/deploy/run-a-tool-server.md) shows how to write one and give it to an
agent.

## The values

| Value | Default | What |
|---|---|---|
| `toolServers.enabled` | `false` | Run the servers |
| `toolServers.allowedImages` | `[]` | The repositories, as `registry/path` with no tag, digest or `*`. Required when the switch is on |
| `toolServers.dnsNamespace`, `.dnsPodLabels` | `kube-system`, `k8s-app: kube-dns` | The pods that answer names, which every server may reach |

A server gets the sandbox of `agent.runtimeClassName`. Its `ResourceClass` may name another one of `agent.allowedRuntimeClasses`.

## What the switch adds

Three rules in the operator's `Role`:

| Resources | Verbs |
|---|---|
| `hostedtoolservers` | `get list watch` |
| `hostedtoolservers/status` | `patch` |
| `serviceaccounts` | `get create patch` |

The operator already holds its rights on Deployments, Services and NetworkPolicies, for the agents.

## What to know

- Whoever may create a `HostedToolServer` in a watched namespace starts a program there, and may hand it any Secret of that namespace.
  Give that right to the people who may already create pods.
- The address ranges in `spec.egress` are the author's choice. The chart sets no limit on them.
- The network rules need a network plugin that enforces NetworkPolicies.
- **Delete the servers before you turn the switch off.** Otherwise they keep running, and nobody updates them.
