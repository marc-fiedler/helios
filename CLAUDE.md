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
| **Gravity** (`~/Documents/workspace/apps/gravity`, Python) | the caller's identity and entitlements (`Identity.WhoAmI`), Agents (system prompt, name, picture), Skills, MCP Tool definitions; verifies the caller's `x-access-key` | gRPC `snakenet.gravity.v1` on `:50051`, metadata `x-snakenet-token` + `x-access-key` |
| **Singularity** (`~/Documents/workspace/apps/singularity`, Rust) | Memory per conversation (one Qdrant collection each, named by project + conversation id): identity and turn loops, retrieval of earlier context | gRPC `singularity.v1.SingularityService` on `:8421` (`IngestDialog`, `Search`, `DeleteDialog`, `DeleteProject`) |
| LLM providers | Hugging Face endpoints, OpenAI Codex CLI, Claude Code CLI, Google AI Studio | HTTP (OpenAI-compatible) or CLI subprocess |

## Commands

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo run -p helios-server -- serve            # API + SPA on 127.0.0.1:8440
cargo run -p helios-server -- openapi          # print OpenAPI JSON (no services needed)
cargo run -p helios-server -- gen-key          # print a fresh HELIOS_SECRET_KEY
cargo test --workspace                         # unit tests
scripts/test-live.sh                           # also the #[ignore] tests (PostgreSQL; docs/HOW_TO_TEST.md)
scripts/dev-stack.sh                           # server + stand-ins for Gravity and Singularity
scripts/smoke-test.sh                          # end to end against a running server
cargo clippy --workspace --all-targets --all-features -- -D warnings && cargo fmt --all --check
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
| 2026-12-04 | stdio MCP servers off by default; Nebula placeholders resolved from `HELIOS_NEBULA__<TOOL>__<KEY>` env vars until a Nebula client exists | catalog content must not equal remote code execution |
| 2026-12-04 | Admin surface (`/api/v1`, SPA) guarded by `HELIOS_ADMIN_TOKEN`; open when empty (local dev) | it stores provider credentials; the brief defines no admin auth |
| 2026-12-04 | Provider credentials AES-256-GCM encrypted in PostgreSQL, write-only over the API | credentials must be "addable and savable", never readable back |
| 2026-12-04 | Traces are a product feature: `trace_events` table + Traces page, plus structured `tracing` logs | brief: every interaction and decision traceable per user/project/chat |
| 2026-12-04 | Palette "Photosphere": gold primary, prominence-orange flare, solar-wind periwinkle halo — **provisional** | mix of Gravity (blue/violet) and Singularity (violet/amber) shifted towards a star; awaits confirmation |
| 2026-12-05 | Orchestrator and API tests need PostgreSQL and are `#[ignore]`d; every other dependency is an in-process fake | the store is concrete SQL, not a trait; a second in-memory store would test the fake, not Helios |
| 2026-12-05 | A resent history only truncates the stored transcript on a regenerate or an edited user turn; other differences append what is unknown | status questions land in a chat before a long run's answer: strict position matching deleted that answer on the next turn |
| 2026-12-05 | `logprobs: false` and `modalities: ["text"]` are accepted; the usage chunk of a stream is separate, with empty `choices` | OpenAI compatibility: SDKs send these, and OpenAI streams usage that way |
| 2026-12-05 | Legacy SSE MCP servers are "not mountable" | rmcp 3.9 has no SSE client transport |
| 2026-12-05 | A granted MCP server that cannot be used fails that agent | a worker without its data would invent it |
| 2026-12-05 | Every agent failing still ends in a synthesis with `completed_with_errors` | ORCHESTRATOR §6.2 and §8; the state diagram said `failed` |
| 2026-12-05 | CLI providers: no function calling. The planner gets the MCP catalog in its prompt; control turns answer with a JSON verdict; client tools are not offered (`decision.client_tools_unsupported`) | the CLIs run their own tool loop and cannot call Helios's functions |
| 2026-12-05 | `helios_cancel_run` needs a quote of the user's message that contains a stop word | the model detects intent; this only stops a confused model from destroying work |
| 2026-12-05 | Claude Code runs with `--tools ""`; Codex with its shell, exec, app and plugin features disabled but `code_mode_host` on | spikes S1/S2: no file access either way, and Codex reaches MCP through code mode |
| 2026-12-05 | `${Nebula…}` placeholders in **private** MCP Tools are refused | a Tool body picks both the secret and the server it is sent to; a caller sees their own private Tools |
| 2026-12-05 | `/v1` accepts the caller's `x-snakenet-token` (replaces the configured one for Gravity) and serves Agent pictures at `/v1/models/{model}/picture` from `HELIOS_GRAVITY_WEB_URL` | the Horizon desktop client holds both Gravity credentials and talks only to Helios |
| 2026-12-05 | No `NebulaSecretResolver` yet | spike S4: mapping and trust model need an owner's decision |
| 2026-12-05 | Stored messages, titles, plans, answers and suspended state are redacted (hashes are of the original); `rmcp` logging is capped at `warn` | the redaction audit found vault values in titles and, at debug level, tool arguments in logs |
| 2026-12-05 | Added `DELETE /api/v1/orchestrator`, `HELIOS_MAX_RUNS_PER_USER` (3) and the run endpoints' own auth | reset for the smoke test; hardening; CHAT_API §6 needs callers to see their runs |
| 2026-12-05 | Quotas: Claude from its calls, Codex polled through `codex app-server` (Hugging Face: see the billing API row below) | spikes S1–S2 |
| 2026-12-05 | No worker or uncensored model setting: agents get any available model of any provider (not suspended, provider has credits/usage), least recently used first. Replaces the 2026-12-04 worker model rule | the user wants no choice to make; a flag on a model must be enough |
| 2026-12-05 | Hugging Face credits come from the Hub billing API; only a prepaid balance of 0 counts as used up | postpaid accounts are billed beyond their balance |
| 2026-12-05 | CLI authentication `none` (default) replaces `login`: Helios passes no credentials | the two would have behaved the same |
| 2026-12-05 | CLI providers list their real models (Codex `model/list` on `app-server`, Claude Code the SDK `initialize` request; no model call); "Add model" offers them as a dropdown. Replaces the hardcoded `suggested_models` | typed ids were error-prone and the suggestions went stale |
| 2026-12-05 | Memory is one Singularity dialog per answered turn loop (`<chat>/<seq>`), chained with `previous`, grouped by the plan's new `topics` (per user), with request and answer pictures sent as bytes; `memory_turns` records what was uploaded. Replaces re-sending the whole transcript | the user wants only full request/response loops, linked by order and topic, with pictures through Singularity's image pipeline; topics come from the planning call, so no extra model call |
| 2026-12-05 | Web picture addresses in messages are not downloaded for memory | a model or client chooses the URL; fetching it from the server would be SSRF |
| 2026-12-05 | No tokens/s below a 250 ms generation window (and a migration clears old ones) | answers delivered in one burst measured 143 000 tok/s and dominated the averages |
| 2026-12-05 | Models are designated with purposes (text/image/audio/video) and complexity levels (low/medium/high); the plan classifies every agent (`solver_purpose`, `solver_complexity`) and only a model designated for exactly both may serve it, else `no_suitable_model`. New and existing models default to text at all levels. Refines the 2026-12-05 "no worker model" rule | the user wants work routed by kind and difficulty, never to a lower or higher level; the default keeps existing setups working |
| 2026-12-05 | Pictures, video and audio from model responses and MCP tool results reach chat clients as `delta.images` / `videos` / `audios` (`message.…`) with `data:` URLs. Web addresses in those media fields are downloaded by Helios: public `https` only, pinned DNS, no redirects, size-capped. Narrows the memory rule \"web picture addresses are not downloaded\", which still holds for message text and memory | the user wants media from any model and provider rendered in Horizon, which only talks to Helios |
| 2026-12-05 | Hugging Face HTTP 503 is retried 5 times, waiting 10 s longer each time (10–50 s), and reported only if the last retry fails | a 503 usually means the endpoint is being woken up; other providers keep the single quick retry |
| 2026-12-06 | Workers wake one model at a time: the orchestrator's model first, then the most recently used; the next candidate only when a call fails or is silent for `HELIOS_MODEL_RESPONSE_TIMEOUT_SECS` and nothing was produced yet; failed models go last for 5 minutes; one sleeping model is woken at a time process-wide. Replaces the least-recently-used rotation of 2026-12-05 | rotation spread five simple agents over five endpoints and woke them all; the user wants warm models reused |
| 2026-12-06 | Workers receive only their task, the results they wait for, their granted MCP tools and (text) attached pictures: no user request, history, memory, persona, plan or client tools. A SIMPLE request is answered directly only by the orchestrator's model for text; anything else is delegated and rephrased by a synthesis call | an image model was sent the persona, the chat and shell tools and role-played instead of drawing; the user wants workers streamlined and unaware of the wider plan |
| 2026-12-06 | Hugging Face `image` agents use `/images/generations` with `{model, prompt, response_format: "b64_json"}` only | that is the request shape Hugging Face picture endpoints expect |
| 2026-12-06 | After the orchestrator's model and those that answered in the last 10 minutes, candidates are ordered idle before busy, then by success record (successes+1)/(successes+errors+2). Replaces "most recently used ever, then by name" | the user wants the next model picked by availability and reliability |
| 2026-12-06 | Pictures delivered to the client are stored with the answer (`message_pictures`, cascading on regenerate/edit) and uploaded to Singularity as pictures of that turn, where they are captioned and image-embedded | they reached the client as files outside the message text, so memory never saw them |
| 2026-12-06 | Projects and conversations are owned by the Gravity user (`Identity.WhoAmI`); owners manage, Gravity admins see everything but change nothing of others (they may delete ownerless legacy projects). Management API under `/v1` with the access key. Replaces global projects named by header and chat ids derived from the first message | requested; Horizon will manage them with the key it chats with; least privilege for admins |
| 2026-12-06 | One Singularity collection per conversation, named `<project id><conversation id>` (64 hex, Singularity's limit, so no prefix); context is read from the active conversation only. `HELIOS_DEFAULT_PROJECT` and `HELIOS_PROJECT_COLLECTION_PREFIX` removed | requested: memory always refers to the current conversation |
| 2026-12-06 | Requests without a chat id go to the user's active conversation (created as "First Project" / "First Conversation"); history reconciliation matches from any offset and never wipes what a client does not know | one conversation now receives clients' fresh histories; the old truncate-on-mismatch rule would have deleted it |
| 2026-12-06 | The project's Agent overrides `model`; a project without one adopts the request's. An orchestrator Agent replaces the orchestrator settings' system prompt, not its model | requested; keeps clients that only know `model` working |
| 2026-12-06 | Identity memory (`identity` dialog: Agent name, description, system prompt, picture; username) per conversation, replaced via `DeleteDialog` + `IngestDialog` when its fingerprint changes; collection deletions are queued in PostgreSQL and retried | the Agent must know itself and the user; a Singularity outage must neither keep an old picture nor leak a deleted collection |
| 2026-12-06 | `DELETE /api/v1/traces` (Traces page, confirmed) deletes finished runs with all call logs and trace events; conversations and memory stay, and turns whose run was purged are not re-uploaded to Singularity | requested log reset. Run rows also hold a turn's topics and speaker, so a re-upload would have overwritten memory with less |
| 2026-12-06 | Deleting a conversation or project also deletes its trace events, and events for a deleted conversation are never written; everything else cascades from `chats`, the Singularity collection is queued | requested: nothing may be left over. New tables holding conversation data need a cascading foreign key or a line in `delete_chat` and `delete_project` |
| 2026-12-06 | A directly answered SIMPLE request gets the Agent's system prompt without the plan's `system_prompt` ("## Your task") | the planner writes it under the orchestrator's instructions; a persona there overrode the selected Agent's |

## Open items

- Only the pictures of answers are stored (for memory); video and audio are not. An answer delivered later (client gone) and the Chats pages have the text only. Generation APIs outside chat completions (images/speech/video endpoints, Gemini native) are not called.
- Only Hugging Face `image` agents use a media API; audio and video purposes, and images on other provider kinds, are still chat calls.
- Confirm the provisional palette (`docs/DESIGN_GUIDELINE.md`).
- **Secrets and trust:** anyone who can publish an internal or public MCP Tool in Gravity can have a
  `${Nebula…}` secret sent to a server of their choice. Decide on an allowlist before relying on it
  (`docs/spikes/S4-nebula.md`).
- Verify against a real Gravity, Singularity, Hugging Face and Google AI Studio account, and the CLI
  auth modes other than `login` (`docs/HOW_TO_TEST.md`).
- `docs/HELOIS_MASTERPROMPT.md` (the original brief) is referenced but not in the repository.
- Memory keeps turns that an edit removed, until the conversation is deleted.
- Runs and traces are still grouped by `user_fp` (key fingerprint); projects by Gravity user id.
- The SPA has no pages for projects (Horizon manages them through `/v1`). A transcript does not return stored answer pictures.
- Stored messages are redacted but hashed from the original: a client resending a reopened transcript with a redacted user turn makes `reconcile` replace the stored turns from there.
- `tests/runs.rs` is flaky under load (a run still `synthesizing` when checked); seen before 2026-12-06's changes too.
