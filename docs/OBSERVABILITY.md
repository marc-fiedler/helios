# Observability

The brief: *log any interaction and decision from start to finish per user, per project, per chat,
and make the entire interaction traceable with each decision, tokens spent, time taken, and tools and
providers/models involved.* Helios does this on three levels:

| Level | Store | Audience |
|---|---|---|
| **Trace events** (product feature) | `trace_events`, `llm_calls`, `tool_calls`, `runs`, `run_agents` in PostgreSQL | Traces page, `/api/v1/traces` |
| **Structured logs** | stdout via `tracing` (`HELIOS_LOG_FORMAT=json` in production) | operators, log shipping |
| **Aggregates** | SQL views over the tables above | Dashboard, provider cards |

## 1. Correlation keys

Every trace event and every log line inside a request carries:

| Key | Meaning |
|---|---|
| `user_fp` | caller (HMAC of the access key) |
| `project` / `project_id` | project |
| `chat_id` | chat |
| `run_id` | the run (one per user turn) |
| `span_id`, `parent_span_id` | position in the span tree |
| `agent` | Gravity Agent (persona) id + name |

The axum layer opens a `tracing` span with these fields as soon as they are known, so plain log
lines are correlated too (`run_id=… chat_id=…` in pretty mode, JSON fields in json mode).

## 2. Span tree of one run

```mermaid
flowchart TD
    run["run<br/>status · total tokens · duration"]
    run --> prep["prepare<br/>gravity.agent · project · chat"]
    run --> mem["memory.search<br/>hits · ms"]
    run --> plan["plan"]
    plan --> pc1["llm_call purpose=plan #1"]
    pc1 --> t1["tool helios_discover_mcp_tools"]
    pc1 --> t2["tool helios_get_mcp_tool"]
    plan --> v1["decision plan.validation<br/>errors[]"]
    plan --> pc2["llm_call purpose=plan #2 (repair)"]
    plan --> v2["decision plan.accepted<br/>complexity · confidence · reasoning"]
    run --> ack["ack<br/>llm_call purpose=ack"]
    run --> exec["execute"]
    exec --> a1["agent step 1 researcher<br/>decision model_selected"]
    a1 --> a1c["llm_call purpose=worker"]
    a1c --> a1t["tool jira-readonly__search"]
    exec --> a2["agent step 2 verifier<br/>waited for [1]"]
    a2 --> a2c["llm_call purpose=worker"]
    run --> syn["synthesis<br/>llm_call purpose=synthesis"]
    run --> persist["persist<br/>messages · memory.ingest"]
```

## 3. Event catalogue

`trace_events.kind` values (payloads are JSON; content fields obey `HELIOS_TRACE_CONTENT`):

| Kind | Payload (main fields) |
|---|---|
| `request.received` | endpoint, stream, message count, client tools, client `user`, sampling params |
| `gravity.agent_loaded` | agent id, name, version, cached |
| `project.resolved` / `chat.resolved` | name, created?, derived? |
| `memory.searched` | query, hits (title, score), ms / `memory.skipped` reason |
| `protocol.loaded` | source `skill:<name>` \| `builtin`, version |
| `span.started` / `span.finished` | span name, status, duration |
| `llm.request` | model, provider, purpose, message count, prompt (content policy) |
| `llm.response` | text (content policy), finish reason, tokens, ttft, latency, tok/s |
| `tool.called` / `tool.result` | source, name, arguments, result preview, ms, error |
| `decision.plan_invalid` | attempt, errors[], raw output |
| `media.forwarded` / `media.rejected` | kind, encoded_bytes or reason (never the address or data) |
| `decision.plan_accepted` | complexity, confidence, reasoning, agents (step, role, waits, tools, uncensored, solver_purpose, solver_complexity) |
| `decision.model_selected` | step, model, reason (`resumed`, `uncensored`, `orchestrator`, `recently_used`, `best_record`), solver_purpose, solver_complexity |
| `decision.model_failed_over` | step, model that was given up on, reason (its error) |
| `decision.tool_granted` / `decision.tool_rejected` | step, tool, reason (`not_mountable: …`) |
| `agent.state` | step, from → to, cause (`dependency_failed:2`, `timeout`, …) |
| `control.intent` | `status` \| `stop` \| `other`, user message |
| `run.cancelled` | by (`chat` \| `api`), user_fp |
| `client_tool.requested` / `client_tool.resumed` | tool call ids |
| `memory.ingested` / `memory.failed` | status, chunks, ms / error, attempt |
| `pending.delivered` | the earlier run whose answer was prefixed |
| `decision.cancel_refused`, `decision.structured_output_off`, `decision.protocol_fallback`, `decision.protocol_loaded`, `decision.client_tools_unsupported`, `decision.tool_catalog_unavailable` | why |
| `run.finished` | status, totals (tokens per purpose), duration |
| `error` | code, message, where |

Decisions are first-class events (`decision.*`) so the Traces page can show "why" next to "what".

## 4. Content policy and redaction

| `HELIOS_TRACE_CONTENT` | Prompts / outputs / tool args+results in traces |
|---|---|
| `full` (default) | stored completely |
| `preview` | first 2 000 chars |
| `none` | only lengths and hashes |

