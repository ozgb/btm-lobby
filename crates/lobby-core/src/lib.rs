//! Identity, settings, the Nostr protocol and the room of btm-lobby (docs/DESIGN.md).

mod error;
pub mod identity;
pub mod protocol;
pub mod room;
pub mod settings;

pub use error::{Error, Result};
pub use identity::Identity;
pub use nostr::prelude::PublicKey;
pub use settings::Settings;
