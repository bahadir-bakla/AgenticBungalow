# API-Only Production Go-Live (10 Minutes)

This runbook is for API-only deployment (external LLM provider, no local LLM).

Default example in this repo targets Hugging Face Router with `zai-org/GLM-4.7-Flash`.

## Files in this setup

- `docker-compose.prod.api.yml`
- `dev/config.prod.api.toml`
- `dev/Caddyfile.prod`
- `.env.prod.example`

## 10-minute checklist

1. Prepare host and DNS
   - Point `A/AAAA` record of your API domain to the server.
   - Open ports `80` and `443` in firewall/security group.

2. Prepare secrets and config
    - Copy `.env.prod.example` to `.env.prod` and set `CADDY_DOMAIN`.
    - Edit `dev/config.prod.api.toml` and replace placeholders:
      - `api_key`
      - confirm `api_url = "https://router.huggingface.co/v1"`
      - confirm `default_provider = "custom"`
      - confirm `default_model = "zai-org/GLM-4.7-Flash"`
      - `channels_config.whatsapp.access_token`
      - `channels_config.whatsapp.phone_number_id`
      - `channels_config.whatsapp.verify_token`
     - `channels_config.instagram.access_token`
     - `channels_config.instagram.account_id`
     - `channels_config.instagram.verify_token`
     - `webhook.secret`

3. Start services
   - `docker compose -f docker-compose.prod.api.yml up -d`

4. Verify health
   - `docker compose -f docker-compose.prod.api.yml ps`
   - `curl -fsS https://<your-domain>/health`

5. Verify WhatsApp webhook
   - Meta callback URL: `https://<your-domain>/whatsapp`
   - Verify token must match `verify_token` in `dev/config.prod.api.toml`.
   - Subscribe to `messages` field.

6. Pair and protect ops endpoints
   - Keep `require_pairing = true` in gateway config.
   - Complete pairing once and use bearer token for `/ops/*` endpoints.
   - Meta webhooks on `/whatsapp` and `/instagram` do not use pairing; keep verify token and app secret checks enabled.

7. Smoke test message flow
   - Send one real inbound message.
   - Confirm response returned and event written in `/ops/inbox/events`.
   - If Instagram is enabled, set callback URL to `https://<your-domain>/instagram` and subscribe to Instagram messaging events.

8. Confirm cost controls are active
    - Verify `cache_hit`, `input_tokens_est`, `output_tokens_est`, `model`, `response_ms` fields exist in `inbox_reply_sent` events.
    - Run `scripts/smoke_test_api.sh https://<your-domain>` for a fast end-to-end check.
    - If your upstream model is slower, set `ZEROCLAW_GATEWAY_REQUEST_TIMEOUT_SECS=120` (or higher) in runtime env.

## Benchmark template

- Copy `docs/model-benchmark-template.csv` and score at least 7 repeated business prompts.
- Compare latency, tone, booking capture, and handoff safety before switching provider or route logic.

9. Backup baseline
   - Snapshot volume or copy `/zeroclaw-data` to a safe location.

10. Set restart policy and monitoring
   - `restart: unless-stopped` is already enabled.
   - Track logs: `docker compose -f docker-compose.prod.api.yml logs -f zeroclaw`.

## Deploy commands

```bash
cp .env.prod.example .env.prod
$EDITOR .env.prod
$EDITOR dev/config.prod.api.toml
docker compose -f docker-compose.prod.api.yml up -d
docker compose -f docker-compose.prod.api.yml ps
curl -fsS https://<your-domain>/health
bash scripts/smoke_test_api.sh https://<your-domain>
```

## Rollback

```bash
docker compose -f docker-compose.prod.api.yml down
git checkout -- docker-compose.prod.api.yml dev/config.prod.api.toml dev/Caddyfile.prod .env.prod.example docs/api-production-go-live.md
```
