use crate::{error::ApiError, queue::PDF_VIEWS, state::AppState};
use axum::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

/// Queue a PDF view increment for the bounded background batch worker.
pub async fn enqueue(state: &AppState, id: Uuid) -> Result<(), ApiError> {
    state
        .0
        .bullmq
        .enqueue(PDF_VIEWS, &json!({"pdfId": id}))
        .await
        .map(|_| ())
        .map_err(|error| {
            tracing::error!(%error, pdf_id = %id, "failed to enqueue PDF view increment");
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "QUEUE_UNAVAILABLE",
                "The PDF view could not be recorded",
            )
        })
}
