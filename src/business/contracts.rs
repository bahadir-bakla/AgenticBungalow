use crate::config::BusinessRuntimeContext;
use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BusinessRecordIdentity {
    pub id: Option<String>,
    pub slug: Option<String>,
    pub name: Option<String>,
}

impl From<&BusinessRuntimeContext> for BusinessRecordIdentity {
    fn from(value: &BusinessRuntimeContext) -> Self {
        Self {
            id: value.id.clone(),
            slug: value.slug.clone(),
            name: value.name.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct StaffOpsSnapshotInput {
    pub period_start: Option<String>,
    pub period_end: Option<String>,
    pub appointments_scheduled: u32,
    pub appointments_completed: u32,
    pub appointments_cancelled: u32,
    pub appointments_no_show: u32,
    pub handoffs_open: u32,
    pub handoffs_resolved: u32,
    pub satisfaction_score: Option<f64>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffOpsSnapshot {
    pub snapshot_id: String,
    pub recorded_at: DateTime<Utc>,
    pub business: BusinessRecordIdentity,
    pub period_start: Option<DateTime<Utc>>,
    pub period_end: Option<DateTime<Utc>>,
    pub appointments_scheduled: u32,
    pub appointments_completed: u32,
    pub appointments_cancelled: u32,
    pub appointments_no_show: u32,
    pub handoffs_open: u32,
    pub handoffs_resolved: u32,
    pub satisfaction_score: Option<f64>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AnalyticsEventInput {
    pub event_type: String,
    pub occurred_at: Option<String>,
    pub customer_id: Option<String>,
    pub session_id: Option<String>,
    pub source: Option<String>,
    pub medium: Option<String>,
    pub campaign: Option<String>,
    pub value: Option<f64>,
    pub currency: Option<String>,
    #[serde(default)]
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsEvent {
    pub event_id: String,
    pub recorded_at: DateTime<Utc>,
    pub occurred_at: DateTime<Utc>,
    pub business: BusinessRecordIdentity,
    pub event_type: String,
    pub customer_id: Option<String>,
    pub session_id: Option<String>,
    pub source: Option<String>,
    pub medium: Option<String>,
    pub campaign: Option<String>,
    pub value: Option<f64>,
    pub currency: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StaffOpsReport {
    pub snapshot_count: usize,
    pub appointments_scheduled: u32,
    pub appointments_completed: u32,
    pub appointments_cancelled: u32,
    pub appointments_no_show: u32,
    pub handoffs_open: u32,
    pub handoffs_resolved: u32,
    pub completion_rate: f64,
    pub cancellation_rate: f64,
    pub no_show_rate: f64,
    pub average_satisfaction_score: Option<f64>,
    pub latest_period_end: Option<DateTime<Utc>>,
    pub recent_notes: Vec<String>,
    pub daily_trends: Vec<StaffOpsDailyTrend>,
    pub latest_vs_previous: Option<StaffOpsSnapshotComparison>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StaffOpsDailyTrend {
    pub day: NaiveDate,
    pub snapshot_count: usize,
    pub appointments_scheduled: u32,
    pub appointments_completed: u32,
    pub appointments_cancelled: u32,
    pub appointments_no_show: u32,
    pub handoffs_open: u32,
    pub handoffs_resolved: u32,
    pub average_satisfaction_score: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StaffOpsSnapshotComparison {
    pub current_period_end: Option<DateTime<Utc>>,
    pub previous_period_end: Option<DateTime<Utc>>,
    pub appointments_scheduled_delta: i64,
    pub appointments_completed_delta: i64,
    pub appointments_cancelled_delta: i64,
    pub appointments_no_show_delta: i64,
    pub handoffs_open_delta: i64,
    pub handoffs_resolved_delta: i64,
    pub satisfaction_score_delta: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnalyticsReport {
    pub event_count: usize,
    pub total_value: f64,
    pub latest_occurred_at: Option<DateTime<Utc>>,
    pub event_types: BTreeMap<String, u32>,
    pub sources: BTreeMap<String, u32>,
    pub campaigns: BTreeMap<String, u32>,
    pub date_range: AnalyticsDateRange,
    pub funnel: Vec<AnalyticsFunnelStage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnalyticsDateRange {
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnalyticsFunnelStage {
    pub event_type: String,
    pub count: u32,
    pub conversion_rate_from_previous: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StaffOpsDashboardSummary {
    pub snapshot_count: usize,
    pub appointments_scheduled: u32,
    pub appointments_completed: u32,
    pub completion_rate: f64,
    pub cancellation_rate: f64,
    pub no_show_rate: f64,
    pub handoffs_open: u32,
    pub handoffs_resolved: u32,
    pub average_satisfaction_score: Option<f64>,
    pub latest_period_end: Option<DateTime<Utc>>,
    pub latest_vs_previous: Option<StaffOpsSnapshotComparison>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AnalyticsDashboardSummary {
    pub event_count: usize,
    pub total_value: f64,
    pub latest_occurred_at: Option<DateTime<Utc>>,
    pub date_range: AnalyticsDateRange,
    pub lead_to_purchase_rate: Option<f64>,
    pub top_sources: Vec<CountBreakdown>,
    pub top_campaigns: Vec<CountBreakdown>,
    pub top_event_types: Vec<CountBreakdown>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InboxDashboardSummary {
    pub message_count: usize,
    pub replied_count: usize,
    pub error_count: usize,
    pub unanswered_count: usize,
    pub high_priority_count: usize,
    pub intent_counts: BTreeMap<String, u32>,
    pub template_counts: BTreeMap<String, u32>,
    pub average_response_ms: Option<f64>,
    pub sla_within_target_rate: Option<f64>,
    pub latest_occurred_at: Option<DateTime<Utc>>,
    pub date_range: AnalyticsDateRange,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CountBreakdown {
    pub key: String,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExportKind {
    StaffOpsCsv,
    AnalyticsCsv,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExportScheduleInput {
    pub name: Option<String>,
    pub kind: ExportKind,
    pub expression: String,
    pub limit: Option<usize>,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    pub keep_last_n: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ExportSchedulePatch {
    pub name: Option<String>,
    pub expression: Option<String>,
    pub enabled: Option<bool>,
    pub limit: Option<usize>,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    pub keep_last_n: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportSchedule {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub business: BusinessRecordIdentity,
    pub name: Option<String>,
    pub kind: ExportKind,
    pub expression: String,
    pub enabled: bool,
    pub last_run: Option<DateTime<Utc>>,
    pub next_run: DateTime<Utc>,
    pub limit: usize,
    pub keep_last_n: usize,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportScheduleRun {
    pub run_id: String,
    pub schedule_id: String,
    pub executed_at: DateTime<Utc>,
    pub kind: ExportKind,
    #[serde(default = "default_export_run_status")]
    pub status: ExportRunStatus,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    pub output_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExportRunStatus {
    Ok,
    Error,
}

fn default_export_run_status() -> ExportRunStatus {
    ExportRunStatus::Ok
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportTelemetrySummary {
    pub total_runs: usize,
    pub ok_runs: usize,
    pub error_runs: usize,
    pub success_rate: f64,
    pub latest_run_at: Option<DateTime<Utc>>,
    pub latest_error: Option<ExportRunFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportRunFailure {
    pub run_id: String,
    pub schedule_id: String,
    pub executed_at: DateTime<Utc>,
    pub error_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExportAuditAction {
    Created,
    Updated,
    Deleted,
    RunTriggered,
    RunCompleted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportAuditEvent {
    pub event_id: String,
    pub occurred_at: DateTime<Utc>,
    pub actor: String,
    pub action: ExportAuditAction,
    pub schedule_id: Option<String>,
    pub run_id: Option<String>,
    pub details: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportDashboardSummary {
    pub total_schedules: usize,
    pub enabled_schedules: usize,
    pub disabled_schedules: usize,
    pub due_schedules: usize,
    pub total_runs: usize,
    pub ok_runs: usize,
    pub error_runs: usize,
    pub success_rate: f64,
    pub average_duration_ms: Option<f64>,
    pub latest_run_at: Option<DateTime<Utc>>,
    pub top_failing_schedules: Vec<ExportFailureCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportFailureCard {
    pub schedule_id: String,
    pub failure_count: usize,
    pub latest_error_at: DateTime<Utc>,
    pub latest_error_message: String,
}

pub fn find_export_run(
    workspace_dir: &Path,
    schedule_id: &str,
    run_id: &str,
) -> Result<ExportScheduleRun> {
    let path = export_runs_dir(workspace_dir).join(format!("{}_{}.json", schedule_id, run_id));
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("Failed to read export run '{}': {}", run_id, path.display()))?;
    serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse export run: {}", path.display()))
}

pub fn record_export_audit_event(
    workspace_dir: &Path,
    actor: impl Into<String>,
    action: ExportAuditAction,
    schedule_id: Option<String>,
    run_id: Option<String>,
    details: Value,
) -> Result<ExportAuditEvent> {
    let event = ExportAuditEvent {
        event_id: Uuid::new_v4().to_string(),
        occurred_at: Utc::now(),
        actor: actor.into(),
        action,
        schedule_id,
        run_id,
        details,
    };
    let dir = export_audit_dir(workspace_dir);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Failed to create export audit directory: {}", dir.display()))?;
    let path = dir.join(format!(
        "{}_{}.json",
        event.occurred_at.format("%Y%m%dT%H%M%SZ"),
        event.event_id
    ));
    std::fs::write(&path, serde_json::to_vec_pretty(&event)?)
        .with_context(|| format!("Failed to persist export audit event: {}", path.display()))?;
    Ok(event)
}

pub fn list_export_audit_events(
    workspace_dir: &Path,
    limit: usize,
) -> Result<Vec<ExportAuditEvent>> {
    load_records(&export_audit_dir(workspace_dir), Some(limit.max(1)))
}

#[derive(Debug, Clone)]
pub struct StaffOpsReportOptions {
    pub limit: usize,
}

impl Default for StaffOpsReportOptions {
    fn default() -> Self {
        Self { limit: 30 }
    }
}

#[derive(Debug, Clone)]
pub struct AnalyticsReportOptions {
    pub limit: usize,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
}

impl Default for AnalyticsReportOptions {
    fn default() -> Self {
        Self {
            limit: 100,
            start_at: None,
            end_at: None,
        }
    }
}

fn parse_optional_datetime(
    value: Option<String>,
    field_name: &str,
) -> Result<Option<DateTime<Utc>>> {
    value
        .map(|raw| {
            chrono::DateTime::parse_from_rfc3339(raw.trim())
                .with_context(|| format!("Invalid RFC3339 timestamp for `{field_name}`"))
                .map(|dt| dt.with_timezone(&Utc))
        })
        .transpose()
}

fn normalize_optional_string(value: Option<String>) -> Option<String> {
    value
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
}

fn persist_business_record<T: Serialize>(
    workspace_dir: &Path,
    subdir: &str,
    file_prefix: &str,
    file_id: &str,
    recorded_at: DateTime<Utc>,
    record: &T,
) -> Result<PathBuf> {
    let output_dir = workspace_dir.join("business").join(subdir);
    std::fs::create_dir_all(&output_dir).with_context(|| {
        format!(
            "Failed to create business record directory: {}",
            output_dir.display()
        )
    })?;

    let filename = format!(
        "{}_{}_{}.json",
        file_prefix,
        recorded_at.format("%Y%m%dT%H%M%SZ"),
        file_id
    );
    let output_path = output_dir.join(filename);
    let payload = serde_json::to_vec_pretty(record)?;
    std::fs::write(&output_path, payload)
        .with_context(|| format!("Failed to write business record: {}", output_path.display()))?;
    Ok(output_path)
}

fn export_root_dir(workspace_dir: &Path) -> PathBuf {
    workspace_dir.join("business").join("exports")
}

fn export_schedules_dir(workspace_dir: &Path) -> PathBuf {
    export_root_dir(workspace_dir).join("schedules")
}

fn export_runs_dir(workspace_dir: &Path) -> PathBuf {
    export_root_dir(workspace_dir).join("runs")
}

fn export_outputs_dir(workspace_dir: &Path) -> PathBuf {
    export_root_dir(workspace_dir).join("outputs")
}

fn export_audit_dir(workspace_dir: &Path) -> PathBuf {
    export_root_dir(workspace_dir).join("audit")
}

fn normalize_keep_last_n(value: Option<usize>) -> usize {
    value.unwrap_or(20).clamp(1, 500)
}

fn validate_export_schedule_expression(expression: &str) -> Result<String> {
    crate::cron::normalize_expression(expression)
}

fn export_schedule_runtime(expression: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    crate::cron::next_run_for_schedule(
        &crate::cron::Schedule::Cron {
            expr: expression.to_string(),
            tz: None,
        },
        now,
    )
}

fn persist_export_schedule(workspace_dir: &Path, schedule: &ExportSchedule) -> Result<()> {
    let schedules_dir = export_schedules_dir(workspace_dir);
    std::fs::create_dir_all(&schedules_dir).with_context(|| {
        format!(
            "Failed to create export schedules directory: {}",
            schedules_dir.display()
        )
    })?;
    let path = schedules_dir.join(format!("{}.json", schedule.id));
    std::fs::write(&path, serde_json::to_vec_pretty(schedule)?)
        .with_context(|| format!("Failed to persist export schedule: {}", path.display()))
}

fn load_export_schedule(workspace_dir: &Path, schedule_id: &str) -> Result<ExportSchedule> {
    let schedule_path = export_schedules_dir(workspace_dir).join(format!("{schedule_id}.json"));
    let raw = std::fs::read_to_string(&schedule_path).with_context(|| {
        format!(
            "Failed to read export schedule '{}': {}",
            schedule_id,
            schedule_path.display()
        )
    })?;
    serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse schedule file: {}", schedule_path.display()))
}

fn persist_export_run(
    workspace_dir: &Path,
    schedule_id: &str,
    run: &ExportScheduleRun,
) -> Result<()> {
    let runs_dir = export_runs_dir(workspace_dir);
    std::fs::create_dir_all(&runs_dir).with_context(|| {
        format!(
            "Failed to create export runs directory: {}",
            runs_dir.display()
        )
    })?;
    let run_file = runs_dir.join(format!("{}_{}.json", schedule_id, run.run_id));
    std::fs::write(&run_file, serde_json::to_vec_pretty(run)?)
        .with_context(|| format!("Failed to persist export run: {}", run_file.display()))
}

const ANALYTICS_FUNNEL_STAGES: &[&str] = &[
    "lead_created",
    "qualified_lead",
    "appointment_booked",
    "consultation_completed",
    "purchase_completed",
];

fn load_records<T: for<'de> Deserialize<'de>>(
    directory: &Path,
    limit: Option<usize>,
) -> Result<Vec<T>> {
    if !directory.exists() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<PathBuf> = std::fs::read_dir(directory)
        .with_context(|| {
            format!(
                "Failed to read business records directory: {}",
                directory.display()
            )
        })?
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("json"))
        .collect();
    entries.sort();
    entries.reverse();

    entries
        .into_iter()
        .take(limit.unwrap_or(usize::MAX))
        .map(|path| {
            let raw = std::fs::read_to_string(&path)
                .with_context(|| format!("Failed to read business record: {}", path.display()))?;
            serde_json::from_str(&raw)
                .with_context(|| format!("Failed to parse business record: {}", path.display()))
        })
        .collect()
}

pub fn load_staff_ops_snapshots(
    workspace_dir: &Path,
    limit: usize,
) -> Result<Vec<StaffOpsSnapshot>> {
    load_records(
        &workspace_dir.join("business").join("staff_ops"),
        Some(limit),
    )
}

pub fn load_analytics_events(workspace_dir: &Path, limit: usize) -> Result<Vec<AnalyticsEvent>> {
    load_records(
        &workspace_dir.join("business").join("analytics"),
        Some(limit),
    )
}

pub fn count_recent_inbox_replies(
    workspace_dir: &Path,
    channel: &str,
    customer_id: &str,
    since: DateTime<Utc>,
) -> Result<usize> {
    let events =
        load_records::<AnalyticsEvent>(&workspace_dir.join("business").join("analytics"), None)?;
    Ok(events
        .iter()
        .filter(|event| event.event_type == "inbox_reply_sent")
        .filter(|event| event.occurred_at >= since)
        .filter(|event| event.customer_id.as_deref() == Some(customer_id))
        .filter(|event| event.source.as_deref() == Some(channel))
        .count())
}

pub fn load_analytics_events_with_options(
    workspace_dir: &Path,
    options: &AnalyticsReportOptions,
) -> Result<Vec<AnalyticsEvent>> {
    let start_at = parse_optional_datetime(options.start_at.clone(), "start_at")?;
    let end_at = parse_optional_datetime(options.end_at.clone(), "end_at")?;
    let mut events =
        load_records::<AnalyticsEvent>(&workspace_dir.join("business").join("analytics"), None)?;
    events.retain(|event| {
        let after_start = start_at.is_none_or(|start| event.occurred_at >= start);
        let before_end = end_at.is_none_or(|end| event.occurred_at <= end);
        after_start && before_end
    });
    events.truncate(options.limit);
    Ok(events)
}

fn snapshot_anchor(snapshot: &StaffOpsSnapshot) -> DateTime<Utc> {
    snapshot.period_end.unwrap_or(snapshot.recorded_at)
}

fn average_score(scores: &[f64]) -> Option<f64> {
    (!scores.is_empty()).then(|| scores.iter().sum::<f64>() / scores.len() as f64)
}

fn build_staff_ops_daily_trends(snapshots: &[StaffOpsSnapshot]) -> Vec<StaffOpsDailyTrend> {
    let mut grouped: BTreeMap<NaiveDate, Vec<&StaffOpsSnapshot>> = BTreeMap::new();
    for snapshot in snapshots {
        grouped
            .entry(snapshot_anchor(snapshot).date_naive())
            .or_default()
            .push(snapshot);
    }

    grouped
        .into_iter()
        .rev()
        .map(|(day, items)| {
            let satisfaction_scores: Vec<f64> = items
                .iter()
                .filter_map(|item| item.satisfaction_score)
                .collect();
            StaffOpsDailyTrend {
                day,
                snapshot_count: items.len(),
                appointments_scheduled: items.iter().map(|item| item.appointments_scheduled).sum(),
                appointments_completed: items.iter().map(|item| item.appointments_completed).sum(),
                appointments_cancelled: items.iter().map(|item| item.appointments_cancelled).sum(),
                appointments_no_show: items.iter().map(|item| item.appointments_no_show).sum(),
                handoffs_open: items.iter().map(|item| item.handoffs_open).sum(),
                handoffs_resolved: items.iter().map(|item| item.handoffs_resolved).sum(),
                average_satisfaction_score: average_score(&satisfaction_scores),
            }
        })
        .collect()
}

fn build_staff_ops_comparison(
    snapshots: &[StaffOpsSnapshot],
) -> Option<StaffOpsSnapshotComparison> {
    let mut ordered: Vec<&StaffOpsSnapshot> = snapshots.iter().collect();
    ordered.sort_by_key(|snapshot| std::cmp::Reverse(snapshot_anchor(snapshot)));
    let [current, previous, ..] = ordered.as_slice() else {
        return None;
    };

    Some(StaffOpsSnapshotComparison {
        current_period_end: current.period_end,
        previous_period_end: previous.period_end,
        appointments_scheduled_delta: i64::from(current.appointments_scheduled)
            - i64::from(previous.appointments_scheduled),
        appointments_completed_delta: i64::from(current.appointments_completed)
            - i64::from(previous.appointments_completed),
        appointments_cancelled_delta: i64::from(current.appointments_cancelled)
            - i64::from(previous.appointments_cancelled),
        appointments_no_show_delta: i64::from(current.appointments_no_show)
            - i64::from(previous.appointments_no_show),
        handoffs_open_delta: i64::from(current.handoffs_open) - i64::from(previous.handoffs_open),
        handoffs_resolved_delta: i64::from(current.handoffs_resolved)
            - i64::from(previous.handoffs_resolved),
        satisfaction_score_delta: match (current.satisfaction_score, previous.satisfaction_score) {
            (Some(current_score), Some(previous_score)) => Some(current_score - previous_score),
            _ => None,
        },
    })
}

fn build_analytics_funnel(events: &[AnalyticsEvent]) -> Vec<AnalyticsFunnelStage> {
    let mut counts = BTreeMap::new();
    for event in events {
        *counts.entry(event.event_type.clone()).or_insert(0_u32) += 1;
    }

    let mut previous_count: Option<u32> = None;
    ANALYTICS_FUNNEL_STAGES
        .iter()
        .map(|stage| {
            let count = *counts.get(*stage).unwrap_or(&0);
            let conversion_rate_from_previous = previous_count.and_then(|previous| {
                if previous == 0 {
                    None
                } else {
                    Some(f64::from(count) / f64::from(previous))
                }
            });
            previous_count = Some(count);
            AnalyticsFunnelStage {
                event_type: (*stage).to_string(),
                count,
                conversion_rate_from_previous,
            }
        })
        .collect()
}

pub fn summarize_staff_ops(workspace_dir: &Path, limit: usize) -> Result<StaffOpsReport> {
    summarize_staff_ops_with_options(workspace_dir, &StaffOpsReportOptions { limit })
}

pub fn summarize_staff_ops_with_options(
    workspace_dir: &Path,
    options: &StaffOpsReportOptions,
) -> Result<StaffOpsReport> {
    let snapshots = load_staff_ops_snapshots(workspace_dir, options.limit)?;
    let snapshot_count = snapshots.len();
    let appointments_scheduled = snapshots
        .iter()
        .map(|item| item.appointments_scheduled)
        .sum();
    let appointments_completed = snapshots
        .iter()
        .map(|item| item.appointments_completed)
        .sum();
    let appointments_cancelled = snapshots
        .iter()
        .map(|item| item.appointments_cancelled)
        .sum();
    let appointments_no_show = snapshots.iter().map(|item| item.appointments_no_show).sum();
    let handoffs_open = snapshots.iter().map(|item| item.handoffs_open).sum();
    let handoffs_resolved = snapshots.iter().map(|item| item.handoffs_resolved).sum();
    let satisfaction_scores: Vec<f64> = snapshots
        .iter()
        .filter_map(|item| item.satisfaction_score)
        .collect();
    let average_satisfaction_score = average_score(&satisfaction_scores);
    let latest_period_end = snapshots.iter().filter_map(|item| item.period_end).max();
    let recent_notes = snapshots
        .iter()
        .filter_map(|item| item.notes.clone())
        .take(5)
        .collect();
    let daily_trends = build_staff_ops_daily_trends(&snapshots);
    let latest_vs_previous = build_staff_ops_comparison(&snapshots);

    let completion_rate = if appointments_scheduled == 0 {
        0.0
    } else {
        f64::from(appointments_completed) / f64::from(appointments_scheduled)
    };
    let cancellation_rate = if appointments_scheduled == 0 {
        0.0
    } else {
        f64::from(appointments_cancelled) / f64::from(appointments_scheduled)
    };
    let no_show_rate = if appointments_scheduled == 0 {
        0.0
    } else {
        f64::from(appointments_no_show) / f64::from(appointments_scheduled)
    };

    Ok(StaffOpsReport {
        snapshot_count,
        appointments_scheduled,
        appointments_completed,
        appointments_cancelled,
        appointments_no_show,
        handoffs_open,
        handoffs_resolved,
        completion_rate,
        cancellation_rate,
        no_show_rate,
        average_satisfaction_score,
        latest_period_end,
        recent_notes,
        daily_trends,
        latest_vs_previous,
    })
}

pub fn summarize_analytics(workspace_dir: &Path, limit: usize) -> Result<AnalyticsReport> {
    summarize_analytics_with_options(
        workspace_dir,
        &AnalyticsReportOptions {
            limit,
            ..AnalyticsReportOptions::default()
        },
    )
}

pub fn summarize_analytics_with_options(
    workspace_dir: &Path,
    options: &AnalyticsReportOptions,
) -> Result<AnalyticsReport> {
    let start_at = parse_optional_datetime(options.start_at.clone(), "start_at")?;
    let end_at = parse_optional_datetime(options.end_at.clone(), "end_at")?;
    let events = load_analytics_events_with_options(workspace_dir, options)?;
    let mut event_types = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut campaigns = BTreeMap::new();

    for event in &events {
        *event_types.entry(event.event_type.clone()).or_insert(0) += 1;
        if let Some(source) = event.source.clone() {
            *sources.entry(source).or_insert(0) += 1;
        }
        if let Some(campaign) = event.campaign.clone() {
            *campaigns.entry(campaign).or_insert(0) += 1;
        }
    }

    Ok(AnalyticsReport {
        event_count: events.len(),
        total_value: events.iter().filter_map(|item| item.value).sum(),
        latest_occurred_at: events.iter().map(|item| item.occurred_at).max(),
        event_types,
        sources,
        campaigns,
        date_range: AnalyticsDateRange { start_at, end_at },
        funnel: build_analytics_funnel(&events),
    })
}

fn top_breakdowns(map: &BTreeMap<String, u32>, limit: usize) -> Vec<CountBreakdown> {
    let mut items: Vec<CountBreakdown> = map
        .iter()
        .map(|(key, count)| CountBreakdown {
            key: key.clone(),
            count: *count,
        })
        .collect();
    items.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.key.cmp(&right.key))
    });
    items.truncate(limit);
    items
}

pub fn summarize_staff_ops_dashboard(
    workspace_dir: &Path,
    options: &StaffOpsReportOptions,
) -> Result<StaffOpsDashboardSummary> {
    let report = summarize_staff_ops_with_options(workspace_dir, options)?;
    Ok(StaffOpsDashboardSummary {
        snapshot_count: report.snapshot_count,
        appointments_scheduled: report.appointments_scheduled,
        appointments_completed: report.appointments_completed,
        completion_rate: report.completion_rate,
        cancellation_rate: report.cancellation_rate,
        no_show_rate: report.no_show_rate,
        handoffs_open: report.handoffs_open,
        handoffs_resolved: report.handoffs_resolved,
        average_satisfaction_score: report.average_satisfaction_score,
        latest_period_end: report.latest_period_end,
        latest_vs_previous: report.latest_vs_previous,
    })
}

pub fn summarize_analytics_dashboard(
    workspace_dir: &Path,
    options: &AnalyticsReportOptions,
) -> Result<AnalyticsDashboardSummary> {
    let report = summarize_analytics_with_options(workspace_dir, options)?;
    let lead_count = report
        .funnel
        .iter()
        .find(|stage| stage.event_type == "lead_created")
        .map(|stage| stage.count)
        .unwrap_or(0);
    let purchase_count = report
        .funnel
        .iter()
        .find(|stage| stage.event_type == "purchase_completed")
        .map(|stage| stage.count)
        .unwrap_or(0);
    let lead_to_purchase_rate = if lead_count == 0 {
        None
    } else {
        Some(f64::from(purchase_count) / f64::from(lead_count))
    };

    Ok(AnalyticsDashboardSummary {
        event_count: report.event_count,
        total_value: report.total_value,
        latest_occurred_at: report.latest_occurred_at,
        date_range: report.date_range,
        lead_to_purchase_rate,
        top_sources: top_breakdowns(&report.sources, 5),
        top_campaigns: top_breakdowns(&report.campaigns, 5),
        top_event_types: top_breakdowns(&report.event_types, 5),
    })
}

pub fn summarize_inbox_dashboard(
    workspace_dir: &Path,
    options: &AnalyticsReportOptions,
) -> Result<InboxDashboardSummary> {
    let events = load_analytics_events_with_options(workspace_dir, options)?;

    let mut message_count = 0_usize;
    let mut replied_count = 0_usize;
    let mut error_count = 0_usize;
    let mut high_priority_count = 0_usize;
    let mut intent_counts = BTreeMap::new();
    let mut template_counts = BTreeMap::new();
    let mut latest_occurred_at = None;

    let mut response_ms_total = 0_f64;
    let mut response_ms_count = 0_usize;
    let mut sla_total = 0_usize;
    let mut sla_within = 0_usize;

    let mut seen_message_ids: BTreeSet<String> = BTreeSet::new();
    let mut replied_message_ids: BTreeSet<String> = BTreeSet::new();
    let mut errored_message_ids: BTreeSet<String> = BTreeSet::new();

    for event in events {
        if latest_occurred_at.is_none_or(|latest| event.occurred_at > latest) {
            latest_occurred_at = Some(event.occurred_at);
        }

        match event.event_type.as_str() {
            "inbox_message_received" => {
                message_count += 1;
                if let Some(id) = event
                    .metadata
                    .get("message_id")
                    .and_then(serde_json::Value::as_str)
                {
                    seen_message_ids.insert(id.to_string());
                }
                if event
                    .metadata
                    .get("priority")
                    .and_then(serde_json::Value::as_str)
                    == Some("high")
                {
                    high_priority_count += 1;
                }
                if let Some(intent) = event
                    .metadata
                    .get("intent")
                    .and_then(serde_json::Value::as_str)
                {
                    *intent_counts.entry(intent.to_string()).or_insert(0) += 1;
                }
            }
            "inbox_reply_sent" => {
                replied_count += 1;
                if let Some(id) = event
                    .metadata
                    .get("message_id")
                    .and_then(serde_json::Value::as_str)
                {
                    replied_message_ids.insert(id.to_string());
                }
                if let Some(template) = event
                    .metadata
                    .get("template_key")
                    .and_then(serde_json::Value::as_str)
                {
                    *template_counts.entry(template.to_string()).or_insert(0) += 1;
                }
                if let Some(ms) = event
                    .metadata
                    .get("response_ms")
                    .and_then(serde_json::Value::as_f64)
                {
                    response_ms_total += ms;
                    response_ms_count += 1;
                }
                if let (Some(ms), Some(target_m)) = (
                    event
                        .metadata
                        .get("response_ms")
                        .and_then(serde_json::Value::as_f64),
                    event
                        .metadata
                        .get("sla_target_minutes")
                        .and_then(serde_json::Value::as_u64),
                ) {
                    sla_total += 1;
                    if ms <= (target_m as f64) * 60_000.0 {
                        sla_within += 1;
                    }
                }
            }
            "inbox_reply_error" => {
                error_count += 1;
                if let Some(id) = event
                    .metadata
                    .get("message_id")
                    .and_then(serde_json::Value::as_str)
                {
                    errored_message_ids.insert(id.to_string());
                }
            }
            _ => {}
        }
    }

    let unanswered_count = seen_message_ids
        .iter()
        .filter(|id| !replied_message_ids.contains(*id) && !errored_message_ids.contains(*id))
        .count();

    let average_response_ms = if response_ms_count > 0 {
        Some(response_ms_total / response_ms_count as f64)
    } else {
        None
    };

    let sla_within_target_rate = if sla_total > 0 {
        Some((sla_within as f64 / sla_total as f64) * 100.0)
    } else {
        None
    };

    let date_range = AnalyticsDateRange {
        start_at: parse_optional_datetime(options.start_at.clone(), "start_at")?,
        end_at: parse_optional_datetime(options.end_at.clone(), "end_at")?,
    };

    Ok(InboxDashboardSummary {
        message_count,
        replied_count,
        error_count,
        unanswered_count,
        high_priority_count,
        intent_counts,
        template_counts,
        average_response_ms,
        sla_within_target_rate,
        latest_occurred_at,
        date_range,
    })
}

fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn csv_cell<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(String::new, |value| csv_escape(&value.to_string()))
}

pub fn export_staff_ops_csv(
    workspace_dir: &Path,
    options: &StaffOpsReportOptions,
) -> Result<String> {
    let snapshots = load_staff_ops_snapshots(workspace_dir, options.limit)?;
    let mut csv = String::from(
        "snapshot_id,recorded_at,period_start,period_end,appointments_scheduled,appointments_completed,appointments_cancelled,appointments_no_show,handoffs_open,handoffs_resolved,satisfaction_score,notes\n",
    );

    for snapshot in snapshots {
        let _ = writeln!(
            csv,
            "{},{},{},{},{},{},{},{},{},{},{},{}",
            csv_escape(&snapshot.snapshot_id),
            csv_escape(&snapshot.recorded_at.to_rfc3339()),
            csv_cell(snapshot.period_start.map(|value| value.to_rfc3339())),
            csv_cell(snapshot.period_end.map(|value| value.to_rfc3339())),
            snapshot.appointments_scheduled,
            snapshot.appointments_completed,
            snapshot.appointments_cancelled,
            snapshot.appointments_no_show,
            snapshot.handoffs_open,
            snapshot.handoffs_resolved,
            csv_cell(snapshot.satisfaction_score),
            csv_cell(snapshot.notes),
        );
    }

    Ok(csv)
}

pub fn export_analytics_csv(
    workspace_dir: &Path,
    options: &AnalyticsReportOptions,
) -> Result<String> {
    let events = load_analytics_events_with_options(workspace_dir, options)?;
    let mut csv = String::from(
        "event_id,recorded_at,occurred_at,event_type,customer_id,session_id,source,medium,campaign,value,currency,metadata\n",
    );

    for event in events {
        let metadata = serde_json::to_string(&event.metadata)?;
        let _ = writeln!(
            csv,
            "{},{},{},{},{},{},{},{},{},{},{},{}",
            csv_escape(&event.event_id),
            csv_escape(&event.recorded_at.to_rfc3339()),
            csv_escape(&event.occurred_at.to_rfc3339()),
            csv_escape(&event.event_type),
            csv_cell(event.customer_id),
            csv_cell(event.session_id),
            csv_cell(event.source),
            csv_cell(event.medium),
            csv_cell(event.campaign),
            csv_cell(event.value),
            csv_cell(event.currency),
            csv_escape(&metadata),
        );
    }

    Ok(csv)
}

pub fn create_export_schedule(
    business_context: &BusinessRuntimeContext,
    input: ExportScheduleInput,
) -> Result<ExportSchedule> {
    create_export_schedule_as(business_context, input, "system")
}

pub fn create_export_schedule_as(
    business_context: &BusinessRuntimeContext,
    input: ExportScheduleInput,
    actor: &str,
) -> Result<ExportSchedule> {
    let now = Utc::now();
    let expression = validate_export_schedule_expression(&input.expression)?;
    let next_run = export_schedule_runtime(&expression, now)?;
    let limit = match input.kind {
        ExportKind::StaffOpsCsv => input.limit.unwrap_or(30).clamp(1, 200),
        ExportKind::AnalyticsCsv => input.limit.unwrap_or(100).clamp(1, 500),
    };

    let schedule = ExportSchedule {
        id: Uuid::new_v4().to_string(),
        created_at: now,
        business: BusinessRecordIdentity::from(business_context),
        name: normalize_optional_string(input.name),
        kind: input.kind,
        expression,
        enabled: true,
        last_run: None,
        next_run,
        limit,
        keep_last_n: normalize_keep_last_n(input.keep_last_n),
        start_at: normalize_optional_string(input.start_at),
        end_at: normalize_optional_string(input.end_at),
    };

    persist_export_schedule(&business_context.workspace_dir, &schedule)?;
    let _ = record_export_audit_event(
        &business_context.workspace_dir,
        actor,
        ExportAuditAction::Created,
        Some(schedule.id.clone()),
        None,
        serde_json::json!({
            "kind": schedule.kind,
            "expression": schedule.expression,
            "enabled": schedule.enabled,
            "keep_last_n": schedule.keep_last_n,
        }),
    );

    Ok(schedule)
}

pub fn list_export_schedules(workspace_dir: &Path, limit: usize) -> Result<Vec<ExportSchedule>> {
    load_records(&export_schedules_dir(workspace_dir), Some(limit.max(1)))
}

pub fn update_export_schedule(
    business_context: &BusinessRuntimeContext,
    schedule_id: &str,
    patch: ExportSchedulePatch,
) -> Result<ExportSchedule> {
    update_export_schedule_as(business_context, schedule_id, patch, "system")
}

pub fn update_export_schedule_as(
    business_context: &BusinessRuntimeContext,
    schedule_id: &str,
    patch: ExportSchedulePatch,
    actor: &str,
) -> Result<ExportSchedule> {
    let mut schedule = load_export_schedule(&business_context.workspace_dir, schedule_id)?;

    if let Some(name) = normalize_optional_string(patch.name) {
        schedule.name = Some(name);
    }

    if let Some(expression_raw) = patch.expression {
        let expression = validate_export_schedule_expression(&expression_raw)?;
        schedule.expression = expression.clone();
        schedule.next_run = export_schedule_runtime(&expression, Utc::now())?;
    }

    if let Some(enabled) = patch.enabled {
        schedule.enabled = enabled;
        if enabled {
            schedule.next_run = export_schedule_runtime(&schedule.expression, Utc::now())?;
        }
    }

    if let Some(limit) = patch.limit {
        schedule.limit = match schedule.kind {
            ExportKind::StaffOpsCsv => limit.clamp(1, 200),
            ExportKind::AnalyticsCsv => limit.clamp(1, 500),
        };
    }

    if patch.keep_last_n.is_some() {
        schedule.keep_last_n = normalize_keep_last_n(patch.keep_last_n);
    }

    if patch.start_at.is_some() {
        schedule.start_at = normalize_optional_string(patch.start_at);
    }
    if patch.end_at.is_some() {
        schedule.end_at = normalize_optional_string(patch.end_at);
    }

    persist_export_schedule(&business_context.workspace_dir, &schedule)?;
    let _ = record_export_audit_event(
        &business_context.workspace_dir,
        actor,
        ExportAuditAction::Updated,
        Some(schedule.id.clone()),
        None,
        serde_json::json!({
            "expression": schedule.expression,
            "enabled": schedule.enabled,
            "limit": schedule.limit,
            "keep_last_n": schedule.keep_last_n,
        }),
    );
    Ok(schedule)
}

pub fn delete_export_schedule(
    business_context: &BusinessRuntimeContext,
    schedule_id: &str,
) -> Result<()> {
    delete_export_schedule_as(business_context, schedule_id, "system")
}

pub fn delete_export_schedule_as(
    business_context: &BusinessRuntimeContext,
    schedule_id: &str,
    actor: &str,
) -> Result<()> {
    let schedule_path =
        export_schedules_dir(&business_context.workspace_dir).join(format!("{schedule_id}.json"));
    if !schedule_path.exists() {
        anyhow::bail!("Export schedule '{}' not found", schedule_id);
    }
    std::fs::remove_file(&schedule_path).with_context(|| {
        format!(
            "Failed to delete export schedule '{}': {}",
            schedule_id,
            schedule_path.display()
        )
    })?;
    let _ = record_export_audit_event(
        &business_context.workspace_dir,
        actor,
        ExportAuditAction::Deleted,
        Some(schedule_id.to_string()),
        None,
        serde_json::json!({}),
    );
    Ok(())
}

pub fn run_export_schedule(
    business_context: &BusinessRuntimeContext,
    schedule_id: &str,
) -> Result<ExportScheduleRun> {
    run_export_schedule_as(business_context, schedule_id, "system")
}

pub fn run_export_schedule_as(
    business_context: &BusinessRuntimeContext,
    schedule_id: &str,
    actor: &str,
) -> Result<ExportScheduleRun> {
    let schedule = load_export_schedule(&business_context.workspace_dir, schedule_id)?;
    let _ = record_export_audit_event(
        &business_context.workspace_dir,
        actor,
        ExportAuditAction::RunTriggered,
        Some(schedule.id.clone()),
        None,
        serde_json::json!({"kind": schedule.kind}),
    );
    run_export_schedule_instance(business_context, schedule, actor)
}

fn run_export_schedule_instance(
    business_context: &BusinessRuntimeContext,
    schedule: ExportSchedule,
    actor: &str,
) -> Result<ExportScheduleRun> {
    if !schedule.enabled {
        anyhow::bail!("Export schedule '{}' is disabled", schedule.id);
    }

    let started_at = Utc::now();

    let mut run = ExportScheduleRun {
        run_id: Uuid::new_v4().to_string(),
        schedule_id: schedule.id.clone(),
        executed_at: started_at,
        kind: schedule.kind.clone(),
        status: ExportRunStatus::Ok,
        error_message: None,
        duration_ms: None,
        output_path: String::new(),
    };

    let export_result: Result<String> = match schedule.kind {
        ExportKind::StaffOpsCsv => export_staff_ops_csv(
            &business_context.workspace_dir,
            &StaffOpsReportOptions {
                limit: schedule.limit,
            },
        ),
        ExportKind::AnalyticsCsv => export_analytics_csv(
            &business_context.workspace_dir,
            &AnalyticsReportOptions {
                limit: schedule.limit,
                start_at: schedule.start_at.clone(),
                end_at: schedule.end_at.clone(),
            },
        ),
    };

    match export_result {
        Ok(csv) => {
            let outputs_dir = export_outputs_dir(&business_context.workspace_dir);
            std::fs::create_dir_all(&outputs_dir).with_context(|| {
                format!(
                    "Failed to create export output directory: {}",
                    outputs_dir.display()
                )
            })?;
            let output_path = outputs_dir.join(format!(
                "{}_{}_{}.csv",
                schedule.id,
                run.executed_at.format("%Y%m%dT%H%M%SZ"),
                run.run_id
            ));
            if let Err(e) = std::fs::write(&output_path, csv)
                .with_context(|| format!("Failed to write export CSV: {}", output_path.display()))
            {
                run.status = ExportRunStatus::Error;
                run.error_message = Some(e.to_string());
            } else {
                run.output_path = output_path.display().to_string();
            }
        }
        Err(e) => {
            run.status = ExportRunStatus::Error;
            run.error_message = Some(e.to_string());
        }
    }

    let duration = (Utc::now() - started_at).num_milliseconds();
    run.duration_ms = u64::try_from(duration.max(0)).ok();

    persist_export_run(&business_context.workspace_dir, &schedule.id, &run)?;
    let _ = record_export_audit_event(
        &business_context.workspace_dir,
        actor,
        ExportAuditAction::RunCompleted,
        Some(schedule.id.clone()),
        Some(run.run_id.clone()),
        serde_json::json!({
            "status": run.status,
            "duration_ms": run.duration_ms,
            "has_output": !run.output_path.is_empty(),
        }),
    );

    prune_export_runs(
        &business_context.workspace_dir,
        &schedule.id,
        schedule.keep_last_n,
    )?;

    let mut updated_schedule = schedule;
    updated_schedule.last_run = Some(run.executed_at);
    updated_schedule.next_run = export_schedule_runtime(&updated_schedule.expression, Utc::now())?;
    persist_export_schedule(&business_context.workspace_dir, &updated_schedule)?;

    Ok(run)
}

pub fn run_due_export_schedules(
    business_context: &BusinessRuntimeContext,
    now: DateTime<Utc>,
) -> Result<Vec<ExportScheduleRun>> {
    let mut schedules = list_export_schedules(&business_context.workspace_dir, usize::MAX)?;
    schedules.sort_by_key(|schedule| schedule.next_run);

    let mut runs = Vec::new();
    for schedule in schedules {
        if !schedule.enabled || schedule.next_run > now {
            continue;
        }
        match run_export_schedule_instance(business_context, schedule, "scheduler") {
            Ok(run) => runs.push(run),
            Err(e) => {
                tracing::warn!("Failed to execute due export schedule: {e}");
            }
        }
    }
    Ok(runs)
}

pub fn list_export_schedule_runs(
    workspace_dir: &Path,
    schedule_id: &str,
    limit: usize,
) -> Result<Vec<ExportScheduleRun>> {
    let mut runs = load_records::<ExportScheduleRun>(&export_runs_dir(workspace_dir), None)?;
    runs.retain(|run| run.schedule_id == schedule_id);
    runs.sort_by_key(|run| std::cmp::Reverse(run.executed_at));
    runs.truncate(limit.max(1));
    Ok(runs)
}

pub fn summarize_export_telemetry(
    workspace_dir: &Path,
    limit: usize,
) -> Result<ExportTelemetrySummary> {
    let mut runs = load_records::<ExportScheduleRun>(&export_runs_dir(workspace_dir), None)?;
    runs.sort_by_key(|run| std::cmp::Reverse(run.executed_at));
    runs.truncate(limit.max(1));

    let total_runs = runs.len();
    let ok_runs = runs
        .iter()
        .filter(|run| run.status == ExportRunStatus::Ok)
        .count();
    let error_runs = total_runs.saturating_sub(ok_runs);
    let success_rate = if total_runs == 0 {
        1.0
    } else {
        f64::from(u32::try_from(ok_runs).unwrap_or(u32::MAX))
            / f64::from(u32::try_from(total_runs).unwrap_or(u32::MAX))
    };
    let latest_run_at = runs.iter().map(|run| run.executed_at).max();
    let latest_error = runs
        .iter()
        .find(|run| run.status == ExportRunStatus::Error)
        .map(|run| ExportRunFailure {
            run_id: run.run_id.clone(),
            schedule_id: run.schedule_id.clone(),
            executed_at: run.executed_at,
            error_message: run
                .error_message
                .clone()
                .unwrap_or_else(|| "unknown export error".into()),
        });

    Ok(ExportTelemetrySummary {
        total_runs,
        ok_runs,
        error_runs,
        success_rate,
        latest_run_at,
        latest_error,
    })
}

pub fn summarize_export_dashboard(
    workspace_dir: &Path,
    limit: usize,
    now: DateTime<Utc>,
    window_hours: Option<i64>,
) -> Result<ExportDashboardSummary> {
    let schedules = list_export_schedules(workspace_dir, usize::MAX)?;
    let mut runs = load_records::<ExportScheduleRun>(&export_runs_dir(workspace_dir), None)?;
    runs.sort_by_key(|run| std::cmp::Reverse(run.executed_at));
    if let Some(hours) = window_hours {
        let window_start = now - chrono::Duration::hours(hours.max(1));
        runs.retain(|run| run.executed_at >= window_start);
    }
    runs.truncate(limit.max(1));

    let total_schedules = schedules.len();
    let enabled_schedules = schedules.iter().filter(|schedule| schedule.enabled).count();
    let disabled_schedules = total_schedules.saturating_sub(enabled_schedules);
    let due_schedules = schedules
        .iter()
        .filter(|schedule| schedule.enabled && schedule.next_run <= now)
        .count();

    let total_runs = runs.len();
    let ok_runs = runs
        .iter()
        .filter(|run| run.status == ExportRunStatus::Ok)
        .count();
    let error_runs = total_runs.saturating_sub(ok_runs);
    let success_rate = if total_runs == 0 {
        1.0
    } else {
        f64::from(u32::try_from(ok_runs).unwrap_or(u32::MAX))
            / f64::from(u32::try_from(total_runs).unwrap_or(u32::MAX))
    };

    let durations: Vec<u64> = runs.iter().filter_map(|run| run.duration_ms).collect();
    let average_duration_ms = (!durations.is_empty()).then(|| {
        let total: u64 = durations.iter().sum();
        total as f64 / durations.len() as f64
    });

    let mut failure_cards: BTreeMap<String, ExportFailureCard> = BTreeMap::new();
    for run in runs
        .iter()
        .filter(|run| run.status == ExportRunStatus::Error)
    {
        let message = run
            .error_message
            .clone()
            .unwrap_or_else(|| "unknown export error".into());
        failure_cards
            .entry(run.schedule_id.clone())
            .and_modify(|card| {
                card.failure_count += 1;
                if run.executed_at > card.latest_error_at {
                    card.latest_error_at = run.executed_at;
                    card.latest_error_message = message.clone();
                }
            })
            .or_insert_with(|| ExportFailureCard {
                schedule_id: run.schedule_id.clone(),
                failure_count: 1,
                latest_error_at: run.executed_at,
                latest_error_message: message.clone(),
            });
    }
    let mut top_failing_schedules: Vec<ExportFailureCard> = failure_cards.into_values().collect();
    top_failing_schedules.sort_by(|left, right| {
        right
            .failure_count
            .cmp(&left.failure_count)
            .then_with(|| right.latest_error_at.cmp(&left.latest_error_at))
    });
    top_failing_schedules.truncate(5);

    Ok(ExportDashboardSummary {
        total_schedules,
        enabled_schedules,
        disabled_schedules,
        due_schedules,
        total_runs,
        ok_runs,
        error_runs,
        success_rate,
        average_duration_ms,
        latest_run_at: runs.iter().map(|run| run.executed_at).max(),
        top_failing_schedules,
    })
}

fn prune_export_runs(workspace_dir: &Path, schedule_id: &str, keep_last_n: usize) -> Result<()> {
    let runs_dir = export_runs_dir(workspace_dir);
    if !runs_dir.exists() {
        return Ok(());
    }

    let mut run_entries: Vec<(PathBuf, ExportScheduleRun)> = std::fs::read_dir(&runs_dir)
        .with_context(|| format!("Failed to read runs directory: {}", runs_dir.display()))?
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .filter(|path| path.extension().and_then(|v| v.to_str()) == Some("json"))
        .filter_map(|path| {
            let raw = std::fs::read_to_string(&path).ok()?;
            let run: ExportScheduleRun = serde_json::from_str(&raw).ok()?;
            (run.schedule_id == schedule_id).then_some((path, run))
        })
        .collect();

    run_entries.sort_by_key(|(_, run)| std::cmp::Reverse(run.executed_at));
    if run_entries.len() <= keep_last_n {
        return Ok(());
    }

    for (run_file, run) in run_entries.into_iter().skip(keep_last_n) {
        let output_path = PathBuf::from(&run.output_path);
        if output_path.exists() {
            let _ = std::fs::remove_file(&output_path);
        }
        let _ = std::fs::remove_file(&run_file);
    }

    Ok(())
}

pub fn record_staff_ops_snapshot(
    business_context: &BusinessRuntimeContext,
    input: StaffOpsSnapshotInput,
) -> Result<(StaffOpsSnapshot, PathBuf)> {
    let recorded_at = Utc::now();
    let snapshot = StaffOpsSnapshot {
        snapshot_id: Uuid::new_v4().to_string(),
        recorded_at,
        business: BusinessRecordIdentity::from(business_context),
        period_start: parse_optional_datetime(input.period_start, "period_start")?,
        period_end: parse_optional_datetime(input.period_end, "period_end")?,
        appointments_scheduled: input.appointments_scheduled,
        appointments_completed: input.appointments_completed,
        appointments_cancelled: input.appointments_cancelled,
        appointments_no_show: input.appointments_no_show,
        handoffs_open: input.handoffs_open,
        handoffs_resolved: input.handoffs_resolved,
        satisfaction_score: input.satisfaction_score,
        notes: normalize_optional_string(input.notes),
    };
    let path = persist_business_record(
        &business_context.workspace_dir,
        "staff_ops",
        "snapshot",
        &snapshot.snapshot_id,
        snapshot.recorded_at,
        &snapshot,
    )?;
    Ok((snapshot, path))
}

pub fn append_analytics_event(
    business_context: &BusinessRuntimeContext,
    input: AnalyticsEventInput,
) -> Result<(AnalyticsEvent, PathBuf)> {
    let recorded_at = Utc::now();
    let event_type = input.event_type.trim().to_string();
    if event_type.is_empty() {
        anyhow::bail!("`event_type` must not be empty");
    }

    let event = AnalyticsEvent {
        event_id: Uuid::new_v4().to_string(),
        recorded_at,
        occurred_at: parse_optional_datetime(input.occurred_at, "occurred_at")?
            .unwrap_or(recorded_at),
        business: BusinessRecordIdentity::from(business_context),
        event_type,
        customer_id: normalize_optional_string(input.customer_id),
        session_id: normalize_optional_string(input.session_id),
        source: normalize_optional_string(input.source),
        medium: normalize_optional_string(input.medium),
        campaign: normalize_optional_string(input.campaign),
        value: input.value,
        currency: normalize_optional_string(input.currency),
        metadata: input.metadata,
    };
    let path = persist_business_record(
        &business_context.workspace_dir,
        "analytics",
        "event",
        &event.event_id,
        event.recorded_at,
        &event,
    )?;
    Ok((event, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_business_context(tmp: &TempDir) -> BusinessRuntimeContext {
        BusinessRuntimeContext {
            id: Some("biz_123".into()),
            slug: Some("north-star-dental".into()),
            name: Some("North Star Dental".into()),
            workspace_dir: tmp.path().to_path_buf(),
        }
    }

    #[test]
    fn record_staff_ops_snapshot_persists_json() {
        let tmp = TempDir::new().unwrap();
        let (snapshot, path) = record_staff_ops_snapshot(
            &test_business_context(&tmp),
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 18,
                appointments_completed: 14,
                appointments_cancelled: 2,
                appointments_no_show: 1,
                handoffs_open: 3,
                handoffs_resolved: 4,
                satisfaction_score: Some(4.8),
                notes: Some("Busy ortho day".into()),
            },
        )
        .unwrap();

        let saved = std::fs::read_to_string(&path).unwrap();
        let parsed: StaffOpsSnapshot = serde_json::from_str(&saved).unwrap();
        assert_eq!(parsed.snapshot_id, snapshot.snapshot_id);
        assert_eq!(parsed.appointments_completed, 14);
    }

    #[test]
    fn append_analytics_event_persists_json() {
        let tmp = TempDir::new().unwrap();
        let (event, path) = append_analytics_event(
            &test_business_context(&tmp),
            AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: Some("2026-03-10T10:15:00Z".into()),
                customer_id: Some("customer_42".into()),
                session_id: Some("session_123".into()),
                source: Some("google_ads".into()),
                medium: Some("cpc".into()),
                campaign: Some("spring-smile".into()),
                value: Some(120.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({"landing_page": "/offers/smile"}),
            },
        )
        .unwrap();

        let saved = std::fs::read_to_string(&path).unwrap();
        let parsed: AnalyticsEvent = serde_json::from_str(&saved).unwrap();
        assert_eq!(parsed.event_id, event.event_id);
        assert_eq!(parsed.source.as_deref(), Some("google_ads"));
    }

    #[test]
    fn summarize_staff_ops_aggregates_recent_snapshots() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        record_staff_ops_snapshot(
            &business,
            StaffOpsSnapshotInput {
                period_start: None,
                period_end: Some("2026-03-09T20:00:00Z".into()),
                appointments_scheduled: 10,
                appointments_completed: 8,
                appointments_cancelled: 1,
                appointments_no_show: 1,
                handoffs_open: 2,
                handoffs_resolved: 3,
                satisfaction_score: Some(4.5),
                notes: Some("Strong hygiene bookings".into()),
            },
        )
        .unwrap();
        record_staff_ops_snapshot(
            &business,
            StaffOpsSnapshotInput {
                period_start: None,
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 20,
                appointments_completed: 16,
                appointments_cancelled: 2,
                appointments_no_show: 2,
                handoffs_open: 1,
                handoffs_resolved: 5,
                satisfaction_score: Some(4.9),
                notes: Some("Whitening campaign demand".into()),
            },
        )
        .unwrap();

        let report = summarize_staff_ops(tmp.path(), 10).unwrap();
        assert_eq!(report.snapshot_count, 2);
        assert_eq!(report.appointments_scheduled, 30);
        assert_eq!(report.appointments_completed, 24);
        assert_eq!(report.handoffs_resolved, 8);
        assert_eq!(report.recent_notes.len(), 2);
        assert_eq!(report.daily_trends.len(), 2);
        assert_eq!(
            report
                .latest_vs_previous
                .as_ref()
                .unwrap()
                .appointments_completed_delta,
            8
        );
    }

    #[test]
    fn summarize_analytics_groups_events() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: None,
                customer_id: None,
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("organic".into()),
                campaign: Some("spring".into()),
                value: Some(45.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();
        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "appointment_booked".into(),
                occurred_at: None,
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

        let report = summarize_analytics(tmp.path(), 10).unwrap();
        assert_eq!(report.event_count, 2);
        assert_eq!(report.total_value, 165.0);
        assert_eq!(report.sources.get("instagram"), Some(&2));
        assert_eq!(report.campaigns.get("spring"), Some(&2));
        assert_eq!(report.funnel[0].event_type, "lead_created");
        assert_eq!(report.funnel[0].count, 1);
        assert_eq!(report.funnel[2].event_type, "appointment_booked");
        assert_eq!(report.funnel[2].count, 1);
    }

    #[test]
    fn summarize_analytics_respects_date_range() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: Some("2026-03-09T09:00:00Z".into()),
                customer_id: None,
                session_id: None,
                source: Some("google_ads".into()),
                medium: None,
                campaign: Some("march".into()),
                value: Some(50.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();
        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "purchase_completed".into(),
                occurred_at: Some("2026-03-11T09:00:00Z".into()),
                customer_id: None,
                session_id: None,
                source: Some("google_ads".into()),
                medium: None,
                campaign: Some("march".into()),
                value: Some(200.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();

        let report = summarize_analytics_with_options(
            tmp.path(),
            &AnalyticsReportOptions {
                limit: 10,
                start_at: Some("2026-03-10T00:00:00Z".into()),
                end_at: Some("2026-03-12T00:00:00Z".into()),
            },
        )
        .unwrap();

        assert_eq!(report.event_count, 1);
        assert_eq!(report.total_value, 200.0);
        assert_eq!(report.funnel[4].count, 1);
    }

    #[test]
    fn summarize_staff_ops_dashboard_returns_compact_metrics() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        record_staff_ops_snapshot(
            &business,
            StaffOpsSnapshotInput {
                period_start: None,
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 12,
                appointments_completed: 9,
                appointments_cancelled: 2,
                appointments_no_show: 1,
                handoffs_open: 4,
                handoffs_resolved: 3,
                satisfaction_score: Some(4.4),
                notes: None,
            },
        )
        .unwrap();

        let summary =
            summarize_staff_ops_dashboard(tmp.path(), &StaffOpsReportOptions { limit: 30 })
                .unwrap();
        assert_eq!(summary.snapshot_count, 1);
        assert_eq!(summary.appointments_completed, 9);
        assert_eq!(summary.handoffs_open, 4);
    }

    #[test]
    fn summarize_analytics_dashboard_returns_top_breakdowns() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        append_analytics_event(
            &business,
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
            &business,
            AnalyticsEventInput {
                event_type: "purchase_completed".into(),
                occurred_at: Some("2026-03-10T10:00:00Z".into()),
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

        let summary = summarize_analytics_dashboard(
            tmp.path(),
            &AnalyticsReportOptions {
                limit: 100,
                start_at: None,
                end_at: None,
            },
        )
        .unwrap();
        assert_eq!(summary.event_count, 2);
        assert_eq!(summary.top_sources[0].key, "instagram");
        assert_eq!(summary.top_campaigns[0].count, 2);
        assert_eq!(summary.lead_to_purchase_rate, Some(1.0));
    }

    #[test]
    fn summarize_inbox_dashboard_aggregates_message_telemetry() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);

        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T10:00:00Z".into()),
                customer_id: Some("customer_a".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({
                    "message_id": "m-1",
                    "intent": "reservation_inquiry",
                    "priority": "high"
                }),
            },
        )
        .unwrap();

        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "inbox_reply_sent".into(),
                occurred_at: Some("2026-03-10T10:00:03Z".into()),
                customer_id: Some("customer_a".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({
                    "message_id": "m-1",
                    "intent": "reservation_inquiry",
                    "priority": "high",
                    "template_key": "options_available",
                    "response_ms": 3000.0,
                    "sla_target_minutes": 3
                }),
            },
        )
        .unwrap();

        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: Some("2026-03-10T10:10:00Z".into()),
                customer_id: Some("customer_b".into()),
                session_id: None,
                source: Some("instagram".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({
                    "message_id": "m-2",
                    "intent": "general_question",
                    "priority": "low"
                }),
            },
        )
        .unwrap();

        let summary = summarize_inbox_dashboard(
            tmp.path(),
            &AnalyticsReportOptions {
                limit: 100,
                start_at: None,
                end_at: None,
            },
        )
        .unwrap();

        assert_eq!(summary.message_count, 2);
        assert_eq!(summary.replied_count, 1);
        assert_eq!(summary.unanswered_count, 1);
        assert_eq!(summary.high_priority_count, 1);
        assert_eq!(summary.template_counts.get("options_available"), Some(&1));
        assert_eq!(summary.intent_counts.get("reservation_inquiry"), Some(&1));
        assert_eq!(summary.average_response_ms, Some(3000.0));
        assert_eq!(summary.sla_within_target_rate, Some(100.0));
    }

    #[test]
    fn export_staff_ops_csv_writes_header_and_rows() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        record_staff_ops_snapshot(
            &business,
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 12,
                appointments_completed: 9,
                appointments_cancelled: 2,
                appointments_no_show: 1,
                handoffs_open: 3,
                handoffs_resolved: 5,
                satisfaction_score: Some(4.7),
                notes: Some("Front desk overflow".into()),
            },
        )
        .unwrap();

        let csv = export_staff_ops_csv(tmp.path(), &StaffOpsReportOptions { limit: 10 }).unwrap();
        assert!(csv.contains("snapshot_id,recorded_at"));
        assert!(csv.contains("Front desk overflow"));
        assert!(csv.contains(",12,9,2,1,3,5,4.7,"));
    }

    #[test]
    fn export_analytics_csv_respects_filters() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "lead_created".into(),
                occurred_at: Some("2026-03-09T09:00:00Z".into()),
                customer_id: Some("customer_a".into()),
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
            &business,
            AnalyticsEventInput {
                event_type: "purchase_completed".into(),
                occurred_at: Some("2026-03-11T09:00:00Z".into()),
                customer_id: Some("customer_b".into()),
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

        let csv = export_analytics_csv(
            tmp.path(),
            &AnalyticsReportOptions {
                limit: 10,
                start_at: Some("2026-03-10T00:00:00Z".into()),
                end_at: Some("2026-03-12T00:00:00Z".into()),
            },
        )
        .unwrap();
        assert!(csv.contains("event_id,recorded_at,occurred_at"));
        assert!(csv.contains("purchase_completed"));
        assert!(!csv.contains("lead_created"));
        assert!(csv.contains("instagram"));
    }

    #[test]
    fn export_schedule_create_list_run_flow() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);

        record_staff_ops_snapshot(
            &business,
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
                notes: Some("Evening demand".into()),
            },
        )
        .unwrap();

        let schedule = create_export_schedule(
            &business,
            ExportScheduleInput {
                name: Some("daily staff ops".into()),
                kind: ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(30),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            },
        )
        .unwrap();

        let schedules = list_export_schedules(tmp.path(), 50).unwrap();
        assert!(schedules.iter().any(|item| item.id == schedule.id));

        let run = run_export_schedule(&business, &schedule.id).unwrap();
        assert!(run.output_path.ends_with(".csv"));
        assert!(Path::new(&run.output_path).exists());

        let runs = list_export_schedule_runs(tmp.path(), &schedule.id, 20).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].schedule_id, schedule.id);

        let persisted = list_export_schedules(tmp.path(), 50).unwrap();
        let persisted = persisted
            .into_iter()
            .find(|item| item.id == schedule.id)
            .unwrap();
        assert!(persisted.last_run.is_some());
        assert!(persisted.next_run > run.executed_at);
    }

    #[test]
    fn run_due_export_schedules_executes_due_only() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        record_staff_ops_snapshot(
            &business,
            StaffOpsSnapshotInput {
                period_start: Some("2026-03-10T08:00:00Z".into()),
                period_end: Some("2026-03-10T20:00:00Z".into()),
                appointments_scheduled: 8,
                appointments_completed: 6,
                appointments_cancelled: 1,
                appointments_no_show: 1,
                handoffs_open: 1,
                handoffs_resolved: 2,
                satisfaction_score: Some(4.4),
                notes: Some("Morning load".into()),
            },
        )
        .unwrap();

        let schedule = create_export_schedule(
            &business,
            ExportScheduleInput {
                name: Some("due export".into()),
                kind: ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            },
        )
        .unwrap();

        let mut due_schedule = load_export_schedule(tmp.path(), &schedule.id).unwrap();
        due_schedule.next_run = Utc::now() - chrono::Duration::minutes(1);
        persist_export_schedule(tmp.path(), &due_schedule).unwrap();

        let runs = run_due_export_schedules(&business, Utc::now()).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].schedule_id, schedule.id);

        let rerun = run_due_export_schedules(&business, Utc::now()).unwrap();
        assert!(rerun.is_empty());
    }

    #[test]
    fn export_schedule_update_and_delete_flow() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        let schedule = create_export_schedule(
            &business,
            ExportScheduleInput {
                name: Some("base schedule".into()),
                kind: ExportKind::AnalyticsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(25),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            },
        )
        .unwrap();

        let updated = update_export_schedule(
            &business,
            &schedule.id,
            ExportSchedulePatch {
                name: Some("updated schedule".into()),
                expression: Some("0 10 * * *".into()),
                enabled: Some(false),
                limit: Some(400),
                start_at: Some("2026-03-10T00:00:00Z".into()),
                end_at: Some("2026-03-12T00:00:00Z".into()),
                keep_last_n: Some(12),
            },
        )
        .unwrap();
        assert_eq!(updated.name.as_deref(), Some("updated schedule"));
        assert_eq!(updated.expression, "0 0 10 * * *");
        assert!(!updated.enabled);
        assert_eq!(updated.limit, 400);
        assert_eq!(updated.keep_last_n, 12);

        delete_export_schedule(&business, &schedule.id).unwrap();
        assert!(load_export_schedule(tmp.path(), &schedule.id).is_err());
    }

    #[test]
    fn export_schedule_prunes_old_runs_based_on_retention() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        record_staff_ops_snapshot(
            &business,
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
                notes: Some("Retention test".into()),
            },
        )
        .unwrap();

        let schedule = create_export_schedule(
            &business,
            ExportScheduleInput {
                name: Some("retained runs".into()),
                kind: ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: None,
                end_at: None,
                keep_last_n: Some(2),
            },
        )
        .unwrap();

        let run1 = run_export_schedule(&business, &schedule.id).unwrap();
        let run2 = run_export_schedule(&business, &schedule.id).unwrap();
        let run3 = run_export_schedule(&business, &schedule.id).unwrap();

        let runs = list_export_schedule_runs(tmp.path(), &schedule.id, 10).unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().any(|run| run.run_id == run2.run_id));
        assert!(runs.iter().any(|run| run.run_id == run3.run_id));
        assert!(!Path::new(&run1.output_path).exists());
    }

    #[test]
    fn export_run_failure_is_persisted_and_reflected_in_telemetry() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        let schedule = create_export_schedule(
            &business,
            ExportScheduleInput {
                name: Some("failing analytics export".into()),
                kind: ExportKind::AnalyticsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: Some("not-a-timestamp".into()),
                end_at: None,
                keep_last_n: Some(5),
            },
        )
        .unwrap();

        let run = run_export_schedule(&business, &schedule.id).unwrap();
        assert_eq!(run.status, ExportRunStatus::Error);
        assert!(run.error_message.is_some());
        assert!(run.output_path.is_empty());

        let telemetry = summarize_export_telemetry(tmp.path(), 50).unwrap();
        assert_eq!(telemetry.total_runs, 1);
        assert_eq!(telemetry.ok_runs, 0);
        assert_eq!(telemetry.error_runs, 1);
        assert!(telemetry.latest_error.is_some());
    }

    #[test]
    fn export_dashboard_summary_reports_due_and_failure_cards() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);

        let ok_schedule = create_export_schedule_as(
            &business,
            ExportScheduleInput {
                name: Some("ok schedule".into()),
                kind: ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            },
            "ops_console",
        )
        .unwrap();
        let failing_schedule = create_export_schedule_as(
            &business,
            ExportScheduleInput {
                name: Some("failing schedule".into()),
                kind: ExportKind::AnalyticsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: Some("bad-date".into()),
                end_at: None,
                keep_last_n: Some(5),
            },
            "ops_console",
        )
        .unwrap();

        record_staff_ops_snapshot(
            &business,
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
                notes: Some("Dashboard test".into()),
            },
        )
        .unwrap();

        let _ = run_export_schedule_as(&business, &ok_schedule.id, "ops_console").unwrap();
        let _ = run_export_schedule_as(&business, &failing_schedule.id, "ops_console").unwrap();

        let mut due_schedule = load_export_schedule(tmp.path(), &ok_schedule.id).unwrap();
        due_schedule.next_run = Utc::now() - chrono::Duration::minutes(1);
        persist_export_schedule(tmp.path(), &due_schedule).unwrap();

        let summary = summarize_export_dashboard(tmp.path(), 100, Utc::now(), None).unwrap();
        assert_eq!(summary.total_schedules, 2);
        assert_eq!(summary.due_schedules, 1);
        assert_eq!(summary.total_runs, 2);
        assert_eq!(summary.error_runs, 1);
        assert_eq!(summary.top_failing_schedules.len(), 1);
        assert_eq!(
            summary.top_failing_schedules[0].schedule_id,
            failing_schedule.id
        );
    }

    #[test]
    fn export_dashboard_respects_window_hours() {
        let tmp = TempDir::new().unwrap();
        let business = test_business_context(&tmp);
        record_staff_ops_snapshot(
            &business,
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
                notes: Some("Window test".into()),
            },
        )
        .unwrap();

        let schedule = create_export_schedule_as(
            &business,
            ExportScheduleInput {
                name: Some("windowed".into()),
                kind: ExportKind::StaffOpsCsv,
                expression: "0 9 * * *".into(),
                limit: Some(10),
                start_at: None,
                end_at: None,
                keep_last_n: Some(5),
            },
            "ops_console",
        )
        .unwrap();

        let run = run_export_schedule_as(&business, &schedule.id, "ops_console").unwrap();
        let mut run_record = find_export_run(tmp.path(), &schedule.id, &run.run_id).unwrap();
        run_record.executed_at = Utc::now() - chrono::Duration::hours(30);
        persist_export_run(tmp.path(), &schedule.id, &run_record).unwrap();

        let summary = summarize_export_dashboard(tmp.path(), 100, Utc::now(), Some(24)).unwrap();
        assert_eq!(summary.total_runs, 0);
    }
}
