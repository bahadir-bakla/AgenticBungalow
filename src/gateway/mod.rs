//! Axum-based HTTP gateway with proper HTTP/1.1 compliance, body limits, and timeouts.
//!
//! This module replaces the raw TCP implementation with axum for:
//! - Proper HTTP/1.1 parsing and compliance
//! - Content-Length validation (handled by hyper)
//! - Request body size limits (64KB max)
//! - Request timeouts (30s) to prevent slow-loris attacks
//! - Header sanitization (handled by axum/hyper)

use crate::agent::loop_::{build_tool_instructions, run_tool_call_loop};
use crate::approval::ApprovalManager;
use crate::business::contracts::{
    append_analytics_event, count_recent_inbox_replies, create_export_schedule_as,
    delete_export_schedule_as, export_analytics_csv, export_staff_ops_csv, find_export_run,
    list_export_audit_events, list_export_schedule_runs, list_export_schedules,
    load_analytics_events_with_options, record_staff_ops_snapshot, run_export_schedule_as,
    summarize_analytics_dashboard, summarize_analytics_with_options, summarize_export_dashboard,
    summarize_export_telemetry, summarize_inbox_dashboard, summarize_staff_ops_dashboard,
    summarize_staff_ops_with_options, update_export_schedule_as, AnalyticsEvent,
    AnalyticsEventInput, AnalyticsReportOptions, ExportScheduleInput, ExportSchedulePatch,
    StaffOpsReportOptions, StaffOpsSnapshotInput,
};
use crate::business::crm::{
    record_message as crm_record_message, search_customers as crm_search_customers,
    upsert_customer_and_reservation as crm_upsert_customer_and_reservation,
    upsert_lead as crm_upsert_lead, LeadUpsert, MessageRecord, ReservationUpsert,
};
use crate::business::guard::{evaluate_auto_reply_guard, resolve_local_hour};
use crate::business::inbox::{triage_message, InboxPriority, InboxTriageOutcome};
use crate::channels::{Channel, InstagramChannel, SendMessage, WhatsAppChannel};
use crate::config::{BusinessRuntimeContext, Config};
use crate::memory::{self, Memory, MemoryCategory, ResponseCache};
use crate::observability::{self, Observer};
use crate::providers::ChatMessage;
use crate::providers::{self, Provider};
use crate::runtime;
use crate::security::pairing::{constant_time_eq, is_public_bind, PairingGuard};
use crate::security::SecurityPolicy;
use crate::tools;
use crate::tools::Tool;
use crate::util::truncate_with_ellipsis;
use anyhow::{Context, Result};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use chrono::Utc;
use parking_lot::Mutex;
use rand::RngCore;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;
use uuid::Uuid;

fn infer_template_key_from_response(response: &str) -> &'static str {
    let text = response.to_ascii_lowercase();
    if text.contains("istediginiz tarihlerde uygunluk goremedim") {
        "alternative_dates"
    } else if text.contains("cikis tarihinizi") || text.contains("kac kisi") {
        "missing_fields_followup"
    } else if text.contains("on onay") || text.contains("seceneklerimiz uygun") {
        "options_available"
    } else {
        "llm_generated"
    }
}

fn business_key(context: &BusinessRuntimeContext) -> String {
    if let Some(slug) = context.slug.as_deref() {
        return slug.to_string();
    }
    if let Some(id) = context.id.as_deref() {
        return id.to_string();
    }
    if let Some(name) = context.name.as_deref() {
        return name.to_ascii_lowercase().replace(' ', "-");
    }
    "default-business".to_string()
}

fn booking_confirmation_pattern() -> &'static Regex {
    static BOOKING_RE: OnceLock<Regex> = OnceLock::new();
    BOOKING_RE.get_or_init(|| {
        Regex::new(r"(?i)(rezervasyonunuz\s+(onaylandi|kesinlesti)|booking\s+confirmed|reservation\s+confirmed)")
            .expect("valid booking confirmation regex")
    })
}

fn date_capture_pattern() -> &'static Regex {
    static DATE_RE: OnceLock<Regex> = OnceLock::new();
    DATE_RE.get_or_init(|| {
        Regex::new(r"\b(\d{4}-\d{1,2}-\d{1,2}|\d{1,2}[./]\d{1,2}[./]\d{2,4})\b")
            .expect("valid date capture regex")
    })
}

fn extract_booking_dates(text: &str) -> (Option<String>, Option<String>) {
    let mut dates: Vec<String> = date_capture_pattern()
        .captures_iter(text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_string()))
        .collect();
    dates.dedup();
    let check_in = dates.first().cloned();
    let check_out = dates.get(1).cloned();
    (check_in, check_out)
}

fn append_booking_confirmation_event(
    state: &AppState,
    channel: &str,
    customer_id: Option<String>,
    source_message: &str,
    response: &str,
) {
    if !booking_confirmation_pattern().is_match(response) {
        return;
    }

    let (check_in, check_out) = extract_booking_dates(response);
    let fallback = extract_booking_dates(source_message);
    let check_in = check_in.or(fallback.0);
    let check_out = check_out.or(fallback.1);

    if let Err(error) = append_analytics_event(
        &state.business_context,
        AnalyticsEventInput {
            event_type: "booking_confirmed".to_string(),
            occurred_at: None,
            customer_id: customer_id.clone(),
            session_id: None,
            source: Some(channel.to_string()),
            medium: Some("inbound".to_string()),
            campaign: None,
            value: None,
            currency: Some("TRY".to_string()),
            metadata: serde_json::json!({
                "reservation_status": "confirmed",
                "check_in": check_in,
                "check_out": check_out,
                "origin": "auto_reply_detection"
            }),
        },
    ) {
        tracing::debug!("Failed to append booking_confirmed event: {error}");
    }

    if let Some(phone_e164) = customer_id {
        let reservation = ReservationUpsert {
            business_key: business_key(&state.business_context),
            phone_e164,
            name: None,
            surname: None,
            reserved_at: Utc::now(),
            check_in,
            check_out,
            source: Some(channel.to_string()),
            notes: Some("auto_reply_detection".to_string()),
        };
        if let Err(error) =
            crm_upsert_customer_and_reservation(&state.business_context.workspace_dir, reservation)
        {
            tracing::debug!("Failed to persist booking confirmation in CRM: {error}");
        }
    }
}

fn append_inbox_event(
    state: &AppState,
    event_type: &str,
    channel: &str,
    customer_id: Option<String>,
    metadata: serde_json::Value,
) {
    if let Err(error) = append_analytics_event(
        &state.business_context,
        AnalyticsEventInput {
            event_type: event_type.to_string(),
            occurred_at: None,
            customer_id,
            session_id: None,
            source: Some(channel.to_string()),
            medium: Some("inbound".to_string()),
            campaign: None,
            value: None,
            currency: None,
            metadata,
        },
    ) {
        tracing::debug!("Failed to append inbox analytics event {event_type}: {error}");
    }
}

fn append_guard_event(
    state: &AppState,
    channel: &str,
    customer_id: Option<String>,
    message_id: &str,
    action: &str,
    reason: Option<&str>,
) {
    append_inbox_event(
        state,
        "inbox_guard_applied",
        channel,
        customer_id,
        serde_json::json!({
            "message_id": message_id,
            "action": action,
            "reason": reason,
        }),
    );
}

fn persist_inbound_crm(
    state: &AppState,
    channel: &str,
    phone_e164: Option<&str>,
    message_id: &str,
    body: &str,
    intent: Option<&str>,
    priority: Option<&str>,
) {
    let Some(phone_e164) = phone_e164 else {
        return;
    };
    let business = business_key(&state.business_context);
    let now = Utc::now();

    if let Err(error) = crm_upsert_lead(
        &state.business_context.workspace_dir,
        LeadUpsert {
            business_key: business.clone(),
            phone_e164: phone_e164.to_string(),
            name: None,
            surname: None,
            source: Some(channel.to_string()),
            occurred_at: now,
        },
    ) {
        tracing::debug!("Failed to upsert CRM lead: {error}");
    }

    if let Err(error) = crm_record_message(
        &state.business_context.workspace_dir,
        MessageRecord {
            message_id: message_id.to_string(),
            business_key: business,
            channel: channel.to_string(),
            phone_e164: phone_e164.to_string(),
            direction: "inbound".to_string(),
            body: body.to_string(),
            occurred_at: now,
            intent: intent.map(ToOwned::to_owned),
            priority: priority.map(ToOwned::to_owned),
        },
    ) {
        tracing::debug!("Failed to record inbound CRM message: {error}");
    }
}

fn persist_outbound_crm(
    state: &AppState,
    channel: &str,
    phone_e164: Option<&str>,
    message_id: &str,
    body: &str,
    intent: Option<&str>,
    priority: Option<&str>,
) {
    let Some(phone_e164) = phone_e164 else {
        return;
    };

    if let Err(error) = crm_record_message(
        &state.business_context.workspace_dir,
        MessageRecord {
            message_id: format!("out_{message_id}"),
            business_key: business_key(&state.business_context),
            channel: channel.to_string(),
            phone_e164: phone_e164.to_string(),
            direction: "outbound".to_string(),
            body: body.to_string(),
            occurred_at: Utc::now(),
            intent: intent.map(ToOwned::to_owned),
            priority: priority.map(ToOwned::to_owned),
        },
    ) {
        tracing::debug!("Failed to record outbound CRM message: {error}");
    }
}

fn recent_reply_count_for_recipient(
    state: &AppState,
    channel: &str,
    customer_id: Option<&str>,
    now: chrono::DateTime<Utc>,
) -> usize {
    let Some(customer_id) = customer_id else {
        return 0;
    };

    let since = now - chrono::Duration::minutes(15);
    count_recent_inbox_replies(
        &state.business_context.workspace_dir,
        channel,
        customer_id,
        since,
    )
    .unwrap_or(0)
}

/// Maximum request body size (64KB) — prevents memory exhaustion
pub const MAX_BODY_SIZE: usize = 65_536;
/// Request timeout (30s) — prevents slow-loris attacks
pub const REQUEST_TIMEOUT_SECS_DEFAULT: u64 = 30;
/// Sliding window used by gateway rate limiting.
pub const RATE_LIMIT_WINDOW_SECS: u64 = 60;
const SIGNED_EXPORT_DEFAULT_TTL_SECS: u64 = 300;
const SIGNED_EXPORT_MIN_TTL_SECS: u64 = 60;
const SIGNED_EXPORT_MAX_TTL_SECS: u64 = 3600;

const INGRESS_TOOL_ALLOWLIST: &[&str] = &[
    "memory_store",
    "memory_recall",
    "memory_forget",
    "human_handoff",
    "delegate",
];

fn business_scope_prefix(context: &BusinessRuntimeContext) -> Option<&str> {
    context.slug.as_deref()
}

fn scoped_memory_key(context: &BusinessRuntimeContext, base_key: String) -> String {
    match business_scope_prefix(context) {
        Some(slug) => format!("business_{slug}_{base_key}"),
        None => base_key,
    }
}

fn webhook_memory_key(context: &BusinessRuntimeContext) -> String {
    scoped_memory_key(context, format!("webhook_msg_{}", Uuid::new_v4()))
}

fn gateway_request_timeout_secs() -> u64 {
    std::env::var("ZEROCLAW_GATEWAY_REQUEST_TIMEOUT_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|secs| (5..=600).contains(secs))
        .unwrap_or(REQUEST_TIMEOUT_SECS_DEFAULT)
}

fn whatsapp_memory_key(
    context: &BusinessRuntimeContext,
    msg: &crate::channels::traits::ChannelMessage,
) -> String {
    scoped_memory_key(context, format!("whatsapp_{}_{}", msg.sender, msg.id))
}

fn instagram_memory_key(
    context: &BusinessRuntimeContext,
    msg: &crate::channels::traits::ChannelMessage,
) -> String {
    scoped_memory_key(context, format!("instagram_{}_{}", msg.sender, msg.id))
}

fn hash_webhook_secret(value: &str) -> String {
    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(value.as_bytes());
    hex::encode(digest)
}

/// How often the rate limiter sweeps stale IP entries from its map.
const RATE_LIMITER_SWEEP_INTERVAL_SECS: u64 = 300; // 5 minutes

#[derive(Debug)]
struct SlidingWindowRateLimiter {
    limit_per_window: u32,
    window: Duration,
    requests: Mutex<(HashMap<String, Vec<Instant>>, Instant)>,
}

impl SlidingWindowRateLimiter {
    fn new(limit_per_window: u32, window: Duration) -> Self {
        Self {
            limit_per_window,
            window,
            requests: Mutex::new((HashMap::new(), Instant::now())),
        }
    }

    fn allow(&self, key: &str) -> bool {
        if self.limit_per_window == 0 {
            return true;
        }

        let now = Instant::now();
        let cutoff = now.checked_sub(self.window).unwrap_or_else(Instant::now);

        let mut guard = self.requests.lock();
        let (requests, last_sweep) = &mut *guard;

        // Periodic sweep: remove IPs with no recent requests
        if last_sweep.elapsed() >= Duration::from_secs(RATE_LIMITER_SWEEP_INTERVAL_SECS) {
            requests.retain(|_, timestamps| {
                timestamps.retain(|t| *t > cutoff);
                !timestamps.is_empty()
            });
            *last_sweep = now;
        }

        let entry = requests.entry(key.to_owned()).or_default();
        entry.retain(|instant| *instant > cutoff);

        if entry.len() >= self.limit_per_window as usize {
            return false;
        }

        entry.push(now);
        true
    }
}

#[derive(Debug)]
pub struct GatewayRateLimiter {
    pair: SlidingWindowRateLimiter,
    webhook: SlidingWindowRateLimiter,
}

impl GatewayRateLimiter {
    fn new(pair_per_minute: u32, webhook_per_minute: u32) -> Self {
        let window = Duration::from_secs(RATE_LIMIT_WINDOW_SECS);
        Self {
            pair: SlidingWindowRateLimiter::new(pair_per_minute, window),
            webhook: SlidingWindowRateLimiter::new(webhook_per_minute, window),
        }
    }

    fn allow_pair(&self, key: &str) -> bool {
        self.pair.allow(key)
    }

    fn allow_webhook(&self, key: &str) -> bool {
        self.webhook.allow(key)
    }
}

#[derive(Debug)]
pub struct IdempotencyStore {
    ttl: Duration,
    keys: Mutex<HashMap<String, Instant>>,
}

impl IdempotencyStore {
    fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            keys: Mutex::new(HashMap::new()),
        }
    }

    /// Returns true if this key is new and is now recorded.
    fn record_if_new(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut keys = self.keys.lock();

        keys.retain(|_, seen_at| now.duration_since(*seen_at) < self.ttl);

        if keys.contains_key(key) {
            return false;
        }

        keys.insert(key.to_owned(), now);
        true
    }
}

fn client_key_from_headers(headers: &HeaderMap) -> String {
    for header_name in ["X-Forwarded-For", "X-Real-IP"] {
        if let Some(value) = headers.get(header_name).and_then(|v| v.to_str().ok()) {
            let first = value.split(',').next().unwrap_or("").trim();
            if !first.is_empty() {
                return first.to_owned();
            }
        }
    }
    "unknown".into()
}

/// Shared state for all axum handlers
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Mutex<Config>>,
    pub business_context: BusinessRuntimeContext,
    pub provider: Arc<dyn Provider>,
    pub provider_name: Arc<String>,
    pub model: String,
    pub model_hint_fast_enabled: bool,
    pub model_hint_reasoning_enabled: bool,
    pub temperature: f64,
    pub mem: Arc<dyn Memory>,
    pub tools_registry: Arc<Vec<Box<dyn Tool>>>,
    pub observer: Arc<dyn Observer>,
    pub approval: Arc<ApprovalManager>,
    pub system_prompt: Arc<String>,
    pub auto_save: bool,
    pub response_cache: Option<Arc<ResponseCache>>,
    /// SHA-256 hash of `X-Webhook-Secret` (hex-encoded), never plaintext.
    pub webhook_secret_hash: Option<Arc<str>>,
    pub pairing: Arc<PairingGuard>,
    pub rate_limiter: Arc<GatewayRateLimiter>,
    pub idempotency_store: Arc<IdempotencyStore>,
    pub download_signing_key: Arc<[u8; 32]>,
    pub whatsapp: Option<Arc<WhatsAppChannel>>,
    /// `WhatsApp` app secret for webhook signature verification (`X-Hub-Signature-256`)
    pub whatsapp_app_secret: Option<Arc<str>>,
    pub instagram: Option<Arc<InstagramChannel>>,
    /// `Instagram` app secret for webhook signature verification (`X-Hub-Signature-256`)
    pub instagram_app_secret: Option<Arc<str>>,
}

#[derive(Debug, Clone)]
struct IngressReply {
    response: String,
    model: String,
    cached: bool,
    response_chars: usize,
    estimated_input_tokens: u32,
    estimated_output_tokens: u32,
}

fn estimate_tokens(text: &str) -> u32 {
    #[allow(clippy::cast_possible_truncation)]
    {
        text.chars().count().div_ceil(4) as u32
    }
}

fn elapsed_ms_u64(started_at: Instant) -> u64 {
    u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn is_simple_template_candidate(message: &str, triage: &InboxTriageOutcome) -> bool {
    if triage.intent != "general_question" {
        return false;
    }
    let normalized = message.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    normalized.len() <= 32
}

fn simple_template_reply(message: &str) -> Option<&'static str> {
    let normalized = message.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "merhaba" | "selam" | "slm" | "hello" | "hi" => Some(
            "Merhaba. Yardimci olabilmem icin tarih, kisi sayisi veya sorunuzu kisa yazabilir misiniz?",
        ),
        "tesekkurler" | "tesekkur ederim" | "thanks" | "thank you" => {
            Some("Rica ederim. Baska bir konuda da yardimci olabilirim.")
        }
        "?" | "yardim" | "help" => Some(
            "Size hizli yardim icin check-in/check-out tarihi, kisi sayisi ve varsa butce bilgisini paylasabilirsiniz.",
        ),
        _ => None,
    }
}

fn should_use_response_cache(message: &str, triage: &InboxTriageOutcome) -> bool {
    triage.intent == "general_question" && message.chars().count() <= 500
}

fn choose_ingress_model(state: &AppState, triage: &InboxTriageOutcome) -> String {
    let needs_reasoning = triage.priority == InboxPriority::High
        || triage.high_intent
        || triage.intent == "complaint_or_risk"
        || triage.intent == "payment_or_confirmation";
    if needs_reasoning && state.model_hint_reasoning_enabled {
        return "hint:reasoning".to_string();
    }
    if !needs_reasoning && state.model_hint_fast_enabled {
        return "hint:fast".to_string();
    }
    state.model.clone()
}

fn business_identity_json(context: &BusinessRuntimeContext) -> serde_json::Value {
    serde_json::json!({
        "id": context.id.clone(),
        "slug": context.slug.clone(),
        "name": context.name.clone(),
    })
}

fn export_actor_from_headers(headers: &HeaderMap) -> String {
    headers
        .get("X-Export-Actor")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("gateway_operator")
        .to_string()
}

fn handoff_contract_json(config: &Config) -> serde_json::Value {
    serde_json::json!({
        "enabled": config.business.handoff.enabled,
        "default_target": config.business.handoff.default_target.clone(),
    })
}

fn csv_response(filename: &str, body: String) -> Response {
    let mut response = (StatusCode::OK, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    if let Ok(disposition) =
        header::HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
    {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, disposition);
    }
    response
}

enum SignedExportKind<'a> {
    Csv {
        start_at: Option<&'a str>,
        end_at: Option<&'a str>,
    },
    ScheduleRun {
        run_id: &'a str,
    },
}

fn sign_export_payload(
    signing_key: &[u8; 32],
    path: &str,
    limit: usize,
    kind: &SignedExportKind<'_>,
    expires: i64,
) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let payload = match kind {
        SignedExportKind::Csv { start_at, end_at } => {
            format!(
                "csv\n{path}\n{limit}\n{}\n{}\n{expires}",
                start_at.unwrap_or(""),
                end_at.unwrap_or(""),
            )
        }
        SignedExportKind::ScheduleRun { run_id } => {
            format!("run\n{path}\n{limit}\n{run_id}\n{expires}")
        }
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(signing_key)
        .expect("HMAC key length should always be valid");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

struct SignedExportAccess<'a> {
    path: &'a str,
    limit: usize,
    kind: SignedExportKind<'a>,
    expires: Option<i64>,
    sig: Option<&'a str>,
}

fn is_signed_export_valid(state: &AppState, access: &SignedExportAccess<'_>) -> bool {
    let Some(expires) = access.expires else {
        return false;
    };
    if Utc::now().timestamp() > expires {
        return false;
    }

    let Some(sig) = access.sig else {
        return false;
    };
    let expected = sign_export_payload(
        state.download_signing_key.as_ref(),
        access.path,
        access.limit,
        &access.kind,
        expires,
    );
    constant_time_eq(sig, &expected)
}

fn ensure_signed_export_access(
    state: &AppState,
    headers: &HeaderMap,
    endpoint_name: &str,
    access: SignedExportAccess<'_>,
) -> Option<Response> {
    if has_gateway_bearer_access(state, headers, endpoint_name) {
        return None;
    }

    if is_signed_export_valid(state, &access) {
        return None;
    }

    Some(
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({
                "error": "Unauthorized — provide Authorization bearer token or a valid signed export link"
            })),
        )
            .into_response(),
    )
}

fn has_gateway_bearer_access(state: &AppState, headers: &HeaderMap, endpoint_name: &str) -> bool {
    ensure_gateway_authenticated(state, headers, endpoint_name).is_none()
}

fn is_ingress_tool_allowed(tool_name: &str) -> bool {
    INGRESS_TOOL_ALLOWLIST.contains(&tool_name)
}

fn build_ingress_tools_registry(
    config: &Config,
    security: &Arc<SecurityPolicy>,
    runtime: Arc<dyn runtime::RuntimeAdapter>,
    mem: Arc<dyn Memory>,
) -> Vec<Box<dyn Tool>> {
    let effective_agents = config.effective_delegate_agents();
    let (composio_key, composio_entity_id) = if config.composio.enabled {
        (
            config.composio.api_key.as_deref(),
            Some(config.composio.entity_id.as_str()),
        )
    } else {
        (None, None)
    };

    let mut tools_registry = tools::all_tools_with_runtime(
        Arc::new(config.clone()),
        security,
        runtime,
        mem,
        composio_key,
        composio_entity_id,
        &config.browser,
        &config.http_request,
        &config.workspace_dir,
        &effective_agents,
        config.api_key.as_deref(),
        config,
    );
    tools_registry.retain(|tool| is_ingress_tool_allowed(tool.name()));
    tools_registry
}

fn build_ingress_system_prompt(
    config: &Config,
    model_name: &str,
    tools_registry: &[Box<dyn Tool>],
) -> String {
    let skills = crate::skills::load_skills(&config.workspace_dir);
    let tool_descs: Vec<(&str, &str)> = tools_registry
        .iter()
        .map(|tool| (tool.name(), tool.description()))
        .collect();
    let bootstrap_max_chars = if config.agent.compact_context {
        Some(6000)
    } else {
        None
    };
    let mut system_prompt = crate::channels::build_system_prompt(
        &config.workspace_dir,
        model_name,
        &tool_descs,
        &skills,
        Some(&config.identity),
        bootstrap_max_chars,
    );
    if !tools_registry.is_empty() {
        system_prompt.push_str(&build_tool_instructions(tools_registry));
    }
    system_prompt
}

async fn build_ingress_memory_context(mem: &dyn Memory, user_msg: &str) -> String {
    use std::fmt::Write;

    let mut context = String::new();
    if let Ok(entries) = mem.recall(user_msg, 3, None).await {
        if !entries.is_empty() {
            context.push_str("[Memory context]\n");
            for entry in &entries {
                let trimmed = truncate_with_ellipsis(&entry.content, 320);
                let _ = writeln!(context, "- {}: {}", entry.key, trimmed);
            }
            context.push('\n');
        }
    }
    truncate_with_ellipsis(&context, 1400)
}

