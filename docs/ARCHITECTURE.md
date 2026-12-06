# Helios — Architecture

Helios is a multi-stage AI agent orchestrator and router behind an OpenAI-compatible chat API. This
document describes the whole system; the topic documents go deeper:

| Document | Covers |
|---|---|
| [CHAT_API.md](CHAT_API.md) | The OpenAI-compatible surface: headers, request/response, streaming, client tools, errors |
| [PROJECTS.md](PROJECTS.md) | Projects and conversations: ownership, Agents, per-conversation memory, management API |
| [ORCHESTRATOR.md](ORCHESTRATOR.md) | The orchestrator loop: planning, plan schema and validation, DAG execution, status/stop, synthesis |
| [PROVIDERS.md](PROVIDERS.md) | LLM provider abstraction, the four initial provider kinds, models, censored flag, specialisations, quotas and stats |
| [INTEGRATIONS.md](INTEGRATIONS.md) | Gravity and Singularity gRPC contracts, MCP server definitions, secret placeholders |
| [OBSERVABILITY.md](OBSERVABILITY.md) | Trace model, decision log, metrics, the Traces page |
| [DESIGN_GUIDELINE.md](DESIGN_GUIDELINE.md) | Helios's instantiation of the snakeNet.org Frontend Design Guideline |
| [IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md) | Step-by-step build order with acceptance criteria |

## 1. Scope

The brief asks to "start small". Iteration 1 (phases 0–13 of the plan) delivers:

- `POST /v1/chat/completions` (stream and non-stream) and `GET /v1/models`, authenticated through
  Gravity.
- Admin REST API + SPA: Dashboard, Providers, Orchestrator, Traces.
- Four provider kinds, the planning/execution/synthesis loop, chat memory in Singularity, full
  tracing.

Explicitly **later**: Helios's own MCP server, OpenTelemetry export, multi-instance deployment
(runs live in one process), Nebula as a real secret backend, workers calling client-side tools.

## 2. System context

```mermaid
flowchart LR
    client["OpenAI-compatible client<br/>(chat UI, SDK, agent)"]
    admin["Operator<br/>(browser)"]

    subgraph helios["Helios (:8440)"]
        api["/v1 OpenAI surface"]
        adm["/api/v1 admin surface<br/>+ OpenAPI / Swagger"]
        spa["SPA<br/>Dashboard · Providers · Orchestrator · Traces"]
        core["helios-core<br/>orchestrator · run engine · providers · traces"]
        api --> core
        adm --> core
        spa --> adm
    end

    pg[("PostgreSQL 18<br/>db helios")]
    gravity["Gravity<br/>gRPC :50051<br/>Agents · Skills · MCP Tools"]
    sing["Singularity<br/>gRPC :8421<br/>chat memory"]
    llm["LLM providers<br/>HF endpoints · Google AI Studio<br/>Claude Code CLI · Codex CLI"]
    mcp["MCP servers<br/>(defined in Gravity)"]

    client -- "x-access-key" --> api
    admin --> spa
    core --> pg
    core -- "x-snakenet-token + x-access-key" --> gravity
    core --> sing
    core --> llm
    core --> mcp
```

## 3. Workspace layout

