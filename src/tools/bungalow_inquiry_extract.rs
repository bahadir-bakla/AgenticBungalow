use super::traits::{Tool, ToolResult};
use async_trait::async_trait;
use chrono::{Datelike, NaiveDate, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Serialize)]
struct ExtractionResult {
    check_in: Option<String>,
    check_out: Option<String>,
    guests: Option<u32>,
    nights: Option<i64>,
    confidence: f32,
    missing_fields: Vec<String>,
    follow_up_question: Option<String>,
}

pub struct BungalowInquiryExtractTool;

impl BungalowInquiryExtractTool {
    pub fn new() -> Self {
        Self
    }
}

fn parse_iso_like_dates(message: &str) -> Vec<NaiveDate> {
    let mut dates = Vec::new();
    let patterns = [
        (
            Regex::new(r"\b(\d{4})-(\d{1,2})-(\d{1,2})\b").unwrap(),
            1,
            2,
            3,
        ),
        (
            Regex::new(r"\b(\d{1,2})\.(\d{1,2})\.(\d{4})\b").unwrap(),
            3,
            2,
            1,
        ),
        (
            Regex::new(r"\b(\d{1,2})/(\d{1,2})/(\d{4})\b").unwrap(),
            3,
            2,
            1,
        ),
    ];

    for (regex, y_idx, m_idx, d_idx) in patterns {
        for cap in regex.captures_iter(message) {
            let year = cap.get(y_idx).and_then(|m| m.as_str().parse::<i32>().ok());
            let month = cap.get(m_idx).and_then(|m| m.as_str().parse::<u32>().ok());
            let day = cap.get(d_idx).and_then(|m| m.as_str().parse::<u32>().ok());
            if let (Some(y), Some(m), Some(d)) = (year, month, day) {
                if let Some(date) = NaiveDate::from_ymd_opt(y, m, d) {
                    dates.push(date);
                }
            }
        }
    }

    dates.sort_unstable();
    dates.dedup();
    dates
}

fn month_name_to_number(token: &str) -> Option<u32> {
    match token {
        "ocak" => Some(1),
        "subat" => Some(2),
        "mart" => Some(3),
        "nisan" => Some(4),
        "mayis" => Some(5),
        "haziran" => Some(6),
        "temmuz" => Some(7),
        "agustos" => Some(8),
        "eylul" => Some(9),
        "ekim" => Some(10),
        "kasim" => Some(11),
        "aralik" => Some(12),
        _ => None,
    }
}

fn parse_text_month_dates(message: &str, current_year: i32) -> Vec<NaiveDate> {
    let mut dates = Vec::new();
    let regex = Regex::new(
        r"(?i)\b(\d{1,2})\s+(ocak|subat|mart|nisan|mayis|haziran|temmuz|agustos|eylul|ekim|kasim|aralik)(?:\s+(\d{4}))?\b",
    )
    .unwrap();

    for cap in regex.captures_iter(message) {
        let day = cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok());
        let month = cap
            .get(2)
            .map(|m| m.as_str().to_ascii_lowercase())
            .and_then(|m| month_name_to_number(&m));
        let year = cap
            .get(3)
            .and_then(|m| m.as_str().parse::<i32>().ok())
            .unwrap_or(current_year);

        if let (Some(d), Some(m)) = (day, month) {
            if let Some(date) = NaiveDate::from_ymd_opt(year, m, d) {
                dates.push(date);
            }
        }
    }

    dates
}

fn extract_guests(message: &str) -> Option<u32> {
    let patterns = [
        Regex::new(r"(?i)\b(\d{1,2})\s*(kisi|kisilik|misafir|guest|adult|yetiskin)\b").unwrap(),
        Regex::new(r"(?i)\b(\d{1,2})\s*(pax)\b").unwrap(),
    ];

    for regex in patterns {
        if let Some(cap) = regex.captures(message) {
            if let Some(value) = cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok()) {
                return Some(value.clamp(1, 30));
            }
        }
    }

    None
}

fn extract_explicit_dates(
    message: &str,
    dates: &[NaiveDate],
) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let lower = message.to_ascii_lowercase();
    let has_checkin_hint = ["giris", "checkin", "check-in", "arrival"]
        .iter()
        .any(|hint| lower.contains(hint));
    let has_checkout_hint = ["cikis", "checkout", "check-out", "departure"]
        .iter()
        .any(|hint| lower.contains(hint));

    if dates.is_empty() {
        return (None, None);
    }

    if dates.len() >= 2 {
        if has_checkin_hint || has_checkout_hint {
            return (Some(dates[0]), Some(dates[1]));
        }
        return (Some(dates[0]), Some(dates[1]));
    }

    (Some(dates[0]), None)
}

fn build_follow_up(
    check_in: Option<NaiveDate>,
    check_out: Option<NaiveDate>,
    guests: Option<u32>,
) -> Option<String> {
    match (check_in, check_out, guests) {
        (None, None, None) => Some(
            "Tabii, hemen kontrol edeyim. Giris-cikis tarihinizi ve kisi sayisini paylasir misiniz?"
                .into(),
        ),
        (Some(_), None, None) | (None, Some(_), None) => Some(
            "Tesekkurler. Net kontrol icin hem giris-cikis tarihini hem de kisi sayisini yazabilir misiniz?"
                .into(),
        ),
        (Some(_), None, Some(_)) | (None, Some(_), Some(_)) => {
            Some("Harika, kisi sayisini aldim. Cikis tarihinizi de paylasabilir misiniz?".into())
        }
        (None, None, Some(_)) => {
            Some("Tesekkurler. Uygunluk icin giris ve cikis tarihinizi de paylasir misiniz?".into())
        }
        (Some(_), Some(_), None) => {
            Some("Tarihler tamam. Kac kisi konaklayacaksiniz?".into())
        }
        _ => None,
    }
}

