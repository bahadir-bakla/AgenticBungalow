use super::traits::{Tool, ToolResult};
use crate::business::contracts::{summarize_staff_ops_with_options, StaffOpsReportOptions};
use async_trait::async_trait;
use serde_json::json;
use std::path::PathBuf;

pub struct StaffOpsReportTool {
    workspace_dir: PathBuf,
}

impl StaffOpsReportTool {
    pub fn new(workspace_dir: PathBuf) -> Self {
        Self { workspace_dir }
    }
}

#[async_trait]
impl Tool for StaffOpsReportTool {
    fn name(&self) -> &str {
        "staff_ops_report"
    }

    fn description(&self) -> &str {
        "Summarize recent staff operations snapshots such as appointments, handoffs, and satisfaction scores for the current business."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "limit": {
                    "type": "integer",
                    "description": "How many recent staff ops snapshots to summarize (default: 30)"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        #[allow(clippy::cast_possible_truncation)]
        let limit = args
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .map_or(30, |value| value.clamp(1, 200) as usize);

        let report = summarize_staff_ops_with_options(
            &self.workspace_dir,
            &StaffOpsReportOptions { limit },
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
    use crate::business::contracts::{record_staff_ops_snapshot, StaffOpsSnapshotInput};
    use crate::config::BusinessRuntimeContext;
    use tempfile::TempDir;

    #[tokio::test]
    async fn execute_returns_staff_ops_summary() {
        let tmp = TempDir::new().unwrap();
        let business = BusinessRuntimeContext {
            id: Some("biz_123".into()),
            slug: Some("north-star-dental".into()),
            name: Some("North Star Dental".into()),
            workspace_dir: tmp.path().to_path_buf(),
        };
        record_staff_ops_snapshot(
            &business,
            StaffOpsSnapshotInput {
                period_start: None,
                period_end: None,
                appointments_scheduled: 10,
                appointments_completed: 8,
                appointments_cancelled: 1,
                appointments_no_show: 1,
                handoffs_open: 2,
                handoffs_resolved: 3,
                satisfaction_score: Some(4.6),
                notes: Some("Strong ortho demand".into()),
            },
        )
        .unwrap();

        let result = StaffOpsReportTool::new(tmp.path().to_path_buf())
            .execute(json!({"limit": 10}))
            .await
            .unwrap();

        assert!(result.success);
        assert!(result.output.contains("appointments_completed"));
        assert!(result.output.contains("Strong ortho demand"));
        assert!(result.output.contains("daily_trends"));
    }
}
