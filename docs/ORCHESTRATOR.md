# The Orchestrator Loop

One user turn → one **run**. The run plans the work, executes worker agents as a dependency graph,
and has the orchestrator summarise the result in the voice of the Gravity Agent the client chose.

## 1. Orchestrator settings (SPA page "Orchestrator", `GET/PUT /api/v1/orchestrator`)

| Field | Required | Meaning |
|---|---|---|
| `orchestrator_model_id` | yes | a `provider_models` row; provider + model in one pick (the SPA shows provider first, then its models) |
| `system_prompt` | yes | the orchestrator's own instructions (policy, house rules). Not the persona — the persona comes from the Gravity Agent |
| `protocol_skill` | no | name of a Gravity Skill that holds the planning protocol (§3); empty = built-in protocol |

Until settings are saved, `/v1/chat/completions` returns 503 `not_configured`. Saving validates that
the model exists and is not suspended. There is no worker model setting (§5).

## 2. Run state machine

```mermaid
stateDiagram-v2
    [*] --> preparing: request accepted
    preparing --> planning: agent + project + memory loaded
    planning --> planning: invalid plan → repair (≤ HELIOS_PLAN_REPAIR_ATTEMPTS)
    planning --> failed: still invalid / provider error
    planning --> executing_simple: complexity = SIMPLE
    planning --> acknowledging: complexity = COMPLEX
    acknowledging --> executing: ack streamed
    executing --> executing: agent finished → start ready agents
    executing --> synthesizing: all agents finished
    executing --> cancelled: stop requested
    executing --> synthesizing: run timeout (partial results)
    executing_simple --> awaiting_client_tool: model asked for a client tool
    synthesizing --> awaiting_client_tool: model asked for a client tool
    awaiting_client_tool --> synthesizing: tool results received
    awaiting_client_tool --> executing_simple: tool results received (SIMPLE)
    executing_simple --> completed
    synthesizing --> completed
    completed --> [*]
    failed --> [*]
    cancelled --> [*]
```

`interrupted` is set at startup for runs that were active when the process stopped.

## 3. The protocol: system prompt, Skill, and code

The brief asks whether the loop "could be done in a Skill instead of a system prompt". Helios uses
**three layers**, each doing what it is good at:

| Layer | Holds | Editable by |
|---|---|---|
| Orchestrator **system prompt** (settings) | policy: tone, house rules, what to delegate, cost appetite | operator, in the SPA |
| Protocol **Skill** (Gravity, optional) | how to plan: the output schema, the rules, examples, how to use `discover_mcp_tools` | anyone who can publish that Skill in Gravity; fetched via `SkillCatalog.Get(name)` at run start (cached `HELIOS_GRAVITY_CACHE_SECS`) |
| **Code** (`orchestrator/plan.rs`) | the JSON Schema, validation, repair loop, DAG checks | developers |

The built-in protocol (`orchestrator/protocol.md`, compiled in with `include_str!`) is used when no
Skill is configured or the Skill cannot be loaded (traced as a decision). Whatever the prompt says,
the plan is only accepted if it passes the code checks in §5 — the Skill can improve plans, it cannot
weaken guarantees.

## 4. Planning

### 4.1 Inputs to the planning call

```mermaid
flowchart LR
    sp["orchestrator system prompt"] --> sys["system message"]
    proto["protocol (Skill or built-in)<br/>+ JSON schema"] --> sys
    hist["conversation so far<br/>(client messages, normalised)"] --> msgs["messages"]
    mem["memory snippets<br/>(Singularity Search, ≤ HELIOS_MEMORY_HITS)"] --> msgs
    ctools["client tool names + descriptions"] --> msgs
    persona["selected Agent: name + description<br/>(not its full prompt)"] --> msgs
    sys --> plancall["planning call<br/>(orchestrator model)"]
    msgs --> plancall
    builtin["tool: helios_discover_mcp_tools(query)<br/>tool: helios_get_mcp_tool(name)"] --> plancall
```

- `helios_discover_mcp_tools(query, limit?)` → `McpToolCatalog.Discover` (name + description match,
  names first). Returns `[{name, description}]`.
- `helios_get_mcp_tool(name)` → `McpToolCatalog.Get` and, when the server can be reached, the list of
  functions it exposes (`tools/list`), so the planner can judge relevance. Returns name, description,
  transport kind, and function names/descriptions — never the raw body (it may reference secrets).