fn confidence_score(
    check_in: Option<NaiveDate>,
    check_out: Option<NaiveDate>,
    guests: Option<u32>,
) -> f32 {
    let mut score = 0.2_f32;
    if check_in.is_some() {
        score += 0.3;
    }
    if check_out.is_some() {
        score += 0.3;
    }
    if guests.is_some() {
        score += 0.2;
    }
    score.min(1.0)
}

#[async_trait]
impl Tool for BungalowInquiryExtractTool {
    fn name(&self) -> &str {
        "bungalow_inquiry_extract"
    }

    fn description(&self) -> &str {
        "Extract reservation intent fields (check-in, check-out, guests) from a customer WhatsApp message."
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
                "today": {
                    "type": "string",
                    "description": "Optional current date in YYYY-MM-DD for deterministic parsing"
                }
            },
            "required": ["message"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let message = args
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Missing 'message' parameter"))?;

        let today = args
            .get("today")
            .and_then(serde_json::Value::as_str)
            .and_then(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok())
            .unwrap_or_else(|| Utc::now().date_naive());

        let mut all_dates = parse_iso_like_dates(message);
        all_dates.extend(parse_text_month_dates(message, today.year()));
        all_dates.sort_unstable();
        all_dates.dedup();

        let (check_in, mut check_out) = extract_explicit_dates(message, &all_dates);
        let guests = extract_guests(message);

        if let (Some(start), Some(end)) = (check_in, check_out) {
            if end <= start {
                check_out = None;
            }
        }

        let nights = match (check_in, check_out) {
            (Some(start), Some(end)) => Some((end - start).num_days()),
            _ => None,
        };

        let mut missing_fields = Vec::new();
        if check_in.is_none() {
            missing_fields.push("check_in".to_string());
        }
        if check_out.is_none() {
            missing_fields.push("check_out".to_string());
        }
        if guests.is_none() {
            missing_fields.push("guests".to_string());
        }

        let result = ExtractionResult {
            check_in: check_in.map(|date| date.to_string()),
            check_out: check_out.map(|date| date.to_string()),
            guests,
            nights,
            confidence: confidence_score(check_in, check_out, guests),
            follow_up_question: build_follow_up(check_in, check_out, guests),
            missing_fields,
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

    fn fixture_cases() -> Vec<serde_json::Value> {
        serde_json::from_str(include_str!("fixtures/bungalow_inquiry_cases.json")).unwrap()
    }

    #[tokio::test]
    async fn extracts_basic_fields_from_message() {
        let tool = BungalowInquiryExtractTool::new();
        let result = tool
            .execute(json!({
                "message": "10.03.2026 giris 12.03.2026 cikis 2 kisi",
                "today": "2026-03-01"
            }))
            .await
            .unwrap();

        assert!(result.success);
        let parsed: serde_json::Value = serde_json::from_str(&result.output).unwrap();
        assert_eq!(parsed["check_in"], "2026-03-10");
        assert_eq!(parsed["check_out"], "2026-03-12");
        assert_eq!(parsed["guests"], 2);
        assert_eq!(parsed["missing_fields"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn suggests_follow_up_when_fields_missing() {
        let tool = BungalowInquiryExtractTool::new();
        let result = tool
            .execute(json!({
                "message": "haftaya musaitlik var mi",
                "today": "2026-03-01"
            }))
            .await
            .unwrap();

        assert!(result.success);
        let parsed: serde_json::Value = serde_json::from_str(&result.output).unwrap();
        assert!(parsed["follow_up_question"]
            .as_str()
            .unwrap()
            .contains("tarih"));
        assert!(parsed["missing_fields"].as_array().unwrap().len() >= 2);
    }

    #[tokio::test]
    async fn fixture_cases_match_expected_extraction() {
        let tool = BungalowInquiryExtractTool::new();

        for case in fixture_cases() {
            let name = case["name"].as_str().unwrap_or("unnamed_case");
            let message = case["message"].as_str().unwrap_or_default();
            let today = case["today"].as_str().unwrap_or("2026-01-01");

            let result = tool
                .execute(json!({
                    "message": message,
                    "today": today,
                }))
                .await
                .unwrap();

            assert!(result.success, "fixture failed: {name}");

            let parsed: serde_json::Value = serde_json::from_str(&result.output).unwrap();
            let expected = &case["expected"];

            assert_eq!(
                parsed["check_in"], expected["check_in"],
                "fixture {name}: check_in mismatch"
            );
            assert_eq!(
                parsed["check_out"], expected["check_out"],
                "fixture {name}: check_out mismatch"
            );
            assert_eq!(
                parsed["guests"], expected["guests"],
                "fixture {name}: guests mismatch"
            );
            assert_eq!(
                parsed["missing_fields"], expected["missing_fields"],
                "fixture {name}: missing_fields mismatch"
            );
        }
    }
}
