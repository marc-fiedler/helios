//! An in-memory [`Memory`] and a tonic server exposing it as Singularity.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use helios_proto::singularity::v1 as pb;
use pb::singularity_service_server::{SingularityService, SingularityServiceServer};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status};

use crate::memory::{Dialog, IngestReport, Memory, MemoryError, MemoryHit, MemoryQuery, Picture, Turn};

#[derive(Default)]
pub struct FakeMemory {
    dialogs: Mutex<Vec<Dialog>>,
    deleted: Mutex<Vec<String>>,
    /// When set, every call fails as if Singularity were down.
    pub down: std::sync::atomic::AtomicBool,
}

impl FakeMemory {
    pub fn dialogs(&self) -> Vec<Dialog> {
        self.dialogs.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The collections that were deleted.
    pub fn deleted_collections(&self) -> Vec<String> {
        self.deleted.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn check(&self) -> Result<(), MemoryError> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(MemoryError { transient: true, message: "Singularity: Unavailable".into() });
        }
        Ok(())
    }
}

#[async_trait]
impl Memory for FakeMemory {
    async fn ingest_dialog(&self, dialog: &Dialog) -> Result<IngestReport, MemoryError> {
        self.check()?;
        let mut dialogs = self.dialogs.lock().unwrap_or_else(|e| e.into_inner());
        let before = dialogs.len();
        dialogs.retain(|d| !(d.collection == dialog.collection && d.dialog_id == dialog.dialog_id));
        let status = if dialogs.len() < before { "updated" } else { "created" };
        dialogs.push(dialog.clone());
        Ok(IngestReport { status, chunks: dialog.turns.len() as u32, picture_errors: Vec::new() })
    }

    /// Every dialog (or picture) of the collection carrying all labels, regardless of the query.
    /// A picture's "caption" is its name and bytes.
    async fn search(&self, query: &MemoryQuery) -> Result<Vec<MemoryHit>, MemoryError> {
        self.check()?;
        let found = self
            .dialogs()
            .into_iter()
            .filter(|d| d.collection == query.collection && query.labels.iter().all(|l| d.labels.contains(l)));
        let hits: Vec<MemoryHit> = if query.pictures {
            found
                .flat_map(|d| d.pictures)
                .map(|p| MemoryHit {
                    text: format!("{} ({})", p.name, String::from_utf8_lossy(&p.data)),
                    title: p.name,
                    source_key: "path:picture".into(),
                    score: 1.0,
                })
                .collect()
        } else {
            found
                .map(|d| MemoryHit {
                    title: d.title,
                    text: d
                        .turns
                        .iter()
                        .map(|t| format!("{}: {}", t.speaker, t.content))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    source_key: format!("dialog:{}", d.dialog_id),
                    score: 1.0,
                })
                .collect()
        };
        Ok(hits.into_iter().take(query.limit as usize).collect())
    }

    async fn delete_dialog(&self, collection: &str, dialog_id: &str) -> Result<(), MemoryError> {
        self.check()?;
        let mut dialogs = self.dialogs.lock().unwrap_or_else(|e| e.into_inner());
        dialogs.retain(|d| !(d.collection == collection && d.dialog_id == dialog_id));
        Ok(())
    }

    async fn delete_collection(&self, collection: &str) -> Result<(), MemoryError> {
        self.check()?;
        self.dialogs.lock().unwrap_or_else(|e| e.into_inner()).retain(|d| d.collection != collection);
        self.deleted.lock().unwrap_or_else(|e| e.into_inner()).push(collection.to_string());
        Ok(())
    }

    async fn reachable(&self) -> bool {
        self.check().is_ok()
    }
}

struct Server(Arc<FakeMemory>);

