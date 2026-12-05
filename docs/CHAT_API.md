# Helios Chat API (OpenAI-compatible)

Helios speaks the **OpenAI Chat Completions** protocol. Any client that works against
`https://api.openai.com/v1` works against Helios after changing three things:

| OpenAI | Helios |
|---|---|
| `base_url = https://api.openai.com/v1` | `base_url = http://<helios-host>:8440/v1` |
| `model = "gpt-…"` | `model = "<Gravity Agent id or name>"` |
| `Authorization: Bearer sk-…` | `x-access-key: <Gravity gRPC access key>` (or the same value as `Authorization: Bearer`) |

## 1. Endpoints

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/v1/models` | Agents visible to the caller, as OpenAI model objects |
| `GET` | `/v1/models/{model}` | One Agent |
| `GET` | `/v1/models/{model}/picture` | The Agent's picture (PNG/JPEG bytes), proxied from Gravity; 404 when it has none |
| `POST` | `/v1/chat/completions` | Chat; `stream: true` for Server-Sent Events |

## 2. Headers

| Header | Required | Meaning |
|---|---|---|
| `x-access-key` | yes (or `Authorization`) | Gravity API Access Key with the **gRPC** purpose. Forwarded to Gravity, which verifies it. Never stored; Helios keeps only an HMAC fingerprint |
| `Authorization: Bearer <key>` | alternative | Used when `x-access-key` is absent (most OpenAI SDKs only set this header) |
| `x-snakenet-token` | no | The caller's Gravity shared token. When sent, it is used for Gravity instead of `HELIOS_SNAKENET_TOKEN`; Gravity decides whether it is valid (401 `invalid_access_key`). Never stored or logged |
| `x-helios-project` | no | Project name (`A-Za-z0-9_-`, ≤ 49 chars, case-insensitive). Default: `HELIOS_DEFAULT_PROJECT` |
| `x-helios-chat-id` | no | Continue a specific chat (UUID returned earlier). Default: derived, see §5 |
| `x-helios-wait` | no | Non-streaming only: `sync` (default) or `async`, see §6 |

Response headers on every chat call: `x-helios-chat-id`, `x-helios-run-id`, `x-helios-project`.

Body alternatives for clients that cannot set headers: `metadata.helios_project`,
`metadata.helios_chat_id`, `metadata.helios_wait` (OpenAI's `metadata` map is passed through).

## 3. `GET /v1/models`

Calls `AgentCatalog.Search(query="")` with the caller's key (paged, all pages up to 1 000 items) and
maps each Agent:

```json
{
  "object": "list",
  "data": [
    {
      "id": "3f0c…-agent-uuid",
      "object": "model",
      "created": 1764806400,
      "owned_by": "gravity:<creator pseudonym>",
      "helios": { "name": "Research Assistant", "description": "…", "visibility": "internal",
                  "picture": "/v1/models/3f0c…-agent-uuid/picture" }
    }
  ]
}
```

`model` in a chat request accepts the `id` **or** the Agent's name (exact, case-insensitive), because
Gravity's `GetRequest` supports both.

## 4. `POST /v1/chat/completions`

### 4.1 Accepted request fields

| Field | Support |
|---|---|
| `model` | **required** — Agent id or name |
| `messages` | **required** — roles `system`, `developer`, `user`, `assistant`, `tool`; `content` as string or parts (`text`, `image_url`). Client `system`/`developer` messages are appended to the persona as "client instructions", never replace it |
| `stream` | `true` → SSE |
| `stream_options.include_usage` | one extra chunk with `usage` and empty `choices` after the finish chunk, as OpenAI does |
| `tools`, `tool_choice`, `parallel_tool_calls` | client-side tools, see §7 |
| `temperature`, `top_p`, `max_tokens`, `max_completion_tokens`, `stop`, `seed` | forwarded to the **synthesis** call (the one that speaks to the user); ignored by planning/worker calls |
| `response_format` | forwarded to the synthesis call (`json_object`, `json_schema`) where the provider supports it; otherwise 400 `unsupported_parameter` |
| `user` | recorded in the trace as `client_user` (free text, not an identity) |
| `metadata` | passed through; `helios_*` keys are read (see §2) |
| `n` | only `1`; anything else → 400 |
| `logprobs`, `audio`, `modalities`, `prediction` | 400 `unsupported_parameter` (`logprobs: false` and `modalities: ["text"]` are accepted) |

Unknown fields are ignored (OpenAI clients add new fields over time).

### 4.2 Non-streaming response

```json
{
  "id": "chatcmpl-<run uuid>",
  "object": "chat.completion",
  "created": 1764870000,
  "model": "Research Assistant",
  "choices": [
    {
      "index": 0,
      "message": { "role": "assistant", "content": "…" },
      "finish_reason": "stop"
    }
  ],
  "usage": { "prompt_tokens": 5120, "completion_tokens": 812, "total_tokens": 5932 },
  "helios": {
    "chat_id": "…", "run_id": "…", "project": "acme",
    "complexity": "COMPLEX", "status": "completed",
    "usage_breakdown": { "plan": {…}, "workers": {…}, "synthesis": {…} }
  }
}
```

- `usage` = **sum over all LLM calls of the run** (planning, acknowledgement, workers, synthesis),
  so billing-minded clients see the real cost. `helios.usage_breakdown` splits it.
- For a COMPLEX run, `content` = acknowledgement + `\n\n` + final summary.

### 4.3 Streaming response

Standard `chat.completion.chunk` events, `data: [DONE]` at the end.

```mermaid
sequenceDiagram
    participant C as Client
    participant H as Helios
    C->>H: POST stream=true
    H-->>C: chunk {role: assistant}
    Note over H: planning (no visible output)
    H-->>C: ": keep-alive" (SSE comment, every 15 s)
    H-->>C: chunk "I'm on it — …" (acknowledgement, COMPLEX only)
    H-->>C: chunk "\n\n"
    Note over H: workers run
    H-->>C: ": keep-alive"
    H-->>C: chunks … final summary …
    H-->>C: chunk {finish_reason: stop, usage?}
    H-->>C: data: [DONE]
