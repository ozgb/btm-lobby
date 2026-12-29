//! Coming back into a match (docs/DESIGN.md 3.10): the host's setting and the reply codes its
//! btm is told, and the offer a dropped guest gets.

use std::path::PathBuf;

use lobby_core::protocol::{
    Body, Build, Listing, ListingContent, ListingState, MatchOptions, Message, REJOIN_MAX,
};
use lobby_core::room::{GuestStatus, GuestView, Heard, Outgoing};
use lobby_net::{Ended, Outcome, Outside, invite_addr, invite_code};

use super::*;

/// The `addr`s a returning guest sends after the first, a relay losing one now and then.
const ADDR_RESENDS: u8 = 6;
/// Closed rooms that are remembered for what may be loaded from disk.
const CLOSED_MAX: usize = 32;

/// What the host's btm is told of a guest's address, so that it punches there: a reply code for
/// each address it may send to.
pub(super) fn tell_btm(h: &HostSession, heard: Heard) -> Option<Effect> {
    let net = h.net?;
    if !h.takes_rejoin || h.rejoin_secs == 0 {
        return None;
    }
    let lines = reply_codes(h, &net, heard.addr, heard.lan);
    (!lines.is_empty()).then_some(Effect::TellBtm(lines))
}

/// The reply codes for a newcomer at `addr`, and at `lan` when it is near.
pub(super) fn reply_codes(
    h: &HostSession,
    net: &NetInfo,
    addr: SocketAddrV4,
    lan: Option<SocketAddrV4>,
) -> Vec<String> {
    let code = |addr| {
        let outside = Outside {
            addr,
            symmetric: false,
            forwarded: false,
        };
        invite_code(&outside, &h.secret)
    };
    let outside = usable_peer(addr, net.loopback).then_some(addr);
    let near = lan.filter(|a| is_near(net, addr, *a));
    outside.into_iter().chain(near).map(code).collect()
}

impl Lobby {
    /// The seat this player can go back to now.
    pub fn rejoin_offer(&self) -> Option<&Offer> {
        let idle = matches!(self.session, Session::None) && self.btm == BtmState::Idle;
        self.rejoin
            .as_ref()
            .filter(|o| idle && o.left(self.now) > 0)
    }

    /// Whether the seat can be taken up at once.
    pub fn can_rejoin(&self) -> bool {
        self.rejoin_offer().is_some()
            && !self.is_downloading_for_a_game()
            && matches!(self.connection, Connection::Online(_))
    }

    /// How long the room keeps a dropped player's seat, in seconds, and whether this player
    /// chooses it; `None` when nothing is known of it.
    pub fn rejoin_setting(&self) -> Option<(u32, bool)> {
        match &self.session {
            Session::Host(h) => h
                .takes_rejoin
                .then_some((h.rejoin_secs, h.phase == HostPhase::Open)),
            Session::Guest(g) => g.view.rejoin_secs().map(|secs| (secs, false)),
            Session::None => None,
        }
    }

    pub(super) fn set_rejoin_secs(&mut self, secs: u32) -> Vec<Effect> {
        let Session::Host(h) = &mut self.session else {
            return Vec::new();
        };
        if h.phase != HostPhase::Open || !h.takes_rejoin {
            return Vec::new();
        }
        h.rejoin_secs = secs.min(REJOIN_MAX);
        let kept = Some(h.rejoin_secs);
        self.with_room(|r| r.set_rejoin_secs(kept))
    }

    pub(super) fn match_flags(
        &mut self,
        token: u64,
        rejoin: bool,
        watch: bool,
        options: bool,
    ) -> Vec<Effect> {
        let Session::Host(h) = &mut self.session else {
            return Vec::new();
        };
        if h.token != token || h.phase == HostPhase::Started {
            return Vec::new();
        }
        h.takes_rejoin = rejoin;
        h.takes_watch = watch;
        h.takes_options = Some(options);
        let kept = rejoin.then_some(h.rejoin_secs);
        if h.room.is_none() {
            return Vec::new();
        }
        let mut fx = self.with_room(|r| r.set_rejoin_secs(kept));
        fx.extend(self.apply_watch());
        fx
    }