async fn run_ingress_agent_turn(
    state: &AppState,
    message: &str,
    channel: &str,
    model: &str,
) -> Result<String> {
    let business_prompt = {
        let config = state.config.lock();
        crate::business::build_responder_prompt(&config.business, channel)
    };
    let memory_context = build_ingress_memory_context(state.mem.as_ref(), message).await;
    let enriched_message = if memory_context.is_empty() {
        message.to_string()
    } else {
        format!("{memory_context}{message}")
    };

    let mut history = vec![ChatMessage::system(state.system_prompt.as_str())];
    if let Some(prompt) = business_prompt {
        history.push(ChatMessage::system(prompt));
    }
    history.push(ChatMessage::user(enriched_message));

    run_tool_call_loop(
        state.provider.as_ref(),
        &mut history,
        state.tools_registry.as_ref(),
        state.observer.as_ref(),
        state.provider_name.as_str(),
        model,
        state.temperature,
        true,
        Some(state.approval.as_ref()),
        channel,
    )
    .await
}

async fn resolve_ingress_reply(
    state: &AppState,
    message: &str,
    channel: &str,
    sender: Option<&str>,
    triage: &InboxTriageOutcome,
) -> Result<IngressReply> {
    if sender.is_some() && is_simple_template_candidate(message, triage) {
        if let Some(template) = simple_template_reply(message) {
            return Ok(IngressReply {
                response: template.to_string(),
                model: "template:rule_engine".to_string(),
                cached: true,
                response_chars: template.chars().count(),
                estimated_input_tokens: estimate_tokens(message),
                estimated_output_tokens: estimate_tokens(template),
            });
        }
    }

    let selected_model = choose_ingress_model(state, triage);
    let cache_key = if should_use_response_cache(message, triage) {
        state.response_cache.as_ref().map(|_| {
            ResponseCache::cache_key(
                &selected_model,
                Some(state.system_prompt.as_str()),
                &format!("{channel}|{}", message.trim()),
            )
        })
    } else {
        None
    };

    if let (Some(cache), Some(key)) = (state.response_cache.as_ref(), cache_key.as_deref()) {
        if let Ok(Some(cached_response)) = cache.get(key) {
            let output_tokens = estimate_tokens(&cached_response);
            return Ok(IngressReply {
                response_chars: cached_response.chars().count(),
                response: cached_response,
                model: selected_model,
                cached: true,
                estimated_input_tokens: estimate_tokens(message),
                estimated_output_tokens: output_tokens,
            });
        }
    }

    let raw_response = run_ingress_agent_turn(state, message, channel, &selected_model).await?;
    let bounded_response = truncate_with_ellipsis(raw_response.trim(), 720);

    if let (Some(cache), Some(key)) = (state.response_cache.as_ref(), cache_key.as_deref()) {
        let output_tokens = estimate_tokens(&bounded_response);
        if let Err(error) = cache.put(key, &selected_model, &bounded_response, output_tokens) {
            tracing::debug!("Failed to update response cache: {error}");
        }
    }

    let output_tokens = estimate_tokens(&bounded_response);
    Ok(IngressReply {
        response_chars: bounded_response.chars().count(),
        response: bounded_response,
        model: selected_model,
        cached: false,
        estimated_input_tokens: estimate_tokens(message),
        estimated_output_tokens: output_tokens,
    })
}

/// Run the HTTP gateway using axum with proper HTTP/1.1 compliance.
#[allow(clippy::too_many_lines)]
pub async fn run_gateway(host: &str, port: u16, config: Config) -> Result<()> {
    // ── Security: refuse public bind without tunnel or explicit opt-in ──
    if is_public_bind(host) && config.tunnel.provider == "none" && !config.gateway.allow_public_bind
    {
        anyhow::bail!(
            "🛑 Refusing to bind to {host} — gateway would be exposed to the internet.\n\
             Fix: use --host 127.0.0.1 (default), configure a tunnel, or set\n\
             [gateway] allow_public_bind = true in config.toml (NOT recommended)."
        );
    }
    let config_state = Arc::new(Mutex::new(config.clone()));

    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let actual_port = listener.local_addr()?.port();
    let display_addr = format!("{host}:{actual_port}");

    let provider: Arc<dyn Provider> = Arc::from(providers::create_routed_provider(
        config.default_provider.as_deref().unwrap_or("openrouter"),
        config.api_key.as_deref(),
        config.api_url.as_deref(),
        &config.reliability,
        &config.model_routes,
        config
            .default_model
            .as_deref()
            .unwrap_or("anthropic/claude-sonnet-4"),
    )?);
    let model = config
        .default_model
        .clone()
        .unwrap_or_else(|| "anthropic/claude-sonnet-4".into());
    let provider_name = config
        .default_provider
        .clone()
        .unwrap_or_else(|| "openrouter".into());
    let temperature = config.default_temperature;
    let mem: Arc<dyn Memory> = Arc::from(memory::create_memory(
        &config.memory,
        &config.workspace_dir,
        config.api_key.as_deref(),
    )?);
    let response_cache =
        memory::create_response_cache(&config.memory, &config.workspace_dir).map(Arc::new);
    let observer: Arc<dyn Observer> =
        Arc::from(observability::create_observer(&config.observability));
    let runtime: Arc<dyn runtime::RuntimeAdapter> =
        Arc::from(runtime::create_runtime(&config.runtime)?);
    let security = Arc::new(SecurityPolicy::from_config(
        &config.autonomy,
        &config.workspace_dir,
    ));
    let tools_registry = Arc::new(build_ingress_tools_registry(
        &config,
        &security,
        runtime,
        Arc::clone(&mem),
    ));
    let system_prompt = Arc::new(build_ingress_system_prompt(
        &config,
        &model,
        tools_registry.as_ref(),
    ));
    let approval = Arc::new(ApprovalManager::from_config(&config.autonomy));
    // Extract webhook secret for authentication
    let webhook_secret_hash: Option<Arc<str>> =
        config.channels_config.webhook.as_ref().and_then(|webhook| {
            webhook.secret.as_ref().and_then(|raw_secret| {
                let trimmed_secret = raw_secret.trim();
                (!trimmed_secret.is_empty())
                    .then(|| Arc::<str>::from(hash_webhook_secret(trimmed_secret)))
            })
        });

    // WhatsApp channel (if configured)
    let whatsapp_channel: Option<Arc<WhatsAppChannel>> =
        config.channels_config.whatsapp.as_ref().map(|wa| {
            Arc::new(WhatsAppChannel::new(
                wa.access_token.clone(),
                wa.phone_number_id.clone(),
                wa.verify_token.clone(),
                wa.allowed_numbers.clone(),
            ))
        });

    let instagram_channel: Option<Arc<InstagramChannel>> =
        config.channels_config.instagram.as_ref().map(|ig| {
            Arc::new(InstagramChannel::new(
                ig.access_token.clone(),
                ig.account_id.clone(),
                ig.verify_token.clone(),
                ig.allowed_users.clone(),
            ))
        });

    // WhatsApp app secret for webhook signature verification
    // Priority: environment variable > config file
    let whatsapp_app_secret: Option<Arc<str>> = std::env::var("ZEROCLAW_WHATSAPP_APP_SECRET")
        .ok()
        .and_then(|secret| {
            let secret = secret.trim();
            (!secret.is_empty()).then(|| secret.to_owned())
        })
        .or_else(|| {
            config.channels_config.whatsapp.as_ref().and_then(|wa| {
                wa.app_secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|secret| !secret.is_empty())
                    .map(ToOwned::to_owned)
            })
        })
        .map(Arc::from);

    let instagram_app_secret: Option<Arc<str>> = std::env::var("ZEROCLAW_INSTAGRAM_APP_SECRET")
        .ok()
        .and_then(|secret| {
            let secret = secret.trim();
            (!secret.is_empty()).then(|| secret.to_owned())
        })
        .or_else(|| {
            config.channels_config.instagram.as_ref().and_then(|ig| {
                ig.app_secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|secret| !secret.is_empty())
                    .map(ToOwned::to_owned)
            })
        })
        .map(Arc::from);

    // ── Pairing guard ──────────────────────────────────────
    let pairing = Arc::new(PairingGuard::new(
        config.gateway.require_pairing,
        &config.gateway.paired_tokens,
    ));
    let rate_limiter = Arc::new(GatewayRateLimiter::new(
        config.gateway.pair_rate_limit_per_minute,
        config.gateway.webhook_rate_limit_per_minute,
    ));
    let idempotency_store = Arc::new(IdempotencyStore::new(Duration::from_secs(
        config.gateway.idempotency_ttl_secs.max(1),
    )));
    let mut download_signing_key = [0_u8; 32];
    rand::thread_rng().fill_bytes(&mut download_signing_key);

    // ── Tunnel ────────────────────────────────────────────────
    let tunnel = crate::tunnel::create_tunnel(&config.tunnel)?;
    let mut tunnel_url: Option<String> = None;

    if let Some(ref tun) = tunnel {
        println!("🔗 Starting {} tunnel...", tun.name());
        match tun.start(host, actual_port).await {
            Ok(url) => {
                println!("🌐 Tunnel active: {url}");
                tunnel_url = Some(url);
            }
            Err(e) => {
                println!("⚠️  Tunnel failed to start: {e}");
                println!("   Falling back to local-only mode.");
            }
        }
    }

    println!("🦀 ZeroClaw Gateway listening on http://{display_addr}");
    if let Some(ref url) = tunnel_url {
        println!("  🌐 Public URL: {url}");
    }
    println!("  POST /pair      — pair a new client (X-Pairing-Code header)");
    println!("  POST /webhook   — {{\"message\": \"your prompt\"}}");
    println!("  POST /instagram — {{\"message\": \"dm text\", \"sender\": \"user_id\"}}");
    println!("  GET  /dashboard — lightweight inbox operations dashboard");
    println!("  GET  /dashboard/inventory — standalone Excel inventory dashboard");
    println!("  POST /business/staff-ops        — persist staff ops snapshot");
    println!("  POST /business/analytics/events — persist analytics event");
    println!("  GET  /ops/staff-ops/report      — summarize ops snapshots");
    println!("  GET  /ops/staff-ops/summary     — compact ops dashboard summary");
    println!("  GET  /ops/inbox/summary         — inbound inbox SLA and template summary");
    println!("  GET  /ops/inbox/events          — recent inbox event feed");
    println!("  GET  /ops/inbox/conversations   — conversation-level inbox view");
    println!("  GET  /ops/inbox/timeline        — full timeline for a conversation thread");
    println!("  GET  /ops/customers/search      — search customers by name/surname/phone");
    println!("  GET  /ops/bookings/summary      — reservation conversion and volume cards");
    println!("  GET  /ops/inventory/rows        — inventory rows from Excel CSV");
    println!("  GET  /ops/inventory/excel       — dedicated Excel inventory view endpoint");
    println!("  GET  /ops/staff-ops/export.csv  — export ops snapshots as CSV");
    println!("  GET  /admin/analytics/report    — summarize analytics events");
    println!("  GET  /admin/analytics/summary   — compact analytics dashboard summary");
    println!("  GET  /admin/analytics/export.csv — export analytics events as CSV");
    println!("  POST /exports/sign — create short-lived signed CSV links");
    println!("  POST /exports/schedules         — create export schedule contract");
    println!("  GET  /exports/schedules         — list export schedules");
    println!("  PATCH /exports/schedules/:id    — update/enable/disable schedule");
    println!("  DELETE /exports/schedules/:id   — delete schedule");
    println!("  POST /exports/schedules/:id/run — execute schedule now");
    println!("  GET  /exports/schedules/:id/runs — list schedule run history");
    println!("  GET  /exports/schedules/:id/runs/:run_id/download.csv — download run CSV");
    println!("  GET  /exports/audit — export schedule audit log");
    println!("  GET  /exports/dashboard — export dashboard cards");
    println!("  GET  /exports/telemetry/summary — export run health snapshot");
    if whatsapp_channel.is_some() {
        println!("  GET  /whatsapp  — Meta webhook verification");
        println!("  POST /whatsapp  — WhatsApp message webhook");
    }
    println!("  GET  /health    — health check");
    if let Some(code) = pairing.pairing_code() {
        println!();
        println!("  🔐 PAIRING REQUIRED — use this one-time code:");
        println!("     ┌──────────────┐");
        println!("     │  {code}  │");
        println!("     └──────────────┘");
        println!("     Send: POST /pair with header X-Pairing-Code: {code}");
    } else if pairing.require_pairing() {
        println!("  🔒 Pairing: ACTIVE (bearer token required)");
    } else {
        println!("  ⚠️  Pairing: DISABLED (all requests accepted)");
    }
    if instagram_channel.is_some() {
        println!("  GET  /instagram — Meta webhook verification");
        println!("  POST /instagram — Instagram message webhook");
    }
    println!("  Press Ctrl+C to stop.\n");

    crate::health::mark_component_ok("gateway");

    // Build shared state
    let state = AppState {
        config: config_state,
        business_context: config.runtime_business_context(),
        provider,
        provider_name: Arc::new(provider_name),
        model,
        model_hint_fast_enabled: config.model_routes.iter().any(|route| route.hint == "fast"),
        model_hint_reasoning_enabled: config
            .model_routes
            .iter()
            .any(|route| route.hint == "reasoning"),
        temperature,
        mem,
        tools_registry,
        observer,
        approval,
        system_prompt,
        auto_save: config.memory.auto_save,
        response_cache,
        webhook_secret_hash,
        pairing,
        rate_limiter,
        idempotency_store,
        download_signing_key: Arc::new(download_signing_key),
        whatsapp: whatsapp_channel,
        whatsapp_app_secret,
        instagram: instagram_channel,
        instagram_app_secret,
    };

    // Build router with middleware
    let app = Router::new()
        .route("/health", get(handle_health))
        .route("/pair", post(handle_pair))
        .route("/dashboard", get(handle_dashboard))
        .route("/dashboard/inventory", get(handle_dashboard_inventory))
        .route("/webhook", post(handle_webhook))
        .route("/instagram", get(handle_instagram_verify))
        .route("/instagram", post(handle_instagram_webhook))
        .route("/business/staff-ops", post(handle_staff_ops_snapshot))
        .route("/business/analytics/events", post(handle_analytics_event))
        .route("/ops/staff-ops/report", get(handle_staff_ops_report))
        .route("/ops/staff-ops/summary", get(handle_staff_ops_summary))
        .route("/ops/inbox/summary", get(handle_inbox_summary))
        .route("/ops/inbox/events", get(handle_inbox_events))
        .route("/ops/inbox/conversations", get(handle_inbox_conversations))
        .route("/ops/inbox/timeline", get(handle_inbox_timeline))
        .route("/ops/customers/search", get(handle_customers_search))
        .route("/ops/bookings/summary", get(handle_bookings_summary))
        .route("/ops/inventory/rows", get(handle_inventory_rows))
        .route("/ops/inventory/excel", get(handle_inventory_excel))
        .route(
            "/ops/staff-ops/export.csv",
            get(handle_staff_ops_csv_export),
        )
        .route("/admin/analytics/report", get(handle_analytics_report))
        .route("/admin/analytics/summary", get(handle_analytics_summary))
        .route(
            "/admin/analytics/export.csv",
            get(handle_analytics_csv_export),
        )
        .route("/exports/sign", post(handle_sign_export_link))
        .route("/exports/schedules", post(handle_create_export_schedule))
        .route("/exports/schedules", get(handle_list_export_schedules))
        .route(
            "/exports/schedules/{schedule_id}",
            axum::routing::patch(handle_update_export_schedule),
        )
        .route(
            "/exports/schedules/{schedule_id}",
            axum::routing::delete(handle_delete_export_schedule),
        )
        .route(
            "/exports/schedules/{schedule_id}/run",
            post(handle_run_export_schedule_now),
        )
        .route(
            "/exports/schedules/{schedule_id}/runs",
            get(handle_list_export_schedule_runs),
        )
        .route(
            "/exports/schedules/{schedule_id}/runs/{run_id}/download.csv",
            get(handle_download_export_run_artifact),
        )
        .route("/exports/audit", get(handle_export_audit_log))
        .route("/exports/dashboard", get(handle_export_dashboard))
        .route(
            "/exports/telemetry/summary",
            get(handle_export_telemetry_summary),
        )
        .route("/whatsapp", get(handle_whatsapp_verify))
        .route("/whatsapp", post(handle_whatsapp_message))
        .with_state(state)
        .layer(RequestBodyLimitLayer::new(MAX_BODY_SIZE))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            Duration::from_secs(gateway_request_timeout_secs()),
        ));

    // Run the server
    axum::serve(listener, app).await?;

    Ok(())
}

// ══════════════════════════════════════════════════════════════════════════════
// AXUM HANDLERS
// ══════════════════════════════════════════════════════════════════════════════

/// GET /health — always public (no secrets leaked)
async fn handle_health(State(state): State<AppState>) -> impl IntoResponse {
    let handoff = {
        let config = state.config.lock();
        handoff_contract_json(&config)
    };
    let body = serde_json::json!({
        "status": "ok",
        "paired": state.pairing.is_paired(),
        "business": business_identity_json(&state.business_context),
        "handoff": handoff,
        "runtime": crate::health::snapshot_json(),
    });
    Json(body)
}

/// POST /pair — exchange one-time code for bearer token
async fn handle_pair(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let client_key = client_key_from_headers(&headers);
    if !state.rate_limiter.allow_pair(&client_key) {
        tracing::warn!("/pair rate limit exceeded for key: {client_key}");
        let err = serde_json::json!({
            "error": "Too many pairing requests. Please retry later.",
            "retry_after": RATE_LIMIT_WINDOW_SECS,
        });
        return (StatusCode::TOO_MANY_REQUESTS, Json(err));
    }

    let code = headers
        .get("X-Pairing-Code")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    match state.pairing.try_pair(code) {
        Ok(Some(token)) => {
            tracing::info!("🔐 New client paired successfully");
            if let Err(err) = persist_pairing_tokens(&state.config, &state.pairing) {
                tracing::error!("🔐 Pairing succeeded but token persistence failed: {err:#}");
                let body = serde_json::json!({
                    "paired": true,
                    "persisted": false,
                    "token": token,
                    "message": "Paired for this process, but failed to persist token to config.toml. Check config path and write permissions.",
                });
                return (StatusCode::OK, Json(body));
            }

            let body = serde_json::json!({
                "paired": true,
                "persisted": true,
                "token": token,
                "message": "Save this token — use it as Authorization: Bearer <token>"
            });
            (StatusCode::OK, Json(body))
        }
        Ok(None) => {
            tracing::warn!("🔐 Pairing attempt with invalid code");
            let err = serde_json::json!({"error": "Invalid pairing code"});
            (StatusCode::FORBIDDEN, Json(err))
        }
        Err(lockout_secs) => {
            tracing::warn!(
                "🔐 Pairing locked out — too many failed attempts ({lockout_secs}s remaining)"
            );
            let err = serde_json::json!({
                "error": format!("Too many failed attempts. Try again in {lockout_secs}s."),
                "retry_after": lockout_secs
            });
            (StatusCode::TOO_MANY_REQUESTS, Json(err))
        }
    }
}

async fn handle_dashboard() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

async fn handle_dashboard_inventory() -> Html<&'static str> {
    Html(DASHBOARD_INVENTORY_HTML)
}

