# Spike S2 — OpenAI Codex CLI

Verified with `codex-cli` **0.171.0-alpha.13.2** (bundled with ChatGPT.app) on macOS, 2026-12-04,
with a ChatGPT login. Redacted samples: `crates/helios-core/tests/fixtures/cli/codex_*`.

## Command line Helios uses

```bash
codex exec --json --model <model_id> \
  --sandbox read-only --skip-git-repo-check --ephemeral \
  --ignore-user-config --ignore-rules --strict-config -C <scratch>/work \
  --disable shell_tool --disable unified_exec --disable shell_snapshot --disable apps \
  --disable plugins --disable remote_plugin --disable browser_use --disable browser_use_external \
  --disable computer_use --disable in_app_browser --disable image_generation --disable view_image \
  --disable multi_agent --disable multi_agent_v2 --disable hooks --disable skill_search \
  --disable tool_suggest --disable goals --disable deferred_executor \
  -c web_search="disabled" -c developer_instructions="<system prompt>" \
  -c mcp_servers.<name>.url="…" \
  -c mcp_servers.<name>.env_http_headers={"Authorization"="HELIOS_MCP_0"} \
  -c mcp_servers.<name>.default_tools_approval_mode="approve" \
  [--output-schema <scratch>/schema.json] -      # prompt on stdin
```

## Findings

- `--json` events: `thread.started`, `turn.started`, `item.started|completed`
  (`agent_message`, `mcp_tool_call`, `error`), `turn.completed.usage`
  (`input_tokens` incl. cached, `cached_input_tokens`, `output_tokens`), `turn.failed`.
- **Sandbox:** `--sandbox read-only` alone still lets the shell tool *read* any file, so the shell
  features are disabled. Canary test: a file outside the working directory could not be read through
  any tool (JavaScript `require`, `import`, `process`, `fetch` are all unavailable).
- **`code_mode_host` must stay enabled:** the default model reaches MCP tools through it; with it
  off, no MCP call works. With it on and the shell off, there is still no file or network access.
- **Residual risk:** `apply_patch` cannot write (read-only sandbox) but reads a file while verifying
  a patch. No content is returned, but success vs. failure could confirm a guessed line.
- `--strict-config` makes an unknown (renamed) feature or key fail instead of silently allowing it.
- MCP headers via `env_http_headers`, stdio variables via `env_vars`: secrets stay out of the
  process list. `default_tools_approval_mode="approve"` is needed non-interactively.
- `--output-schema` needs the *strict* schema form (every property required,
  `additionalProperties: false`); the plan schema in that form was accepted.
- The system prompt goes in through `-c developer_instructions=…`. It is visible in the host's
  process list while the call runs.
- **Rate limits are not in the `exec` stream.** `codex app-server` answers the JSON-RPC method
  `account/rateLimits/read` without a model call: `rateLimits.primary` (300 min) and `secondary`
  (10080 min), each `usedPercent`, `resetsAt`. Helios polls this.

## Not verified

- Auth mode `api_key` (`CODEX_API_KEY` / `OPENAI_API_KEY`): only the ChatGPT login was exercised.
- `turn.failed` was not provoked; it is parsed from `error.message`.
