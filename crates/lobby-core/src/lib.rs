//! Identity, settings, the Nostr protocol and the room of btm-lobby (docs/DESIGN.md).

pub mod client;
pub mod comments;
pub mod dm;
mod error;
mod heard;
pub mod identity;
pub mod marks;
pub mod mods;
mod outbox;
pub mod packs;
pub mod protocol;
pub mod room;
pub mod settings;
pub mod text;
pub mod users;

pub use client::LobbyClient;
pub use error::{Error, Result};
pub use identity::{Identity, Nsec};
pub use nostr::prelude::{EventId, PublicKey};
pub use settings::Settings;
