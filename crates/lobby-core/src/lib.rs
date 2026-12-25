//! Identity, settings, the Nostr protocol and the room of btm-lobby (docs/DESIGN.md).

pub mod client;
mod error;
pub mod identity;
pub mod marks;
pub mod mods;
pub mod protocol;
pub mod room;
pub mod settings;
pub mod text;

pub use client::LobbyClient;
pub use error::{Error, Result};
pub use identity::Identity;
pub use nostr::prelude::PublicKey;
pub use settings::Settings;
