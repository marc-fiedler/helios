-- Pictures an answer showed its client. The message text does not hold them, and chat memory
-- uploads them to Singularity with their turn.
CREATE TABLE message_pictures (
    message_id   uuid    NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    -- Order in which the client got them.
    position     integer NOT NULL,
    content_type text    NOT NULL,
    data         bytea   NOT NULL,
    PRIMARY KEY (message_id, position)
);
