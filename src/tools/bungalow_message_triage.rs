use super::traits::{Tool, ToolResult};
use crate::business::inbox::triage_message;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Serialize)]
struct TriageResult {
    intent: String,
    priority: String,
    tags: Vec<String>,
    high_intent: bool,
    sla_target_minutes: u32,
    suggested_next_step: String,
    confidence: f32,
}

pub struct BungalowMessageTriageTool;

impl BungalowMessageTriageTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for BungalowMessageTriageTool {
    fn name(&self) -> &str {
        "bungalow_message_triage"
    }

    fn description(&self) -> &str {
        "Classify inbound WhatsApp/Instagram messages into operational tags and priority for bungalow inbox triage."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "message": {
                    "type": "string",
                    "description": "Incoming customer message text"
                },
                "channel": {
                    "type": "string",
                    "description": "Optional source channel (whatsapp|instagram|other)"
                },
                "minutes_since_last_reply": {
                    "type": "integer",
                    "description": "Optional elapsed minutes since the customer last received a response"
                }
            },
            "required": ["message"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let raw = args
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Missing 'message' parameter"))?;
        let channel = args
            .get("channel")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_ascii_lowercase();
        let waited = args
            .get("minutes_since_last_reply")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let triage = triage_message(raw, &channel, waited);

        let result = TriageResult {
            intent: triage.intent,
            priority: triage.priority.as_str().to_string(),
            tags: triage.tags,
            high_intent: triage.high_intent,
            sla_target_minutes: triage.sla_target_minutes,
            suggested_next_step: triage.suggested_next_step,
            confidence: triage.confidence,
        };

        Ok(ToolResult {
            success: true,
            output: serde_json::to_string_pretty(&result)?,
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn classifies_high_intent_reservation() {
        let tool = BungalowMessageTriageTool::new();
        let result = tool
            .execute(json!({
                "message": "10.03.2026 giris 12.03.2026 cikis 2 kisi fiyat alabilir miyim",
                "channel": "whatsapp"
            }))
            .await
            .unwrap();

        let parsed: serde_json::Value = serde_json::from_str(&result.output).unwrap();
        assert_eq!(parsed["intent"], "reservation_inquiry");
        assert_eq!(parsed["priority"], "high");
        assert_eq!(parsed["high_intent"], true);
    }

    #[tokio::test]
    async fn escalates_stale_conversation_priority() {
        let tool = BungalowMessageTriageTool::new();
        let result = tool
            .execute(json!({
                "message": "merhaba bilgi alacaktim",
                "channel": "instagram",
                "minutes_since_last_reply": 16
            }))
            .await
            .unwrap();

        let parsed: serde_json::Value = serde_json::from_str(&result.output).unwrap();
        assert_eq!(parsed["priority"], "high");
        assert_eq!(parsed["sla_target_minutes"], 1);
    }
}
