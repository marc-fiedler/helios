-- Projects belong to a Gravity user and group conversations (chats). Each conversation has its own
-- Singularity collection (docs/PROJECTS.md). Earlier projects have no owner: only admins see them.

ALTER TABLE projects
    ADD COLUMN owner_id                bigint,
    ADD COLUMN owner_name              text NOT NULL DEFAULT '',
    ADD COLUMN description             text NOT NULL DEFAULT '',
    ADD COLUMN agent_id                text,
    ADD COLUMN agent_name              text,
    ADD COLUMN orchestrator_agent_id   text,
    ADD COLUMN orchestrator_agent_name text,
    ADD COLUMN updated_at              timestamptz NOT NULL DEFAULT now();

ALTER TABLE chats
    ADD COLUMN collection   text,
    -- Fingerprint of the identity memory Singularity holds; null until stored.
    ADD COLUMN persona_hash text;
UPDATE chats c SET collection = p.collection FROM projects p WHERE p.id = c.project_id;
ALTER TABLE chats ALTER COLUMN collection SET NOT NULL;

ALTER TABLE projects DROP COLUMN collection;
DROP INDEX projects_name_key;
CREATE UNIQUE INDEX projects_owner_name_key ON projects (owner_id, lower(name));

-- The conversation a user's requests go to when they name none.
CREATE TABLE active_conversations (
    user_id bigint PRIMARY KEY,
    chat_id uuid NOT NULL REFERENCES chats (id) ON DELETE CASCADE
);

-- Collections still to be deleted in Singularity, so an outage cannot leave one behind.
CREATE TABLE collection_deletions (
    collection   text PRIMARY KEY,
    requested_at timestamptz NOT NULL DEFAULT now()
);