- The planning call may call these tools for up to `HELIOS_MAX_TOOL_ROUNDS` rounds, then must emit
  the plan. Structured output is requested where the provider supports it (OpenAI-compatible
  `response_format: json_schema`, Codex `--output-schema`); otherwise the JSON is extracted from the
  final text (first top-level object; fenced code accepted).

### 4.2 Plan schema

The brief's shape, with names made consistent (see the decision log in `CLAUDE.md`):

```json
{
  "complexity": "COMPLEX",
  "confidence": "high",
  "reasoning": "Needs incident data from two systems, then a verified summary.",
  "discovered_tools": [
    { "name": "jira-readonly", "purpose": "Read incident tickets for Q3." }
  ],
  "agent_count": 2,
  "agents": [
    {
      "step": 1,
      "role": "researcher",
      "wait_for_agent": [],
      "solver_purpose": "text",
      "solver_complexity": "medium",
      "requires_uncensored": false,
      "blocks_task_completion": false,
      "system_prompt": "Collect all Q3 incident tickets … Output a JSON list of {id, date, impact}.",
      "allowed_tools": ["jira-readonly"]
    },
    {
      "step": 2,
      "role": "verifier_and_synthesizer",
      "wait_for_agent": [1],
      "solver_purpose": "text",
      "solver_complexity": "high",
      "requires_uncensored": false,
      "blocks_task_completion": true,
      "system_prompt": "Validate step 1's list, then write the summary deliverable.",
      "allowed_tools": []
    }
  ]
}
```

| Field | Type | Rule |
|---|---|---|
| `complexity` | `"SIMPLE"` \| `"COMPLEX"` | SIMPLE ⇒ exactly one agent |
| `confidence` | `"high"` \| `"medium"` \| `"low"` | traced; `low` is highlighted on the Traces page |
| `reasoning` | string | 1–2 sentences, ≤ 600 chars |
| `topics` | string[] | optional; what the request is about, ≤ 3, lower-cased by Helios, never a validation error. Memory links turns sharing one (INTEGRATIONS §3.2) |
| `discovered_tools[]` | `{name, purpose}` | `name` = exact Gravity MCP Tool name |
| `agent_count` | integer | = `agents.length`, 1 ≤ n ≤ `HELIOS_MAX_AGENTS` |
| `agents[].step` | integer | unique, 1..n |
| `agents[].role` | string | short slug, shown in traces |
| `agents[].wait_for_agent` | integer[] | aliases accepted: `depends_on`, `waits_for_agents` |
| `agents[].solver_purpose` | `"text"` \| `"image"` \| `"audio"` \| `"video"` | required; what the agent generates. Model selection §5 |
| `agents[].solver_complexity` | `"low"` \| `"medium"` \| `"high"` | required; how demanding the agent's task is (not the plan's `complexity`). Model selection §5 |
| `agents[].requires_uncensored` | bool | only models marked uncensored are candidates |
| `agents[].blocks_task_completion` | bool | default `false`; ≥ 1 agent must be `true` |
| `agents[].system_prompt` | string | non-empty, ≤ 20 000 chars |
| `agents[].allowed_tools` | string[] | each ∈ `discovered_tools[].name`; client tool names allowed later (see CHAT_API §7) |

### 4.3 Validation (in code)

```mermaid
flowchart TD
    raw["model output"] --> parse{"parses as JSON<br/>matching the schema?"}
    parse -- no --> err
    parse -- yes --> r1{"agent_count = len(agents)<br/>1 ≤ n ≤ max"}
    r1 -- no --> err
    r1 -- yes --> r2{"steps unique 1..n"}
    r2 -- no --> err
    r2 -- yes --> r3{"every wait_for_agent<br/>refers to an existing,<br/>different step"}
    r3 -- no --> err
    r3 -- yes --> r4{"graph is acyclic<br/>(Kahn's algorithm)"}
    r4 -- no --> err
    r4 -- yes --> r5{"allowed_tools ⊆<br/>discovered_tools"}
    r5 -- no --> err
    r5 -- yes --> r6{"every discovered tool<br/>exists in Gravity<br/>and is mountable"}
    r6 -- no --> err
    r6 -- yes --> r7{"≥ 1 blocks_task_completion<br/>SIMPLE ⇒ 1 agent"}
    r7 -- no --> err
    r7 -- yes --> r8{"every agent has an<br/>available model (§5)"}
    r8 -- no --> fail["fail run: no_suitable_model,<br/>no_uncensored_model or rate_limited"]
    r8 -- yes --> ok["plan accepted"]
    err["collect ALL errors"] --> rep{"repairs left?"}
    rep -- yes --> again["re-ask with the error list<br/>(same conversation)"] --> raw
    rep -- no --> fail2["fail run: invalid_plan"]
```