const DASHBOARD_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>ZeroClaw Bungalov Operasyon Paneli</title>
  <style>
    :root {
      --bg: #f4f8ff;
      --bg-soft: #eaf2ff;
      --surface: #ffffff;
      --surface-2: #f4f8ff;
      --line: #d7e2f5;
      --text: #10223f;
      --muted: #5f7397;
      --accent: #0b82ff;
      --accent-2: #00a381;
      --danger: #d83957;
      --warning: #a86a00;
      --font-main: "Space Grotesk", "Avenir Next", "Segoe UI", sans-serif;
      --font-mono: "JetBrains Mono", "Menlo", monospace;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      background:
        radial-gradient(circle at 15% 15%, rgba(11,130,255,0.12), transparent 34%),
        radial-gradient(circle at 85% 6%, rgba(0,163,129,0.12), transparent 31%),
        linear-gradient(180deg, #f7faff 0%, #eef4ff 100%);
      color: var(--text);
      font-family: var(--font-main);
      min-height: 100vh;
    }
    .shell {
      max-width: 1600px;
      margin: 0 auto;
      padding: 22px 16px 30px;
    }
    .hero {
      border: 1px solid var(--line);
      border-radius: 18px;
      background: linear-gradient(135deg, rgba(255,255,255,0.98), rgba(244,248,255,0.98));
      padding: 18px;
      box-shadow: 0 20px 45px rgba(19,42,89,0.12);
      display: flex;
      flex-wrap: wrap;
      gap: 16px;
      justify-content: space-between;
      align-items: center;
    }
    .brand h1 {
      margin: 0;
      font-size: 28px;
      letter-spacing: 0.3px;
      line-height: 1.2;
    }
    .brand p {
      margin: 6px 0 0;
      color: var(--muted);
      font-size: 14px;
    }
    .badge-row { display: flex; gap: 8px; flex-wrap: wrap; }
    .badge {
      border: 1px solid var(--line);
      padding: 6px 10px;
      border-radius: 999px;
      font-size: 12px;
      color: var(--muted);
      background: rgba(11,130,255,0.08);
    }
    .layout {
      margin-top: 16px;
      display: grid;
      grid-template-columns: 360px minmax(0, 1fr);
      gap: 14px;
    }
    @media (max-width: 1120px) { .layout { grid-template-columns: 1fr; } }
    .card {
      border: 1px solid var(--line);
      border-radius: 16px;
      background: linear-gradient(180deg, rgba(255,255,255,0.98), rgba(243,248,255,0.98));
      padding: 14px;
      box-shadow: 0 12px 25px rgba(20,48,96,0.1);
    }
    .card h2 {
      margin: 0;
      font-size: 17px;
      letter-spacing: 0.2px;
    }
    .sub { margin: 6px 0 0; font-size: 12px; color: var(--muted); }
    .stack { display: grid; gap: 12px; }
    label { display: block; font-size: 11px; color: var(--muted); margin-bottom: 4px; }
    input {
      width: 100%;
      border: 1px solid var(--line);
      background: #f9fbff;
      color: var(--text);
      border-radius: 10px;
      padding: 9px 10px;
      outline: none;
    }
    input:focus {
      border-color: rgba(11,130,255,0.7);
      box-shadow: 0 0 0 2px rgba(11,130,255,0.15);
    }
    .field-grid { display: grid; gap: 8px; }
    .btn-row { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 4px; }
    button {
      border: 0;
      background: linear-gradient(90deg, var(--accent), #49a2ff);
      color: #ffffff;
      border-radius: 10px;
      padding: 9px 12px;
      font-weight: 700;
      cursor: pointer;
      letter-spacing: 0.1px;
    }
    button.secondary {
      background: linear-gradient(90deg, #d9e8ff, #eef5ff);
      color: #274a87;
      border: 1px solid #c2d8ff;
    }
    .status {
      margin-top: 8px;
      font-size: 12px;
      color: var(--muted);
      min-height: 16px;
    }
    .status.error { color: var(--danger); }
    .status.good { color: var(--accent-2); }
    .main-stack { display: grid; gap: 12px; }
    .kpi-grid {
      display: grid;
      gap: 10px;
      grid-template-columns: repeat(4, minmax(0, 1fr));
    }
    @media (max-width: 1360px) { .kpi-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
    .kpi {
      border: 1px solid var(--line);
      border-radius: 12px;
      padding: 12px;
      background: linear-gradient(180deg, rgba(255,255,255,0.99), rgba(245,250,255,0.99));
      position: relative;
      overflow: hidden;
    }
    .kpi::after {
      content: "";
      position: absolute;
      inset: auto -40px -40px auto;
      width: 120px;
      height: 120px;
      border-radius: 50%;
      background: rgba(11,130,255,0.08);
    }
    .kpi h3 { margin: 0; font-size: 11px; color: var(--muted); font-weight: 600; }
    .kpi p {
      margin: 6px 0 0;
      font-size: 30px;
      line-height: 1;
      font-weight: 800;
      letter-spacing: 0.3px;
    }
    .split { display: grid; gap: 12px; grid-template-columns: 1fr 1fr; }
    @media (max-width: 1180px) { .split { grid-template-columns: 1fr; } }
    .table-wrap {
      margin-top: 8px;
      border: 1px solid var(--line);
      border-radius: 12px;
      overflow: auto;
      max-height: 420px;
      background: rgba(248,251,255,0.95);
    }
    table { width: 100%; border-collapse: collapse; font-size: 12px; min-width: 640px; }
    th, td { padding: 9px 10px; border-bottom: 1px solid rgba(47,59,100,0.55); text-align: left; }
    th {
      position: sticky;
      top: 0;
      background: rgba(16,25,46,0.96);
      color: #b6c4ea;
      font-size: 11px;
      text-transform: uppercase;
      letter-spacing: 0.04em;
      z-index: 1;
    }
    tr:hover td { background: rgba(11,130,255,0.08); }
    .mono {
      font-family: var(--font-mono);
      font-size: 12px;
      white-space: pre-wrap;
      color: #355b9b;
      line-height: 1.4;
    }
    .pill {
      display: inline-block;
      font-size: 11px;
      border-radius: 999px;
      padding: 3px 8px;
      border: 1px solid var(--line);
      color: #2d5696;
      background: rgba(11,130,255,0.1);
      margin-right: 6px;
      margin-bottom: 6px;
    }
    .menu-grid { display: grid; gap: 8px; }
    .menu-btn {
      border: 1px solid var(--line);
      background: rgba(255,255,255,0.97);
      color: #264a86;
      border-radius: 10px;
      padding: 10px 12px;
      text-align: left;
      font-weight: 600;
      cursor: pointer;
    }
    .menu-btn:hover { border-color: #49a2ff; background: rgba(226,239,255,0.95); }
    .menu-btn.primary-link {
      background: linear-gradient(90deg, #0b82ff, #49a2ff);
      color: #fff;
      border-color: transparent;
    }
    .timeline-bubbles {
      margin-top: 10px;
      display: grid;
      gap: 10px;
      max-height: 360px;
      overflow: auto;
      padding-right: 4px;
    }
    .bubble {
      border: 1px solid var(--line);
      border-radius: 14px;
      padding: 10px;
      max-width: 86%;
      background: rgba(255,255,255,0.95);
    }
    .bubble.user {
      margin-right: auto;
      border-left: 3px solid #4f8cff;
    }
    .bubble.bot {
      margin-left: auto;
      border-left: 3px solid #22d3a6;
      background: rgba(227,250,244,0.85);
    }
    .bubble.system {
      margin: 0 auto;
      max-width: 70%;
      border-left: 3px solid #f3b44f;
      background: rgba(255,245,222,0.85);
    }
    .bubble .meta {
      font-size: 11px;
      color: var(--muted);
      margin-bottom: 6px;
      display: flex;
      justify-content: space-between;
      gap: 8px;
    }
    .bubble .body {
      font-family: var(--font-mono);
      font-size: 12px;
      color: #254b86;
      line-height: 1.45;
      white-space: pre-wrap;
    }
    .sev {
      display: inline-block;
      font-size: 10px;
      padding: 3px 7px;
      border-radius: 999px;
      font-weight: 700;
      letter-spacing: 0.04em;
      text-transform: uppercase;
    }
    .sev.high { background: rgba(255,95,122,0.2); border: 1px solid rgba(255,95,122,0.5); color: #ffd6df; }
    .sev.medium { background: rgba(243,180,79,0.2); border: 1px solid rgba(243,180,79,0.5); color: #fff2d1; }
    .sev.low { background: rgba(79,140,255,0.2); border: 1px solid rgba(79,140,255,0.5); color: #d7e6ff; }
    #bookingSparkline { width: 100%; height: 62px; margin-top: 8px; }
  </style>
</head>
<body>
  <div class="shell">
    <header class="hero">
      <div class="brand">
        <h1>ZeroClaw Bungalov Operasyon Paneli</h1>
        <p>Sohbetler, olaylar, rezervasyon performansi ve envanter tek ekranda.</p>
      </div>
      <div class="badge-row">
        <span class="badge">WhatsApp + Instagram</span>
        <span class="badge">Koruma + Triyaj Aktif</span>
        <span class="badge">7/24 Telemetri</span>
      </div>
    </header>

    <div class="layout">
      <aside class="stack">
        <section class="card">
          <h2>Hizli Gecis</h2>
          <p class="sub">Sol menuden ilgili bolume aninda git.</p>
          <div class="menu-grid">
            <button class="menu-btn" id="goKpiBtn">KPI Ozeti</button>
            <button class="menu-btn" id="goConversationsBtn">Sohbetler</button>
            <button class="menu-btn" id="goEventsBtn">Olay Akisi</button>
            <button class="menu-btn" id="goTimelineBtn">Canli Sohbet Akisi</button>
            <button class="menu-btn" id="goBookingsBtn">Rezervasyonlar</button>
            <button class="menu-btn primary-link" id="openInventoryPageBtn">Excel Sayfasini Buyuk Ekranda Ac</button>
            <button class="menu-btn" id="refreshExcelBtn">Excel Endpoint'ten Yenile</button>
          </div>
        </section>

        <section class="card">
          <h2>Erisim</h2>
          <p class="sub">Bir kez esles, token kaydet, tum kutulari yenile.</p>
          <div class="field-grid">
            <div><label for="pairCode">Eslesme kodu</label><input id="pairCode" placeholder="Tek kullanimlik kod" /></div>
            <div><label for="tokenInput">Bearer token</label><input id="tokenInput" placeholder="Bearer token" /></div>
            <div><label for="inventoryPath">Excel/CSV yolu</label><input id="inventoryPath" value="business/bungalow_inventory.csv" /></div>
          </div>
          <div class="btn-row">
            <button id="pairBtn">Esles</button>
            <button id="saveTokenBtn" class="secondary">Kaydet</button>
            <button id="refreshBtn">Tumunu Yenile</button>
            <button id="clearBtn" class="secondary">Temizle</button>
          </div>
          <div style="margin-top:10px; font-size:12px; display:flex; align-items:center; gap:6px;">
            <input type="checkbox" id="autoRefreshToggle" checked style="width:14px; margin:0;" />
            <label for="autoRefreshToggle" style="margin:0;">10 saniyede bir otomatik yenile</label>
          </div>
          <div id="status" class="status">Token bekleniyor.</div>
        </section>

        <section class="card">
          <h2>Filtreler</h2>
          <p class="sub">Tum kutular ayni filtre setiyle calisir.</p>
          <div class="field-grid">
            <div><label for="filterChannel">Kanal</label><input id="filterChannel" placeholder="whatsapp / instagram / webhook" /></div>
            <div><label for="filterIntent">Niyet (intent)</label><input id="filterIntent" placeholder="reservation_inquiry" /></div>
            <div><label for="filterPriority">Oncelik</label><input id="filterPriority" placeholder="high / normal / low" /></div>
            <div><label for="filterCustomer">Musteri ID</label><input id="filterCustomer" placeholder="zeroclaw_user" /></div>
            <div><label for="filterStartAt">Baslangic (RFC3339)</label><input id="filterStartAt" placeholder="2026-03-10T00:00:00Z" /></div>
            <div><label for="filterEndAt">Bitis (RFC3339)</label><input id="filterEndAt" placeholder="2026-03-11T00:00:00Z" /></div>
          </div>
        </section>

        <section class="card">
          <h2>En Cok Gelen Niyetler</h2>
          <p class="sub">Secili aralikta en yogun talep tipleri.</p>
          <div id="topIntents" class="mono">-</div>
        </section>
      </aside>

      <main class="main-stack">
        <section class="card" id="kpiSection">
          <h2>Gelen Kutu KPI</h2>
          <p class="sub">Anlik cevap kalitesi ve yuk durumu.</p>
          <div class="kpi-grid">
            <div class="kpi"><h3>Mesaj</h3><p id="kpiMessages">-</p></div>
            <div class="kpi"><h3>Cevaplanan</h3><p id="kpiReplied">-</p></div>
            <div class="kpi"><h3>Bekleyen</h3><p id="kpiUnanswered">-</p></div>
            <div class="kpi"><h3>Hata</h3><p id="kpiErrors">-</p></div>
            <div class="kpi"><h3>Yuksek Oncelik</h3><p id="kpiHigh">-</p></div>
            <div class="kpi"><h3>Ort. Cevap</h3><p id="kpiAvg">-</p></div>
            <div class="kpi"><h3>SLA Icinde</h3><p id="kpiSla">-</p></div>
            <div class="kpi"><h3>Son Olay</h3><p id="kpiLast">-</p></div>
          </div>
        </section>

        <section class="split">
          <article class="card" id="conversationsSection">
            <h2>Sohbetler</h2>
            <p class="sub">Bir satira tikla, sohbet akisini ac.</p>
            <div class="table-wrap"><table id="conversationsTable"></table></div>
          </article>
          <article class="card" id="eventsSection">
            <h2>Olay Akisi</h2>
            <p class="sub">Kritik olaylar renkli rozetlerle.</p>
            <div class="table-wrap"><table id="eventsTable"></table></div>
          </article>
        </section>

        <section class="card" id="timelineSection">
          <h2>Canli Sohbet Akisi</h2>
          <p id="timelineMeta" class="sub">Henuz sohbet secilmedi.</p>
          <div id="timelineBubbles" class="timeline-bubbles"></div>
          <div class="table-wrap"><table id="timelineTable"></table></div>
        </section>

        <section class="split">
          <article class="card" id="bookingsSection">
            <h2>Rezervasyon Ozeti</h2>
            <p class="sub">Talep -> onay donusum performansi.</p>
            <div class="kpi-grid" style="grid-template-columns: repeat(3, minmax(0, 1fr));">
              <div class="kpi"><h3>Talep</h3><p id="bookLead">-</p></div>
              <div class="kpi"><h3>Onay</h3><p id="bookConfirmed">-</p></div>
              <div class="kpi"><h3>Donusum</h3><p id="bookConversion">-</p></div>
            </div>
            <svg id="bookingSparkline" viewBox="0 0 320 62" preserveAspectRatio="none"></svg>
            <div class="card" style="margin-top:10px; background:rgba(8,14,28,0.7);">
              <h2 style="font-size:15px;">Yaklasan Konaklama Araliklari</h2>
              <div id="bookingWindows" class="mono">-</div>
            </div>
          </article>
          <article class="card" id="inventorySection">
            <h2>Excel Envanteri</h2>
            <p class="sub">`/ops/inventory/excel` endpointinden gelen satirlar.</p>
            <div class="table-wrap"><table id="inventoryTable"></table></div>
          </article>
        </section>
      </main>
    </div>
  </div>

  <script>
    const tokenKey = "zeroclaw_dashboard_token";
    const statusEl = document.getElementById("status");
    const tokenInput = document.getElementById("tokenInput");
    const pairCodeInput = document.getElementById("pairCode");
    const inventoryPathInput = document.getElementById("inventoryPath");
    const filterChannelInput = document.getElementById("filterChannel");
    const filterIntentInput = document.getElementById("filterIntent");
    const filterPriorityInput = document.getElementById("filterPriority");
    const filterCustomerInput = document.getElementById("filterCustomer");
    const filterStartAtInput = document.getElementById("filterStartAt");
    const filterEndAtInput = document.getElementById("filterEndAt");
    const timelineMetaEl = document.getElementById("timelineMeta");
    const timelineBubblesEl = document.getElementById("timelineBubbles");
    let lastConversations = [];

    function setStatus(text, isError = false) {
      statusEl.textContent = text;
      statusEl.classList.toggle("error", isError);
      statusEl.classList.toggle("good", !isError);
    }

    function getToken() {
      return tokenInput.value.trim() || localStorage.getItem(tokenKey) || "";
    }

    function saveTokenValue(token) {
      localStorage.setItem(tokenKey, token);
      tokenInput.value = token;
    }

    function loadToken() {
      const token = localStorage.getItem(tokenKey) || "";
      if (token) {
        tokenInput.value = token;
        setStatus("Token yuklendi. Tumunu Yenile ile paneli senkronla.");
      }
    }

    async function apiGet(url) {
      const token = getToken();
      if (!token) throw new Error("Once token gir.");
      const res = await fetch(url, { headers: { Authorization: `Bearer ${token}` } });
      const body = await res.json();
      if (!res.ok) throw new Error(body.error || `Istek basarisiz: ${url}`);
      return body;
    }

    async function pairToken() {
      const code = pairCodeInput.value.trim();
      if (!code) return setStatus("Eslesme kodu gerekli.", true);
      setStatus("Eslesme yapiliyor...");
      const res = await fetch("/pair", { method: "POST", headers: { "X-Pairing-Code": code } });
      const body = await res.json();
      if (!res.ok || !body.token) return setStatus(body.error || "Eslesme basarisiz.", true);
      saveTokenValue(body.token);
      setStatus("Eslesme basarili.");
    }

    function saveToken() {
      const token = tokenInput.value.trim();
      if (!token) return setStatus("Token bos olamaz.", true);
      saveTokenValue(token);
      setStatus("Token kaydedildi.");
    }

    function clearToken() {
      localStorage.removeItem(tokenKey);
      tokenInput.value = "";
      setStatus("Token temizlendi.");
    }

    function setKpi(id, value) {
      document.getElementById(id).textContent = value;
    }

    function renderTable(id, columns, rows) {
      const table = document.getElementById(id);
      if (!rows || rows.length === 0) {
        table.innerHTML = `<tr>${columns.map((c) => `<th>${c}</th>`).join("")}</tr><tr><td colspan="${columns.length}">Kayit yok</td></tr>`;
        return;
      }
      const head = `<tr>${columns.map((c) => `<th>${c}</th>`).join("")}</tr>`;
      const body = rows
        .map((row, idx) => `<tr data-row-index="${idx}">${columns.map((c) => `<td>${row[c] ?? "-"}</td>`).join("")}</tr>`)
        .join("");
      table.innerHTML = head + body;
    }

    function severityBadge(level) {
      const normalized = (level || "low").toLowerCase();
      const cls = normalized === "high" ? "high" : normalized === "medium" ? "medium" : "low";
      const label = normalized === "high" ? "Kritik" : normalized === "medium" ? "Orta" : "Dusuk";
      return `<span class="sev ${cls}">${label}</span>`;
    }

    function inferEventSeverity(event) {
      const t = (event.event_type || "").toLowerCase();
      const p = (event.priority || "").toLowerCase();
      const guard = (event.guard_reason || "").toLowerCase();
      if (t.includes("error") || guard.includes("spam") || p === "high") return "high";
      if (guard.includes("rate") || guard.includes("night") || t.includes("guard")) return "medium";
      return "low";
    }

    function drawSparkline(svgId, values) {
      const svg = document.getElementById(svgId);
      if (!svg) return;
      const width = 320;
      const height = 62;
      if (!values.length) {
        svg.innerHTML = "";
        return;
      }
      const max = Math.max(...values, 1);
      const step = values.length > 1 ? width / (values.length - 1) : width;
      const points = values.map((v, i) => {
        const x = i * step;
        const y = height - (v / max) * (height - 8) - 4;
        return `${x.toFixed(2)},${y.toFixed(2)}`;
      });
      const linePath = points.map((p, i) => `${i === 0 ? "M" : "L"}${p}`).join(" ");
      svg.innerHTML = `
        <defs>
          <linearGradient id="sparkFill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="rgba(34,211,166,0.35)" />
            <stop offset="100%" stop-color="rgba(34,211,166,0.03)" />
          </linearGradient>
        </defs>
        <path d="${linePath}" fill="none" stroke="#22d3a6" stroke-width="2.5" stroke-linecap="round" />
      `;
    }

    function renderTimelineBubbles(events) {
      if (!events || events.length === 0) {
        timelineBubblesEl.innerHTML = "<div class=\"sub\">Bu sohbette olay bulunamadi.</div>";
        return;
      }
      const html = events.map((item) => {
        const type = (item.event_type || "").toLowerCase();
        const bubbleClass = type.includes("message_received") ? "user" : type.includes("reply_sent") ? "bot" : "system";
        const text = item.text_content || item.template_key || item.guard_reason || item.intent || item.event_type || "olay";
        const badge = item.intent ? `<br><span class="sev ${item.priority === 'high' ? 'high' : 'low'}">${item.intent}</span>` : "";
        return `
          <div class="bubble ${bubbleClass}">
            <div class="meta"><span>${item.event_type}</span><span>${item.occurred_at || "-"}</span></div>
            <div class="body">${text}${badge}</div>
          </div>
        `;
      }).join("");
      timelineBubblesEl.innerHTML = html;
    }

    function scrollToSection(id) {
      const el = document.getElementById(id);
      if (!el) return;
      el.scrollIntoView({ behavior: "smooth", block: "start" });
    }

    function readFilters() {
      return {
        channel: filterChannelInput.value.trim(),
        intent: filterIntentInput.value.trim(),
        priority: filterPriorityInput.value.trim(),
        customer_id: filterCustomerInput.value.trim(),
        start_at: filterStartAtInput.value.trim(),
        end_at: filterEndAtInput.value.trim(),
      };
    }

    function withFilters(basePath, extra = {}) {
      const params = new URLSearchParams();
      const merged = { ...readFilters(), ...extra };
      Object.entries(merged).forEach(([key, value]) => {
        if (value !== undefined && value !== null && String(value).trim() !== "") {
          params.set(key, String(value));
        }
      });
      const query = params.toString();
      return query ? `${basePath}?${query}` : basePath;
    }

    async function refreshKpi() {
      const body = await apiGet(withFilters("/ops/inbox/summary", { limit: 800 }));
      const s = body.summary || {};
      setKpi("kpiMessages", s.message_count ?? "-");
      setKpi("kpiReplied", s.replied_count ?? "-");
      setKpi("kpiUnanswered", s.unanswered_count ?? "-");
      setKpi("kpiErrors", s.error_count ?? "-");
      setKpi("kpiHigh", s.high_priority_count ?? "-");
      setKpi("kpiAvg", s.average_response_ms ? `${Math.round(s.average_response_ms)}ms` : "n/a");
      setKpi("kpiSla", s.sla_within_target_rate ? `${s.sla_within_target_rate.toFixed(1)}%` : "n/a");
      setKpi("kpiLast", s.latest_occurred_at || "n/a");

      const intentLines = Object.entries(s.intent_counts || {})
        .sort((a, b) => b[1] - a[1])
        .slice(0, 10)
        .map(([k, v]) => `<span class="pill">${k}: ${v}</span>`)
        .join("");
      document.getElementById("topIntents").innerHTML = intentLines || "none";
    }

    async function refreshConversations() {
      const body = await apiGet(withFilters("/ops/inbox/conversations", { limit: 1000 }));
      lastConversations = body.conversations || [];
      const rows = lastConversations.slice(0, 100).map((item) => {
        let lastIntent = item.last_intent || "-";
        if (lastIntent.includes("payment")) lastIntent = `💸 ${lastIntent}`;
        else if (lastIntent.includes("handoff") || lastIntent.includes("general")) lastIntent = `📞 ${lastIntent}`;
        
        return {
          kanal: item.channel,
          musteri_id: item.customer_id,
          bekleyen: item.unread_count > 0 ? `<b style="color:var(--danger)">${item.unread_count}</b>` : "0",
          son_oncelik: severityBadge(item.last_priority),
          son_niyet: lastIntent,
          son_olay_zamani: item.last_occurred_at || "-",
        };
      });
      renderTable("conversationsTable", ["kanal", "musteri_id", "bekleyen", "son_oncelik", "son_niyet", "son_olay_zamani"], rows);
      bindConversationClick();
    }

    async function refreshEvents() {
      const body = await apiGet(withFilters("/ops/inbox/events", { limit: 180 }));
      const rows = (body.events || []).slice(0, 180).map((item) => ({
        zaman: item.occurred_at,
        olay: item.event_type,
        seviye: severityBadge(inferEventSeverity(item)),
        kanal: item.channel || "-",
        musteri: item.customer_id || "-",
        detay: item.template_key || item.guard_reason || "-",
      }));
      renderTable("eventsTable", ["zaman", "olay", "seviye", "kanal", "musteri", "detay"], rows);
    }

    async function refreshBookings() {
      const body = await apiGet(withFilters("/ops/bookings/summary", { limit: 3000 }));
      const s = body.summary || {};
      setKpi("bookLead", s.lead_messages ?? "-");
      setKpi("bookConfirmed", s.confirmed_bookings ?? "-");
      setKpi("bookConversion", s.conversion_rate ? `${(s.conversion_rate * 100).toFixed(1)}%` : "0.0%");

      const leadByDay = s.daily_leads || {};
      const confByDay = s.daily_confirmations || {};
      const dayKeys = Array.from(new Set([...Object.keys(leadByDay), ...Object.keys(confByDay)])).sort();
      const last7 = dayKeys.slice(-7);
      const ratios = last7.map((day) => {
        const leads = Number(leadByDay[day] || 0);
        const conf = Number(confByDay[day] || 0);
        return leads > 0 ? (conf / leads) * 100 : 0;
      });
      drawSparkline("bookingSparkline", ratios);

      const windows = (s.upcoming_windows || []).slice(0, 12).map((win) => {
        const from = win.check_in || "?";
        const to = win.check_out || "?";
        const who = win.customer_id || "anonim";
        const ch = win.channel || "bilinmiyor";
        return `${from} -> ${to} | ${who} (${ch})`;
      });
      document.getElementById("bookingWindows").textContent = windows.join("\n") || "Secili aralikta onayli konaklama yok";
    }

    async function refreshInventory() {
      const path = (inventoryPathInput.value || "business/bungalow_inventory.csv").trim();
      const body = await apiGet(withFilters("/ops/inventory/excel", { path, limit: 120 }));
      const inv = body.inventory || { headers: [], rows: [] };
      const rows = (inv.rows || []).slice(0, 120);
      const columns = (inv.headers || []).slice(0, 8);
      renderTable("inventoryTable", columns, rows);
    }

    async function refreshTimeline(channel, customerId) {
      const body = await apiGet(withFilters("/ops/inbox/timeline", { channel, customer_id: customerId, limit: 500 }));
      const rows = (body.timeline || []).map((item) => ({
        zaman: item.occurred_at,
        olay: item.event_type,
        seviye: severityBadge(inferEventSeverity(item)),
        niyet: item.intent || "-",
        oncelik: item.priority || "-",
        detay: item.template_key || item.guard_reason || "-",
        cevap_ms: item.response_ms || "-",
      }));
      renderTable("timelineTable", ["zaman", "olay", "seviye", "niyet", "oncelik", "detay", "cevap_ms"], rows);
      renderTimelineBubbles(body.timeline || []);
      timelineMetaEl.textContent = `${channel}:${customerId} icin akis yuklendi (${rows.length} olay)`;
    }

    function bindConversationClick() {
      const table = document.getElementById("conversationsTable");
      if (!table) return;
      const bodyRows = Array.from(table.querySelectorAll("tr[data-row-index]"));
      bodyRows.forEach((row) => {
        row.onclick = async () => {
          const idx = Number(row.getAttribute("data-row-index"));
          const item = lastConversations[idx];
          if (!item) return;
          try {
            timelineMetaEl.textContent = `${item.channel}:${item.customer_id} icin akis yukleniyor...`;
            await refreshTimeline(item.channel, item.customer_id);
          } catch (error) {
            timelineMetaEl.textContent = error.message || "Akis yuklenemedi.";
          }
        };
      });
    }

    async function refreshAll() {
      try {
        await Promise.all([refreshKpi(), refreshConversations(), refreshEvents(), refreshBookings(), refreshInventory()]);
        setStatus("Panel guncellendi.");
      } catch (error) {
        setStatus(error.message || "Panel yenileme basarisiz.", true);
      }
    }

    setInterval(() => {
      const toggle = document.getElementById("autoRefreshToggle");
      if (toggle && toggle.checked && getToken()) refreshAll();
    }, 10000);

    document.getElementById("pairBtn").addEventListener("click", pairToken);
    document.getElementById("saveTokenBtn").addEventListener("click", saveToken);
    document.getElementById("refreshBtn").addEventListener("click", refreshAll);
    document.getElementById("clearBtn").addEventListener("click", clearToken);
    document.getElementById("goKpiBtn").addEventListener("click", () => scrollToSection("kpiSection"));
    document.getElementById("goConversationsBtn").addEventListener("click", () => scrollToSection("conversationsSection"));
    document.getElementById("goEventsBtn").addEventListener("click", () => scrollToSection("eventsSection"));
    document.getElementById("goTimelineBtn").addEventListener("click", () => scrollToSection("timelineSection"));
    document.getElementById("goBookingsBtn").addEventListener("click", () => scrollToSection("bookingsSection"));
    document.getElementById("openInventoryPageBtn").addEventListener("click", () => {
      const token = tokenInput.value.trim();
      if (token) localStorage.setItem(tokenKey, token);
      const path = encodeURIComponent((inventoryPathInput.value || "business/bungalow_inventory.csv").trim());
      const url = `/dashboard/inventory?path=${path}`;
      const win = window.open(url, "_blank", "noopener,noreferrer");
      if (!win) window.location.href = url;
    });
    document.getElementById("refreshExcelBtn").addEventListener("click", async () => {
      try {
        await refreshInventory();
        scrollToSection("inventorySection");
        setStatus("Excel endpoint verisi yenilendi.");
      } catch (error) {
        setStatus(error.message || "Excel endpoint yenileme hatasi.", true);
      }
    });
    loadToken();
  </script>
</body>
</html>
"##;

const DASHBOARD_INVENTORY_HTML: &str = r##"<!doctype html>
<html lang="tr">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>ZeroClaw Excel Envanteri</title>
  <style>
    :root {
      --bg: #f4f8ff;
      --surface: #ffffff;
      --line: #d7e2f5;
      --text: #10223f;
      --muted: #5f7397;
      --accent: #0b82ff;
      --accent-soft: #49a2ff;
      --font-main: "Space Grotesk", "Avenir Next", sans-serif;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      background:
        radial-gradient(circle at 10% 8%, rgba(11,130,255,0.13), transparent 38%),
        radial-gradient(circle at 90% 6%, rgba(0,163,129,0.12), transparent 35%),
        linear-gradient(180deg, #f8fbff 0%, #eef4ff 100%);
      color: var(--text);
      font-family: var(--font-main);
      min-height: 100vh;
      padding: 18px;
    }
    .card {
      max-width: min(96vw, 1760px);
      margin: 0 auto;
      border: 1px solid var(--line);
      border-radius: 14px;
      background: rgba(255,255,255,0.98);
      padding: 20px;
      box-shadow: 0 22px 44px rgba(20,48,96,0.12);
    }
    .row { display: flex; gap: 10px; flex-wrap: wrap; margin-top: 14px; align-items: center; }
    input {
      min-width: 280px;
      border: 1px solid var(--line);
      border-radius: 10px;
      background: #f9fbff;
      color: var(--text);
      padding: 10px 12px;
    }
    input:focus {
      outline: none;
      border-color: rgba(11,130,255,0.7);
      box-shadow: 0 0 0 2px rgba(11,130,255,0.15);
    }
    button {
      border: 0;
      border-radius: 10px;
      background: linear-gradient(90deg, var(--accent), var(--accent-soft));
      color: #ffffff;
      font-weight: 700;
      padding: 10px 14px;
      cursor: pointer;
    }
    button.secondary {
      background: linear-gradient(90deg, #d9e8ff, #eef5ff);
      color: #274a87;
      border: 1px solid #c2d8ff;
    }
    .status { margin-top: 8px; color: var(--muted); font-size: 13px; }
    .table-wrap {
      margin-top: 16px;
      border: 1px solid var(--line);
      border-radius: 12px;
      overflow: auto;
      max-height: calc(100vh - 260px);
      background: #f9fbff;
    }
    table { width: 100%; border-collapse: collapse; min-width: 1200px; font-size: 13px; }
    th, td { padding: 8px 9px; border-bottom: 1px solid rgba(47,59,100,0.5); text-align: left; }
    th {
      position: sticky;
      top: 0;
      background: rgba(245,250,255,0.97);
      color: #355b9b;
      text-transform: uppercase;
      font-size: 11px;
      letter-spacing: 0.04em;
      z-index: 1;
    }
    tr:hover td { background: rgba(11,130,255,0.08); }
    .head {
      display: flex;
      justify-content: space-between;
      gap: 12px;
      align-items: flex-end;
      flex-wrap: wrap;
    }
    .meta-badges { display: flex; gap: 8px; flex-wrap: wrap; }
    .pill {
      border: 1px solid var(--line);
      border-radius: 999px;
      padding: 5px 10px;
      font-size: 12px;
      color: #2d5696;
      background: rgba(11,130,255,0.08);
    }
    @media (max-width: 900px) {
      .card { padding: 14px; }
      table { min-width: 860px; }
      .table-wrap { max-height: calc(100vh - 220px); }
    }
  </style>
</head>
<body>
  <div class="card">
    <div class="head">
      <div>
        <h1 style="margin:0; font-size:30px;">Excel Envanter Gorunumu</h1>
        <p style="margin:6px 0 0; color:#5f7397;">Buyuk ekran odakli, yatay kaydirmali tablo gorunumu.</p>
      </div>
      <div class="meta-badges">
        <span class="pill">Tam Genislik Tablo</span>
        <span class="pill">Sticky Header</span>
        <span class="pill">Hizli Yenileme</span>
      </div>
    </div>
    <div class="row">
      <input id="tokenInput" placeholder="Bearer token" />
      <input id="pathInput" value="business/bungalow_inventory.csv" />
      <input id="searchInput" placeholder="Bungalov Ara (örn: Vadi, Premium)" />
      <button id="loadBtn">Yukle</button>
      <button class="secondary" id="backBtn">Operasyon Paneline Don</button>
    </div>
    <div id="status" class="status">Token girip Yukle butonuna bas.</div>
    <div class="table-wrap"><table id="inventoryTable"></table></div>
  </div>
  <script>
    const tokenKey = "zeroclaw_dashboard_token";
    const tokenInput = document.getElementById("tokenInput");
    const pathInput = document.getElementById("pathInput");
    const statusEl = document.getElementById("status");
    const table = document.getElementById("inventoryTable");

    tokenInput.value = localStorage.getItem(tokenKey) || "";
    const params = new URLSearchParams(window.location.search);
    const queryPath = params.get("path");
    if (queryPath) {
      pathInput.value = queryPath;
    }

    function setStatus(text) {
      statusEl.textContent = text;
    }

    function renderTable(headers, rows) {
      if (!rows || rows.length === 0) {
        table.innerHTML = `<tr>${headers.map((h) => `<th>${h}</th>`).join("")}</tr><tr><td colspan="${headers.length || 1}">Kayit yok</td></tr>`;
        return;
      }
      const head = `<tr>${headers.map((h) => `<th>${h}</th>`).join("")}</tr>`;
      const body = rows.map((row) => `<tr>${headers.map((h) => `<td>${row[h] ?? ""}</td>`).join("")}</tr>`).join("");
      table.innerHTML = head + body;
    }

    async function loadInventory() {
      const token = tokenInput.value.trim();
      if (!token) return setStatus("Token gerekli.");
      localStorage.setItem(tokenKey, token);
      const path = encodeURIComponent(pathInput.value.trim() || "business/bungalow_inventory.csv");
      setStatus("Excel endpoint verisi yukleniyor...");
      const res = await fetch(`/ops/inventory/excel?path=${path}&limit=300`, {
        headers: { Authorization: `Bearer ${token}` }
      });
      const body = await res.json();
      if (!res.ok) {
        setStatus(body.error || "Yukleme basarisiz");
        return;
      }
      const inv = body.inventory || { headers: [], rows: [] };
      const query = document.getElementById("searchInput").value.trim().toLowerCase();
      let filteredRows = inv.rows || [];
      if (query) {
        filteredRows = filteredRows.filter(r => Object.values(r).join(" ").toLowerCase().includes(query));
      }
      renderTable(inv.headers || [], filteredRows);
      setStatus(`Toplam ${filteredRows.length} satir gosteriliyor.`);
    }

    document.getElementById("searchInput").addEventListener("input", loadInventory);
    document.getElementById("loadBtn").addEventListener("click", loadInventory);
    document.getElementById("backBtn").addEventListener("click", () => { window.location.href = "/dashboard"; });
    if (tokenInput.value.trim()) {
      loadInventory().catch(() => setStatus("Otomatik yukleme basarisiz, Yukle butonunu deneyin."));
    }
  </script>
</body>
</html>
"##;

fn pairing_unauthorized_response() -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({
            "error": "Unauthorized — pair first via POST /pair, then send Authorization: Bearer <token>"
        })),
    )
}

fn ensure_gateway_authenticated(
    state: &AppState,
    headers: &HeaderMap,
    endpoint_name: &str,
) -> Option<(StatusCode, Json<serde_json::Value>)> {
    if !state.pairing.require_pairing() {
        return None;
    }

    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let token = auth.strip_prefix("Bearer ").unwrap_or("");
    if state.pairing.is_authenticated(token) {
        None
    } else {
        tracing::warn!("{endpoint_name}: rejected — not paired / invalid bearer token");
        Some(pairing_unauthorized_response())
    }
}

fn persist_pairing_tokens(config: &Arc<Mutex<Config>>, pairing: &PairingGuard) -> Result<()> {
    let paired_tokens = pairing.tokens();
    let mut cfg = config.lock();
    cfg.gateway.paired_tokens = paired_tokens;
    cfg.save()
        .context("Failed to persist paired tokens to config.toml")
}

/// Webhook request body
#[derive(serde::Deserialize)]
pub struct WebhookBody {
    pub message: String,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub sender: Option<String>,
}

/// POST /webhook — main webhook endpoint
async fn handle_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<WebhookBody>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    let client_key = client_key_from_headers(&headers);
    if !state.rate_limiter.allow_webhook(&client_key) {
        tracing::warn!("/webhook rate limit exceeded for key: {client_key}");
        let err = serde_json::json!({
            "error": "Too many webhook requests. Please retry later.",
            "retry_after": RATE_LIMIT_WINDOW_SECS,
        });
        return (StatusCode::TOO_MANY_REQUESTS, Json(err));
    }

    // ── Bearer token auth (pairing) ──
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Webhook") {
        return response;
    }

    // ── Webhook secret auth (optional, additional layer) ──
    if let Some(ref secret_hash) = state.webhook_secret_hash {
        let header_hash = headers
            .get("X-Webhook-Secret")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(hash_webhook_secret);
        match header_hash {
            Some(val) if constant_time_eq(&val, secret_hash.as_ref()) => {}
            _ => {
                tracing::warn!("Webhook: rejected request — invalid or missing X-Webhook-Secret");
                let err = serde_json::json!({"error": "Unauthorized — invalid or missing X-Webhook-Secret header"});
                return (StatusCode::UNAUTHORIZED, Json(err));
            }
        }
    }

    // ── Parse body ──
    let Json(webhook_body) = match body {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("Webhook JSON parse error: {e}");
            let err = serde_json::json!({
                "error": "Invalid JSON body. Expected: {\"message\": \"...\"}"
            });
            return (StatusCode::BAD_REQUEST, Json(err));
        }
    };

    // ── Idempotency (optional) ──
    if let Some(idempotency_key) = headers
        .get("X-Idempotency-Key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !state.idempotency_store.record_if_new(idempotency_key) {
            let handoff = {
                let config = state.config.lock();
                handoff_contract_json(&config)
            };
            tracing::info!("Webhook duplicate ignored (idempotency key: {idempotency_key})");
            let body = serde_json::json!({
                "status": "duplicate",
                "idempotent": true,
                "message": "Request already processed for this idempotency key",
                "handoff": handoff,
            });
            return (StatusCode::OK, Json(body));
        }
    }

    let message = &webhook_body.message;
    let inbound_channel = webhook_body
        .channel
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("webhook")
        .to_ascii_lowercase();
    let sender = webhook_body
        .sender
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);

    let message_id = Uuid::new_v4().to_string();
    let triage = triage_message(message, &inbound_channel, 0);
    let now_utc = Utc::now();
    let timezone = {
        let config = state.config.lock();
        config.business.timezone.clone()
    };
    let local_hour = resolve_local_hour(timezone.as_deref(), now_utc);
    let recent_reply_count =
        recent_reply_count_for_recipient(&state, &inbound_channel, sender.as_deref(), now_utc);
    let guard =
        evaluate_auto_reply_guard(message, &inbound_channel, local_hour, recent_reply_count);

    append_inbox_event(
        &state,
        "inbox_message_received",
        &inbound_channel,
        sender.clone(),
        serde_json::json!({
            "message_id": message_id,
            "text_content": message,
            "intent": triage.intent.clone(),
            "priority": triage.priority.as_str(),
            "sla_target_minutes": triage.sla_target_minutes,
            "tags": triage.tags.clone(),
            "high_intent": triage.high_intent,
            "confidence": triage.confidence,
        }),
    );
    persist_inbound_crm(
        &state,
        &inbound_channel,
        sender.as_deref(),
        &message_id,
        message,
        Some(&triage.intent),
        Some(triage.priority.as_str()),
    );

    if !guard.allow_llm {
        append_guard_event(
            &state,
            &inbound_channel,
            sender.clone(),
            &message_id,
            if guard.safe_reply.is_some() {
                "safe_reply"
            } else {
                "blocked"
            },
            guard.reason.as_ref().map(|reason| reason.as_str()),
        );

        if let Some(safe_reply) = guard.safe_reply {
            append_inbox_event(
                &state,
                "inbox_reply_sent",
                &inbound_channel,
                sender.clone(),
                serde_json::json!({
                    "message_id": message_id,
                    "text_content": safe_reply,
                    "intent": triage.intent.as_str(),
                    "priority": triage.priority.as_str(),
                    "template_key": format!("guard_{}", guard.reason.as_ref().map_or("applied", |r| r.as_str())),
                    "response_ms": 0,
                    "sla_target_minutes": triage.sla_target_minutes,
                }),
            );
            persist_outbound_crm(
                &state,
                &inbound_channel,
                sender.as_deref(),
                &message_id,
                &safe_reply,
                Some(&triage.intent),
                Some(triage.priority.as_str()),
            );
            let handoff = {
                let config = state.config.lock();
                handoff_contract_json(&config)
            };
            return (
                StatusCode::OK,
                Json(serde_json::json!({
                    "response": safe_reply,
                    "model": state.model,
                    "business": business_identity_json(&state.business_context),
                    "telemetry": {
                        "intent": triage.intent.as_str(),
                        "priority": triage.priority.as_str(),
                        "guard": guard.reason.as_ref().map(|r| r.as_str()),
                        "response_ms": 0,
                    },
                    "handoff": handoff,
                })),
            );
        }

        return (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "blocked",
                "business": business_identity_json(&state.business_context),
                "guard": guard.reason.map(|reason| reason.as_str()),
            })),
        );
    }

    if state.auto_save {
        let key = webhook_memory_key(&state.business_context);
        let _ = state
            .mem
            .store(&key, message, MemoryCategory::Conversation, None)
            .await;
    }

    let started_at = Instant::now();

    match resolve_ingress_reply(
        &state,
        message,
        &inbound_channel,
        sender.as_deref(),
        &triage,
    )
    .await
    {
        Ok(reply) => {
            let response_ms = elapsed_ms_u64(started_at);
            let template_key = infer_template_key_from_response(&reply.response);
            append_inbox_event(
                &state,
                "inbox_reply_sent",
                &inbound_channel,
                sender.clone(),
                serde_json::json!({
                    "message_id": message_id,
                    "intent": triage.intent.as_str(),
                    "priority": triage.priority.as_str(),
                    "template_key": template_key,
                    "cache_hit": reply.cached,
                    "model": reply.model.as_str(),
                    "input_tokens_est": reply.estimated_input_tokens,
                    "output_tokens_est": reply.estimated_output_tokens,
                    "response_chars": reply.response_chars,
                    "response_ms": response_ms,
                    "sla_target_minutes": triage.sla_target_minutes,
                }),
            );
            persist_outbound_crm(
                &state,
                &inbound_channel,
                sender.as_deref(),
                &message_id,
                &reply.response,
                Some(&triage.intent),
                Some(triage.priority.as_str()),
            );
            append_booking_confirmation_event(
                &state,
                &inbound_channel,
                sender.clone(),
                message,
                &reply.response,
            );

            let handoff = {
                let config = state.config.lock();
                handoff_contract_json(&config)
            };
            let body = serde_json::json!({
                "response": reply.response.as_str(),
                "model": reply.model.as_str(),
                "business": business_identity_json(&state.business_context),
                "telemetry": {
                    "intent": triage.intent.as_str(),
                    "priority": triage.priority.as_str(),
                    "template_key": template_key,
                    "cache_hit": reply.cached,
                    "input_tokens_est": reply.estimated_input_tokens,
                    "output_tokens_est": reply.estimated_output_tokens,
                    "response_chars": reply.response_chars,
                    "response_ms": response_ms,
                },
                "handoff": handoff,
            });
            (StatusCode::OK, Json(body))
        }
        Err(e) => {
            let response_ms = elapsed_ms_u64(started_at);
            append_inbox_event(
                &state,
                "inbox_reply_error",
                &inbound_channel,
                sender,
                serde_json::json!({
                    "message_id": message_id,
                    "intent": triage.intent.as_str(),
                    "priority": triage.priority.as_str(),
                    "response_ms": response_ms,
                }),
            );
            tracing::error!(
                "Webhook provider error: {}",
                providers::sanitize_api_error(&e.to_string())
            );
            let err = serde_json::json!({"error": "LLM request failed"});
            (StatusCode::INTERNAL_SERVER_ERROR, Json(err))
        }
    }
}

