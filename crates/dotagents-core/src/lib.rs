use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::RwLock;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    System,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Idle,
    Listening,
    Thinking,
    Speaking,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub role: Role,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            role,
            content: content.into(),
            created_at: Utc::now(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceState {
    pub active: bool,
    pub muted: bool,
    pub sample_rate_hz: u32,
}

impl Default for VoiceState {
    fn default() -> Self {
        Self { active: false, muted: false, sample_rate_hz: 16_000 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub state: SessionState,
    pub voice: VoiceState,
    pub messages: Vec<Message>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Conversation {
    pub fn new(title: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            title: title.into(),
            state: SessionState::Idle,
            voice: VoiceState::default(),
            messages: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentTurn {
    pub user_message: Message,
    pub assistant_message: Message,
    pub session: Conversation,
}

#[derive(Clone, Default)]
pub struct SessionStore {
    sessions: Arc<RwLock<HashMap<String, Conversation>>>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn create_session(&self, title: impl Into<String>) -> Conversation {
        let session = Conversation::new(title);
        self.sessions.write().await.insert(session.id.clone(), session.clone());
        session
    }

    pub async fn list_sessions(&self) -> Vec<Conversation> {
        let mut sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
        sessions
    }

    pub async fn get_session(&self, session_id: &str) -> Option<Conversation> {
        self.sessions.read().await.get(session_id).cloned()
    }

    pub async fn append_user_turn(&self, session_id: &str, content: String) -> Option<AgentTurn> {
        let mut sessions = self.sessions.write().await;
        let session = sessions.get_mut(session_id)?;
        let user_message = Message::new(Role::User, content.clone());
        let assistant_message = Message::new(
            Role::Assistant,
            format!("MVP response: I heard `{content}`. Model integration is pending."),
        );
        session.messages.push(user_message.clone());
        session.messages.push(assistant_message.clone());
        session.state = SessionState::Idle;
        session.updated_at = Utc::now();
        Some(AgentTurn { user_message, assistant_message, session: session.clone() })
    }

    pub async fn set_voice_active(&self, session_id: &str, active: bool) -> Option<Conversation> {
        let mut sessions = self.sessions.write().await;
        let session = sessions.get_mut(session_id)?;
        session.voice.active = active;
        session.state = if active { SessionState::Listening } else { SessionState::Idle };
        session.updated_at = Utc::now();
        Some(session.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn appends_user_turn_and_assistant_placeholder() {
        let store = SessionStore::new();
        let session = store.create_session("test").await;
        let turn = store.append_user_turn(&session.id, "hello".into()).await.unwrap();

        assert_eq!(turn.user_message.role, Role::User);
        assert_eq!(turn.assistant_message.role, Role::Assistant);
        assert_eq!(turn.session.messages.len(), 2);
    }
}