All errors are collected in one pass (not first-error-wins) so a single repair round can fix
everything. Each attempt, its raw output and its error list are trace events.

"Mountable" means: the MCP Tool body normalises to a known transport, stdio is allowed if needed,
and all `${Nebula…}` placeholders resolve (see [INTEGRATIONS.md](INTEGRATIONS.md) §4).

Providers without function calling (the CLI kinds) cannot call the two discovery functions: Helios
lists the caller's MCP servers (up to 50) in the planning prompt instead. If a provider refuses the
response schema together with tools (HTTP 400), the call is repeated without the schema
(`decision.structured_output_off`).

## 5. Model selection per agent

Nobody configures a worker model. The operator designates every model with one or more **purposes**
(`text`, `image`, `audio`, `video`) and one or more **complexity levels** (`low`, `medium`, `high`);
the planner classifies every agent with exactly one of each. A model is a candidate for an agent
while it is designated for both **and** available: the provider is enabled, the model is not
suspended (`enabled = false`), and the provider has credits or usage left. "Used up" is decided per
provider from its latest quota snapshot: a usage window at 100 % that has not reset, or a
**prepaid** credit balance of 0. An unknown quota counts as available.

Nothing stands in: not another purpose, and not a lower or higher complexity level. New models
default to `text` at all three levels, as do models added before this existed.

For `image` agents on Hugging Face the purpose also selects the transport (the picture API,
[PROVIDERS.md](PROVIDERS.md) §2.1). Everything else is called as a chat model.

```mermaid
flowchart TD
    pool["models of enabled providers,<br/>not suspended"] --> u{"requires_uncensored?"}
    u -- yes --> only["keep censored = false"]
    u -- no --> p
    only --> p{"designated for<br/>solver_purpose?"}
    p -- "none" --> e1["fail: no_suitable_model"]
    p --> c{"designated for exactly<br/>solver_complexity?"}
    c -- "none" --> e1
    c --> q{"provider has credits<br/>or usage left?"}
    q -- "none left" --> f["fail: rate_limited"]
    q --> turn["try ONE: not failing, then the orchestrator model,<br/>then recently used, then idle with the best record"]
    turn --> ok{"answers?"}
    ok -- yes --> done["serves the agent"]
    ok -- "no, and nothing produced yet" --> turn
```

- Every agent of an accepted plan is checked **before** the first one starts; one agent without a
  candidate fails the run (HTTP 503). The message names the agent, what it needs and, for a missing
  level, the levels that do exist.
- No uncensored model at all → `no_uncensored_model`. A censored model never stands in.
- **One model at a time.** Only the chosen model is called; agents do not spread over the
  candidates. Order of preference: the orchestrator's model (it has just planned, so it is awake);
  then models that answered in the last 10 minutes, most recent first; then all others, **idle
  before busy** (a call running in this process), then by **success record**. A recently used model
  that does not match the filters above is not a candidate.
- **Success record** = (successes + 1) / (successes + errors + 2) over the recorded calls, so a
  model without calls stands at 50 %. Refused requests (HTTP 400) and cancelled calls do not count.
  Equal records are ordered by name.
- **Waking.** A model that has not answered for 10 minutes counts as asleep. Only one sleeping
  model is woken at a time, across all runs: others wait for its first sign of life and then choose
  again, so agents join an awake model instead of waking another.
- **Failover.** The next candidate is tried when a call fails, or sends nothing for
  `HELIOS_MODEL_RESPONSE_TIMEOUT_SECS` (only while a next candidate exists). Not after the model
  produced text, a file or a tool call: the user may have seen it or a tool may have acted. A failed
  model is tried last for 5 minutes (a refused request, HTTP 400, does not count against it).
- Recency and record are read from the recorded calls at start-up; the 5-minute penalty is forgotten
  on restart, and a silent model's abandoned call is recorded as cancelled, not as an error.
- Planning, acknowledgement, synthesis, control turns and a directly answered SIMPLE request
  (§6.5) use the orchestrator model; they do not fail over.

