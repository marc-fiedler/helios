# Integrations: Gravity, Singularity, MCP

## 1. Vendored contracts

Both services publish their gRPC contract as a `.proto` file. Helios **copies** them into
`crates/helios-proto/proto/` and compiles clients with `protox` + `tonic-build` (no `protoc`
needed, same as Singularity's server):

| Helios path | Source of truth | Package |
|---|---|---|
| `proto/gravity/v1/catalog.proto` | `gravity/src/gravity/grpc_api/catalog.proto` (v2.2.0) | `snakenet.gravity.v1` |
| `proto/singularity/v1/singularity.proto` | `singularity/crates/singularity-grpc/proto/singularity/v1/singularity.proto` | `singularity.v1` |

`scripts/check-protos.sh` diffs the vendored copies against the sibling repositories (when present)
and fails on drift; run it before releases. Both upstreams promise "only add, never renumber", so an
older vendored copy keeps working — refreshing is needed only to use new fields.

## 2. Gravity

### 2.1 Calls Helios makes

| Purpose | RPC | When |
|---|---|---|
| verify key; user id, username, entitlements | `Identity.WhoAmI({})` | every chat and project request (cached per key, §2.3) |
| load the project's Agent and orchestrator Agent (name, system prompt, picture) | `AgentCatalog.Get({id \| name})` | every chat request (cached) |
| list Agents as models | `AgentCatalog.Search({query: ""})` | `GET /v1/models` |
| planner tool `helios_discover_mcp_tools` | `McpToolCatalog.Discover({query, page_size})` | planning |
| planner tool `helios_get_mcp_tool`, plan validation, worker mounting | `McpToolCatalog.Get({name})` | planning + execution |
| protocol Skill | `SkillCatalog.Get({name})` | run start, if configured |

Agent Skills (`Agent.skills`) are appended to the persona as "Available skills: name — description"
in iteration 1; loading their bodies on demand is a later enhancement.

### 2.2 Authentication

```mermaid
sequenceDiagram
    participant C as Client
    participant H as Helios
    participant G as Gravity gRPC
    C->>H: x-access-key: K
    H->>G: AgentCatalog.Get<br/>metadata x-snakenet-token: HELIOS_SNAKENET_TOKEN<br/>metadata x-access-key: K
    alt valid
        G-->>H: Agent
    else unknown / disabled / wrong purpose
        G-->>H: UNAUTHENTICATED
        H-->>C: 401 invalid_access_key
    else user without entitlements
        G-->>H: PERMISSION_DENIED
        H-->>C: 403 permission_denied
    end
```

Every Gravity call of a run (discover, get tool, skill) uses the **requesting user's** key, so the
user only ever plans with items visible to them (including their own private ones) — Helios never
widens visibility.

### 2.3 Caching

`gravity.rs` wraps the client in a TTL cache keyed by `(user_fp, rpc, key)`, TTL
`HELIOS_GRAVITY_CACHE_SECS` (default 60 s, 0 disables). Negative results (`NOT_FOUND`) are cached
for 10 s; `UNAUTHENTICATED` is never cached, so a re-enabled key works immediately.

### 2.4 Status mapping

| gRPC status | Helios error |
|---|---|
| `UNAUTHENTICATED` | 401 `invalid_access_key` |
| `PERMISSION_DENIED` | 403 `permission_denied` |
| `NOT_FOUND` | 404 `model_not_found` (Agent) / plan validation error (MCP Tool, Skill → built-in fallback) |
| `UNAVAILABLE`, `DEADLINE_EXCEEDED` | one retry, then 502 `upstream_error` |
| other | 502 `upstream_error` |

A caller may send its own `x-snakenet-token` to `/v1`; it then replaces the configured one for that
caller's Gravity calls, and cache entries are kept per token.

Agent pictures: gRPC only names them (`Agent.image.path`), so Helios fetches the bytes from
`HELIOS_GRAVITY_WEB_URL` + path for `GET /v1/models/{model}/picture` (only `/media/…`, no
redirects, PNG/JPEG, ≤ 10 MB), after the caller's `Agent` lookup succeeded.

Deadline per call: 5 s (`Get`), 10 s (`Search`/`Discover`).

## 3. Singularity

### 3.1 Collections

Every conversation has its own Singularity collection, named after the project id and the
conversation id ([PROJECTS.md](PROJECTS.md) §4). Singularity creates it on the first `IngestDialog`;
`DeleteProject` removes it with the conversation, and `DeleteDialog` replaces the identity memory.
Both need a Singularity that has these calls (2026-12-06 or later), Gravity one with `Identity`.

### 3.2 Writing chat history — `IngestDialog`

The unit of memory is a **turn loop**: one user request and everything that answered it. Each loop
is its own Singularity dialog.

```mermaid
sequenceDiagram
    participant R as Run (finished)
    participant M as Memory writer
    participant S as Singularity
    R->>M: chat_id changed
    M->>M: debounce 2 s per chat
    M->>M: group messages into loops, keep answered ones,<br/>skip those already uploaded (memory_turns)
    loop each new or changed turn loop, oldest first
        M->>S: IngestDialog{dialog_id: chat_id/seq, turns,<br/>previous_dialog_id, topics, topic_scope, pictures}
        S-->>M: status, picture results
    end
    Note over M,S: UNAVAILABLE → retry 1 s, 5 s, 30 s, 2 min → give up, trace memory.failed
```

- **Complete loops only.** A loop counts when it ends in an agent message without pending tool
  calls. A request still being worked on, failed or waiting for client tools is not uploaded. A late
  answer belongs to the request of its own run.
- `dialog_id` = `<chat_id>/<seq of the user message>`; a regenerated or edited turn overwrites it.
- **Sequence:** `previous_dialog_id` = the loop before it in the chat (Singularity `previous` link).
- **Topics:** the planner returns `topics` (≤ 3) in the plan and is told the user's earlier ones so it
  reuses them. Singularity connects turns sharing a topic (`topic` link), within the conversation's collection;
  `topic_scope` = `user_fp`, so users are never connected. Control turns have no plan, so no topics.
- **Pictures:** `data:image/…;base64` pictures — content parts of the request, embedded in an
  answer (`![alt](data:…)`), or handed to the client as `images` (CHAT_API §5.1; kept in
  `message_pictures` with the answer, at most 32 per turn) — are sent as bytes, captioned and embedded by Singularity's picture
  pipeline and linked to the turn. The text keeps `[picture: alt]`; an answer
  without any text is the turn `[picture]`. Web addresses are **not**
  downloaded (a model chooses them; fetching would be server-side request forgery).
- Turns: `speaker` = `user`, the Agent's name or `tool`; tool calls are short Markdown notes.
- `title` = first line of the request (80 chars). `labels`: `helios`, `agent:<slug>`,
  `user:<user_fp>`, `chat:<chat_id>`; Singularity adds `topic:<name>`.
- `external_id` = `helios:chat:<chat_id>:turn:<seq>`.
- Internal worker traffic is **not** ingested (it lives in traces).
- Limits: turns removed by an edit that are not overwritten later stay in Singularity (Helios does not
  delete them individually). Chats stored before 2026-12-05 keep their old whole-transcript document
  (`dialog:<chat_id>`) next to the new per-turn ones.

### 3.3 Reading context — `Search`

Before planning, in the active conversation's collection only:

1. the identity memory is stored if it is missing or outdated ([PROJECTS.md](PROJECTS.md) §4);
2. when the Agent has a picture, `Search{kinds: [IMAGE], labels: ["helios-identity"], limit: 1}`
   returns Singularity's caption of it;
3. `Search{query: last user message, kinds: [DIALOG], labels: ["chat:<id>"],
   limit: 4 × HELIOS_MEMORY_HITS, max 50}`; turns whose request the client resent are dropped, the
   rest (≤ `HELIOS_MEMORY_HITS`) become "Earlier in this conversation" snippets.

Turned off by `HELIOS_FEATURE_MEMORY=false` (`HELIOS_MEMORY_HITS=0` stops only step 3). Singularity
being down never fails a chat: the step is skipped (traced) and writing is retried later.

## 4. MCP servers from Gravity

### 4.1 What a Gravity "MCP Tool" is

A Gravity MCP Tool is a catalog item whose `body` is a free-form JSON document describing **an MCP
server** (and `nebula_references` lists the `${Nebula.<Tool>.<Key>}` placeholders it uses). Helios
treats one Gravity MCP Tool as one mountable server; its individual functions become
`<tool name>__<function>` tools for the worker.

### 4.2 Accepted body shapes

`mcp/spec.rs` normalises these into `McpServerSpec { name, transport }`:

```jsonc
// A — Claude/Cursor style, exactly one server
{ "mcpServers": { "jira": { "url": "https://mcp.example/jira", "headers": { "Authorization": "Bearer ${Nebula.Jira.Token}" } } } }

// B — a single remote server ("sse" is not supported: no client transport in rmcp 3.9)
{ "type": "streamable-http", "url": "https://mcp.example/jira", "headers": { … } }   // also "http"

// C — a single stdio server (only with HELIOS_MCP_ALLOW_STDIO=true)
{ "command": "uvx", "args": ["mcp-server-git", "--repository", "/data/repo"], "env": { "TOKEN": "${Nebula.Git.Token}" } }
```

```mermaid
flowchart TD
    body["Gravity MCP Tool body"] --> shape{"shape"}
    shape -- "mcpServers with 1 entry" --> one["take the entry"]
    shape -- "mcpServers with >1 entry" --> bad1["not mountable:<br/>ambiguous"]
    shape -- "url / type" --> http["streamable HTTP<br/>(legacy sse: not mountable)"]
    shape -- "command" --> stdio{"HELIOS_MCP_ALLOW_STDIO?"}
    shape -- "anything else" --> bad2["not mountable:<br/>unknown shape"]
    one --> shape
    stdio -- no --> bad3["not mountable:<br/>stdio disabled"]
    stdio -- yes --> sp["Stdio transport"]
    http --> res["resolve placeholders"]
    sp --> res
    res -- "all resolved" --> ok["McpServerSpec"]
    res -- "missing" --> bad4["not mountable:<br/>unresolved Nebula.X.Y"]
```

"Not mountable" reasons are returned to the planner by `helios_get_mcp_tool` (so it can pick another
tool) and fail plan validation if the tool is still granted.

### 4.3 Secret placeholders (`SecretResolver`)

`${Nebula.<Tool>.<Key>}` is Nebula's syntax; Nebula is the snakeNet.org secret vault. Until a Nebula
client exists, `EnvSecretResolver` resolves `${Nebula.Jira.Token}` from the environment variable
`HELIOS_NEBULA__JIRA__TOKEN` (upper-cased, `.` → `__`). The trait stays, so a `NebulaSecretResolver`
can replace it without touching callers ([spikes/S4-nebula.md](spikes/S4-nebula.md)). All known
values are registered with every run's redactor.

- Only `${Nebula…}` placeholders are filled; any other `${…}` makes the tool not mountable (the
  host's environment is never expanded).
- Non-alphanumeric characters in tool or key names become `_` in the variable name.
- **Private MCP Tools may not use placeholders.** A body chooses both the secret and the server it
  goes to. Anyone who can publish an internal or public MCP Tool can still reference any secret.

### 4.4 Client pool

Per run, `mcp/pool.rs` opens each granted server at most once (rmcp client: streamable HTTP or
child process), shares it between the run's workers, lists functions once, and closes everything when
the run ends or is cancelled. Function call timeout 120 s; results over 32 000 chars are truncated
for the model (full result kept in the trace when `HELIOS_TRACE_CONTENT=full`).
