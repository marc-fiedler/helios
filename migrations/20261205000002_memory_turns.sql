-- Which turn loops of a chat Singularity already has, so a finished turn uploads only what is new
-- or changed (pictures are large and every upload embeds).
CREATE TABLE memory_turns (
    chat_id uuid    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    -- Position of the turn's user message in the chat.
    seq     integer NOT NULL,
    hash    text    NOT NULL,
    PRIMARY KEY (chat_id, seq)
);
