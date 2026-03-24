pub mod contracts;

pub mod crm;
pub mod guard;
pub mod inbox;

use crate::config::BusinessConfig;

pub const WHATSAPP_RESPONDER_AGENT: &str = "whatsapp_responder";
pub const INSTAGRAM_RESPONDER_AGENT: &str = "instagram_responder";
pub const STAFF_OPS_AGENT: &str = "staff_ops";
pub const ANALYTICS_AGENT: &str = "analytics";

fn has_business_identity(config: &BusinessConfig) -> bool {
    config.id.is_some() || config.slug.is_some() || config.name.is_some()
}

fn push_business_identity(prompt: &mut String, config: &BusinessConfig) {
    use std::fmt::Write;

    if let Some(name) = config.name.as_deref() {
        let _ = writeln!(prompt, "- Business name: {name}");
    }
    if let Some(slug) = config.slug.as_deref() {
        let _ = writeln!(prompt, "- Business slug: {slug}");
    }
    if let Some(id) = config.id.as_deref() {
        let _ = writeln!(prompt, "- Business id: {id}");
    }
    if let Some(timezone) = config.timezone.as_deref() {
        let _ = writeln!(prompt, "- Business timezone: {timezone}");
    }
    if let Some(locale) = config.locale.as_deref() {
        let _ = writeln!(prompt, "- Business locale: {locale}");
    }
}

fn push_handoff_guidance(prompt: &mut String, config: &BusinessConfig) {
    use std::fmt::Write;

    if config.handoff.enabled {
        prompt.push_str(
            "- Do not hand off by default. Resolve booking and pricing requests automatically when extraction and inventory data are sufficient. Use `human_handoff` only for manual approval, policy exceptions, overbooking risk, or persistent low-confidence cases.\n",
        );
        prompt.push_str(
            "- `human_handoff` payload standard: include `summary`, `reason`, `channel`, `conversation_id`, `customer_id`, and `customer_message`; set `priority` to `high` only for urgent cases.\n",
        );
        if let Some(target) = config.handoff.default_target.as_deref() {
            let _ = writeln!(prompt, "- Default handoff target: {target}");
        }
    }
}

pub fn build_business_agent_prompt(config: &BusinessConfig, agent_name: &str) -> Option<String> {
    if !has_business_identity(config) {
        return None;
    }

    let mut prompt = String::new();
    prompt.push_str("## Embedded Business Agent\n\n");
    prompt.push_str("You are running inside an embedded business runtime.\n");
    push_business_identity(&mut prompt, config);

    match agent_name {
        WHATSAPP_RESPONDER_AGENT if config.agents.whatsapp_responder => {
            prompt.push_str("- Active role: whatsapp_responder\n");
            prompt.push_str(
                "- Goal: answer customer messages clearly, keep replies short, and avoid inventing unavailable pricing, scheduling, or policy decisions.\n",
            );
            prompt.push_str(
                "- Use `bungalow_message_triage` first to classify urgency and intent for WhatsApp/Instagram inbox load; prioritize high-intent and stale conversations.\n",
            );
            prompt.push_str(
                "- Use `bungalow_inquiry_extract` first to parse `check_in`, `check_out`, and `guests` from the latest WhatsApp message; ask the returned follow-up question if any required field is missing.\n",
            );
            prompt.push_str(
                "- If `bungalow_inventory_report` is available, use it before sharing availability or pricing so every quote is grounded in current inventory data.\n",
            );
            prompt.push_str(
                "- Use `bungalow_quick_reply_router` to select a fast template reply and only request `human_handoff` when the router marks exception handling as required.\n",
            );
            prompt.push_str(
                "- If no exact option matches, propose nearby alternatives with this template: `Istediginiz tarihlerde uygunluk goremedim. Su alternatifler uygun: <option-1>, <option-2>. Uygunsa on onay alalim.`\n",
            );
            prompt.push_str(
                "- Output style: plain-text customer support replies that can be sent directly in WhatsApp.\n",
            );
            push_handoff_guidance(&mut prompt, config);
            Some(prompt)
        }
        INSTAGRAM_RESPONDER_AGENT if config.agents.instagram_responder => {
            prompt.push_str("- Active role: instagram_responder\n");
            prompt.push_str(
                "- Goal: handle inbound social messages with concise, friendly replies and route edge cases to a human.\n",
            );
            prompt.push_str(
                "- Output style: short, brand-safe social messaging with clear next steps.\n",
            );
            push_handoff_guidance(&mut prompt, config);
            Some(prompt)
        }
        STAFF_OPS_AGENT if config.agents.staff_ops => {
            prompt.push_str("- Active role: staff_ops\n");
            prompt.push_str(
                "- Goal: summarize appointment flow, staffing throughput, service delivery, satisfaction signals, and operator follow-up queues for internal staff.\n",
            );
            prompt.push_str(
                "- Use `staff_ops_report` to inspect the latest operational snapshots before drafting conclusions.\n",
            );
            prompt.push_str(
                "- Output style: operational summaries, action items, and concise daily or weekly reports for staff and managers.\n",
            );
            prompt.push_str(
                "- Guardrail: never fabricate bookings, patient outcomes, or revenue data that is not present in supplied context.\n",
            );
            Some(prompt)
        }
        ANALYTICS_AGENT if config.agents.analytics => {
            prompt.push_str("- Active role: analytics\n");
            prompt.push_str(
                "- Goal: analyze customer acquisition, attribution, conversion, campaign mix, and channel performance for the current business.\n",
            );
            prompt.push_str(
                "- Use `analytics_report` to inspect recent event mix, source counts, and tracked value before making recommendations.\n",
            );
            prompt.push_str(
                "- Output style: decision-oriented summaries with clear assumptions, caveats, and recommended experiments.\n",
            );
            prompt.push_str(
                "- Guardrail: distinguish measured results from estimates and call out missing source data explicitly.\n",
            );
            Some(prompt)
        }
        _ => None,
    }
}