```

- SSE comments (`: keep-alive`) are ignored by compliant clients and keep proxies from closing the
  connection during long runs.
- Progress is **not** written into `content` (it would end up in the client's stored history).
  Clients that want progress poll `GET /api/v1/runs/{run_id}` or ask in the chat (§6).
- If the client disconnects, the run continues. The final answer is stored and delivered as the
  answer to the next message in that chat (§6.3).

### 4.4 Pictures, video and audio

Files a model produces come beside the text, always embedded as `data:` URLs:

| Kind | Field of `delta` (stream) / `message` | Entry |
|---|---|---|
| picture | `images` | `{"type": "image_url", "image_url": {"url": "data:image/…;base64,…"}}` |
| video | `videos` | `{"type": "video_url", "video_url": {"url": "data:video/…;base64,…"}}` |
| audio | `audios` | `{"type": "audio_url", "audio_url": {"url": "data:audio/…;base64,…"}}` |

These are Helios extensions; OpenAI SDKs ignore unknown fields. In a stream each file arrives whole
in one chunk, once the model call that produced it has ended.

**Sources.** Every worker, synthesis and control call (not the planner's), of every provider kind:
content parts, `images`/`videos`/`audios` lists (URLs, `b64_json` or bare base64; without a stated
type the first bytes decide), OpenAI `audio` output (streamed fragments are
joined; headerless PCM gets a WAV header, a transcript becomes text), and results of MCP tools,
whether Helios or a CLI ran them. A tool result annotated for the `assistant` audience only is not
shown. Helios tells its own agent loops `[image delivered to the user]` instead of the base64.

**Web addresses** in those fields are downloaded by Helios: `https` to public addresses only, no
redirects, no proxy. Addresses in message *text* are left alone.

**Limits.** `HELIOS_MAX_MEDIA_MB` per file (default 25), 16 files per run, duplicates once. A file
that cannot be delivered is named in the answer's text and traced (`media.rejected`).

**Not stored.** The transcript keeps the text only: an answer delivered after a disconnect (§6.3)
or returned early (`running`) carries no files made later. Pictures from Hugging Face models come
from `/images/generations`; other models are called through chat completions (or their CLI), so
one that generates solely through another API (speech or video endpoints) is not reached.

## 5. Projects and chats

```mermaid
flowchart TD
    req["request"] --> p{"x-helios-project /<br/>metadata.helios_project?"}
    p -- yes --> pn["normalise + validate name"]
    p -- no --> pd["HELIOS_DEFAULT_PROJECT"]
    pn --> proj["get-or-create project<br/>collection = helios-project-&lt;name&gt;"]
    pd --> proj
    proj --> c{"x-helios-chat-id?"}
    c -- yes --> cl["load chat<br/>must belong to project + user_fp"]
    c -- no --> cd["chat_id = UUIDv5(user_fp, project, agent,<br/>first user message)"]
    cl --> chat["chat"]
    cd --> chat
