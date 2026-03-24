use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxPriority {
    Low,
    Normal,
    High,
}

impl InboxPriority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone)]
pub struct InboxTriageOutcome {
    pub intent: String,
    pub priority: InboxPriority,
    pub tags: Vec<String>,
    pub high_intent: bool,
    pub sla_target_minutes: u32,
    pub suggested_next_step: String,
    pub confidence: f32,
}

fn has_any(message: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| message.contains(p))
}

fn has_date_like(message: &str) -> bool {
    static ISO_RE: OnceLock<Regex> = OnceLock::new();
    static LOCAL_RE: OnceLock<Regex> = OnceLock::new();
    ISO_RE
        .get_or_init(|| Regex::new(r"\b\d{4}-\d{1,2}-\d{1,2}\b").expect("valid regex"))
        .is_match(message)
        || LOCAL_RE
            .get_or_init(|| Regex::new(r"\b\d{1,2}[./]\d{1,2}[./]\d{2,4}\b").expect("valid regex"))
            .is_match(message)
}

fn has_guest_like(message: &str) -> bool {
    static GUEST_RE: OnceLock<Regex> = OnceLock::new();
    GUEST_RE
        .get_or_init(|| {
            Regex::new(r"(?i)\b\d{1,2}\s*(kisi|misafir|guest|adult|pax)\b").expect("valid regex")
        })
        .is_match(message)
}

fn has_budget_like(message: &str) -> bool {
    static BUDGET_RE: OnceLock<Regex> = OnceLock::new();
    BUDGET_RE
        .get_or_init(|| Regex::new(r"(?i)\b\d{3,6}\s*(tl|try)\b").expect("valid regex"))
        .is_match(message)
        || has_any(
            message,
            &["butce", "fiyat", "ucret", "indirim", "kampanya", "price"],
        )
}

pub fn triage_message(
    message: &str,
    channel: &str,
    minutes_since_last_reply: u64,
) -> InboxTriageOutcome {
    let message = message.trim().to_ascii_lowercase();
    let channel = channel.trim().to_ascii_lowercase();

    let is_cancellation = has_any(
        &message,
        &["iptal", "cancel", "vazgectik", "ertele", "tarih degistir"],
    );
    let is_reservation = has_any(
        &message,
        &[
            "rezervasyon",
            "booking",
            "musait",
            "uygunluk",
            "bos oda",
            "fiyat",
            "price",
        ],
    );
    let is_complaint = has_any(
        &message,
        &[
            "sikayet",
            "memnun degilim",
            "problem",
            "rezalet",
            "dolandir",
        ],
    );
    let is_payment = has_any(
        &message,
        &["odeme", "kapora", "havale", "eft", "iban", "invoice"],
    );

    let has_date = has_date_like(&message);
    let has_guests = has_guest_like(&message);
    let has_budget = has_budget_like(&message);
    let high_intent = (u8::from(has_date) + u8::from(has_guests) + u8::from(has_budget)) >= 2;

    let intent = if is_cancellation {
        "cancellation_or_change"
    } else if is_complaint {
        "complaint_or_risk"
    } else if is_payment {
        "payment_or_confirmation"
    } else if is_reservation || has_date || has_guests {
        "reservation_inquiry"
    } else {
        "general_question"
    }
    .to_string();

    let mut tags = vec![intent.clone()];
    if has_date {
        tags.push("has_date".into());
    }
    if has_guests {
        tags.push("has_guests".into());
    }
    if has_budget {
        tags.push("has_budget_or_price".into());
    }
    if high_intent {
        tags.push("high_intent".into());
    }
    if channel == "instagram" {
        tags.push("social_dm".into());
    }

    let (mut priority, mut sla_target_minutes, suggested_next_step, mut confidence): (
        InboxPriority,
        u32,
        String,
        f32,
    ) = match intent.as_str() {
        "complaint_or_risk" => (
            InboxPriority::High,
            2,
            "Acknowledge issue immediately, collect essentials, and route to operator if policy/risk is involved.".into(),
            0.8,
        ),
        "cancellation_or_change" => (
            InboxPriority::High,
            3,
            "Confirm booking details and apply cancellation/change policy; handoff only if exception needed.".into(),
            0.8,
        ),
        "payment_or_confirmation" => (
            InboxPriority::Normal,
            3,
            "Share payment confirmation steps and mark as pre-booking follow-up.".into(),
            0.75,
        ),
        "reservation_inquiry" if high_intent => (
            InboxPriority::High,
            3,
            "Run inquiry extraction, then inventory quote, and send pre-approval offer options.".into(),
            0.85,
        ),
        "reservation_inquiry" => (
            InboxPriority::Normal,
            5,
            "Ask missing reservation fields (check-in/check-out/guests) before quoting availability.".into(),
            0.75,
        ),
        _ => (
            InboxPriority::Low,
            10,
            "Send a concise FAQ-style reply and try to convert into reservation intent.".into(),
            0.65,
        ),
    };

    if minutes_since_last_reply >= 15 {
        priority = InboxPriority::High;
        sla_target_minutes = 1;
        confidence = confidence.max(0.9);
        tags.push("stale_conversation".into());
    }

    InboxTriageOutcome {
        intent,
        priority,
        tags,
        high_intent,
        sla_target_minutes,
        suggested_next_step,
        confidence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triage_high_intent_reservation() {
        let out = triage_message(
            "10.03.2026 giris 12.03.2026 cikis 2 kisi fiyat alabilir miyim",
            "whatsapp",
            0,
        );
        assert_eq!(out.intent, "reservation_inquiry");
        assert_eq!(out.priority, InboxPriority::High);
        assert!(out.high_intent);
    }

    #[test]
    fn triage_marks_stale_conversation_high() {
        let out = triage_message("merhaba", "instagram", 16);
        assert_eq!(out.priority, InboxPriority::High);
        assert_eq!(out.sla_target_minutes, 1);
        assert!(out.tags.iter().any(|tag| tag == "stale_conversation"));
    }
}