```
helios/
├── Cargo.toml                    workspace, shared dependency versions (same pins as Singularity)
├── crates/
│   ├── helios-proto/             vendored .proto files + generated tonic clients (protox, no protoc)
│   │   └── proto/
│   │       ├── gravity/v1/catalog.proto          copy of gravity/src/gravity/grpc_api/catalog.proto
│   │       └── singularity/v1/singularity.proto  copy of singularity/crates/singularity-grpc/proto/…
│   ├── helios-core/              ALL logic
│   │   └── src/
│   │       ├── lib.rs            `Helios` — the one facade every surface calls
│   │       ├── config.rs         HELIOS_* settings
│   │       ├── crypto.rs         AES-256-GCM for credentials, HMAC user fingerprints
│   │       ├── auth.rs           caller identity (access key → user_fp), admin token check
│   │       ├── gravity.rs        `Catalog` trait + gRPC impl + short TTL cache
│   │       ├── memory.rs         `Memory` trait + Singularity gRPC impl (IngestDialog, Search)
│   │       ├── projects.rs       projects, conversations, ownership, the active conversation
│   │       ├── persona.rs        each conversation's identity memory (Agent + user)
│   │       ├── models.rs         Gravity Agents as OpenAI models
│   │       ├── traces.rs         reading traces; retention.rs the janitor; status.rs
│   │       ├── chat/             OpenAI wire types, request normalisation, SSE chunk building
│   │       ├── orchestrator/     protocol, plan schema + validation, prompts, control intents
│   │       ├── runs/             RunManager, DAG scheduler, worker execution, aggregation
│   │       ├── providers/        `LlmProvider` trait, registry, openai_compat, huggingface,
│   │       │                     google_ai_studio, claude_code, codex, quota
│   │       ├── mcp/              Gravity body → `McpServerSpec`, rmcp client pool, SecretResolver
│   │       ├── trace.rs          `Tracer` — trace events + spans, one per run
│   │       ├── stats.rs          dashboard + provider statistics
│   │       └── store/            ALL SQL (sqlx), one file per aggregate
│   ├── helios-api/               axum + utoipa: /v1 (OpenAI) and /api/v1 (admin) routers
│   └── helios-server/            `helios` binary: serve | openapi | gen-key, SPA static files
├── migrations/                   sqlx migrations, embedded into the binary
├── web/                          Vue 3 SPA (built to web/dist, served by the binary)
├── scripts/                      smoke-test.sh, dev helpers
└── docs/
```

```mermaid
flowchart TD
    server["helios-server<br/>(binary)"] --> api["helios-api"]
    server --> core["helios-core"]
    api --> core
    core --> proto["helios-proto"]
    proto -. "build.rs: protox + tonic-build" .-> protos[("proto/*.proto")]
```

The surfaces never contain logic. Both `/v1` and `/api/v1` call methods on `Helios`, so the
OpenAI surface and the admin surface cannot drift apart.

## 4. Runtime components

```mermaid
flowchart TB
    subgraph process["helios process (tokio)"]
        http["axum server"]
        rm["RunManager<br/>active runs: run_id → RunHandle"]
        sched["DAG scheduler<br/>(per run)"]
        workers["worker tasks<br/>(≤ HELIOS_MAX_PARALLEL_AGENTS)"]
        tracer["Tracer<br/>buffered writer"]
        mem["Memory writer<br/>(IngestDialog, retried)"]
        quota["Quota poller<br/>(every HELIOS_QUOTA_POLL_SECS)"]
        janitor["Retention janitor<br/>(trace/content TTL)"]
        pool["MCP client pool<br/>(per run)"]
    end

    http -- "start / subscribe / control" --> rm
    rm --> sched --> workers
    workers --> pool
    workers --> tracer
    rm --> tracer
    rm --> mem
    http -. "SSE: broadcast::Receiver<RunEvent>" .- rm
```

- **RunManager** owns every active run. A run has a `broadcast::Sender<RunEvent>` (ack text deltas,
  status changes, final text deltas, done/error) and a `CancellationToken`. HTTP handlers subscribe;
  they never own the run. On restart, runs found `running` in the database are marked `interrupted`
  (single-process design, see §1).
- **Tracer** writes `trace_events` in small batches (bounded channel, flush every 250 ms or 100
  events) so tracing never sits on the hot path of a token stream.
- **Memory writer** pushes the full visible transcript of a chat to Singularity after every
  completed turn; failures are retried with backoff and traced, never surfaced to the client.
- **Quota poller** refreshes provider quota snapshots (session/week usage, credits) — see
  [PROVIDERS.md](PROVIDERS.md) §6.

## 5. Request lifecycle (overview)

