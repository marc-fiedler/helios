# LLM Providers

A **provider** is a configured account of a **provider kind** (e.g. "HF – team endpoint" and
"HF – personal router" are two providers of kind `huggingface`). Each provider offers **models**;
each model carries a **censored** flag, its **purposes**
(text, image, audio, video generation) and **complexity levels** (low, medium, high), which decide
which agents it may serve ([ORCHESTRATOR.md](ORCHESTRATOR.md) §5). The orchestrator and workers only ever reference models.

## 1. Concepts

```mermaid
classDiagram
    class ProviderKindDescriptor {
        +kind: &'static str
        +label: &'static str
        +credential_fields: [FieldSpec]
        +config_fields: [FieldSpec]
        +capabilities: Capabilities
    }
    class Capabilities {
        +streaming: bool
        +tool_calls: bool
        +json_schema_output: bool
        +model_listing: bool
        +runs_mcp_itself: bool
        +quota: QuotaKind
    }
    class LlmProvider {
        <<trait>>
        +descriptor() ProviderKindDescriptor
        +list_models() Vec~DiscoveredModel~
        +chat(ChatCall, CancellationToken) ChatStream
        +quota() Option~QuotaSnapshot~
        +test() TestReport
    }
    class OpenAiCompatClient
    class HuggingFace
    class GoogleAiStudio
    class CliRunner
    class ClaudeCodeCli
    class CodexCli
    LlmProvider <|.. HuggingFace
    LlmProvider <|.. GoogleAiStudio
    LlmProvider <|.. ClaudeCodeCli
    LlmProvider <|.. CodexCli
    HuggingFace --> OpenAiCompatClient
    GoogleAiStudio --> OpenAiCompatClient
    ClaudeCodeCli --> CliRunner
    CodexCli --> CliRunner
    ProviderKindDescriptor --> Capabilities
```

```rust
// helios-core/src/providers/mod.rs (shape, not final code)
pub enum ChatEvent {
    TextDelta(String),
    ToolCall { id: String, name: String, arguments: serde_json::Value },
    Usage(TokenUsage),          // prompt, completion, cached
    Quota(QuotaSnapshot),       // CLI providers report limits inside their output
    Done { finish_reason: FinishReason },
}
pub type ChatStream = Pin<Box<dyn Stream<Item = Result<ChatEvent, ProviderError>> + Send>>;
```

`ChatCall` carries: model id, messages (OpenAI-shaped), tools (OpenAI function specs), optional
JSON schema, sampling parameters, and — for `runs_mcp_itself` providers — the MCP server specs to
mount. Every call is wrapped by `providers::metered::Metered`, which measures TTFT, latency, tokens
and tok/s and writes the `llm_calls` row + trace events. Provider modules never write metrics
themselves.

### Adding a provider kind later

1. New module `providers/<kind>.rs` implementing `LlmProvider` + a `static DESCRIPTOR`.
2. One line in `providers/registry.rs`.
3. Nothing else: the SPA renders the create/edit form from the descriptor
   (`GET /api/v1/provider-kinds`), the orchestrator only sees models.

## 2. The four initial kinds

| Kind | `kind` | Transport | Model list | Tool loop | Quota shown |
|---|---|---|---|---|---|
| Hugging Face Endpoint | `huggingface` | HTTPS, OpenAI-compatible `/v1/chat/completions` | `GET {base}/v1/models` | Helios | remaining credits |
| Google AI Studio | `google_ai_studio` | HTTPS, Gemini OpenAI-compatible endpoint | `GET /v1beta/models` | Helios | none (Helios-side usage only) |
| Claude Code CLI | `claude_code_cli` | subprocess `claude -p … --output-format stream-json` | asked from the CLI | the CLI | session % / week % + reset times (spike S1) |
| OpenAI Codex CLI | `codex_cli` | subprocess `codex exec --json` | asked from the CLI | the CLI | session % / week % + reset times (spike S2) |

### 2.1 Hugging Face Endpoint (`huggingface`)

| Field | Secret | Notes |
|---|---|---|
| `billing_organization` | no | organisation whose credits to show; empty = the token's account |
| `base_url` | no | a dedicated Inference Endpoint URL (TGI/vLLM) **or** the Inference Providers router `https://router.huggingface.co/v1` |
| `token` | yes | HF access token (`hf_…`) |

- Chat via the shared `OpenAiCompatClient` (SSE streaming, `tools`, `response_format`).
- **Pictures** (an agent with `solver_purpose` `image`): `POST {base}/images/generations` with
  exactly `{"model": "<model_id>", "prompt": "…", "response_format": "b64_json"}`. The pictures are
  read from `data[].b64_json` (or `data[].url`); an answer without one fails the call. No persona,
  history, tools or sampling parameters are sent. The same 503 wake-up retries apply.
