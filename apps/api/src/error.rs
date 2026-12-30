use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use veyra_core::Error;
use serde_json::json;

pub type Result<T, E = ApiError> = std::result::Result<T, E>;

/// Who was refused what for lack of a permission.
#[derive(Clone)]
pub struct Denial {
    pub message: String,
    pub organization: uuid::Uuid,
    pub actor: String,
}

#[derive(Debug)]
pub struct ApiError(pub Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        Self(e)
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self(Error::Internal(e))
    }
}
impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        Self(match &e {
            sqlx::Error::RowNotFound => Error::NotFound("resource"),
            sqlx::Error::Database(d) if d.is_unique_violation() => Error::conflict("already exists"),
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => {
                Error::conflict("refers to something that does not exist here, or is still in use")
            }
            _ => Error::Internal(e.into()),
        })
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = match &self.0 {
            Error::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Error::Forbidden(_) | Error::Denied { .. } => (StatusCode::FORBIDDEN, "forbidden"),
            Error::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Error::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            Error::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Error::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        };
        let message = match &self.0 {
            // Details stay in the log, next to the request id the caller can quote.
            Error::Internal(e) => {
                tracing::error!("{e:#}");
                "internal error".into()
            }
            e => e.to_string(),
        };
        let mut response = (status, Json(json!({"error": {"code": code, "message": message}}))).into_response();
        if let Error::Denied { message, organization, actor } = self.0 {
            // Picked up by `middleware::denials`, which can reach the database.
            response.extensions_mut().insert(Denial { message, organization, actor });
        }
        response
    }
}