Independently of the policy, the redactor replaces every known secret value of the run (provider
credentials, all `HELIOS_NEBULA__*` values, the access key, the snakeNet and admin tokens) with
`«redacted»` before an event is written — and before messages, chat titles, plans, answers, agent
outputs and tool previews are stored. `tests/redaction.rs` audits every table and the debug logs. The janitor deletes `trace_events`, `llm_calls` and `tool_calls` older than
`HELIOS_TRACE_RETENTION_DAYS`; `runs` rows stay (they are small and feed long-term stats).

## 5. Traces API

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/api/v1/traces?user_fp=&project=&chat_id=&agent=&status=&from=&to=&q=&limit=&cursor=` | run list (newest first): started, user_fp, project, chat, agent, complexity, status, agents, tokens, duration |
| `DELETE` | `/api/v1/traces` | purge all traces and call logs (below) |
| `GET` | `/api/v1/traces/{run_id}` | run + plan + agents + llm calls + tool calls + events (ordered) — everything the detail page needs in one call |
| `GET` | `/api/v1/traces/{run_id}/events?after=<id>` | incremental events for a live run (the page polls every 2 s while the run is active) |
| `GET` | `/api/v1/chats/{chat_id}` | a chat's messages and its runs |
| `GET` | `/api/v1/runs/{run_id}` | live snapshot (status, agents) — also used by control turns |
| `POST` | `/api/v1/runs/{run_id}/cancel` | stop a run |

**Purge** (`DELETE /api/v1/traces`, the *Purge logs* button, behind an AlertDialog) deletes every
finished run with its agents, model calls, tool calls and trace events, and the calls made outside
runs (provider tests). Dashboard and provider statistics are computed from these tables, so they
restart from zero. Kept: runs that are working, waiting for client tool results or holding an
undelivered answer; chats, messages, memory and quota snapshots. The planner no longer sees the topic
names of purged turns; memory already uploaded for them is not rewritten. Process logs on stdout are
not Helios's to delete.

## 6. Traces page (SPA)

```
┌ Traces ─────────────────────────────────────────────────────────────────────────────┐
│ [search…×]  User ▾  Project ▾  Agent ▾  Status ▾  Last 24 h ▾                        │
├─────────────────────────────────────────────────────────────────────────────────────┤
│ Started   User      Project  Agent            Complexity  Agents  Tokens  Time  Status│
│ 21:58:03  a91f…c2   acme     Research Asst.   COMPLEX     4       61.2k   2m14  ●done │
│ 21:51:40  a91f…c2   acme     Research Asst.   SIMPLE      1        3.1k   6.2s  ●done │
└─────────────────────────────────────────────────────────────────────────────────────┘

┌ ← Run 7c1e… · Research Assistant · acme · chat 3f2a… ────────────── [Cancel run] ┐
│ Summary tiles: status · duration · tokens (plan/ack/workers/synthesis) · tok/s     │
│ Plan card: complexity COMPLEX · confidence high · reasoning …   [raw JSON]         │
│ Waterfall:                                                                         │
│   prepare        ▇                                                                 │
│   plan           ▇▇▇▇  (2 attempts ⚠)                                              │
│   ack                ▇                                                             │
│   1 researcher       ▇▇▇▇▇▇▇▇▇▇  claude-sonnet-5-5 · jira-readonly ×7             │
│   2 researcher       ▇▇▇▇▇▇      gemini-… · confluence ×3                         │
│   3 analyst                    ▇▇▇▇▇                                               │
│   synthesis                         ▇▇▇                                            │
│ Selected bar → side panel: prompt · output · tokens · tool calls · decision events │
│ Event log (filterable by kind), decisions highlighted                              │
└────────────────────────────────────────────────────────────────────────────────────┘
```

- The waterfall is a hand-rolled SVG (guideline §11), bars coloured by purpose from brand tokens,
  failures in `--destructive`, skipped agents hatched with `--muted-foreground`.
- The plan's DAG is drawn as a small left-to-right graph above the waterfall (same SVG approach).
- Breadcrumbs: Traces / Run 7c1e…; the chat id links to a chat view listing all runs of that chat.
- *Cancel run* is a page action for active runs (warning tier, AlertDialog confirm).

## 7. Dashboard aggregates

`GET /api/v1/stats?window=24h|7d|30d`:

| Metric | Definition |
|---|---|
| requests | `request.received` count, per day/hour |
| runs by status / complexity | `runs` |
| tokens | sum of `llm_calls` tokens, split by purpose |
| throughput | average + p95 `tokens_per_sec`, per model |
| latency | p50/p95 run duration, TTFT of the first visible token |
| top agents | by runs and tokens (`chats.agent_name`) |
| top models | by calls and tokens |
| top MCP tools | by calls, error rate |
| active runs | live from `RunManager` |
| plan quality | repair rate, invalid-plan rate, `low`-confidence share |

## 8. Logs

- `tracing` + `tracing-subscriber` with `EnvFilter`; JSON in production.
- One `info` line per run start and end (`rmcp` is capped at `warn`: it logs tool arguments); `debug` for LLM/tool calls;
  never prompt contents in logs (they belong in traces with the content policy).
- Later: OpenTelemetry OTLP export of the same spans (`tracing-opentelemetry`) — the span names and
  fields above are chosen to map 1:1.
