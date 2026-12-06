-- Deleting a conversation used to leave its trace events (prompts, answers) behind.
DELETE FROM trace_events e WHERE NOT EXISTS (SELECT 1 FROM chats c WHERE c.id = e.chat_id);