/// GET /instagram — Meta webhook verification
async fn handle_instagram_verify(
    State(state): State<AppState>,
    Query(params): Query<InstagramVerifyQuery>,
) -> impl IntoResponse {
    let Some(ref ig) = state.instagram else {
        return (
            StatusCode::NOT_FOUND,
            "Instagram not configured".to_string(),
        );
    };

    let token_matches = params
        .verify_token
        .as_deref()
        .is_some_and(|t| constant_time_eq(t, ig.verify_token()));
    if params.mode.as_deref() == Some("subscribe") && token_matches {
        if let Some(ch) = params.challenge {
            tracing::info!("Instagram webhook verified successfully");
            return (StatusCode::OK, ch);
        }
        return (StatusCode::BAD_REQUEST, "Missing hub.challenge".to_string());
    }

    tracing::warn!("Instagram webhook verification failed - token mismatch");
    (StatusCode::FORBIDDEN, "Forbidden".to_string())
}

/// POST /instagram — Meta Instagram message webhook.
async fn handle_instagram_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(ref ig) = state.instagram else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "Instagram not configured"})),
        )
            .into_response();
    };

    if let Some(ref app_secret) = state.instagram_app_secret {
        let signature = headers
            .get("X-Hub-Signature-256")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");

        if !verify_meta_signature(app_secret, &body, signature) {
            tracing::warn!(
                "Instagram webhook signature verification failed (signature: {})",
                if signature.is_empty() {
                    "missing"
                } else {
                    "invalid"
                }
            );
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({"error": "Invalid signature"})),
            )
                .into_response();
        }
    }

    if let Ok(mut payload) = serde_json::from_slice::<WebhookBody>(&body) {
        payload.channel = Some("instagram".to_string());
        return handle_webhook(State(state), headers, Ok(Json(payload)))
            .await
            .into_response();
    }

    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "Invalid JSON payload"})),
        )
            .into_response();
    };

    let messages = ig.parse_webhook_payload(&payload);
    if messages.is_empty() {
        let handoff = {
            let config = state.config.lock();
            handoff_contract_json(&config)
        };
        return (
            StatusCode::OK,
            Json(serde_json::json!({"status": "ok", "handoff": handoff})),
        )
            .into_response();
    }

    for msg in &messages {
        let now_utc = Utc::now();
        let timezone = {
            let config = state.config.lock();
            config.business.timezone.clone()
        };
        let local_hour = resolve_local_hour(timezone.as_deref(), now_utc);
        let recent_reply_count =
            recent_reply_count_for_recipient(&state, "instagram", Some(&msg.sender), now_utc);
        let triage = triage_message(&msg.content, "instagram", 0);
        let guard =
            evaluate_auto_reply_guard(&msg.content, "instagram", local_hour, recent_reply_count);
        append_inbox_event(
            &state,
            "inbox_message_received",
            "instagram",
            Some(msg.sender.clone()),
            serde_json::json!({
                "message_id": msg.id,
                "intent": triage.intent.clone(),
                "priority": triage.priority.as_str(),
                "sla_target_minutes": triage.sla_target_minutes,
                "tags": triage.tags.clone(),
                "high_intent": triage.high_intent,
                "confidence": triage.confidence,
            }),
        );
        persist_inbound_crm(
            &state,
            "instagram",
            Some(&msg.sender),
            &msg.id,
            &msg.content,
            Some(&triage.intent),
            Some(triage.priority.as_str()),
        );

        if state.auto_save {
            let key = instagram_memory_key(&state.business_context, msg);
            let _ = state
                .mem
                .store(&key, &msg.content, MemoryCategory::Conversation, None)
                .await;
        }

        if !guard.allow_llm {
            append_guard_event(
                &state,
                "instagram",
                Some(msg.sender.clone()),
                &msg.id,
                if guard.safe_reply.is_some() {
                    "safe_reply"
                } else {
                    "blocked"
                },
                guard.reason.as_ref().map(|reason| reason.as_str()),
            );

            if let Some(safe_reply) = guard.safe_reply {
                append_inbox_event(
                    &state,
                    "inbox_reply_sent",
                    "instagram",
                    Some(msg.sender.clone()),
                    serde_json::json!({
                        "message_id": msg.id,
                        "intent": triage.intent.as_str(),
                        "priority": triage.priority.as_str(),
                        "template_key": format!("guard_{}", guard.reason.as_ref().map_or("applied", |r| r.as_str())),
                        "response_ms": 0,
                        "sla_target_minutes": triage.sla_target_minutes,
                    }),
                );
                persist_outbound_crm(
                    &state,
                    "instagram",
                    Some(&msg.sender),
                    &msg.id,
                    &safe_reply,
                    Some(&triage.intent),
                    Some(triage.priority.as_str()),
                );

                if let Err(error) = ig
                    .send(&SendMessage::new(safe_reply, &msg.reply_target))
                    .await
                {
                    tracing::error!("Failed to send Instagram guard reply: {error}");
                }
            }
            continue;
        }

        let started_at = Instant::now();
        match resolve_ingress_reply(
            &state,
            &msg.content,
            "instagram",
            Some(&msg.sender),
            &triage,
        )
        .await
        {
            Ok(reply) => {
                let response_ms = elapsed_ms_u64(started_at);
                let template_key = infer_template_key_from_response(&reply.response);
                append_inbox_event(
                    &state,
                    "inbox_reply_sent",
                    "instagram",
                    Some(msg.sender.clone()),
                    serde_json::json!({
                        "message_id": msg.id,
                        "intent": triage.intent.as_str(),
                        "priority": triage.priority.as_str(),
                        "template_key": template_key,
                        "cache_hit": reply.cached,
                        "model": reply.model.as_str(),
                        "input_tokens_est": reply.estimated_input_tokens,
                        "output_tokens_est": reply.estimated_output_tokens,
                        "response_chars": reply.response_chars,
                        "response_ms": response_ms,
                        "sla_target_minutes": triage.sla_target_minutes,
                    }),
                );
                persist_outbound_crm(
                    &state,
                    "instagram",
                    Some(&msg.sender),
                    &msg.id,
                    &reply.response,
                    Some(&triage.intent),
                    Some(triage.priority.as_str()),
                );
                append_booking_confirmation_event(
                    &state,
                    "instagram",
                    Some(msg.sender.clone()),
                    &msg.content,
                    &reply.response,
                );

                if let Err(error) = ig
                    .send(&SendMessage::new(reply.response, &msg.reply_target))
                    .await
                {
                    tracing::error!("Failed to send Instagram reply: {error}");
                }
            }
            Err(error) => {
                let response_ms = elapsed_ms_u64(started_at);
                append_inbox_event(
                    &state,
                    "inbox_reply_error",
                    "instagram",
                    Some(msg.sender.clone()),
                    serde_json::json!({
                        "message_id": msg.id,
                        "intent": triage.intent.as_str(),
                        "priority": triage.priority.as_str(),
                        "response_ms": response_ms,
                    }),
                );

                tracing::error!("LLM error for Instagram message: {error:#}");
                let _ = ig
                    .send(&SendMessage::new(
                        "Sorry, I couldn't process your message right now.",
                        &msg.reply_target,
                    ))
                    .await;
            }
        }
    }

    let handoff = {
        let config = state.config.lock();
        handoff_contract_json(&config)
    };
    (
        StatusCode::OK,
        Json(serde_json::json!({"status": "ok", "handoff": handoff})),
    )
        .into_response()
}

