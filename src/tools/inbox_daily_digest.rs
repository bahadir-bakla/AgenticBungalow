use super::traits::{Tool, ToolResult};
use crate::business::contracts::{summarize_inbox_dashboard, AnalyticsReportOptions};
use async_trait::async_trait;
use serde_json::json;
use std::path::PathBuf;

pub struct InboxDailyDigestTool {
    workspace_dir: PathBuf,
}

impl InboxDailyDigestTool {
    pub fn new(workspace_dir: PathBuf) -> Self {
        Self { workspace_dir }
    }
}

fn format_duration_ms(ms: Option<f64>) -> String {
    let Some(ms) = ms else {
        return "n/a".to_string();
    };
    if ms < 1000.0 {
        return format!("{ms:.0}ms");
    }
    format!("{:.1}s", ms / 1000.0)
}

fn top_counts(map: &std::collections::BTreeMap<String, u32>, limit: usize) -> String {
    let mut pairs: Vec<(&String, &u32)> = map.iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(a.1));
    let items: Vec<String> = pairs
        .into_iter()
        .take(limit)
        .map(|(key, value)| format!("{key}:{value}"))
        .collect();
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

#[async_trait]
impl Tool for InboxDailyDigestTool {
    fn name(&self) -> &str {
        "inbox_daily_digest"
    }

    fn description(&self) -> &str {
        "Generate an operator-friendly KPI digest from inbox telemetry summary."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "limit": {"type": "integer", "description": "Maximum analytics records to scan (default: 300)"},
                "start_at": {"type": "string", "description": "Optional RFC3339 start timestamp"},
                "end_at": {"type": "string", "description": "Optional RFC3339 end timestamp"}
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let options = AnalyticsReportOptions {
            limit: args
                .get("limit")
                .and_then(serde_json::Value::as_u64)
                .map_or(300, |value| value.clamp(1, 1000) as usize),
            start_at: args
                .get("start_at")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned),
            end_at: args
                .get("end_at")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned),
        };

        let summary = summarize_inbox_dashboard(&self.workspace_dir, &options)?;

        let reply_rate = if summary.message_count > 0 {
            (summary.replied_count as f64 / summary.message_count as f64) * 100.0
        } else {
            0.0
        };

        let action_hint = if summary.unanswered_count > 0 {
            "Action: prioritize unanswered threads before new low-priority inquiries."
        } else if summary.error_count > 0 {
            "Action: review failed reply traces and retry critical conversations."
        } else {
            "Action: maintain current pacing; monitor high-intent queue closely."
        };

        let digest = format!(
            "Inbox Daily Digest\n- Messages: {}\n- Replied: {} ({:.1}%)\n- Unanswered: {}\n- Errors: {}\n- High Priority: {}\n- Avg Response: {}\n- SLA Within Target: {}\n- Top Intents: {}\n- Top Templates: {}\n- {}",
            summary.message_count,
            summary.replied_count,
            reply_rate,
            summary.unanswered_count,
            summary.error_count,
            summary.high_priority_count,
            format_duration_ms(summary.average_response_ms),
            summary
                .sla_within_target_rate
                .map_or_else(|| "n/a".to_string(), |rate| format!("{rate:.1}%")),
            top_counts(&summary.intent_counts, 3),
            top_counts(&summary.template_counts, 3),
            action_hint,
        );

        Ok(ToolResult {
            success: true,
            output: digest,
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::business::contracts::{append_analytics_event, AnalyticsEventInput};
    use crate::config::Config;

    #[tokio::test]
    async fn digest_includes_core_kpis() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.workspace_dir = tmp.path().to_path_buf();
        let business = config.runtime_business_context();

        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "inbox_message_received".into(),
                occurred_at: None,
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id": "x1", "intent": "reservation_inquiry", "priority": "high"}),
            },
        )
        .unwrap();
        append_analytics_event(
            &business,
            AnalyticsEventInput {
                event_type: "inbox_reply_sent".into(),
                occurred_at: None,
                customer_id: Some("zeroclaw_user".into()),
                session_id: None,
                source: Some("whatsapp".into()),
                medium: Some("inbound".into()),
                campaign: None,
                value: None,
                currency: None,
                metadata: serde_json::json!({"message_id": "x1", "template_key": "options_available", "response_ms": 2100.0, "sla_target_minutes": 3}),
            },
        )
        .unwrap();

        let tool = InboxDailyDigestTool::new(tmp.path().to_path_buf());
        let result = tool.execute(serde_json::json!({})).await.unwrap();
        assert!(result.success);
        assert!(result.output.contains("Inbox Daily Digest"));
        assert!(result.output.contains("Messages: 1"));
        assert!(result.output.contains("Top Intents"));
    }
}
