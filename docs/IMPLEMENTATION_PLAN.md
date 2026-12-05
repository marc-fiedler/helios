# Helios — Implementation Plan

> **Status 2026-12-05:** phases 0–16 are implemented. Where they differ from this plan, the
> decision log in `CLAUDE.md` and the topic docs say how. This file is kept as the build record.

Written for an implementing agent (Claude Sonnet) working phase by phase. Each phase is small,
ends green, and leaves a working service. Do them **in order**; a phase may only start when the
previous one meets its acceptance criteria.

## 0. How to work this plan

1. Read `CLAUDE.md`, then `docs/ARCHITECTURE.md`, then the topic doc named in the phase.
2. Implement only the phase's tasks. Do not build ahead (no "while I'm here" features).
3. Every phase ends with all of:
   - `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean;
   - `cargo test --workspace` green; ignored live tests green if the phase touches Gravity,
     Singularity or providers (`--ignored --test-threads=1`);
   - `scripts/smoke-test.sh` green against a running server (from phase 3 on);
   - `cd web && npm run build` green (from phase 0 on);
   - docs updated: the phase's topic doc where reality differs from the plan, `CLAUDE.md` decision
     log for any decision you had to make, `.env.example` + ARCHITECTURE §9 for new settings.
4. When the code and a doc disagree, fix the doc in the same change — never leave drift.
5. When a phase needs a decision the docs don't cover, pick the option that keeps the OpenAI
   compatibility and the security rules intact, record it in the decision log, and mention it in
   the phase summary. Stop and ask only when it changes user-visible behaviour of the chat API or
   the design.
6. A spike (§2) produces a short Markdown note in `docs/spikes/` and **no production code**.

### Reference implementations next door

| Need | Look at |
|---|---|
| workspace layout, config, `Store::connect` (creates the DB), axum + utoipa + Swagger, feature toggles, SPA serving, smoke test | `~/Documents/workspace/apps/singularity` (`crates/singularity-server`, `singularity-api`, `singularity-core/src/config.rs`, `scripts/smoke-test.sh`) |
| protox + tonic build script | `singularity/crates/singularity-grpc/build.rs` |
| SPA shell (App.vue rail, router, PageHeader, PageContainer, api.js, toasts, SVG charts) | `singularity/web/src` |
| Gravity gRPC semantics | `gravity/docs/GRPC.md`, `gravity/src/gravity/grpc_api/catalog.proto` |

## 1. Phase overview

```mermaid
flowchart LR
    P0["0 Scaffold"] --> P1["1 Store + crypto"]
    P1 --> P2["2 Providers admin"]
    P2 --> P3["3 HTTP providers"]
    P1 --> P4["4 Gravity + /v1/models"]
    P3 --> P5["5 Passthrough chat"]
    P4 --> P5
    P5 --> P6["6 Traces v1"]
    P6 --> P7["7 Memory"]
    P6 --> P8["8 Planning + SIMPLE"]
    P8 --> P9["9 MCP runtime"]
    P9 --> P10["10 Run engine"]
    P10 --> P11["11 Control turns"]
    P10 --> P12["12 CLI providers"]
    P11 --> P13["13 Client tools"]
    P10 --> P14["14 Stats + quotas"]
    P14 --> P15["15 Dashboard"]
    P15 --> P16["16 Hardening"]
    S1(["S1 Claude Code"]) -.-> P12
    S2(["S2 Codex"]) -.-> P12
    S3(["S3 HF credits"]) -.-> P14
    S4(["S4 Nebula"]) -.-> P16
