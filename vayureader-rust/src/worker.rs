//! Native Rust workers consuming the application's BullMQ queues.

use crate::{
    queue::{AUDIT_LOGS, PDF_THUMBNAILS, PDF_VIEWS, QUEUE_NAMES, USER_AUDIT_LOGS},
    repositories::postgres::PdfDocumentRepository,
    services::{audit, events, media},
    state::AppState,
};
use bullmq_rs::{BullmqError, Job, RedisConnection, WorkerBuilder, WorkerHandle};
use serde_json::Value;
use std::time::Duration;
use tokio::{sync::watch, task::JoinHandle};
use uuid::Uuid;

const TERMINAL_JOB_CLEAN_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Running BullMQ consumers and bounded terminal-job cleanup.
pub struct BullMqWorkers {
    shutdown: watch::Sender<bool>,
    workers: Vec<WorkerHandle>,
    cleanup_task: JoinHandle<()>,
}

impl BullMqWorkers {
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        for worker in &self.workers {
            worker.shutdown();
        }
        for worker in self.workers {
            if let Err(error) = worker.wait().await {
                tracing::warn!(%error, "BullMQ worker stopped with an error");
            }
        }
        if let Err(error) = self.cleanup_task.await {
            tracing::warn!(%error, "BullMQ job cleanup task stopped unexpectedly");
        }
    }
}

/// Start all BullMQ processors using the existing queue names and Redis prefix.
pub async fn start_workers(state: AppState) -> Result<BullMqWorkers, BullmqError> {
    let connection = RedisConnection::new(state.0.config.redis_url.clone());
    let mut workers = Vec::with_capacity(QUEUE_NAMES.len());

    for queue_name in QUEUE_NAMES {
        let worker_state = state.clone();
        let concurrency = if queue_name == PDF_THUMBNAILS {
            2
        } else {
            state.0.config.bullmq_worker_concurrency
        };
        let worker = WorkerBuilder::new(queue_name)
            .connection(connection.clone())
            .concurrency(concurrency)
            .lock_duration(Duration::from_secs(60))
            .stalled_interval(Duration::from_secs(30))
            .on_failed(move |job, error| {
                tracing::error!(queue = queue_name, job_id = %job.id, %error, "BullMQ delivery failed");
            })
            .build::<Value>()
            .start(move |job| {
                let state = worker_state.clone();
                async move { process_job(&state, queue_name, job).await }
            })
            .await;

        match worker {
            Ok(worker) => {
                tracing::info!(queue = queue_name, concurrency, "BullMQ worker started");
                workers.push(worker);
            }
            Err(error) => {
                for worker in &workers {
                    worker.shutdown();
                }
                for worker in workers {
                    let _ = worker.wait().await;
                }
                return Err(error);
            }
        }
    }

    let (shutdown, mut receiver) = watch::channel(false);
    let queues = state.0.bullmq.clone();
    let cleanup_task = tokio::spawn(async move {
        loop {
            match queues.clean_terminal_jobs().await {
                Ok(0) => {}
                Ok(count) => tracing::info!(count, "trimmed old BullMQ jobs"),
                Err(error) => tracing::warn!(%error, "BullMQ job retention cleanup failed"),
            }
            tokio::select! {
                _ = tokio::time::sleep(TERMINAL_JOB_CLEAN_INTERVAL) => {}
                changed = receiver.changed() => {
                    if changed.is_err() || *receiver.borrow() {
                        break;
                    }
                }
            }
        }
    });

    Ok(BullMqWorkers {
        shutdown,
        workers,
        cleanup_task,
    })
}

async fn process_job(
    state: &AppState,
    queue_name: &str,
    job: Job<Value>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let job_id = job.id.clone();
    let result: Result<(), String> = match queue_name {
        AUDIT_LOGS => {
            let entry = audit::admin_entry(&job.data);
            audit::log_admin_actions(state, &[entry])
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
        USER_AUDIT_LOGS => {
            let entry = audit::user_entry(&job.data);
            audit::log_user_actions(state, &[entry])
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
        PDF_VIEWS => increment_pdf_view(state, &job.data).await,
        PDF_THUMBNAILS => generate_thumbnail(state, &job.data).await,
        _ => Err(format!("no handler registered for queue {queue_name}")),
    };
    result.map_err(|reason| {
        tracing::error!(queue = queue_name, job_id, %reason, "BullMQ job processing failed");
        Box::new(BullmqError::Other(reason)) as Box<dyn std::error::Error + Send + Sync>
    })
}

async fn increment_pdf_view(state: &AppState, data: &Value) -> Result<(), String> {
    let Some(id) = pdf_id(data) else {
        // Match the legacy worker behavior: malformed view events are ignored.
        return Ok(());
    };
    PdfDocumentRepository::new(state.0.db.clone())
        .increment_view_counts(&[(id, 1)])
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

async fn generate_thumbnail(state: &AppState, data: &Value) -> Result<(), String> {
    let id = pdf_id(data).ok_or_else(|| "thumbnail job is missing a valid pdfId".to_owned())?;
    let Some(document) = PdfDocumentRepository::new(state.0.db.clone())
        .find_by_id(id)
        .await
        .map_err(|error| error.to_string())?
    else {
        // The PDF may have been removed before the queued thumbnail ran.
        return Ok(());
    };
    let pdf_path = media::safe_upload_path(&state.0.config.upload_dir, &document.pdf_url)
        .ok_or_else(|| "PDF URL does not resolve to a safe local upload".to_owned())?;
    let thumbnail_url = document
        .thumbnail
        .as_deref()
        .ok_or_else(|| "PDF has no thumbnail destination".to_owned())?;
    let thumbnail_path = media::safe_upload_path(&state.0.config.upload_dir, thumbnail_url)
        .ok_or_else(|| "thumbnail URL does not resolve to a safe local upload".to_owned())?;
    media::make_thumbnail(pdf_path, thumbnail_path, state.0.file_work.clone())
        .await
        .map_err(|error| error.to_string())?;
    let _ = events::publish_pdf(
        state,
        "PDF_UPDATED",
        serde_json::json!({"id": document.id, "title": document.title}),
    )
    .await;
    Ok(())
}

fn pdf_id(data: &Value) -> Option<Uuid> {
    data.get("pdfId")
        .or_else(|| data.get("pdf_id"))
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
}

#[cfg(test)]
mod tests {
    use super::pdf_id;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn pdf_job_payloads_accept_legacy_identifier_spellings_and_reject_paths() {
        let id = Uuid::new_v4();
        assert_eq!(pdf_id(&json!({"pdfId": id.to_string()})), Some(id));
        assert_eq!(pdf_id(&json!({"pdf_id": id.to_string()})), Some(id));
        assert_eq!(pdf_id(&json!({"pdfId": "../etc/passwd"})), None);
    }
}