```

The OpenAI protocol is stateless: clients resend the whole history every time. Deriving the chat id
from the **first** user message keeps one id for the whole conversation without client support.
Two conversations that start with the identical first message from the same key and agent merge —
clients that care send `x-helios-chat-id`.

Helios stores the turns it has not seen yet (matched by position + content hash) and pushes the
visible transcript to Singularity after each completed turn. The stored tail is dropped only when
the client regenerated (sent a shorter history) or edited a user turn; any other difference —
typically a long run's answer that landed after a status question — keeps what is stored.

## 6. Long-running tasks

### 6.1 Modes

| Request | SIMPLE plan | COMPLEX plan |
|---|---|---|
| `stream: true` | answer streamed | ack streamed → keep-alives → summary streamed in the same response |
| `stream: false`, wait `sync` | answer | blocks ≤ `HELIOS_SYNC_WAIT_SECS`; on timeout returns the ack + "still working" note, `helios.status = "running"` |
| `stream: false`, wait `async` | answer | returns the ack immediately, `helios.status = "running"` |

### 6.2 Asking about a running task

Any new message in a chat that has an active run becomes a **control turn**: the orchestrator model
classifies the intent and answers in the Agent's persona.

| Intent | Example | Effect |
|---|---|---|
| `status` | "how far are you?" | answer from the live run state (which agents are done, running, waiting) |
| `stop` | "stop", "cancel that" | run cancelled (workers aborted, status `cancelled`), confirmation |
| `other` | an unrelated question | answered normally, the run keeps going; the user is reminded of it |

### 6.3 Delivering a result after a disconnect

When a run completes while nobody is subscribed, its final summary is stored as the chat's pending
assistant message. The next request in the chat receives it first (prefixed to the answer) — the
user sees the result even if their client dropped the original stream.

## 7. Client-side tools

OpenAI semantics: the client lists `tools`; the model may answer with `tool_calls` and
`finish_reason: "tool_calls"`; the client runs them and sends `role: "tool"` messages back.

Iteration 1 (see plan phase 13):

- Client tools are offered to the **orchestrator's user-facing** calls only: a directly answered
  SIMPLE request and the synthesis call of delegated runs. Workers never get them. The planner sees their names and descriptions so it can plan around them.
- When such a call returns tool calls, Helios streams them out exactly like OpenAI and the run
  enters `awaiting_client_tool`. The follow-up request carrying the `tool` messages (matched by
  `tool_call_id`) resumes the run where it stopped.
- The follow-up must answer **all** pending calls and nothing else. A new user message instead
  abandons the waiting run (`cancelled`, `abandoned`).
- CLI providers cannot ask for client functions: with such a model the tools are not offered.
- Client tool names may not start with `helios_` or contain `__`.
- Later: workers may request client tools; the run suspends the same way.

Tool names are namespaced so they cannot collide: client tools keep their names; Helios's own
built-ins are prefixed `helios_`; MCP tools are `<gravity tool name>__<mcp function>`.

## 8. Errors

OpenAI error shape on `/v1`:

```json
{ "error": { "message": "Agent 'foo' was not found or is not visible to this access key.",
             "type": "invalid_request_error", "param": "model", "code": "model_not_found" } }
```

| HTTP | `code` | When |
|---|---|---|
| 400 | `invalid_request` / `unsupported_parameter` / `invalid_project` | malformed body, unsupported field, bad project name |
| 401 | `invalid_access_key` | missing key, or Gravity says `UNAUTHENTICATED` |
| 403 | `permission_denied` | Gravity `PERMISSION_DENIED` (user has no entitlements) |
| 404 | `model_not_found` / `chat_not_found` | Agent not visible; chat id unknown for this key |
| 409 | `run_conflict` | tool results for a run that is not waiting for them |
| 429 | `rate_limited` | provider quota or credits exhausted, or the caller has `HELIOS_MAX_RUNS_PER_USER` runs working |
| 502 | `upstream_error` / `invalid_plan` | provider/Gravity/MCP failure after retries; no valid plan after repair |
| 503 | `not_configured` / `no_uncensored_model` | no orchestrator model saved yet, or shutting down; the plan needs an uncensored model and no unsuspended model is marked uncensored |
| 503 | `no_suitable_model` | an agent of the plan needs a purpose or complexity level that no unsuspended model is designated for; the message names which |
| 504 | `timeout` | run timeout |

Once a stream has started the HTTP status is already 200, so an error arrives as one SSE event
`data: {"error": {…same shape…}}` followed by `data: [DONE]` — the way OpenAI reports mid-stream
failures. The run's trace records the same error.

## 9. Examples

```bash
curl -N http://localhost:8440/v1/chat/completions \
  -H "x-access-key: $GRAVITY_ACCESS_KEY" \
  -H "x-helios-project: acme" \
  -H "content-type: application/json" \
  -d '{"model": "Research Assistant", "stream": true,
       "messages": [{"role": "user", "content": "Compare our Q3 incident reports and draft a summary."}]}'
```

```python
from openai import OpenAI
client = OpenAI(base_url="http://localhost:8440/v1", api_key=GRAVITY_ACCESS_KEY,
                default_headers={"x-helios-project": "acme"})
for chunk in client.chat.completions.create(model="Research Assistant", stream=True,
                                            messages=[{"role": "user", "content": "…"}]):
    print(chunk.choices[0].delta.content or "", end="")
```
