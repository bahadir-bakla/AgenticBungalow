# Bungalow Operations MVP

This guide describes the minimum setup for a bungalow business using ZeroClaw as a 7/24 reservation operations assistant.

## Scope

- WhatsApp responder for inbound reservation requests
- Inventory and pricing lookup from Excel-exported CSV
- Human handoff for exceptions (custom discount, overbooking risk, policy edge cases)

## Config

Example `config.toml` section:

```toml
[business]
id = "biz_bungalow_001"
slug = "lakeview-bungalows"
name = "Lakeview Bungalows"
timezone = "Europe/Istanbul"
locale = "tr-TR"

[business.workspace]
enabled = true

[business.handoff]
enabled = true
default_target = "operator-inbox"

[business.agents]
whatsapp_responder = true
instagram_responder = false
staff_ops = false
analytics = false

[memory]
response_cache_enabled = true
response_cache_ttl_minutes = 180
response_cache_max_entries = 10000

[[model_routes]]
hint = "fast"
provider = "ollama"
model = "llama3.2"

[[model_routes]]
hint = "reasoning"
provider = "ollama"
model = "qwen2.5:14b"
```

When business identity is present (`id`, `slug`, or `name`), tool registry includes:

- `bungalow_inquiry_extract`
- `bungalow_inventory_report`
- `bungalow_message_triage`
- `bungalow_quick_reply_router`
- `inbox_daily_digest`
- `inbox_digest_schedule`

For scheduled digest delivery, configure primary + fallback channels in `inbox_digest_schedule` arguments.

Dashboard APIs:

- `GET /ops/inbox/summary`
- `GET /ops/inbox/events`
- `GET /ops/inbox/conversations`
- `GET /ops/inbox/timeline`
- `GET /ops/customers/search`
- `GET /ops/bookings/summary`
- `GET /ops/inventory/rows`
- `GET /ops/inventory/excel`

Dashboard routes:

- `GET /dashboard`
- `GET /dashboard/inventory`

## WhatsApp Inquiry Flow

1. Call `bungalow_message_triage` on raw incoming message text to assign intent and priority.
2. Call `bungalow_inquiry_extract` to parse booking fields.
3. If extractor reports missing fields, ask `follow_up_question` and wait for customer reply.
4. When `check_in`, `check_out`, and `guests` are ready, call `bungalow_inventory_report`.
5. Build fast customer-safe response with `bungalow_quick_reply_router`.
6. Reply with routed template output.

Example extraction call:

```json
{
  "name": "bungalow_inquiry_extract",
  "arguments": {
    "message": "10.03.2026 giris 12.03.2026 cikis 2 kisi"
  }
}
```

## Inventory CSV

Default path in workspace:

- `business/bungalow_inventory.csv`

Supported header aliases:

- `unit_id` or `id`
- `unit_name` or `name` or `bungalow_name`
- `status`
- `available_from` or `checkin_from` or `from`
- `available_to` or `checkout_to` or `to`
- `nightly_price` or `price` or `price_try`
- `currency`
- `max_guests` or `capacity` or `guests`
- `min_nights`
- `pet_friendly` or `pets_allowed`

Sample CSV:

```csv
unit_id,unit_name,status,available_from,available_to,nightly_price,currency,max_guests,min_nights,pet_friendly
A1,Lake View,available,2026-03-01,2026-03-31,4200,TRY,2,1,true
A2,Family House,available,2026-03-01,2026-03-31,5200,TRY,5,2,false
```

## Tool Call Example

```json
{
  "name": "bungalow_inventory_report",
  "arguments": {
    "check_in": "2026-03-10",
    "check_out": "2026-03-12",
    "guests": 2,
    "pet_friendly": true,
    "limit": 3
  }
}
```

## Operational Guardrails

- Never quote dates or prices that are not returned by `bungalow_inventory_report`.
- If no matching unit exists, propose nearby dates with this template:
  `Istediginiz tarihlerde uygunluk goremedim. Su alternatifler uygun: <option-1>, <option-2>. Uygunsa on onay alalim.`
- Do not trigger `human_handoff` by default for reservations; use it only on policy exception, overbooking risk, manual discount approval, or repeated low-confidence extraction.
- Keep pricing overrides and manual discounts behind operator approval.

## `human_handoff` Payload Standard

Use this payload only when escalation is truly required:

```json
{
  "summary": "Manual discount approval needed for 3-night stay",
  "reason": "Customer asks for price exception outside current policy",
  "target": "operator-inbox",
  "priority": "normal",
  "channel": "whatsapp",
  "conversation_id": "wamid-123",
  "customer_id": "+905551112233",
  "customer_message": "3 gece kalacagiz, ozel indirim olur mu?"
}
```
