//! Projects and conversations (docs/PROJECTS.md). A project belongs to one Gravity user, groups
//! conversations about one topic and says which Agent (and orchestrator Agent) serves them. Every
//! conversation has its own Singularity collection. Owners manage their projects; administrators
//! can see everyone's.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Helios;
use crate::auth::Caller;
use crate::error::{Error, Result};
use crate::gravity::{Agent, Identity, ItemKey};
use crate::store::chats::ChatRow;
use crate::store::projects::ProjectRow;

pub const FIRST_PROJECT: &str = "First Project";
pub const FIRST_CONVERSATION: &str = "First Conversation";
const NEW_CONVERSATION: &str = "New Conversation";
const MAX_NAME: usize = 100;
const MAX_DESCRIPTION: usize = 2_000;

/// The Singularity collection of a conversation: both ids, 64 characters, Singularity's limit.
pub fn collection_name(project_id: Uuid, conversation_id: Uuid) -> String {
    format!("{}{}", project_id.simple(), conversation_id.simple())
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(Error::InvalidProject(format!("a name needs 1–{MAX_NAME} characters without control characters")));
    }
    Ok(name.to_string())
}

fn clean_description(description: &str) -> Result<String> {
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(Error::InvalidInput(format!("a description has at most {MAX_DESCRIPTION} characters")));
    }
    Ok(description.trim().to_string())
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentRef {
    /// Gravity Agent id.
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Owner {
    /// Gravity user id.
    pub user_id: i64,
    pub username: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProjectView {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// `null` for projects stored before projects had owners (visible to administrators only).
    pub owner: Option<Owner>,
    /// The Agent that answers every conversation of the project. `null` until one is chosen; the
    /// first chat then assigns the Agent named by its `model`.
    pub agent: Option<AgentRef>,
    /// The Agent whose system prompt guides planning; `null` = the system's Orchestrator settings.
    pub orchestrator_agent: Option<AgentRef>,
    pub conversations: i64,
    /// Holds the caller's active conversation.
    pub active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ConversationView {
    /// Also the `x-helios-chat-id` of the chat API.
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    /// The Singularity collection holding this conversation's memory.
    pub collection: String,
    /// The conversation the caller's requests go to when they name none.
    pub active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MessageView {
    pub seq: i32,
    /// `system`, `user`, `assistant` or `tool`.
    pub role: String,
    /// A string, or OpenAI content parts.
    #[schema(value_type = Object)]
    pub content: Value,
    #[schema(value_type = Object)]
    pub tool_calls: Option<Value>,
    /// For `tool` messages: the call this is the result of.
    pub tool_call_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ConversationDetail {
    pub conversation: ConversationView,
    /// The stored transcript, oldest first.
    pub messages: Vec<MessageView>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UserView {
    pub user_id: i64,
    pub username: String,
    pub entitlements: Vec<String>,
    pub is_admin: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Session {
    pub user: UserView,
    /// The project of the active conversation.
    pub project: ProjectView,
    pub conversation: ConversationView,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct NewProject {
    /// Unique among your projects, ignoring case.
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Gravity Agent id or name.
    #[serde(default)]
    pub agent: Option<String>,
    /// Gravity Agent id or name; omit to use the system default.
    #[serde(default)]
    pub orchestrator_agent: Option<String>,
}

/// Omitted fields stay as they are; an empty string clears `agent` or `orchestrator_agent`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct ProjectUpdate {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub orchestrator_agent: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct NewConversation {
    /// Default: `New Conversation`.
    #[serde(default)]
    pub name: Option<String>,
    /// Make it the active conversation (default true).
    #[serde(default)]
    pub activate: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ConversationUpdate {
    pub name: String,
}

/// A project the user may see: their own, or any for an administrator.
fn may_see(user: &Identity, project: &ProjectRow) -> bool {
    user.is_admin || project.owner_id == Some(user.user_id)
}

/// Only owners change things: an administrator sees, but does not edit, what others own.
fn require_owner(user: &Identity, project: &ProjectRow) -> Result<()> {
    if project.owner_id == Some(user.user_id) {
        return Ok(());
    }
    Err(Error::PermissionDenied("only the owner can change this project and its conversations".into()))
}

/// Owners delete their own; administrators may also clear out projects that have no owner.
fn require_deletable(user: &Identity, project: &ProjectRow) -> Result<()> {
    if project.owner_id.is_none() && user.is_admin {
        return Ok(());
    }
    require_owner(user, project)
}

fn project_missing() -> Error {
    Error::NotFound("no such project".into())
}

fn conversation_missing() -> Error {
    Error::ChatNotFound("this conversation does not exist or is not yours".into())
}

fn conversation_view(chat: &ChatRow, active: Option<Uuid>) -> ConversationView {
    ConversationView {
        id: chat.id,
        project_id: chat.project_id,
        name: chat.title.clone(),
        collection: chat.collection.clone(),
        active: active == Some(chat.id),
        created_at: chat.created_at,
        updated_at: chat.updated_at,
    }
}

fn project_view(project: ProjectRow, conversations: i64, active: bool) -> ProjectView {
    let agent_ref =
        |id: Option<String>, name: Option<String>| Some(AgentRef { id: id?, name: name.unwrap_or_default() });
    ProjectView {
        id: project.id,
        owner: project.owner_id.map(|user_id| Owner { user_id, username: project.owner_name }),
        name: project.name,
        description: project.description,
        agent: agent_ref(project.agent_id, project.agent_name),
        orchestrator_agent: agent_ref(project.orchestrator_agent_id, project.orchestrator_agent_name),
        conversations,
        active,
        created_at: project.created_at,
        updated_at: project.updated_at,
    }
}

/// The conversation a request or session works in.
pub(crate) struct Workspace {
    pub project: ProjectRow,
    pub chat: ChatRow,
    pub project_created: bool,
    pub chat_created: bool,
}

impl Helios {
    /// Who is asking. This is also what verifies the access key.
    pub(crate) async fn identity(&self, caller: &Caller) -> Result<Identity> {
        self.catalog.identity(caller).await
    }

    async fn new_project(&self, user: &Identity, name: String) -> Result<ProjectRow> {
        let row = ProjectRow {
            id: Uuid::now_v7(),
            name,
            description: String::new(),
            owner_id: Some(user.user_id),
            owner_name: user.username.clone(),
            agent_id: None,
            agent_name: None,
            orchestrator_agent_id: None,
            orchestrator_agent_name: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        self.store.insert_project(&row).await?;
        Ok(row)
    }

    async fn new_chat(&self, caller: &Caller, project: &ProjectRow, title: &str) -> Result<ChatRow> {
        let id = Uuid::now_v7();
        let chat = ChatRow {
            id,
            project_id: project.id,
            user_fp: caller.user_fp.clone(),
            agent_id: project.agent_id.clone().unwrap_or_default(),
            agent_name: project.agent_name.clone().unwrap_or_default(),
            title: title.to_string(),
            collection: collection_name(project.id, id),
            persona_hash: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        self.store.insert_chat(&chat).await?;
        Ok(chat)
    }

    /// The user's conversation with its project, if both exist and are theirs.
    async fn owned_chat(&self, user: &Identity, id: Uuid) -> Result<Option<(ProjectRow, ChatRow)>> {
        let Some(chat) = self.store.chat(id).await? else { return Ok(None) };
        let project = self.store.project(chat.project_id).await?;
        Ok(project.filter(|p| p.owner_id == Some(user.user_id)).map(|p| (p, chat)))
    }

    /// The conversation of a project to continue in: the active one if it is there, else the most
    /// recently used, else a new "First Conversation".
    async fn continue_in(&self, caller: &Caller, user: &Identity, project: ProjectRow) -> Result<Workspace> {
        let chats = self.store.project_chats(project.id).await?;
        let active = self.store.active_chat(user.user_id).await?;
        let found = chats.iter().find(|c| Some(c.id) == active).or(chats.first()).cloned();
        let chat_created = found.is_none();
        let chat = match found {
            Some(chat) => chat,
            None => self.new_chat(caller, &project, FIRST_CONVERSATION).await?,
        };
        Ok(Workspace { project, chat, project_created: false, chat_created })
    }

    /// The active conversation. A user without one gets their latest, and a user who has nothing
    /// yet gets "First Project" with "First Conversation". The caller holds the user's lock.
    async fn current_workspace(&self, caller: &Caller, user: &Identity) -> Result<Workspace> {
        if let Some(id) = self.store.active_chat(user.user_id).await?
            && let Some((project, chat)) = self.owned_chat(user, id).await?
        {
            return Ok(Workspace { project, chat, project_created: false, chat_created: false });
        }
        let latest = self.store.projects(Some(user.user_id)).await?.into_iter().next();
        let project_created = latest.is_none();
        let project = match latest {
            Some(project) => project,
            None => self.new_project(user, FIRST_PROJECT.into()).await?,
        };
        let mut workspace = self.continue_in(caller, user, project).await?;
        workspace.project_created = project_created;
        Ok(workspace)
    }

    /// Where a chat request goes, which also becomes the active conversation.
    ///
    /// `x-helios-chat-id` wins; `x-helios-project` (id or name, created when the name is new) picks
    /// a conversation of that project; without either it is the active one.
    pub(crate) async fn request_workspace(
        &self,
        caller: &Caller,
        user: &Identity,
        project: Option<&str>,
        chat_id: Option<&str>,
    ) -> Result<Workspace> {
        let _lock = self.user_locks.lock(user.user_id).await;
        let named = |p: &ProjectRow, value: &str| {
            Uuid::parse_str(value).is_ok_and(|id| id == p.id) || p.name.eq_ignore_ascii_case(value)
        };
        let workspace = if let Some(chat_id) = chat_id {
            let id = Uuid::parse_str(chat_id).map_err(|_| conversation_missing())?;
            let (found, chat) = self.owned_chat(user, id).await?.ok_or_else(conversation_missing)?;
            if project.is_some_and(|p| !named(&found, p)) {
                return Err(conversation_missing());
            }
            Workspace { project: found, chat, project_created: false, chat_created: false }
        } else if let Some(value) = project {
            let by_id = match Uuid::parse_str(value) {
                Ok(id) => self.store.project(id).await?.filter(|p| p.owner_id == Some(user.user_id)),
                Err(_) => None,
            };
            let found = match by_id {
                Some(found) => Some(found),
                None => self.store.project_by_name(user.user_id, value.trim()).await?,
            };
            let project_created = found.is_none();
            let found = match found {
                Some(found) => found,
                // An unknown id (a deleted project, someone else's) must not become a name.
                None if Uuid::parse_str(value).is_ok() => return Err(project_missing()),
                None => self.new_project(user, clean_name(value)?).await?,
            };
            let mut workspace = self.continue_in(caller, user, found).await?;
            workspace.project_created = project_created;
            workspace
        } else {
            self.current_workspace(caller, user).await?
        };
        self.store.set_active_chat(user.user_id, workspace.chat.id).await?;
        Ok(workspace)
    }

    /// The Agent that serves the project. A project without one takes the Agent the request names.
    pub(crate) async fn project_agent(
        self: &Arc<Self>,
        caller: &Caller,
        user: &Identity,
        project: &mut ProjectRow,
        requested: &str,
    ) -> Result<Agent> {
        let Some(id) = project.agent_id.clone() else {
            let agent = self.agent(caller, requested).await?;
            project.agent_id = Some(agent.meta.id.clone());
            project.agent_name = Some(agent.meta.name.clone());
            self.store.update_project(project).await?;
            let chats = self.store.project_chats(project.id).await?.into_iter().map(|c| c.id).collect();
            self.spawn_identity_sync(chats, caller.clone(), user.clone());
            return Ok(agent);
        };
        self.catalog.get_agent(caller, &ItemKey::Id(id)).await.map_err(|e| match e {
            Error::NotFound(_) => Error::ModelNotFound(format!(
                "the Agent '{}' of project '{}' is no longer available; assign another one",
                project.agent_name.as_deref().unwrap_or_default(),
                project.name
            )),
            other => other,
        })
    }

    /// The system prompt of the project's orchestrator Agent; `None` = the system default.
    pub(crate) async fn orchestrator_prompt(&self, caller: &Caller, project: &ProjectRow) -> Result<Option<String>> {
        let Some(id) = &project.orchestrator_agent_id else { return Ok(None) };
        let agent = self.catalog.get_agent(caller, &ItemKey::Id(id.clone())).await.map_err(|e| match e {
            Error::NotFound(_) => Error::Conflict(format!(
                "the orchestrator Agent '{}' of project '{}' is no longer available; choose another or clear it",
                project.orchestrator_agent_name.as_deref().unwrap_or_default(),
                project.name
            )),
            other => other,
        })?;
        Ok(Some(agent.system_prompt).filter(|p| !p.trim().is_empty()))
    }

    /// Who the caller is and where they are, creating "First Project" for a new user.
    pub async fn session(self: &Arc<Self>, caller: &Caller) -> Result<Session> {
        let user = self.identity(caller).await?;
        let workspace = {
            let _lock = self.user_locks.lock(user.user_id).await;
            let workspace = self.current_workspace(caller, &user).await?;
            self.store.set_active_chat(user.user_id, workspace.chat.id).await?;
            workspace
        };
        if workspace.chat_created {
            self.spawn_identity_sync(vec![workspace.chat.id], caller.clone(), user.clone());
        }
        let count = self.store.project_chats(workspace.project.id).await?.len() as i64;
        Ok(Session {
            conversation: conversation_view(&workspace.chat, Some(workspace.chat.id)),
            project: project_view(workspace.project, count, true),
            user: UserView {
                user_id: user.user_id,
                username: user.username,
                entitlements: user.entitlements,
                is_admin: user.is_admin,
            },
        })
    }

    async fn visible_project(&self, user: &Identity, id: Uuid) -> Result<ProjectRow> {
        self.store.project(id).await?.filter(|p| may_see(user, p)).ok_or_else(project_missing)
    }

    async fn visible_chat(&self, user: &Identity, id: Uuid) -> Result<(ProjectRow, ChatRow)> {
        let chat = self.store.chat(id).await?.ok_or_else(conversation_missing)?;
        let project = self.store.project(chat.project_id).await?.filter(|p| may_see(user, p));
        Ok((project.ok_or_else(conversation_missing)?, chat))
    }

    async fn active_project(&self, user: &Identity) -> Result<Option<Uuid>> {
        let Some(chat) = self.store.active_chat(user.user_id).await? else { return Ok(None) };
        Ok(self.store.chat(chat).await?.map(|c| c.project_id))
    }

    async fn view_of(&self, user: &Identity, project: ProjectRow) -> Result<ProjectView> {
        let count = self.store.project_chats(project.id).await?.len() as i64;
        let active = self.active_project(user).await? == Some(project.id);
        Ok(project_view(project, count, active))
    }

    /// The caller's projects; an administrator sees everyone's unless `own` is set.
    pub async fn projects(self: &Arc<Self>, caller: &Caller, own: bool) -> Result<Vec<ProjectView>> {
        // A first visit creates "First Project", so the list is never empty for a new user.
        let user = self.session(caller).await?.user;
        let owner = (own || !user.is_admin).then_some(user.user_id);
        let counts: HashMap<Uuid, i64> = self.store.conversation_counts().await?.into_iter().collect();
        let identity = self.identity(caller).await?;
        let active = self.active_project(&identity).await?;
        Ok(self
            .store
            .projects(owner)
            .await?
            .into_iter()
            .map(|p| {
                let (count, is_active) = (counts.get(&p.id).copied().unwrap_or(0), active == Some(p.id));
                project_view(p, count, is_active)
            })
            .collect())
    }

    pub async fn project_details(&self, caller: &Caller, id: Uuid) -> Result<ProjectView> {
        let user = self.identity(caller).await?;
        let project = self.visible_project(&user, id).await?;
        self.view_of(&user, project).await
    }

    fn name_taken(error: Error) -> Error {
        match error {
            Error::Conflict(_) => Error::Conflict("you already have a project with this name".into()),
            other => other,
        }
    }

    pub async fn create_project(&self, caller: &Caller, new: NewProject) -> Result<ProjectView> {
        let user = self.identity(caller).await?;
        let mut row = ProjectRow {
            id: Uuid::now_v7(),
            name: clean_name(&new.name)?,
            description: clean_description(new.description.as_deref().unwrap_or(""))?,
            owner_id: Some(user.user_id),
            owner_name: user.username.clone(),
            agent_id: None,
            agent_name: None,
            orchestrator_agent_id: None,
            orchestrator_agent_name: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        if let Some(agent) = new.agent.filter(|a| !a.trim().is_empty()) {
            let agent = self.agent(caller, agent.trim()).await?;
            (row.agent_id, row.agent_name) = (Some(agent.meta.id), Some(agent.meta.name));
        }
        if let Some(agent) = new.orchestrator_agent.filter(|a| !a.trim().is_empty()) {
            let agent = self.agent(caller, agent.trim()).await?;
            (row.orchestrator_agent_id, row.orchestrator_agent_name) = (Some(agent.meta.id), Some(agent.meta.name));
        }
        self.store.insert_project(&row).await.map_err(Self::name_taken)?;
        self.view_of(&user, row).await
    }

    /// Change a project. A new Agent replaces the identity memory of every conversation.
    pub async fn update_project(
        self: &Arc<Self>,
        caller: &Caller,
        id: Uuid,
        update: ProjectUpdate,
    ) -> Result<ProjectView> {
        let user = self.identity(caller).await?;
        let mut row = self.visible_project(&user, id).await?;
        require_owner(&user, &row)?;
        let previous_agent = row.agent_id.clone();
        if let Some(name) = update.name {
            row.name = clean_name(&name)?;
        }
        if let Some(description) = update.description {
            row.description = clean_description(&description)?;
        }
        if let Some(agent) = update.agent {
            (row.agent_id, row.agent_name) = match agent.trim() {
                "" => (None, None),
                name => {
                    let agent = self.agent(caller, name).await?;
                    (Some(agent.meta.id), Some(agent.meta.name))
                }
            };
        }
        if let Some(agent) = update.orchestrator_agent {
            (row.orchestrator_agent_id, row.orchestrator_agent_name) = match agent.trim() {
                "" => (None, None),
                name => {
                    let agent = self.agent(caller, name).await?;
                    (Some(agent.meta.id), Some(agent.meta.name))
                }
            };
        }
        self.store.update_project(&row).await.map_err(Self::name_taken)?;
        if row.agent_id != previous_agent {
            let chats = self.store.project_chats(row.id).await?;
            for chat in &chats {
                let (agent_id, name) = (row.agent_id.as_deref(), row.agent_name.as_deref());
                self.store.set_chat_agent(chat.id, agent_id.unwrap_or(""), name.unwrap_or("")).await?;
            }
            self.spawn_identity_sync(chats.into_iter().map(|c| c.id).collect(), caller.clone(), user.clone());
        }
        let row = self.visible_project(&user, id).await?;
        self.view_of(&user, row).await
    }

    fn require_idle(&self, chat_id: Uuid) -> Result<()> {
        if self.runs.active_on_chat(chat_id).is_some() {
            return Err(Error::Conflict("a task is still running in this conversation; stop it first".into()));
        }
        Ok(())
    }

    /// Delete a project, its conversations and their Singularity collections.
    pub async fn delete_project(&self, caller: &Caller, id: Uuid) -> Result<()> {
        let user = self.identity(caller).await?;
        let project = self.visible_project(&user, id).await?;
        require_deletable(&user, &project)?;
        {
            let _user_lock = self.user_locks.lock(user.user_id).await;
            let mut locks = Vec::new();
            for chat in self.store.project_chats(id).await? {
                self.require_idle(chat.id)?;
                locks.push(self.chat_locks.lock(chat.id).await);
            }
            self.store.delete_project(id).await?;
        }
        self.purge_collections().await;
        Ok(())
    }

    pub async fn conversations(&self, caller: &Caller, project_id: Uuid) -> Result<Vec<ConversationView>> {
        let user = self.identity(caller).await?;
        self.visible_project(&user, project_id).await?;
        let active = self.store.active_chat(user.user_id).await?;
        Ok(self.store.project_chats(project_id).await?.iter().map(|c| conversation_view(c, active)).collect())
    }

    /// A new conversation, with its own collection that learns who the Agent and the user are.
    pub async fn create_conversation(
        self: &Arc<Self>,
        caller: &Caller,
        project_id: Uuid,
        new: NewConversation,
    ) -> Result<ConversationView> {
        let user = self.identity(caller).await?;
        let project = self.visible_project(&user, project_id).await?;
        require_owner(&user, &project)?;
        let name = match new.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => clean_name(name)?,
            None => NEW_CONVERSATION.into(),
        };
        let chat = {
            let _lock = self.user_locks.lock(user.user_id).await;
            let chat = self.new_chat(caller, &project, &name).await?;
            if new.activate.unwrap_or(true) {
                self.store.set_active_chat(user.user_id, chat.id).await?;
            }
            chat
        };
        self.spawn_identity_sync(vec![chat.id], caller.clone(), user.clone());
        let active = self.store.active_chat(user.user_id).await?;
        Ok(conversation_view(&chat, active))
    }

    pub async fn conversation(&self, caller: &Caller, id: Uuid) -> Result<ConversationDetail> {
        let user = self.identity(caller).await?;
        let (_, chat) = self.visible_chat(&user, id).await?;
        let active = self.store.active_chat(user.user_id).await?;
        let messages = self
            .store
            .messages(id)
            .await?
            .into_iter()
            .map(|m| MessageView {
                seq: m.seq,
                role: m.role,
                content: m.content.0,
                tool_calls: m.tool_calls.map(|c| c.0),
                tool_call_id: m.tool_call_id,
                created_at: m.created_at,
            })
            .collect();
        Ok(ConversationDetail { conversation: conversation_view(&chat, active), messages })
    }

    pub async fn rename_conversation(
        &self,
        caller: &Caller,
        id: Uuid,
        update: ConversationUpdate,
    ) -> Result<ConversationView> {
        let user = self.identity(caller).await?;
        let (project, _) = self.visible_chat(&user, id).await?;
        require_owner(&user, &project)?;
        self.store.rename_chat(id, &clean_name(&update.name)?).await?;
        let (_, chat) = self.visible_chat(&user, id).await?;
        let active = self.store.active_chat(user.user_id).await?;
        Ok(conversation_view(&chat, active))
    }

    /// Send the caller's further requests (without a chat id) to this conversation.
    pub async fn activate_conversation(self: &Arc<Self>, caller: &Caller, id: Uuid) -> Result<ConversationView> {
        let user = self.identity(caller).await?;
        let (project, chat) = self.visible_chat(&user, id).await?;
        require_owner(&user, &project)?;
        self.store.set_active_chat(user.user_id, id).await?;
        self.spawn_identity_sync(vec![id], caller.clone(), user);
        Ok(conversation_view(&chat, Some(id)))
    }

    /// Delete a conversation and its Singularity collection.
    pub async fn delete_conversation(&self, caller: &Caller, id: Uuid) -> Result<()> {
        let user = self.identity(caller).await?;
        let (project, _) = self.visible_chat(&user, id).await?;
        require_deletable(&user, &project)?;
        {
            let _user_lock = self.user_locks.lock(user.user_id).await;
            self.require_idle(id)?;
            let _lock = self.chat_locks.lock(id).await;
            self.store.delete_chat(id).await?;
        }
        self.purge_collections().await;
        Ok(())
    }

    /// Delete the collections of deleted conversations. What Singularity does not take now stays
    /// queued and is tried again.
    pub async fn purge_collections(&self) {
        let queued = match self.store.collection_deletions().await {
            Ok(queued) => queued,
            Err(e) => {
                tracing::warn!(error = %e, "could not read the collections to delete");
                return;
            }
        };
        for (collection, in_use) in queued {
            // Conversations from before this feature shared one collection per project.
            if !in_use && let Err(e) = self.memory.delete_collection(&collection).await {
                tracing::warn!(%collection, error = %e, "could not delete the collection yet");
                continue;
            }
            if let Err(e) = self.store.forget_collection_deletion(&collection).await {
                tracing::warn!(%collection, error = %e, "could not forget the deleted collection");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_names_carry_both_ids_within_singularitys_limit() {
        let (project, chat) = (Uuid::new_v4(), Uuid::new_v4());
        let name = collection_name(project, chat);
        assert_eq!(name.len(), 64);
        assert!(name.starts_with(&project.simple().to_string()) && name.ends_with(&chat.simple().to_string()));
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("  First Project ").unwrap(), "First Project");
        assert!(clean_name(" ").is_err());
        assert!(clean_name("a\nb").is_err());
        assert!(clean_name(&"x".repeat(101)).is_err());
    }

    #[test]
    fn administrators_see_but_do_not_edit() {
        let user = |id, is_admin| Identity { user_id: id, is_admin, ..Default::default() };
        let mut project = project_view_row(Some(1));
        assert!(may_see(&user(1, false), &project) && require_owner(&user(1, false), &project).is_ok());
        assert!(!may_see(&user(2, false), &project));
        assert!(may_see(&user(2, true), &project) && require_owner(&user(2, true), &project).is_err());
        assert!(require_deletable(&user(2, true), &project).is_err());
        project.owner_id = None;
        assert!(require_deletable(&user(2, true), &project).is_ok());
        assert!(!may_see(&user(2, false), &project));
    }

    fn project_view_row(owner_id: Option<i64>) -> ProjectRow {
        ProjectRow {
            id: Uuid::new_v4(),
            name: "p".into(),
            description: String::new(),
            owner_id,
            owner_name: String::new(),
            agent_id: None,
            agent_name: None,
            orchestrator_agent_id: None,
            orchestrator_agent_name: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }
}