```

| # | Phase | Topic doc | Visible result |
|---|---|---|---|
| 0 | Scaffold | ARCHITECTURE | `helios serve` with health, OpenAPI, Swagger, themed empty SPA |
| 1 | Store, config, crypto | ARCHITECTURE §6, §9 | migrations, encrypted secrets, fingerprints |
| 2 | Providers admin | PROVIDERS §3–5 | Providers page: CRUD providers + models, censored flag |
| 3 | HTTP providers | PROVIDERS §2.1–2.2 | test connection, discover models, metered calls |
| 4 | Gravity client | INTEGRATIONS §1–2 | `/v1/models` lists Agents for an access key |
| 5 | Passthrough chat | CHAT_API | OpenAI clients chat with an Agent persona (no planning yet) |
| 6 | Traces v1 | OBSERVABILITY | every request traceable, Traces list + detail |
| 7 | Memory | INTEGRATIONS §3 | chats land in `helios-project-<p>`, context retrieved |
| 8 | Planning + SIMPLE | ORCHESTRATOR §3–5 | plans validated, SIMPLE runs execute |
| 9 | MCP runtime | INTEGRATIONS §4 | workers call MCP servers from Gravity |
| 10 | Run engine | ORCHESTRATOR §6, §8 | COMPLEX runs: ack, DAG workers, synthesis, waterfall |
| 11 | Control turns | ORCHESTRATOR §7, CHAT_API §6 | ask for status / stop in chat; pending delivery |
| 12 | CLI providers | PROVIDERS §2.3–2.5 | Claude Code + Codex as providers |
| 13 | Client tools | CHAT_API §7 | OpenAI tool calls round-trip |
| 14 | Stats + quotas | PROVIDERS §6 | provider cards with tokens 24h/7d, quotas |
| 15 | Dashboard | OBSERVABILITY §7 | Dashboard page |
| 16 | Hardening | all | retention, redaction tests, limits, Docker, docs pass |

## 2. Spikes (do them when their phase comes up, or earlier in parallel)

| Spike | Question | Output |
|---|---|---|
| **S1** Claude Code CLI | Exact flags of the installed `claude` for: non-interactive JSONL streaming, system prompt replace vs append, MCP config + strict mode, allow/deny tool lists, max turns, structured output. Where do token usage and **session/weekly rate-limit usage + reset times** appear (stream events, a status command, files under `~/.claude`)? How does `CLAUDE_CODE_OAUTH_TOKEN` behave? | `docs/spikes/S1-claude-code.md` with captured sample output (redacted) and the command line Helios will use |
| **S2** Codex CLI | Same for `codex exec --json`: event types, usage fields, where `rate_limits` (primary/secondary window `used_percent`, reset) appear, how to set a system/developer instruction, `--output-schema`, MCP servers via `-c mcp_servers.*`, `--sandbox read-only` effect on MCP | `docs/spikes/S2-codex.md` |
| **S3** HF credits | Is there an API that returns remaining credits / spend for a token (account billing endpoint), and for which account types? | `docs/spikes/S3-hf-credits.md`; if none: the card shows "unknown" permanently and the doc says so |
| **S4** Nebula secrets | Can Helios resolve `${Nebula.<Tool>.<Key>}` through Nebula (API, auth model)? | `docs/spikes/S4-nebula.md` + interface sketch for `NebulaSecretResolver` |

## 3. Test strategy (applies to every phase)

```mermaid
flowchart TB
    subgraph unit["cargo test (no services)"]
        u1["pure logic: plan validation, DAG, spec normalisation,<br/>prompt assembly, SSE chunking, crypto"]
        u2["core with fakes: FakeCatalog · FakeMemory ·<br/>ScriptedProvider · FakeMcpServer"]
        u3["api tests: tower::ServiceExt::oneshot on the router<br/>with an in-memory core (fakes)"]
    end
    subgraph live["cargo test -- --ignored (local services)"]
        l1["PostgreSQL 18 :5432 db helios_test"]
        l2["Gravity :50051 (HELIOS_TEST_ACCESS_KEY)"]
        l3["Singularity :8421"]
    end
    subgraph smoke["scripts/smoke-test.sh (running server)"]
        s1["scripts/mock-openai.py — OpenAI-compatible<br/>mock returning scripted plans/answers"]
        s2["curl /health, /openapi.json, /v1/models,<br/>/v1/chat/completions (stream + non-stream)"]
    end
