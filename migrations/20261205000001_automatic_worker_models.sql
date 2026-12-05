-- Workers get any available model: the worker and uncensored settings are gone.
ALTER TABLE orchestrator_settings DROP COLUMN worker_model_id, DROP COLUMN uncensored_model_id;

-- 'prepaid' or 'postpaid'; only a prepaid account stops working at a zero balance.
ALTER TABLE quota_snapshots ADD COLUMN billing_mode text;

-- The CLI authentication mode "login" is now called "none" and is the default.
UPDATE providers SET config = jsonb_set(config, '{auth_mode}', '"none"')
WHERE kind IN ('claude_code_cli', 'codex_cli') AND config ->> 'auth_mode' = 'login';
