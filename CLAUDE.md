# CLAUDE.md — Helios

Instructions and decisions for AI agents (and humans) working on this repository. Read this first,
then `docs/ARCHITECTURE.md` (how it works) and `docs/IMPLEMENTATION_PLAN.md` (what to build next,
in which order). The original brief is `docs/HELOIS_MASTERPROMPT.md`.

## What this is

**Helios** is a Rust service that is a multi-stage AI agent **orchestrator and router** in one. It
offers an **OpenAI-compatible chat API** (`/v1/chat/completions`, streaming and non-streaming) where
the `model` field names a **Gravity Agent** instead of an LLM. Behind it, a configurable
**main orchestrator** model plans the work as a JSON plan of worker agents, Helios runs those agents
(each with only the MCP servers it was granted), waits for them, and the orchestrator summarises the
result back to the user in the voice of the selected Gravity Agent.

Neighbours (all snakeNet.org services, all local in development):

| Service | What Helios uses | How |
|---|---|---|
| **Gravity** (`~/Documents/workspace/apps/gravity`, Python) | Agents (system prompt, name), Skills, MCP Tool definitions; verifies the caller's `x-access-key` | gRPC `snakenet.gravity.v1` on `:50051`, metadata `x-snakenet-token` + `x-access-key` |
| **Singularity** (`~/Documents/workspace/apps/singularity`, Rust) | Chat history per project (one Qdrant collection `helios-project-<project>`), retrieval of earlier context | gRPC `singularity.v1.SingularityService` on `:8421` (`IngestDialog`, `Search`) |
| LLM providers | Hugging Face endpoints, OpenAI Codex CLI, Claude Code CLI, Google AI Studio | HTTP (OpenAI-compatible) or CLI subprocess |

## Commands (available once phase 0 of the plan is done)

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo run -p helios-server -- serve            # API + SPA on 127.0.0.1:8440
cargo run -p helios-server -- openapi          # print OpenAPI JSON (no services needed)
cargo run -p helios-server -- gen-key          # print a fresh HELIOS_SECRET_KEY
cargo test --workspace                         # unit tests
cargo test -p helios-core --test integration -- --ignored --test-threads=1   # live services
scripts/smoke-test.sh                          # end to end against a running server
cargo clippy --workspace --all-targets && cargo fmt --all --check
cd web && npm install && npm run build         # SPA → web/dist
```

Local services: PostgreSQL 18 at `localhost:5432` (database/role `helios`; **port 5440 is a
different PostgreSQL 16 — don't use it**), Gravity gRPC at `localhost:50051`, Singularity gRPC at
`localhost:8421`.

## Layout

`crates/helios-proto` (vendored `.proto` files of Gravity and Singularity + tonic clients, compiled
with `protox`) ← `crates/helios-core` (all logic) ← `crates/helios-api` (axum + utoipa: OpenAI
surface `/v1`, admin surface `/api/v1`) ← `crates/helios-server` (the `helios` binary).
`migrations/` (sqlx, embedded), `web/` (Vue SPA), `scripts/`, `docs/`.

## Rules

### Architecture
- **All business logic lives in `helios-core`** as methods on `Helios`. API handlers are thin
  adapters: parse input, call one core method, map the result/error.
- Core types exposed over HTTP derive `Serialize` + `utoipa::ToSchema`; field doc comments are
  user-facing documentation.
- All SQL lives in `helios-core/src/store/`. sqlx 0.9 only accepts `'static` SQL: never `format!`
  SQL; never `AssertSqlSafe`.
- Schema changes are **new** migration files; never edit an applied migration.
- Every outbound dependency (Gravity, Singularity, each provider kind, MCP transports, secret
  resolution) sits behind a trait in core, so tests use fakes and the orchestrator never knows
  which concrete provider it talks to.

### Chat API (the product surface — be careful)
- `/v1/*` speaks the OpenAI Chat Completions protocol: request/response/chunk shapes and the error
  shape `{"error": {"message", "type", "param", "code"}}`. A client that works against OpenAI must
  work against Helios with only `base_url`, `model` (= Gravity Agent id or name) and the key changed.
- `x-access-key` is mandatory and is **never stored or logged**; Helios only keeps an HMAC
  fingerprint (`user_fp`). It is forwarded to Gravity on every call and Gravity decides validity.
- `HELIOS_SNAKENET_TOKEN` is sent as `x-snakenet-token` on every Gravity call; never log it.
- A run lives independently of the HTTP request that started it (`RunManager`). A dropped
  connection never cancels a run; only an explicit stop does.

### Orchestrator
- The plan JSON is validated **in code** (`orchestrator/plan.rs`), never trusted because the prompt
  asked nicely: `agent_count == agents.len()`, `allowed_tools ⊆ discovered_tools`, every discovered
  tool exists in Gravity, `wait_for_agent` forms a DAG, at least one `blocks_task_completion`.
  One repair round with the validation errors, then the run fails with a traced decision.
- Every decision (complexity, model choice per agent, tool grants, validation outcome, repair,
  cancel, timeout) is written as a trace event. If it isn't in the trace, it didn't happen.

### Providers
- A provider kind = one module implementing `LlmProvider`, registered in `providers/registry.rs`
  with a `ProviderKindDescriptor` (credential fields, capabilities). Adding a kind must not touch
  the orchestrator.
- Credentials are encrypted at rest (AES-256-GCM, `HELIOS_SECRET_KEY`) and are **write-only** over
  the API (responses show `"••••<last4>"`).
