//! The room (DESIGN section 2.4): the host's state machine and the guest's view of it.
//!
//! Both are pure: they take messages in and hand back the messages to send, with no I/O.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddrV4};

use nostr::prelude::PublicKey;

use crate::mods::{Digest, RoomMod, check_room_mods, is_computer_name};
use crate::protocol::{
    Body, CHAT_MAX, ListingContent, ListingState, MAP_MAX, MAX_COLOR, MAX_SEATS, MAX_TEAM,
    MIN_SEATS, MatchOptions, Message, REJOIN_MAX, RefuseReason, Rgb, Seat, SeatComputer, SeatKind,
    SeatReady, Side, Suggestion, TITLE_MAX, WATCH_DELAY_MAX,
};
use crate::settings::clean_name;
use crate::text::clean_text;

/// Chat lines a room keeps.
pub const CHAT_LOG_MAX: usize = 200;
/// `join`, `seat`, `addr` and `chat` messages one key may send in a burst; past that, one a
/// second. The rest are dropped.
pub const SENDER_BURST: u32 = 10;
/// Keys the room keeps a bucket for before it forgets those whose buckets are full.
const SENDERS_MAX: usize = 256;
/// Join requests a room keeps; past this the oldest goes, unanswered.
pub const REQUESTS_MAX: usize = 20;
/// Keys a room lets watch; btm itself lets fewer watch at once.
pub const WATCHERS_MAX: usize = 32;
/// Declines that refuse a key for the rest of the room; before that it may ask again, so
/// one misclick doesn't shut a player out.
pub const DECLINES_MAX: u8 = 3;
/// Suggestions a room keeps of one guest; past this its oldest goes.
pub const SUGGESTIONS_MAX: usize = 5;
const DEFAULT_NAME: &str = "Player";
const AI_NAME: &str = "AI";

/// A message to send to some lobbies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub to: Vec<PublicKey>,
    pub message: Message,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    pub from: PublicKey,
    /// Empty for a suggestion.
    pub text: String,
    pub suggests: Option<Suggestion>,
    /// What the host did with the suggestion, once it did.
    pub accepted: Option<bool>,
}

impl ChatLine {
    fn text(from: PublicKey, text: String) -> Self {
        Self {
            from,
            text,
            suggests: None,
            accepted: None,
        }
    }

    fn suggestion(from: PublicKey, what: Suggestion) -> Self {
        Self {
            from,
            text: String::new(),
            suggests: Some(what),
            accepted: None,
        }
    }
}

/// A change to one seat; `None` leaves that field as it is, but a `color` alone takes the
/// seat's `rgb` away.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeatChange {
    pub side: Option<Side>,
    pub color: Option<u8>,
    pub rgb: Option<Rgb>,
    pub team: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RoomError {
    #[error("a room has {MIN_SEATS} to {MAX_SEATS} seats")]
    SeatCount,
    #[error("no such seat")]
    NoSuchSeat,
    #[error("a person has that seat")]
    SeatTaken,
    #[error("the seat isn't open")]
    SeatNotOpen,
    #[error("the seat isn't a computer's")]
    NotComputer,
    #[error("the room has no such AI")]
    NoSuchAi,
    #[error("colour must be 0 to {MAX_COLOR}")]
    BadColor,
    #[error("another seat has that colour")]
    ColorTaken,
    #[error("this room's btm shows only the game's colours")]
    NoOwnColors,
    #[error("team must be 0 to {MAX_TEAM}")]
    BadTeam,
    #[error("no such guest")]
    NoSuchGuest,
    #[error("no such request")]
    NoSuchRequest,
    #[error("no seat is open")]
    Full,
    #[error("the room has already started or closed")]
    NotOpen,
    #[error("the room hasn't started")]
    NotStarted,
    #[error("at least two seats must be taken")]
    TooFewPlayers,
    #[error("everyone is on one team")]
    OneTeam,
    #[error("two seats have the same colour")]
    SameColor,
    #[error("waiting for a guest's network address")]
    NoAddress,
    #[error("waiting for a guest to get the mods")]
    ModsNotReady,
    #[error("waiting for a guest to be ready")]
    NotReady,
    #[error("a room can't carry those mods and settings: too many, one twice, or too large")]
    BadMods,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomState {
    Open,
    Started,
    Closed,
}

/// What the host knows about a seated guest from its `join` and `addr` messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guest {
    pub pubkey: PublicKey,
    pub name: String,
    /// The guest's btm version label.
    pub btm: String,
    /// Outside UDP address, `ip:port`, from the guest's first usable `addr` after its `accept`.
    pub addr: Option<String>,
    /// Address on the guest's own network, from the same message.
    pub lan: Option<SocketAddrV4>,
    /// The `mods_rev` of the guest's last `mods_ready`.
    pub mods_ready: Option<u64>,
}

/// Who the room seats on `join` without asking the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admit {
    Everyone,
    /// Only these keys; a `join` from any other goes on the request list.
    Keys(HashSet<PublicKey>),
}

impl Admit {
    fn lets_in(&self, pubkey: &PublicKey) -> bool {
        match self {
            Admit::Everyone => true,
            Admit::Keys(keys) => keys.contains(pubkey),
        }
    }
}

/// A `join` waiting for the host to accept or decline it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub pubkey: PublicKey,
    pub name: String,
    /// The requester's btm version label.
    pub btm: String,
    /// Whether the requester's lobby can say it is ready.
    pub can_ready: bool,
    /// Times the host has declined this key in this room.
    pub declined: u8,
}

/// What a guest would like to play, waiting for the host to do it or dismiss it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggested {
    /// The guests who want it, the first to say so first; never empty.
    pub by: Vec<PublicKey>,
    pub what: Suggestion,
}

/// How a room starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomSetup {
    pub game: String,
    pub title: String,
    pub map: String,
    pub commander_death: bool,
    /// In load order.
    pub mods: Vec<RoomMod>,
    /// The host's btm version label.
    pub btm: String,
    /// Number of seats, the host's included.
    pub seats: usize,
    /// The btm invite code guests get in `accept`.
    pub invite: String,
    pub admit: Admit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlayerKind {
    Host,
    Guest,
    Ai,
}

/// One btm slot of a [`LaunchPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSlot {
    pub slot: u8,
    pub kind: PlayerKind,
    pub name: String,
    pub pubkey: Option<PublicKey>,
    /// A guest's outside address, for the punch.
    pub addr: Option<String>,
    /// A guest's address on its own network, for the punch when that is the host's too.
    pub lan: Option<SocketAddrV4>,
    pub side: Side,
    pub color: u8,
    /// What every player sees it in, in place of `color`.
    pub rgb: Option<Rgb>,
    /// 0 = no team, 1 to 4.
    pub team: u8,
    /// The AI of one of the plan's mods that plays a computer's slot, in place of btm's own.
    pub computer: Option<SeatComputer>,
}

/// Everything the host's btm needs about the match, slot 0 being the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub game: String,
    pub map: String,
    pub commander_death: bool,
    pub options: MatchOptions,
    pub mods: Vec<RoomMod>,
    pub players: Vec<PlanSlot>,
}

impl LaunchPlan {
    /// Slots of computer players (`--ai`).
    pub fn ai_slots(&self) -> Vec<u8> {
        self.players
            .iter()
            .filter(|p| p.kind == PlayerKind::Ai)
            .map(|p| p.slot)
            .collect()
    }

    /// Guests' outside addresses, to punch to.
    pub fn guest_addrs(&self) -> Vec<(PublicKey, String)> {
        self.players
            .iter()
            .filter_map(|p| Some((p.pubkey?, p.addr.clone()?)))
            .collect()
    }
}

/// Where the guests behind the host's own router find the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Near {
    /// The host's address from outside, which such a guest shares.
    pub outside: Ipv4Addr,
    pub lan: SocketAddrV4,
}

/// The outside address a seated guest of a started match has just sent, and the one on its own
/// network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heard {
    pub from: PublicKey,
    pub addr: SocketAddrV4,
    pub lan: Option<SocketAddrV4>,
}

/// The host's room.
#[derive(Debug, Clone)]
pub struct Room {
    game: String,
    host: PublicKey,
    title: String,
    map: String,
    commander_death: bool,
    options: MatchOptions,
    mods: Vec<RoomMod>,
    mods_rev: u64,
    /// The last `rev` that a seat's `ready` was given.
    ready_rev: u64,
    own_colors: bool,
    /// How long a dropped player's seat is kept, in seconds; `None` when the room's btm can't.
    rejoin_secs: Option<u32>,
    /// The last address heard since the start, until it is taken.
    heard: Option<Heard>,
    /// Who may watch the match, and how many seconds behind.
    watch: Option<(Admit, u32)>,
    watchers: HashSet<PublicKey>,
    /// Seated keys that have asked to watch the match, so their lobby is in it no more.
    seated_asked: HashSet<PublicKey>,
    btm: String,
    invite: String,
    seats: Vec<Seat>,
    guests: HashMap<PublicKey, Guest>,
    /// Kicked and declined keys, with the reason a later `join` is refused.
    kicked: HashMap<PublicKey, RefuseReason>,
    declines: HashMap<PublicKey, u8>,
    admit: Admit,
    requests: VecDeque<Request>,
    suggestions: Vec<Suggested>,
    /// What the host turned down, which the same guests can't put before it again.
    dismissed: Vec<Suggested>,
    state: RoomState,
    seq: u64,
    chat: VecDeque<ChatLine>,
    buckets: HashMap<PublicKey, Bucket>,
}

