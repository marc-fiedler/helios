# Spike S3 — Hugging Face credit balance

> **Superseded 2026-12-05:** the Hub's OpenAPI document (`huggingface.co/.well-known/openapi.json`)
> lists `GET /api/settings/billing/credits`, now used by `providers/huggingface.rs`.

Question: is there an API that returns remaining Inference Providers credits or spend for a token?

Checked 2026-12-04 by web search of the Hugging Face documentation and forum (no call with a real
token was made).

**Result: no documented endpoint was found.** Usage is shown in the web UI (Inference Providers
settings; the organisation billing page for Enterprise). Users report `402` / `403` responses once
credits or a spending limit are used up.

Sources:
- <https://huggingface.co/docs/inference-providers/pricing>
- <https://huggingface.co/docs/hub/billing.md>
- <https://discuss.huggingface.co/t/hugging-face-payment-error-402-youve-exceeded-monthly-quota/144968>

**Consequence:** `HuggingFace::quota()` returns nothing, `credits_remaining` stays `null` and the
provider card shows "unknown". A `402` from a call is reported as `rate_limited`. If Hugging Face
publishes an endpoint, implement `quota()` in `providers/huggingface.rs`; nothing else changes.