async fn handle_staff_ops_snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<StaffOpsSnapshotInput>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Staff ops") {
        return response;
    }

    let Json(payload) = match body {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!("Staff ops JSON parse error: {e}");
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "Invalid JSON body for staff ops snapshot"
                })),
            );
        }
    };

    match record_staff_ops_snapshot(&state.business_context, payload) {
        Ok((snapshot, path)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "snapshot_id": snapshot.snapshot_id,
                "business": business_identity_json(&state.business_context),
                "stored_path": path.display().to_string(),
            })),
        ),
        Err(e) => {
            tracing::error!("Failed to persist staff ops snapshot: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
        }
    }
}

async fn handle_analytics_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<AnalyticsEventInput>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Analytics") {
        return response;
    }

    let Json(payload) = match body {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!("Analytics JSON parse error: {e}");
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "Invalid JSON body for analytics event"
                })),
            );
        }
    };

    match append_analytics_event(&state.business_context, payload) {
        Ok((event, path)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "event_id": event.event_id,
                "business": business_identity_json(&state.business_context),
                "stored_path": path.display().to_string(),
            })),
        ),
        Err(e) => {
            tracing::error!("Failed to persist analytics event: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
        }
    }
}

async fn handle_staff_ops_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StaffOpsReportQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Staff ops report") {
        return response;
    }

    let report = summarize_staff_ops_with_options(
        &state.business_context.workspace_dir,
        &StaffOpsReportOptions {
            limit: query.limit.unwrap_or(30).clamp(1, 200),
        },
    );

    match report {
        Ok(report) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "report": report,
            })),
        ),
        Err(e) => {
            tracing::error!("Failed to build staff ops report: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
        }
    }
}

async fn handle_staff_ops_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StaffOpsReportQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Staff ops summary") {
        return response;
    }

    let summary = summarize_staff_ops_dashboard(
        &state.business_context.workspace_dir,
        &StaffOpsReportOptions {
            limit: query.limit.unwrap_or(30).clamp(1, 200),
        },
    );

    match summary {
        Ok(summary) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "summary": summary,
            })),
        ),
        Err(e) => {
            tracing::error!("Failed to build staff ops summary: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
        }
    }
}

async fn handle_staff_ops_csv_export(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StaffOpsExportQuery>,
) -> impl IntoResponse {
    let limit = query.limit.unwrap_or(30).clamp(1, 200);
    if let Some(response) = ensure_signed_export_access(
        &state,
        &headers,
        "Staff ops CSV export",
        SignedExportAccess {
            path: "/ops/staff-ops/export.csv",
            limit,
            kind: SignedExportKind::Csv {
                start_at: None,
                end_at: None,
            },
            expires: query.expires,
            sig: query.sig.as_deref(),
        },
    ) {
        return response;
    }

    match export_staff_ops_csv(
        &state.business_context.workspace_dir,
        &StaffOpsReportOptions { limit },
    ) {
        Ok(csv) => csv_response("staff-ops-export.csv", csv),
        Err(e) => {
            tracing::error!("Failed to export staff ops CSV: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
                .into_response()
        }
    }
}

async fn handle_analytics_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AnalyticsReportQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Analytics report") {
        return response;
    }

    let report = summarize_analytics_with_options(
        &state.business_context.workspace_dir,
        &AnalyticsReportOptions {
            limit: query.limit.unwrap_or(100).clamp(1, 500),
            start_at: query.start_at,
            end_at: query.end_at,
        },
    );

    match report {
        Ok(report) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "report": report,
            })),
        ),
        Err(e) => {
            tracing::error!("Failed to build analytics report: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
        }
    }
}

async fn handle_analytics_csv_export(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AnalyticsExportQuery>,
) -> impl IntoResponse {
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    if let Some(response) = ensure_signed_export_access(
        &state,
        &headers,
        "Analytics CSV export",
        SignedExportAccess {
            path: "/admin/analytics/export.csv",
            limit,
            kind: SignedExportKind::Csv {
                start_at: query.start_at.as_deref(),
                end_at: query.end_at.as_deref(),
            },
            expires: query.expires,
            sig: query.sig.as_deref(),
        },
    ) {
        return response;
    }

    match export_analytics_csv(
        &state.business_context.workspace_dir,
        &AnalyticsReportOptions {
            limit,
            start_at: query.start_at,
            end_at: query.end_at,
        },
    ) {
        Ok(csv) => csv_response("analytics-export.csv", csv),
        Err(e) => {
            tracing::error!("Failed to export analytics CSV: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
                .into_response()
        }
    }
}

async fn handle_sign_export_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ExportSignRequest>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export sign") {
        return response;
    }

    let Json(request) = match body {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!("Export sign JSON parse error: {e}");
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "Invalid JSON body for export signing"
                })),
            );
        }
    };

    let ttl_secs = request
        .ttl_secs
        .unwrap_or(SIGNED_EXPORT_DEFAULT_TTL_SECS)
        .clamp(SIGNED_EXPORT_MIN_TTL_SECS, SIGNED_EXPORT_MAX_TTL_SECS);
    let expires = Utc::now().timestamp() + i64::try_from(ttl_secs).unwrap_or(300);

    let (path, limit, kind, mut signed_path) = match request.export.as_str() {
        "staff_ops_csv" => {
            let limit = request.limit.unwrap_or(30).clamp(1, 200);
            let path = "/ops/staff-ops/export.csv".to_string();
            let kind = SignedExportKind::Csv {
                start_at: None,
                end_at: None,
            };
            let signed_path = format!("{path}?limit={limit}&expires={expires}");
            (path, limit, kind, signed_path)
        }
        "analytics_csv" => {
            let limit = request.limit.unwrap_or(100).clamp(1, 500);
            let path = "/admin/analytics/export.csv".to_string();
            let kind = SignedExportKind::Csv {
                start_at: request.start_at.as_deref(),
                end_at: request.end_at.as_deref(),
            };
            let mut signed_path = format!("{path}?limit={limit}&expires={expires}");
            if let Some(start_at) = request.start_at.as_deref() {
                signed_path.push_str("&start_at=");
                signed_path.push_str(start_at);
            }
            if let Some(end_at) = request.end_at.as_deref() {
                signed_path.push_str("&end_at=");
                signed_path.push_str(end_at);
            }
            (path, limit, kind, signed_path)
        }
        "schedule_run_csv" => {
            let schedule_id = request.schedule_id.as_deref().unwrap_or("").trim();
            let run_id = request.run_id.as_deref().unwrap_or("").trim();
            if schedule_id.is_empty() || run_id.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": "`schedule_id` and `run_id` are required for `schedule_run_csv`."
                    })),
                );
            }
            let path = format!("/exports/schedules/{schedule_id}/runs/{run_id}/download.csv");
            let kind = SignedExportKind::ScheduleRun { run_id };
            let signed_path = format!("{path}?expires={expires}");
            (path, 0, kind, signed_path)
        }
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "Unsupported export type. Use `staff_ops_csv`, `analytics_csv`, or `schedule_run_csv`."
                })),
            );
        }
    };

    let sig = sign_export_payload(
        state.download_signing_key.as_ref(),
        &path,
        limit,
        &kind,
        expires,
    );
    signed_path.push_str("&sig=");
    signed_path.push_str(&sig);

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "ok",
            "export": request.export,
            "expires": expires,
            "signed_path": signed_path,
        })),
    )
}

async fn handle_create_export_schedule(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ExportScheduleInput>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export schedule create")
    {
        return response;
    }

    let Json(payload) = match body {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!("Export schedule JSON parse error: {e}");
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "Invalid JSON body for export schedule"
                })),
            );
        }
    };

    let actor = export_actor_from_headers(&headers);
    match create_export_schedule_as(&state.business_context, payload, &actor) {
        Ok(schedule) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "schedule": schedule,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_list_export_schedules(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ExportRunsQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export schedules list")
    {
        return response;
    }

    match list_export_schedules(
        &state.business_context.workspace_dir,
        query.limit.unwrap_or(50).clamp(1, 200),
    ) {
        Ok(schedules) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "schedules": schedules,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_update_export_schedule(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(schedule_id): Path<String>,
    body: Result<Json<ExportSchedulePatch>, axum::extract::rejection::JsonRejection>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export schedule update")
    {
        return response;
    }

    let Json(payload) = match body {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!("Export schedule patch parse error: {e}");
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "Invalid JSON body for export schedule patch"
                })),
            );
        }
    };

    let actor = export_actor_from_headers(&headers);
    match update_export_schedule_as(&state.business_context, &schedule_id, payload, &actor) {
        Ok(schedule) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "schedule": schedule,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_delete_export_schedule(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(schedule_id): Path<String>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export schedule delete")
    {
        return response;
    }

    let actor = export_actor_from_headers(&headers);
    match delete_export_schedule_as(&state.business_context, &schedule_id, &actor) {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "schedule_id": schedule_id,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_run_export_schedule_now(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(schedule_id): Path<String>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export schedule run") {
        return response;
    }

    let actor = export_actor_from_headers(&headers);
    match run_export_schedule_as(&state.business_context, &schedule_id, &actor) {
        Ok(run) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "run": run,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_list_export_schedule_runs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(schedule_id): Path<String>,
    Query(query): Query<ExportRunsQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export schedule runs") {
        return response;
    }

    match list_export_schedule_runs(
        &state.business_context.workspace_dir,
        &schedule_id,
        query.limit.unwrap_or(20).clamp(1, 200),
    ) {
        Ok(runs) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "schedule_id": schedule_id,
                "runs": runs,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_export_audit_log(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ExportRunsQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export audit") {
        return response;
    }

    match list_export_audit_events(
        &state.business_context.workspace_dir,
        query.limit.unwrap_or(100).clamp(1, 1000),
    ) {
        Ok(events) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "events": events,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_export_dashboard(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ExportRunsQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export dashboard") {
        return response;
    }

    match summarize_export_dashboard(
        &state.business_context.workspace_dir,
        query.limit.unwrap_or(100).clamp(1, 1000),
        Utc::now(),
        query.window_hours,
    ) {
        Ok(summary) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "summary": summary,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_download_export_run_artifact(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((schedule_id, run_id)): Path<(String, String)>,
    Query(query): Query<RunArtifactExportQuery>,
) -> impl IntoResponse {
    let path = format!("/exports/schedules/{schedule_id}/runs/{run_id}/download.csv");
    if let Some(response) = ensure_signed_export_access(
        &state,
        &headers,
        "Export run artifact",
        SignedExportAccess {
            path: &path,
            limit: 0,
            kind: SignedExportKind::ScheduleRun { run_id: &run_id },
            expires: query.expires,
            sig: query.sig.as_deref(),
        },
    ) {
        return response;
    }

    let run = match find_export_run(&state.business_context.workspace_dir, &schedule_id, &run_id) {
        Ok(run) => run,
        Err(e) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({"error": e.to_string()})),
            )
                .into_response();
        }
    };

    if run.output_path.trim().is_empty()
        || run.status != crate::business::contracts::ExportRunStatus::Ok
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Requested run does not have a successful CSV artifact"
            })),
        )
            .into_response();
    }

    match std::fs::read_to_string(&run.output_path)
        .with_context(|| format!("Failed to read run artifact: {}", run.output_path))
    {
        Ok(csv) => csv_response(&format!("{}_{}.csv", schedule_id, run_id), csv),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

async fn handle_export_telemetry_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ExportRunsQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Export telemetry") {
        return response;
    }

    match summarize_export_telemetry(
        &state.business_context.workspace_dir,
        query.limit.unwrap_or(100).clamp(1, 1000),
    ) {
        Ok(summary) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "summary": summary,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e.to_string()})),
        ),
    }
}

async fn handle_analytics_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AnalyticsReportQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Analytics summary") {
        return response;
    }

    let summary = summarize_analytics_dashboard(
        &state.business_context.workspace_dir,
        &AnalyticsReportOptions {
            limit: query.limit.unwrap_or(100).clamp(1, 500),
            start_at: query.start_at,
            end_at: query.end_at,
        },
    );

    match summary {
        Ok(summary) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "summary": summary,
            })),
        ),
        Err(e) => {
            tracing::error!("Failed to build analytics summary: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
        }
    }
}

async fn handle_inbox_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AnalyticsReportQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Inbox summary") {
        return response;
    }

    let summary = summarize_inbox_dashboard(
        &state.business_context.workspace_dir,
        &AnalyticsReportOptions {
            limit: query.limit.unwrap_or(300).clamp(1, 1000),
            start_at: query.start_at,
            end_at: query.end_at,
        },
    );

    match summary {
        Ok(summary) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "summary": summary,
            })),
        ),
        Err(e) => {
            tracing::error!("Failed to build inbox summary: {e:#}");
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": e.to_string()})),
            )
        }
    }
}

#[derive(serde::Serialize)]
struct InboxEventView {
    occurred_at: chrono::DateTime<Utc>,
    event_type: String,
    channel: Option<String>,
    customer_id: Option<String>,
    message_id: Option<String>,
    intent: Option<String>,
    priority: Option<String>,
    template_key: Option<String>,
    guard_reason: Option<String>,
    response_ms: Option<f64>,
    text_content: Option<String>,
}

#[derive(serde::Serialize)]
struct InboxConversationView {
    key: String,
    channel: String,
    customer_id: String,
    last_occurred_at: chrono::DateTime<Utc>,
    event_count: u32,
    unread_count: u32,
    last_intent: Option<String>,
    last_priority: Option<String>,
    last_template: Option<String>,
    last_event_type: String,
}

#[derive(serde::Serialize)]
struct BookingWindowView {
    check_in: Option<String>,
    check_out: Option<String>,
    customer_id: Option<String>,
    channel: Option<String>,
}

#[derive(serde::Serialize)]
struct BookingSummaryView {
    lead_messages: usize,
    confirmed_bookings: usize,
    conversion_rate: f64,
    top_sources: BTreeMap<String, u32>,
    daily_leads: BTreeMap<String, u32>,
    daily_confirmations: BTreeMap<String, u32>,
    upcoming_windows: Vec<BookingWindowView>,
}

#[derive(serde::Serialize)]
struct InventoryRowsView {
    path: String,
    row_count: usize,
    headers: Vec<String>,
    rows: Vec<BTreeMap<String, String>>,
}

fn event_metadata_str<'a>(event: &'a AnalyticsEvent, key: &str) -> Option<&'a str> {
    event.metadata.get(key).and_then(serde_json::Value::as_str)
}

fn event_metadata_f64(event: &AnalyticsEvent, key: &str) -> Option<f64> {
    event.metadata.get(key).and_then(serde_json::Value::as_f64)
}

fn normalized_eq(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (_, None) => true,
        (Some(l), Some(r)) => l.eq_ignore_ascii_case(r),
        (None, Some(_)) => false,
    }
}

fn matches_inbox_filters(event: &AnalyticsEvent, query: &AnalyticsReportQuery) -> bool {
    if !normalized_eq(event.source.as_deref(), query.channel.as_deref()) {
        return false;
    }
    if !normalized_eq(event.customer_id.as_deref(), query.customer_id.as_deref()) {
        return false;
    }
    if !normalized_eq(event_metadata_str(event, "intent"), query.intent.as_deref()) {
        return false;
    }
    if !normalized_eq(
        event_metadata_str(event, "priority"),
        query.priority.as_deref(),
    ) {
        return false;
    }
    if !normalized_eq(
        event_metadata_str(event, "message_id"),
        query.message_id.as_deref(),
    ) {
        return false;
    }
    true
}

fn matches_booking_filters(event: &AnalyticsEvent, query: &AnalyticsReportQuery) -> bool {
    if !normalized_eq(event.source.as_deref(), query.channel.as_deref()) {
        return false;
    }
    if !normalized_eq(event.customer_id.as_deref(), query.customer_id.as_deref()) {
        return false;
    }
    if !normalized_eq(
        event_metadata_str(event, "message_id"),
        query.message_id.as_deref(),
    ) {
        return false;
    }
    true
}

fn split_csv_line(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                if in_quotes && matches!(chars.peek(), Some('"')) {
                    current.push('"');
                    let _ = chars.next();
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                cells.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    cells.push(current.trim().to_string());
    cells
}

fn is_booking_confirmation_event(event: &AnalyticsEvent) -> bool {
    let event_type = event.event_type.to_ascii_lowercase();
    event_type.contains("booking_confirm")
        || event_type.contains("reservation_confirm")
        || event
            .metadata
            .get("reservation_status")
            .and_then(serde_json::Value::as_str)
            .map(|status| status.eq_ignore_ascii_case("confirmed"))
            .unwrap_or(false)
}

async fn handle_inbox_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AnalyticsReportQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Inbox events") {
        return response;
    }

    let events = load_analytics_events_with_options(
        &state.business_context.workspace_dir,
        &AnalyticsReportOptions {
            limit: query.limit.unwrap_or(200).clamp(1, 2000),
            start_at: query.start_at.clone(),
            end_at: query.end_at.clone(),
        },
    );

    match events {
        Ok(mut events) => {
            events.retain(|event| event.event_type.starts_with("inbox_"));
            events.retain(|event| matches_inbox_filters(event, &query));
            let rows: Vec<InboxEventView> = events
                .iter()
                .map(|event| InboxEventView {
                    occurred_at: event.occurred_at,
                    event_type: event.event_type.clone(),
                    channel: event.source.clone(),
                    customer_id: event.customer_id.clone(),
                    message_id: event_metadata_str(event, "message_id").map(str::to_string),
                    intent: event_metadata_str(event, "intent").map(str::to_string),
                    priority: event_metadata_str(event, "priority").map(str::to_string),
                    template_key: event_metadata_str(event, "template_key").map(str::to_string),
                    guard_reason: event_metadata_str(event, "reason").map(str::to_string),
                    response_ms: event_metadata_f64(event, "response_ms"),
                    text_content: event_metadata_str(event, "text_content").map(str::to_string),
                })
                .collect();

            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "status": "ok",
                    "business": business_identity_json(&state.business_context),
                    "count": rows.len(),
                    "events": rows,
                })),
            )
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": error.to_string()})),
        ),
    }
}

async fn handle_inbox_conversations(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AnalyticsReportQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Inbox conversations") {
        return response;
    }

    let events = load_analytics_events_with_options(
        &state.business_context.workspace_dir,
        &AnalyticsReportOptions {
            limit: query.limit.unwrap_or(500).clamp(1, 5000),
            start_at: query.start_at.clone(),
            end_at: query.end_at.clone(),
        },
    );

    match events {
        Ok(mut events) => {
            events.retain(|event| event.event_type.starts_with("inbox_"));
            events.retain(|event| matches_inbox_filters(event, &query));
            events.sort_by_key(|event| event.occurred_at);

            let mut conversation_map: BTreeMap<String, InboxConversationView> = BTreeMap::new();
            for event in events {
                let channel = event
                    .source
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string());
                let customer_id = event
                    .customer_id
                    .clone()
                    .unwrap_or_else(|| "anonymous".to_string());
                let key = format!("{channel}:{customer_id}");
                let intent = event_metadata_str(&event, "intent").map(str::to_string);
                let priority = event_metadata_str(&event, "priority").map(str::to_string);
                let template = event_metadata_str(&event, "template_key").map(str::to_string);

                let row =
                    conversation_map
                        .entry(key.clone())
                        .or_insert_with(|| InboxConversationView {
                            key: key.clone(),
                            channel: channel.clone(),
                            customer_id: customer_id.clone(),
                            last_occurred_at: event.occurred_at,
                            event_count: 0,
                            unread_count: 0,
                            last_intent: None,
                            last_priority: None,
                            last_template: None,
                            last_event_type: event.event_type.clone(),
                        });

                row.event_count += 1;
                row.last_occurred_at = event.occurred_at;
                row.last_event_type = event.event_type.clone();
                if let Some(intent) = intent {
                    row.last_intent = Some(intent);
                }
                if let Some(priority) = priority {
                    row.last_priority = Some(priority);
                }
                if let Some(template) = template {
                    row.last_template = Some(template);
                }

                if event.event_type == "inbox_message_received" {
                    row.unread_count = row.unread_count.saturating_add(1);
                }
                if event.event_type == "inbox_reply_sent" && row.unread_count > 0 {
                    row.unread_count = row.unread_count.saturating_sub(1);
                }
            }

            let mut rows: Vec<InboxConversationView> = conversation_map.into_values().collect();
            rows.sort_by(|a, b| b.last_occurred_at.cmp(&a.last_occurred_at));

            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "status": "ok",
                    "business": business_identity_json(&state.business_context),
                    "count": rows.len(),
                    "conversations": rows,
                })),
            )
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": error.to_string()})),
        ),
    }
}

#[derive(serde::Deserialize)]
struct InboxTimelineQuery {
    channel: String,
    customer_id: String,
    limit: Option<usize>,
    start_at: Option<String>,
    end_at: Option<String>,
}

async fn handle_inbox_timeline(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<InboxTimelineQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Inbox timeline") {
        return response;
    }

    if query.channel.trim().is_empty() || query.customer_id.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "channel and customer_id are required"})),
        );
    }

    let events = load_analytics_events_with_options(
        &state.business_context.workspace_dir,
        &AnalyticsReportOptions {
            limit: query.limit.unwrap_or(500).clamp(1, 5000),
            start_at: query.start_at,
            end_at: query.end_at,
        },
    );

    match events {
        Ok(mut events) => {
            events.retain(|event| event.event_type.starts_with("inbox_"));
            events.retain(|event| {
                event
                    .source
                    .as_deref()
                    .map(|value| value.eq_ignore_ascii_case(query.channel.trim()))
                    .unwrap_or(false)
            });
            events.retain(|event| {
                event
                    .customer_id
                    .as_deref()
                    .map(|value| value.eq_ignore_ascii_case(query.customer_id.trim()))
                    .unwrap_or(false)
            });
            events.sort_by_key(|event| event.occurred_at);

            let rows: Vec<InboxEventView> = events
                .iter()
                .map(|event| InboxEventView {
                    occurred_at: event.occurred_at,
                    event_type: event.event_type.clone(),
                    channel: event.source.clone(),
                    customer_id: event.customer_id.clone(),
                    message_id: event_metadata_str(event, "message_id").map(str::to_string),
                    intent: event_metadata_str(event, "intent").map(str::to_string),
                    priority: event_metadata_str(event, "priority").map(str::to_string),
                    template_key: event_metadata_str(event, "template_key").map(str::to_string),
                    guard_reason: event_metadata_str(event, "reason").map(str::to_string),
                    response_ms: event_metadata_f64(event, "response_ms"),
                    text_content: event_metadata_str(event, "text_content").map(str::to_string),
                })
                .collect();

            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "status": "ok",
                    "business": business_identity_json(&state.business_context),
                    "count": rows.len(),
                    "channel": query.channel,
                    "customer_id": query.customer_id,
                    "timeline": rows,
                })),
            )
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": error.to_string()})),
        ),
    }
}

async fn handle_bookings_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AnalyticsReportQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Bookings summary") {
        return response;
    }

    let events = load_analytics_events_with_options(
        &state.business_context.workspace_dir,
        &AnalyticsReportOptions {
            limit: query.limit.unwrap_or(2000).clamp(1, 20_000),
            start_at: query.start_at.clone(),
            end_at: query.end_at.clone(),
        },
    );

    match events {
        Ok(events) => {
            let filtered_events: Vec<&AnalyticsEvent> = events
                .iter()
                .filter(|event| matches_booking_filters(event, &query))
                .collect();
            let lead_messages = events
                .iter()
                .filter(|event| event.event_type == "inbox_message_received")
                .filter(|event| matches_booking_filters(event, &query))
                .count();
            let confirmed: Vec<&AnalyticsEvent> = filtered_events
                .iter()
                .copied()
                .filter(|event| is_booking_confirmation_event(event))
                .collect();

            let confirmed_bookings = confirmed.len();
            let conversion_rate = if lead_messages > 0 {
                confirmed_bookings as f64 / lead_messages as f64
            } else {
                0.0
            };

            let mut top_sources: BTreeMap<String, u32> = BTreeMap::new();
            let mut daily_leads: BTreeMap<String, u32> = BTreeMap::new();
            let mut daily_confirmations: BTreeMap<String, u32> = BTreeMap::new();
            let mut upcoming_windows: Vec<BookingWindowView> = Vec::new();
            let mut seen_windows: BTreeSet<String> = BTreeSet::new();

            for event in events
                .iter()
                .filter(|event| event.event_type == "inbox_message_received")
                .filter(|event| matches_booking_filters(event, &query))
            {
                let day = event.occurred_at.date_naive().to_string();
                *daily_leads.entry(day).or_insert(0) += 1;
            }

            for event in confirmed {
                let source = event.source.as_deref().unwrap_or("unknown").to_string();
                *top_sources.entry(source).or_insert(0) += 1;

                let day = event.occurred_at.date_naive().to_string();
                *daily_confirmations.entry(day).or_insert(0) += 1;

                let check_in = event_metadata_str(event, "check_in").map(str::to_string);
                let check_out = event_metadata_str(event, "check_out").map(str::to_string);
                if check_in.is_some() || check_out.is_some() {
                    let dedupe = format!(
                        "{}:{}:{}:{}",
                        event.customer_id.as_deref().unwrap_or("anon"),
                        check_in.as_deref().unwrap_or(""),
                        check_out.as_deref().unwrap_or(""),
                        event.source.as_deref().unwrap_or("unknown")
                    );
                    if seen_windows.insert(dedupe) {
                        upcoming_windows.push(BookingWindowView {
                            check_in,
                            check_out,
                            customer_id: event.customer_id.clone(),
                            channel: event.source.clone(),
                        });
                    }
                }
            }

            let summary = BookingSummaryView {
                lead_messages,
                confirmed_bookings,
                conversion_rate,
                top_sources,
                daily_leads,
                daily_confirmations,
                upcoming_windows,
            };

            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "status": "ok",
                    "business": business_identity_json(&state.business_context),
                    "summary": summary,
                })),
            )
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": error.to_string()})),
        ),
    }
}

