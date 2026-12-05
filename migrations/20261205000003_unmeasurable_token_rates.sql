-- Rates measured over a generation window below 250 ms are delivery artefacts (an answer arriving in
-- one burst), not throughput; they made the Dashboard averages orders of magnitude too high.
UPDATE llm_calls SET tokens_per_sec = NULL
WHERE tokens_per_sec IS NOT NULL AND latency_ms - coalesce(ttft_ms, 0) < 250;