/// A token bucket: one token a second, up to [`SENDER_BURST`].
#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: u32,
    at: u64,
}

impl Bucket {
    fn refill(&mut self, now: u64) {
        let gained = now.saturating_sub(self.at);
        if gained > 0 {
            let gained = u32::try_from(gained).unwrap_or(u32::MAX);
            self.tokens = self.tokens.saturating_add(gained).min(SENDER_BURST);
            self.at = now;
        }
    }
}

impl Room {
    pub fn new(host: PublicKey, host_name: &str, setup: RoomSetup) -> Result<Self, RoomError> {
        if !(MIN_SEATS..=MAX_SEATS).contains(&setup.seats) {
            return Err(RoomError::SeatCount);
        }
        check_room_mods(&setup.mods).map_err(|_| RoomError::BadMods)?;
        let mut seats: Vec<Seat> = (0..setup.seats).map(open_seat).collect();
        seats[0].kind = SeatKind::Human;
        seats[0].name = Some(name_or_default(host_name));
        seats[0].pubkey = Some(host);
        Ok(Self {
            game: setup.game,
            host,
            title: clean_text(&setup.title, TITLE_MAX),
            map: clean_text(&setup.map, MAP_MAX),
            commander_death: setup.commander_death,
            options: MatchOptions::default(),
            mods: setup.mods,
            mods_rev: 0,
            ready_rev: 0,
            own_colors: false,
            rejoin_secs: None,
            heard: None,
            watch: None,
            watchers: HashSet::new(),
            seated_asked: HashSet::new(),
            btm: setup.btm,
            invite: setup.invite,
            seats,
            guests: HashMap::new(),
            kicked: HashMap::new(),
            declines: HashMap::new(),
            admit: setup.admit,
            requests: VecDeque::new(),
            suggestions: Vec::new(),
            dismissed: Vec::new(),
            state: RoomState::Open,
            seq: 0,
            chat: VecDeque::new(),
            buckets: HashMap::new(),
        })
    }

    pub fn game(&self) -> &str {
        &self.game
    }

    pub fn host(&self) -> PublicKey {
        self.host
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn map(&self) -> &str {
        &self.map
    }

    pub fn commander_death(&self) -> bool {
        self.commander_death
    }

    pub fn options(&self) -> MatchOptions {
        self.options
    }

    /// The mods, in load order.
    pub fn mods(&self) -> &[RoomMod] {
        &self.mods
    }

    pub fn mods_rev(&self) -> u64 {
        self.mods_rev
    }

    pub fn btm(&self) -> &str {
        &self.btm
    }

    /// Whether seats can have an `rgb`.
    pub fn takes_own_colors(&self) -> bool {
        self.own_colors
    }

    /// Says whether the room's btm can show seats in an `rgb`; a new room's is taken not to.
    pub fn set_own_colors(&mut self, on: bool) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        if on == self.own_colors {
            return Ok(Vec::new());
        }
        self.own_colors = on;
        if !on {
            for seat in &mut self.seats {
                seat.rgb = None;
            }
        }
        Ok(self.room_to_all())
    }

    pub fn rejoin_secs(&self) -> Option<u32> {
        self.rejoin_secs
    }

