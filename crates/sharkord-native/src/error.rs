use sharkord_core::CoreError;

use crate::trpc::TrpcError;

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("login failed: {0}")]
    Login(String),
    #[error("forbindelsen til serveren timede ud")]
    ConnectTimeout,
    #[error(transparent)]
    Trpc(#[from] TrpcError),
    #[error(transparent)]
    Core(#[from] CoreError),
}