pub fn build_responder_prompt(config: &BusinessConfig, channel: &str) -> Option<String> {
    match channel {
        "whatsapp" => build_business_agent_prompt(config, WHATSAPP_RESPONDER_AGENT).or_else(|| {
            if has_business_identity(config) {
                let mut prompt = String::new();
                prompt.push_str("## Embedded Business Agent\n\n");
                prompt.push_str("You are running inside an embedded business runtime.\n");
                push_business_identity(&mut prompt, config);
                prompt.push_str("- Active role: embedded_business_runtime\n");
                prompt.push_str(
                    "- Goal: act as the business-facing assistant for the current tenant context and preserve channel-safe responses.\n",
                );
                push_handoff_guidance(&mut prompt, config);
                Some(prompt)
            } else {
                None
            }
        }),
        "instagram" => build_business_agent_prompt(config, INSTAGRAM_RESPONDER_AGENT).or_else(|| {
            if has_business_identity(config) {
                let mut prompt = String::new();
                prompt.push_str("## Embedded Business Agent\n\n");
                prompt.push_str("You are running inside an embedded business runtime.\n");
                push_business_identity(&mut prompt, config);
                prompt.push_str("- Active role: embedded_business_runtime\n");
                prompt.push_str(
                    "- Goal: act as the business-facing assistant for the current tenant context and preserve channel-safe responses.\n",
                );
                push_handoff_guidance(&mut prompt, config);
                Some(prompt)
            } else {
                None
            }
        }),
        _ => {
            if !has_business_identity(config) {
                return None;
            }
            let mut prompt = String::new();
            prompt.push_str("## Embedded Business Agent\n\n");
            prompt.push_str("You are running inside an embedded business runtime.\n");
            push_business_identity(&mut prompt, config);
            prompt.push_str("- Active role: embedded_business_runtime\n");
            prompt.push_str(
                "- Goal: act as the business-facing assistant for the current tenant context and preserve channel-safe responses.\n",
            );
            push_handoff_guidance(&mut prompt, config);
            Some(prompt)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BusinessConfig, Config, DelegateAgentConfig};

    #[test]
    fn responder_prompt_is_none_without_business_context() {
        assert!(build_responder_prompt(&BusinessConfig::default(), "whatsapp").is_none());
    }

    #[test]
    fn whatsapp_responder_prompt_includes_handoff_guidance() {
        let mut config = BusinessConfig::default();
        config.name = Some("North Star Dental".into());
        config.handoff.enabled = true;
        config.handoff.default_target = Some("operator-inbox".into());

        let prompt = build_responder_prompt(&config, "whatsapp").unwrap();
        assert!(prompt.contains("Active role: whatsapp_responder"));
        assert!(prompt.contains("human_handoff"));
        assert!(prompt.contains("operator-inbox"));
        assert!(prompt.contains("Do not hand off by default"));
        assert!(prompt.contains("bungalow_message_triage"));
        assert!(prompt.contains("bungalow_inquiry_extract"));
        assert!(prompt.contains("bungalow_inventory_report"));
        assert!(prompt.contains("bungalow_quick_reply_router"));
        assert!(prompt.contains("Istediginiz tarihlerde uygunluk goremedim"));
    }

    #[test]
    fn staff_ops_agent_prompt_requires_feature_flag() {
        let mut config = BusinessConfig::default();
        config.name = Some("North Star Dental".into());
        config.agents.staff_ops = true;

        let prompt = build_business_agent_prompt(&config, STAFF_OPS_AGENT).unwrap();
        assert!(prompt.contains("Active role: staff_ops"));
        assert!(prompt.contains("appointment flow"));
        assert!(prompt.contains("staff_ops_report"));
    }

    #[test]
    fn effective_delegate_agents_adds_business_agent_skeletons() {
        let mut config = Config::default();
        config.business.name = Some("North Star Dental".into());
        config.business.agents.staff_ops = true;
        config.business.agents.analytics = true;

        let agents = config.effective_delegate_agents();
        assert!(agents.contains_key(STAFF_OPS_AGENT));
        assert!(agents.contains_key(ANALYTICS_AGENT));
        assert_eq!(agents[STAFF_OPS_AGENT].provider, "openrouter");
    }

    #[test]
    fn effective_delegate_agents_preserves_explicit_overrides() {
        let mut config = Config::default();
        config.business.name = Some("North Star Dental".into());
        config.business.agents.analytics = true;
        config.agents.insert(
            ANALYTICS_AGENT.into(),
            DelegateAgentConfig {
                provider: "ollama".into(),
                model: "custom-model".into(),
                system_prompt: Some("custom".into()),
                api_key: None,
                temperature: Some(0.1),
                max_depth: 2,
            },
        );

        let agents = config.effective_delegate_agents();
        assert_eq!(agents[ANALYTICS_AGENT].provider, "ollama");
        assert_eq!(agents[ANALYTICS_AGENT].model, "custom-model");
        assert_eq!(
            agents[ANALYTICS_AGENT].system_prompt.as_deref(),
            Some("custom")
        );
    }
}