- CLI providers (Claude Code, Codex) run sandboxed: no shell/file tools, only the MCP servers the
  plan granted, a throwaway working directory per call.

### MCP
- Gravity MCP Tool bodies are normalised by `mcp/spec.rs`; stdio servers are disabled unless
  `HELIOS_MCP_ALLOW_STDIO=true` (a catalog entry must never be able to run arbitrary commands by
  default). `${Nebula.<Tool>.<Key>}` placeholders go through `SecretResolver`, never into logs.

### API
- Every admin handler has `#[utoipa::path]` and is registered in `api_router()`; new paths go into
  the OpenAPI test. Admin errors use `ApiError` → `{"error": {"code", "message"}}`.
- Documentation surfaces are feature-toggled like Singularity: `HELIOS_FEATURE_OPENAPI`,
  `HELIOS_FEATURE_SWAGGER_UI` (implies OpenAPI), `HELIOS_FEATURE_SPA`, `HELIOS_FEATURE_MEMORY`.

### Configuration
- Every setting is a `HELIOS_*` env var parsed in `core/src/config.rs` with a default that works
  against the local services (secrets excepted). Adding one: update `.env.example` **and**
  `docs/ARCHITECTURE.md` §9 in the same change.

### SPA
- Follows the snakeNet.org **Frontend Design Guideline** (Gravity article
  `1d562fcc-e3e0-44f8-950e-27ac1352aef3`, load via the `gravity` MCP server) with Helios's choices in
  `docs/DESIGN_GUIDELINE.md`. Design changes need explicit user confirmation.
- Vue 3 + Tailwind v4 + shadcn-vue (vendored in `web/src/components/ui/`), Phosphor icons bold,
  Raleway self-hosted, no CDN assets. API calls only through `src/lib/api.js`.

### Process
- Work in the phases of `docs/IMPLEMENTATION_PLAN.md`; each phase ends with green unit,
  integration and smoke tests, clippy clean, and updated docs (this file's decision log,
  ARCHITECTURE.md, the topic doc the phase touched).
- Keep files focused; module-level `//!` docs explain *why*, not just *what*.

## Decision log

| date | decision | why |
|---|---|---|
| 2026-12-04 | Cargo workspace proto / core / api / server, same shape as Singularity | one logic layer, thin surfaces; the vendored protos compile once |
| 2026-12-04 | axum 0.8 + utoipa 6 + vendored Swagger UI; tonic clients from `protox` (no `protoc`) | identical toolchain to Singularity |
| 2026-12-04 | Singularity is reached via its gRPC API (`IngestDialog`, `Search`); collection `helios-project-<project>` | brief requires gRPC; `IngestDialog` is designed for transcripts (re-send replaces) |
| 2026-12-04 | `model` = Gravity Agent id or name; `GET /v1/models` lists the caller's visible Agents | OpenAI clients pick "models" from that list without changes |
| 2026-12-04 | `Authorization: Bearer <key>` accepted as an alias of `x-access-key` | most OpenAI clients cannot set custom headers |
| 2026-12-04 | Project from `x-helios-project` / `metadata.helios_project`, else `HELIOS_DEFAULT_PROJECT`; chat from `x-helios-chat-id`, else derived | the OpenAI protocol has no project/chat concept |
| 2026-12-04 | Runs are background tasks decoupled from HTTP; requests subscribe to run events | status/stop questions must work while a run is active; dropped connections must not lose work |
| 2026-12-04 | Plan schema keeps the brief's `wait_for_agent`, adds `blocks_task_completion`; accepts `depends_on` / `waits_for_agents` as aliases | the brief's rules and example used different names |
| 2026-12-04 | Orchestrator protocol text optionally loaded from a Gravity Skill, built-in fallback; enforcement always in code | answers the brief's "Skill instead of system prompt?" — editable without a release, safe without it |
| 2026-12-04 | Worker model = orchestrator model unless settings name a worker model; `requires_uncensored` picks the configured uncensored model | brief only defines the orchestrator model and a censored flag |
| 2026-12-04 | stdio MCP servers off by default; Nebula placeholders resolved from `HELIOS_NEBULA__<TOOL>__<KEY>` env vars until a Nebula client exists | catalog content must not equal remote code execution |
| 2026-12-04 | Admin surface (`/api/v1`, SPA) guarded by `HELIOS_ADMIN_TOKEN`; open when empty (local dev) | it stores provider credentials; the brief defines no admin auth |
| 2026-12-04 | Provider credentials AES-256-GCM encrypted in PostgreSQL, write-only over the API | credentials must be "addable and savable", never readable back |
| 2026-12-04 | Traces are a product feature: `trace_events` table + Traces page, plus structured `tracing` logs | brief: every interaction and decision traceable per user/project/chat |
| 2026-12-04 | Palette "Photosphere": gold primary, prominence-orange flare, solar-wind periwinkle halo — **provisional** | mix of Gravity (blue/violet) and Singularity (violet/amber) shifted towards a star; awaits confirmation |

## Open items

- Confirm the provisional palette (`docs/DESIGN_GUIDELINE.md`).
- Spikes listed in `docs/IMPLEMENTATION_PLAN.md` §Spikes: quota sources for Claude Code / Codex,
  Hugging Face credit balance, Nebula secret resolution API.
- Gravity's gRPC catalog has no "who am I" call; `user_fp` is a key fingerprint, not a person.