    /// Gives up the seat that is kept, and removes what is on disk of it.
    pub(super) fn end_rejoin(&mut self) -> Vec<Effect> {
        self.rejoin = None;
        let kept = self.rejoin_kept.take();
        kept.map(|dir| Effect::Rejoin(RejoinEffect::Remove(dir)))
            .into_iter()
            .collect()
    }

    fn keep_rejoin(&mut self, offer: Offer) -> Effect {
        let saved = offer.saved.clone();
        self.rejoin_kept = Some(saved.launch.net_out.clone());
        self.rejoin = Some(offer);
        Effect::Rejoin(RejoinEffect::Save(Box::new(saved)))
    }

    /// A room closed while this player wasn't in it.
    pub(super) fn room_closed(&mut self, host: PublicKey, game: &str) -> Vec<Effect> {
        if !matches!(self.session, Session::None) {
            return Vec::new();
        }
        let kept = self.rejoin.as_ref();
        if kept.is_some_and(|o| o.saved.host == host && o.saved.game == game) {
            return self.end_rejoin();
        }
        let room = (host, game.to_string());
        if !self.closed_rooms.contains(&room) {
            if self.closed_rooms.len() == CLOSED_MAX {
                self.closed_rooms.remove(0);
            }
            self.closed_rooms.push(room);
        }
        Vec::new()
    }

    pub(super) fn rejoin_loaded(&mut self, offer: Option<Offer>) -> Vec<Effect> {
        let Some(offer) = offer else {
            return Vec::new();
        };
        let dir: PathBuf = offer.saved.launch.net_out.clone();
        let room = (offer.saved.host, offer.saved.game.clone());
        if !matches!(self.session, Session::None) || self.closed_rooms.contains(&room) {
            return vec![Effect::Rejoin(RejoinEffect::Remove(dir))];
        }
        self.rejoin_kept = Some(dir);
        self.rejoin = Some(offer);
        if self.page == Page::Games && self.outcome.is_none() && self.btm == BtmState::Idle {
            self.outcome = Some(Finished {
                outcome: None,
                text: "You were dropped from a match, or the lobby closed during it.".into(),
                code: None,
                lockstep: None,
                log: None,
                watched: false,
            });
            self.page = Page::Outcome;
        }
        Vec::new()
    }

    /// Before the outcome of a guest's btm is shown: keeps the way back into its match, or gives
    /// it up.
    pub(super) fn note_drop(&mut self, result: &Result<Ended, String>) -> Vec<Effect> {
        let Session::Guest(g) = &self.session else {
            return Vec::new();
        };
        // a watcher has no seat to come back to
        if g.view.is_watching() {
            return Vec::new();
        }
        // without the exit code nothing is known, and what is kept stays
        let Ok(ended) = result else {
            return Vec::new();
        };
        if ended.outcome == Outcome::Finished || g.view.status() == GuestStatus::Closed {
            return self.end_rejoin();
        }
        let Some(secs) = ended.rejoin else {
            return self.end_rejoin();
        };
        // a try that didn't get back in: the time still runs from the drop
        let refused = matches!(ended.outcome, Outcome::Error | Outcome::NeverStarted);
        if g.returning && refused {
            return match g.dropped.clone() {
                Some(offer) => vec![self.keep_rejoin(offer)],
                None => Vec::new(),
            };
        }
        match self.saved_now() {
            Some(saved) => vec![self.keep_rejoin(Offer { saved, secs })],
            None => self.end_rejoin(),
        }
    }

    /// What it would take to come back into the match the guest's btm is in.
    fn saved_now(&self) -> Option<Saved> {
        let Session::Guest(g) = &self.session else {
            return None;
        };
        let mut launch = g.launch.clone().filter(|l| !l.watch)?;
        launch.rejoin = true;
        // a player on its way back hears no `room`, which would name the map
        let map = if g.returning {
            &g.listing.content.map
        } else {
            g.view.map()
        };
        Some(Saved {
            game: g.view.game().to_string(),
            host: g.view.host(),
            title: g.listing.content.title.clone(),
            map: map.to_string(),
            btm: g.build.build.wire(),
            launch,
            seen: self.now,
        })
    }

