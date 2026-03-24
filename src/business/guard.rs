use chrono::{DateTime, Timelike, Utc};
use chrono_tz::Tz;
use regex::Regex;
use std::sync::OnceLock;

const QUIET_HOURS_START: u32 = 23;
const QUIET_HOURS_END: u32 = 8;
const MAX_REPLIES_PER_WINDOW: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardReason {
    NightMode,
    RateLimited,
    Spam,
}

impl GuardReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NightMode => "night_mode",
            Self::RateLimited => "rate_limited",
            Self::Spam => "spam_detected",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AutoReplyGuardOutcome {
    pub allow_llm: bool,
    pub reason: Option<GuardReason>,
    pub safe_reply: Option<String>,
}

fn spam_regex() -> &'static Regex {
    static SPAM_RE: OnceLock<Regex> = OnceLock::new();
    SPAM_RE.get_or_init(|| {
        Regex::new(
            r"(?i)(adult|xxx|casino|free\s+money|guaranteed\s+income|loan\s+approved|http[s]?://\S{60,})",
        )
            .expect("valid spam regex")
    })
}

fn has_long_repeated_char_run(message: &str) -> bool {
    let mut prev: Option<char> = None;
    let mut run = 0_u32;
    for ch in message.chars() {
        if Some(ch) == prev {
            run += 1;
            if run >= 8 {
                return true;
            }
        } else {
            prev = Some(ch);
            run = 1;
        }
    }
    false
}

fn channel_supports_night_mode(channel: &str) -> bool {
    matches!(channel, "whatsapp" | "instagram")
}

pub fn resolve_local_hour(timezone: Option<&str>, now_utc: DateTime<Utc>) -> u32 {
    if let Some(tz_name) = timezone {
        if let Ok(tz) = tz_name.parse::<Tz>() {
            return now_utc.with_timezone(&tz).hour();
        }
    }
    12
}

fn is_quiet_hours(local_hour: u32) -> bool {
    !(QUIET_HOURS_END..QUIET_HOURS_START).contains(&local_hour)
}

pub fn evaluate_auto_reply_guard(
    message: &str,
    channel: &str,
    local_hour: u32,
    recent_reply_count: usize,
) -> AutoReplyGuardOutcome {
    let normalized_channel = channel.trim().to_ascii_lowercase();
    let lowered = message.trim().to_ascii_lowercase();

    if spam_regex().is_match(&lowered) || has_long_repeated_char_run(&lowered) {
        return AutoReplyGuardOutcome {
            allow_llm: false,
            reason: Some(GuardReason::Spam),
            safe_reply: None,
        };
    }

    if recent_reply_count >= MAX_REPLIES_PER_WINDOW {
        return AutoReplyGuardOutcome {
            allow_llm: false,
            reason: Some(GuardReason::RateLimited),
            safe_reply: Some(
                "Talebinizi aldim. Coklu mesaj akisinda siraya aldik; kisa sure icinde net cevapla donecegiz.".to_string(),
            ),
        };
    }

    if channel_supports_night_mode(&normalized_channel) && is_quiet_hours(local_hour) {
        return AutoReplyGuardOutcome {
            allow_llm: false,
            reason: Some(GuardReason::NightMode),
            safe_reply: Some(
                "Mesajinizi aldik. Gece vardiyasinda otomatik kayit olusturuldu; sabah ilk uygunlukta net donus yapacagiz.".to_string(),
            ),
        };
    }

    AutoReplyGuardOutcome {
        allow_llm: true,
        reason: None,
        safe_reply: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn resolve_local_hour_uses_timezone_when_valid() {
        let now = Utc.with_ymd_and_hms(2026, 3, 12, 20, 0, 0).unwrap();
        let hour = resolve_local_hour(Some("Europe/Istanbul"), now);
        assert_eq!(hour, 23);
    }

    #[test]
    fn resolve_local_hour_falls_back_to_midday_when_timezone_invalid() {
        let now = Utc.with_ymd_and_hms(2026, 3, 12, 20, 0, 0).unwrap();
        let hour = resolve_local_hour(Some("Invalid/Timezone"), now);
        assert_eq!(hour, 12);
    }

    #[test]
    fn guard_blocks_spam_messages() {
        let out = evaluate_auto_reply_guard(
            "FREE MONEY http://example.com/very-long-link",
            "whatsapp",
            12,
            0,
        );
        assert!(!out.allow_llm);
        assert_eq!(out.reason, Some(GuardReason::Spam));
        assert!(out.safe_reply.is_none());
    }

    #[test]
    fn guard_returns_night_mode_reply() {
        let out = evaluate_auto_reply_guard("Merhaba", "whatsapp", 23, 0);
        assert!(!out.allow_llm);
        assert_eq!(out.reason, Some(GuardReason::NightMode));
        assert!(out.safe_reply.is_some());
    }

    #[test]
    fn guard_rate_limits_busy_thread() {
        let out = evaluate_auto_reply_guard("fiyat bilgisi?", "whatsapp", 14, 7);
        assert!(!out.allow_llm);
        assert_eq!(out.reason, Some(GuardReason::RateLimited));
    }
}
