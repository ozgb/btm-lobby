//! STUN, port mapping, the hole punch, the invite code and launching btm (docs/DESIGN.md, sections 3 and 4).
//!
//! A lobby binds an [`Endpoint`], learns its address from outside with [`Endpoint::discover`], builds the invite code with
//! [`invite_code`], punches, releases the port and starts btm with a [`HostLaunch`] or a [`GuestLaunch`]. Calls that wait
//! (STUN, the router, the punch, btm) block the calling thread and say so; an app runs them on a blocking thread (an iced
//! `Task`, for example) and gets the value back. Every type is owned, `Send` and `'static`.
mod btm_log;
mod endpoint;
mod error;
mod invite;
mod launch;
mod portmap;
mod stun;
mod version;

pub use btm_log::{BtmLog, LOGS_KEPT};
pub use endpoint::{
    Config, DEFAULT_STUN, Endpoint, Mode, Outside, Released, Role, is_public, lan_address,
};
pub use error::Error;
pub use invite::{Secret, invite_addr, invite_code, lan_invite};
pub use launch::{
    Computer, Difficulty, EXTRA_ARGS_ENV, Ended, GuestLaunch, HostLaunch, LOCKSTEP_FILE,
    MatchOptions, ModArg, ModSet, Outcome, REJOIN_FILE, REJOIN_SECS_MAX, Running, Seat, Side,
    Sight, SingleLaunch, WATCH_DELAY_MAX, WATCHERS_MAX, Watchers, rejoin_secs,
};
pub use portmap::{PortMapping, Router};
pub use version::{
    BtmVersion, btm_check_mods, btm_config_schema, btm_mods, btm_takes_match_options,
    btm_takes_own_colors, btm_takes_rejoin, btm_takes_watch, btm_version, version_text,
};