```

- **ScriptedProvider** (test-only, `helios-core/src/providers/scripted.rs` behind `#[cfg(any(test,
  feature = "testing"))]`): returns pre-programmed `ChatEvent` sequences keyed by call purpose and
  call index; asserts on the received `ChatCall`. This makes the whole orchestrator loop testable
  without network.
- **FakeCatalog / FakeMemory**: in-memory implementations of the `Catalog` and `Memory` traits.
- **Fake Gravity gRPC server** for api-level auth tests: a tonic server implementing
  `AgentCatalog`/`McpToolCatalog`/`SkillCatalog` over fixtures, started on an ephemeral port.
- **mock-openai.py** (stdlib only, `python3 -I`): `/v1/models`, `/v1/chat/completions` with SSE;
  answers depend on a marker in the system prompt (plan / ack / worker / synthesis) so the smoke test
  can drive a COMPLEX run end to end via a `huggingface` provider pointed at it.

---

## Phase 0 — Scaffold

**Goal**: an empty but complete service skeleton identical in shape to Singularity.

Tasks:
1. `Cargo.toml` workspace (`resolver = "3"`, edition 2024, rust-version 1.90) with members
   `crates/helios-proto`, `helios-core`, `helios-api`, `helios-server`. Copy Singularity's
   `[workspace.dependencies]` pins for tokio, axum, tower, tower-http, reqwest, serde, serde_json,
   utoipa, utoipa-axum, utoipa-swagger-ui, schemars, sqlx, uuid, chrono, thiserror, anyhow, dotenvy,
   clap, tracing, tracing-subscriber, tonic, tonic-prost, tonic-prost-build, prost, prost-types,
   protox. Add: `tokio-util`, `futures`, `async-stream`, `aes-gcm`, `hmac`, `sha2`, `base64`, `hex`,
   `rand`, `rmcp` (client features: `client`, `transport-streamable-http-client`,
   `transport-child-process`, `transport-sse-client` — verify feature names against the rmcp version
   Singularity uses), `eventsource-stream` (SSE parsing for providers).
2. `helios-proto`: copy both `.proto` files (see INTEGRATIONS §1), `build.rs` like Singularity's but
   compiling both protos for **clients only** (`build_server(false)` except under the `testing`
   feature, which also builds Gravity's server traits for the fake server). Re-export modules
   `gravity::v1` and `singularity::v1`.
3. `helios-core`: `config.rs` (all §9 variables, defaults, validation; secrets optional at this
   stage), `lib.rs` with `Helios::new(config)` and `status()`.
4. `helios-api`: `api_router()` with `/health`, `/api/v1/status`; OpenAPI doc struct; Swagger UI;
   feature toggles; `ApiError`. OpenAPI test asserting the path list.
5. `helios-server`: `helios serve | openapi | gen-key` (clap), tracing init (`HELIOS_LOG_FORMAT`),
   SPA static serving from `web/dist` with backend prefixes (`/v1`, `/api`, `/health`, `/openapi.json`,
   `/swagger-ui`) never falling through to `index.html`; placeholder page when `web/dist` is missing.
6. `web/`: copy Singularity's Vite/Tailwind v4/shadcn-vue setup and shell (`App.vue` rail + router,
   `PageContainer`, `PageHeader`, `Breadcrumbs`, `Toaster`, `lib/api.js`), apply the Helios tokens
   from DESIGN_GUIDELINE §3–5, `nav.js` with the five entries of §7, empty views
   (Dashboard/Providers/Orchestrator/Traces) using the guideline's empty-state pattern, favicon logo.
7. `.env.example`, `.gitignore` (target, web/node_modules, web/dist, .env), `README.md` quick start,
   `docs/HOW_TO_TEST.md` (copy Singularity's structure), `scripts/smoke-test.sh` (health + OpenAPI).

Tests: config parsing (defaults, invalid values), OpenAPI path list, SPA fallthrough rules (backend
prefix → JSON 404, other paths → index.html).

Acceptance: `cargo run -p helios-server -- serve` shows the themed SPA at `http://127.0.0.1:8440`,
Swagger at `/swagger-ui`, `/health` → 200. Screenshot the SPA for the user to confirm the palette.

## Phase 1 — Store, config, crypto

**Goal**: persistence and secret handling, no features yet.