#[derive(serde::Deserialize)]
struct InventoryRowsQuery {
    path: Option<String>,
    limit: Option<usize>,
}

async fn handle_inventory_rows(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<InventoryRowsQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Inventory rows") {
        return response;
    }

    let requested_path = query
        .path
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("business/bungalow_inventory.csv");

    if requested_path.contains("..") {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "Invalid path traversal sequence"})),
        );
    }

    let full_path = state.business_context.workspace_dir.join(requested_path);
    let workspace = &state.business_context.workspace_dir;
    if !full_path.starts_with(workspace) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "Invalid path outside workspace"})),
        );
    }

    let csv = match std::fs::read_to_string(&full_path) {
        Ok(contents) => contents,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": error.to_string()})),
            );
        }
    };

    let mut lines = csv.lines().filter(|line| !line.trim().is_empty());
    let Some(header_line) = lines.next() else {
        return (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "path": requested_path,
                "row_count": 0,
                "headers": [],
                "rows": []
            })),
        );
    };

    let headers = split_csv_line(header_line);
    let limit = query.limit.unwrap_or(100).clamp(1, 1000);
    let mut rows = Vec::new();
    for line in lines.take(limit) {
        let cols = split_csv_line(line);
        let mut row = BTreeMap::new();
        for (idx, header) in headers.iter().enumerate() {
            let value = cols.get(idx).cloned().unwrap_or_default();
            row.insert(header.clone(), value);
        }
        rows.push(row);
    }

    let response = InventoryRowsView {
        path: requested_path.to_string(),
        row_count: rows.len(),
        headers,
        rows,
    };

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "ok",
            "business": business_identity_json(&state.business_context),
            "inventory": response,
        })),
    )
}

async fn handle_inventory_excel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<InventoryRowsQuery>,
) -> impl IntoResponse {
    handle_inventory_rows(State(state), headers, Query(query)).await
}

#[derive(serde::Deserialize)]
struct CustomerSearchQuery {
    q: Option<String>,
    phone: Option<String>,
    limit: Option<usize>,
}

async fn handle_customers_search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<CustomerSearchQuery>,
) -> impl IntoResponse {
    if let Some(response) = ensure_gateway_authenticated(&state, &headers, "Customers search") {
        return response;
    }

    let result = crm_search_customers(
        &state.business_context.workspace_dir,
        &business_key(&state.business_context),
        query.q.as_deref(),
        query.phone.as_deref(),
        query.limit.unwrap_or(25),
    );

    match result {
        Ok(rows) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "business": business_identity_json(&state.business_context),
                "count": rows.len(),
                "customers": rows,
            })),
        ),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": error.to_string()})),
        ),
    }
}

/// `WhatsApp` verification query params
#[derive(serde::Deserialize)]
pub struct WhatsAppVerifyQuery {
    #[serde(rename = "hub.mode")]
    pub mode: Option<String>,
    #[serde(rename = "hub.verify_token")]
    pub verify_token: Option<String>,
    #[serde(rename = "hub.challenge")]
    pub challenge: Option<String>,
}

type InstagramVerifyQuery = WhatsAppVerifyQuery;

#[derive(serde::Deserialize)]
struct StaffOpsReportQuery {
    limit: Option<usize>,
}

#[derive(serde::Deserialize)]
struct AnalyticsReportQuery {
    limit: Option<usize>,
    start_at: Option<String>,
    end_at: Option<String>,
    channel: Option<String>,
    customer_id: Option<String>,
    intent: Option<String>,
    priority: Option<String>,
    message_id: Option<String>,
}

#[derive(serde::Deserialize)]
struct StaffOpsExportQuery {
    limit: Option<usize>,
    expires: Option<i64>,
    sig: Option<String>,
}

#[derive(serde::Deserialize)]
struct AnalyticsExportQuery {
    limit: Option<usize>,
    start_at: Option<String>,
    end_at: Option<String>,
    expires: Option<i64>,
    sig: Option<String>,
}

#[derive(serde::Deserialize)]
struct ExportSignRequest {
    export: String,
    limit: Option<usize>,
    start_at: Option<String>,
    end_at: Option<String>,
    schedule_id: Option<String>,
    run_id: Option<String>,
    ttl_secs: Option<u64>,
}

#[derive(serde::Deserialize)]
struct RunArtifactExportQuery {
    expires: Option<i64>,
    sig: Option<String>,
}

#[derive(serde::Deserialize)]
struct ExportRunsQuery {
    limit: Option<usize>,
    window_hours: Option<i64>,
}

/// GET /whatsapp — Meta webhook verification
async fn handle_whatsapp_verify(
    State(state): State<AppState>,
    Query(params): Query<WhatsAppVerifyQuery>,
) -> impl IntoResponse {
    let Some(ref wa) = state.whatsapp else {
        return (StatusCode::NOT_FOUND, "WhatsApp not configured".to_string());
    };

    // Verify the token matches (constant-time comparison to prevent timing attacks)
    let token_matches = params
        .verify_token
        .as_deref()
        .is_some_and(|t| constant_time_eq(t, wa.verify_token()));
    if params.mode.as_deref() == Some("subscribe") && token_matches {
        if let Some(ch) = params.challenge {
            tracing::info!("WhatsApp webhook verified successfully");
            return (StatusCode::OK, ch);
        }
        return (StatusCode::BAD_REQUEST, "Missing hub.challenge".to_string());
    }

    tracing::warn!("WhatsApp webhook verification failed — token mismatch");
    (StatusCode::FORBIDDEN, "Forbidden".to_string())
}

/// Verify `WhatsApp` webhook signature (`X-Hub-Signature-256`).
/// Returns true if the signature is valid, false otherwise.
/// See: <https://developers.facebook.com/docs/graph-api/webhooks/getting-started#verification-requests>
pub fn verify_meta_signature(app_secret: &str, body: &[u8], signature_header: &str) -> bool {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    // Signature format: "sha256=<hex_signature>"
    let Some(hex_sig) = signature_header.strip_prefix("sha256=") else {
        return false;
    };

    // Decode hex signature
    let Ok(expected) = hex::decode(hex_sig) else {
        return false;
    };

    // Compute HMAC-SHA256
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(app_secret.as_bytes()) else {
        return false;
    };
    mac.update(body);

    // Constant-time comparison
    mac.verify_slice(&expected).is_ok()
}

pub fn verify_whatsapp_signature(app_secret: &str, body: &[u8], signature_header: &str) -> bool {
    verify_meta_signature(app_secret, body, signature_header)
}

