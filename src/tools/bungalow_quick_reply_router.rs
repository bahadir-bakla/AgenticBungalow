use super::traits::{Tool, ToolResult};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Serialize)]
struct RouterResult {
    reply: String,
    template_key: String,
    needs_handoff: bool,
    handoff_payload_suggestion: Option<serde_json::Value>,
}

pub struct BungalowQuickReplyRouterTool;

impl BungalowQuickReplyRouterTool {
    pub fn new() -> Self {
        Self
    }
}

fn format_options(options: &[serde_json::Value]) -> Option<String> {
    if options.is_empty() {
        return None;
    }

    let mut labels = Vec::new();
    for opt in options.iter().take(2) {
        let unit = opt
            .get("unit_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Secenek");
        let price = opt
            .get("nightly_price")
            .and_then(serde_json::Value::as_f64)
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "fiyat bilgisi yok".to_string());
        let currency = opt
            .get("currency")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("TRY");
        labels.push(format!("{unit} ({price} {currency}/gece)"));
    }

    Some(labels.join(", "))
}

#[async_trait]
impl Tool for BungalowQuickReplyRouterTool {
    fn name(&self) -> &str {
        "bungalow_quick_reply_router"
    }

    fn description(&self) -> &str {
        "Route triaged reservation conversations to fast response templates for WhatsApp and Instagram."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "intent": {
                    "type": "string",
                    "description": "Intent from bungalow_message_triage"
                },
                "customer_name": {
                    "type": "string",
                    "description": "Optional customer name for personalization"
                },
                "check_in": {
                    "type": "string",
                    "description": "Optional extracted check-in date"
                },
                "check_out": {
                    "type": "string",
                    "description": "Optional extracted check-out date"
                },
                "guests": {
                    "type": "integer",
                    "description": "Optional extracted guest count"
                },
                "missing_fields": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Missing fields from bungalow_inquiry_extract"
                },
                "follow_up_question": {
                    "type": "string",
                    "description": "Follow-up question suggested by extractor"
                },
                "options": {
                    "type": "array",
                    "items": {"type": "object"},
                    "description": "Inventory options from bungalow_inventory_report"
                },
                "escalation_reason": {
                    "type": "string",
                    "description": "Optional reason when a manual exception is needed"
                },
                "channel": {
                    "type": "string",
                    "description": "Optional source channel"
                },
                "conversation_id": {
                    "type": "string",
                    "description": "Optional conversation identifier"
                },
                "customer_id": {
                    "type": "string",
                    "description": "Optional customer identity"
                },
                "customer_message": {
                    "type": "string",
                    "description": "Optional latest customer message"
                }
            },
            "required": ["intent"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let intent = args
            .get("intent")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("general_question");
        let customer_name = args
            .get("customer_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Merhaba");

        let check_in = args.get("check_in").and_then(serde_json::Value::as_str);
        let check_out = args.get("check_out").and_then(serde_json::Value::as_str);
        let guests = args.get("guests").and_then(serde_json::Value::as_u64);

        let missing_fields = args
            .get("missing_fields")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        let follow_up = args
            .get("follow_up_question")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Giris-cikis tarihini ve kisi sayisini paylasir misiniz?");

        let options = args
            .get("options")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();

        let escalation_reason = args
            .get("escalation_reason")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty());

        let (template_key, reply, needs_handoff) = if escalation_reason.is_some() {
            (
                "manual_exception",
                "Talebinizi aldim. Bu konu icin yetkili ekipten onay alip en kisa surede net donus yapacagim.".to_string(),
                true,
            )
        } else if intent == "complaint_or_risk" {
            (
                "complaint_ack",
                "Yasadiginiz durum icin uzgunuz. Konuyu oncelikli olarak inceleyip hemen cozumle donuyoruz.".to_string(),
                true,
            )
        } else if intent == "cancellation_or_change" {
            (
                "cancellation_ack",
                format!("{customer_name}, iptal/degisiklik talebinizi isleme aliyorum. Yetkili arkadasimiz uzerinden detayli islem yapilacaktir."),
                true,
            )
        } else if intent == "payment_or_confirmation" {
            (
                "payment_info",
                format!("{customer_name}, odeme bildiriminizi aldik. Finans ekibimiz teyit ettiginde rezervasyonunuz guncellenecektir."),
                true, // Usually requires handoff to confirm payment
            )
        } else if intent == "general_question" {
            (
                "general_faq",
                format!("{customer_name}, sorunuz destek ekibimize iletilmistir. Dilerseniz hemen rezervasyon tarihlerinizi ve kisi sayisini yazabilirsiniz."),
                true,
            )
        } else if !missing_fields.is_empty() && intent == "reservation_inquiry" {
            (
                "missing_fields_followup",
                format!("{customer_name}, {follow_up}"),
                false,
            )
        } else if options.is_empty() {
            (
                "alternative_dates",
                "Istediginiz tarihlerde uygunluk goremedim. Su alternatifler uygun: <option-1>, <option-2>. Uygunsa on onay alalim.".to_string(),
                false,
            )
        } else {
            let options_text =
                format_options(&options).unwrap_or_else(|| "secenekler mevcut".to_string());
            let date_part = match (check_in, check_out, guests) {
                (Some(ci), Some(co), Some(g)) => {
                    format!("{ci} - {co} arasi {g} kisi icin")
                }
                _ => "talebiniz icin".to_string(),
            };
            (
                "options_available",
                format!(
                    "{customer_name}, {date_part} su seceneklerimiz uygun: {options_text}. Uygunsa on onayla ilerleyelim."
                ),
                false,
            )
        };

        let handoff_payload_suggestion = if needs_handoff {
            Some(json!({
                "summary": format!("Manual review required for intent={intent}"),
                "reason": escalation_reason.unwrap_or("Customer case requires operator handling"),
                "priority": if intent == "complaint_or_risk" { "high" } else { "normal" },
                "channel": args.get("channel").and_then(serde_json::Value::as_str).unwrap_or("unknown"),
                "conversation_id": args.get("conversation_id").and_then(serde_json::Value::as_str),
                "customer_id": args.get("customer_id").and_then(serde_json::Value::as_str),
                "customer_message": args.get("customer_message").and_then(serde_json::Value::as_str)
            }))
        } else {
            None
        };

        let result = RouterResult {
            reply,
            template_key: template_key.to_string(),
            needs_handoff,
            handoff_payload_suggestion,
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
    async fn returns_follow_up_when_fields_missing() {
        let tool = BungalowQuickReplyRouterTool::new();
        let out = tool
            .execute(json!({
                "intent": "reservation_inquiry",
                "customer_name": "Merhaba",
                "missing_fields": ["check_out"],
                "follow_up_question": "Cikis tarihinizi de paylasir misiniz?"
            }))
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out.output).unwrap();
        assert_eq!(parsed["template_key"], "missing_fields_followup");
        assert_eq!(parsed["needs_handoff"], false);
    }

    #[tokio::test]
    async fn builds_handoff_suggestion_for_exception() {
        let tool = BungalowQuickReplyRouterTool::new();
        let out = tool
            .execute(json!({
                "intent": "reservation_inquiry",
                "escalation_reason": "Manual discount requested",
                "channel": "whatsapp",
                "conversation_id": "wamid-1"
            }))
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out.output).unwrap();
        assert_eq!(parsed["needs_handoff"], true);
        assert!(parsed["handoff_payload_suggestion"].is_object());
    }
}