    /// Says how long a dropped player's seat is kept, 0 for not at all; a new room says nothing.
    pub fn set_rejoin_secs(&mut self, secs: Option<u32>) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let secs = secs.map(|s| s.min(REJOIN_MAX));
        if secs == self.rejoin_secs {
            return Ok(Vec::new());
        }
        self.rejoin_secs = secs;
        Ok(self.room_to_all())
    }

    /// How far behind the players the match may be watched, `None` when it may not.
    pub fn watch_delay(&self) -> Option<u32> {
        self.watch.as_ref().map(|(_, delay)| *delay)
    }

    /// Says who may watch the match and how far behind; a new room lets nobody.
    pub fn set_watch(&mut self, watch: Option<(Admit, u32)>) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let before = self.watch_delay();
        self.watch = watch.map(|(admit, delay)| (admit, delay.min(WATCH_DELAY_MAX)));
        if self.watch_delay() == before {
            return Ok(Vec::new());
        }
        Ok(self.room_to_all())
    }

    /// Changes who may watch, as the follow lists change; also while the match runs.
    pub fn set_watch_admit(&mut self, admit: Admit) {
        if let Some((rule, _)) = &mut self.watch {
            *rule = admit;
        }
    }

    pub fn is_watching(&self, pubkey: &PublicKey) -> bool {
        self.watchers.contains(pubkey)
    }

    /// Whether a `leave` from this key is only a watcher's: it takes no seat and stops nothing.
    pub fn leaves_as_watcher(&self, pubkey: &PublicKey) -> bool {
        self.watchers.contains(pubkey) || self.seated_asked.contains(pubkey)
    }

    /// The `launch` of one watcher, whose btm may start now.
    pub fn watcher_launch(&self, to: PublicKey, lan: Option<SocketAddrV4>) -> Outgoing {
        let lan = lan.map(|a| a.to_string());
        self.to(vec![to], Body::Launch { lan })
    }

    /// The address of a seated guest or a watcher that the last message to [`Room::handle`] brought after the
    /// start: btm is to hear of it, as the guest may be on its way back.
    pub fn take_heard(&mut self) -> Option<Heard> {
        self.heard.take()
    }

    pub fn state(&self) -> RoomState {
        self.state
    }

    pub fn seats(&self) -> &[Seat] {
        &self.seats
    }

    pub fn guest(&self, pubkey: &PublicKey) -> Option<&Guest> {
        self.guests.get(pubkey)
    }

    /// Seated guests, in slot order.
    pub fn guests(&self) -> Vec<&Guest> {
        self.guest_keys()
            .iter()
            .filter_map(|k| self.guests.get(k))
            .collect()
    }

    /// Kicked, or declined [`DECLINES_MAX`] times.
    pub fn is_kicked(&self, pubkey: &PublicKey) -> bool {
        self.kicked.contains_key(pubkey)
    }

    pub fn admit(&self) -> &Admit {
        &self.admit
    }

    /// Changes who joins without asking. Requests already on the list stay there.
    pub fn set_admit(&mut self, admit: Admit) {
        self.admit = admit;
    }

    /// Join requests, oldest first.
    pub fn requests(&self) -> impl Iterator<Item = &Request> {
        self.requests.iter()
    }

    pub fn is_requesting(&self, pubkey: &PublicKey) -> bool {
        self.requests.iter().any(|r| r.pubkey == *pubkey)
    }

    /// What guests suggest, oldest first, each map and mod once.
    pub fn suggestions(&self) -> &[Suggested] {
        &self.suggestions
    }

    /// Whether a line of the chat is a suggestion that waits for the host.
    pub fn is_waiting(&self, line: &ChatLine) -> bool {
        line.suggests.as_ref().is_some_and(|what| {
            let mut all = self.suggestions.iter();
            all.any(|s| s.by.contains(&line.from) && is_same(&s.what, what))
        })
    }

    /// Takes a suggestion off the list, and keeps its guests from making it again.
    pub fn dismiss_suggestion(&mut self, what: &Suggestion) -> Vec<Outgoing> {
        let gone = self.suggestions.extract_if(.., |s| is_same(&s.what, what));
        let gone: Vec<Suggested> = gone.collect();
        let out = self.answer(&gone, false);
        self.dismissed.extend(gone);
        out
    }

    /// What the host's answer to this guest is already.
    fn answered(&self, from: &PublicKey, what: &Suggestion) -> Option<bool> {
        if self.state != RoomState::Open {
            return None;
        }
        if self.is_played(what) {
            return Some(true);
        }
        let mut dismissed = self.dismissed.iter();
        dismissed
            .any(|s| s.by.contains(from) && is_same(&s.what, what))
            .then_some(false)
    }

    /// Notes in the chat what became of these, and tells the guests.
    fn answer(&mut self, gone: &[Suggested], accepted: bool) -> Vec<Outgoing> {
        let to = self.guest_keys();
        let mut out = Vec::new();
        for s in gone {
            note_answer(&mut self.chat, s, accepted);
            if !to.is_empty() {
                let (what, by) = (s.what.clone(), s.by.clone());
                out.push(self.to(to.clone(), Body::Answer { what, by, accepted }));
            }
        }
        out
    }

    /// Whether it is one that this guest didn't have on the list, and may put there.
    fn suggest(&mut self, from: PublicKey, what: &Suggestion) -> bool {
        let is_empty = matches!(what, Suggestion::Map(m) if m.is_empty());
        let mut dismissed = self.dismissed.iter();
        if self.state != RoomState::Open
            || is_empty
            || self.is_played(what)
            || dismissed.any(|s| s.by.contains(&from) && is_same(&s.what, what))
        {
            return false;
        }
        let known = |s: &Suggested| is_same(&s.what, what);
        if self
            .suggestions
            .iter()
            .any(|s| known(s) && s.by.contains(&from))
        {
            return false;
        }
        let own = |s: &Suggested| s.by.contains(&from);
        if self.suggestions.iter().filter(|s| own(s)).count() >= SUGGESTIONS_MAX
            && let Some(oldest) = self.suggestions.iter().position(own)
        {
            self.suggestions[oldest].by.retain(|pk| *pk != from);
            self.suggestions.retain(|s| !s.by.is_empty());
        }
        match self.suggestions.iter_mut().find(|s| known(s)) {
            Some(s) => s.by.push(from),
            None => self.suggestions.push(Suggested {
                by: vec![from],
                what: what.clone(),
            }),
        }
        true
    }

    fn forget_suggestions_of(&mut self, pubkey: &PublicKey) {
        for s in &mut self.suggestions {
            s.by.retain(|pk| pk != pubkey);
        }
        self.suggestions.retain(|s| !s.by.is_empty());
    }

    fn is_played(&self, what: &Suggestion) -> bool {
        match what {
            Suggestion::Map(m) => m.eq_ignore_ascii_case(&self.map),
            Suggestion::Mod(d) => self.has_mod(d),
        }
    }

    /// What the room plays now is accepted, also when the host chose it in another way.
    fn accept_played_suggestions(&mut self) -> Vec<Outgoing> {
        let all = std::mem::take(&mut self.suggestions);
        let (played, rest) = all.into_iter().partition(|s| self.is_played(&s.what));
        self.suggestions = rest;
        let played: Vec<Suggested> = played;
        self.answer(&played, true)
    }

    /// Seated guests that haven't sent a usable address yet, in slot order.
    pub fn guests_without_addr(&self) -> Vec<PublicKey> {
        self.guests()
            .into_iter()
            .filter(|g| g.addr.is_none())
            .map(|g| g.pubkey)
            .collect()
    }

    /// Seated guests that haven't said they have the mods as they are now, in slot order.
    /// None when the room has no mods.
    pub fn guests_without_mods(&self) -> Vec<PublicKey> {
        if self.mods.is_empty() {
            return Vec::new();
        }
        self.guests()
            .into_iter()
            .filter(|g| g.mods_ready != Some(self.mods_rev))
            .map(|g| g.pubkey)
            .collect()
    }

    /// Seated guests that can say they are ready and haven't, in slot order.
    pub fn guests_not_ready(&self) -> Vec<PublicKey> {
        self.seats
            .iter()
            .filter(|s| s.is_ready() == Some(false))
            .filter_map(|s| s.pubkey)
            .collect()
    }

    /// Seated guests whose btm version label differs from the host's, to warn about.
    pub fn btm_mismatches(&self) -> Vec<PublicKey> {
        self.guests()
            .into_iter()
            .filter(|g| g.btm != self.btm)
            .map(|g| g.pubkey)
            .collect()
    }

    pub fn chat(&self) -> impl Iterator<Item = &ChatLine> {
        self.chat.iter()
    }

    /// The listing content for this room. It leaves out who is ready, which would have the
    /// listing published again for each click.
    pub fn listing(&self) -> ListingContent {
        let mut seats = self.seats.clone();
        for seat in &mut seats {
            seat.ready = None;
        }
        ListingContent {
            title: self.title.clone(),
            map: self.map.clone(),
            commander_death: self.commander_death,
            options: self.options,
            ask: self.admit != Admit::Everyone,
            btm: self.btm.clone(),
            mods: Some(self.mods.clone()),
            mods_rev: self.mods_rev,
            seats,
            state: match self.state {
                RoomState::Open => ListingState::Open,
                RoomState::Started => ListingState::Started,
                RoomState::Closed => ListingState::Closed,
            },
            watch: self.state == RoomState::Started && self.watch.is_some(),
        }
    }

    pub fn set_title(&mut self, title: &str) -> Result<(), RoomError> {
        self.require_open()?;
        self.title = clean_text(title, TITLE_MAX);
        Ok(())
    }

    /// Replaces the invite code; an open room sends it to every seated guest in a `room`.
    pub fn set_invite(&mut self, invite: String) -> Vec<Outgoing> {
        if invite == self.invite {
            return Vec::new();
        }
        self.invite = invite;
        if self.state != RoomState::Open {
            return Vec::new();
        }
        self.room_to_all()
    }

    pub fn set_map(&mut self, map: &str) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let map = clean_text(map, MAP_MAX);
        let mut answers = Vec::new();
        if map != self.map {
            self.map = map;
            answers = self.accept_played_suggestions();
            self.ask_ready_again();
        }
        let mut out = self.room_to_all();
        out.extend(answers);
        Ok(out)
    }

    pub fn set_commander_death(&mut self, on: bool) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        if on != self.commander_death {
            self.commander_death = on;
            self.ask_ready_again();
        }
        Ok(self.room_to_all())
    }

    pub fn set_options(&mut self, options: MatchOptions) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let options = options.clamped();
        if options == self.options {
            return Ok(Vec::new());
        }
        self.options = options;
        self.ask_ready_again();
        Ok(self.room_to_all())
    }

    /// Replaces the mods, their order and their settings. Every guest must then say again that
    /// it has them, and that it is ready. A seat whose AI came from a mod that has left goes back
    /// to btm's own.
    pub fn set_mods(&mut self, mods: Vec<RoomMod>) -> Result<Vec<Outgoing>, RoomError> {
        self.replace_mods(mods, |_| None)
    }

    /// `set_mods`, where `newer` names the mod that has taken the place of an AI's and has one of
    /// the same name.
    pub fn replace_mods(
        &mut self,
        mods: Vec<RoomMod>,
        newer: impl Fn(&SeatComputer) -> Option<Digest>,
    ) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        check_room_mods(&mods).map_err(|_| RoomError::BadMods)?;
        if mods == self.mods {
            return Ok(Vec::new());
        }
        self.mods = mods;
        for i in 0..self.seats.len() {
            let Some(c) = self.seats[i].computer.take() else {
                continue;
            };
            let kept = if self.has_mod(&c.digest) {
                Some(c.digest)
            } else {
                newer(&c).filter(|d| self.has_mod(d))
            };
            self.seats[i].computer = kept.map(|digest| SeatComputer { digest, ..c });
        }
        self.mods_rev += 1;
        let answers = self.accept_played_suggestions();
        self.ask_ready_again();
        let mut out = self.room_to_all();
        out.extend(answers);
        Ok(out)
    }

    /// The match is another one now, so nobody has agreed to it yet. A `ready` still on its way
    /// names the old `rev` and won't count.
    fn ask_ready_again(&mut self) {
        let ask = self.ask_ready();
        for seat in &mut self.seats {
            seat.ready = seat.ready.and(Some(ask));
        }
    }

    fn ask_ready(&mut self) -> SeatReady {
        self.ready_rev += 1;
        SeatReady {
            rev: self.ready_rev,
            on: false,
            seq: 0,
        }
    }

    /// Adds open seats or removes trailing open or computer seats.
    pub fn set_seat_count(&mut self, count: usize) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        if !(MIN_SEATS..=MAX_SEATS).contains(&count) {
            return Err(RoomError::SeatCount);
        }
        if self.seats[count.min(self.seats.len())..]
            .iter()
            .any(|s| s.kind == SeatKind::Human)
        {
            return Err(RoomError::SeatTaken);
        }
        self.seats.truncate(count);
        while self.seats.len() < count {
            self.seats.push(open_seat(self.seats.len()));
        }
        Ok(self.room_to_all())
    }

    /// Puts a computer player in an open seat.
    pub fn add_ai(&mut self, slot: u8) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let i = self.index(slot)?;
        if self.seats[i].kind != SeatKind::Open {
            return Err(RoomError::SeatNotOpen);
        }
        self.keep_colors_apart(i);
        self.seats[i].kind = SeatKind::Ai;
        self.seats[i].name = Some(AI_NAME.to_string());
        Ok(self.room_to_all())
    }

    /// Takes a computer player out, leaving the seat open.
    pub fn remove_ai(&mut self, slot: u8) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let i = self.index(slot)?;
        if self.seats[i].kind != SeatKind::Ai {
            return Err(RoomError::NotComputer);
        }
        self.clear_seat(i);
        Ok(self.room_to_all())
    }

    /// Has an AI of one of the room's mods play a computer's seat, or btm's own with `None`. The
    /// room can't tell which AIs a mod has.
    pub fn set_computer(
        &mut self,
        slot: u8,
        computer: Option<SeatComputer>,
    ) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let i = self.index(slot)?;
        if self.seats[i].kind != SeatKind::Ai {
            return Err(RoomError::NotComputer);
        }
        if let Some(c) = &computer
            && !(is_computer_name(&c.name) && self.has_mod(&c.digest))
        {
            return Err(RoomError::NoSuchAi);
        }
        self.seats[i].computer = computer;
        Ok(self.room_to_all())
    }

    fn has_mod(&self, digest: &Digest) -> bool {
        self.mods.iter().any(|m| m.digest == *digest)
    }

    /// The host changes its own seat, a computer's, or an open one; guests change their own.
    pub fn change_seat(
        &mut self,
        slot: u8,
        change: SeatChange,
    ) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let i = self.index(slot)?;
        if self.seats[i].kind == SeatKind::Human && i != 0 {
            return Err(RoomError::SeatTaken);
        }
        self.apply_change(i, change)?;
        Ok(self.room_to_all())
    }

    /// Changes several seats at once, guests' too, or none when one of them can't be.
    pub fn change_seats(
        &mut self,
        changes: &[(u8, SeatChange)],
    ) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let before = self.seats.clone();
        if let Err(e) = self.apply_changes(changes) {
            self.seats = before;
            return Err(e);
        }
        Ok(self.room_to_all())
    }

    fn apply_changes(&mut self, changes: &[(u8, SeatChange)]) -> Result<(), RoomError> {
        // open until its turn, so that a seat can take the colour that a later one gives up
        let mut kinds = Vec::new();
        for (slot, _) in changes {
            let i = self.index(*slot)?;
            kinds.push((
                i,
                std::mem::replace(&mut self.seats[i].kind, SeatKind::Open),
            ));
        }
        for ((i, kind), (_, change)) in kinds.into_iter().zip(changes) {
            self.seats[i].color = self.free_color(i, self.seats[i].color);
            self.seats[i].kind = kind;
            self.apply_change(i, *change)?;
        }
        Ok(())
    }

    /// Removes a guest and refuses it from now on. `invite`, when given, replaces the invite
    /// code, and only the guests left get it.
    pub fn kick(
        &mut self,
        pubkey: &PublicKey,
        invite: Option<String>,
    ) -> Result<Vec<Outgoing>, RoomError> {
        let i = self.seat_of(pubkey).ok_or(RoomError::NoSuchGuest)?;
        self.kicked.insert(*pubkey, RefuseReason::Kicked);
        self.guests.remove(pubkey);
        self.clear_seat(i);
        if let Some(invite) = invite {
            self.invite = invite;
        }
        let mut out = vec![self.to(vec![*pubkey], Body::Kick)];
        out.extend(self.room_to_all());
        Ok(out)
    }

    /// The host's own chat line, to every guest.
    pub fn say(&mut self, text: &str) -> Vec<Outgoing> {
        let Some(text) = clean_chat(text) else {
            return Vec::new();
        };
        self.log(ChatLine::text(self.host, text.clone()));
        let to = self.guest_keys();
        if to.is_empty() {
            return Vec::new();
        }
        vec![self.to(to, Body::Chat { text, from: None })]
    }

    /// Why the room can't start, if it can't.
    pub fn check_start(&self) -> Result<(), RoomError> {
        self.require_open()?;
        let taken: Vec<&Seat> = self
            .seats
            .iter()
            .filter(|s| s.kind != SeatKind::Open)
            .collect();
        if taken.len() < MIN_SEATS {
            return Err(RoomError::TooFewPlayers);
        }
        let team = taken[0].team;
        if team != 0 && taken.iter().all(|s| s.team == team) {
            return Err(RoomError::OneTeam);
        }
        let mut colors = HashSet::new();
        if !taken.iter().all(|s| colors.insert(s.color)) {
            return Err(RoomError::SameColor);
        }
        // the host can't punch to a guest, or give btm a slot for it, without its address
        if !self.guests_without_addr().is_empty() {
            return Err(RoomError::NoAddress);
        }
        if !self.guests_without_mods().is_empty() {
            return Err(RoomError::ModsNotReady);
        }
        if !self.guests_not_ready().is_empty() {
            return Err(RoomError::NotReady);
        }
        Ok(())
    }

    /// Seats a requester exactly as a `join` that passes [`Admit`] would.
    pub fn accept_request(&mut self, pubkey: &PublicKey) -> Result<Vec<Outgoing>, RoomError> {
        self.require_open()?;
        let at = self
            .requests
            .iter()
            .position(|r| r.pubkey == *pubkey)
            .ok_or(RoomError::NoSuchRequest)?;
        let i = self.open_seat().ok_or(RoomError::Full)?;
        let Some(r) = self.requests.remove(at) else {
            return Err(RoomError::NoSuchRequest);
        };
        Ok(self.seat_guest(r.pubkey, i, r.name, r.btm, r.can_ready))
    }

    /// Refuses a requester with `declined`. It may ask again until it has been declined
    /// [`DECLINES_MAX`] times; after that any later `join` gets `declined` too.
    pub fn decline_request(&mut self, pubkey: &PublicKey) -> Result<Vec<Outgoing>, RoomError> {
        let at = self
            .requests
            .iter()
            .position(|r| r.pubkey == *pubkey)
            .ok_or(RoomError::NoSuchRequest)?;
        self.requests.remove(at);
        let declined = self.declines.entry(*pubkey).or_default();
        *declined = declined.saturating_add(1);
        if *declined >= DECLINES_MAX {
            self.kicked.insert(*pubkey, RefuseReason::Declined);
        }
        Ok(vec![self.to(
            vec![*pubkey],
            Body::Refuse {
                reason: RefuseReason::Declined,
            },
        )])
    }

    /// Answers this and any later `join` from a key with `declined`. A seated guest stays.
    pub fn bar(&mut self, pubkey: &PublicKey) -> Vec<Outgoing> {
        self.kicked.entry(*pubkey).or_insert(RefuseReason::Declined);
        self.watchers.remove(pubkey);
        if !self.is_requesting(pubkey) {
            return Vec::new();
        }
        self.requests.retain(|r| r.pubkey != *pubkey);
        let reason = RefuseReason::Declined;
        vec![self.to(vec![*pubkey], Body::Refuse { reason })]
    }

    /// Starts the room: drops open seats, numbers the rest from 0, and returns the plan
    /// with the final `room` for the guests. Send `launch` later with [`Room::launch`].
    pub fn start(&mut self) -> Result<(LaunchPlan, Vec<Outgoing>), RoomError> {
        self.check_start()?;
        let requesters = self.take_requesters();
        self.seats.retain(|s| s.kind != SeatKind::Open);
        for (i, seat) in self.seats.iter_mut().enumerate() {
            seat.slot = i as u8;
        }
        self.state = RoomState::Started;
        self.suggestions.clear();
        let players = self
            .seats
            .iter()
            .map(|s| {
                let kind = match (s.kind, s.pubkey) {
                    (SeatKind::Ai, _) => PlayerKind::Ai,
                    (_, Some(pk)) if pk == self.host => PlayerKind::Host,
                    _ => PlayerKind::Guest,
                };
                PlanSlot {
                    slot: s.slot,
                    kind,
                    name: s.name.clone().unwrap_or_else(|| DEFAULT_NAME.into()),
                    pubkey: s.pubkey,
                    addr: s
                        .pubkey
                        .and_then(|pk| self.guests.get(&pk))
                        .and_then(|g| g.addr.clone()),
                    lan: s
                        .pubkey
                        .and_then(|pk| self.guests.get(&pk))
                        .and_then(|g| g.lan),
                    side: s.side,
                    color: s.color,
                    rgb: s.rgb,
                    team: s.team,
                    computer: s.computer.clone(),
                }
            })
            .collect();
        let plan = LaunchPlan {
            game: self.game.clone(),
            map: self.map.clone(),
            commander_death: self.commander_death,
            options: self.options,
            mods: self.mods.clone(),
            players,
        };
        let mut out = self.room_to_all();
        if !requesters.is_empty() {
            out.push(self.to(
                requesters,
                Body::Refuse {
                    reason: RefuseReason::Started,
                },
            ));
        }
        Ok((plan, out))
    }

    /// `launch` to every guest, once the host's btm is running. A guest seen from outside at
    /// the host's own address is behind the same router, and gets `near`'s address as well.
    pub fn launch(&self, near: Option<Near>) -> Result<Vec<Outgoing>, RoomError> {
        if self.state != RoomState::Started {
            return Err(RoomError::NotStarted);
        }
        let is_near = |pk: &PublicKey| {
            let addr = self.guests.get(pk).and_then(|g| g.addr.as_deref());
            near.is_some_and(|n| {
                addr.and_then(|a| a.parse::<SocketAddrV4>().ok())
                    .is_some_and(|a| *a.ip() == n.outside)
            })
        };
        let (close, far): (Vec<_>, Vec<_>) = self.guest_keys().into_iter().partition(is_near);
        let lan = near.map(|n| n.lan.to_string());
        Ok([(close, lan), (far, None)]
            .into_iter()
            .filter(|(to, _)| !to.is_empty())
            .map(|(to, lan)| self.to(to, Body::Launch { lan }))
            .collect())
    }

    /// Closes the room, telling every guest and requester.
    pub fn close(&mut self) -> Vec<Outgoing> {
        if self.state == RoomState::Closed {
            return Vec::new();
        }
        self.state = RoomState::Closed;
        let mut to = self.guest_keys();
        to.extend(self.take_requesters());
        let watching: Vec<PublicKey> = self
            .watchers
            .drain()
            .filter(|pk| !to.contains(pk))
            .collect();
        to.extend(watching);
        if to.is_empty() {
            Vec::new()
        } else {
            vec![self.to(to, Body::Closed)]
        }
    }

    /// Takes in a message from `from` at `now` (Unix seconds) and returns the replies: at most
    /// one `room` per guest. A key past its [`SENDER_BURST`] gets nothing.
    pub fn handle(&mut self, from: PublicKey, message: &Message, now: u64) -> Vec<Outgoing> {
        if message.game != self.game || from == self.host {
            return Vec::new();
        }
        if let Body::Join {
            name,
            btm,
            can_ready,
        } = &message.body
        {
            if !self.allow(from, now) {
                return Vec::new();
            }
            return self.join(from, name, btm, *can_ready);
        }
        if let Body::Watch { .. } = &message.body {
            if !self.allow(from, now) {
                return Vec::new();
            }
            return self.watch_request(from);
        }
        // a watcher has no seat, and its going takes nobody's
        if self.watchers.contains(&from) {
            match &message.body {
                Body::Leave { .. } => {
                    self.watchers.remove(&from);
                    return Vec::new();
                }
                Body::Addr { addr, lan } if self.seat_of(&from).is_none() => {
                    if self.allow(from, now)
                        && is_punch_addr(addr)
                        && let Ok(addr) = addr.parse()
                    {
                        let lan = lan.as_deref().and_then(|a| a.parse().ok());
                        self.heard = Some(Heard { from, addr, lan });
                    }
                    return Vec::new();
                }
                _ => {}
            }
        }
        let Some(i) = self.seat_of(&from) else {
            if matches!(message.body, Body::Leave { .. }) {
                self.requests.retain(|r| r.pubkey != from);
            }
            return Vec::new();
        };
        let limited = matches!(
            message.body,
            Body::Seat { .. }
                | Body::Addr { .. }
                | Body::Chat { .. }
                | Body::Ready { .. }
                | Body::Suggest { .. }
        );
        if limited && !self.allow(from, now) {
            return Vec::new();
        }
        match &message.body {
            Body::Seat {
                side,
                color,
                rgb,
                team,
            } => {
                if self.state != RoomState::Open {
                    return Vec::new();
                }
                let change = SeatChange {
                    side: *side,
                    color: *color,
                    rgb: *rgb,
                    team: *team,
                };
                let before = self.seats[i].clone();
                let _ = self.apply_change(i, change);
                if self.seats[i] == before {
                    self.room_to(vec![from])
                } else {
                    self.room_to_all()
                }
            }
            Body::Addr { addr, lan } => {
                if is_punch_addr(addr)
                    && let Some(g) = self.guests.get_mut(&from)
                {
                    g.addr = Some(addr.clone());
                    g.lan = lan.as_deref().and_then(|a| a.parse().ok());
                    if self.state == RoomState::Started
                        && let Ok(addr) = addr.parse()
                    {
                        self.heard = Some(Heard {
                            from,
                            addr,
                            lan: g.lan,
                        });
                    }
                }
                Vec::new()
            }
            // no answer goes out, so it needs no limit; a dropped one would hold up the start
            Body::ModsReady { rev } => {
                if *rev == self.mods_rev
                    && let Some(g) = self.guests.get_mut(&from)
                {
                    g.mods_ready = Some(*rev);
                }
                Vec::new()
            }
            Body::Ready { rev, on, seq } => {
                let asked = self.seats[i].ready;
                let counts = self.state == RoomState::Open
                    && asked.is_some_and(|r| *rev == r.rev && *seq > r.seq);
                let changes = counts && asked.is_some_and(|r| *on != r.on);
                if counts {
                    self.seats[i].ready = Some(SeatReady {
                        rev: *rev,
                        on: *on,
                        seq: *seq,
                    });
                }
                if changes {
                    self.room_to_all()
                } else {
                    // too late or said before: the answer is how things stand
                    self.room_to(vec![from])
                }
            }
            Body::Suggest { what, .. } => {
                if !self.suggest(from, what) {
                    // it may have crossed the answer, or come from a guest that joined anew
                    let Some(accepted) = self.answered(&from, what) else {
                        return Vec::new();
                    };
                    let (what, by) = (what.clone(), vec![from]);
                    return vec![self.to(vec![from], Body::Answer { what, by, accepted })];
                }
                self.log(ChatLine::suggestion(from, what.clone()));
                let body = Body::Suggest {
                    what: what.clone(),
                    from: Some(from),
                };
                self.relay(from, body)
            }
            // a player who was dropped and then asked to watch: the `leave` of that is no
            // player's, and the others play on
            Body::Leave { .. } if self.seated_asked.contains(&from) => Vec::new(),
            Body::Leave { .. } => {
                self.guests.remove(&from);
                self.clear_seat(i);
                self.room_to_all()
            }
            Body::Chat { text, .. } => {
                let Some(text) = clean_chat(text) else {
                    return Vec::new();
                };
                self.log(ChatLine::text(from, text.clone()));
                let body = Body::Chat {
                    text,
                    from: Some(from),
                };
                self.relay(from, body)
            }
            _ => Vec::new(),
        }
    }

    /// Passes on what a guest said to the other guests.
    fn relay(&self, from: PublicKey, body: Body) -> Vec<Outgoing> {
        let mut to = self.guest_keys();
        to.retain(|k| *k != from);
        if to.is_empty() {
            return Vec::new();
        }
        vec![self.to(to, body)]
    }

    /// The answer to a `watch`: the invite goes only to a key the host's rule lets in.
    fn watch_request(&mut self, from: PublicKey) -> Vec<Outgoing> {
        let refuse = |room: &Self, reason| vec![room.to(vec![from], Body::Refuse { reason })];
        if let Some(reason) = self.kicked.get(&from) {
            return refuse(self, *reason);
        }
        match self.state {
            RoomState::Started => {}
            RoomState::Open => return refuse(self, RefuseReason::Other),
            RoomState::Closed => return vec![self.to(vec![from], Body::Closed)],
        }
        // noted also when refused: a `leave` may follow either way
        if self.seat_of(&from).is_some() {
            self.seated_asked.insert(from);
        }
        let declined = self.declines.contains_key(&from);
        let Some((admit, delay)) = &self.watch else {
            return refuse(self, RefuseReason::Declined);
        };
        if declined || !admit.lets_in(&from) {
            return refuse(self, RefuseReason::Declined);
        }
        let delay = *delay;
        if self.watchers.len() >= WATCHERS_MAX && !self.watchers.contains(&from) {
            return refuse(self, RefuseReason::Full);
        }
        self.watchers.insert(from);
        vec![self.to(
            vec![from],
            Body::Watching {
                invite: self.invite.clone(),
                map: self.map.clone(),
                commander_death: self.commander_death,
                mods: Some(self.mods.clone()),
                mods_rev: self.mods_rev,
                delay,
            },
        )]
    }

    fn join(&mut self, from: PublicKey, name: &str, btm: &str, can_ready: bool) -> Vec<Outgoing> {
        let refuse = |room: &Self, reason| vec![room.to(vec![from], Body::Refuse { reason })];
        if let Some(reason) = self.kicked.get(&from) {
            return refuse(self, *reason);
        }
        match self.state {
            RoomState::Open => {}
            RoomState::Started => return refuse(self, RefuseReason::Started),
            RoomState::Closed => return vec![self.to(vec![from], Body::Closed)],
        }
        let name = name_or_default(name);
        let btm = btm.to_string();
        if let Some(i) = self.seat_of(&from) {
            return self.seat_guest(from, i, name, btm, can_ready);
        }
        let Some(i) = self.open_seat() else {
            self.requests.retain(|r| r.pubkey != from);
            return refuse(self, RefuseReason::Full);
        };
        let declined = self.declines.get(&from).copied().unwrap_or(0);
        // The host said no to this key once, so a looser rule doesn't seat it unasked.
        if declined == 0 && self.admit.lets_in(&from) {
            return self.seat_guest(from, i, name, btm, can_ready);
        }
        if let Some(r) = self.requests.iter_mut().find(|r| r.pubkey == from) {
            r.name = name;
            r.btm = btm;
            r.can_ready = can_ready;
        } else {
            if self.requests.len() == REQUESTS_MAX {
                self.requests.pop_front();
            }
            self.requests.push_back(Request {
                pubkey: from,
                name,
                btm,
                can_ready,
                declined,
            });
        }
        vec![self.to(vec![from], Body::Waiting)]
    }

    /// Puts `from` in seat `i` (its own, or an open one) and answers with `accept`. The
    /// address stays unknown until the guest sends `addr`.
    fn seat_guest(
        &mut self,
        from: PublicKey,
        i: usize,
        name: String,
        btm: String,
        can_ready: bool,
    ) -> Vec<Outgoing> {
        if self.seats[i].kind == SeatKind::Open {
            self.keep_colors_apart(i);
            self.seats[i].kind = SeatKind::Human;
            self.seats[i].pubkey = Some(from);
        }
        self.seats[i].name = Some(name.clone());
        // asked anew even if it was ready: its lobby may have started anew
        self.seats[i].ready = can_ready.then(|| self.ask_ready());
        let known = self.guests.get(&from);
        let addr = known.and_then(|g| g.addr.clone());
        let lan = known.and_then(|g| g.lan);
        self.guests.insert(
            from,
            Guest {
                pubkey: from,
                name,
                btm,
                addr,
                lan,
                // the guest's lobby may have started anew and not know its mods yet
                mods_ready: None,
            },
        );
        self.requests.retain(|r| r.pubkey != from);
        let accept = Body::Accept {
            slot: self.seats[i].slot,
            invite: self.invite.clone(),
        };
        let mut out = vec![self.to(vec![from], accept)];
        out.extend(self.room_to_all());
        out
    }

    fn open_seat(&self) -> Option<usize> {
        self.seats.iter().position(|s| s.kind == SeatKind::Open)
    }

    fn take_requesters(&mut self) -> Vec<PublicKey> {
        self.requests.drain(..).map(|r| r.pubkey).collect()
    }

    /// Takes a token from `from`'s bucket, if it has one.
    fn allow(&mut self, from: PublicKey, now: u64) -> bool {
        if self.buckets.len() >= SENDERS_MAX && !self.buckets.contains_key(&from) {
            self.buckets.retain(|_, b| {
                b.refill(now);
                b.tokens < SENDER_BURST
            });
        }
        let bucket = self.buckets.entry(from).or_insert(Bucket {
            tokens: SENDER_BURST,
            at: now,
        });
        bucket.refill(now);
        if bucket.tokens == 0 {
            return false;
        }
        bucket.tokens -= 1;
        true
    }

    fn apply_change(&mut self, i: usize, change: SeatChange) -> Result<(), RoomError> {
        if let Some(color) = change.color {
            if color > MAX_COLOR {
                return Err(RoomError::BadColor);
            }
            if self.color_shown_elsewhere(i, color) {
                return Err(RoomError::ColorTaken);
            }
        }
        if let Some(rgb) = change.rgb {
            if !self.own_colors {
                return Err(RoomError::NoOwnColors);
            }
            if self.rgb_used_elsewhere(i, rgb) {
                return Err(RoomError::ColorTaken);
            }
        }
        if change.team.is_some_and(|t| t > MAX_TEAM) {
            return Err(RoomError::BadTeam);
        }
        let seat = &mut self.seats[i];
        if let Some(side) = change.side {
            seat.side = side;
        }
        if change.color.is_some() || change.rgb.is_some() {
            seat.rgb = change.rgb;
        }
        if let Some(team) = change.team {
            seat.team = team;
        }
        if let Some(color) = change.color {
            let before = std::mem::replace(&mut seat.color, color);
            if self.seats[i].kind != SeatKind::Open {
                self.move_hidden_color(i, before);
            }
        }
        Ok(())
    }

    /// Gives a seat that is seen in its `rgb` another `color` when seat `i` has taken it:
    /// btm still needs them all different.
    fn move_hidden_color(&mut self, i: usize, wanted: u8) {
        let color = self.seats[i].color;
        let hidden = (0..self.seats.len()).find(|&j| {
            let s = &self.seats[j];
            j != i && s.kind != SeatKind::Open && s.color == color
        });
        if let Some(j) = hidden {
            self.seats[j].color = self.free_color(j, wanted);
        }
    }

    /// Whether another taken seat is seen in this colour of the game.
    fn color_shown_elsewhere(&self, i: usize, color: u8) -> bool {
        self.seats
            .iter()
            .enumerate()
            .any(|(j, s)| j != i && s.kind != SeatKind::Open && s.color == color && s.rgb.is_none())
    }

    fn color_used_elsewhere(&self, i: usize, color: u8) -> bool {
        self.seats
            .iter()
            .enumerate()
            .any(|(j, s)| j != i && s.kind != SeatKind::Open && s.color == color)
    }

    fn rgb_used_elsewhere(&self, i: usize, rgb: Rgb) -> bool {
        self.seats
            .iter()
            .enumerate()
            .any(|(j, s)| j != i && s.kind != SeatKind::Open && s.rgb == Some(rgb))
    }

    /// Gives an open seat that is being taken colours no taken seat has.
    fn keep_colors_apart(&mut self, i: usize) {
        self.seats[i].color = self.free_color(i, self.seats[i].color);
        self.seats[i].rgb = self.seats[i]
            .rgb
            .filter(|rgb| !self.rgb_used_elsewhere(i, *rgb));
    }

    fn free_color(&self, i: usize, wanted: u8) -> u8 {
        if !self.color_used_elsewhere(i, wanted) {
            return wanted;
        }
        (0..=MAX_COLOR)
            .find(|c| !self.color_used_elsewhere(i, *c))
            .unwrap_or(wanted)
    }

    fn clear_seat(&mut self, i: usize) {
        if let Some(pk) = self.seats[i].pubkey {
            self.forget_suggestions_of(&pk);
        }
        let seat = &mut self.seats[i];
        seat.kind = SeatKind::Open;
        seat.name = None;
        seat.pubkey = None;
        seat.rgb = None;
        seat.computer = None;
        seat.ready = None;
    }

    fn index(&self, slot: u8) -> Result<usize, RoomError> {
        let i = usize::from(slot);
        if i < self.seats.len() {
            Ok(i)
        } else {
            Err(RoomError::NoSuchSeat)
        }
    }

    fn seat_of(&self, pubkey: &PublicKey) -> Option<usize> {
        if *pubkey == self.host {
            return None;
        }
        self.seats
            .iter()
            .position(|s| s.kind == SeatKind::Human && s.pubkey.as_ref() == Some(pubkey))
    }

    fn guest_keys(&self) -> Vec<PublicKey> {
        self.seats
            .iter()
            .filter(|s| s.kind == SeatKind::Human)
            .filter_map(|s| s.pubkey)
            .filter(|pk| *pk != self.host)
            .collect()
    }

    fn require_open(&self) -> Result<(), RoomError> {
        if self.state == RoomState::Open {
            Ok(())
        } else {
            Err(RoomError::NotOpen)
        }
    }

    /// The oldest line goes when the log is full, but none that the host still has to answer.
    fn log(&mut self, line: ChatLine) {
        drop_repeated(&mut self.chat, &line);
        if self.chat.len() == CHAT_LOG_MAX {
            let oldest = self.chat.iter().position(|l| !self.is_waiting(l));
            self.chat.remove(oldest.unwrap_or(0));
        }
        self.chat.push_back(line);
    }

    fn to(&self, to: Vec<PublicKey>, body: Body) -> Outgoing {
        Outgoing {
            to,
            message: Message::new(self.game.clone(), body),
        }
    }

    fn room_to_all(&mut self) -> Vec<Outgoing> {
        let to = self.guest_keys();
        self.room_to(to)
    }

    fn room_to(&mut self, to: Vec<PublicKey>) -> Vec<Outgoing> {
        if to.is_empty() {
            return Vec::new();
        }
        self.seq += 1;
        let body = Body::Room {
            seats: self.seats.clone(),
            map: self.map.clone(),
            commander_death: self.commander_death,
            options: self.options,
            seq: self.seq,
            invite: Some(self.invite.clone()),
            mods: Some(self.mods.clone()),
            mods_rev: self.mods_rev,
            started: self.state == RoomState::Started,
            own_colors: self.own_colors,
            suggest: true,
            rejoin: self.rejoin_secs,
            watch: self.watch_delay(),
        };
        vec![self.to(to, body)]
    }
}

