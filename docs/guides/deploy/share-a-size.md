# Share one size between agents

A `ResourceClass` holds the CPU, the memory and the sandbox of an agent's pod. You write it once, and many agents can name it.

An agent that names a class runs as if the values were written in its own config: the same pods and the same digest.

## Write the class

```yaml
apiVersion: agents.vymalo.com/v1alpha1
kind: ResourceClass
metadata:
  name: medium
spec:
  resources:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      memory: 4Gi
```

A full example is [`examples/resource-class.yaml`](../../../examples/resource-class.yaml).

## Use it

Name it in an `AgentConfig` of the same namespace:

```yaml
spec:
  environment:
    resourceClassRef:
      name: medium
```

An [`AgentEnvironment`](share-an-environment.md) can name it too, with `spec.resourceClassRef`. Leave `resources` and `runtimeClassName` out beside the reference.

If the class is missing, the agent is `Blocked` and the message names it. An edit of the class rolls every agent that uses it. The status of the class lists them in `usedBy`.

## Choose a sandbox

`runtimeClassName` names a Kubernetes `RuntimeClass`, such as a gVisor one. It replaces the class that the deployment gives to every agent.

The deployment must allow it first. List the names in the operator chart:

```yaml
agent:
  allowedRuntimeClasses: [gvisor]
```

The list is empty by default. An agent that asks for a name outside it is refused. The `RuntimeClass` object itself is the cluster administrator's.

## Know the limits

- The size is the agent's own pod. Run pods keep the sizes of the chart's `runPodClasses`.
- [The Platform API](manage-shared-objects.md) serves the kind at `/v1/resource-classes`. A write needs `platform:resourceclasses.write`.

The [`ResourceClass` reference](../../reference/crds/ResourceClass.md) lists every field.
