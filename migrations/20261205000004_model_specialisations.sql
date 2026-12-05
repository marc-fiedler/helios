-- Every model is designated for purposes and complexity levels (docs/ORCHESTRATOR.md §5).
-- Existing models are chat models that served every task: text, at all three levels.
ALTER TABLE provider_models
    ADD COLUMN purposes text[] NOT NULL DEFAULT '{text}'
        CONSTRAINT provider_models_purposes_check
        CHECK (cardinality(purposes) > 0 AND purposes <@ ARRAY['text', 'image', 'audio', 'video']),
    ADD COLUMN complexities text[] NOT NULL DEFAULT '{low,medium,high}'
        CONSTRAINT provider_models_complexities_check
        CHECK (cardinality(complexities) > 0 AND complexities <@ ARRAY['low', 'medium', 'high']);

-- Plans now classify every agent; runs still waiting for client tool results keep working.
UPDATE runs SET suspended = jsonb_set(jsonb_set(suspended,
    '{agent,solver_purpose}', '"text"'), '{agent,solver_complexity}', '"medium"')
WHERE suspended ->> 'stage' = 'simple';
