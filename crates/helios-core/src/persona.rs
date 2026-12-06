//! The identity memory of a conversation (docs/PROJECTS.md §4): who the project's Agent is (name,
//! description, system prompt, profile picture) and what the user is called. It is one dialog per
//! collection, replaced whenever any of that changes.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::Helios;
use crate::auth::Caller;
use crate::gravity::{Agent, Identity, ItemKey};
use crate::memory::{Dialog, MemoryQuery, Picture, Snippet, Turn, slug};
use crate::runs::context::RunContext;

/// `dialog_id` of the identity memory in every collection.
pub const IDENTITY_DIALOG: &str = "identity";
/// Label of the identity dialog and of the Agent's picture.
pub const IDENTITY_LABEL: &str = "helios-identity";
/// How long a run waits for the identity to be stored before it goes on without.
const RUN_WAIT: Duration = Duration::from_secs(30);

/// The Agent as it introduces itself: its system prompt plus its name and the user's.
pub fn introduce(agent: &Agent, user: &Identity) -> Agent {
    let mut about = format!("## About you and the user\nYour name is {}.", agent.meta.name);
    if !agent.meta.description.trim().is_empty() {
        about.push_str(&format!(" {}", agent.meta.description.trim()));
    }
    if !user.username.trim().is_empty() {
        about.push_str(&format!("\nThe name of the user you are talking to is {}.", user.username.trim()));
    }
    let system_prompt = format!("{}\n\n{about}", agent.system_prompt.trim()).trim().to_string();
    Agent { system_prompt, ..agent.clone() }
}

/// Changes exactly when the identity memory has to be replaced.
fn fingerprint(agent: Option<&Agent>, username: &str) -> String {
    let mut hash = Sha256::new();
    let agent_parts = agent.map(|a| {
        [
            a.meta.id.as_str(),
            a.meta.name.as_str(),
            a.meta.description.as_str(),
            a.system_prompt.as_str(),
            a.image_path.as_deref().unwrap_or(""),
        ]
    });
    for part in agent_parts.into_iter().flatten().chain([username]) {
        hash.update(part.as_bytes());
        hash.update([0u8]);
    }
    hex::encode(hash.finalize())
}

fn identity_dialog(collection: &str, agent: Option<&Agent>, username: &str, picture: Option<Picture>) -> Dialog {
    let now = Utc::now();
    let turn = |content: String| Turn { speaker: "system".into(), content, timestamp: now };
    let mut turns = Vec::new();
    let mut labels = vec!["helios".to_string(), IDENTITY_LABEL.to_string()];
    let mut title = "Who you are talking to".to_string();
    if let Some(agent) = agent {
        title = format!("Identity of {}", agent.meta.name);
        labels.push(format!("agent:{}", slug(&agent.meta.name)));
        let mut text = format!("# Who you are\nYour name is {}.", agent.meta.name);
        if !agent.meta.description.trim().is_empty() {
            text.push_str(&format!("\n\n## Your description\n{}", agent.meta.description.trim()));
        }
        if !agent.system_prompt.trim().is_empty() {
            text.push_str(&format!("\n\n## Your system prompt\n{}", agent.system_prompt.trim()));
        }
        turns.push(turn(text));
    }
    // The picture belongs to the turn about the Agent.
    turns.push(turn(format!("# Who you are talking to\nThe user's name is {username}.")));
    Dialog {
        collection: collection.to_string(),
        dialog_id: IDENTITY_DIALOG.into(),
        title,
        turns,
        labels,
        external_id: format!("helios:identity:{collection}"),
        previous: None,
        topics: Vec::new(),
        topic_scope: String::new(),
        pictures: picture.into_iter().collect(),
    }
}

