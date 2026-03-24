# Embedded Business Runtime

ZeroClaw can be embedded as the per-business agent runtime behind a larger mobile or backend product.

## Current foundation

- `config.business` defines the host application's business identity and feature toggles.
- `business.workspace.enabled = true` isolates each business into its own runtime workspace.
- `ZEROCLAW_BUSINESS_ID`, `ZEROCLAW_BUSINESS_SLUG`, and `ZEROCLAW_BUSINESS_NAME` let the host app inject tenant identity at startup.
- Gateway and channel ingress now scope memory keys and health metadata with the active business context.
- Human handoff can now persist structured escalation requests under each business workspace via the `human_handoff` tool.
- Business responder skeleton prompts now activate tenant-specific customer-support behavior for webhook and WhatsApp ingress.
- `business.agents.staff_ops` and `business.agents.analytics` now synthesize built-in delegate-agent skeletons when no explicit override is configured.
- Gateway now exposes authenticated business-ingest contracts at `POST /business/staff-ops` and `POST /business/analytics/events` for host apps to persist operational and acquisition data.

## Intended embedding model

- One host application manages many businesses.
- Each business gets its own ZeroClaw runtime context, workspace, memory, and channel state.
- Shared code stays in the app binary; isolated state lives under per-business workspace roots.
- Channel adapters remain transport-focused; business policy lives in config and future business agents.

## Planned business agents

- `whatsapp_responder`: replies to WhatsApp messages and escalates unknown cases to a human operator.
- `instagram_responder`: mirrors the same human-handoff flow for Instagram.
- `staff_ops`: reports daily appointments, services delivered, satisfaction, and incentive metrics.
- `analytics`: tracks customer acquisition and attribution such as ads vs. organic.

## Host ingest examples

Use the gateway bearer token when pairing is enabled.

```json
POST /business/staff-ops
Authorization: Bearer <token>
Content-Type: application/json

{
  "period_start": "2026-03-10T08:00:00Z",
  "period_end": "2026-03-10T20:00:00Z",
  "appointments_scheduled": 18,
  "appointments_completed": 14,
  "appointments_cancelled": 2,
  "appointments_no_show": 1,
  "handoffs_open": 3,
  "handoffs_resolved": 4,
  "satisfaction_score": 4.8,
  "notes": "Strong ortho demand after whitening campaign"
}
```

```json
POST /business/analytics/events
Authorization: Bearer <token>
Content-Type: application/json

{
  "event_type": "lead_created",
  "occurred_at": "2026-03-10T12:30:00Z",
  "customer_id": "customer_42",
  "session_id": "session_88",
  "source": "instagram",
  "medium": "organic",
  "campaign": "spring-smile",
  "value": 90.0,
  "currency": "USD",
  "metadata": {
    "entry_point": "bio_link",
    "landing_page": "/offers/smile"
  }
}
```

ZeroClaw stores these records under the active business workspace:

- `business/staff_ops/*.json`
- `business/analytics/*.json`

The initial business agents can query these records with:

- `staff_ops_report`
- `analytics_report`

Gateway also exposes these report surfaces for ops and admin dashboards:

```text
GET /ops/staff-ops/report?limit=30
Authorization: Bearer <token>
```

Returns aggregate KPIs, daily trends, and a latest-vs-previous comparison.

```text
GET /admin/analytics/report?limit=100&start_at=2026-03-10T00:00:00Z&end_at=2026-03-12T00:00:00Z
Authorization: Bearer <token>
```

Returns filtered event counts, source/campaign breakdowns, and a built-in conversion funnel across:

- `lead_created`
- `qualified_lead`
- `appointment_booked`
- `consultation_completed`
- `purchase_completed`

For compact dashboard cards, use:

```text
GET /ops/staff-ops/summary?limit=30
Authorization: Bearer <token>
```

```text
GET /admin/analytics/summary?limit=100&start_at=2026-03-10T00:00:00Z&end_at=2026-03-12T00:00:00Z
Authorization: Bearer <token>
```

These summary endpoints return dashboard-ready headline metrics, top breakdowns, and compact comparison data without the full report payload.

For spreadsheet exports, use:

```text
GET /ops/staff-ops/export.csv?limit=30
Authorization: Bearer <token>
```

```text
GET /admin/analytics/export.csv?limit=100&start_at=2026-03-10T00:00:00Z&end_at=2026-03-12T00:00:00Z
Authorization: Bearer <token>
```

These endpoints return `text/csv` attachments for direct host-app download or dashboard import.

For short-lived signed links (download without bearer header), create a signature first:

```json
POST /exports/sign
Authorization: Bearer <token>
Content-Type: application/json

{
  "export": "analytics_csv",
  "limit": 100,
  "start_at": "2026-03-10T00:00:00Z",
  "end_at": "2026-03-12T00:00:00Z",
  "ttl_secs": 180
}
```

Use the returned `signed_path` directly until it expires.

For host-managed scheduled exports, use:

```json
POST /exports/schedules
Authorization: Bearer <token>
Content-Type: application/json

{
  "name": "daily staff ops export",
  "kind": "staff_ops_csv",
  "expression": "0 9 * * *",
  "limit": 30,
  "keep_last_n": 20
}
```

```text
GET /exports/schedules
PATCH /exports/schedules/<schedule_id>
DELETE /exports/schedules/<schedule_id>
POST /exports/schedules/<schedule_id>/run
GET /exports/schedules/<schedule_id>/runs
GET /exports/schedules/<schedule_id>/runs/<run_id>/download.csv
```

These endpoints persist export schedule contracts and run history under `business/exports/`.

`keep_last_n` controls retention of run records and CSV files per schedule; older runs are pruned automatically after each new run.

For export health telemetry:

```text
GET /exports/telemetry/summary?limit=100
Authorization: Bearer <token>
```

The summary includes success/failure counts, success rate, latest run timestamp, and latest error details.

For export audit history:

```text
GET /exports/audit?limit=100
Authorization: Bearer <token>
```

You can attach `X-Export-Actor` on schedule create/update/delete/run requests to preserve operator identity in audit events.

For dashboard-ready export cards:

```text
GET /exports/dashboard?limit=100&window_hours=24
Authorization: Bearer <token>
```

This summary returns schedule counts, due schedules, run success rate, average duration, and top failing schedules.

To sign a specific scheduled run artifact download:

```json
POST /exports/sign
Authorization: Bearer <token>
Content-Type: application/json

{
  "export": "schedule_run_csv",
  "schedule_id": "<schedule_id>",
  "run_id": "<run_id>",
  "ttl_secs": 180
}
```

When the built-in scheduler is enabled, due export schedules are executed automatically and CSV outputs are written to `business/exports/outputs/`.

## Rollout order

1. Business identity and workspace isolation.
2. Tenant-aware ingress and memory scoping.
3. Human handoff contract for unresolved conversations.
4. Business-specific responder agents.
5. Staff operations and analytics agents.

## Rollback

- Disable `business.workspace.enabled` to fall back to the legacy shared workspace model.
- Omit `config.business` fields to keep ZeroClaw operating as a single-tenant runtime.