Every choice is a `decision.model_selected` trace event with the reason (`resumed`, `uncensored`,
`orchestrator`, `recently_used`, `best_record`; `resumed` is the orchestrator continuing after client
tool results) and the agent's `solver_purpose` and
`solver_complexity`; giving up on a model is `decision.model_failed_over`.

## 6. Execution

### 6.1 Acknowledgement (COMPLEX only)

A short call to the orchestrator model:

- **system**: the Gravity Agent's `system_prompt` (persona) + "You are acknowledging a request.
  In at most three sentences, confirm you understood it and say you will take care of it. Do not
  answer it yet."
- **user**: the user's last message + the plan's `reasoning`.

The ack is streamed to the client while workers already start (they don't wait for the ack).

### 6.2 DAG scheduling

```mermaid
flowchart LR
    s1["1 researcher<br/>(jira-readonly)"] --> s3["3 analyst"]
    s2["2 researcher<br/>(confluence-search)"] --> s3
    s3 --> s4["4 verifier_and_synthesizer<br/>blocks_task_completion"]
```

- Ready set = agents whose `wait_for_agent` are all `succeeded`. Start up to
  `HELIOS_MAX_PARALLEL_AGENTS` at once (above: 1 and 2 in parallel, then 3, then 4).
- An agent whose dependency `failed` or was `skipped` is `skipped` (traced with the cause) — it never
  runs on missing input.
- The run waits for **all** agents to reach a terminal state (`succeeded`, `failed`, `skipped`,
  `cancelled`), as the brief requires, then synthesises — also with partial results, which the
  synthesis prompt is told about.
- If **every** `blocks_task_completion` agent failed or was skipped, the run still synthesises, but
  the answer must explain the failure; the run status becomes `completed_with_errors`.

### 6.3 Worker input

A worker is told its own task and nothing around it: not the user's request, the conversation,
memory, the persona, the orchestrator's instructions, other agents or the client's tools. The planner
is told this and writes each `system_prompt` as a short, self-contained task.

```mermaid
flowchart TB
    subgraph system["system message"]
        a["plan.agents[i].system_prompt"]
        b["working rules: this task only ·<br/>only the offered tools · reply with the result"]
    end
    subgraph user["user message"]
        e["outputs of wait_for_agent steps<br/>(text only, no step or role)"]
        c["pictures the user attached<br/>to the latest message"]
    end
    subgraph tools["tools"]
        f["functions of the MCP servers<br/>named in allowed_tools<br/>(as &lt;server&gt;__&lt;function&gt;)"]
    end
```

An `image` agent gets one user message and nothing else: its `system_prompt` (followed by the
outputs it waits for, if any). No rules, no tools. Hugging Face providers send it to
`/images/generations` ([PROVIDERS.md](PROVIDERS.md)); other kinds receive it as a chat message.

- **API providers** (HF, Google): Helios connects to each allowed MCP server (rmcp client), lists its
  functions, offers them as OpenAI `tools`, and runs the call → tool → call loop itself
  (≤ `HELIOS_MAX_TOOL_ROUNDS`).
- **CLI providers** (Claude Code, Codex): Helios writes an MCP config containing only the allowed
  servers and lets the CLI run its own loop; built-in shell/file tools are disabled. See
  [PROVIDERS.md](PROVIDERS.md) §4.
- "Hand over the complete definition of MCP servers" (brief) = the normalised server definitions
  fetched via `McpToolCatalog.Get`, after placeholder resolution, for exactly the granted servers.

### 6.4 Aggregation

```json
{
  "request": "Compare our Q3 incident reports and draft a summary.",
  "plan": { "complexity": "COMPLEX", "confidence": "high", "reasoning": "…" },
  "results": [
    { "step": 1, "role": "researcher", "status": "succeeded",
      "blocks_task_completion": false, "output": "…", "tools_used": ["jira-readonly__search"],
      "duration_ms": 41210 },
    { "step": 2, "role": "verifier_and_synthesizer", "status": "succeeded",
      "blocks_task_completion": true, "output": "…", "tools_used": [], "duration_ms": 18034 }
  ],
  "incomplete": false
}
```

Stored in `runs.aggregate`. Outputs over 40 000 chars are truncated for the synthesis call (the full
output stays in `run_agents.output`).

### 6.5 Synthesis

One call to the orchestrator model, streamed to the client:

- **system**: the Gravity Agent's `system_prompt` (fetched by `AgentCatalog.Get` with the request's
  agent id) + memory snippets + "Summarise the following work results for the user. Answer the user's request
  directly. Mention failures honestly." + client system/developer instructions.
