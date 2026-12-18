#[derive(Debug, Clone, thiserror::Error)]
pub enum CoreError {
    #[error("ugyldigt svar fra serveren: {0}")]
    Json(String),
    #[error("serveren kræver en adgangskode")]
    NeedsServerPassword { handshake_hash: String },
}
