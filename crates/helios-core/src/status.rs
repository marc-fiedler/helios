//! Liveness and dependency status.

use serde::Serialize;
use utoipa::ToSchema;

use crate::{Helios, VERSION};

#[derive(Debug, Serialize, ToSchema)]
pub struct DependencyStatus {
    pub ok: bool,
    /// Why it is not reachable, or extra detail (e.g. the migration version).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Which surfaces are switched on.
#[derive(Debug, Serialize, ToSchema)]
pub struct FeatureStatus {
    pub openapi: bool,
    pub swagger_ui: bool,
    pub spa: bool,
    pub memory: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Status {
    pub version: String,
    /// `true` when the admin surface needs `Authorization: Bearer <HELIOS_ADMIN_TOKEN>`.
    pub admin_auth_required: bool,
    pub features: FeatureStatus,
    pub postgres: DependencyStatus,
    pub gravity: DependencyStatus,
    pub singularity: DependencyStatus,
}

fn reachability(ok: bool) -> DependencyStatus {
    DependencyStatus { ok, detail: (!ok).then(|| "unreachable".to_string()) }
}

impl Helios {
    pub async fn status(&self) -> Status {
        let f = self.config.features;
        let postgres = match self.store.migration_version().await {
            Ok(version) => DependencyStatus { ok: true, detail: Some(format!("migration {version}")) },
            Err(e) => {
                tracing::warn!(error = %e, "PostgreSQL unreachable");
                DependencyStatus { ok: false, detail: Some("unreachable".into()) }
            }
        };
        Status {
            version: VERSION.to_string(),
            admin_auth_required: !self.config.admin_token.is_empty(),
            features: FeatureStatus {
                openapi: self.config.serves_openapi(),
                swagger_ui: f.swagger_ui,
                spa: f.spa,
                memory: f.memory,
            },
            postgres,
            gravity: reachability(self.catalog.reachable().await),
            singularity: reachability(self.memory.reachable().await),
        }
    }
}