#[cfg(test)]
#[path = "room_tests.rs"]
mod tests;

fn open_seat(slot: usize) -> Seat {
    Seat {
        slot: slot as u8,
        kind: SeatKind::Open,
        name: None,
        pubkey: None,
        side: if slot.is_multiple_of(2) {
            Side::Arm
        } else {
            Side::Core
        },
        color: slot as u8,
        rgb: None,
        team: 0,
        computer: None,
        ready: None,
    }
}

fn is_same(a: &Suggestion, b: &Suggestion) -> bool {
    match (a, b) {
        (Suggestion::Map(a), Suggestion::Map(b)) => a.eq_ignore_ascii_case(b),
        _ => a == b,
    }
}

/// Marks these guests' lines that suggest it and have no answer yet.
fn note_answer(chat: &mut VecDeque<ChatLine>, of: &Suggested, accepted: bool) {
    for line in chat {
        let is_it = line.suggests.as_ref().is_some_and(|s| is_same(s, &of.what));
        if is_it && line.accepted.is_none() && of.by.contains(&line.from) {
            line.accepted = Some(accepted);
        }
    }
}

/// Drops a guest's earlier line for what `line` suggests again, so that each has one line.
fn drop_repeated(chat: &mut VecDeque<ChatLine>, line: &ChatLine) {
    let Some(what) = &line.suggests else {
        return;
    };
    chat.retain(|l| {
        let is_repeated = l.suggests.as_ref().is_some_and(|s| is_same(s, what));
        l.from != line.from || !is_repeated
    });
}

