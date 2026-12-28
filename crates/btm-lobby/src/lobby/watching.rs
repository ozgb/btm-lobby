//! Watching a running match (docs/DESIGN.md 3.11): the host's rule, and the watcher's way in.

use lobby_core::protocol::{Listing, ListingState, WATCH_DELAY_MAX};
use lobby_core::room::{Admit, Heard};

use super::*;

/// The delay a new room watches with, in seconds.
pub const DEFAULT_WATCH_DELAY: u32 = 120;
/// The delays a room offers.
pub const WATCH_DELAYS: [u32; 5] = [0, 60, 120, 300, 600];
/// Who a room can let watch.
pub const WATCH_RULES: [JoinRule; 3] = [JoinRule::Friends, JoinRule::Following, JoinRule::Everyone];

/// What a room says of watching it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchSetting {
    pub on: bool,
    /// Who may, for the host alone.
    pub who: Option<JoinRule>,
    /// Seconds behind the players.
    pub delay: u32,
    /// This player chooses it.
    pub mine: bool,
}

/// The reply codes and the go-ahead for a watcher at the address just heard.
pub(super) fn tell_watched(h: &HostSession, heard: Heard) -> Vec<Effect> {
    let (Some(net), Some(room)) = (h.net, h.room.as_ref()) else {
        return Vec::new();
    };
    let lines = returning::reply_codes(h, &net, heard.addr, heard.lan);
    if lines.is_empty() {
        return Vec::new();
    }
    let lan = near(&net)
        .filter(|n| *heard.addr.ip() == n.outside)
        .map(|n| n.lan);
    vec![
        Effect::TellBtm(lines),
        Effect::Send(vec![room.watcher_launch(heard.from, lan)]),
    ]
}

impl Lobby {
    /// Whether this player can ask to watch `listing` now; the host's rule decides.
    pub fn can_watch(&self, listing: &Listing) -> bool {
        listing.host != self.me
            && listing.content.watch
            && listing.content.state == ListingState::Started
            && matches!(self.session, Session::None)
            && self.btm == BtmState::Idle
            && !self.is_downloading_for_a_game()
            // watching would give up the seat this player can still go back to
            && !self
                .rejoin_offer()
                .is_some_and(|o| o.saved.game == listing.game)
            && Build::parse(&listing.content.btm).is_some()
            && listing.content.mods.is_some()
            && matches!(self.connection, Connection::Online(_))
    }

    /// Whether this player is in a room only to watch its match.
    pub fn is_watching(&self) -> bool {
        matches!(&self.session, Session::Guest(g) if g.view.is_watching())
    }

    /// What the room says of watching it; `None` when nothing is known of it.
    pub fn watch_setting(&self) -> Option<WatchSetting> {
        match &self.session {
            Session::Host(h) => h.takes_watch.then_some(WatchSetting {
                on: h.watch_on,
                who: Some(h.watch_who),
                delay: h.watch_delay,
                mine: h.phase == HostPhase::Open,
            }),
            Session::Guest(g) => g.view.watch_delay().map(|delay| WatchSetting {
                on: true,
                who: None,
                delay,
                mine: false,
            }),
            Session::None => None,
        }
    }

    /// Changes the hosted room's rule for watchers, before the match.
    pub(super) fn edit_watch(&mut self, f: impl FnOnce(&mut HostSession)) -> Vec<Effect> {
        let Session::Host(h) = &mut self.session else {
            return Vec::new();
        };
        if h.phase != HostPhase::Open || !h.takes_watch {
            return Vec::new();
        }
        f(h);
        h.watch_delay = h.watch_delay.min(WATCH_DELAY_MAX);
        self.apply_watch()
    }

    /// Gives the hosted room the rule for watchers as it is now.
    pub(super) fn apply_watch(&mut self) -> Vec<Effect> {
        let Session::Host(h) = &self.session else {
            return Vec::new();
        };
        if h.room.is_none() {
            return Vec::new();
        }
        let watch = self.watch_rule(h);
        self.with_room(|r| {
            // the listing and the guests' `room` only change with the delay
            r.set_watch(watch)
        })
    }

    pub(super) fn watch_rule(&self, h: &HostSession) -> Option<(Admit, u32)> {
        (h.takes_watch && h.watch_on).then(|| (self.admit(h.watch_who), h.watch_delay))
    }

    /// Asks to watch a running match, as `join` does for an open room.
    pub(super) fn watch(&mut self, game: &str, host: PublicKey) -> Vec<Effect> {
        self.watch_wanted = Some(game.to_string());
        self.join(game, host)
    }

    /// Sends the watcher's address again while no `launch` answers it; `Some` to give up.
    pub(super) fn tick_watch(&mut self) -> (Vec<Effect>, Option<&'static str>) {
        let now = self.now;
        let Session::Guest(g) = &mut self.session else {
            return (Vec::new(), None);
        };
        let Some((sent_at, tries)) = g.watch_addr else {
            return (Vec::new(), None);
        };
        if g.phase != GuestPhase::Seated || now < sent_at + JOIN_RESEND {
            return (Vec::new(), None);
        }
        if tries >= JOIN_TRIES {
            return (Vec::new(), Some("The host didn't answer."));
        }
        let addr = g.net.and_then(|net| my_addr(&g.view, &net));
        g.watch_addr = Some((now, tries + 1));
        (send(addr.into_iter().collect()), None)
    }

    /// A watcher has every file of the mods and a btm that takes them: the host hears where it
    /// is, once.
    pub(super) fn watch_ready(&mut self) -> Vec<Effect> {
        let now = self.now;
        let Session::Guest(g) = &mut self.session else {
            return Vec::new();
        };
        if !g.view.set_watch_mods_ready() {
            return Vec::new();
        }
        g.watch_addr = Some((now, 1));
        let addr = g.net.and_then(|net| my_addr(&g.view, &net));
        send(addr.into_iter().collect())
    }
}