- **messages**: the conversation (client history) + one user message carrying the aggregate JSON.
- **tools**: the client's tools (if any).
- Client sampling parameters (`temperature`, `max_tokens`, …) apply here.

**SIMPLE runs** have no acknowledgement. Who answers depends on the single agent:

- **A text task the orchestrator's model is a candidate for** (§5): it answers the user directly in
  one call. System message = persona + client instructions + memory. The plan's `system_prompt` is
  **not** included: the planner writes it under the orchestrator's instructions, which must never
  speak over the Agent's own system prompt. It gets the conversation, the granted MCP servers and
  the client's tools, and its output is streamed.
- **Anything else** (a picture, or a level the orchestrator's model is not designated for): the agent
  runs as a worker (§6.3) and the synthesis above phrases the answer. The client's sampling
  parameters and tools apply to the synthesis only.

## 7. Control turns (status / stop)

```mermaid
sequenceDiagram
    participant C as Client
    participant H as Helios
    participant O as Orchestrator model
    participant R as Active run
    C->>H: "is it done yet?" (same chat)
    H->>R: snapshot()
    R-->>H: {status, agents: [{step, role, status, elapsed}]}
    H->>O: persona + snapshot + tools [helios_run_status, helios_cancel_run]
    alt model calls helios_cancel_run
        H->>R: cancel()
        R-->>H: cancelled
    end
    O-->>C: answer in persona
```

- Intent detection is done by the orchestrator model through its tool choice — no keyword lists.
  `helios_cancel_run` requires a `confirm_phrase` argument quoting the user's request to stop. As a
  guard (not as detection) the call is refused and traced unless the phrase is the user's own words
  and contains a stop word.
- A model without function calling answers with a JSON verdict `{intent, confirm_phrase, reply}`;
  the same guard applies.
- A control turn is a run of its own (it never counts as the chat's active run).
- REST equivalents: `GET /api/v1/runs/{id}`, `POST /api/v1/runs/{id}/cancel`.

## 8. Cancellation, timeouts, failures

| Event | Effect |
|---|---|
| stop (chat or REST) | `CancellationToken` fires: running HTTP provider calls are dropped, CLI subprocesses get SIGTERM then SIGKILL after 5 s, MCP clients closed; status `cancelled`; no synthesis; the client gets a short persona confirmation |
| agent timeout | that agent `failed` (`timeout`), dependants `skipped` |
| run timeout | remaining agents cancelled; synthesis with partial results; status `completed_with_errors` |
| provider error | one retry with backoff for 429/5xx/connection errors; then the call fails, and a worker moves to the next candidate (§5) |
| client disconnect | nothing — the run continues (CHAT_API §6.3) |
| granted MCP server unusable | that agent `failed` (`decision.tool_rejected`) |
| shutdown | runs get 30 s, then `interrupted` |

## 9. Where the code lives

| Module | Responsibility |
|---|---|
| `orchestrator/protocol.rs` + `protocol.md` | built-in protocol, Skill loading, prompt assembly |
| `orchestrator/plan.rs` | plan types (serde), JSON Schema (schemars), validation, DAG helpers |
| `orchestrator/prompts.rs` | ack, worker, synthesis, control prompts — one function each, unit-tested snapshots |
| `orchestrator/builtin_tools.rs` | `helios_discover_mcp_tools`, `helios_get_mcp_tool`, `helios_run_status`, `helios_cancel_run` |
| `runs/manager.rs` | `RunManager`: start, subscribe, snapshot, cancel, resume after client tool |
| `runs/scheduler.rs` | DAG scheduler, parallelism, skip propagation |
| `runs/worker.rs` | one worker: model selection, MCP mounting, tool loop, output capture |
| `runs/aggregate.rs` | aggregate JSON |
| `runs/execute.rs`, `simple.rs`, `complex.rs` | the life of a run: answered directly, or delegated to workers |
| `runs/agent_loop.rs` | call → tool → call, shared by planner and workers |
| `runs/control_turn.rs`, `control.rs` | status/stop from the chat; snapshot, cancel, shutdown |
| `runs/suspend.rs` | client-side tools |
| `orchestrator/planning.rs`, `grants.rs`, `select.rs`, `activity.rs` | planning call, tool mounting, model selection and failover, which models are awake |