fn name_or_default(name: &str) -> String {
    let name = clean_name(name);
    if name.is_empty() {
        DEFAULT_NAME.to_string()
    } else {
        name
    }
}

// The host's lobby punches to this address, so the guest must not get to pick anything
// but a plain IPv4 endpoint; which ranges are fine depends on the network mode, decided there.
fn is_punch_addr(addr: &str) -> bool {
    addr.parse::<SocketAddrV4>().is_ok_and(|a| a.port() != 0)
}

fn clean_chat(text: &str) -> Option<String> {
    let text = clean_text(text, CHAT_MAX);
    (!text.is_empty()).then_some(text)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestStatus {
    /// `join` sent, no answer yet.
    Joining,
    /// On the host's request list.
    Waiting,
    Seated,
    Refused(RefuseReason),
    Kicked,
    Closed,
    Launched,
    Left,
    /// The host let this player watch, and `launch` is still to come.
    Watching,
}

/// What a message from the host meant, for the guest's UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestEvent {
    /// The host put the `join` on its request list.
    Waiting,
    Accepted {
        slot: u8,
    },
    Refused(RefuseReason),
    RoomChanged,
    Kicked,
    Chat(ChatLine),
    /// The host let this player watch.
    Watching,
    /// Start btm now, as guest in `slot` with `invite`.
    Launch {
        slot: u8,
        invite: String,
        /// The host's address on its own network, as the host gave it.
        lan: Option<SocketAddrV4>,
    },
    Closed,
}

