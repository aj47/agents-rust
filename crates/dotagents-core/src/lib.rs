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

pub fn assistant_placeholder_response(content: &str) -> String {
    format!("MVP response: I heard `{content}`. Model integration is pending.")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceState {
    pub active: bool,
    pub muted: bool,
    pub sample_rate_hz: u32,
}

impl Default for VoiceState {
    fn default() -> Self {
        Self {
            active: false,
            muted: false,
            sample_rate_hz: 16_000,
        }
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
        self.sessions
            .write()
            .await
            .insert(session.id.clone(), session.clone());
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
        let assistant_content = assistant_placeholder_response(&content);
        self.append_user_turn_with_assistant(session_id, content, assistant_content)
            .await
    }

    pub async fn append_user_turn_with_assistant(
        &self,
        session_id: &str,
        user_content: String,
        assistant_content: String,
    ) -> Option<AgentTurn> {
        let mut sessions = self.sessions.write().await;
        let session = sessions.get_mut(session_id)?;
        let user_message = Message::new(Role::User, user_content);
        let assistant_message = Message::new(Role::Assistant, assistant_content);
        session.messages.push(user_message.clone());
        session.messages.push(assistant_message.clone());
        session.state = SessionState::Idle;
        session.updated_at = Utc::now();
        Some(AgentTurn {
            user_message,
            assistant_message,
            session: session.clone(),
        })
    }

    pub async fn set_voice_active(&self, session_id: &str, active: bool) -> Option<Conversation> {
        let mut sessions = self.sessions.write().await;
        let session = sessions.get_mut(session_id)?;
        session.voice.active = active;
        session.state = if active {
            SessionState::Listening
        } else {
            SessionState::Idle
        };
        session.updated_at = Utc::now();
        Some(session.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_lists_and_reads_sessions() {
        let store = SessionStore::new();
        let first = store.create_session("first").await;
        let second = store.create_session("second").await;
        store
            .append_user_turn(&first.id, "ping".into())
            .await
            .unwrap();

        let sessions = store.list_sessions().await;
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].id, first.id);
        assert_eq!(sessions[1].id, second.id);
        assert_eq!(store.get_session(&first.id).await.unwrap().title, "first");
    }

    #[tokio::test]
    async fn appends_user_turn_and_assistant_placeholder() {
        let store = SessionStore::new();
        let session = store.create_session("test").await;
        let turn = store
            .append_user_turn(&session.id, "hello".into())
            .await
            .unwrap();

        assert_eq!(turn.user_message.role, Role::User);
        assert_eq!(turn.assistant_message.role, Role::Assistant);
        assert_eq!(turn.session.messages.len(), 2);
        assert_eq!(
            turn.assistant_message.content,
            assistant_placeholder_response("hello")
        );
    }

    #[tokio::test]
    async fn appends_user_turn_with_runtime_assistant_content() {
        let store = SessionStore::new();
        let session = store.create_session("test").await;
        let turn = store
            .append_user_turn_with_assistant(&session.id, "hello".into(), "runtime output".into())
            .await
            .unwrap();

        assert_eq!(turn.user_message.role, Role::User);
        assert_eq!(turn.assistant_message.role, Role::Assistant);
        assert_eq!(turn.assistant_message.content, "runtime output");
        assert_eq!(turn.session.messages.len(), 2);
    }

    #[tokio::test]
    async fn toggles_voice_state_and_default_values() {
        let default_voice = VoiceState::default();
        assert!(!default_voice.active);
        assert!(!default_voice.muted);
        assert_eq!(default_voice.sample_rate_hz, 16_000);

        let store = SessionStore::new();
        let session = store.create_session("voice").await;

        let listening = store.set_voice_active(&session.id, true).await.unwrap();
        assert!(listening.voice.active);
        assert_eq!(listening.state, SessionState::Listening);

        let idle = store.set_voice_active(&session.id, false).await.unwrap();
        assert!(!idle.voice.active);
        assert_eq!(idle.state, SessionState::Idle);
    }

    #[tokio::test]
    async fn missing_session_mutations_return_none() {
        let store = SessionStore::new();

        assert!(store.get_session("missing").await.is_none());
        assert!(store
            .append_user_turn("missing", "hello".into())
            .await
            .is_none());
        assert!(store
            .append_user_turn_with_assistant("missing", "hello".into(), "runtime".into())
            .await
            .is_none());
        assert!(store.set_voice_active("missing", true).await.is_none());
    }
}
