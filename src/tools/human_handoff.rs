use super::traits::{Tool, ToolResult};
use crate::config::{BusinessRuntimeContext, HumanHandoffConfig};
use crate::handoff::{
    persist_handoff_request, HumanHandoffDetails, HumanHandoffPriority, HumanHandoffReceipt,
    HumanHandoffRequest,
};
use async_trait::async_trait;
use serde_json::json;
use std::path::PathBuf;

pub struct HumanHandoffTool {
    config: HumanHandoffConfig,
    business_context: BusinessRuntimeContext,
    workspace_dir: PathBuf,
}

impl HumanHandoffTool {
    pub fn new(
        config: HumanHandoffConfig,
        business_context: BusinessRuntimeContext,
        workspace_dir: PathBuf,
    ) -> Self {
        Self {
            config,
            business_context,
            workspace_dir,
        }
    }

    fn optional_string(args: &serde_json::Value, key: &str) -> Option<String> {
        args.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    }
}

#[async_trait]
impl Tool for HumanHandoffTool {
    fn name(&self) -> &str {
        "human_handoff"
    }

    fn description(&self) -> &str {
        "Escalate an unresolved conversation to a human operator. Use when policy, confidence, or customer intent requires manual follow-up instead of an automated answer."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "summary": {
                    "type": "string",
                    "description": "Short operator-facing summary of what needs follow-up"
                },
                "reason": {
                    "type": "string",
                    "description": "Why automation cannot safely resolve this conversation"
                },
                "target": {
                    "type": "string",
                    "description": "Optional override for operator destination such as inbox, queue, or webhook route"
                },
                "priority": {
                    "type": "string",
                    "enum": ["low", "normal", "high", "urgent"],
                    "description": "Escalation urgency"
                },
                "channel": {
                    "type": "string",
                    "description": "Origin channel such as whatsapp, instagram, or webhook"
                },
                "conversation_id": {
                    "type": "string",
                    "description": "Conversation or message thread identifier"
                },
                "customer_id": {
                    "type": "string",
                    "description": "Customer identifier or sender handle"
                },
                "customer_message": {
                    "type": "string",
                    "description": "Latest customer message that triggered handoff"
                }
            },
            "required": ["summary", "reason"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if !self.config.enabled {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(
                    "Human handoff is disabled. Enable `business.handoff.enabled` first.".into(),
                ),
            });
        }

        let summary = Self::optional_string(&args, "summary")
            .ok_or_else(|| anyhow::anyhow!("Missing 'summary' parameter"))?;
        let reason = Self::optional_string(&args, "reason")
            .ok_or_else(|| anyhow::anyhow!("Missing 'reason' parameter"))?;
        let target = Self::optional_string(&args, "target")
            .or_else(|| self.config.default_target.clone())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No handoff target configured. Set `business.handoff.default_target` or pass `target`."
                )
            })?;
        let priority =
            HumanHandoffPriority::parse(args.get("priority").and_then(serde_json::Value::as_str))?;

        let request = HumanHandoffRequest::new(
            &self.business_context,
            HumanHandoffDetails {
                target,
                priority,
                channel: Self::optional_string(&args, "channel"),
                conversation_id: Self::optional_string(&args, "conversation_id"),
                customer_id: Self::optional_string(&args, "customer_id"),
                customer_message: Self::optional_string(&args, "customer_message"),
                summary,
                reason,
            },
        );

        let path = persist_handoff_request(&self.workspace_dir, &request)?;
        let receipt = HumanHandoffReceipt::from_request(&request, &path);

        Ok(ToolResult {
            success: true,
            output: serde_json::to_string_pretty(&receipt)?,
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_business_context() -> BusinessRuntimeContext {
        BusinessRuntimeContext {
            id: Some("biz_123".into()),
            slug: Some("north-star-dental".into()),
            name: Some("North Star Dental".into()),
            workspace_dir: PathBuf::from("/tmp/north-star-dental"),
        }
    }

    #[test]
    fn schema_requires_summary_and_reason() {
        let tool = HumanHandoffTool::new(
            HumanHandoffConfig {
                enabled: true,
                default_target: Some("operator-inbox".into()),
            },
            test_business_context(),
            PathBuf::from("/tmp"),
        );

        let schema = tool.parameters_schema();
        assert_eq!(schema["required"][0], "summary");
        assert_eq!(schema["required"][1], "reason");
    }

    #[tokio::test]
    async fn execute_writes_handoff_receipt() {
        let tmp = TempDir::new().unwrap();
        let tool = HumanHandoffTool::new(
            HumanHandoffConfig {
                enabled: true,
                default_target: Some("operator-inbox".into()),
            },
            test_business_context(),
            tmp.path().to_path_buf(),
        );

        let result = tool
            .execute(json!({
                "summary": "Customer needs manual pricing confirmation",
                "reason": "Quote requires operator approval",
                "channel": "whatsapp",
                "conversation_id": "wamid-123",
                "customer_id": "+905551112233"
            }))
            .await
            .unwrap();

        assert!(result.success);
        let receipt: HumanHandoffReceipt = serde_json::from_str(&result.output).unwrap();
        assert_eq!(receipt.target, "operator-inbox");

        let saved = std::fs::read_to_string(receipt.storage_path).unwrap();
        let request: HumanHandoffRequest = serde_json::from_str(&saved).unwrap();
        assert_eq!(request.channel.as_deref(), Some("whatsapp"));
        assert_eq!(request.business.slug.as_deref(), Some("north-star-dental"));
    }

    #[tokio::test]
    async fn execute_returns_error_when_disabled() {
        let tool = HumanHandoffTool::new(
            HumanHandoffConfig::default(),
            test_business_context(),
            PathBuf::from("/tmp"),
        );

        let result = tool
            .execute(json!({
                "summary": "Need operator review",
                "reason": "Outside supported policy"
            }))
            .await
            .unwrap();

        assert!(!result.success);
        assert!(result.error.unwrap().contains("disabled"));
    }
}
