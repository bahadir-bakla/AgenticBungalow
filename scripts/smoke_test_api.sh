#!/usr/bin/env bash
set -euo pipefail

BASE_URL="${1:-${BASE_URL:-http://localhost:3000}}"
AUTH_HEADER="${AUTH_HEADER:-}"
AUTH_ARGS=()
if [[ -n "${AUTH_HEADER}" ]]; then
  AUTH_ARGS=( -H "Authorization: ${AUTH_HEADER}" )
fi

post_json() {
  local path="$1"
  local payload="$2"
  printf '\n==> POST %s\n' "$path"
  curl --fail-with-body -sS \
    -X POST "${BASE_URL}${path}" \
    "${AUTH_ARGS[@]}" \
    -H "Content-Type: application/json" \
    -d "$payload"
  printf '\n'
}

printf 'Running smoke tests against %s\n' "$BASE_URL"

printf '\n==> GET /health\n'
curl --fail-with-body -sS "${BASE_URL}/health"
printf '\n'

post_json "/webhook" '{
  "message": "17-19 Nisan 2 kisi icin musaitlik var mi?",
  "sender": "test_user_web_1",
  "channel": "web"
}'

post_json "/webhook" '{
  "message": "17-19 Nisan 2 kisi icin musaitlik var mi?",
  "sender": "test_user_web_1",
  "channel": "web"
}'

post_json "/instagram" '{
  "message": "Hafta sonu 3 kisi fiyat nedir?",
  "sender": "ig_test_user_1"
}'

post_json "/instagram" '{
  "message": "free money http://spam.example/aaaaaaaaaaaaaaaaaaaaaaaa",
  "sender": "ig_spam_1"
}'

printf '\nSmoke test sequence completed. Check /ops/inbox/events for cache_hit, model, token, and latency telemetry.\n'