    pub(super) fn tick_rejoin(&mut self) -> Vec<Effect> {
        let slow = self.ticks.is_multiple_of(SLOW_TICKS);
        let running = self.btm == BtmState::Running;
        match &mut self.session {
            Session::None => {
                if self.rejoin.as_ref().is_some_and(|o| o.left(self.now) == 0) {
                    return self.end_rejoin();
                }
            }
            // noted while it runs: a computer that loses power says nothing at the end
            Session::Guest(g) if running && slow && g.phase == GuestPhase::Launched => {
                let mut fx = Vec::new();
                if g.addr_resends > 0 {
                    g.addr_resends -= 1;
                    fx.extend(g.net.map(|net| Effect::Send(vec![back_addr(g, &net)])));
                }
                let secs = match &g.dropped {
                    Some(offer) => offer.secs,
                    None => g.view.rejoin_secs().unwrap_or(DEFAULT_REJOIN_SECS),
                };
                if secs > 0
                    && let Some(saved) = self.saved_now()
                {
                    fx.push(self.keep_rejoin(Offer { saved, secs }));
                }
                return fx;
            }
            _ => {}
        }
        Vec::new()
    }

    /// Takes the kept seat up: the same port, then btm with `--rejoin`.
    pub(super) fn rejoin_match(&mut self) -> Vec<Effect> {
        if !self.can_rejoin() {
            return Vec::new();
        }
        let Some(offer) = self.rejoin.clone() else {
            return Vec::new();
        };
        let saved = offer.saved.clone();
        let Some(build) = Build::parse(&saved.btm) else {
            return self.fail("That match's btm build can't be read.");
        };
        let token = self.next_token();
        let view = GuestView::returning(
            saved.game.clone(),
            saved.host,
            self.me,
            saved.launch.invite.clone(),
        );
        let listing = Listing {
            game: saved.game,
            host: saved.host,
            created_at: self.now,
            expires_at: None,
            content: ListingContent {
                title: saved.title,
                map: saved.map,
                commander_death: false,
                options: MatchOptions::default(),
                ask: false,
                btm: saved.btm,
                mods: Some(Vec::new()),
                mods_rev: 0,
                seats: Vec::new(),
                state: ListingState::Started,
                watch: false,
            },
        };
        let port = saved.launch.port;
        self.session = Session::Guest(Box::new(GuestSession {
            phase: GuestPhase::Discovering,
            listing,
            view,
            token,
            net: None,
            build: RoomBuild {
                build,
                program: saved.launch.btm.clone(),
            },
            mods_seen: Some(0),
            ready_sent_at: 0,
            fallback: None,
            launch: Some(saved.launch),
            returning: true,
            dropped: Some(offer),
            watch_addr: None,
            addr_resends: 0,
        }));
        self.outcome = None;
        self.notice = None;
        self.kill_requested = false;
        self.host_form = None;
        self.join_prompt = None;
        self.finding_newest = false;
        self.close_loader();
        self.map_picker = None;
        self.chat_input.clear();
        self.page = Page::Match;
        vec![Effect::ReopenEndpoint { token, port }]
    }

    /// The port of a returning guest is known from outside again: the host hears of it, and btm
    /// starts.
    pub(super) fn go_back(&mut self, net: NetInfo) -> Vec<Effect> {
        let Session::Guest(g) = &mut self.session else {
            return Vec::new();
        };
        let Some(launch) = g.launch.clone() else {
            return Vec::new();
        };
        g.net = Some(net);
        g.phase = GuestPhase::Launched;
        g.addr_resends = ADDR_RESENDS;
        let addr = back_addr(g, &net);
        let token = g.token;
        self.btm = BtmState::Starting;
        self.left = None;
        vec![
            Effect::Send(vec![addr]),
            Effect::StartGuest { token, launch },
        ]
    }
}

/// The `addr` of a returning guest. Its LAN address goes to a host that was found on this
/// network or behind the same outside IP.
fn back_addr(g: &GuestSession, net: &NetInfo) -> Outgoing {
    let host = g.view.invite().and_then(invite_addr);
    let lan = near(net)
        .filter(|n| host.is_some_and(|h| *h.ip() == n.outside || h.ip().is_private()))
        .map(|n| n.lan.to_string());
    Outgoing {
        to: vec![g.view.host()],
        message: Message::new(
            g.view.game(),
            Body::Addr {
                addr: net.outside.addr.to_string(),
                lan,
            },
        ),
    }
}