/// A guest's view of a room, built from the host's messages.
#[derive(Debug, Clone)]
pub struct GuestView {
    game: String,
    host: PublicKey,
    me: PublicKey,
    status: GuestStatus,
    accepted_slot: Option<u8>,
    invite: Option<String>,
    seats: Vec<Seat>,
    map: String,
    commander_death: bool,
    options: MatchOptions,
    /// `None` when this lobby can't read them.
    mods: Option<Vec<RoomMod>>,
    mods_rev: u64,
    /// The `mods_rev` this guest last said it has the mods of.
    mods_ready: Option<u64>,
    /// What this guest last said about being ready, as asked with that `rev`.
    ready: SeatReady,
    /// The host has started the match, and `launch` is on its way.
    started: bool,
    own_colors: bool,
    takes_suggestions: bool,
    rejoin_secs: Option<u32>,
    /// How far behind the match is watched: by others, or by this player.
    watch_delay: Option<u32>,
    /// This player asked to watch, and has no seat.
    watching: bool,
    /// The host asked again after this guest said it was ready.
    ready_undone: bool,
    seq: u64,
    chat: VecDeque<ChatLine>,
}

impl GuestView {
    pub fn new(game: impl Into<String>, host: PublicKey, me: PublicKey) -> Self {
        Self {
            game: game.into(),
            host,
            me,
            status: GuestStatus::Joining,
            accepted_slot: None,
            invite: None,
            seats: Vec::new(),
            map: String::new(),
            commander_death: false,
            options: MatchOptions::default(),
            mods: Some(Vec::new()),
            mods_rev: 0,
            mods_ready: None,
            ready: SeatReady {
                rev: 0,
                on: false,
                seq: 0,
            },
            started: false,
            own_colors: false,
            takes_suggestions: false,
            rejoin_secs: None,
            watch_delay: None,
            watching: false,
            ready_undone: false,
            seq: 0,
            chat: VecDeque::new(),
        }
    }

