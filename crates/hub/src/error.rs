//! API error type -> `turnout_protocol::api::ApiError` JSON. OWNER: W2.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use turnout_protocol::api::{ApiError, error_codes};

#[derive(Debug, thiserror::Error)]
pub enum ApiErr {
    #[error("unauthorized")]
    Unauthorized,
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("conflict: {0}")]
    Conflict(String),
    /// Written from an older version than the current one.
    #[error("stale: {0}")]
    Stale(String),
    /// Too much to do just now: the same may work in a moment.
    #[error("{0}")]
    Busy(String),
    /// What a dashboard's backend threw.
    #[error("{0}")]
    Rejected(String),
    #[error("node offline: {0}")]
    NodeOffline(String),
    /// A command was asked to run on another node than the one that has its branch, without
    /// leave to move the branch.
    #[error("branch elsewhere: {0}")]
    Elsewhere(String),
    /// Preview only: the workspace is there but nothing listens on its port.
    #[error("nothing is listening on port {port} in {branch}")]
    PortClosed { branch: String, port: u16 },
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl From<sqlx::Error> for ApiErr {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::RowNotFound => ApiErr::NotFound("row".into()),
            other => ApiErr::Internal(other.into()),
        }
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            ApiErr::Unauthorized => (StatusCode::UNAUTHORIZED, error_codes::UNAUTHORIZED),
            ApiErr::Forbidden(_) => (StatusCode::FORBIDDEN, error_codes::FORBIDDEN),
            ApiErr::NotFound(_) => (StatusCode::NOT_FOUND, error_codes::NOT_FOUND),
            ApiErr::BadRequest(_) => (StatusCode::BAD_REQUEST, error_codes::BAD_REQUEST),
            ApiErr::Conflict(_) => (StatusCode::CONFLICT, error_codes::CONFLICT),
            ApiErr::Busy(_) => (StatusCode::CONFLICT, error_codes::CONFLICT),
            ApiErr::Stale(_) => (StatusCode::CONFLICT, error_codes::STALE),
            ApiErr::Rejected(_) => (StatusCode::UNPROCESSABLE_ENTITY, error_codes::REJECTED),
            ApiErr::Elsewhere(_) => (StatusCode::CONFLICT, error_codes::BRANCH_ELSEWHERE),
            ApiErr::NodeOffline(_) => (StatusCode::SERVICE_UNAVAILABLE, error_codes::NODE_OFFLINE),
            ApiErr::PortClosed { .. } => {
                (StatusCode::SERVICE_UNAVAILABLE, error_codes::NODE_OFFLINE)
            }
            ApiErr::Internal(e) => {
                tracing::error!(error = ?e, "internal API error");
                (StatusCode::INTERNAL_SERVER_ERROR, error_codes::INTERNAL)
            }
        };
        // `code` already says which kind it is; people read `message`.
        let message = match self {
            ApiErr::Forbidden(m)
            | ApiErr::Conflict(m)
            | ApiErr::Stale(m)
            | ApiErr::BadRequest(m)
            | ApiErr::Elsewhere(m)
            | ApiErr::NodeOffline(m) => m,
            e => e.to_string(),
        };
        (
            status,
            Json(ApiError {
                code: code.into(),
                message,
            }),
        )
            .into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiErr>;
