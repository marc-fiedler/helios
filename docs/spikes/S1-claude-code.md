# Spike S1 — Claude Code CLI

Verified with `claude` **2.1.336** (the binary bundled with the VS Code extension) on macOS,
2026-12-04, by tiny calls on `claude-haiku-5-5` with a cleared environment. Redacted samples:
`crates/helios-core/tests/fixtures/cli/claude_*.jsonl`.

## Command line Helios uses

```bash
claude -p --output-format stream-json --verbose --include-partial-messages \
  --model <model_id> \
  --system-prompt-file <scratch>/system.txt \
  --tools "" \
  --strict-mcp-config --mcp-config <scratch>/mcp.json \
  --allowedTools mcp__<server> …            # only when servers were granted
  --setting-sources "" --no-session-persistence --disable-slash-commands \
  --max-turns <HELIOS_MAX_TOOL_ROUNDS> \
  [--json-schema '<schema without $schema>']
# prompt on stdin, working directory = a fresh scratch directory
```

## Findings

- `--tools ""` removes **all** built-in tools. With one granted MCP server the init event lists
  exactly `mcp__<server>__<function>`; the model reports it cannot read files. This is stricter
  than the deny list planned in PROVIDERS.md.
- `--system-prompt-file` exists (keeps prompts out of the process list).
- `--allowedTools mcp__<server>` is enough for MCP calls in non-interactive mode.
- `--json-schema` rejects a `$schema` draft 2020-12 declaration ("no schema with key or ref"); strip
  it. The result arrives in `result.structured_output` (the model calls a `StructuredOutput` tool).
- Text: `stream_event` / `content_block_delta` / `text_delta` with `--include-partial-messages`;
  the complete `assistant` message repeats it.
- Tool use: `assistant` content `tool_use` (`name = mcp__server__function`), then `user` content
  `tool_result` with the same `tool_use_id`.
- Usage: final `result.usage` — `input_tokens`, `cache_creation_input_tokens`,
  `cache_read_input_tokens`, `output_tokens`.
- **Rate limits:** a `rate_limit_event` in every call:
  `rate_limit_info.unifiedWindows.five_hour|seven_day.{utilization (0–1), resetsAt (unix)}` and
  `status` (`allowed` / `rejected`).
- No command was found that reports usage without a model call, so Claude quotas refresh only
  through calls.
- Version: `claude --version` → `2.1.336 (Claude Code)`; also `claude_code_version` in the init event.

## Not verified

- `CLAUDE_CODE_OAUTH_TOKEN` (auth mode `token`) and `ANTHROPIC_API_KEY`: only the host `login` was
  exercised. Helios sets the variable; confirm with a real token.
- The shape of a rate-limited or failed `result` (`subtype` other than `success`) is handled
  generically from `is_error` / `subtype`.
