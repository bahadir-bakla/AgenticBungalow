# Bungalow Inbox Playbook

Operational playbook for reducing WhatsApp + Instagram overload while keeping conversion speed high.

## 1) Unified Inbox Triage

Run `bungalow_message_triage` on every inbound message and attach returned tags.

Suggested tag taxonomy:

- `reservation_inquiry`
- `payment_or_confirmation`
- `cancellation_or_change`
- `complaint_or_risk`
- `general_question`
- `high_intent`
- `stale_conversation`

Queue rules:

- Priority `high`: reply target <= 3 min
- Priority `normal`: reply target <= 5 min
- Priority `low`: reply target <= 10 min
- Any conversation waiting >= 15 min becomes `high`

## 2) Fast Reservation Flow

1. Triage message (`bungalow_message_triage`)
2. Extract booking fields (`bungalow_inquiry_extract`)
3. If any field missing, ask `follow_up_question`
4. Query inventory (`bungalow_inventory_report`)
5. Build final response (`bungalow_quick_reply_router`)
6. Send options + pre-approval text

## Queue Behavior

- Runtime now applies triage before processing and prioritizes `high` messages first.
- `high` class examples: complaint/risk, cancellation/change, high-intent reservation.
- `normal/low` messages continue to process in arrival order behind high-priority queue.

## Auto-Reply Guardrails

- Night mode window: `23:00-08:00` (business timezone if configured, invalid timezone falls back to safe daytime `12:00`)
- Per-customer rate cap: max `5` auto replies in the last `15` minutes
- Spam filter: suppresses obvious spam patterns and repeated-character floods

Guard telemetry events:

- `inbox_guard_applied` with reason `night_mode`, `rate_limited`, or `spam_detected`
- Guarded safe replies use template keys like `guard_night_mode` and `guard_rate_limited`
- Spam suppression blocks LLM generation and does not auto-reply

## Inbox Metrics Endpoint

- `GET /ops/inbox/summary`
- Auth: same gateway authentication as other ops/admin endpoints
- Query params:
  - `limit` (default 300, max 1000)
  - `start_at` (RFC3339, optional)
  - `end_at` (RFC3339, optional)

Response summary includes:

- `message_count`, `replied_count`, `error_count`, `unanswered_count`
- `high_priority_count`
- `intent_counts`, `template_counts`
- `average_response_ms`
- `sla_within_target_rate`

## LLM Cost Audit (24h)

Use `GET /ops/inbox/events` over the last 24 hours and validate telemetry in `inbox_reply_sent` events.

Audit checks:

- `cache_hit` rate: target >= `25%` for repeated FAQ/general traffic
- `input_tokens_est` + `output_tokens_est`: watch for spikes and long-tail outliers
- `response_ms`: check p50/p95 trend after model routing (`hint:fast` / `hint:reasoning`)
- `model`: confirm low-risk requests are mostly routed to `hint:fast`

If cache hit is low (< 15%):

- verify `[memory] response_cache_enabled = true`
- verify duplicate prompts include stable channel + message formatting
- increase `response_cache_ttl_minutes` for repetitive traffic windows

## Instagram Webhook Endpoint

- `GET /instagram`
- Purpose: Meta webhook verification using `hub.mode`, `hub.verify_token`, `hub.challenge`
- `POST /instagram`
- Purpose: routes Instagram DMs through the same guard + triage + telemetry pipeline as `/webhook`
- Supports both lightweight JSON testing and raw Meta Instagram messaging payloads
- Request body:

```json
{
  "message": "Musaitlik var mi 2 kisi?",
  "sender": "ig_user_123"
}
```

Notes:

- `channel` is forced to `instagram` by endpoint handler.
- Guardrails (night mode, rate cap, spam) apply before LLM call.
- If `app_secret` is configured, `X-Hub-Signature-256` is verified before processing.

## Lightweight Dashboard

