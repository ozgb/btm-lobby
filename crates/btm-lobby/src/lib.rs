//! The btm-lobby app's logic (docs/DESIGN.md section 5), apart from its window.
//!
//! [`lobby::Lobby`] is the state machine: messages in, state and effects out, with no I/O.
//! [`services::Services`] runs the effects and subscriptions; [`driver::Driver`] ties the two
//! together without a window, the way the iced app does with one.

pub mod browser;
pub mod btm_config;
pub mod builds;
pub mod colors;
pub mod conflicts;
pub mod dm_read;
pub mod downloaded;
pub mod driver;
pub mod fetch;
pub mod find_game;
pub mod install;
pub mod interfaces;
pub mod lobby;
pub mod manifest;
pub mod maps;
pub mod opened;
pub mod originals;
pub mod packs;
pub mod rejoin;
pub mod services;
pub mod store;
pub mod units;

pub use lobby::{Effect, Lobby, Msg, Page, Sub};
pub use services::Services;
