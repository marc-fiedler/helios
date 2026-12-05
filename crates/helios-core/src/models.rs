//! Gravity Agents presented as OpenAI model objects (docs/CHAT_API.md §3).

use serde::Serialize;
use utoipa::ToSchema;

use crate::Helios;
use crate::auth::Caller;
use crate::error::{Error, Result};
use crate::gravity::{Agent, ItemKey, Picture};

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentInfo {
    pub name: String,
    pub description: String,
    pub visibility: String,
    /// Where to get the Agent's picture on Helios (same headers); `null` when it has none.
    pub picture: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ModelObject {
    /// The Gravity Agent id; `model` also accepts the Agent's name.
    pub id: String,
    /// Always `model`.
    pub object: &'static str,
    pub created: i64,
    pub owned_by: String,
    pub helios: AgentInfo,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ModelList {
    /// Always `list`.
    pub object: &'static str,
    pub data: Vec<ModelObject>,
}

impl From<Agent> for ModelObject {
    fn from(agent: Agent) -> Self {
        let m = agent.meta;
        let picture = agent.image_path.map(|_| format!("/v1/models/{}/picture", m.id));
        Self {
            id: m.id,
            object: "model",
            created: m.created_at,
            owned_by: format!("gravity:{}", m.creator),
            helios: AgentInfo { name: m.name, description: m.description, visibility: m.visibility, picture },
        }
    }
}

pub(crate) fn agent_not_found(model: &str) -> Error {
    Error::ModelNotFound(format!("Agent '{model}' was not found or is not visible to this access key."))
}

impl Helios {
    pub async fn models(&self, caller: &Caller) -> Result<ModelList> {
        let data = self.catalog.list_agents(caller).await?.into_iter().map(ModelObject::from).collect();
        Ok(ModelList { object: "list", data })
    }

    /// Load the Agent a request names; this is also what verifies the access key.
    pub(crate) async fn agent(&self, caller: &Caller, model: &str) -> Result<Agent> {
        self.catalog.get_agent(caller, &ItemKey::parse(model)).await.map_err(|e| match e {
            Error::NotFound(_) => agent_not_found(model),
            other => other,
        })
    }

    pub async fn model(&self, caller: &Caller, model: &str) -> Result<ModelObject> {
        Ok(self.agent(caller, model).await?.into())
    }

    /// The Agent's picture. Loading the Agent first checks the key and its visibility.
    pub async fn model_picture(&self, caller: &Caller, model: &str) -> Result<Picture> {
        let agent = self.agent(caller, model).await?;
        let path = agent.image_path.ok_or_else(|| Error::NotFound(format!("Agent '{model}' has no picture")))?;
        self.catalog.picture(&path).await
    }
}