impl Helios {
    /// Store the identity memory of a conversation unless Singularity already has the current one.
    pub(crate) async fn sync_identity(&self, chat_id: Uuid, caller: &Caller, user: &Identity) -> Result<(), String> {
        let _lock = self.chat_locks.lock(chat_id).await;
        let failed = |e: crate::Error| e.to_string();
        // Deleted meanwhile: storing would create its collection again.
        let Some(chat) = self.store.chat(chat_id).await.map_err(failed)? else { return Ok(()) };
        let Some(project) = self.store.project(chat.project_id).await.map_err(failed)? else { return Ok(()) };
        let agent = match &project.agent_id {
            Some(id) => Some(self.catalog.get_agent(caller, &ItemKey::Id(id.clone())).await.map_err(failed)?),
            None => None,
        };
        let hash = fingerprint(agent.as_ref(), &user.username);
        if chat.persona_hash.as_deref() == Some(&hash) {
            return Ok(());
        }
        let mut complete = true;
        let mut picture = None;
        if let Some((agent, path)) = agent.as_ref().and_then(|a| Some((a, a.image_path.as_deref()?))) {
            match self.catalog.picture(path).await {
                Ok(found) => {
                    picture = Some(Picture {
                        turn: 0,
                        name: format!("Profile picture of {}", agent.meta.name),
                        content_type: found.content_type,
                        data: found.bytes,
                    })
                }
                Err(e) => {
                    complete = false;
                    tracing::warn!(%chat_id, error = %e, "the Agent's picture could not be loaded");
                }
            }
        }
        let dialog = identity_dialog(&chat.collection, agent.as_ref(), &user.username, picture);
        // Replacing in place would leave the previous Agent's picture behind.
        self.memory.delete_dialog(&chat.collection, IDENTITY_DIALOG).await.map_err(|e| e.message)?;
        let report = self.memory.ingest_dialog(&dialog).await.map_err(|e| e.message)?;
        if !report.picture_errors.is_empty() {
            complete = false;
            tracing::warn!(%chat_id, errors = ?report.picture_errors, "the Agent's picture could not be stored");
        }
        // An incomplete identity is tried again at the next request.
        if complete {
            self.store.set_persona_hash(chat_id, &hash).await.map_err(failed)?;
        }
        Ok(())
    }

    /// Store identities in the background. What fails is retried at the conversation's next request.
    pub(crate) fn spawn_identity_sync(self: &Arc<Self>, chats: Vec<Uuid>, caller: Caller, user: Identity) {
        if !self.config.features.memory || chats.is_empty() {
            return;
        }
        let app = self.clone();
        tokio::spawn(async move {
            for chat_id in chats {
                if let Err(error) = app.sync_identity(chat_id, &caller, &user).await {
                    tracing::warn!(%chat_id, %error, "could not store the identity memory");
                }
            }
        });
    }
}

impl RunContext {
    /// Make sure the conversation's memory knows the Agent and the user. Never fails the run.
    pub(crate) async fn store_identity(&self) {
        let (app, caller, user, chat_id) = (self.app.clone(), self.caller.clone(), self.user.clone(), self.chat.id);
        // Its own task: giving up waiting must not abandon a half-written identity.
        let task = tokio::spawn(async move { app.sync_identity(chat_id, &caller, &user).await });
        let reason = match tokio::time::timeout(RUN_WAIT, task).await {
            Ok(Ok(Ok(()))) => return,
            Ok(Ok(Err(error))) => error,
            Ok(Err(_)) => "the identity task stopped".into(),
            Err(_) => "storing the identity takes too long".into(),
        };
        self.trace.event("memory.skipped", serde_json::json!({ "what": "identity", "reason": reason }));
    }

    /// What Singularity saw on the Agent's profile picture.
    pub(crate) async fn picture_snippet(&self) -> Option<Snippet> {
        self.agent.image_path.as_ref()?;
        let query = MemoryQuery {
            collection: self.chat.collection.clone(),
            query: format!("profile picture of {}", self.agent.meta.name),
            labels: vec![IDENTITY_LABEL.into()],
            limit: 1,
            pictures: true,
        };
        let hit = self.app.memory.search(&query).await.ok()?.into_iter().next()?;
        Some(Snippet { title: "Your own profile picture (what you look like)".into(), text: hit.text, date: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_changes_with_the_agent_and_the_user() {
        let mut agent = Agent { system_prompt: "Be kind.".into(), ..Default::default() };
        agent.meta.name = "Ada".into();
        let before = fingerprint(Some(&agent), "Marie");
        assert_eq!(before, fingerprint(Some(&agent), "Marie"));
        assert_ne!(before, fingerprint(Some(&agent), "Pierre"));
        assert_ne!(before, fingerprint(None, "Marie"));
        let mut changed = agent.clone();
        changed.image_path = Some("/media/x/file".into());
        assert_ne!(before, fingerprint(Some(&changed), "Marie"));

        let dialog = identity_dialog("c", Some(&agent), "Marie", None);
        assert_eq!(dialog.dialog_id, "identity");
        assert!(dialog.turns[0].content.contains("Your name is Ada.") && dialog.turns[0].content.contains("Be kind."));
        assert!(dialog.turns[1].content.contains("Marie"));
        let user = Identity { username: "Marie".into(), ..Default::default() };
        let introduced = introduce(&agent, &user).system_prompt;
        assert!(introduced.starts_with("Be kind.") && introduced.contains("talking to is Marie"), "{introduced}");
    }
}
