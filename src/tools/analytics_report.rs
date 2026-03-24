use super::traits::{Tool, ToolResult};
use crate::business::contracts::{summarize_analytics_with_options, AnalyticsReportOptions};
use async_trait::async_trait;
use serde_json::json;
use std::path::PathBuf;

pub struct AnalyticsReportTool {
    workspace_dir: PathBuf,
}

impl AnalyticsReportTool {
    pub fn new(workspace_dir: PathBuf) -> Self {
        Self { workspace_dir }
    }
}

#[async_trait]
impl Tool for AnalyticsReportTool {
    fn name(&self) -> &str {
        "analytics_report"
    }

    fn description(&self) -> &str {
        "Summarize recent analytics events such as lead sources, campaigns, event types, and tracked value for the current business."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "limit": {
                    "type": "integer",
                    "description": "How many recent analytics events to summarize (default: 100)"
                },
                "start_at": {
                    "type": "string",
                    "description": "Optional RFC3339 lower bound for occurred_at filtering"
                },
                "end_at": {
                    "type": "string",
                    "description": "Optional RFC3339 upper bound for occurred_at filtering"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        #[allow(clippy::cast_possible_truncation)]
        let limit = args
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .map_or(100, |value| value.clamp(1, 500) as usize);

        let report = summarize_analytics_with_options(
            &self.workspace_dir,
            &AnalyticsReportOptions {
                limit,
                start_at: args
                    .get("start_at")
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned),
                end_at: args
                    .get("end_at")
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned),
            },
        )?;
        Ok(ToolResult {
            success: true,
            output: serde_json::to_string_pretty(&report)?,
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::business::contracts::{append_analytics_event, AnalyticsEventInput};
    use crate::config::BusinessRuntimeContext;
    use tempfile::TempDir;

    #[tokio::test]
    async fn execute_returns_analytics_summary() {
        let tmp = TempDir::new().unwrap();
        let business = BusinessRuntimeContext {
            id: Some("biz_123".into()),
            slug: Some("north-star-dental".into()),
            name: Some("North Star Dental".into()),
            workspace_dir: tmp.path().to_path_buf(),
        };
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
                value: Some(90.0),
                currency: Some("USD".into()),
                metadata: serde_json::json!({}),
            },
        )
        .unwrap();

        let result = AnalyticsReportTool::new(tmp.path().to_path_buf())
            .execute(json!({"limit": 50}))
            .await
            .unwrap();

        assert!(result.success);
        assert!(result.output.contains("event_count"));
        assert!(result.output.contains("instagram"));
        assert!(result.output.contains("funnel"));
    }
}
