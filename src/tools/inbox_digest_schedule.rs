use super::traits::{Tool, ToolResult};
use crate::config::Config;
use crate::cron::{add_agent_job, DeliveryConfig, Schedule, SessionTarget};
use crate::security::SecurityPolicy;
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;

pub struct InboxDigestScheduleTool {
    config: Arc<Config>,
    security: Arc<SecurityPolicy>,
}

impl InboxDigestScheduleTool {
    pub fn new(config: Arc<Config>, security: Arc<SecurityPolicy>) -> Self {
        Self { config, security }
    }
}

#[async_trait]
impl Tool for InboxDigestScheduleTool {
    fn name(&self) -> &str {
        "inbox_digest_schedule"
    }

    fn description(&self) -> &str {
        "Create a daily cron job that generates inbox KPI digest for operators."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "name": {"type": "string", "description": "Optional cron job name"},
                "hour": {"type": "integer", "description": "Digest hour (0-23, default: 9)"},
                "minute": {"type": "integer", "description": "Digest minute (0-59, default: 0)"},
                "tz": {"type": "string", "description": "Optional timezone override, defaults to business timezone"},
                "delivery": {"type": "object", "description": "Optional cron delivery config"},
                "fallback_delivery": {
                    "type": "object",
                    "description": "Optional fallback delivery. Example: {\"channel\":\"telegram\",\"to\":\"12345\"}"
                },
                "session_target": {"type": "string", "enum": ["isolated", "main"], "description": "Cron agent session target (default: isolated)"}
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if !self.config.cron.enabled {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("cron is disabled by config (cron.enabled=false)".to_string()),
            });
        }

        if !self.security.can_act() {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("Security policy: read-only mode".to_string()),
            });
        }
        if !self.security.record_action() {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("Rate limit exceeded: action budget exhausted".to_string()),
            });
        }

        let hour = args
            .get("hour")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(9);
        let minute = args
            .get("minute")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if hour > 23 || minute > 59 {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("Invalid time: 'hour' must be 0-23 and 'minute' must be 0-59".into()),
            });
        }

        let tz = args
            .get("tz")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .or_else(|| self.config.business.timezone.clone());

        let schedule = Schedule::Cron {
            expr: format!("{minute} {hour} * * *"),
            tz,
        };

        let name = args
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .or_else(|| Some("inbox-daily-digest".to_string()));

        let session_target = match args
            .get("session_target")
            .and_then(serde_json::Value::as_str)
        {
            Some("main") => SessionTarget::Main,
            _ => SessionTarget::Isolated,
        };

        let delivery = match args.get("delivery") {
            Some(value) => {
                let mut parsed = serde_json::from_value::<DeliveryConfig>(value.clone())?;
                if let Some(fallback) = args.get("fallback_delivery") {
                    let fallback_channel = fallback
                        .get("channel")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    let fallback_to = fallback
                        .get("to")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    parsed.fallback_channel = fallback_channel;
                    parsed.fallback_to = fallback_to;
                }
                Some(parsed)
            }
            None => None,
        };

        let prompt = "Generate the daily inbox KPI digest for operators. Call `inbox_daily_digest` first and return the exact digest text. If delivery is configured, send the same digest via configured channel and keep wording concise.";

        match add_agent_job(
            &self.config,
            name,
            schedule,
            prompt,
            session_target,
            None,
            delivery,
            false,
        ) {
            Ok(job) => Ok(ToolResult {
                success: true,
                output: serde_json::to_string_pretty(&json!({
                    "id": job.id,
                    "name": job.name,
                    "job_type": job.job_type,
                    "schedule": job.schedule,
                    "next_run": job.next_run,
                    "enabled": job.enabled,
                }))?,
                error: None,
            }),
            Err(error) => Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(error.to_string()),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use tempfile::TempDir;

    fn test_config(tmp: &TempDir) -> Arc<Config> {
        let config = Config {
            workspace_dir: tmp.path().join("workspace"),
            config_path: tmp.path().join("config.toml"),
            ..Config::default()
        };
        std::fs::create_dir_all(&config.workspace_dir).unwrap();
        Arc::new(config)
    }

    #[tokio::test]
    async fn creates_default_daily_digest_job() {
        let tmp = TempDir::new().unwrap();
        let cfg = test_config(&tmp);
        let security = Arc::new(SecurityPolicy::from_config(
            &cfg.autonomy,
            &cfg.workspace_dir,
        ));
        let tool = InboxDigestScheduleTool::new(cfg.clone(), security);

        let result = tool.execute(json!({})).await.unwrap();
        assert!(result.success, "{:?}", result.error);

        let parsed: serde_json::Value = serde_json::from_str(&result.output).unwrap();
        assert_eq!(parsed["job_type"], "agent");
        assert_eq!(parsed["enabled"], true);
    }

    #[tokio::test]
    async fn supports_fallback_delivery_fields() {
        let tmp = TempDir::new().unwrap();
        let cfg = test_config(&tmp);
        let security = Arc::new(SecurityPolicy::from_config(
            &cfg.autonomy,
            &cfg.workspace_dir,
        ));
        let tool = InboxDigestScheduleTool::new(cfg.clone(), security);

        let result = tool
            .execute(json!({
                "delivery": {
                    "mode": "announce",
                    "channel": "whatsapp",
                    "to": "+900000000000",
                    "best_effort": true
                },
                "fallback_delivery": {
                    "channel": "telegram",
                    "to": "123456"
                }
            }))
            .await
            .unwrap();

        assert!(result.success, "{:?}", result.error);
        let parsed: serde_json::Value = serde_json::from_str(&result.output).unwrap();
        assert!(parsed["id"].is_string());
    }
}
