use newerdb_protocol::ErrorResponse;
use thiserror::Error;

pub type EngineResult<T> = Result<T, EngineError>;

#[derive(Debug, Clone, Error)]
#[error("{sqlstate}: {message}")]
pub struct EngineError {
    pub sqlstate: &'static str,
    pub message: String,
    pub position: Option<u32>,
    pub retryable: bool,
}

impl EngineError {
    #[must_use]
    pub fn new(sqlstate: &'static str, message: impl Into<String>) -> Self {
        Self {
            sqlstate,
            message: message.into(),
            position: None,
            retryable: false,
        }
    }

    #[must_use]
    pub fn at(mut self, position: u32) -> Self {
        self.position = Some(position);
        self
    }

    #[must_use]
    pub const fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    #[must_use]
    pub fn serialization_failure(message: impl Into<String>) -> Self {
        Self::new("40001", message).retryable()
    }

    #[must_use]
    pub fn feature_not_supported(message: impl Into<String>) -> Self {
        Self::new("0A000", message)
    }
}

impl From<EngineError> for ErrorResponse {
    fn from(error: EngineError) -> Self {
        Self {
            sqlstate: error.sqlstate.to_owned(),
            severity: "ERROR".to_owned(),
            message: error.message,
            position: error.position,
            retryable: error.retryable,
        }
    }
}
