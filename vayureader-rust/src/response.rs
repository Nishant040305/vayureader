use axum::Json;
use serde::Serialize;

#[derive(Serialize)]
pub struct ApiSuccess<T> {
    pub success: bool,
    pub data: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

pub fn success<T: Serialize>(data: T) -> Json<ApiSuccess<T>> {
    Json(ApiSuccess {
        success: true,
        data,
        message: None,
    })
}

pub fn success_message<T: Serialize>(data: T, message: impl Into<String>) -> Json<ApiSuccess<T>> {
    Json(ApiSuccess {
        success: true,
        data,
        message: Some(message.into()),
    })
}
