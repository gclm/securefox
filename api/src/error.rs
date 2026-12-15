use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, ApiError>;

#[derive(Error, Debug)]
pub enum ApiError {
    #[error("Unauthorized")]
    Unauthorized,

    #[error("Not found")]
    NotFound,

    #[error("Bad request: {0}")]
    BadRequest(String),

    #[error("Internal error: {0}")]
    Internal(String),

    #[error("Vault locked")]
    VaultLocked,

    #[error("Invalid password")]
    InvalidPassword,

    #[error("Session expired")]
    SessionExpired,

    #[error("Too many unlock attempts, retry in {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },

    #[error("Forbidden: {0}")]
    Forbidden(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, error_message) = match &self {
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "Unauthorized"),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "Not found"),
            ApiError::BadRequest(_) => (StatusCode::BAD_REQUEST, "Bad request"),
            ApiError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Internal error"),
            ApiError::VaultLocked => (StatusCode::FORBIDDEN, "Vault is locked"),
            ApiError::InvalidPassword => (StatusCode::UNAUTHORIZED, "Invalid password"),
            ApiError::SessionExpired => (StatusCode::UNAUTHORIZED, "Session expired"),
            ApiError::RateLimited { .. } => (StatusCode::TOO_MANY_REQUESTS, "Too many attempts"),
            ApiError::Forbidden(_) => (StatusCode::FORBIDDEN, "Forbidden"),
        };

        let body = Json(json!({
            "error": error_message,
            "message": self.to_string(),
        }));

        let mut response = (status, body).into_response();

        // Tell well-behaved clients how long to wait before retrying (AC-14).
        if let ApiError::RateLimited { retry_after_secs } = self {
            if let Ok(value) = HeaderValue::from_str(&retry_after_secs.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
        }

        response
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        ApiError::Internal(err.to_string())
    }
}

impl From<securefox_core::Error> for ApiError {
    fn from(err: securefox_core::Error) -> Self {
        use securefox_core::Error;
        match err {
            Error::InvalidPassword => ApiError::InvalidPassword,
            Error::VaultNotFound => ApiError::NotFound,
            Error::ItemNotFound(_) => ApiError::NotFound,
            Error::InvalidTotp => ApiError::BadRequest("Invalid TOTP secret".to_string()),
            _ => ApiError::Internal(err.to_string()),
        }
    }
}
