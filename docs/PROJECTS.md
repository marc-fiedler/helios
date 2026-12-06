# Projects and conversations

A **project** is a collection of **conversations** about one topic. It belongs to one Gravity user
and says which Agent answers and which orchestrator guides the planning. Every conversation has its
own Singularity collection, so an Agent's memory is always that of the conversation it is in.

## 1. Who owns what

Helios asks Gravity who the access key belongs to (`Identity.WhoAmI`: user id, username,
entitlements; cached for `HELIOS_GRAVITY_CACHE_SECS`).

| | Owner | Administrator (Gravity `admin` entitlement) | Anyone else |
|---|---|---|---|
| list, read (incl. transcript) | yes | yes | 404 |
| create conversations, rename, change Agents, activate | yes | 403 | 404 |
| delete | yes | 403 (yes for projects without an owner) | 404 |
| chat in a conversation | yes | 404 | 404 |

Projects stored before this feature have no owner: only administrators see (and may delete) them.

## 2. The active conversation

Each user has at most one **active** conversation: where a request without `x-helios-chat-id` goes.

```mermaid
flowchart TD
    req["chat request"] --> c{"x-helios-chat-id?"}
    c -- yes --> own["that conversation<br/>(must be yours)"]
    c -- no --> p{"x-helios-project?<br/>(id or name)"}
    p -- yes --> pr["your project of that id / name<br/>(a new name creates it)"]
    pr --> conv["the active conversation if it is there,<br/>else the latest, else First Conversation"]
    p -- no --> a{"active conversation?"}
    a -- yes --> act["use it"]
    a -- no --> latest["latest project, or create First Project;<br/>latest conversation, or create First Conversation"]
    own --> mark["becomes the active conversation"]
    conv --> mark
    act --> mark
    latest --> mark
```

`GET /v1/session` and `GET /v1/projects` also create "First Project" / "First Conversation" for a
user who has nothing yet.

## 3. Agents

- **Agent.** The project's Agent answers all its conversations; the request's `model` is then
  ignored and the response's `model` names the project's Agent. A project without an Agent takes
  the one named by `model` in its first chat. An Agent that is gone or no longer visible is a 404
  `model_not_found`: assign another.
- **Orchestrator Agent** (optional). Its system prompt replaces the system prompt of the
  Orchestrator settings (the planning policy and house rules). The orchestrator **model** is always
  the system's. Without one the system default applies. One that is gone is a 409, never a silent
  fallback.

## 4. What a conversation's memory holds

| Dialog (`dialog_id`) | Content | Written |
|---|---|---|
| `identity` | the Agent's name, description, system prompt and profile picture (captioned and image-embedded by Singularity); the user's Gravity username | when the conversation is created; replaced when the project's Agent changes, when the Agent is edited in Gravity, or when the username changes |
| `<conversation>/<seq>` | one request and its answer ([INTEGRATIONS.md](INTEGRATIONS.md) §3.2) | after each answered turn |

- Collection name: project id + conversation id as 32 hex characters each (64 together,
  Singularity's limit).
- Changing the identity deletes the old `identity` dialog with its picture (`DeleteDialog`) and
  ingests the new one. If Singularity is unreachable, or the Agent is edited in Gravity, this
  happens at the conversation's next request.
- The Agent is also told its name, description and the user's name in its system prompt, and the
  caption of its picture with the context of each run, so it does not depend on retrieval.
- Context is read from the active conversation's collection only.

**Deleting** a conversation or project removes its rows (messages, stored pictures, runs, model and
tool calls, trace events) and queues the collections in the same
transaction; Helios deletes them (`DeleteProject`) at once and retries every minute while
Singularity is unavailable. A conversation with a task still working cannot be deleted (409).
Not covered: server logs (ids only, no content) and whatever model providers keep on their side.

## 5. API

All under `/v1`, with the same access key as chatting; errors have the OpenAI shape.

| Method | Path | Body / purpose |
|---|---|---|
| `GET` | `/v1/session` | user (id, username, entitlements, is_admin), active project and conversation |
| `GET` | `/v1/projects` | your projects (administrators: everyone's; `?own=true` for only yours) |
| `POST` | `/v1/projects` | `{name, description?, agent?, orchestrator_agent?}` (Agents by id or name) → 201 |
| `GET` / `PATCH` / `DELETE` | `/v1/projects/{id}` | PATCH takes the same fields, all optional; `""` clears an Agent |
| `GET` / `POST` | `/v1/projects/{id}/conversations` | POST `{name?, activate?}` → 201 |
| `GET` / `PATCH` / `DELETE` | `/v1/conversations/{id}` | GET includes the transcript (`role`, `content`, `tool_calls`, `tool_call_id`, so a client can resume it); PATCH `{name}` |
| `POST` | `/v1/conversations/{id}/activate` | make it the active conversation |

A conversation's `id` is the `x-helios-chat-id` of the chat API. Project names are 1–100 characters
and unique per owner, ignoring case.