```mermaid
sequenceDiagram
    autonumber
    participant C as Client
    participant A as /v1 handler
    participant H as Helios core
    participant G as Gravity
    participant S as Singularity
    participant O as Orchestrator model
    participant W as Worker agents

    C->>A: POST /v1/chat/completions (x-access-key, model=agent)
    A->>H: chat(request, caller)
    H->>G: AgentCatalog.Get(agent) [verifies key]
    G-->>H: Agent {name, system_prompt}
    H->>H: resolve conversation, project Agent, orchestrator; open trace
    alt chat has an active run
        H->>O: control turn (status / stop / other)
        O-->>C: answer in agent persona
    else new task
        H->>S: Search(collection, last user message)
        H->>O: plan (with discover_mcp_tools)
        O-->>H: plan JSON → validated
        alt SIMPLE text the orchestrator model can serve
            H->>O: answer in agent persona
        else SIMPLE, another model
            H->>W: run the single agent with its task only
            W-->>H: output
        else COMPLEX
            H->>O: acknowledge in agent persona
            O-->>C: "I'll take care of it…" (streamed)
            H->>W: start agents per DAG (background)
            W-->>H: outputs
        end
        H->>O: synthesise (agent persona + aggregated JSON)
        O-->>C: final answer (streamed)
        H->>S: IngestDialog(full transcript)
    end
```

The full loop with every decision point is in [ORCHESTRATOR.md](ORCHESTRATOR.md).

## 6. Data model

```mermaid
erDiagram
    PROVIDERS ||--o{ PROVIDER_MODELS : offers
    PROVIDERS ||--o{ QUOTA_SNAPSHOTS : reports
    PROVIDER_MODELS ||--o{ LLM_CALLS : "used by"
    ORCHESTRATOR_SETTINGS }o--|| PROVIDER_MODELS : "orchestrator"
    PROJECTS ||--o{ CHATS : groups
    CHATS ||--o{ MESSAGES : contains
    CHATS ||--o{ RUNS : starts
    RUNS ||--o{ RUN_AGENTS : plans
    RUNS ||--o{ LLM_CALLS : makes
    RUN_AGENTS ||--o{ LLM_CALLS : makes
    LLM_CALLS ||--o{ TOOL_CALLS : requests
    RUNS ||--o{ TRACE_EVENTS : records

    PROVIDERS {
        uuid id PK
        text kind "huggingface | codex_cli | claude_code_cli | google_ai_studio"
        text name "unique, case-insensitive"
        jsonb config "non-secret settings (base_url, binary path…)"
        bytea credentials_enc "AES-256-GCM, nonce-prefixed"
        bool enabled
        timestamptz created_at
    }
    PROVIDER_MODELS {
        uuid id PK
        uuid provider_id FK
        text model_id "provider's identifier"
        text display_name
        bool censored "default true"
        text_array purposes "default text"
        text_array complexities "default low, medium, high"
        bool enabled
        int context_window "nullable"
    }
    ORCHESTRATOR_SETTINGS {
        int id PK "always 1"
        uuid orchestrator_model_id FK
        text system_prompt
        text protocol_skill "nullable Gravity Skill name"
        timestamptz updated_at
    }
    PROJECTS {
        uuid id PK
        bigint owner_id "Gravity user id"
        text name "unique per owner, ignoring case"
        text agent_id "nullable"
        text orchestrator_agent_id "nullable"
    }
    CHATS {
        uuid id PK
        uuid project_id FK
        text user_fp "HMAC of access key"
        text agent_id
        text agent_name
        text title "conversation name"
        text collection "project id + chat id"
        text persona_hash "identity memory stored"
    }
    ACTIVE_CONVERSATIONS {
        bigint user_id PK
        uuid chat_id FK
    }
    COLLECTION_DELETIONS {
        text collection PK "still to delete in Singularity"
    }
    MESSAGES {
        uuid id PK
        uuid chat_id FK
        int seq
        text role "system | user | assistant | tool"
        jsonb content
        jsonb tool_calls
        uuid run_id "nullable"
    }
    RUNS {
        uuid id PK
        uuid chat_id FK
        text status
        text complexity
        jsonb plan
        jsonb aggregate
        text error
        timestamptz started_at
        timestamptz finished_at
    }
    RUN_AGENTS {
        uuid id PK
        uuid run_id FK
        int step
        text role
        text status
        uuid model_id FK
        text[] allowed_tools
        text output
    }
    MEMORY_TURNS {
        uuid chat_id PK
        int seq PK "turn loop uploaded to Singularity"
        text hash
    }
    LLM_CALLS {
        uuid id PK
        uuid run_id FK
        uuid run_agent_id FK
        uuid model_id FK
        text purpose "plan | ack | worker | synthesis | control | passthrough"
        int prompt_tokens
        int completion_tokens
        int ttft_ms
        int latency_ms
        real tokens_per_sec "null below a 250 ms generation window"
        text status
    }
    TOOL_CALLS {
        uuid id PK
        uuid llm_call_id FK
        text source "builtin | mcp | client"
        text name
        jsonb arguments
        text result_preview
        int latency_ms
        text status
    }
    TRACE_EVENTS {
        bigint id PK
        uuid run_id FK
        uuid chat_id
        uuid project_id
        text user_fp
        text span_id
        text parent_span_id
        text kind
        jsonb payload
        timestamptz ts
    }
    QUOTA_SNAPSHOTS {
        uuid provider_id FK
        timestamptz taken_at
        real session_used_pct
        timestamptz session_resets_at
        real weekly_used_pct
        timestamptz weekly_resets_at
        numeric credits_remaining
        text billing_mode "prepaid | postpaid"
        jsonb raw
    }
```

