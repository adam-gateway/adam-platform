# AgentConfig: `spec.harness` (2)

Part of the schema of [AgentConfig](../AgentConfig.md).

## `spec.harness` (2)

| Field | Type | Required | Default | Bounds | Description |
|---|---|---|---|---|---|
| <code>spec.harness.adam.sessions.maxWorking</code> | integer | no | — | format <code>int32</code>; minimum <code>1</code>; maximum <code>32</code> | The most rounds of one conversation working at once (`SESSION_MAX_WORKING`), 1 to 32 and at most `maxOpen`. |
| <code>spec.harness.adam.uploadsInlineMaxBytes</code> | integer | no | — | format <code>int64</code>; minimum <code>1</code>; maximum <code>268435456</code> | `UPLOADS_INLINE_MAX_BYTES` (`uploads/v1`): the largest file the agent sends inline, 1 to 268435456 bytes (256 MiB); a larger one asks for an upload slot. Unset: adam's own default (10 MiB). Both binaries read it, on every role. The folder's own `limits.max_in… |
| <code>spec.harness.type</code> | string | yes | — | one of <code>"adam-rs"</code>, <code>"a2a"</code> | The harness type. |