Tasks:
1. `store/mod.rs`: `Store::connect` creating database `helios` when missing (port Singularity's),
   running embedded migrations.
2. Migration `…_init.sql`: all tables of ARCHITECTURE §6 with constraints: `providers.kind` CHECK,
   unique `lower(providers.name)`, unique `(provider_id, model_id)`, `orchestrator_settings.id = 1`
   CHECK, unique `lower(projects.name)`, `messages (chat_id, seq)` unique, indexes on
   `trace_events (run_id, id)`, `(chat_id, ts)`, `(user_fp, ts)`, `(project_id, ts)`,
   `llm_calls (model_id, started_at)`, `runs (chat_id, started_at)`, `runs (status)`.
3. `crypto.rs`: `SecretBox` (AES-256-GCM, random nonce, `nonce || ciphertext`), `fingerprint(key)`
   (HMAC-SHA256 → 16 bytes hex), key loading from `HELIOS_SECRET_KEY` (base64, 32 bytes) —
   `serve` refuses to start without it, with a message pointing at `helios gen-key`.
4. `HELIOS_SNAKENET_TOKEN` required for `serve` (clear startup error).
5. `/api/v1/status` reports Postgres reachability and migration version.

Tests: crypto round trip, tamper detection, wrong key fails, fingerprint stable + key-dependent;
live: migrations apply on an empty database twice (idempotent startup).

## Phase 2 — Providers admin (no LLM calls yet)

**Goal**: operators can add/edit/delete providers and models.

Tasks:
1. `providers/registry.rs` with `ProviderKindDescriptor` for the four kinds (fields per PROVIDERS §2;
   capabilities); `LlmProvider` trait defined but unimplemented except a `NotYet` stub.
2. `store/providers.rs` + core methods: create/list/get/update/delete provider, add/edit/remove
   model; write-only secrets with `{set, hint}` (PROVIDERS §4); delete refused while referenced by
   `orchestrator_settings`.
3. Admin auth middleware: `HELIOS_ADMIN_TOKEN` bearer on `/api/v1/*` (except `/api/v1/status`);
   warning log when empty.
4. API routes of PROVIDERS §5 except `test`, `discover`, `stats`; utoipa docs; OpenAPI test updated.
5. SPA Providers page: provider card grid (identity cards), "Add provider" dialog rendering fields
   from `/api/v1/provider-kinds`, provider detail with a models table (`censored` as a Badge, edit
   dialog with a Switch for censored/enabled), delete via AlertDialog (destructive tier). SPA admin
   token prompt (`LoginView`) when the API answers 401.

Tests: secrets never appear in any response (serialize every DTO, assert no plaintext), update
without secret keeps it, empty string clears, duplicate names case-insensitive, CHECK constraints.

## Phase 3 — HTTP providers (Hugging Face, Google AI Studio)

**Goal**: real LLM calls through a metered provider abstraction.

Tasks:
1. `providers/openai_compat.rs`: chat (non-stream + SSE stream), tools, `response_format`, usage
   (request `stream_options.include_usage`), error mapping (401/403/404/429/5xx), one retry with
   backoff for 429/5xx/connect errors, cancellation via `CancellationToken`.
2. `providers/huggingface.rs`, `providers/google_ai_studio.rs` on top (model listing per PROVIDERS
   §2.1/2.2).
3. `providers/metered.rs`: wraps any provider; measures TTFT, latency, tokens, tok/s; writes
   `llm_calls`. (Trace events come in phase 6 — leave a `Tracer` hook that is a no-op for now.)
4. Endpoints `POST /providers/{id}/test` and `/models/discover`; SPA: "Test connection" button
   (toast with latency), "Discover models" dialog with checkboxes + censored switch per row.
5. `scripts/mock-openai.py` and smoke test: create an HF provider pointing at the mock, discover
   models, test connection.

Tests: SSE parsing incl. split lines and `[DONE]`, tool-call delta assembly across chunks, usage on
final chunk, retry policy, cancellation drops the request; live (ignored, needs keys in env):
one tiny call per real provider.

## Phase 4 — Gravity client and `/v1/models`

**Goal**: authenticated access to Gravity; Agents appear as models.

Tasks:
1. `gravity.rs`: `Catalog` trait (`get_agent`, `search_agents`, `discover_mcp_tools`,
   `get_mcp_tool`, `get_skill`) taking a `Caller { access_key, user_fp }`; tonic implementation
   with both metadata entries, deadlines, status mapping (INTEGRATIONS §2.4), TTL cache (§2.3).
2. `auth.rs`: extract the access key (`x-access-key`, else `Authorization: Bearer`), build `Caller`.
   The key lives only in the request extension, never in a struct that is logged (`Debug` impl
   redacts).
3. `/v1/models` and `/v1/models/{model}` (CHAT_API §3) with OpenAI error shape.
4. Fake Gravity tonic server (testing feature) for api tests.

Tests: missing key → 401 OpenAI-shaped; fake server returning `UNAUTHENTICATED`/`PERMISSION_DENIED`/
`NOT_FOUND` maps correctly; cache hit/miss/negative TTL; `Debug` of `Caller` contains no key;
live (ignored): list Agents with `HELIOS_TEST_ACCESS_KEY`.

## Phase 5 — Passthrough chat

**Goal**: the OpenAI surface works end to end with the Agent persona, **without** planning. This
is the first usable Helios.

Tasks:
1. `chat/types.rs`: OpenAI request/response/chunk types (serde + utoipa), lenient on unknown fields;
   validation of CHAT_API §4.1 (n, unsupported params).
2. Orchestrator settings: store + `GET/PUT /api/v1/orchestrator` (ORCHESTRATOR §1, all fields; only
   model + prompt used now) + SPA Orchestrator page (provider select → model select, prompt
   textarea, worker/uncensored model selects filtered by `censored = false`, protocol skill input,
   sticky island Save/Discard, Ctrl/Cmd+S).
3. `projects.rs`: project resolution + name validation + collection name; chat resolution
   (header/metadata/derived UUIDv5, CHAT_API §5); messages persisted (only new turns).
4. `POST /v1/chat/completions`: Gravity `get_agent` → single call to the orchestrator model with
   system = Agent prompt (+ client system messages as "client instructions"), client history,
   sampling params; stream (SSE chunks, `[DONE]`, keep-alives, mid-stream error event) and
   non-stream; response headers `x-helios-*`; 503 `not_configured` without settings. Implemented as
   `Helios::chat()` returning a `RunEvent` stream — the same stream type phase 10 will produce, so
   the handler never changes again.
5. Smoke test: non-stream and stream chat through the mock provider; check `[DONE]`, headers, and
   that the official `openai` Python client (if installed) can parse the stream.

Tests: chunk serialization matches OpenAI's field names exactly (snapshot), derived chat id stable,
project name validation (49-char limit, alphabet, case-insensitive reuse), only new messages stored
on a resent history.

## Phase 6 — Traces v1

**Goal**: everything that happens is traceable; the Traces page exists.

Tasks:
1. `trace.rs`: `Tracer` (bounded channel → batch writer), `RunTrace` handle with `span()`,
   `event(kind, payload)`, `decision(kind, payload)`; content policy (OBSERVABILITY §4); redactor
   with the run's known secrets.
2. Create a `runs` row for every chat request (status lifecycle simplified: `running` →
   `completed`/`failed`); emit the events available so far (`request.received`,
   `gravity.agent_loaded`, `project.resolved`, `chat.resolved`, `llm.request`, `llm.response`,
   `run.finished`, `error`). Wire the metered provider's hook.
3. `tracing` spans with correlation fields (OBSERVABILITY §1).
4. API: `/api/v1/traces` (filters, cursor paging), `/api/v1/traces/{run_id}`,
   `/api/v1/chats/{chat_id}`.
5. SPA Traces list (table, search with clear button, filters) and run detail v1 (summary tiles,
   event log, LLM call side panel). Waterfall comes in phase 10.

Tests: redactor removes secrets from nested JSON and strings; content policy truncation; filter
queries (user/project/chat/status); batching flushes on shutdown.

## Phase 7 — Singularity memory

**Goal**: chat history lands in Singularity and earlier context is retrieved.

Tasks:
1. `memory.rs`: `Memory` trait (`ingest_dialog`, `search`) + tonic implementation (INTEGRATIONS §3),
   raise the client's decoding limit for large responses.
2. Memory writer task: debounce per chat, full transcript, retries with backoff, trace events.
3. Context retrieval before the model call (passthrough now, planning later), filtered by the
   `user:` label and excluding the current chat.
4. `HELIOS_FEATURE_MEMORY`, `HELIOS_MEMORY_HITS`; `/api/v1/status` shows Singularity reachability.

Tests: transcript building (speaker names, tool-call notes, timestamps), debounce coalesces, retry
schedule, Singularity down → chat still works (trace `memory.skipped`); live (ignored): ingest a
dialog into `helios-project-helios-test`, search finds it.

## Phase 8 — Planning and SIMPLE runs

**Goal**: the orchestrator plans every request; SIMPLE plans execute inline.

Tasks:
1. `orchestrator/plan.rs`: types with serde aliases, schemars JSON Schema, `validate()` collecting
   all errors (ORCHESTRATOR §4.3), Kahn topological order helper.
2. `orchestrator/protocol.rs` + `protocol.md`: built-in protocol text (schema, rules from the brief
   with consistent names, two worked examples: one SIMPLE, one COMPLEX with a fan-in); Skill
   loading with fallback and `protocol.loaded` event.
3. `orchestrator/builtin_tools.rs`: `helios_discover_mcp_tools`, `helios_get_mcp_tool` (mountability
   check is a stub returning "mountable" until phase 9).
4. Planning call with tool rounds, structured output when the provider supports it, JSON extraction
   otherwise, repair loop, `decision.*` events.
5. SIMPLE execution (ORCHESTRATOR §6.5 last paragraph) streamed to the client. COMPLEX plans: until
   phase 10, execute them **sequentially in topological order without tools** and synthesise — a
   placeholder that keeps the system usable; trace it as `decision.complex_fallback`.

Tests (ScriptedProvider): valid SIMPLE, valid COMPLEX, each validation rule failing alone, several
failing at once, cycle detection, repair success, repair exhausted → `invalid_plan`, aliases
`depends_on`/`waits_for_agents`, JSON inside a fenced block, Skill missing → builtin.

## Phase 9 — MCP runtime

**Goal**: workers can use MCP servers defined in Gravity.

Tasks:
1. `mcp/spec.rs`: body normalisation (INTEGRATIONS §4.2), placeholders, mountability reasons.
2. `mcp/secrets.rs`: `SecretResolver` trait + `EnvSecretResolver`; resolved values registered with
   the run's redactor.
3. `mcp/pool.rs`: per-run rmcp client pool (HTTP, SSE, stdio when allowed), function listing,
   call timeout, result truncation, close on drop/cancel.
4. Worker tool loop for API providers: offer `<server>__<function>` tools, execute calls, feed
   results back, ≤ `HELIOS_MAX_TOOL_ROUNDS`; `tool.called`/`tool.result` events, `tool_calls` rows.
5. `helios_get_mcp_tool` now reports real mountability and function lists; plan validation checks
   mountability.

Tests: every body shape incl. invalid ones, stdio disabled by default, unresolved placeholder,
tool-name mapping round trip, loop limit; an in-process rmcp test server (streamable HTTP on an
ephemeral port) for the pool and loop.

## Phase 10 — Run engine (COMPLEX runs)

**Goal**: the full orchestrator loop of ORCHESTRATOR §6.

Tasks:
1. `runs/manager.rs`: `RunManager` (start, subscribe → `broadcast::Receiver<RunEvent>`, snapshot,
   cancel), runs decoupled from HTTP; startup marks stale runs `interrupted`.
2. `runs/scheduler.rs`: DAG scheduling with `HELIOS_MAX_PARALLEL_AGENTS`, skip propagation, agent
   and run timeouts, cancellation.
3. `runs/worker.rs`: model selection (ORCHESTRATOR §5) with `decision.model_selected`; worker prompt
   (§6.3); MCP mounting of granted servers only.
4. Acknowledgement call streamed while workers start; aggregation (§6.4); synthesis (§6.5).
5. Non-stream modes `sync` / `async` (CHAT_API §6.1) with `HELIOS_SYNC_WAIT_SECS`.
6. Remove the phase-8 sequential fallback.
7. SPA: run waterfall + plan DAG graph on the run detail page; live polling of
   `/traces/{id}/events?after=` while active.

Tests (ScriptedProvider + fake MCP): fan-out/fan-in ordering and parallelism bound, dependency
failure → skipped, timeout, cancel mid-run (no synthesis, workers stopped), client disconnect →
run completes and stores result, `completed_with_errors`, uncensored routing and its missing-model
failure, usage totals = sum of calls. Smoke: a COMPLEX run end to end via mock-openai.

## Phase 11 — Control turns

**Goal**: users can ask for status and stop a run in the chat.

Tasks:
1. Detect active run on the chat → control turn (ORCHESTRATOR §7) with `helios_run_status` and
   `helios_cancel_run` (with `confirm_phrase` check).
2. `GET /api/v1/runs/{id}`, `POST /api/v1/runs/{id}/cancel` (admin or same `user_fp` via `/v1` key
   header).
3. Pending result delivery after a disconnect (CHAT_API §6.3).

Tests: status answer contains the snapshot data, stop cancels, "other" keeps the run, cancel
refused without a stop request, pending result prefixed exactly once.

## Phase 12 — CLI providers (after spikes S1, S2)

**Goal**: Claude Code and Codex as provider kinds.

Tasks:
1. `providers/cli.rs`: shared runner (PROVIDERS §2.5): scratch dir, cleared env, `kill_on_drop`,
   JSONL parsing, stderr tail, SIGTERM→SIGKILL on cancel, per-provider concurrency semaphore, CLI
   version captured per call.
2. `providers/claude_code.rs`, `providers/codex.rs` using the command lines from the spike notes;
   MCP config generation for granted servers only; built-in tools disabled; quota events parsed.
3. Model lists: manual entry with suggestions; `test` runs a trivial prompt.

Tests: parsers against the captured sample outputs from the spikes (fixtures in
`helios-core/tests/fixtures/cli/`), env does not contain `HELIOS_*`, scratch dir removed,
cancellation kills the child; live (ignored): one call per installed CLI.

## Phase 13 — Client-side tools

**Goal**: OpenAI `tools` round-trip (CHAT_API §7).

Tasks: offer client tools to SIMPLE and synthesis calls; stream `tool_calls` with
`finish_reason: "tool_calls"`; run state `awaiting_client_tool`; resume on a follow-up containing the
matching `tool` messages; 409 `run_conflict` on mismatch; planner sees client tool names.

Tests: non-stream and stream tool-call shapes (snapshot against OpenAI's), resume, mismatch,
parallel tool calls, the official `openai` Python client running a tool loop in the smoke test.

## Phase 14 — Provider stats and quotas (after spike S3)

Tasks: `stats.rs` provider aggregates (PROVIDERS §6), quota snapshot store, poller task,
`ChatEvent::Quota` capture, HF credits per S3, `/providers/{id}/stats` and `/providers/stats`,
staleness flag; SPA: provider cards show quota bars (session/week with reset countdown, or credits)
and 24 h / 7 d tokens; provider detail page with a 14-day token chart and recent calls table.

Tests: aggregate SQL against seeded rows (windows, p95), staleness rule, poller error does not
overwrite the last good snapshot.

## Phase 15 — Dashboard

Tasks: `GET /api/v1/stats` (OBSERVABILITY §7), SPA Dashboard: 4-up stat tiles (requests, tokens,
avg tok/s, active runs), three single-series charts (requests/day, tokens/day, tok/s/day), top agents
and top models tables, run outcome breakdown; Skeleton loading states.

Tests: stats endpoint against seeded data; empty database returns zeros, not errors.

## Phase 16 — Hardening

Tasks:
1. Retention janitor (`HELIOS_TRACE_RETENTION_DAYS`).
2. Redaction audit test: run a full scripted COMPLEX run with known secrets and grep every table and
   the captured logs for them.
3. Request body limit, per-`user_fp` concurrent run limit (config, default 3), graceful shutdown
   (stop accepting, let runs finish up to 30 s, mark the rest `interrupted`).
4. `Dockerfile` (multi-stage: Rust build, Node build, runtime with optional `claude`/`codex`
   install documented), compose/swarm snippet.
5. S4 outcome: `NebulaSecretResolver` if feasible.
6. Docs pass: every doc re-read against the code; ARCHITECTURE diagrams updated; CLAUDE.md
   decision log complete.

## 4. Definition of done for iteration 1

- An OpenAI SDK client, given only base URL, Agent name and access key, gets streamed answers;
  a complex request produces an acknowledgement, runs ≥ 2 workers with MCP tools, and returns a
  summary in the Agent's voice.
- Status and stop work from inside the chat.
- Every run is fully visible on the Traces page: decisions, models, tools, tokens, timings.
- Providers page manages all four kinds with stats; Dashboard shows usage.
- Chats appear in Singularity under `helios-project-<project>`.
- All tests, clippy, fmt, smoke test and SPA build green; docs match the code.