- Dedicated endpoints usually serve one model; the list then has one entry.
- **HTTP 503 means the endpoint is waking up** (scale to zero): chat calls and the model list are
  retried 5 times, waiting 10, 20, 30, 40 and 50 s (150 s in all), without reporting an error. Only
  if the last retry also answers 503 does the call fail, saying so. A stop cancels the wait. The
  billing API is not retried this way.

### 2.2 Google AI Studio (`google_ai_studio`)

| Field | Secret | Notes |
|---|---|---|
| `api_key` | yes | AI Studio key |
| `base_url` | no | default `https://generativelanguage.googleapis.com/v1beta/openai/` |

- Chat via `OpenAiCompatClient` against Gemini's OpenAI-compatible endpoint.
- Models via the native `GET https://generativelanguage.googleapis.com/v1beta/models`
  (`x-goog-api-key`), filtered to those supporting `generateContent`.

### 2.3 Claude Code CLI (`claude_code_cli`)

| Field | Secret | Notes |
|---|---|---|
| `binary` | no | default `claude` (on `PATH`) |
| `auth_mode` | no | `none` (default: Helios passes no credentials, `claude` uses what is set up on the host), `token` or `api_key` |
| `oauth_token` | yes | when `auth_mode = token`: value from `claude setup-token`, passed as `CLAUDE_CODE_OAUTH_TOKEN` |
| `api_key` | yes | alternative: `ANTHROPIC_API_KEY` (API billing instead of subscription) |

The exact command line, sample output and findings are in
[spikes/S1-claude-code.md](spikes/S1-claude-code.md). In short: `claude -p --output-format
stream-json`, **all built-in tools off** (`--tools ""`), only the granted MCP servers
(`--strict-mcp-config`), no user settings or session files, system prompt from a file, prompt on
stdin, one fresh scratch directory per call under `HELIOS_CLI_WORKDIR`.

- Text → `TextDelta`, the final `result` → `Usage`, `rate_limit_event` → `Quota`.
- Model list: the CLI has no listing command, so Helios sends the Agent SDK's `initialize` control
  request over `--input-format stream-json` (no model call) and reads `models`. Entries are stored
  under their full id (`resolvedModel`), so a model does not move when an alias like `opus` does.
- Verify the flag set against the installed CLI version in spike S1: CLI flags and the handshake
  change between releases; the runner must log the CLI version per call.

### 2.4 OpenAI Codex CLI (`codex_cli`)

| Field | Secret | Notes |
|---|---|---|
| `binary` | no | default `codex` |
| `auth_mode` | no | `none` (default: Helios passes no credentials, `codex` uses what is set up on the host) or `api_key` |
| `api_key` | yes | `OPENAI_API_KEY` when `auth_mode = api_key` |

The command line and findings are in [spikes/S2-codex.md](spikes/S2-codex.md): `codex exec --json`
with a read-only sandbox, the shell/exec/app/plugin features disabled (verified: no file access),
`code_mode_host` on (MCP needs it), MCP secrets passed through environment variables, the system
prompt as `developer_instructions`.

`--output-schema` takes OpenAI's strict subset only (`providers/schema.rs` rewrites the plan schema:
everything required, no additional properties, `anyOf` for `oneOf`, nothing next to a `$ref`).

### 2.5 CLI runner (shared)

```mermaid
flowchart LR
    call["ChatCall"] --> prep["scratch dir<br/>+ mcp config<br/>+ schema file"]
    prep --> spawn["tokio::process::Command<br/>env cleared except allowlist<br/>kill_on_drop"]
    spawn --> parse["line-by-line JSONL parser<br/>→ ChatEvent stream"]
    parse --> done["exit code check<br/>stderr tail → error"]
    cancel["CancellationToken"] -. "SIGTERM → 5 s → SIGKILL" .-> spawn
    done --> clean["remove scratch dir"]
```

- Environment is cleared and rebuilt (`PATH`, `HOME`, `USER`, `LANG`, `TMPDIR`, the provider's own
  credential vars) so the CLI never sees Helios's secrets. Cancel signals the whole process group.
- Capabilities: no function calling (`tool_calls = false`); structured output yes.
- Concurrency per provider: `config.max_concurrency` (default 2) — subscription CLIs rate-limit hard.
- The non-text events (tool use inside the CLI) become `tool_calls` rows with `source = "mcp"` so the
  trace shows them like tool calls of API providers.

## 3. Models and the censored flag

| Field | Meaning |
|---|---|
| `model_id` | the provider's identifier, sent verbatim |
| `display_name` | shown in the SPA and traces |
| `censored` | **default `true`**; set to `false` only for models known to answer without safety refusals. Only `censored = false` models can serve `requires_uncensored` agents |
| `purposes` | any of `text`, `image`, `audio`, `video`; at least one, default `text`. The model serves only agents with such a `solver_purpose` |
| `complexities` | any of `low`, `medium`, `high`; at least one, default all three. The model serves only agents of exactly such a `solver_complexity` |
| `enabled` | `false` = suspended (pause button on the provider page): kept, but never used. The orchestrator model cannot be suspended |