Notes:

- `user_fp` = first 16 bytes of `HMAC-SHA256(HELIOS_SECRET_KEY, access_key)`, hex. It groups
  activity per caller without storing the key. Rotating the secret key starts new fingerprints.
- `messages` keeps what the client saw (user turns, final assistant turns, client tool calls),
  redacted; `content_hash` is of the original. Internal worker traffic lives in `llm_calls`,
  `tool_calls` and `trace_events`.
- The migration is the authority on columns. Beyond the diagram: `chats.pending_run_id` (an answer
  nobody received), `runs.{project_id, user_fp, agent_id, agent_name, suspended, final_text,
  error_code, prompt_tokens, completion_tokens}`, `run_agents.{wait_for, blocks, model_name, error,
  started_at, finished_at}`, `llm_calls.{provider_id, provider_name, model_name, cached_tokens,
  cli_version}`, `messages.{tool_call_id, content_hash}`, `tool_calls.{run_id, run_agent_id}`.
- `runs.plan` is the validated plan; the raw model output (incl. invalid attempts) is in the trace.

## 7. HTTP surfaces

| Prefix | Purpose | Auth | Doc |
|---|---|---|---|
| `/v1/chat/completions`, `/v1/models` | OpenAI-compatible chat | `x-access-key` (or `Authorization: Bearer`) → Gravity | [CHAT_API.md](CHAT_API.md) |
| `/v1/session`, `/v1/projects…`, `/v1/conversations…` | manage your projects and conversations | the same access key | [PROJECTS.md](PROJECTS.md) |
| `/api/v1/providers…`, `/api/v1/provider-kinds` | provider + model CRUD, test connection, model discovery, stats | admin | [PROVIDERS.md](PROVIDERS.md) |
| `/api/v1/orchestrator` | orchestrator settings (`GET`, `PUT`, `DELETE` = reset) | admin | [ORCHESTRATOR.md](ORCHESTRATOR.md) |
| `/api/v1/runs…` | run status, cancel (also used by the chat control path) | admin, or the run's own access key | [ORCHESTRATOR.md](ORCHESTRATOR.md) |
| `/api/v1/traces…`, `/api/v1/stats` | traces and dashboard data | admin | [OBSERVABILITY.md](OBSERVABILITY.md) |
| `/health`, `/api/v1/status` | liveness, dependency status (Postgres, Gravity, Singularity) | none | — |
| `/openapi.json`, `/swagger-ui` | generated docs (feature-toggled) | none | — |
| `/*` | SPA (feature-toggled); backend prefixes never fall through to it | — | [DESIGN_GUIDELINE.md](DESIGN_GUIDELINE.md) |

The OpenAPI document covers **both** surfaces; the `/v1` schemas are hand-written utoipa types that
mirror OpenAI's, so Swagger UI can be used to try a chat.

## 8. Security model

```mermaid
flowchart LR
    subgraph trust["trust boundary: Helios process"]
        key["access key<br/>(memory only, per request)"]
        fp["user_fp<br/>(HMAC)"]
        creds["provider credentials<br/>(decrypted per call)"]
    end
    key -- forwarded --> gravity["Gravity verifies"]
    key -- HMAC --> fp --> db[("PostgreSQL")]
    creds -- "AES-GCM" --> db
    snake["HELIOS_SNAKENET_TOKEN<br/>(env)"] --> gravity
```

