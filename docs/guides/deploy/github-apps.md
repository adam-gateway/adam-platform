# Give each agent its own GitHub identity

A person can make a GitHub App that lives on their own account or organisation, and an agent then commits and opens pull requests as `<slug>[bot]`. The platform creates the App through GitHub's manifest flow, keeps the private key write-only, and records whose App it is. This page turns the flow on.

The key goes to OpenBao and is never read back by the platform. An ExternalSecret copies it into a Secret of the agent's namespace, and the coder mounts that Secret as a file. Every commit goes through GitHub's API, so GitHub shows it as Verified.

## What you need first

- The Platform API and the operator ([Install the CRDs and the operator](install.md)).
- An OpenBao with a KV v2 mount (`secret` here), and External Secrets with a store that reads from it.
- A public HTTPS address for the Platform API. GitHub redirects the person's browser back to `<publicUrl>/github-app/callback`.

## 1. Let the API write the key, and only write it

Create a policy that can write a key and remove it, and nothing else:

```hcl
path "secret/data/github-apps/*"     { capabilities = ["create", "update"] }
path "secret/metadata/github-apps/*" { capabilities = ["delete"] }
```

Bind a Kubernetes auth role to the API's namespace and ServiceAccount, with that policy. The policy has no `read`, so a stolen API token cannot fetch a key. Give the ExternalSecret's store a second role that can `read` `secret/data/github-apps/+/key`. Give the orchestrator a role that can `read` `secret/data/github-apps/+/webhook` and nothing under `key`.

## 2. Configure the API

Put the section in `api.config` and mount a state key. The state key signs the `state` of a flow. It is at least 32 random bytes, in a Secret you make. Do not mount it under `/etc/aap-api`.

```yaml
api:
  githubApp:
    registry: true          # the right to keep the records in ConfigMaps of the API's namespace
  extraVolumes:
    - { name: github-app, secret: { secretName: aap-github-app-state } }
  extraVolumeMounts:
    - { name: github-app, mountPath: /etc/aap-api-github-app, readOnly: true }
  config:
    githubApp:
      publicUrl: https://platform.example.test
      stateKeyFile: /etc/aap-api-github-app/state-key
      openbao:
        addr: https://openbao.example.test
        kubernetes: { role: aap-github-app }
```

`bin/api/config.example.yaml` lists every key, including `tokenFile` for an OpenBao that renews a token for you, and `githubUrl` and `githubApiUrl` for GitHub Enterprise. The person's calls use the same bearer as `/v1`.

### Bring the key to the agents

Name the namespaces with agents and an External Secrets store that reads the mount. The API then makes the ExternalSecret `github-app-<app id>` in each namespace for every new App, and removes it when the person disconnects:

```yaml
api:
  githubApp: { registry: true, keyCopies: true }   # keyCopies: create, patch and delete on ExternalSecrets in the watched namespaces
  config:
    githubApp:
      keyCopies:
        namespaces: [agents]
        store: { kind: SecretStore, name: github-apps }
```

An ExternalSecret names a path and holds no value. The API has no right on Secrets.

### Finish in your own client

Set `returnUrl` to a page of the app the person uses. GitHub then sends the browser there with `code` and `state`, and there again after the App is installed. The app hands both to the orchestrator, which has the person signed in and calls the workload listener with its client certificate:

| Route on the workload listener | Does |
|---|---|
| `POST /v1/github-apps/flows` `{person, kombi?, org?}` | starts: `{manifest, postUrl}` |
| `POST /v1/github-apps/flows/complete` `{person, kombi?, code, state}` | finishes. A `state` that another person's flow made, or one of another scope, is refused |
| `GET /v1/github-apps/of?person=` | the App and its install page, or `404` |
| `DELETE /v1/github-apps/of?person=` | removes the keys and forgets the App. The person deletes the App itself on GitHub |
| `GET`, `DELETE /v1/github-apps/kombis/{kombi}?person=` | the same, for the App of one agent's own |

The `person` is the account of their agents (`spec.account`). `kombi` is the name of one agent: the App is then that agent's own, and the operator prefers it to the person's. No public address of the Platform API is needed.

## 3. Let the operator find the App

In the same cluster as the API, let it read the records itself. The namespace must be one it watches:

```yaml
githubApps:
  registryNamespace: agents
```

Elsewhere, it asks the API.

Give the operator a token that holds one permission, `github-app:resolve`, and nothing else, and name the API in its file:

```yaml
githubApps:
  url: http://aap-api.agents.svc:8080
  tokenFile: /var/run/secrets/aap/github-apps/token
```

The operator reads the token at each question, so a rotated Secret needs no restart. The chart does not mount this token yet: add the volume yourself.

## 4. Ask for the identity in the config

```yaml
spec:
  harness:
    adam:
      coder:
        github:
          identity: {}
```

With `identity: { optional: true }` the agent runs without a GitHub account until the person makes an App, as `github.none` has it. The next pass of the operator that finds the App restarts the agent with it.

The operator takes the person from `spec.account` of the `AgentService` and the Kombi from its name. It finds that Kombi's own App, or else the person's, and fills `github.app` from the answer. A config cannot name another person's App. Without an account, or while the person has made no App, the agent is `ConfigInvalid` and says so.

The App's key is the key `private-key` of the Secret `github-app-<app id>` in the agent's namespace. The API makes the ExternalSecret for it when `keyCopies` is set. Otherwise make one that reads `secret/github-apps/<app id>/key`, property `private_key`.

## 5. Let GitHub reach the orchestrator (optional)

Set `githubApp.hooksUrl` to the public origin of the hooks host, for example `https://hooks.example.test`. A new App then gets a webhook at `<hooksUrl>/github/apps/<hook>/webhook`. The `<hook>` is 128 random bits, minted when the flow starts. The platform writes the webhook secret at its own path, as the key `webhook_secret` of `secret/github-apps/<app id>/webhook`, and the private key at `secret/github-apps/<app id>/key`. It records the hook with the App, and the record's path is the webhook path only. The orchestrator finds both from the address: it asks `GET /github-apps/by-hook/<hook>` on the **workload listener**, with its client certificate (it must hold `platform:agents.own`, which a person never does). The answer is the record, ids and the path of the secrets, never a secret. The route is served only when `githubApp` is set and the workload listener is on. Without `hooksUrl` the App has no webhook.

## What a person does

1. `POST /github-app/manifest` with `{"scope": "person"}` or `{"scope": "kombi", "kombi": "<name>"}`, and optionally `"org"`. The answer holds the manifest and the GitHub address to post it to.
2. The person confirms on GitHub. GitHub redirects back and the platform stores the key.
3. `GET /github-app/install-url` gives the link to install the App on their repositories.

## Not covered

The platform does not receive the webhook: the orchestrator does. Neither OpenBao nor the ConfigMap registry has run against a real cluster here: the tests use a mock OpenBao and a fake registry.
