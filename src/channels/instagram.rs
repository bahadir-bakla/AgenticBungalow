use super::traits::{Channel, ChannelMessage, SendMessage};
use async_trait::async_trait;
use uuid::Uuid;

/// `Instagram` channel — uses Meta Instagram Messaging API.
///
/// This channel operates in webhook mode. Messages are received via the
/// gateway's `/instagram` endpoint and replies are sent through the Graph API.
pub struct InstagramChannel {
    access_token: String,
    account_id: String,
    verify_token: String,
    allowed_users: Vec<String>,
    client: reqwest::Client,
}

impl InstagramChannel {
    pub fn new(
        access_token: String,
        account_id: String,
        verify_token: String,
        allowed_users: Vec<String>,
    ) -> Self {
        Self {
            access_token,
            account_id,
            verify_token,
            allowed_users,
            client: reqwest::Client::new(),
        }
    }

    fn is_user_allowed(&self, user_id: &str) -> bool {
        self.allowed_users.iter().any(|u| u == "*" || u == user_id)
    }

    pub fn verify_token(&self) -> &str {
        &self.verify_token
    }

    pub fn parse_webhook_payload(&self, payload: &serde_json::Value) -> Vec<ChannelMessage> {
        let mut messages = Vec::new();

        let Some(entries) = payload.get("entry").and_then(|value| value.as_array()) else {
            return messages;
        };

        for entry in entries {
            let Some(messaging_events) = entry.get("messaging").and_then(|value| value.as_array())
            else {
                continue;
            };

            for event in messaging_events {
                let Some(sender) = event
                    .get("sender")
                    .and_then(|value| value.get("id"))
                    .and_then(|value| value.as_str())
                else {
                    continue;
                };

                if !self.is_user_allowed(sender) {
                    tracing::warn!(
                        "Instagram: ignoring message from unauthorized user: {sender}. Add to allowed_users in config.toml."
                    );
                    continue;
                }

                let Some(message) = event.get("message") else {
                    continue;
                };

                let content = if let Some(content_str) = message.get("text").and_then(|value| value.as_str()) {
                    content_str.to_owned()
                } else if message.get("attachments").is_some() {
                    "[MEDYA ALINDI: Müşteri sisteme bir fotoğraf, belge veya medya gönderdi. Kontrol ediniz.]".to_owned()
                } else {
                    tracing::debug!("Instagram: skipping non-text message from {sender}");
                    continue;
                };

                if content.is_empty()
                    || message.get("is_echo").and_then(|value| value.as_bool()) == Some(true)
                {
                    continue;
                }

                let id = message
                    .get("mid")
                    .and_then(|value| value.as_str())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let timestamp = event
                    .get("timestamp")
                    .and_then(|value| value.as_u64())
                    .unwrap_or_default();

                messages.push(ChannelMessage {
                    id,
                    sender: sender.to_owned(),
                    reply_target: sender.to_owned(),
                    content: content.to_owned(),
                    channel: "instagram".to_string(),
                    timestamp,
                });
            }
        }

        messages
    }
}

#[async_trait]
impl Channel for InstagramChannel {
    fn name(&self) -> &str {
        "instagram"
    }

    async fn send(&self, message: &SendMessage) -> anyhow::Result<()> {
        let url = format!(
            "https://graph.facebook.com/v18.0/{}/messages",
            self.account_id
        );
        let body = if let Some(ref media) = message.media_urls {
            if let Some(first_url) = media.first() {
                let attachment_type = if first_url.to_lowercase().ends_with(".mp4") { "video" } else { "image" };
                serde_json::json!({
                    "recipient": { "id": message.recipient },
                    "message": {
                        "attachment": {
                            "type": attachment_type,
                            "payload": { "url": first_url, "is_reusable": true }
                        }
                    }
                })
            } else {
                serde_json::json!({
                    "recipient": { "id": message.recipient },
                    "messaging_type": "RESPONSE",
                    "message": { "text": message.content }
                })
            }
        } else {
            serde_json::json!({
                "recipient": { "id": message.recipient },
                "messaging_type": "RESPONSE",
                "message": { "text": message.content }
            })
        };

        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.access_token)
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let error_body = resp.text().await.unwrap_or_default();
            tracing::error!("Instagram send failed: {status} - {error_body}");
            anyhow::bail!("Instagram API error: {status}");
        }

        Ok(())
    }

    async fn listen(&self, _tx: tokio::sync::mpsc::Sender<ChannelMessage>) -> anyhow::Result<()> {
        tracing::info!(
            "Instagram channel active (webhook mode). Configure Meta webhook to POST to /instagram."
        );

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        }
    }

    async fn health_check(&self) -> bool {
        let url = format!("https://graph.facebook.com/v18.0/{}", self.account_id);

        self.client
            .get(&url)
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map(|response| response.status().is_success())
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_channel() -> InstagramChannel {
        InstagramChannel::new(
            "test-token".into(),
            "17841400000000000".into(),
            "verify-me".into(),
            vec!["ig_user_1".into()],
        )
    }

    #[test]
    fn instagram_channel_name() {
        let channel = make_channel();
        assert_eq!(channel.name(), "instagram");
    }

    #[test]
    fn instagram_verify_token() {
        let channel = make_channel();
        assert_eq!(channel.verify_token(), "verify-me");
    }

    #[test]
    fn instagram_parse_valid_text_message() {
        let channel = make_channel();
        let payload = serde_json::json!({
            "object": "instagram",
            "entry": [{
                "messaging": [{
                    "sender": {"id": "ig_user_1"},
                    "recipient": {"id": "17841400000000000"},
                    "timestamp": 1_700_000_000_u64,
                    "message": {
                        "mid": "mid.1",
                        "text": "Merhaba"
                    }
                }]
            }]
        });

        let messages = channel.parse_webhook_payload(&payload);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].sender, "ig_user_1");
        assert_eq!(messages[0].reply_target, "ig_user_1");
        assert_eq!(messages[0].content, "Merhaba");
        assert_eq!(messages[0].channel, "instagram");
    }

    #[test]
    fn instagram_parse_unauthorized_user() {
        let channel = make_channel();
        let payload = serde_json::json!({
            "entry": [{
                "messaging": [{
                    "sender": {"id": "ig_user_x"},
                    "timestamp": 1_700_000_000_u64,
                    "message": {"text": "Spam"}
                }]
            }]
        });

        let messages = channel.parse_webhook_payload(&payload);
        assert!(messages.is_empty());
    }

    #[test]
    fn instagram_parse_skips_echo_and_non_text() {
        let channel = InstagramChannel::new(
            "tok".into(),
            "17841400000000000".into(),
            "ver".into(),
            vec!["*".into()],
        );
        let payload = serde_json::json!({
            "entry": [{
                "messaging": [
                    {
                        "sender": {"id": "ig_user_1"},
                        "timestamp": 1,
                        "message": {"is_echo": true, "text": "echo"}
                    },
                    {
                        "sender": {"id": "ig_user_2"},
                        "timestamp": 2,
                        "message": {"attachments": [{"type": "image"}]}
                    }
                ]
            }]
        });

        let messages = channel.parse_webhook_payload(&payload);
        assert_eq!(messages.len(), 1);
        assert!(messages[0].content.contains("[MEDYA ALINDI"));
    }
}
