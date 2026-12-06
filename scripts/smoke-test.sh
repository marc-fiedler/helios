#!/usr/bin/env bash
# End-to-end smoke test against a RUNNING Helios server.
#
#   scripts/smoke-test.sh                      # http://127.0.0.1:8440
#   HELIOS_ADMIN_TOKEN=… scripts/smoke-test.sh # when the server has one
#   HELIOS_URL=http://host:port scripts/smoke-test.sh
#
# Starts scripts/mock-openai.py itself and creates a temporary provider pointing at it.
# Exits non-zero on the first failed check. Requires curl, jq and python3.
set -euo pipefail

server=${HELIOS_URL:-http://127.0.0.1:8440}
pass=0
root=$(cd "$(dirname "$0")/.." && pwd)
mock_port=${MOCK_PORT:-8499}
admin=()
[[ -n "${HELIOS_ADMIN_TOKEN:-}" ]] && admin=(-H "authorization: Bearer $HELIOS_ADMIN_TOKEN")
provider_id=""
key=${SMOKE_ACCESS_KEY:-good-key}
agent=${SMOKE_AGENT:-Research Assistant}
previous_settings=""
touched_settings=""
tmp=$(mktemp -d)

check() { # description, jq filter (must yield true), json
  if jq -e "$2" >/dev/null <<<"$3"; then
    pass=$((pass + 1)); printf '  \033[32m✓\033[0m %s\n' "$1"
  else
    printf '  \033[31m✗ %s\033[0m\n    filter: %s\n' "$1" "$2"; jq . <<<"$3" | head -40; exit 1
  fi
}

api() { # method path [json]
  curl -sS -X "$1" "$server$2" ${admin[@]+"${admin[@]}"} -H 'content-type: application/json' ${3:+-d "$3"}
}
cleanup() {
  if [[ -n "$touched_settings" ]]; then
    if [[ -n "$previous_settings" ]]; then
      api PUT /api/v1/orchestrator "$previous_settings" >/dev/null 2>&1 || true
    else
      api DELETE /api/v1/orchestrator >/dev/null 2>&1 || true
    fi
  fi
  rm -rf "$tmp"
  [[ -n "$provider_id" ]] && api DELETE "/api/v1/providers/$provider_id" >/dev/null 2>&1 || true
  [[ -n "${mock_pid:-}" ]] && kill "$mock_pid" 2>/dev/null || true
}
trap cleanup EXIT

python3 -I "$root/scripts/mock-openai.py" "$mock_port" >/dev/null &
mock_pid=$!
curl -s --retry 20 --retry-connrefused --retry-delay 1 -o /dev/null "http://127.0.0.1:$mock_port/v1/models"

echo "Helios smoke test → $server"
echo "• system"
check "server is healthy" '.status == "ok"' "$(curl -sS "$server/health")"
check "status reports a version" '.version | length > 0' "$(curl -sS "$server/api/v1/status")"
check "OpenAPI document is served" '.paths["/health"] != null' "$(curl -sS "$server/openapi.json")"
check "unknown backend paths answer JSON 404" '.error.code == "not_found"' "$(curl -sS "$server/api/v1/nope")"

echo "• providers"
for old in $(api GET /api/v1/providers | jq -r '.[] | select(.name == "smoke-mock") | .id'); do
  api DELETE "/api/v1/providers/$old" >/dev/null || true
done
check "four provider kinds are described" 'length == 4' "$(api GET /api/v1/provider-kinds)"
r=$(api POST /api/v1/providers "{\"kind\":\"huggingface\",\"name\":\"smoke-mock\",\"config\":{\"base_url\":\"http://127.0.0.1:$mock_port/v1\"},\"credentials\":{\"token\":\"hf_smoke_secret_value\"}}")
check "provider created with a hidden token" '.credentials.token.set and (tostring | contains("smoke_secret") | not)' "$r"
provider_id=$(jq -r .id <<<"$r")
check "connection test succeeds" '.latency_ms >= 0 and (.detail | contains("3 models"))' "$(api POST "/api/v1/providers/$provider_id/test")"
check "models are discovered" 'length == 3 and all(.[]; .added | not)' "$(api POST "/api/v1/providers/$provider_id/models/discover")"
model_id=$(api POST "/api/v1/providers/$provider_id/models" '{"model_id":"mock-orchestrator"}' | jq -r .id)
check "a model can be marked uncensored" '.censored == false' \
  "$(api PUT "/api/v1/providers/$provider_id/models/$model_id" '{"censored":false}')"
check "a new model is designated for text at every level" \
  '.purposes == ["text"] and .complexities == ["low","medium","high"]' \
  "$(api PUT "/api/v1/providers/$provider_id/models/$model_id" '{}')"
check "an empty specialisation is refused" '.error.code == "invalid_request"' \
  "$(api PUT "/api/v1/providers/$provider_id/models/$model_id" '{"purposes":[]}')"

# ── chat ─────────────────────────────────────────────────────────────────────
# Needs a Gravity that accepts $key and has the Agent "$agent": scripts/dev-stack.sh provides a fake.
models=$(curl -sS "$server/v1/models" -H "x-access-key: $key")
if ! jq -e '.data' >/dev/null 2>&1 <<<"$models"; then
  echo "• chat SKIPPED: /v1/models answered $(jq -r '.error.code // "an error"' <<<"$models") (see docs/HOW_TO_TEST.md)"
  echo "All $pass checks passed."
  exit 0
fi

chat() { # extra headers..., then json body as last argument
  local body=${!#}
  curl -sS -N "$server/v1/chat/completions" -H "x-access-key: $key" -H 'x-helios-project: helios-smoke' \
    -H 'content-type: application/json' "${@:1:$#-1}" -d "$body"
}
ask() { # content, stream, [extra json]
  local extra=${3:-}
  [[ -n "$extra" ]] || extra='{}'
  jq -nc --arg m "$agent" --arg c "$1" --argjson s "$2" --argjson x "$extra" \
    '{model:$m, messages:[{role:"user",content:$c}], stream:$s} + $x'
}

echo "• projects and conversations"
v1() { # method path [json]
  curl -sS -X "$1" "$server$2" -H "x-access-key: $key" -H 'content-type: application/json' ${3:+-d "$3"}
}
check "the user has a name and an active conversation" '(.user.username | length > 0) and .conversation.active' "$(v1 GET /v1/session)"
r=$(v1 POST /v1/projects "$(jq -nc --arg n "smoke-$RANDOM$RANDOM" --arg a "$agent" '{name:$n, agent:$a}')")
check "a project is created with its Agent" '(.agent.id | length > 0) and .orchestrator_agent == null' "$r"
smoke_project=$(jq -r .id <<<"$r")
r=$(v1 POST "/v1/projects/$smoke_project/conversations" '{"name":"smoke"}')
check "a conversation has its own collection and is active" '(.collection | length == 64) and .active' "$r"
smoke_conversation=$(jq -r .id <<<"$r")
check "projects are listed" "any(.[]; .id == \"$smoke_project\" and .active)" "$(v1 GET /v1/projects)"
for path in "conversations/$smoke_conversation" "projects/$smoke_project"; do
  code=$(curl -sS -o /dev/null -w '%{http_code}' -X DELETE "$server/v1/$path" -H "x-access-key: $key")
  check "DELETE /v1/${path%%/*} answers 204" '. == 204' "$code"
done

echo "• chat"
check "Agents are listed as models" '.object == "list" and (.data | length) > 0' "$models"
check "missing key is refused" '.error.code == "invalid_access_key"' "$(curl -sS "$server/v1/models")"
current=$(api GET /api/v1/orchestrator)
jq -e '.configured' >/dev/null <<<"$current" && previous_settings=$(jq -c .settings <<<"$current")
touched_settings=1
r=$(api PUT /api/v1/orchestrator "{\"orchestrator_model_id\":\"$model_id\",\"system_prompt\":\"Smoke test orchestrator.\"}")
check "orchestrator configured" '.configured' "$r"

r=$(chat -D "$tmp/headers" "$(ask "hello there $RANDOM" false)")
check "non-streaming chat answers" '.object == "chat.completion" and (.choices[0].message.content | length) > 0' "$r"
check "usage is reported" '.usage.total_tokens > 0' "$r"
for header in x-helios-chat-id x-helios-run-id x-helios-project; do
  grep -qi "^$header:" "$tmp/headers" || { echo "  ✗ missing header $header"; exit 1; }
done
pass=$((pass + 1)); printf '  \033[32m✓\033[0m %s\n' "response headers present"

stream=$(chat "$(ask "stream please $RANDOM" true)")
[[ "$(grep '^data: ' <<<"$stream" | tail -1)" == "data: [DONE]" ]] || { echo "  ✗ stream does not end with [DONE]"; echo "$stream"; exit 1; }
chunks=$(grep '^data: {' <<<"$stream" | sed 's/^data: //' | jq -s .)
check "stream chunks are well formed and end with stop" \
  'all(.[]; .object == "chat.completion.chunk") and .[0].choices[0].delta.role == "assistant" and .[-1].choices[0].finish_reason == "stop"' "$chunks"

r=$(chat "$(ask "draw something $RANDOM" false)")
check "a generated picture is returned" '.choices[0].message.images[0].image_url.url | startswith("data:image/png;base64,")' "$r"
stream=$(chat "$(ask "draw it again $RANDOM" true)")
check "a generated picture is streamed" 'any(.[]; .choices[0].delta.images[0].image_url.url // "" | startswith("data:image/"))' \
  "$(grep '^data: {' <<<"$stream" | sed 's/^data: //' | jq -s .)"

r=$(chat "$(ask "a complex task $RANDOM" false)")
check "COMPLEX run: acknowledgement, workers and summary" \
  '.helios.complexity == "COMPLEX" and .helios.status == "completed" and (.choices[0].message.content | (contains("take care") and contains("Summary:")))' "$r"
run_id=$(jq -r .helios.run_id <<<"$r")
detail=$(api GET "/api/v1/traces/$run_id")
check "two workers succeeded in dependency order" \
  '[.agents[].status] == ["succeeded","succeeded"] and .agents[1].wait_for_agent == [1]' "$detail"
check "the trace holds decisions and every model call" \
  '([.events[].kind] | (index("decision.plan_accepted") != null and index("decision.model_selected") != null)) and (.llm_calls | length) == 5' "$detail"
stream=$(chat "$(ask "another complex task $RANDOM" true)")
check "streamed COMPLEX run" '. | (contains("take care") and contains("Summary:"))' \
  "$(grep '^data: {' <<<"$stream" | sed 's/^data: //' | jq -s 'map(.choices[0].delta.content // "") | join("")')"
check "run list shows the runs" '.items | length >= 4' "$(api GET '/api/v1/traces?project=helios-smoke')"

echo "• status and stop"
r=$(chat -D "$tmp/slow" -H 'x-helios-wait: async' "$(ask "a slow complex task $RANDOM" false)")
check "async request returns while the run works" '.helios.status == "running"' "$r"
slow_chat=$(jq -r .helios.chat_id <<<"$r")
slow_run=$(jq -r .helios.run_id <<<"$r")
check "run endpoint shows the live agents (caller's key)" '.agents | length == 2' \
  "$(curl -sS "$server/api/v1/runs/$slow_run" -H "x-access-key: $key" ${admin[@]+"${admin[@]}"})"
r=$(chat -H "x-helios-chat-id: $slow_chat" "$(ask "how far are you?" false)")
check "status question is answered during the run" '.choices[0].message.content | contains("where things stand")' "$r"
r=$(chat -H "x-helios-chat-id: $slow_chat" "$(ask "please stop" false)")
check "stop from the chat" '.choices[0].message.content | contains("stopped")' "$r"
sleep 1
check "the run is cancelled" '.status == "cancelled"' "$(api GET "/api/v1/runs/$slow_run")"

py=${SMOKE_PYTHON:-python3}
if "$py" -c 'import openai' 2>/dev/null; then
  out=$("$py" "$root/scripts/openai-client-check.py" "$server/v1" "$key" "$agent")
  check "official openai client parses answers" '.ok' "$out"
else
  echo "  - openai Python client not installed; skipped"
fi

echo "All $pass checks passed."