Model discovery (`POST /api/v1/providers/{id}/models/discover`) returns the provider's list; the
operator ticks which to add and sets each one's censored flag in the same dialog. "Add model" offers
the same list as a dropdown (lists over 50 entries become type-ahead suggestions); an id the list
doesn't show can still be typed. The CLI kinds ask the installed CLI: Claude Code as in §2.3, Codex
with `model/list` on `codex app-server` (hidden models left out).

## 4. Credentials

- Stored as one AES-256-GCM blob per provider (`credentials_enc`, random 96-bit nonce prefix),
  key = `HELIOS_SECRET_KEY`.
- API responses never include them: each secret field returns `{"set": true, "hint": "••••a1b2"}`.
  An update that omits a secret field keeps the stored value; an empty string clears it.
- Decrypted only inside the provider call, never cloned into logs, traces, errors or child
  environments other than the provider's own CLI.

## 5. Admin API

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/api/v1/provider-kinds` | descriptors (form schema + capabilities) |
| `GET` / `POST` | `/api/v1/providers` | list / create |
| `GET` / `PUT` / `DELETE` | `/api/v1/providers/{id}` | read / update / delete (refused while a model is referenced by orchestrator settings) |
| `POST` | `/api/v1/providers/{id}/test` | credentials + reachability check, returns latency and CLI version |
| `POST` | `/api/v1/providers/{id}/models/discover` | models offered by the provider |
| `GET` / `POST` | `/api/v1/providers/{id}/models` | list / add models |
| `PUT` / `DELETE` | `/api/v1/providers/{id}/models/{model_id}` | edit (incl. `censored`, `purposes`, `complexities`) / remove |
| `GET` | `/api/v1/providers/{id}/stats` | §6 |
| `GET` | `/api/v1/providers/stats` | §6 for all providers (Providers page cards) |

## 6. Statistics and quotas

```mermaid
flowchart LR
    calls[("llm_calls")] --> agg["stats.rs<br/>SQL aggregates"]
    snaps[("quota_snapshots")] --> agg
    poll["quota poller<br/>(provider.quota())"] --> snaps
    stream["ChatEvent::Quota<br/>(from CLI output)"] --> snaps
    agg --> api["/api/v1/providers/{id}/stats"]
    api --> spa["Providers page cards<br/>+ provider detail"]
```

Every provider:

| Stat | Source |
|---|---|
| calls / errors (24 h, 7 d, all time) | `llm_calls` |
| prompt + completion tokens last 24 h / last 7 d | `llm_calls` |
| average and p95 tokens/s, average TTFT | `llm_calls` (`completion_tokens / (latency − ttft)`) |
| tokens per day (14 days) | `llm_calls`, for the provider detail chart |
| top models, top agents (by tokens) | `llm_calls` ⋈ `runs` ⋈ `chats` |
| last used, last error | `llm_calls` |

Per kind:

| Kind | Quota fields | Source |
|---|---|---|
| `claude_code_cli` | `session_used_pct`, `session_resets_at`, `weekly_used_pct`, `weekly_resets_at` | from CLI output during calls only (no free probe exists) |
| `codex_cli` | same four fields | polled through `codex app-server` (`account/rateLimits/read`, no model call) |
| `huggingface` | `credits_remaining` (USD), `billing_mode` | `GET huggingface.co/api/settings/billing/credits` (or `/api/organizations/{org}/billing/credits`) with the provider's token, only for Hugging Face base URLs; polled and read when the provider is saved |
| `google_ai_studio` | none | AI Studio has no quota API; the card shows Helios-side usage only |

When a snapshot is older than two poll intervals, the UI shows it greyed with its age — stale data
is never presented as current.

```json
{
  "provider_id": "…", "name": "Claude – Marc", "kind": "claude_code_cli",
  "usage": { "calls_24h": 41, "errors_24h": 1, "tokens_24h": 512300, "tokens_7d": 2210400,
             "avg_tokens_per_sec": 63.2, "p95_tokens_per_sec": 88.0, "avg_ttft_ms": 1840 },
  "quota": { "session_used_pct": 37.5, "session_resets_at": "2026-12-04T23:00:00Z",
             "weekly_used_pct": 61.0, "weekly_resets_at": "2026-12-08T07:00:00Z",
             "credits_remaining": null, "billing_mode": null, "taken_at": "2026-12-04T21:55:12Z", "stale": false },
  "top_models": [ { "model": "claude-sonnet-5-5", "tokens_7d": 1800000 } ]
}
```