    /// The view of a match this guest was dropped from and is on its way back into: it has no
    /// seats, since no `room` comes again.
    pub fn returning(
        game: impl Into<String>,
        host: PublicKey,
        me: PublicKey,
        invite: String,
    ) -> Self {
        let mut view = Self::new(game, host, me);
        view.status = GuestStatus::Launched;
        view.invite = Some(invite);
        view
    }

    /// How long a player who drops out of the match can come back for, in seconds, 0 when they
    /// can't; `None` when the host hasn't said.
    pub fn rejoin_secs(&self) -> Option<u32> {
        self.rejoin_secs
    }

    /// How far behind the players the match may be watched, in seconds; `None` when it may not,
    /// or the host hasn't said.
    pub fn watch_delay(&self) -> Option<u32> {
        self.watch_delay
    }

    /// Whether this player is here to watch.
    pub fn is_watching(&self) -> bool {
        self.watching
    }

    /// Notes that this player is here to watch, before there is anything to send.
    pub fn set_watching(&mut self) {
        self.watching = true;
    }

    /// The `watch` to send; (re)sending it is safe.
    pub fn watch(&mut self, name: &str, btm: &str) -> Outgoing {
        self.watching = true;
        self.status = GuestStatus::Joining;
        self.to_host(Body::Watch {
            name: clean_name(name),
            btm: btm.to_string(),
        })
    }

    /// Notes that a watcher has the mods, which nobody is told; true the first time.
    pub fn set_watch_mods_ready(&mut self) -> bool {
        let first = self.status == GuestStatus::Watching && self.mods_ready != Some(self.mods_rev);
        if first {
            self.mods_ready = Some(self.mods_rev);
        }
        first
    }

    /// A view seeded with a listing's seats and map until the first `room` comes.
    pub fn from_listing(listing: &crate::protocol::Listing, me: PublicKey) -> Self {
        let mut view = Self::new(listing.game.clone(), listing.host, me);
        view.seats = listing.content.seats.clone();
        view.map = listing.content.map.clone();
        view.commander_death = listing.content.commander_death;
        view.options = listing.content.options;
        view.mods = listing.content.mods.clone();
        view.mods_rev = listing.content.mods_rev;
        view
    }

    pub fn game(&self) -> &str {
        &self.game
    }

    pub fn host(&self) -> PublicKey {
        self.host
    }

    pub fn status(&self) -> GuestStatus {
        self.status
    }

    pub fn seats(&self) -> &[Seat] {
        &self.seats
    }

    pub fn map(&self) -> &str {
        &self.map
    }

    pub fn commander_death(&self) -> bool {
        self.commander_death
    }

    pub fn options(&self) -> MatchOptions {
        self.options
    }

    /// The room's mods in load order, or `None` when this lobby can't read them.
    pub fn mods(&self) -> Option<&[RoomMod]> {
        self.mods.as_deref()
    }

    pub fn mods_rev(&self) -> u64 {
        self.mods_rev
    }

    /// Whether the host has been told that this guest has the mods as they are now. A room
    /// without mods needs no telling.
    pub fn is_mods_ready(&self) -> bool {
        self.mods.as_ref().is_some_and(Vec::is_empty) || self.mods_ready == Some(self.mods_rev)
    }

    /// What `set_mods_ready` last sent, again, while it still holds: a relay may have lost it.
    pub fn mods_ready_again(&self) -> Option<Outgoing> {
        let told = self.status == GuestStatus::Seated && self.mods_ready == Some(self.mods_rev);
        told.then(|| self.to_host(Body::ModsReady { rev: self.mods_rev }))
    }

    /// Tells the host, once for each `mods_rev`, that this guest has every file of the mods.
    pub fn set_mods_ready(&mut self) -> Option<Outgoing> {
        if self.status != GuestStatus::Seated || self.is_mods_ready() {
            return None;
        }
        self.mods_ready = Some(self.mods_rev);
        Some(self.to_host(Body::ModsReady { rev: self.mods_rev }))
    }

    /// Whether the host waits for this guest to say it is ready. A host's lobby from before
    /// `ready` doesn't, and none does once the match starts.
    pub fn is_ready_asked(&self) -> bool {
        self.status == GuestStatus::Seated
            && !self.started
            && self.my_seat().is_some_and(|s| s.ready.is_some())
    }

    /// Whether the host has started the match, so that `launch` comes next.
    pub fn is_starting(&self) -> bool {
        self.status == GuestStatus::Seated && self.started
    }

    /// Whether the host takes an `rgb` for a seat.
    pub fn takes_own_colors(&self) -> bool {
        self.own_colors
    }

    /// Whether the host would see a suggestion now.
    pub fn can_suggest(&self) -> bool {
        self.status == GuestStatus::Seated && self.takes_suggestions && !self.started
    }

    /// Whether the host dismissed this guest's own suggestion of it, and so takes no other.
    pub fn is_dismissed(&self, what: &Suggestion) -> bool {
        self.chat.iter().any(|l| {
            let is_it = l.suggests.as_ref().is_some_and(|s| is_same(s, what));
            is_it && l.from == self.me && l.accepted == Some(false)
        })
    }

    /// Asks the host to play a map or a mod.
    pub fn suggest(&mut self, what: Suggestion) -> Option<Outgoing> {
        if !self.can_suggest() || self.is_dismissed(&what) {
            return None;
        }
        self.log(ChatLine::suggestion(self.me, what.clone()));
        Some(self.to_host(Body::Suggest { what, from: None }))
    }

