# GitHub of a folder agent (adam-rs#1143)

`harness.adam.github: {access, callers}` gives an agent folder the GitHub App of its person, the `spec.account` of the `AgentService`. The operator looks for the App made for this agent, then for the person's own. It names nobody, so a config can't name another person's App. With no App or no account the agent runs without GitHub. The next pass that finds an App adds it.

| Written | Value |
|---|---|
| `GITHUB_ACCESS` | `read`, `ask` (each change waits for a yes) or `write` |
| `GITHUB_ONLY_FOR` | the account: only messages this A2A caller signed use the App. With `callers: everyone` it is `*`: everybody the agent answers |
| `GITHUB_APP_ID`, `GITHUB_APP_OWNERS`, `GITHUB_APP_PRIVATE_KEY_PATH`, `GITHUB_MCP_URL` | the App, its key as a file, and the server beside the agent |

The `github-mcp` sidecar runs the agent's own image and holds no credential. The image must be one that has the server and the command `adam-agent probe`. An older image exits 78 on the variables. `tools.githubMcp` and a tool server named `github` are refused beside it.

`ModelEndpoint.spec.reasoning.<alias>` is the model's profile: `efforts`, `wire` (`reasoning_effort`, `reasoning_object`, `thinking_budget`) and, for `thinking_budget`, `budgets` (at least 1 token per level but `none`). With a `wire`, the operator writes adam's `{"profiles": {"<model>": {...}}}` file with the agent's `model.reasoningEffort`. It mounts the file at `/etc/adam/model-profiles.json` in worker pods and sets `MODEL_ALIASES_FILE`. Adam's rules apply, and the agent's level needs a wire on the endpoint.
