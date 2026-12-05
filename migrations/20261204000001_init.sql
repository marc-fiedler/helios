-- Helios initial schema (docs/ARCHITECTURE.md §6). Never edit once applied; add a new migration.

CREATE TABLE providers (
    id              uuid PRIMARY KEY,
    kind            text NOT NULL CHECK (kind IN ('huggingface', 'codex_cli', 'claude_code_cli', 'google_ai_studio')),
    name            text NOT NULL,
    config          jsonb NOT NULL DEFAULT '{}'::jsonb,
    credentials_enc bytea,
    enabled         boolean NOT NULL DEFAULT true,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX providers_name_key ON providers (lower(name));

CREATE TABLE provider_models (
    id             uuid PRIMARY KEY,
    provider_id    uuid NOT NULL REFERENCES providers (id) ON DELETE CASCADE,
    model_id       text NOT NULL,
    display_name   text NOT NULL,
    censored       boolean NOT NULL DEFAULT true,
    enabled        boolean NOT NULL DEFAULT true,
    context_window integer CHECK (context_window IS NULL OR context_window > 0),
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now(),
    UNIQUE (provider_id, model_id)
);

CREATE TABLE orchestrator_settings (
    id                    integer PRIMARY KEY CHECK (id = 1),
    orchestrator_model_id uuid NOT NULL REFERENCES provider_models (id),
    system_prompt         text NOT NULL,
    worker_model_id       uuid REFERENCES provider_models (id),
    uncensored_model_id   uuid REFERENCES provider_models (id),
    protocol_skill        text,
    updated_at            timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE projects (
    id         uuid PRIMARY KEY,
    name       text NOT NULL,
    collection text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX projects_name_key ON projects (lower(name));

CREATE TABLE chats (
    id             uuid PRIMARY KEY,
    project_id     uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    user_fp        text NOT NULL,
    agent_id       text NOT NULL,
    agent_name     text NOT NULL,
    title          text NOT NULL,
    -- A finished run whose answer nobody received; delivered with the next turn.
    pending_run_id uuid,
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX chats_project_idx ON chats (project_id, updated_at DESC);

CREATE TABLE messages (
    id           uuid PRIMARY KEY,
    chat_id      uuid NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    seq          integer NOT NULL,
    role         text NOT NULL CHECK (role IN ('system', 'user', 'assistant', 'tool')),
    content      jsonb NOT NULL,
    tool_calls   jsonb,
    tool_call_id text,
    run_id       uuid,
    content_hash text NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    UNIQUE (chat_id, seq)
);

CREATE TABLE runs (
    id                uuid PRIMARY KEY,
    chat_id           uuid NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    project_id        uuid NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    user_fp           text NOT NULL,
    agent_id          text NOT NULL,
    agent_name        text NOT NULL,
    status            text NOT NULL,
    complexity        text,
    plan              jsonb,
    aggregate         jsonb,
    -- State needed to resume a run that waits for client tool results.
    suspended         jsonb,
    final_text        text,
    error_code        text,
    error             text,
    prompt_tokens     bigint NOT NULL DEFAULT 0,
    completion_tokens bigint NOT NULL DEFAULT 0,
    started_at        timestamptz NOT NULL DEFAULT now(),
    finished_at       timestamptz
);
CREATE INDEX runs_chat_idx ON runs (chat_id, started_at);
CREATE INDEX runs_status_idx ON runs (status);
CREATE INDEX runs_started_idx ON runs (started_at DESC, id DESC);

CREATE TABLE run_agents (
    id            uuid PRIMARY KEY,
    run_id        uuid NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    step          integer NOT NULL,
    role          text NOT NULL,
    status        text NOT NULL,
    model_id      uuid REFERENCES provider_models (id) ON DELETE SET NULL,
    model_name    text,
    allowed_tools text[] NOT NULL DEFAULT '{}',
    wait_for      integer[] NOT NULL DEFAULT '{}',
    blocks        boolean NOT NULL DEFAULT false,
    output        text,
    error         text,
    started_at    timestamptz,
    finished_at   timestamptz,
    UNIQUE (run_id, step)
);

CREATE TABLE llm_calls (
    id                uuid PRIMARY KEY,
    -- NULL for calls outside a run (provider connection tests).
    run_id            uuid REFERENCES runs (id) ON DELETE CASCADE,
    run_agent_id      uuid REFERENCES run_agents (id) ON DELETE CASCADE,
    provider_id       uuid REFERENCES providers (id) ON DELETE SET NULL,
    model_id          uuid REFERENCES provider_models (id) ON DELETE SET NULL,
    provider_name     text NOT NULL,
    model_name        text NOT NULL,
    purpose           text NOT NULL,
    prompt_tokens     integer NOT NULL DEFAULT 0,
    completion_tokens integer NOT NULL DEFAULT 0,
    cached_tokens     integer NOT NULL DEFAULT 0,
    ttft_ms           integer,
    latency_ms        integer NOT NULL DEFAULT 0,
    tokens_per_sec    real,
    status            text NOT NULL,
    error             text,
    cli_version       text,
    started_at        timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX llm_calls_model_idx ON llm_calls (model_id, started_at);
CREATE INDEX llm_calls_provider_idx ON llm_calls (provider_id, started_at);
CREATE INDEX llm_calls_run_idx ON llm_calls (run_id, started_at);

CREATE TABLE tool_calls (
    id             uuid PRIMARY KEY,
    llm_call_id    uuid REFERENCES llm_calls (id) ON DELETE CASCADE,
    run_id         uuid REFERENCES runs (id) ON DELETE CASCADE,
    run_agent_id   uuid REFERENCES run_agents (id) ON DELETE CASCADE,
    source         text NOT NULL CHECK (source IN ('builtin', 'mcp', 'client')),
    name           text NOT NULL,
    arguments      jsonb NOT NULL,
    result_preview text,
    latency_ms     integer NOT NULL DEFAULT 0,
    status         text NOT NULL,
    created_at     timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX tool_calls_run_idx ON tool_calls (run_id, created_at);

-- No foreign keys: events are written in batches and must never fail on ordering.
CREATE TABLE trace_events (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    run_id         uuid NOT NULL,
    chat_id        uuid,
    project_id     uuid,
    user_fp        text NOT NULL,
    span_id        text NOT NULL,
    parent_span_id text,
    kind           text NOT NULL,
    payload        jsonb NOT NULL,
    ts             timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX trace_events_run_idx ON trace_events (run_id, id);
CREATE INDEX trace_events_chat_idx ON trace_events (chat_id, ts);
CREATE INDEX trace_events_user_idx ON trace_events (user_fp, ts);
CREATE INDEX trace_events_project_idx ON trace_events (project_id, ts);
CREATE INDEX trace_events_ts_idx ON trace_events (ts);

CREATE TABLE quota_snapshots (
    provider_id       uuid NOT NULL REFERENCES providers (id) ON DELETE CASCADE,
    taken_at          timestamptz NOT NULL DEFAULT now(),
    session_used_pct  real,
    session_resets_at timestamptz,
    weekly_used_pct   real,
    weekly_resets_at  timestamptz,
    credits_remaining double precision,
    raw               jsonb
);
CREATE INDEX quota_snapshots_idx ON quota_snapshots (provider_id, taken_at DESC);