    /// Whether this guest has said it is ready for the room as it is now.
    pub fn is_ready(&self) -> bool {
        self.ready.on
    }

    /// Whether the host asked again after this guest said it was ready, which took it back.
    pub fn is_ready_undone(&self) -> bool {
        self.ready_undone
    }

    /// Tells the host that this guest is ready, for which it needs the room's mods, or isn't.
    pub fn set_ready(&mut self, on: bool) -> Option<Outgoing> {
        if !self.is_ready_asked() || on == self.ready.on || (on && !self.is_mods_ready()) {
            return None;
        }
        self.ready.on = on;
        self.ready.seq += 1;
        self.ready_undone = false;
        Some(self.ready_message())
    }

    /// What `set_ready` last sent, again, while this guest is ready or the host's last `room`
    /// says something else. A relay may have lost it, or the `room` in which the host asked anew,
    /// and the host answers with one. A seated guest without any `room` yet can't know that it is
    /// asked, so it sends one that doesn't count, for the answer.
    pub fn ready_again(&self) -> Option<Outgoing> {
        let no_room = self.status == GuestStatus::Seated && self.seq == 0;
        let again = self.is_ready_asked()
            && (self.ready.on || self.my_seat().is_some_and(|s| s.ready != Some(self.ready)));
        (no_room || again).then(|| self.ready_message())
    }

    fn ready_message(&self) -> Outgoing {
        let SeatReady { rev, on, seq } = self.ready;
        self.to_host(Body::Ready { rev, on, seq })
    }

    pub fn invite(&self) -> Option<&str> {
        self.invite.as_deref()
    }

    pub fn chat(&self) -> impl Iterator<Item = &ChatLine> {
        self.chat.iter()
    }

    /// My seat: found by my key in the latest `room`, else the slot from `accept`.
    pub fn my_slot(&self) -> Option<u8> {
        self.seats
            .iter()
            .find(|s| s.kind == SeatKind::Human && s.pubkey == Some(self.me))
            .map(|s| s.slot)
            .or(self.accepted_slot)
    }

    pub fn my_seat(&self) -> Option<&Seat> {
        let slot = self.my_slot()?;
        self.seats.iter().find(|s| s.slot == slot)
    }

    /// The `join` to send; (re)sending it is safe.
    pub fn join(&mut self, name: &str, btm: &str) -> Outgoing {
        self.status = GuestStatus::Joining;
        self.to_host(Body::Join {
            name: clean_name(name),
            btm: btm.to_string(),
            can_ready: true,
        })
    }

    pub fn change_seat(&self, change: SeatChange) -> Option<Outgoing> {
        (self.status == GuestStatus::Seated).then(|| {
            self.to_host(Body::Seat {
                side: change.side,
                color: change.color,
                rgb: change.rgb,
                team: change.team,
            })
        })
    }

    /// My outside address, and mine on the host's network if I may be on it, which the host
    /// gets only once it has seated me. A watcher's goes once it has the mods, since the host
    /// answers it with `launch`.
    pub fn set_addr(&self, addr: &str, lan: Option<SocketAddrV4>) -> Option<Outgoing> {
        let ready = match self.status {
            GuestStatus::Seated => true,
            GuestStatus::Watching => self.is_mods_ready(),
            _ => false,
        };
        ready.then(|| {
            self.to_host(Body::Addr {
                addr: addr.to_string(),
                lan: lan.map(|a| a.to_string()),
            })
        })
    }

    /// My chat line: logged here and sent to the host, who relays it.
    pub fn say(&mut self, text: &str) -> Option<Outgoing> {
        if !matches!(self.status, GuestStatus::Seated | GuestStatus::Launched) {
            return None;
        }
        let text = clean_chat(text)?;
        self.log(ChatLine::text(self.me, text.clone()));
        Some(self.to_host(Body::Chat { text, from: None }))
    }

    pub fn leave(&mut self) -> Outgoing {
        self.leave_because(None)
    }

    /// Leaves, telling the host why this guest's btm never played.
    pub fn leave_because(&mut self, why: Option<String>) -> Outgoing {
        self.status = GuestStatus::Left;
        self.to_host(Body::Leave { why })
    }

    /// Takes in a message; anything not from the host of this game is dropped.
    pub fn handle(&mut self, from: PublicKey, message: &Message) -> Option<GuestEvent> {
        if from != self.host || message.game != self.game {
            return None;
        }
        if matches!(
            self.status,
            GuestStatus::Left | GuestStatus::Kicked | GuestStatus::Closed
        ) {
            return None;
        }
        let asking = matches!(self.status, GuestStatus::Joining | GuestStatus::Waiting);
        match &message.body {
            Body::Waiting => {
                if self.status != GuestStatus::Joining {
                    return None;
                }
                self.status = GuestStatus::Waiting;
                Some(GuestEvent::Waiting)
            }
            Body::Accept { slot, invite } => {
                if !asking {
                    return None;
                }
                self.status = GuestStatus::Seated;
                self.accepted_slot = Some(*slot);
                // a `room` that overtook this `accept` has the newer code
                self.invite.get_or_insert_with(|| invite.clone());
                Some(GuestEvent::Accepted { slot: *slot })
            }
            Body::Refuse { reason } => {
                if !asking {
                    return None;
                }
                self.status = GuestStatus::Refused(*reason);
                Some(GuestEvent::Refused(*reason))
            }
            Body::Room {
                seats,
                map,
                commander_death,
                options,
                seq,
                invite,
                mods,
                mods_rev,
                started,
                own_colors,
                suggest,
                rejoin,
                watch,
            } => {
                if self.watching {
                    return None;
                }
                if *seq != 0 && *seq <= self.seq {
                    return None;
                }
                self.seq = *seq;
                self.seats = seats.clone();
                self.map = map.clone();
                self.commander_death = *commander_death;
                self.options = *options;
                self.mods.clone_from(mods);
                self.mods_rev = *mods_rev;
                self.started = *started;
                self.own_colors = *own_colors;
                self.takes_suggestions = *suggest;
                self.rejoin_secs = *rejoin;
                self.watch_delay = *watch;
                if let Some(theirs) = self.my_seat().and_then(|s| s.ready) {
                    let anew = theirs.rev != self.ready.rev;
                    self.ready_undone |= anew && self.ready.on;
                    // once started, the host went by what it last heard, whatever was said since
                    if anew || self.started {
                        self.ready = theirs;
                    }
                }
                if let Some(invite) = invite {
                    self.invite = Some(invite.clone());
                }
                Some(GuestEvent::RoomChanged)
            }
            Body::Kick => {
                self.status = GuestStatus::Kicked;
                Some(GuestEvent::Kicked)
            }
            Body::Chat { text, from } => {
                let line = ChatLine::text(from.unwrap_or(self.host), clean_chat(text)?);
                self.hear(line)
            }
            Body::Suggest { what, from } => {
                let is_empty = matches!(what, Suggestion::Map(m) if m.is_empty());
                let from = from.filter(|_| !is_empty)?;
                self.hear(ChatLine::suggestion(from, what.clone()))
            }
            Body::Answer { what, by, accepted } => {
                let (what, by) = (what.clone(), by.clone());
                note_answer(&mut self.chat, &Suggested { by, what }, *accepted);
                None
            }
            Body::Watching {
                invite,
                map,
                commander_death,
                mods,
                mods_rev,
                delay,
            } => {
                if !self.watching || !asking {
                    return None;
                }
                self.status = GuestStatus::Watching;
                self.invite = Some(invite.clone());
                self.map.clone_from(map);
                self.commander_death = *commander_death;
                self.mods.clone_from(mods);
                self.mods_rev = *mods_rev;
                self.watch_delay = Some(*delay);
                Some(GuestEvent::Watching)
            }
            Body::Launch { lan } => {
                let slot = match self.status {
                    GuestStatus::Seated => self.my_slot()?,
                    // btm gives a watcher no slot
                    GuestStatus::Watching => 0,
                    _ => return None,
                };
                let invite = self.invite.clone()?;
                self.status = GuestStatus::Launched;
                Some(GuestEvent::Launch {
                    slot,
                    invite,
                    lan: lan.as_deref().and_then(|a| a.parse().ok()),
                })
            }
            Body::Closed => {
                self.status = GuestStatus::Closed;
                Some(GuestEvent::Closed)
            }
            _ => None,
        }
    }

    /// Takes in what another player said.
    fn hear(&mut self, line: ChatLine) -> Option<GuestEvent> {
        if line.from == self.me {
            return None;
        }
        self.log(line.clone());
        Some(GuestEvent::Chat(line))
    }

    fn log(&mut self, line: ChatLine) {
        drop_repeated(&mut self.chat, &line);
        if self.chat.len() == CHAT_LOG_MAX {
            self.chat.pop_front();
        }
        self.chat.push_back(line);
    }

    fn to_host(&self, body: Body) -> Outgoing {
        Outgoing {
            to: vec![self.host],
            message: Message::new(self.game.clone(), body),
        }
    }
}
