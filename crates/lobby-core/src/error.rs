use std::path::PathBuf;

/// Everything lobby-core can fail with.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no config directory: set BTM_LOBBY_CONFIG_DIR")]
    NoConfigDir,
    #[error("no data directory: set BTM_LOBBY_DATA_DIR")]
    NoDataDir,
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {message}")]
    Config { path: PathBuf, message: String },
    #[error("invalid relay URL {0:?}: use ws:// or wss://")]
    RelayUrl(String),
    #[error("this isn't an nsec, which starts with nsec1")]
    SecretKey,
    #[error("this is the nsec of the account you use now")]
    SameAccount,
    #[error("no relays configured")]
    NoRelays,
    #[error("invalid public key {0:?}")]
    PublicKey(String),
    #[error("invalid message: {0}")]
    Protocol(String),
    #[error("nostr: {0}")]
    Nostr(String),
    #[error("no relay accepted the event: {0}")]
    NotPublished(String),
    #[error("not every relay answered when asked for your follow list, so it was left as it is")]
    ContactsUnavailable,
    #[error("no relay answered")]
    NoAnswer,
    #[error("not every relay answered when asked for the profile you have, so none was published")]
    ProfileUnknown,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

impl From<nostr::error::Error> for Error {
    fn from(e: nostr::error::Error) -> Self {
        Self::Nostr(e.to_string())
    }
}

impl From<nostr_sdk::error::Error> for Error {
    fn from(e: nostr_sdk::error::Error) -> Self {
        Self::Nostr(e.to_string())
    }
}