#[tonic::async_trait]
impl SingularityService for Server {
    async fn search(&self, r: Request<pb::SearchRequest>) -> Result<Response<pb::SearchResponse>, Status> {
        let r = r.into_inner();
        let mut hits = Vec::new();
        for project in &r.projects {
            let query = MemoryQuery {
                pictures: r.kinds == [pb::DocumentKind::Image as i32],
                collection: project.clone(),
                query: r.query.clone(),
                labels: r.labels.clone(),
                limit: if r.limit == 0 { 10 } else { r.limit },
            };
            let found = self.0.search(&query).await.map_err(|e| Status::unavailable(e.message))?;
            hits.extend(found.into_iter().map(|h| pb::SearchHit {
                title: h.title,
                text: h.text,
                source_key: h.source_key,
                score: h.score,
                project: project.clone(),
                ..Default::default()
            }));
        }
        Ok(Response::new(pb::SearchResponse { query: r.query, hits, ..Default::default() }))
    }

    async fn find(&self, _: Request<pb::FindRequest>) -> Result<Response<pb::FindResponse>, Status> {
        Err(Status::unimplemented("not faked"))
    }

    async fn traverse(&self, _: Request<pb::TraverseRequest>) -> Result<Response<pb::TraverseResponse>, Status> {
        Err(Status::unimplemented("not faked"))
    }

    async fn delete_dialog(
        &self,
        r: Request<pb::DeleteDialogRequest>,
    ) -> Result<Response<pb::DeleteDialogResponse>, Status> {
        let r = r.into_inner();
        self.0.delete_dialog(&r.project_id, &r.dialog_id).await.map_err(|e| Status::unavailable(e.message))?;
        Ok(Response::new(pb::DeleteDialogResponse { deleted: true, pictures_deleted: 0 }))
    }

    async fn delete_project(
        &self,
        r: Request<pb::DeleteProjectRequest>,
    ) -> Result<Response<pb::DeleteProjectResponse>, Status> {
        let id = r.into_inner().project_id;
        self.0.delete_collection(&id).await.map_err(|e| Status::unavailable(e.message))?;
        Ok(Response::new(pb::DeleteProjectResponse {}))
    }

    async fn ingest_dialog(
        &self,
        r: Request<pb::IngestDialogRequest>,
    ) -> Result<Response<pb::IngestDialogResponse>, Status> {
        let r = r.into_inner();
        let dialog = Dialog {
            collection: r.project_id.clone(),
            dialog_id: r.dialog_id.clone(),
            title: r.title.unwrap_or_default(),
            turns: r
                .turns
                .into_iter()
                .map(|t| Turn {
                    speaker: t.speaker,
                    content: t.content,
                    timestamp: t
                        .timestamp
                        .and_then(|ts| chrono::DateTime::from_timestamp(ts.seconds, 0))
                        .unwrap_or_default(),
                })
                .collect(),
            labels: r.labels,
            external_id: r.external_id.unwrap_or_default(),
            previous: Some(r.previous_dialog_id).filter(|p| !p.is_empty()),
            topics: r.topics,
            topic_scope: r.topic_scope,
            pictures: r
                .pictures
                .into_iter()
                .map(|p| Picture { turn: p.turn, name: p.name, content_type: p.content_type, data: p.data })
                .collect(),
        };
        let report = self.0.ingest_dialog(&dialog).await.map_err(|e| Status::unavailable(e.message))?;
        let status = match report.status {
            "created" => pb::IngestStatus::Created,
            "updated" => pb::IngestStatus::Updated,
            _ => pb::IngestStatus::Unchanged,
        };
        Ok(Response::new(pb::IngestDialogResponse {
            project: r.project_id.clone(),
            collection: r.project_id,
            status: status as i32,
            chunks: report.chunks,
            ..Default::default()
        }))
    }
}

/// Serve the fake as Singularity until the process ends; returns the gRPC URL.
pub async fn spawn_on(memory: Arc<FakeMemory>, address: &str) -> String {
    let listener = tokio::net::TcpListener::bind(address).await.expect("bind fake Singularity");
    let address = listener.local_addr().expect("local address");
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(SingularityServiceServer::new(Server(memory)))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    format!("http://{address}")
}