- **Callers**: every `/v1` call carries an access key; Helios forwards it to Gravity
  (`Identity.WhoAmI`, `AgentCatalog.Get`). `UNAUTHENTICATED` → 401, `PERMISSION_DENIED` → 403,
  `NOT_FOUND` → 404 `model_not_found`. Helios has no user database: ownership uses Gravity's user id,
  administrators are Gravity's ([PROJECTS.md](PROJECTS.md) §1).
- **Run access**: a run can be inspected/cancelled by the admin, or over `/v1` by a request whose
  `user_fp` equals the run's.
- **Admin**: `HELIOS_ADMIN_TOKEN` as `Authorization: Bearer` on `/api/v1/*`; the SPA asks for it
  once and keeps it in `sessionStorage`. Empty token = open (logged as a warning at startup) —
  acceptable on `127.0.0.1` only.
- **Secrets never leave**: access keys, the snakeNet token, provider credentials and resolved
  Nebula values are never logged, traced or returned. The tracer has a redaction pass for known
  secret values of the current run.
- **Tool execution**: workers only see the MCP servers in their `allowed_tools`; stdio MCP servers
  are disabled by default; CLI providers run with built-in shell/file tools disabled. See
  [PROVIDERS.md](PROVIDERS.md) §4 and [INTEGRATIONS.md](INTEGRATIONS.md) §4.
- Transport: Gravity and Singularity gRPC are plaintext HTTP/2 inside the trusted network, like
  their own docs require. Put TLS in front of Helios when it leaves localhost.

## 9. Configuration

Every setting is an environment variable (also read from `.env`). Defaults work against the local
services; secrets have no defaults.

| Variable | Default | Meaning |
|---|---|---|
| `HELIOS_HOST` / `HELIOS_PORT` | `127.0.0.1` / `8440` | HTTP listener |
| `HELIOS_DATABASE_URL` | `postgres://helios:helios@localhost:5432/helios` | PostgreSQL 18; database created on startup when missing |
| `HELIOS_SECRET_KEY` | — (required for `serve`) | base64 32 bytes; credential encryption + user fingerprints. `helios gen-key` prints one |
| `HELIOS_SNAKENET_TOKEN` | — (required) | sent as `x-snakenet-token` to Gravity |
| `HELIOS_GRAVITY_GRPC_URL` | `http://localhost:50051` | Gravity catalog |
| `HELIOS_GRAVITY_WEB_URL` | `http://localhost:8000` | Gravity web host, for Agent pictures |
| `HELIOS_GRAVITY_CACHE_SECS` | `60` | TTL for Agents/Skills/MCP Tools per access key (0 = off) |
| `HELIOS_SINGULARITY_GRPC_URL` | `http://localhost:8421` | Singularity gRPC |
| `HELIOS_MEMORY_HITS` | `5` | earlier-context snippets fetched per request (0 = off) |
| `HELIOS_DATABASE_MAX_CONNECTIONS` | `10` | PostgreSQL pool size |
| `HELIOS_ADMIN_TOKEN` | empty (open) | bearer token for `/api/v1` + SPA |
| `HELIOS_MAX_RUNS_PER_USER` | `3` | runs one caller may have working; control turns do not count |
| `HELIOS_MAX_AGENTS` | `8` | upper bound for `agent_count` in a plan |
| `HELIOS_MAX_PARALLEL_AGENTS` | `4` | concurrently running workers per run |
| `HELIOS_MODEL_RESPONSE_TIMEOUT_SECS` | `240` | a worker model that sends nothing for this long is replaced, if another candidate exists. Keep it above the 150 s Hugging Face wake-up schedule |
| `HELIOS_AGENT_TIMEOUT_SECS` | `600` | per worker |
| `HELIOS_RUN_TIMEOUT_SECS` | `1800` | whole run |
| `HELIOS_SYNC_WAIT_SECS` | `300` | how long a non-streaming request waits for a COMPLEX run |
| `HELIOS_PLAN_REPAIR_ATTEMPTS` | `1` | re-asks after an invalid plan |
| `HELIOS_MAX_TOOL_ROUNDS` | `12` | tool-call rounds per worker (API providers) |
| `HELIOS_MAX_MEDIA_MB` | `25` | largest picture, video or audio file handed to a client (CHAT_API §5.1) |
| `HELIOS_KEEPALIVE_SECS` | `15` | SSE comment interval while a run works |
| `HELIOS_MCP_ALLOW_STDIO` | `false` | allow Gravity MCP Tools that spawn local processes |
| `HELIOS_CLI_WORKDIR` | `$TMPDIR/helios-cli` | parent of per-call scratch dirs for CLI providers |
| `HELIOS_TRACE_CONTENT` | `full` | `full` \| `preview` (2 000 chars) \| `none` for prompts/outputs in traces |
| `HELIOS_TRACE_RETENTION_DAYS` | `30` | janitor deletes older trace events/llm/tool calls |
| `HELIOS_QUOTA_POLL_SECS` | `300` | provider quota refresh |
| `HELIOS_FEATURE_OPENAPI` / `_SWAGGER_UI` / `_SPA` / `_MEMORY` | `true` | surface toggles |
| `HELIOS_SPA_DIR` | `web/dist` | built SPA |
| `HELIOS_NEBULA__<TOOL>__<KEY>` | — | value of `${Nebula.<Tool>.<Key>}` in MCP Tool bodies |
| `HELIOS_LOG_FORMAT` | `pretty` | `pretty` \| `json` |
| `RUST_LOG` | `info,helios=debug` | log filter |