/// POST /whatsapp — incoming message webhook
async fn handle_whatsapp_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let Some(ref wa) = state.whatsapp else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "WhatsApp not configured"})),
        );
    };

    // ── Security: Verify X-Hub-Signature-256 if app_secret is configured ──
    if let Some(ref app_secret) = state.whatsapp_app_secret {
        let signature = headers
            .get("X-Hub-Signature-256")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");

        if !verify_whatsapp_signature(app_secret, &body, signature) {
            tracing::warn!(
                "WhatsApp webhook signature verification failed (signature: {})",
                if signature.is_empty() {
                    "missing"
                } else {
                    "invalid"
                }
            );
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({"error": "Invalid signature"})),
            );
        }
    }

    // Parse JSON body
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "Invalid JSON payload"})),
        );
    };

    // Parse messages from the webhook payload
    let messages = wa.parse_webhook_payload(&payload);

    if messages.is_empty() {
        // Acknowledge the webhook even if no messages (could be status updates)
        let handoff = {
            let config = state.config.lock();
            handoff_contract_json(&config)
        };
        return (
            StatusCode::OK,
            Json(serde_json::json!({"status": "ok", "handoff": handoff})),
        );
    }

    // Process each message
    for msg in &messages {
        let now_utc = Utc::now();
        let timezone = {
            let config = state.config.lock();
            config.business.timezone.clone()
        };
        let local_hour = resolve_local_hour(timezone.as_deref(), now_utc);
        let recent_reply_count =
            recent_reply_count_for_recipient(&state, "whatsapp", Some(&msg.sender), now_utc);
        let triage = triage_message(&msg.content, "whatsapp", 0);
        let guard =
            evaluate_auto_reply_guard(&msg.content, "whatsapp", local_hour, recent_reply_count);
        append_inbox_event(
            &state,
            "inbox_message_received",
            "whatsapp",
            Some(msg.sender.clone()),
            serde_json::json!({
                "message_id": msg.id,
                "intent": triage.intent.clone(),
                "priority": triage.priority.as_str(),
                "sla_target_minutes": triage.sla_target_minutes,
                "tags": triage.tags.clone(),
                "high_intent": triage.high_intent,
                "confidence": triage.confidence,
            }),
        );
        persist_inbound_crm(
            &state,
            "whatsapp",
            Some(&msg.sender),
            &msg.id,
            &msg.content,
            Some(&triage.intent),
            Some(triage.priority.as_str()),
        );

        tracing::info!(
            "WhatsApp message from {}: {}",
            msg.sender,
            truncate_with_ellipsis(&msg.content, 50)
        );

        // Auto-save to memory
        if state.auto_save {
            let key = whatsapp_memory_key(&state.business_context, msg);
            let _ = state
                .mem
                .store(&key, &msg.content, MemoryCategory::Conversation, None)
                .await;
        }

        if !guard.allow_llm {
            append_guard_event(
                &state,
                "whatsapp",
                Some(msg.sender.clone()),
                &msg.id,
                if guard.safe_reply.is_some() {
                    "safe_reply"
                } else {
                    "blocked"
                },
                guard.reason.as_ref().map(|reason| reason.as_str()),
            );

            if let Some(safe_reply) = guard.safe_reply {
                append_inbox_event(
                    &state,
                    "inbox_reply_sent",
                    "whatsapp",
                    Some(msg.sender.clone()),
                    serde_json::json!({
                        "message_id": msg.id,
                        "intent": triage.intent.as_str(),
                        "priority": triage.priority.as_str(),
                        "template_key": format!("guard_{}", guard.reason.as_ref().map_or("applied", |r| r.as_str())),
                        "response_ms": 0,
                        "sla_target_minutes": triage.sla_target_minutes,
                    }),
                );
                persist_outbound_crm(
                    &state,
                    "whatsapp",
                    Some(&msg.sender),
                    &msg.id,
                    &safe_reply,
                    Some(&triage.intent),
                    Some(triage.priority.as_str()),
                );

                if let Err(error) = wa
                    .send(&SendMessage::new(safe_reply, &msg.reply_target))
                    .await
                {
                    tracing::error!("Failed to send WhatsApp guard reply: {error}");
                }
            }
            continue;
        }

        let started_at = Instant::now();

        // Call the LLM
        match resolve_ingress_reply(&state, &msg.content, "whatsapp", Some(&msg.sender), &triage)
            .await
        {
            Ok(reply) => {
                let response_ms = elapsed_ms_u64(started_at);
                let template_key = infer_template_key_from_response(&reply.response);
                append_inbox_event(
                    &state,
                    "inbox_reply_sent",
                    "whatsapp",
                    Some(msg.sender.clone()),
                    serde_json::json!({
                        "message_id": msg.id,
                        "intent": triage.intent.as_str(),
                        "priority": triage.priority.as_str(),
                        "template_key": template_key,
                        "cache_hit": reply.cached,
                        "model": reply.model.as_str(),
                        "input_tokens_est": reply.estimated_input_tokens,
                        "output_tokens_est": reply.estimated_output_tokens,
                        "response_chars": reply.response_chars,
                        "response_ms": response_ms,
                        "sla_target_minutes": triage.sla_target_minutes,
                    }),
                );
                persist_outbound_crm(
                    &state,
                    "whatsapp",
                    Some(&msg.sender),
                    &msg.id,
                    &reply.response,
                    Some(&triage.intent),
                    Some(triage.priority.as_str()),
                );
                append_booking_confirmation_event(
                    &state,
                    "whatsapp",
                    Some(msg.sender.clone()),
                    &msg.content,
                    &reply.response,
                );

                // Send reply via WhatsApp
                if let Err(e) = wa
                    .send(&SendMessage::new(reply.response, &msg.reply_target))
                    .await
                {
                    tracing::error!("Failed to send WhatsApp reply: {e}");
                }
            }
            Err(e) => {
                let response_ms = elapsed_ms_u64(started_at);
                append_inbox_event(
                    &state,
                    "inbox_reply_error",
                    "whatsapp",
                    Some(msg.sender.clone()),
                    serde_json::json!({
                        "message_id": msg.id,
                        "intent": triage.intent.as_str(),
                        "priority": triage.priority.as_str(),
                        "response_ms": response_ms,
                    }),
                );

                tracing::error!("LLM error for WhatsApp message: {e:#}");
                let _ = wa
                    .send(&SendMessage::new(
                        "Sorry, I couldn't process your message right now.",
                        &msg.reply_target,
                    ))
                    .await;
            }
        }
    }

    // Acknowledge the webhook
    let handoff = {
        let config = state.config.lock();
        handoff_contract_json(&config)
    };
    (
        StatusCode::OK,
        Json(serde_json::json!({"status": "ok", "handoff": handoff})),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::traits::ChannelMessage;
    use crate::memory::{Memory, MemoryCategory, MemoryEntry};
    use crate::providers::Provider;
    use crate::tools::{Tool, ToolResult};
    use async_trait::async_trait;
    use axum::http::HeaderValue;
    use axum::response::IntoResponse;
    use http_body_util::BodyExt;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn test_business_context() -> BusinessRuntimeContext {
        Config::default().runtime_business_context()
    }

    fn test_app_state(
        config: Config,
        provider: Arc<dyn Provider>,
        mem: Arc<dyn Memory>,
        tools_registry: Vec<Box<dyn Tool>>,
    ) -> AppState {
        let system_prompt = Arc::new(build_ingress_system_prompt(
            &config,
            "test-model",
            tools_registry.as_slice(),
        ));
        let instagram = config.channels_config.instagram.as_ref().map(|ig| {
            Arc::new(InstagramChannel::new(
                ig.access_token.clone(),
                ig.account_id.clone(),
                ig.verify_token.clone(),
                ig.allowed_users.clone(),
            ))
        });
        AppState {
            config: Arc::new(Mutex::new(config.clone())),
            business_context: config.runtime_business_context(),
            provider,
            provider_name: Arc::new("test-provider".into()),
            model: "test-model".into(),
            model_hint_fast_enabled: false,
            model_hint_reasoning_enabled: false,
            temperature: 0.0,
            mem,
            tools_registry: Arc::new(tools_registry),
            observer: Arc::new(crate::observability::NoopObserver),
            approval: Arc::new(ApprovalManager::from_config(&config.autonomy)),
            system_prompt,
            auto_save: config.memory.auto_save,
            response_cache: None,
            webhook_secret_hash: None,
            pairing: Arc::new(PairingGuard::new(false, &[])),
            rate_limiter: Arc::new(GatewayRateLimiter::new(100, 100)),
            idempotency_store: Arc::new(IdempotencyStore::new(Duration::from_secs(300))),
            download_signing_key: Arc::new([7_u8; 32]),
            whatsapp: None,
            whatsapp_app_secret: None,
            instagram,
            instagram_app_secret: None,
        }
    }

    #[test]
    fn security_body_limit_is_64kb() {
        assert_eq!(MAX_BODY_SIZE, 65_536);
    }

    #[test]
    fn security_timeout_is_30_seconds() {
        assert_eq!(REQUEST_TIMEOUT_SECS_DEFAULT, 30);
    }

    #[test]
    fn webhook_body_requires_message_field() {
        let valid = r#"{"message": "hello"}"#;
        let parsed: Result<WebhookBody, _> = serde_json::from_str(valid);
        assert!(parsed.is_ok());
        assert_eq!(parsed.unwrap().message, "hello");

        let missing = r#"{"other": "field"}"#;
        let parsed: Result<WebhookBody, _> = serde_json::from_str(missing);
        assert!(parsed.is_err());
    }

    #[test]
    fn whatsapp_query_fields_are_optional() {
        let q = WhatsAppVerifyQuery {
            mode: None,
            verify_token: None,
            challenge: None,
        };
        assert!(q.mode.is_none());
    }

    #[test]
    fn app_state_is_clone() {
        fn assert_clone<T: Clone>() {}
        assert_clone::<AppState>();
    }

    #[test]
    fn gateway_rate_limiter_blocks_after_limit() {
        let limiter = GatewayRateLimiter::new(2, 2);
        assert!(limiter.allow_pair("127.0.0.1"));
        assert!(limiter.allow_pair("127.0.0.1"));
        assert!(!limiter.allow_pair("127.0.0.1"));
    }

    #[test]
    fn rate_limiter_sweep_removes_stale_entries() {
        let limiter = SlidingWindowRateLimiter::new(10, Duration::from_secs(60));
        // Add entries for multiple IPs
        assert!(limiter.allow("ip-1"));
        assert!(limiter.allow("ip-2"));
        assert!(limiter.allow("ip-3"));

        {
            let guard = limiter.requests.lock();
            assert_eq!(guard.0.len(), 3);
        }

        // Force a sweep by backdating last_sweep
        {
            let mut guard = limiter.requests.lock();
            guard.1 = Instant::now()
                .checked_sub(Duration::from_secs(RATE_LIMITER_SWEEP_INTERVAL_SECS + 1))
                .unwrap();
            // Clear timestamps for ip-2 and ip-3 to simulate stale entries
            guard.0.get_mut("ip-2").unwrap().clear();
            guard.0.get_mut("ip-3").unwrap().clear();
        }

        // Next allow() call should trigger sweep and remove stale entries
        assert!(limiter.allow("ip-1"));

        {
            let guard = limiter.requests.lock();
            assert_eq!(guard.0.len(), 1, "Stale entries should have been swept");
            assert!(guard.0.contains_key("ip-1"));
        }
    }

    #[test]
    fn rate_limiter_zero_limit_always_allows() {
        let limiter = SlidingWindowRateLimiter::new(0, Duration::from_secs(60));
        for _ in 0..100 {
            assert!(limiter.allow("any-key"));
        }
    }

    #[test]
    fn idempotency_store_rejects_duplicate_key() {
        let store = IdempotencyStore::new(Duration::from_secs(30));
        assert!(store.record_if_new("req-1"));
        assert!(!store.record_if_new("req-1"));
        assert!(store.record_if_new("req-2"));
    }

    #[test]
    fn persist_pairing_tokens_writes_config_tokens() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("config.toml");
        let workspace_path = temp.path().join("workspace");

        let mut config = Config::default();
        config.config_path = config_path.clone();
        config.workspace_dir = workspace_path;
        config.save().unwrap();

        let guard = PairingGuard::new(true, &[]);
        let code = guard.pairing_code().unwrap();
        let token = guard.try_pair(&code).unwrap().unwrap();
        assert!(guard.is_authenticated(&token));

        let shared_config = Arc::new(Mutex::new(config));
        persist_pairing_tokens(&shared_config, &guard).unwrap();

        let saved = std::fs::read_to_string(config_path).unwrap();
        let parsed: Config = toml::from_str(&saved).unwrap();
        assert_eq!(parsed.gateway.paired_tokens.len(), 1);
        let persisted = &parsed.gateway.paired_tokens[0];
        assert_eq!(persisted.len(), 64);
        assert!(persisted.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn webhook_memory_key_is_unique() {
        let context = test_business_context();
        let key1 = webhook_memory_key(&context);
        let key2 = webhook_memory_key(&context);

        assert!(key1.starts_with("webhook_msg_"));
        assert!(key2.starts_with("webhook_msg_"));
        assert_ne!(key1, key2);
    }

    #[test]
    fn whatsapp_memory_key_includes_sender_and_message_id() {
        let context = test_business_context();
        let msg = ChannelMessage {
            id: "wamid-123".into(),
            sender: "+1234567890".into(),
            reply_target: "+1234567890".into(),
            content: "hello".into(),
            channel: "whatsapp".into(),
            timestamp: 1,
        };

        let key = whatsapp_memory_key(&context, &msg);
        assert_eq!(key, "whatsapp_+1234567890_wamid-123");
    }

    #[test]
    fn webhook_memory_key_is_scoped_by_business_slug() {
        let context = BusinessRuntimeContext {
            id: Some("biz_123".into()),
            slug: Some("north-star-dental".into()),
            name: Some("North Star Dental".into()),
            workspace_dir: std::path::PathBuf::from("/tmp/north-star-dental"),
        };

        let key = webhook_memory_key(&context);
        assert!(key.starts_with("business_north-star-dental_webhook_msg_"));
    }

    #[tokio::test]
    async fn health_includes_handoff_contract() {
        let mut config = Config::default();
        config.business.handoff.enabled = true;
        config.business.handoff.default_target = Some("operator-inbox".into());

        let response = handle_health(State(test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        )))
        .await
        .into_response();

        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["handoff"]["enabled"], true);
        assert_eq!(parsed["handoff"]["default_target"], "operator-inbox");
    }

    #[derive(Default)]
    struct MockMemory;

    #[async_trait]
    impl Memory for MockMemory {
        fn name(&self) -> &str {
            "mock"
        }

        async fn store(
            &self,
            _key: &str,
            _content: &str,
            _category: MemoryCategory,
            _session_id: Option<&str>,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        async fn recall(
            &self,
            _query: &str,
            _limit: usize,
            _session_id: Option<&str>,
        ) -> anyhow::Result<Vec<MemoryEntry>> {
            Ok(Vec::new())
        }

        async fn get(&self, _key: &str) -> anyhow::Result<Option<MemoryEntry>> {
            Ok(None)
        }

        async fn list(
            &self,
            _category: Option<&MemoryCategory>,
            _session_id: Option<&str>,
        ) -> anyhow::Result<Vec<MemoryEntry>> {
            Ok(Vec::new())
        }

        async fn forget(&self, _key: &str) -> anyhow::Result<bool> {
            Ok(false)
        }

        async fn count(&self) -> anyhow::Result<usize> {
            Ok(0)
        }

        async fn health_check(&self) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct MockProvider {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl Provider for MockProvider {
        async fn chat_with_system(
            &self,
            _system_prompt: Option<&str>,
            _message: &str,
            _model: &str,
            _temperature: f64,
        ) -> anyhow::Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok("ok".into())
        }
    }

    struct ToolCallingProvider;

    fn tool_call_payload() -> String {
        r#"<tool_call>
{"name":"mock_price","arguments":{"symbol":"BTC"}}
</tool_call>"#
            .to_string()
    }

    #[async_trait]
    impl Provider for ToolCallingProvider {
        async fn chat_with_system(
            &self,
            _system_prompt: Option<&str>,
            _message: &str,
            _model: &str,
            _temperature: f64,
        ) -> anyhow::Result<String> {
            Ok(tool_call_payload())
        }

        async fn chat_with_history(
            &self,
            messages: &[ChatMessage],
            _model: &str,
            _temperature: f64,
        ) -> anyhow::Result<String> {
            let has_tool_results = messages
                .iter()
                .any(|msg| msg.role == "user" && msg.content.contains("[Tool results]"));
            if has_tool_results {
                Ok("BTC is currently around $65,000 based on latest tool output.".to_string())
            } else {
                Ok(tool_call_payload())
            }
        }
    }

    struct MockPriceTool;

    #[async_trait]
    impl Tool for MockPriceTool {
        fn name(&self) -> &str {
            "mock_price"
        }

        fn description(&self) -> &str {
            "Return a mocked BTC price"
        }

        fn parameters_schema(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" }
                },
                "required": ["symbol"]
            })
        }

        async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
            let symbol = args.get("symbol").and_then(serde_json::Value::as_str);
            if symbol != Some("BTC") {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some("unexpected symbol".to_string()),
                });
            }

            Ok(ToolResult {
                success: true,
                output: r#"{"symbol":"BTC","price_usd":65000}"#.to_string(),
                error: None,
            })
        }
    }

    #[derive(Default)]
    struct TrackingMemory {
        keys: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl Memory for TrackingMemory {
        fn name(&self) -> &str {
            "tracking"
        }

        async fn store(
            &self,
            key: &str,
            _content: &str,
            _category: MemoryCategory,
            _session_id: Option<&str>,
        ) -> anyhow::Result<()> {
            self.keys.lock().push(key.to_string());
            Ok(())
        }

        async fn recall(
            &self,
            _query: &str,
            _limit: usize,
            _session_id: Option<&str>,
        ) -> anyhow::Result<Vec<MemoryEntry>> {
            Ok(Vec::new())
        }

        async fn get(&self, _key: &str) -> anyhow::Result<Option<MemoryEntry>> {
            Ok(None)
        }

        async fn list(
            &self,
            _category: Option<&MemoryCategory>,
            _session_id: Option<&str>,
        ) -> anyhow::Result<Vec<MemoryEntry>> {
            Ok(Vec::new())
        }

        async fn forget(&self, _key: &str) -> anyhow::Result<bool> {
            Ok(false)
        }

        async fn count(&self) -> anyhow::Result<usize> {
            let size = self.keys.lock().len();
            Ok(size)
        }

        async fn health_check(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn webhook_idempotency_skips_duplicate_provider_calls() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let memory: Arc<dyn Memory> = Arc::new(MockMemory);
        let state = test_app_state(Config::default(), provider, memory, Vec::new());

        let mut headers = HeaderMap::new();
        headers.insert("X-Idempotency-Key", HeaderValue::from_static("abc-123"));

        let body = Ok(Json(WebhookBody {
            message: "hello".into(),
            channel: None,
            sender: None,
        }));
        let first = handle_webhook(State(state.clone()), headers.clone(), body)
            .await
            .into_response();
        assert_eq!(first.status(), StatusCode::OK);

        let body = Ok(Json(WebhookBody {
            message: "hello".into(),
            channel: None,
            sender: None,
        }));
        let second = handle_webhook(State(state), headers, body)
            .await
            .into_response();
        assert_eq!(second.status(), StatusCode::OK);

        let payload = second.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["status"], "duplicate");
        assert_eq!(parsed["idempotent"], true);
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn webhook_autosave_stores_distinct_keys_per_request() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();

        let tracking_impl = Arc::new(TrackingMemory::default());
        let memory: Arc<dyn Memory> = tracking_impl.clone();
        let mut config = Config::default();
        config.memory.auto_save = true;
        let state = test_app_state(config, provider, memory, Vec::new());

        let headers = HeaderMap::new();

        let body1 = Ok(Json(WebhookBody {
            message: "hello one".into(),
            channel: None,
            sender: None,
        }));
        let first = handle_webhook(State(state.clone()), headers.clone(), body1)
            .await
            .into_response();
        assert_eq!(first.status(), StatusCode::OK);

        let body2 = Ok(Json(WebhookBody {
            message: "hello two".into(),
            channel: None,
            sender: None,
        }));
        let second = handle_webhook(State(state), headers, body2)
            .await
            .into_response();
        assert_eq!(second.status(), StatusCode::OK);

        let keys = tracking_impl.keys.lock().clone();
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0], keys[1]);
        assert!(keys[0].starts_with("webhook_msg_"));
        assert!(keys[1].starts_with("webhook_msg_"));
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn webhook_secret_hash_is_deterministic_and_nonempty() {
        let one = hash_webhook_secret("secret-value");
        let two = hash_webhook_secret("secret-value");
        let other = hash_webhook_secret("other-value");

        assert_eq!(one, two);
        assert_ne!(one, other);
        assert_eq!(one.len(), 64);
    }

    #[tokio::test]
    async fn webhook_secret_hash_rejects_missing_header() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let memory: Arc<dyn Memory> = Arc::new(MockMemory);
        let mut state = test_app_state(Config::default(), provider, memory, Vec::new());
        state.webhook_secret_hash = Some(Arc::from(hash_webhook_secret("super-secret")));

        let response = handle_webhook(
            State(state),
            HeaderMap::new(),
            Ok(Json(WebhookBody {
                message: "hello".into(),
                channel: None,
                sender: None,
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn webhook_secret_hash_rejects_invalid_header() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let memory: Arc<dyn Memory> = Arc::new(MockMemory);
        let mut state = test_app_state(Config::default(), provider, memory, Vec::new());
        state.webhook_secret_hash = Some(Arc::from(hash_webhook_secret("super-secret")));

        let mut headers = HeaderMap::new();
        headers.insert("X-Webhook-Secret", HeaderValue::from_static("wrong-secret"));

        let response = handle_webhook(
            State(state),
            headers,
            Ok(Json(WebhookBody {
                message: "hello".into(),
                channel: None,
                sender: None,
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn webhook_secret_hash_accepts_valid_header() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let memory: Arc<dyn Memory> = Arc::new(MockMemory);
        let mut state = test_app_state(Config::default(), provider, memory, Vec::new());
        state.webhook_secret_hash = Some(Arc::from(hash_webhook_secret("super-secret")));

        let mut headers = HeaderMap::new();
        headers.insert("X-Webhook-Secret", HeaderValue::from_static("super-secret"));

        let response = handle_webhook(
            State(state),
            headers,
            Ok(Json(WebhookBody {
                message: "hello".into(),
                channel: None,
                sender: None,
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn webhook_executes_tool_calls_instead_of_returning_raw_payload() {
        let provider: Arc<dyn Provider> = Arc::new(ToolCallingProvider);
        let memory: Arc<dyn Memory> = Arc::new(MockMemory);
        let state = test_app_state(
            Config::default(),
            provider,
            memory,
            vec![Box::new(MockPriceTool)],
        );

        let response = handle_webhook(
            State(state),
            HeaderMap::new(),
            Ok(Json(WebhookBody {
                message: "What is the BTC price now?".into(),
                channel: None,
                sender: None,
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert!(parsed["response"]
            .as_str()
            .unwrap_or_default()
            .contains("BTC is currently around"));
        assert!(!parsed["response"]
            .as_str()
            .unwrap_or_default()
            .contains("mock_price"));
    }

    #[tokio::test]
    async fn ingress_agent_turn_executes_tool_calls_for_whatsapp_channel() {
        let provider: Arc<dyn Provider> = Arc::new(ToolCallingProvider);
        let memory: Arc<dyn Memory> = Arc::new(MockMemory);
        let state = test_app_state(
            Config::default(),
            provider,
            memory,
            vec![Box::new(MockPriceTool)],
        );

        let response = run_ingress_agent_turn(
            &state,
            "What is the BTC price now?",
            "whatsapp",
            &state.model,
        )
        .await
        .unwrap();

        assert!(response.contains("BTC is currently around"));
        assert!(!response.contains("mock_price"));
    }

    #[tokio::test]
    async fn staff_ops_endpoint_persists_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let response = handle_staff_ops_snapshot(
            State(state),
            HeaderMap::new(),
            Ok(Json(StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 16,
                appointments_completed: 12,
                appointments_cancelled: 2,
                appointments_no_show: 1,
                handoffs_open: 3,
                handoffs_resolved: 4,
                satisfaction_score: Some(4.7),
                notes: Some("High orthodontics volume".into()),
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let stored_path = parsed["stored_path"].as_str().unwrap();
        assert!(stored_path.contains("business/staff_ops"));
        assert!(std::path::Path::new(stored_path).exists());
    }

    #[tokio::test]
    async fn analytics_endpoint_requires_pairing_when_enabled() {
        let mut state = test_app_state(
            Config::default(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );
        state.pairing = Arc::new(PairingGuard::new(true, &[]));

        let response = handle_analytics_event(
            State(state),
            HeaderMap::new(),
            Ok(Json(AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: None,
                customer_id: None,
                session_id: None,
                source: Some("google_ads".into()),
                medium: None,
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({}),
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn analytics_endpoint_persists_event() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let response = handle_analytics_event(
            State(state),
            HeaderMap::new(),
            Ok(Json(AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: Some("2026-03-10T12:30:00Z".into()),
                customer_id: Some("customer_42".into()),
                session_id: Some("session_88".into()),
                source: Some("instagram".into()),
                medium: Some("organic".into()),
                campaign: Some("spring-smile".into()),
                value: Some(90.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({"entry_point": "bio_link"}),
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let stored_path = parsed["stored_path"].as_str().unwrap();
        assert!(stored_path.contains("business/analytics"));
        assert!(std::path::Path::new(stored_path).exists());
    }

    #[tokio::test]
    async fn staff_ops_report_endpoint_returns_daily_trends() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-09T08:00:00Z".into()),
                period_end: Some("2026-03-09T20:00:00Z".into()),
                appointments_scheduled: 10,
                appointments_completed: 8,
                appointments_cancelled: 1,
                appointments_no_show: 1,
                handoffs_open: 2,
                handoffs_resolved: 3,
                satisfaction_score: Some(4.5),
                notes: Some("Day one".into()),
            },
        )
        .unwrap();
        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 14,
                appointments_completed: 12,
                appointments_cancelled: 1,
                appointments_no_show: 1,
                handoffs_open: 1,
                handoffs_resolved: 4,
                satisfaction_score: Some(4.8),
                notes: Some("Day two".into()),
            },
        )
        .unwrap();

        let response = handle_staff_ops_report(
            State(state),
            HeaderMap::new(),
            Query(StaffOpsReportQuery { limit: Some(10) }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(
            parsed["report"]["daily_trends"].as_array().unwrap().len(),
            2
        );
        assert_eq!(
            parsed["report"]["latest_vs_previous"]["appointments_completed_delta"],
            4
        );
    }

    #[tokio::test]
    async fn analytics_report_endpoint_applies_date_range_filter() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: Some("2026-03-09T09:00:00Z".into()),
                customer_id: None,
                session_id: None,
                source: Some("google_ads".into()),
                medium: Some("cpc".into()),
                campaign: Some("march".into()),
                value: Some(50.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();
        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "appointment_booked".into(),
                occurred_at: Some("2026-03-11T09:00:00Z".into()),
                customer_id: None,
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("organic".into()),
                campaign: Some("spring".into()),
                value: Some(120.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();

        let response = handle_analytics_report(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsReportQuery {
                limit: Some(10),
                start_at: Some("2026-03-10T00:00:00Z".into()),
                end_at: Some("2026-03-12T00:00:00Z".into()),
                channel: None,
                customer_id: None,
                intent: None,
                priority: None,
                message_id: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["report"]["event_count"], 1);
        assert_eq!(parsed["report"]["funnel"][2]["count"], 1);
        assert_eq!(
            parsed["report"]["date_range"]["start_at"],
            "2026-03-10T00:00:00Z"
        );
    }

    #[tokio::test]
    async fn staff_ops_summary_endpoint_returns_compact_summary() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 16,
                appointments_completed: 12,
                appointments_cancelled: 2,
                appointments_no_show: 1,
                handoffs_open: 3,
                handoffs_resolved: 5,
                satisfaction_score: Some(4.7),
                notes: None,
            },
        )
        .unwrap();

        let response = handle_staff_ops_summary(
            State(state),
            HeaderMap::new(),
            Query(StaffOpsReportQuery { limit: Some(10) }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["summary"]["appointments_completed"], 12);
        assert_eq!(parsed["summary"]["handoffs_resolved"], 5);
    }

    #[tokio::test]
    async fn analytics_summary_endpoint_returns_top_breakdowns() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: Some("2026-03-10T09:00:00Z".into()),
                customer_id: None,
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("organic".into()),
                campaign: Some("spring".into()),
                value: Some(30.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();
        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "purchase_completed".into(),
                occurred_at: Some("2026-03-10T11:00:00Z".into()),
                customer_id: None,
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("organic".into()),
                campaign: Some("spring".into()),
                value: Some(120.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();

        let response = handle_analytics_summary(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsReportQuery {
                limit: Some(10),
                start_at: None,
                end_at: None,
                channel: None,
                customer_id: None,
                intent: None,
                priority: None,
                message_id: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["summary"]["top_sources"][0]["key"], "instagram");
        assert_eq!(parsed["summary"]["lead_to_purchase_rate"], 1.0);
    }

    #[tokio::test]
    async fn inbox_summary_endpoint_returns_expected_json_shape() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T09:00:00Z".into()),
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id":"m1", "intent":"reservation_inquiry", "priority":"high"}),
            },
        )
        .unwrap();
        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_reply_sent".into(),
                occurred_at: Some("2026-03-10T09:00:03Z".into()),
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id":"m1", "template_key":"options_available", "response_ms":3000.0, "sla_target_minutes":3}),
            },
        )
        .unwrap();

        let response = handle_inbox_summary(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsReportQuery {
                limit: Some(50),
                start_at: None,
                end_at: None,
                channel: None,
                customer_id: None,
                intent: None,
                priority: None,
                message_id: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["status"], "ok");
        assert_eq!(parsed["summary"]["message_count"], 1);
        assert_eq!(parsed["summary"]["replied_count"], 1);
        assert!(parsed["summary"]["intent_counts"].is_object());
        assert!(parsed["summary"]["template_counts"].is_object());
    }

    #[tokio::test]
    async fn inbox_summary_endpoint_requires_auth_when_pairing_enabled() {
        let mut state = test_app_state(
            Config::default(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );
        state.pairing = Arc::new(PairingGuard::new(true, &[]));

        let response = handle_inbox_summary(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsReportQuery {
                limit: Some(10),
                start_at: None,
                end_at: None,
                channel: None,
                customer_id: None,
                intent: None,
                priority: None,
                message_id: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn inbox_events_endpoint_returns_inbox_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T09:00:00Z".into()),
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({
                    "message_id": "m1",
                    "intent": "reservation_inquiry",
                    "priority": "high"
                }),
            },
        )
        .unwrap();

        let response = handle_inbox_events(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsReportQuery {
                limit: Some(100),
                start_at: None,
                end_at: None,
                channel: None,
                customer_id: None,
                intent: None,
                priority: None,
                message_id: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["count"], 1);
        assert_eq!(parsed["events"][0]["event_type"], "inbox_message_received");
    }

    #[tokio::test]
    async fn inbox_events_endpoint_applies_channel_filter() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T09:00:00Z".into()),
                customer_id: Some("user_a".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id":"w1", "intent":"reservation_inquiry", "priority":"high"}),
            },
        )
        .unwrap();
        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T09:01:00Z".into()),
                customer_id: Some("user_b".into()),
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id":"i1", "intent":"reservation_inquiry", "priority":"high"}),
            },
        )
        .unwrap();

        let response = handle_inbox_events(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsReportQuery {
                limit: Some(50),
                start_at: None,
                end_at: None,
                channel: Some("whatsapp".into()),
                customer_id: None,
                intent: None,
                priority: None,
                message_id: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["count"], 1);
        assert_eq!(parsed["events"][0]["channel"], "whatsapp");
    }

    #[tokio::test]
    async fn inbox_conversations_endpoint_groups_by_customer_and_channel() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T09:00:00Z".into()),
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id": "m1", "intent":"reservation_inquiry", "priority":"high"}),
            },
        )
        .unwrap();
        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_reply_sent".into(),
                occurred_at: Some("2026-03-10T09:01:00Z".into()),
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id": "m1", "template_key":"options_available"}),
            },
        )
        .unwrap();

        let response = handle_inbox_conversations(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsReportQuery {
                limit: Some(100),
                start_at: None,
                end_at: None,
                channel: None,
                customer_id: None,
                intent: None,
                priority: None,
                message_id: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["count"], 1);
        assert_eq!(parsed["conversations"][0]["channel"], "whatsapp");
        assert_eq!(parsed["conversations"][0]["customer_id"], "zeroclaw_user");
        assert_eq!(parsed["conversations"][0]["unread_count"], 0);
    }

    #[tokio::test]
    async fn inbox_timeline_endpoint_returns_thread_events() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T09:00:00Z".into()),
                customer_id: Some("user_thread".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id":"m1", "intent":"reservation_inquiry", "priority":"high"}),
            },
        )
        .unwrap();
        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_reply_sent".into(),
                occurred_at: Some("2026-03-10T09:02:00Z".into()),
                customer_id: Some("user_thread".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id":"m1", "template_key":"options_available"}),
            },
        )
        .unwrap();

        let response = handle_inbox_timeline(
            State(state),
            HeaderMap::new(),
            Query(InboxTimelineQuery {
                channel: "whatsapp".into(),
                customer_id: "user_thread".into(),
                limit: Some(100),
                start_at: None,
                end_at: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["count"], 2);
        assert_eq!(parsed["timeline"][1]["event_type"], "inbox_reply_sent");
    }

    #[tokio::test]
    async fn bookings_summary_endpoint_counts_confirmed_events() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T09:00:00Z".into()),
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id": "m1"}),
            },
        )
        .unwrap();
        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "booking_confirmed".into(),
                occurred_at: Some("2026-03-10T09:03:00Z".into()),
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: Some(12500.0),
                currency: Some("TRY".into()),
                metadata: serde_json::json!({"check_in":"2026-03-15", "check_out":"2026-03-17"}),
            },
        )
        .unwrap();

        let response = handle_bookings_summary(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsReportQuery {
                limit: Some(500),
                start_at: None,
                end_at: None,
                channel: None,
                customer_id: None,
                intent: None,
                priority: None,
                message_id: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["summary"]["lead_messages"], 1);
        assert_eq!(parsed["summary"]["confirmed_bookings"], 1);
    }

    #[tokio::test]
    async fn inventory_rows_endpoint_reads_csv_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        let business_dir = tmp.path().join("business");
        std::fs::create_dir_all(&business_dir).unwrap();
        std::fs::write(
            business_dir.join("bungalow_inventory.csv"),
            "unit_name,nightly_price,currency\nLake View,4200,TRY\n",
        )
        .unwrap();

        let state = test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let response = handle_inventory_rows(
            State(state),
            HeaderMap::new(),
            Query(InventoryRowsQuery {
                path: Some("business/bungalow_inventory.csv".into()),
                limit: Some(20),
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["inventory"]["row_count"], 1);
        assert_eq!(parsed["inventory"]["rows"][0]["unit_name"], "Lake View");
    }

    #[tokio::test]
    async fn inventory_excel_endpoint_alias_reads_csv_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        let business_dir = tmp.path().join("business");
        std::fs::create_dir_all(&business_dir).unwrap();
        std::fs::write(
            business_dir.join("bungalow_inventory.csv"),
            "unit_name,nightly_price,currency\nLake View,4200,TRY\n",
        )
        .unwrap();

        let state = test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let response = handle_inventory_excel(
            State(state),
            HeaderMap::new(),
            Query(InventoryRowsQuery {
                path: Some("business/bungalow_inventory.csv".into()),
                limit: Some(20),
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["inventory"]["row_count"], 1);
        assert_eq!(parsed["inventory"]["rows"][0]["unit_name"], "Lake View");
    }

    #[tokio::test]
    async fn customers_search_endpoint_returns_reservation_customer() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        let business = config.runtime_business_context();

        crm_upsert_customer_and_reservation(
            &business.workspace_dir,
            ReservationUpsert {
                business_key: business_key(&business),
                phone_e164: "+905555000111".into(),
                name: Some("Baran".into()),
                surname: Some("Demir".into()),
                reserved_at: Utc::now(),
                check_in: Some("2026-05-10".into()),
                check_out: Some("2026-05-12".into()),
                source: Some("whatsapp".into()),
                notes: None,
            },
        )
        .unwrap();

        let state = test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let response = handle_customers_search(
            State(state),
            HeaderMap::new(),
            Query(CustomerSearchQuery {
                q: Some("baran".into()),
                phone: None,
                limit: Some(20),
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["count"], 1);
        assert_eq!(parsed["customers"][0]["phone_e164"], "+905555000111");
    }

    #[tokio::test]
    async fn webhook_guard_rate_limited_returns_safe_reply_and_skips_provider() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();

        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let state = test_app_state(config.clone(), provider, Arc::new(MockMemory), Vec::new());

        for idx in 0..5 {
            append_analytics_event(
                &config.runtime_business_context(),
                AnalyticsEventInput {
                    event_type: "inbox_reply_sent".into(),
                    occurred_at: Some(Utc::now().to_rfc3339()),
                    customer_id: Some("zeroclaw_user".into()),
                    session_id: None,
                    source: Some("whatsapp".into()),
                    medium: Some("inbound".into()),
                    campaign: None,
                    value: None,
                    currency: None,
                    metadata: serde_json::json!({
                        "message_id": format!("old-{idx}"),
                        "template_key": "options_available",
                        "response_ms": 1200.0,
                        "sla_target_minutes": 3
                    }),
                },
            )
            .unwrap();
        }

        let response = handle_webhook(
            State(state),
            HeaderMap::new(),
            Ok(Json(WebhookBody {
                message: "fiyat alabilir miyim".into(),
                channel: Some("whatsapp".into()),
                sender: Some("zeroclaw_user".into()),
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["telemetry"]["guard"], "rate_limited");
        assert!(parsed["response"]
            .as_str()
            .unwrap_or_default()
            .contains("siraya aldik"));
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn webhook_guard_spam_returns_blocked_without_provider_call() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let state = test_app_state(
            Config::default(),
            provider,
            Arc::new(MockMemory),
            Vec::new(),
        );

        let response = handle_webhook(
            State(state),
            HeaderMap::new(),
            Ok(Json(WebhookBody {
                message: "free money http://example.com/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                channel: Some("whatsapp".into()),
                sender: Some("zeroclaw_user".into()),
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["status"], "blocked");
        assert_eq!(parsed["guard"], "spam_detected");
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn instagram_webhook_routes_through_ingress_pipeline() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let sender = format!("ig_user_{}", Uuid::new_v4());
        let mut config = Config::default();
        config.channels_config.instagram = Some(crate::config::InstagramConfig {
            access_token: "tok".into(),
            account_id: "17841400000000000".into(),
            verify_token: "verify-me".into(),
            app_secret: None,
            allowed_users: vec!["*".into()],
        });
        let state = test_app_state(config, provider, Arc::new(MockMemory), Vec::new());

        let body = serde_json::to_vec(&serde_json::json!({
            "message": "Musaitlik var mi? 2 kisi",
            "sender": sender,
        }))
        .unwrap();
        let response = handle_instagram_webhook(State(state), HeaderMap::new(), Bytes::from(body))
            .await
            .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert!(parsed["telemetry"]["priority"].is_string());
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn instagram_webhook_spam_is_blocked_by_guard() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let mut config = Config::default();
        config.channels_config.instagram = Some(crate::config::InstagramConfig {
            access_token: "tok".into(),
            account_id: "17841400000000000".into(),
            verify_token: "verify-me".into(),
            app_secret: None,
            allowed_users: vec!["*".into()],
        });
        let state = test_app_state(config, provider, Arc::new(MockMemory), Vec::new());

        let body = serde_json::to_vec(&serde_json::json!({
            "message": "free money http://example.com/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "sender": "ig_spam_1",
        }))
        .unwrap();
        let response = handle_instagram_webhook(State(state), HeaderMap::new(), Bytes::from(body))
            .await
            .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["status"], "blocked");
        assert_eq!(parsed["guard"], "spam_detected");
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn instagram_meta_payload_acknowledges_and_calls_provider() {
        let provider_impl = Arc::new(MockProvider::default());
        let provider: Arc<dyn Provider> = provider_impl.clone();
        let mut config = Config::default();
        config.channels_config.instagram = Some(crate::config::InstagramConfig {
            access_token: "tok".into(),
            account_id: "17841400000000000".into(),
            verify_token: "verify-me".into(),
            app_secret: None,
            allowed_users: vec!["*".into()],
        });
        let state = test_app_state(config, provider, Arc::new(MockMemory), Vec::new());

        let body = serde_json::to_vec(&serde_json::json!({
            "entry": [{
                "messaging": [{
                    "sender": {"id": "ig_user_meta"},
                    "timestamp": 1_700_000_000_u64,
                    "message": {"mid": "mid.meta.1", "text": "Musaitlik var mi?"}
                }]
            }]
        }))
        .unwrap();
        let response = handle_instagram_webhook(State(state), HeaderMap::new(), Bytes::from(body))
            .await
            .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["status"], "ok");
        assert_eq!(provider_impl.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn instagram_verify_accepts_matching_token() {
        let mut config = Config::default();
        config.channels_config.instagram = Some(crate::config::InstagramConfig {
            access_token: "tok".into(),
            account_id: "17841400000000000".into(),
            verify_token: "verify-me".into(),
            app_secret: None,
            allowed_users: vec!["*".into()],
        });
        let state = test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let response = handle_instagram_verify(
            State(state),
            Query(InstagramVerifyQuery {
                mode: Some("subscribe".into()),
                verify_token: Some("verify-me".into()),
                challenge: Some("challenge-123".into()),
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body.as_ref(), b"challenge-123");
    }

    #[tokio::test]
    async fn dashboard_endpoint_returns_html_shell() {
        let response = handle_dashboard().await.into_response();
        assert_eq!(response.status(), StatusCode::OK);

        let body = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("ZeroClaw Bungalov Operasyon Paneli"));
        assert!(text.contains("/ops/inbox/summary"));
    }

    #[tokio::test]
    async fn dashboard_inventory_endpoint_returns_html_shell() {
        let response = handle_dashboard_inventory().await.into_response();
        assert_eq!(response.status(), StatusCode::OK);

        let body = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("Excel Envanter Gorunumu"));
        assert!(text.contains("/ops/inventory/excel"));
    }

    #[tokio::test]
    async fn staff_ops_csv_export_returns_csv_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 16,
                appointments_completed: 12,
                appointments_cancelled: 2,
                appointments_no_show: 1,
                handoffs_open: 3,
                handoffs_resolved: 5,
                satisfaction_score: Some(4.7),
                notes: Some("Front desk overflow".into()),
            },
        )
        .unwrap();

        let response = handle_staff_ops_csv_export(
            State(state),
            HeaderMap::new(),
            Query(StaffOpsExportQuery {
                limit: Some(10),
                expires: None,
                sig: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/csv; charset=utf-8"
        );
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let csv = String::from_utf8(payload.to_vec()).unwrap();
        assert!(csv.contains("snapshot_id,recorded_at"));
        assert!(csv.contains("Front desk overflow"));
    }

    #[tokio::test]
    async fn analytics_csv_export_applies_filters() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: Some("2026-03-09T09:00:00Z".into()),
                customer_id: None,
                session_id: None,
                source: Some("google_ads".into()),
                medium: Some("cpc".into()),
                campaign: Some("march".into()),
                value: Some(50.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({"step": 1}),
            },
        )
        .unwrap();
        append_analytics_event(
            &config.runtime_business_context(),
            AnalyticsEventInput {
                event_type: "purchase_completed".into(),
                occurred_at: Some("2026-03-11T09:00:00Z".into()),
                customer_id: None,
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("organic".into()),
                campaign: Some("spring".into()),
                value: Some(120.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({"step": 5}),
            },
        )
        .unwrap();

        let response = handle_analytics_csv_export(
            State(state),
            HeaderMap::new(),
            Query(AnalyticsExportQuery {
                limit: Some(10),
                start_at: Some("2026-03-10T00:00:00Z".into()),
                end_at: Some("2026-03-12T00:00:00Z".into()),
                expires: None,
                sig: None,
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/csv; charset=utf-8"
        );
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let csv = String::from_utf8(payload.to_vec()).unwrap();
        assert!(csv.contains("event_id,recorded_at,occurred_at"));
        assert!(csv.contains("purchase_completed"));
        assert!(!csv.contains("lead_created"));
    }

    #[tokio::test]
    async fn signed_staff_ops_csv_export_works_without_bearer() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let mut state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );
        state.pairing = Arc::new(PairingGuard::new(true, &[]));

        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 16,
                appointments_completed: 12,
                appointments_cancelled: 2,
                appointments_no_show: 1,
                handoffs_open: 3,
                handoffs_resolved: 5,
                satisfaction_score: Some(4.7),
                notes: Some("Front desk overflow".into()),
            },
        )
        .unwrap();

        let expires = Utc::now().timestamp() + 300;
        let sig = sign_export_payload(
            state.download_signing_key.as_ref(),
            "/ops/staff-ops/export.csv",
            10,
            &SignedExportKind::Csv {
                start_at: None,
                end_at: None,
            },
            expires,
        );
        let response = handle_staff_ops_csv_export(
            State(state),
            HeaderMap::new(),
            Query(StaffOpsExportQuery {
                limit: Some(10),
                expires: Some(expires),
                sig: Some(sig),
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn signed_export_rejects_expired_signature() {
        let mut state = test_app_state(
            Config::default(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );
        state.pairing = Arc::new(PairingGuard::new(true, &[]));

        let expires = Utc::now().timestamp() - 60;
        let sig = sign_export_payload(
            state.download_signing_key.as_ref(),
            "/ops/staff-ops/export.csv",
            10,
            &SignedExportKind::Csv {
                start_at: None,
                end_at: None,
            },
            expires,
        );
        let response = handle_staff_ops_csv_export(
            State(state),
            HeaderMap::new(),
            Query(StaffOpsExportQuery {
                limit: Some(10),
                expires: Some(expires),
                sig: Some(sig),
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn sign_export_link_returns_signed_path() {
        let mut state = test_app_state(
            Config::default(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );
        state.pairing = Arc::new(PairingGuard::new(true, &["ops-token".to_string()]));

        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str("Bearer ops-token").unwrap(),
        );

        let response = handle_sign_export_link(
            State(state),
            headers,
            Ok(Json(ExportSignRequest {
                export: "analytics_csv".into(),
                limit: Some(25),
                start_at: Some("2026-03-10T00:00:00Z".into()),
                end_at: Some("2026-03-12T00:00:00Z".into()),
                schedule_id: None,
                run_id: None,
                ttl_secs: Some(180),
            })),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let signed_path = parsed["signed_path"].as_str().unwrap();
        assert!(signed_path.starts_with("/admin/analytics/export.csv?"));
        assert!(signed_path.contains("sig="));
    }

    #[tokio::test]
    async fn sign_export_link_for_schedule_run_returns_signed_path() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let mut state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );
        state.pairing = Arc::new(PairingGuard::new(true, &["ops-token".to_string()]));

        let mut auth_headers = HeaderMap::new();
        auth_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str("Bearer ops-token").unwrap(),
        );

        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 10,
                appointments_completed: 8,
                appointments_cancelled: 1,
                appointments_no_show: 1,
                handoffs_open: 2,
                handoffs_resolved: 3,
                satisfaction_score: Some(4.6),
                notes: Some("Run signing test".into()),
            },
        )
        .unwrap();

        let create_response = handle_create_export_schedule(
            State(state.clone()),
            auth_headers.clone(),
            Ok(Json(ExportScheduleInput {
                name: Some("run signer".into()),
                kind: crate::business::contracts::ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(30),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            })),
        )
        .await
        .into_response();
        let create_payload = create_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let create_json: serde_json::Value = serde_json::from_slice(&create_payload).unwrap();
        let schedule_id = create_json["schedule"]["id"].as_str().unwrap().to_string();

        let run_response = handle_run_export_schedule_now(
            State(state.clone()),
            auth_headers.clone(),
            Path(schedule_id.clone()),
        )
        .await
        .into_response();
        let run_payload = run_response.into_body().collect().await.unwrap().to_bytes();
        let run_json: serde_json::Value = serde_json::from_slice(&run_payload).unwrap();
        let run_id = run_json["run"]["run_id"].as_str().unwrap().to_string();

        let sign_response = handle_sign_export_link(
            State(state),
            auth_headers,
            Ok(Json(ExportSignRequest {
                export: "schedule_run_csv".into(),
                limit: None,
                start_at: None,
                end_at: None,
                schedule_id: Some(schedule_id.clone()),
                run_id: Some(run_id.clone()),
                ttl_secs: Some(180),
            })),
        )
        .await
        .into_response();

        assert_eq!(sign_response.status(), StatusCode::OK);
        let payload = sign_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let signed_path = parsed["signed_path"].as_str().unwrap();
        assert!(signed_path.contains("/exports/schedules/"));
        assert!(signed_path.contains("/download.csv?"));
        assert!(signed_path.contains("sig="));
    }

    #[tokio::test]
    async fn signed_run_artifact_download_works_without_bearer() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let mut state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );
        state.pairing = Arc::new(PairingGuard::new(true, &["ops-token".to_string()]));

        let mut auth_headers = HeaderMap::new();
        auth_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str("Bearer ops-token").unwrap(),
        );

        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 10,
                appointments_completed: 8,
                appointments_cancelled: 1,
                appointments_no_show: 1,
                handoffs_open: 2,
                handoffs_resolved: 3,
                satisfaction_score: Some(4.6),
                notes: Some("Artifact download test".into()),
            },
        )
        .unwrap();

        let create_response = handle_create_export_schedule(
            State(state.clone()),
            auth_headers.clone(),
            Ok(Json(ExportScheduleInput {
                name: Some("artifact downloader".into()),
                kind: crate::business::contracts::ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(30),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            })),
        )
        .await
        .into_response();
        let create_payload = create_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let create_json: serde_json::Value = serde_json::from_slice(&create_payload).unwrap();
        let schedule_id = create_json["schedule"]["id"].as_str().unwrap().to_string();

        let run_response = handle_run_export_schedule_now(
            State(state.clone()),
            auth_headers,
            Path(schedule_id.clone()),
        )
        .await
        .into_response();
        let run_payload = run_response.into_body().collect().await.unwrap().to_bytes();
        let run_json: serde_json::Value = serde_json::from_slice(&run_payload).unwrap();
        let run_id = run_json["run"]["run_id"].as_str().unwrap().to_string();

        let expires = Utc::now().timestamp() + 300;
        let path = format!(
            "/exports/schedules/{}/runs/{}/download.csv",
            schedule_id, run_id
        );
        let sig = sign_export_payload(
            state.download_signing_key.as_ref(),
            &path,
            0,
            &SignedExportKind::ScheduleRun { run_id: &run_id },
            expires,
        );

        let response = handle_download_export_run_artifact(
            State(state),
            HeaderMap::new(),
            Path((schedule_id, run_id)),
            Query(RunArtifactExportQuery {
                expires: Some(expires),
                sig: Some(sig),
            }),
        )
        .await
        .into_response();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/csv; charset=utf-8"
        );
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let csv = String::from_utf8(payload.to_vec()).unwrap();
        assert!(csv.contains("snapshot_id,recorded_at"));
    }

    #[tokio::test]
    async fn export_schedule_endpoints_create_and_run() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 12,
                appointments_completed: 9,
                appointments_cancelled: 2,
                appointments_no_show: 1,
                handoffs_open: 2,
                handoffs_resolved: 4,
                satisfaction_score: Some(4.7),
                notes: Some("Ops snapshot".into()),
            },
        )
        .unwrap();

        let create_response = handle_create_export_schedule(
            State(state.clone()),
            HeaderMap::new(),
            Ok(Json(ExportScheduleInput {
                name: Some("daily staff ops export".into()),
                kind: crate::business::contracts::ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(30),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            })),
        )
        .await
        .into_response();
        assert_eq!(create_response.status(), StatusCode::OK);
        let create_payload = create_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let create_json: serde_json::Value = serde_json::from_slice(&create_payload).unwrap();
        let schedule_id = create_json["schedule"]["id"].as_str().unwrap().to_string();

        let run_response = handle_run_export_schedule_now(
            State(state.clone()),
            HeaderMap::new(),
            Path(schedule_id.clone()),
        )
        .await
        .into_response();
        assert_eq!(run_response.status(), StatusCode::OK);
        let run_payload = run_response.into_body().collect().await.unwrap().to_bytes();
        let run_json: serde_json::Value = serde_json::from_slice(&run_payload).unwrap();
        let output_path = run_json["run"]["output_path"].as_str().unwrap();
        assert!(std::path::Path::new(output_path).exists());

        let runs_response = handle_list_export_schedule_runs(
            State(state),
            HeaderMap::new(),
            Path(schedule_id),
            Query(ExportRunsQuery {
                limit: Some(10),
                window_hours: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(runs_response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn export_schedule_update_and_delete_endpoints_work() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let create_response = handle_create_export_schedule(
            State(state.clone()),
            HeaderMap::new(),
            Ok(Json(ExportScheduleInput {
                name: Some("daily analytics".into()),
                kind: crate::business::contracts::ExportKind::AnalyticsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(100),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            })),
        )
        .await
        .into_response();
        assert_eq!(create_response.status(), StatusCode::OK);
        let create_payload = create_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let create_json: serde_json::Value = serde_json::from_slice(&create_payload).unwrap();
        let schedule_id = create_json["schedule"]["id"].as_str().unwrap().to_string();

        let update_response = handle_update_export_schedule(
            State(state.clone()),
            HeaderMap::new(),
            Path(schedule_id.clone()),
            Ok(Json(ExportSchedulePatch {
                name: Some("daily analytics v2".into()),
                expression: Some("0 10 * * *".into()),
                enabled: Some(false),
                limit: Some(250),
                start_at: Some("2026-03-10T00:00:00Z".into()),
                end_at: Some("2026-03-12T00:00:00Z".into()),
                keep_last_n: Some(8),
            })),
        )
        .await
        .into_response();
        assert_eq!(update_response.status(), StatusCode::OK);
        let update_payload = update_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let update_json: serde_json::Value = serde_json::from_slice(&update_payload).unwrap();
        assert_eq!(update_json["schedule"]["name"], "daily analytics v2");
        assert_eq!(update_json["schedule"]["enabled"], false);
        assert_eq!(update_json["schedule"]["expression"], "0 0 10 * * *");
        assert_eq!(update_json["schedule"]["keep_last_n"], 8);

        let delete_response = handle_delete_export_schedule(
            State(state.clone()),
            HeaderMap::new(),
            Path(schedule_id.clone()),
        )
        .await
        .into_response();
        assert_eq!(delete_response.status(), StatusCode::OK);

        let runs_response = handle_list_export_schedule_runs(
            State(state),
            HeaderMap::new(),
            Path(schedule_id),
            Query(ExportRunsQuery {
                limit: Some(10),
                window_hours: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(runs_response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn export_telemetry_summary_reports_failed_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let create_response = handle_create_export_schedule(
            State(state.clone()),
            HeaderMap::new(),
            Ok(Json(ExportScheduleInput {
                name: Some("bad analytics".into()),
                kind: crate::business::contracts::ExportKind::AnalyticsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(20),
                start_at: Some("invalid-date".into()),
                end_at: None,
                keep_last_n: Some(5),
            })),
        )
        .await
        .into_response();
        assert_eq!(create_response.status(), StatusCode::OK);
        let create_payload = create_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let create_json: serde_json::Value = serde_json::from_slice(&create_payload).unwrap();
        let schedule_id = create_json["schedule"]["id"].as_str().unwrap().to_string();

        let run_response = handle_run_export_schedule_now(
            State(state.clone()),
            HeaderMap::new(),
            Path(schedule_id),
        )
        .await
        .into_response();
        assert_eq!(run_response.status(), StatusCode::OK);

        let telemetry_response = handle_export_telemetry_summary(
            State(state),
            HeaderMap::new(),
            Query(ExportRunsQuery {
                limit: Some(50),
                window_hours: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(telemetry_response.status(), StatusCode::OK);
        let payload = telemetry_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(parsed["summary"]["error_runs"], 1);
        assert_eq!(parsed["summary"]["ok_runs"], 0);
    }

    #[tokio::test]
    async fn export_audit_log_records_actor_and_actions() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config,
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        let mut headers = HeaderMap::new();
        headers.insert("X-Export-Actor", HeaderValue::from_static("ops_console"));

        let create_response = handle_create_export_schedule(
            State(state.clone()),
            headers.clone(),
            Ok(Json(ExportScheduleInput {
                name: Some("audited export".into()),
                kind: crate::business::contracts::ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: None,
                end_at: None,
                keep_last_n: Some(3),
            })),
        )
        .await
        .into_response();
        let create_payload = create_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let create_json: serde_json::Value = serde_json::from_slice(&create_payload).unwrap();
        let schedule_id = create_json["schedule"]["id"].as_str().unwrap().to_string();

        let _ = handle_run_export_schedule_now(
            State(state.clone()),
            headers.clone(),
            Path(schedule_id),
        )
        .await
        .into_response();

        let audit_response = handle_export_audit_log(
            State(state),
            HeaderMap::new(),
            Query(ExportRunsQuery {
                limit: Some(20),
                window_hours: None,
            }),
        )
        .await
        .into_response();
        assert_eq!(audit_response.status(), StatusCode::OK);
        let payload = audit_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let events = parsed["events"].as_array().unwrap();
        assert!(events.iter().any(|event| event["actor"] == "ops_console"));
        assert!(events.iter().any(|event| event["action"] == "created"));
        assert!(events
            .iter()
            .any(|event| event["action"] == "run_triggered"));
    }

    #[tokio::test]
    async fn export_dashboard_returns_summary_cards() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        config.business.name = Some("ZeroClaw Clinic".into());

        let state = test_app_state(
            config.clone(),
            Arc::new(MockProvider::default()),
            Arc::new(MockMemory),
            Vec::new(),
        );

        record_staff_ops_snapshot(
            &config.runtime_business_context(),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 10,
                appointments_completed: 8,
                appointments_cancelled: 1,
                appointments_no_show: 1,
                handoffs_open: 2,
                handoffs_resolved: 3,
                satisfaction_score: Some(4.6),
                notes: Some("Dashboard endpoint".into()),
            },
        )
        .unwrap();

        let create_ok = handle_create_export_schedule(
            State(state.clone()),
            HeaderMap::new(),
            Ok(Json(ExportScheduleInput {
                name: Some("ok schedule".into()),
                kind: crate::business::contracts::ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            })),
        )
        .await
        .into_response();
        let ok_payload = create_ok.into_body().collect().await.unwrap().to_bytes();
        let ok_json: serde_json::Value = serde_json::from_slice(&ok_payload).unwrap();
        let ok_schedule_id = ok_json["schedule"]["id"].as_str().unwrap().to_string();

        let create_bad = handle_create_export_schedule(
            State(state.clone()),
            HeaderMap::new(),
            Ok(Json(ExportScheduleInput {
                name: Some("bad schedule".into()),
                kind: crate::business::contracts::ExportKind::AnalyticsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: Some("bad-date".into()),
                end_at: None,
                keep_last_n: Some(5),
            })),
        )
        .await
        .into_response();
        let bad_payload = create_bad.into_body().collect().await.unwrap().to_bytes();
        let bad_json: serde_json::Value = serde_json::from_slice(&bad_payload).unwrap();
        let bad_schedule_id = bad_json["schedule"]["id"].as_str().unwrap().to_string();

        let _ = handle_run_export_schedule_now(
            State(state.clone()),
            HeaderMap::new(),
            Path(ok_schedule_id),
        )
        .await
        .into_response();
        let _ = handle_run_export_schedule_now(
            State(state.clone()),
            HeaderMap::new(),
            Path(bad_schedule_id),
        )
        .await
        .into_response();

        let response = handle_export_dashboard(
            State(state),
            HeaderMap::new(),
            Query(ExportRunsQuery {
                limit: Some(100),
                window_hours: Some(24),
            }),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert!(parsed["summary"]["total_schedules"].as_u64().unwrap() >= 2);
        assert!(parsed["summary"]["total_runs"].as_u64().unwrap() >= 2);
        assert!(!parsed["summary"]["top_failing_schedules"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    // ══════════════════════════════════════════════════════════
    // WhatsApp Signature Verification Tests (CWE-345 Prevention)
    // ══════════════════════════════════════════════════════════

    fn compute_whatsapp_signature_hex(secret: &str, body: &[u8]) -> String {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;

        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        hex::encode(mac.finalize().into_bytes())
    }

    fn compute_whatsapp_signature_header(secret: &str, body: &[u8]) -> String {
        format!("sha256={}", compute_whatsapp_signature_hex(secret, body))
    }

    #[test]
    fn whatsapp_signature_valid() {
        // Test with known values
        let app_secret = "test_secret_key_12345";
        let body = b"test body content";

        let signature_header = compute_whatsapp_signature_header(app_secret, body);

        assert!(verify_whatsapp_signature(
            app_secret,
            body,
            &signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_invalid_wrong_secret() {
        let app_secret = "correct_secret_key_abc";
        let wrong_secret = "wrong_secret_key_xyz";
        let body = b"test body content";

        let signature_header = compute_whatsapp_signature_header(wrong_secret, body);

        assert!(!verify_whatsapp_signature(
            app_secret,
            body,
            &signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_invalid_wrong_body() {
        let app_secret = "test_secret_key_12345";
        let original_body = b"original body";
        let tampered_body = b"tampered body";

        let signature_header = compute_whatsapp_signature_header(app_secret, original_body);

        // Verify with tampered body should fail
        assert!(!verify_whatsapp_signature(
            app_secret,
            tampered_body,
            &signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_missing_prefix() {
        let app_secret = "test_secret_key_12345";
        let body = b"test body";

        // Signature without "sha256=" prefix
        let signature_header = "abc123def456";

        assert!(!verify_whatsapp_signature(
            app_secret,
            body,
            signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_empty_header() {
        let app_secret = "test_secret_key_12345";
        let body = b"test body";

        assert!(!verify_whatsapp_signature(app_secret, body, ""));
    }

    #[test]
    fn whatsapp_signature_invalid_hex() {
        let app_secret = "test_secret_key_12345";
        let body = b"test body";

        // Invalid hex characters
        let signature_header = "sha256=not_valid_hex_zzz";

        assert!(!verify_whatsapp_signature(
            app_secret,
            body,
            signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_empty_body() {
        let app_secret = "test_secret_key_12345";
        let body = b"";

        let signature_header = compute_whatsapp_signature_header(app_secret, body);

        assert!(verify_whatsapp_signature(
            app_secret,
            body,
            &signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_unicode_body() {
        let app_secret = "test_secret_key_12345";
        let body = "Hello 🦀 World".as_bytes();

        let signature_header = compute_whatsapp_signature_header(app_secret, body);

        assert!(verify_whatsapp_signature(
            app_secret,
            body,
            &signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_json_payload() {
        let app_secret = "test_app_secret_key_xyz";
        let body = br#"{"entry":[{"changes":[{"value":{"messages":[{"from":"1234567890","text":{"body":"Hello"}}]}}]}]}"#;

        let signature_header = compute_whatsapp_signature_header(app_secret, body);

        assert!(verify_whatsapp_signature(
            app_secret,
            body,
            &signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_case_sensitive_prefix() {
        let app_secret = "test_secret_key_12345";
        let body = b"test body";

        let hex_sig = compute_whatsapp_signature_hex(app_secret, body);

        // Wrong case prefix should fail
        let wrong_prefix = format!("SHA256={hex_sig}");
        assert!(!verify_whatsapp_signature(app_secret, body, &wrong_prefix));

        // Correct prefix should pass
        let correct_prefix = format!("sha256={hex_sig}");
        assert!(verify_whatsapp_signature(app_secret, body, &correct_prefix));
    }

    #[test]
    fn whatsapp_signature_truncated_hex() {
        let app_secret = "test_secret_key_12345";
        let body = b"test body";

        let hex_sig = compute_whatsapp_signature_hex(app_secret, body);
        let truncated = &hex_sig[..32]; // Only half the signature
        let signature_header = format!("sha256={truncated}");

        assert!(!verify_whatsapp_signature(
            app_secret,
            body,
            &signature_header
        ));
    }

    #[test]
    fn whatsapp_signature_extra_bytes() {
        let app_secret = "test_secret_key_12345";
        let body = b"test body";

        let hex_sig = compute_whatsapp_signature_hex(app_secret, body);
        let extended = format!("{hex_sig}deadbeef");
        let signature_header = format!("sha256={extended}");

        assert!(!verify_whatsapp_signature(
            app_secret,
            body,
            &signature_header
        ));
    }
}
