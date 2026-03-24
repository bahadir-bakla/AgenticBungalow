use crate::config::BusinessRuntimeContext;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HumanHandoffPriority {
    Low,
    #[default]
    Normal,
    High,
    Urgent,
}

impl HumanHandoffPriority {
    pub fn parse(value: Option<&str>) -> Result<Self> {
        match value.unwrap_or("normal").trim() {
            "low" => Ok(Self::Low),
            "normal" | "" => Ok(Self::Normal),
            "high" => Ok(Self::High),
            "urgent" => Ok(Self::Urgent),
            other => anyhow::bail!(
                "Invalid handoff priority '{other}'. Expected one of: low, normal, high, urgent"
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandoffBusinessIdentity {
    pub id: Option<String>,
    pub slug: Option<String>,
    pub name: Option<String>,
}

impl From<&BusinessRuntimeContext> for HandoffBusinessIdentity {
    fn from(value: &BusinessRuntimeContext) -> Self {
        Self {
            id: value.id.clone(),
            slug: value.slug.clone(),
            name: value.name.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HumanHandoffRequest {
    pub request_id: String,
    pub created_at: DateTime<Utc>,
    pub status: String,
    pub target: String,
    pub priority: HumanHandoffPriority,
    pub requested_by: String,
    pub business: HandoffBusinessIdentity,
    pub channel: Option<String>,
    pub conversation_id: Option<String>,
    pub customer_id: Option<String>,
    pub customer_message: Option<String>,
    pub summary: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HumanHandoffDetails {
    pub target: String,
    pub priority: HumanHandoffPriority,
    pub channel: Option<String>,
    pub conversation_id: Option<String>,
    pub customer_id: Option<String>,
    pub customer_message: Option<String>,
    pub summary: String,
    pub reason: String,
}

impl HumanHandoffRequest {
    pub fn new(business_context: &BusinessRuntimeContext, details: HumanHandoffDetails) -> Self {
        Self {
            request_id: Uuid::new_v4().to_string(),
            created_at: Utc::now(),
            status: "requested".into(),
            target: details.target,
            priority: details.priority,
            requested_by: "zeroclaw_agent".into(),
            business: HandoffBusinessIdentity::from(business_context),
            channel: details.channel,
            conversation_id: details.conversation_id,
            customer_id: details.customer_id,
            customer_message: details.customer_message,
            summary: details.summary,
            reason: details.reason,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HumanHandoffReceipt {
    pub request_id: String,
    pub created_at: DateTime<Utc>,
    pub status: String,
    pub target: String,
    pub priority: HumanHandoffPriority,
    pub storage_path: String,
}

impl HumanHandoffReceipt {
    pub fn from_request(request: &HumanHandoffRequest, storage_path: &Path) -> Self {
        Self {
            request_id: request.request_id.clone(),
            created_at: request.created_at,
            status: request.status.clone(),
            target: request.target.clone(),
            priority: request.priority,
            storage_path: storage_path.display().to_string(),
        }
    }
}

pub fn handoff_storage_dir(workspace_dir: &Path) -> PathBuf {
    workspace_dir.join("handoffs")
}

pub fn persist_handoff_request(
    workspace_dir: &Path,
    request: &HumanHandoffRequest,
) -> Result<PathBuf> {
    let handoff_dir = handoff_storage_dir(workspace_dir);
    std::fs::create_dir_all(&handoff_dir).with_context(|| {
        format!(
            "Failed to create handoff directory: {}",
            handoff_dir.display()
        )
    })?;

    let file_name = format!(
        "{}_{}.json",
        request.created_at.format("%Y%m%dT%H%M%SZ"),
        request.request_id
    );
    let output_path = handoff_dir.join(file_name);
    let payload = serde_json::to_vec_pretty(request)?;
    std::fs::write(&output_path, payload)
        .with_context(|| format!("Failed to write handoff request: {}", output_path.display()))?;

    Ok(output_path)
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
    fn priority_parser_defaults_to_normal() {
        assert_eq!(
            HumanHandoffPriority::parse(None).unwrap(),
            HumanHandoffPriority::Normal
        );
        assert_eq!(
            HumanHandoffPriority::parse(Some("high")).unwrap(),
            HumanHandoffPriority::High
        );
    }

    #[test]
    fn persist_handoff_request_writes_json_file() {
        let tmp = TempDir::new().unwrap();
        let request = HumanHandoffRequest::new(
            &test_business_context(),
            HumanHandoffDetails {
                target: "operator-inbox".into(),
                priority: HumanHandoffPriority::High,
                channel: Some("whatsapp".into()),
                conversation_id: Some("wamid-1".into()),
                customer_id: Some("customer-42".into()),
                customer_message: Some("Need pricing clarification".into()),
                summary: "Customer needs a manual quote review".into(),
                reason: "Unsupported pricing exception".into(),
            },
        );

        let path = persist_handoff_request(tmp.path(), &request).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        let parsed: HumanHandoffRequest = serde_json::from_str(&saved).unwrap();

        assert_eq!(parsed.request_id, request.request_id);
        assert_eq!(parsed.business.slug.as_deref(), Some("north-star-dental"));
        assert_eq!(parsed.target, "operator-inbox");
    }

    #[test]
    fn receipt_uses_saved_path() {
        let request = HumanHandoffRequest::new(
            &test_business_context(),
            HumanHandoffDetails {
                target: "operator-inbox".into(),
                priority: HumanHandoffPriority::Normal,
                channel: None,
                conversation_id: None,
                customer_id: None,
                customer_message: None,
                summary: "Need manual follow-up".into(),
                reason: "Policy exception".into(),
            },
        );
        let path = PathBuf::from("/tmp/handoffs/request.json");
        let receipt = HumanHandoffReceipt::from_request(&request, &path);

        assert_eq!(receipt.request_id, request.request_id);
        assert_eq!(receipt.storage_path, "/tmp/handoffs/request.json");
    }
}