- `GET /dashboard`
- Purpose: token-based client operations screen for inbox KPIs (no mobile app required)
- Dashboard actions:
  - pair via `POST /pair` using one-time code
  - save bearer token locally in browser
  - fetch KPI from `/ops/inbox/summary`
  - fetch conversation feed from `/ops/inbox/conversations`
  - fetch selected thread timeline from `/ops/inbox/timeline`
  - fetch event stream from `/ops/inbox/events`
  - search reservation customers from `/ops/customers/search`
  - fetch reservation cards from `/ops/bookings/summary`
  - fetch Excel inventory rows from `/ops/inventory/rows`
  - fetch Excel endpoint data from `/ops/inventory/excel`

Customer identity model (current implementation):

- Leads are upserted by `phone_e164` in CRM store
- Reservation confirmations promote to `customers` + `reservations`
- Search is optimized for `name`, `surname`, and `phone_e164`

Dashboard/API filter params:

- `channel`
- `customer_id`
- `intent`
- `priority`
- `start_at`
- `end_at`

Recommended access hardening for client-only usage:

- Keep gateway pairing enabled
- Put dashboard behind reverse proxy access policy (Cloudflare Zero Trust or VPN)
- Share bearer tokens per client account, rotate periodically

## Daily Digest Tool

- Tool name: `inbox_daily_digest`
- Purpose: converts inbox summary KPIs into one operator-ready text message
- Optional params: `limit`, `start_at`, `end_at`

Daily automation helper:

- Tool name: `inbox_digest_schedule`
- Purpose: creates a daily agent cron job that runs digest generation for operator delivery
- Common defaults: `hour=9`, `minute=0`, timezone from business config
- Supports fallback delivery: if primary announce channel fails, sends the same digest to fallback channel/target

Example (primary WhatsApp, fallback Telegram):

```json
{
  "name": "inbox_digest_schedule",
  "arguments": {
    "name": "gun-sonu-digest",
    "hour": 21,
    "minute": 0,
    "tz": "Europe/Istanbul",
    "session_target": "isolated",
    "delivery": {
      "mode": "announce",
      "channel": "whatsapp",
      "to": "+90XXXXXXXXXX",
      "best_effort": true
    },
    "fallback_delivery": {
      "channel": "telegram",
      "to": "123456789"
    }
  }
}
```

## 3) Alternative Date Template

If exact dates are unavailable:

`Istediginiz tarihlerde uygunluk goremedim. Su alternatifler uygun: <option-1>, <option-2>. Uygunsa on onay alalim.`

## 4) Top 10 Quick Reply Templates

1. New lead greeting  
   `Merhaba, memnuniyetle yardimci olayim. Giris-cikis tarihinizi ve kisi sayinizi paylasir misiniz?`

2. Missing check-out  
   `Tesekkurler, giris tarihini aldim. Cikis tarihinizi de paylasir misiniz?`

3. Missing guests  
   `Tarihler tamam, kac kisi konaklayacaksiniz?`

4. Options available  
   `Belirttiginiz tarihler icin su seceneklerimiz uygun: <option-1>, <option-2>. Hangisiyle ilerleyelim?`

5. Alternative dates  
   `Istediginiz tarihlerde uygunluk goremedim. Su alternatifler uygun: <option-1>, <option-2>. Uygunsa on onay alalim.`

6. Pre-booking confirmation  
   `Seciminizi not aldim. On rezervasyon icin ad-soyad ve telefon numaranizi paylasir misiniz?`

7. Payment step  
   `On onay tamam. Kapora odemesi icin IBAN bilgimizi paylasiyorum, dekontu ilettiginizde rezervasyonu kesinlestirecegiz.`

8. Policy-safe discount response  
   `Size en uygun teklifi sunmak isteriz. Bu talep icin yetkili ekipten onay alip hizlica donecegim.`

9. Cancellation/change intake  
   `Elbette yardimci oluruz. Rezervasyon ad-soyad ve tarih bilgilerinizi paylasir misiniz?`

10. Slow response recovery  
   `Beklettigim icin ozur dilerim. Talebinizi onceliklendirdim, hemen kontrol edip net donuyorum.`

## 5) Human Handoff Policy (Exception Only)

Do not hand off by default. Use `human_handoff` only for:

- manual discount approval
- policy exception
- overbooking risk
- repeated low-confidence extraction
- complaint requiring operator intervention

Payload minimum:

- `summary`
- `reason`
- `channel`
- `conversation_id`
- `customer_id`
- `customer_message`
- `priority` (`high` only for urgent)