## 10. SPA

```mermaid
flowchart LR
    rail["Right nav rail<br/>(logo toggles labels)"]
    rail --> dash["Dashboard<br/>usage · top agents/models · tokens · tok/s"]
    rail --> prov["Providers<br/>list · add/edit · models · censored flag · specialisations · stats"]
    rail --> orch["Orchestrator<br/>provider · model · system prompt · protocol skill"]
    rail --> tr["Traces<br/>filter by user/project/chat → run waterfall"]
    rail --> docs["API docs<br/>(Swagger UI link)"]
    prov --> pdet["Provider detail<br/>quota · 24h/7d tokens · calls"]
    tr --> tdet["Run trace<br/>timeline · decisions · tokens · tools"]
```

Same structure as Singularity's SPA: Vue 3, tiny history router in `App.vue`, `PageContainer`,
`PageHeader`, `src/lib/api.js`, `src/nav.js` as single source for nav labels/icons. Visual rules in
[DESIGN_GUIDELINE.md](DESIGN_GUIDELINE.md).

## 11. Deployment

```mermaid
flowchart LR
    subgraph host["Docker swarm / host"]
        h["helios<br/>:8440"]
        g["gravity<br/>:8000 web · :50051 gRPC"]
        s["singularity<br/>:8420 REST · :8421 gRPC"]
        p[("localdb_postgres<br/>:5432")]
        q[("qdrant<br/>:6333/6334")]
    end
    h --> g
    h --> s
    h --> p
    s --> p
    s --> q
    g --> p
    h -- "HTTPS" --> cloud["HF · Google AI Studio"]
    h -- "subprocess" --> cli["claude / codex CLI<br/>(installed in the image)"]
```

One container (`Dockerfile`, `deploy/compose.yaml`). On `SIGTERM`, running tasks get 30 s, the rest
are marked `interrupted`. CLI providers need the `claude` / `codex` binaries in the image and their login state
(or API keys as provider credentials). Runs are in-process, so run **one replica**; scaling out
needs a shared run registry (later).

## 12. Glossary

| Term | Meaning |
|---|---|
| Agent (Gravity) | A published Gravity item with a name and system prompt; chosen by the client as `model`. Its prompt is the *persona* for acknowledgement, control answers and the final summary |
| Orchestrator | The configured provider+model+system prompt that plans and summarises |
| Worker | One entry of the plan's `agents` list, executed by Helios |
| Run | One execution of a plan for one user turn |
| Project | A user's conversations about one topic, with an Agent and optionally an orchestrator Agent |
| Conversation (chat) | One thread inside a project, with its own Singularity collection |
| MCP Tool (Gravity) | A Gravity catalog item whose JSON body defines an MCP **server**; a worker granted it may call that server's tools |
| `user_fp` | Fingerprint of the caller's access key |
