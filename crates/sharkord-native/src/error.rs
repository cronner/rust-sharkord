use sharkord_core::CoreError;

use crate::trpc::TrpcError;

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("login failed: {0}")]
    Login(String),
    /// `/reset-password` failed; the text is the server's own message so the
    /// login screen can show it directly.
    #[error("{0}")]
    ResetPassword(String),
    #[error("forbindelsen til serveren timede ud")]
    ConnectTimeout,
    #[error(transparent)]
    Trpc(#[from] TrpcError),
    #[error(transparent)]
    Core(#[from] CoreError),
}
