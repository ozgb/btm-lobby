//! The Nostr protocol between lobbies (DESIGN section 2): game listings and private messages.

use std::collections::HashMap;
use std::time::Duration;

use nostr::nips::nip44;
use nostr::nips::nip59::{GiftWrapSealBuilder, UnwrappedGift};
use nostr::prelude::{
    Event, EventBuilder, FinalizeEvent, FinalizeUnsignedEvent, Keys, Kind, PublicKey, Tag,
    Timestamp, UnsignedEvent,
};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::mods::{self, Digest, RoomMod, is_computer_name};
use crate::settings::{NAME_MAX, clean_name};
use crate::text::clean_text;

/// The `v` of every JSON object this crate writes; other values are ignored.
pub const VERSION: u64 = 1;
/// Addressable game listing, signed by the host.
pub const LISTING_KIND: u16 = 30777;
/// Rumor kind of every gift-wrapped message between lobbies.
pub const MESSAGE_KIND: u16 = 7790;
/// The `t` tag of every listing.
pub const LISTING_TAG: &str = "btm-lobby";
pub const LISTING_TTL: Duration = Duration::from_secs(120);
/// How much later than `created_at` + [`LISTING_TTL`] a listing's expiration may be.
pub const EXPIRATION_SLACK: Duration = Duration::from_secs(30);
/// An event dated this far ahead of our clock is dropped.
pub const CLOCK_SKEW: u64 = 300;
/// Listings the games board keeps per host, the newest.
pub const LISTINGS_PER_HOST: usize = 3;
/// Listings the games board keeps in all, the newest.
pub const BOARD_MAX: usize = 500;
pub const LISTING_REPUBLISH: Duration = Duration::from_secs(30);
/// Expiration of the listing that announces a closed room.
pub const CLOSED_TTL: Duration = Duration::from_secs(30);
/// Expiration of a gift wrap, from the real send time.
pub const MESSAGE_TTL: Duration = Duration::from_secs(3600);
/// NIP-59 moves a wrap's and a seal's `created_at` up to this far into the past.
pub const WRAP_BACKDATE_MAX: Duration = Duration::from_secs(2 * 24 * 3600);
/// The longest chat line, in characters.
pub const CHAT_MAX: usize = 500;
/// Longest reason in a `leave`, in characters.
pub const WHY_MAX: usize = 200;
pub const MIN_SEATS: usize = 2;
pub const MAX_SEATS: usize = 10;
pub const MAX_COLOR: u8 = 9;
/// Teams are 1 to `MAX_TEAM`; 0 is no team.
pub const MAX_TEAM: u8 = 4;
/// The longest `btm` field, in bytes: [`LOCAL_BUILD`] and a version label of at most 64.
pub const BTM_MAX: usize = 70;
/// What starts the `btm` field of a room on a local build.
pub const LOCAL_BUILD: &str = "local ";
/// The longest release id, in bytes.
pub const RELEASE_ID_MAX: usize = 64;
/// The longest game title, in characters.
pub const TITLE_MAX: usize = 64;
/// The longest map name, in characters.
pub const MAP_MAX: usize = 64;
/// The longest time a dropped player's seat is kept, in seconds, as btm's `--rejoin-secs` allows.
pub const REJOIN_MAX: u32 = 3600;
/// The longest a watcher sees a match behind its players, in seconds, as btm's `--watch-delay`
/// allows.
pub const WATCH_DELAY_MAX: u32 = 600;

pub fn listing_kind() -> Kind {
    Kind::from_u16(LISTING_KIND)
}

pub fn message_kind() -> Kind {
    Kind::from_u16(MESSAGE_KIND)
}

/// A new game id: 16 random hex digits.
pub fn new_game_id() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("system random number generator");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    #[serde(rename = "ARM")]
    Arm,
    #[serde(rename = "CORE")]
    Core,
}

/// A colour of the player's own: red, green and blue, written as six hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Rgb(pub [u8; 3]);

impl std::fmt::Display for Rgb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "{r:02X}{g:02X}{b:02X}")
    }
}

impl std::str::FromStr for Rgb {
    type Err = Error;

    /// Six hex digits, with or without a `#` before them.
    fn from_str(s: &str) -> Result<Self> {
        let digits = s.strip_prefix('#').unwrap_or(s);
        let is_hex = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
        match u32::from_str_radix(digits, 16) {
            Ok(n) if is_hex => {
                let [_, r, g, b] = n.to_be_bytes();
                Ok(Rgb([r, g, b]))
            }
            _ => Err(Error::Protocol("a colour is six hex digits".into())),
        }
    }
}

impl From<Rgb> for String {
    fn from(c: Rgb) -> Self {
        c.to_string()
    }
}

impl TryFrom<String> for Rgb {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeatKind {
    Open,
    Human,
    Ai,
}

/// One seat of a room, as listed and as sent in `room` messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    pub slot: u8,
    pub kind: SeatKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pubkey: Option<PublicKey>,
    pub side: Side,
    pub color: u8,
    /// What the player is shown in, in place of `color`, which the seat keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgb: Option<Rgb>,
    pub team: u8,
    /// The AI of a mod that plays this computer's seat, in place of btm's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<SeatComputer>,
    /// What the host has heard from this guest about being ready, in `room` messages only.
    /// `None` for a seat nobody waits for: the host's, a computer's, an open one, or a guest
    /// whose lobby can't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<SeatReady>,
}

impl Seat {
    /// Whether this guest is ready, or `None` when nobody waits for this seat.
    pub fn is_ready(&self) -> Option<bool> {
        self.ready.map(|r| r.on)
    }
}

/// An AI that a mod of the room offers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SeatComputer {
    #[serde(rename = "mod")]
    pub digest: Digest,
    /// Its name in the `computers` of the mod's manifest.
    pub name: String,
}

/// What the host asks a guest, and the guest's last `ready` that counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatReady {
    /// Another number each time the guest is asked anew: when it is seated, and when the match
    /// changes. A `ready` with another `rev` is about something else.
    pub rev: u64,
    #[serde(with = "bool01")]
    pub on: bool,
    /// The `seq` of that `ready`, 0 before the first, by which the guest knows that it arrived.
    pub seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListingState {
    Open,
    Started,
    Closed,
}

/// What units see of the land around them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sight {
    /// Hills block it.
    #[default]
    True,
    /// Hills don't block it.
    Circular,
    /// All the land that has been explored stays in sight.
    Permanent,
}

/// How well btm's own computer players play.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    Easy,
    #[default]
    Medium,
    Hard,
}

/// The least and the most metal or energy that players can start with, as btm allows.
pub const RESOURCES_MIN: u32 = 200;
pub const RESOURCES_MAX: u32 = 10_000;

/// The game's own match options, beside the commander's death. The default is what btm plays
/// when it is told nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchOptions {
    /// Players start at random places, not at the one of their seat.
    #[serde(with = "bool01")]
    pub random_starts: bool,
    /// The land can be seen from the start, not only once it is explored.
    #[serde(with = "bool01")]
    pub mapped: bool,
    pub sight: Sight,
    pub difficulty: Difficulty,
    pub metal: u32,
    pub energy: u32,
}

impl Default for MatchOptions {
    fn default() -> Self {
        Self {
            random_starts: false,
            mapped: false,
            sight: Sight::default(),
            difficulty: Difficulty::default(),
            metal: 1000,
            energy: 1000,
        }
    }
}

impl MatchOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// With metal and energy that btm takes.
    pub fn clamped(self) -> Self {
        Self {
            metal: self.metal.clamp(RESOURCES_MIN, RESOURCES_MAX),
            energy: self.energy.clamp(RESOURCES_MIN, RESOURCES_MAX),
            ..self
        }
    }
}

/// The content of a listing (2.1), without `v`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingContent {
    pub title: String,
    pub map: String,
    #[serde(with = "bool01")]
    pub commander_death: bool,
    #[serde(default, skip_serializing_if = "MatchOptions::is_default")]
    pub options: MatchOptions,
    /// Some keys must ask the host before they get a seat.
    #[serde(default, with = "bool01")]
    pub ask: bool,
    /// The host's build, as [`Build::wire`] writes it.
    pub btm: String,
    /// In load order; `None` when this lobby can't read them, so the room can't be joined.
    #[serde(
        default = "mods::field::empty",
        deserialize_with = "mods::field::deserialize",
        skip_serializing_if = "mods::field::is_empty"
    )]
    pub mods: Option<Vec<RoomMod>>,
    /// Counts up with every change of `mods`.
    #[serde(default)]
    pub mods_rev: u64,
    pub seats: Vec<Seat>,
    pub state: ListingState,
    /// The running match may be watched, by those the host's rule lets in.
    #[serde(default, with = "bool01", skip_serializing_if = "std::ops::Not::not")]
    pub watch: bool,
}

/// A listing as received: content plus what the event says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub game: String,
    pub host: PublicKey,
    pub created_at: u64,
    pub expires_at: Option<u64>,
    pub content: ListingContent,
}

impl Listing {
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|t| t <= now)
    }

    /// Seats a guest could still take.
    pub fn open_seats(&self) -> usize {
        self.content
            .seats
            .iter()
            .filter(|s| s.kind == SeatKind::Open)
            .count()
    }

    /// Parses a listing event, `now` being the time in Unix seconds. `Ok(None)`: not a
    /// btm-lobby listing, or an unknown `v`.
    pub fn from_event(event: &Event, now: u64) -> Result<Option<Listing>> {
        if event.kind != listing_kind() || !event.tags.hashtags().any(|t| t == LISTING_TAG) {
            return Ok(None);
        }
        let Some(game) = event.tags.identifier() else {
            return Err(Error::Protocol("listing without a d tag".into()));
        };
        check_game_id(&game)?;
        let Some(value) = versioned(&event.content)? else {
            return Ok(None);
        };
        let mut content: ListingContent =
            serde_json::from_value(value).map_err(|e| Error::Protocol(e.to_string()))?;
        check_seats(&content.seats)?;
        check_btm(&content.btm)?;
        check_listing_text(&content)?;
        let created_at = event.created_at.as_secs();
        // Without these bounds a listing would stay on every board, and sort first, for as
        // long as the lobby runs.
        let Some(expires_at) = event.tags.expiration().map(|t| t.as_secs()) else {
            return Err(Error::Protocol("listing without an expiration".into()));
        };
        if expires_at > created_at + LISTING_TTL.as_secs() + EXPIRATION_SLACK.as_secs() {
            return Err(Error::Protocol("listing expires too late".into()));
        }
        if created_at > now + CLOCK_SKEW {
            return Err(Error::Protocol("listing from the future".into()));
        }
        content.title = clean_text(&content.title, TITLE_MAX);
        content.map = clean_text(&content.map, MAP_MAX);
        content.options = content.options.clamped();
        clean_seat_names(&mut content.seats);
        Ok(Some(Listing {
            game: game.to_string(),
            host: event.pubkey,
            created_at,
            expires_at: Some(expires_at),
            content,
        }))
    }
}

impl ListingContent {
    pub fn to_json(&self) -> String {
        serde_json::to_string(&Versioned {
            v: VERSION,
            inner: self,
        })
        .expect("listing serializes")
    }

    /// The signed listing event; a closed listing gets [`CLOSED_TTL`], others [`LISTING_TTL`].
    pub fn to_event(&self, keys: &Keys, game: &str, now: Timestamp) -> Result<Event> {
        check_game_id(game)?;
        check_btm(&self.btm)?;
        let ttl = if self.state == ListingState::Closed {
            CLOSED_TTL
        } else {
            LISTING_TTL
        };
        Ok(EventBuilder::new(listing_kind(), self.to_json())
            .tag(Tag::identifier(game))
            .tag(Tag::hashtag(LISTING_TAG))
            .tag(Tag::expiration(now + ttl))
            .custom_created_at(now)
            .finalize(keys)?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefuseReason {
    Full,
    Started,
    /// The guest's btm differs from the host's. Never sent: a difference is only warned about.
    Build,
    Kicked,
    /// Reserved: an older host's answer to a `join` whose `addr` it couldn't use.
    Addr,
    /// The host turned the request down.
    Declined,
    #[serde(other)]
    Other,
}

/// What a guest can suggest to the host, one of them in each message.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Suggestion {
    /// By its name.
    Map(String),
    Mod(Digest),
}

/// The `type`-specific part of a message (2.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Body {
    Join {
        name: String,
        /// The guest's build, as [`Build::wire`] writes it.
        btm: String,
        /// The guest's lobby can send `ready`; one from before it can't, and isn't waited for.
        #[serde(default, with = "bool01")]
        can_ready: bool,
    },
    /// The host has the `join` on its request list and hasn't decided yet.
    Waiting,
    Accept {
        slot: u8,
        invite: String,
    },
    Refuse {
        reason: RefuseReason,
    },
    Room {
        seats: Vec<Seat>,
        map: String,
        #[serde(with = "bool01")]
        commander_death: bool,
        #[serde(default, skip_serializing_if = "MatchOptions::is_default")]
        options: MatchOptions,
        /// Counts up with every `room` the host sends, so a late older one is ignored.
        #[serde(default)]
        seq: u64,
        /// The btm invite code as it is now; it changes when a guest is kicked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite: Option<String>,
        #[serde(
            default = "mods::field::empty",
            deserialize_with = "mods::field::deserialize",
            skip_serializing_if = "mods::field::is_empty"
        )]
        mods: Option<Vec<RoomMod>>,
        #[serde(default)]
        mods_rev: u64,
        /// The host has started the match, so `launch` follows and `ready` no longer counts.
        #[serde(default, with = "bool01")]
        started: bool,
        /// The room's btm can show seats in an `rgb`, so the host takes one in a `seat`.
        #[serde(default, with = "bool01")]
        own_colors: bool,
        /// The host's lobby takes a `suggest`; one from before it would drop it unseen.
        #[serde(default, with = "bool01")]
        suggest: bool,
        /// How long a player who drops out of the match can come back for, in seconds, 0 when
        /// they can't; missing when the host's lobby or btm doesn't say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rejoin: Option<u32>,
        /// People may watch the match, this many seconds behind the players.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        watch: Option<u32>,
    },
    /// Asks to watch the running match.
    Watch {
        name: String,
        /// The watcher's build, as [`Build::wire`] writes it.
        btm: String,
    },
    /// The host's rule let the sender of a `watch` in: what its btm needs. `launch` follows once
    /// the host's btm knows the watcher's address.
    Watching {
        invite: String,
        map: String,
        #[serde(with = "bool01")]
        commander_death: bool,
        #[serde(
            default = "mods::field::empty",
            deserialize_with = "mods::field::deserialize",
            skip_serializing_if = "mods::field::is_empty"
        )]
        mods: Option<Vec<RoomMod>>,
        #[serde(default)]
        mods_rev: u64,
        /// How far behind the players it is, in seconds.
        delay: u32,
    },
    /// The guest would like the host to play this.
    Suggest {
        #[serde(flatten)]
        what: Suggestion,
        /// The guest who made it, set by the host when it relays it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<PublicKey>,
    },
    /// What the host did with a suggestion.
    Answer {
        #[serde(flatten)]
        what: Suggestion,
        /// The guests whose suggestion it was.
        by: Vec<PublicKey>,
        #[serde(with = "bool01")]
        accepted: bool,
    },
    /// The guest is ready to play, or no longer is, as asked with `rev` in its seat.
    Ready {
        rev: u64,
        #[serde(with = "bool01")]
        on: bool,
        /// Counts up with each change of the guest's mind, so a late older one is ignored.
        seq: u64,
    },
    /// The guest has every file of the room's mods as they were at `rev`.
    #[serde(rename = "mods_ready")]
    ModsReady {
        rev: u64,
    },
    Seat {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side: Option<Side>,
        /// Without `rgb` it takes the seat's `rgb` away.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rgb: Option<Rgb>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        team: Option<u8>,
    },
    Addr {
        addr: String,
        /// The guest's address on its own network, `ip:port`, for a host behind the same router.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lan: Option<String>,
    },
    Leave {
        /// Why the guest's btm never played, for the host to show.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Kick,
    Chat {
        text: String,
        /// Set by the host when it relays a guest's line: the guest's key.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<PublicKey>,
    },
    Launch {
        /// The host's address on its own network, `ip:port`, for a guest behind the same router.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lan: Option<String>,
    },
    Closed,
}

impl Body {
    /// Cleans the text a peer wrote, which the lobby shows.
    fn clean(&mut self) {
        match self {
            Body::Join { name, .. } | Body::Watch { name, .. } => *name = clean_name(name),
            Body::Watching { map, delay, .. } => {
                *map = clean_text(map, MAP_MAX);
                *delay = (*delay).min(WATCH_DELAY_MAX);
            }
            Body::Room {
                seats,
                map,
                options,
                rejoin,
                watch,
                ..
            } => {
                *options = options.clamped();
                *watch = watch.map(|secs| secs.min(WATCH_DELAY_MAX));
                *rejoin = rejoin.map(|secs| secs.min(REJOIN_MAX));
                clean_seat_names(seats);
                *map = clean_text(map, MAP_MAX);
            }
            Body::Chat { text, .. } => *text = clean_text(text, CHAT_MAX),
            Body::Suggest {
                what: Suggestion::Map(map),
                ..
            }
            | Body::Answer {
                what: Suggestion::Map(map),
                ..
            } => *map = clean_text(map, MAP_MAX),
            Body::Leave { why } => {
                *why = why
                    .take()
                    .map(|w| clean_text(&w, WHY_MAX))
                    .filter(|w| !w.is_empty());
            }
            _ => {}
        }
    }
}

const TYPES: &[&str] = &[
    "join",
    "waiting",
    "accept",
    "refuse",
    "room",
    "seat",
    "addr",
    "leave",
    "kick",
    "chat",
    "launch",
    "closed",
    "mods_ready",
    "ready",
    "suggest",
    "answer",
    "watch",
    "watching",
];

/// One message between lobbies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub game: String,
    pub body: Body,
}

#[derive(Serialize)]
struct MessageOut<'a> {
    v: u64,
    game: &'a str,
    #[serde(flatten)]
    body: &'a Body,
}

#[derive(Deserialize)]
struct MessageIn {
    game: String,
    #[serde(flatten)]
    body: Body,
}

impl Message {
    pub fn new(game: impl Into<String>, body: Body) -> Self {
        Self {
            game: game.into(),
            body,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&MessageOut {
            v: VERSION,
            game: &self.game,
            body: &self.body,
        })
        .expect("message serializes")
    }

    /// Parses a message. `Ok(None)`: an unknown `v` or `type`, to be ignored.
    pub fn from_json(json: &str) -> Result<Option<Message>> {
        let Some(value) = versioned(json)? else {
            return Ok(None);
        };
        match value.get("type").and_then(|t| t.as_str()) {
            Some(t) if TYPES.contains(&t) => {}
            _ => return Ok(None),
        }
        let wire: MessageIn =
            serde_json::from_value(value).map_err(|e| Error::Protocol(e.to_string()))?;
        let mut message = Message {
            game: wire.game,
            body: wire.body,
        };
        message.check()?;
        message.body.clean();
        Ok(Some(message))
    }

    fn check(&self) -> Result<()> {
        check_game_id(&self.game)?;
        match &self.body {
            Body::Chat { text, .. } if text.chars().count() > CHAT_MAX => {
                Err(Error::Protocol("chat line too long".into()))
            }
            Body::Room { seats, .. } => check_seats(seats),
            Body::Join { btm, .. } | Body::Watch { btm, .. } => check_btm(btm),
            Body::Accept { slot, .. } if usize::from(*slot) >= MAX_SEATS => {
                Err(Error::Protocol("slot out of range".into()))
            }
            _ => Ok(()),
        }
    }

    /// Gift-wraps this message to each receiver (one rumor, one seal and wrap per receiver).
    pub fn wrap(&self, keys: &Keys, receivers: &[PublicKey], now: Timestamp) -> Result<Vec<Event>> {
        self.check()?;
        let mut rumor: UnsignedEvent = EventBuilder::new(message_kind(), self.to_json())
            .custom_created_at(now)
            .finalize_unsigned(keys.public_key());
        rumor.ensure_id();
        receivers
            .iter()
            .map(|receiver| {
                let seal = GiftWrapSealBuilder::new(rumor.clone(), *receiver).finalize(keys)?;
                gift_wrap(seal, *receiver, now, Some(MESSAGE_TTL))
            })
            .collect()
    }
}

/// A message received from another lobby.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    /// The author of the seal, verified.
    pub sender: PublicKey,
    /// When the sender wrote it (the rumor's `created_at`).
    pub created_at: u64,
    pub message: Message,
}

impl Incoming {
    /// Unwraps a gift wrap sent to `keys`. `Ok(None)`: not a lobby message, or one to ignore.
    pub fn unwrap(keys: &Keys, event: &Event) -> Result<Option<Incoming>> {
        let gift = UnwrappedGift::from_gift_wrap(keys, event)?;
        if gift.rumor.kind != message_kind() {
            return Ok(None);
        }
        Ok(
            Message::from_json(&gift.rumor.content)?.map(|message| Incoming {
                sender: gift.sender,
                created_at: gift.rumor.created_at.as_secs(),
                message,
            }),
        )
    }
}

// nostr's GiftWrapBuilder anchors the expiration to the backdated created_at, which
// relays would see as already expired; the contract wants now + the lifetime.
pub(crate) fn gift_wrap(
    seal: Event,
    receiver: PublicKey,
    now: Timestamp,
    lifetime: Option<Duration>,
) -> Result<Event> {
    let keys = Keys::generate();
    let content = nip44::encrypt(
        keys.secret_key(),
        &receiver,
        seal.as_json(),
        nip44::Version::default(),
    )
    .map_err(|e| Error::Nostr(e.to_string()))?;
    Ok(EventBuilder::new(Kind::GiftWrap, content)
        .tag(Tag::public_key(receiver))
        .tags(lifetime.map(|l| Tag::expiration(now + l)))
        .custom_created_at(backdated(now))
        .finalize(&keys)?)
}

fn backdated(now: Timestamp) -> Timestamp {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("system random number generator");
    now - u64::from_le_bytes(bytes) % WRAP_BACKDATE_MAX.as_secs()
}

#[derive(Serialize)]
struct Versioned<'a, T> {
    v: u64,
    #[serde(flatten)]
    inner: &'a T,
}

fn versioned(json: &str) -> Result<Option<serde_json::Value>> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| Error::Protocol(e.to_string()))?;
    if !value.is_object() {
        return Err(Error::Protocol("not a JSON object".into()));
    }
    Ok((value.get("v").and_then(|v| v.as_u64()) == Some(VERSION)).then_some(value))
}

/// Whether `game` is a game id as [`new_game_id`] makes them: 16 lowercase hex digits.
pub fn is_game_id(game: &str) -> bool {
    game.len() == 16 && game.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The btm a room runs, as the `btm` field of a listing or `join` carries it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Build {
    /// A release from btm's releases page: its tag.
    Release(String),
    /// A build the player made, by its version label.
    Local(String),
}

impl Build {
    /// `None` for a field this lobby can't read; such a room can't be joined.
    pub fn parse(btm: &str) -> Option<Build> {
        match btm.strip_prefix(LOCAL_BUILD) {
            Some("") => None,
            Some(label) => Some(Build::Local(label.to_string())),
            None => is_release_id(btm).then(|| Build::Release(btm.to_string())),
        }
    }

    /// The `btm` field: the release id, or `local ` and the version label.
    pub fn wire(&self) -> String {
        match self {
            Build::Release(id) => id.clone(),
            Build::Local(label) => format!("{LOCAL_BUILD}{label}"),
        }
    }
}

impl std::fmt::Display for Build {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Build::Release(id) => write!(f, "btm {id}"),
            Build::Local(label) => write!(f, "a local btm build, {label}"),
        }
    }
}

/// Whether `id` can be a release id. It names a folder on disk, so only these characters.
pub fn is_release_id(id: &str) -> bool {
    (1..=RELEASE_ID_MAX).contains(&id.len())
        && id.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

// The id names a directory on disk (`run_dir`), so anything else could be a path.
fn check_game_id(game: &str) -> Result<()> {
    if !is_game_id(game) {
        return Err(Error::Protocol("bad game id".into()));
    }
    Ok(())
}

fn check_btm(btm: &str) -> Result<()> {
    if btm.len() > BTM_MAX || !btm.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) {
        return Err(Error::Protocol("bad btm version label".into()));
    }
    Ok(())
}

// Longer text than an honest host writes is spam, so the listing goes rather than a cut copy.
fn check_listing_text(content: &ListingContent) -> Result<()> {
    let over = |s: &str, max: usize| s.chars().count() > max;
    if over(&content.title, TITLE_MAX)
        || over(&content.map, MAP_MAX)
        || content
            .seats
            .iter()
            .any(|s| s.name.as_deref().is_some_and(|n| over(n, NAME_MAX)))
    {
        return Err(Error::Protocol("listing text too long".into()));
    }
    Ok(())
}

fn clean_seat_names(seats: &mut [Seat]) {
    for seat in seats {
        seat.name = seat
            .name
            .as_deref()
            .map(clean_name)
            .filter(|n| !n.is_empty());
    }
}

fn check_seats(seats: &[Seat]) -> Result<()> {
    if seats.len() > MAX_SEATS {
        return Err(Error::Protocol("too many seats".into()));
    }
    let bad = seats
        .iter()
        .any(|s| usize::from(s.slot) >= MAX_SEATS || s.color > MAX_COLOR || s.team > MAX_TEAM);
    if bad {
        return Err(Error::Protocol("seat out of range".into()));
    }
    let bad_ai = |s: &Seat| {
        s.computer
            .as_ref()
            .is_some_and(|c| s.kind != SeatKind::Ai || !is_computer_name(&c.name))
    };
    if seats.iter().any(bad_ai) {
        return Err(Error::Protocol("bad AI for a seat".into()));
    }
    Ok(())
}

/// The games list: the newest version of each listing, without closed or expired ones.
#[derive(Debug, Clone, Default)]
pub struct ListingBoard {
    listings: HashMap<(PublicKey, String), Listing>,
}

impl ListingBoard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a listing of this game is here, also a closed one.
    pub fn has(&self, host: &PublicKey, game: &str) -> bool {
        self.listings.contains_key(&(*host, game.to_string()))
    }

    /// Takes a listing in; returns whether the board changed. A listing with a bad game id or
    /// no expiration is dropped. Past [`LISTINGS_PER_HOST`] for its host or [`BOARD_MAX`] in
    /// all, the oldest listings go.
    pub fn apply(&mut self, listing: Listing) -> bool {
        if !is_game_id(&listing.game) || listing.expires_at.is_none() {
            return false;
        }
        let key = (listing.host, listing.game.clone());
        if let Some(old) = self.listings.get(&key)
            && old.created_at > listing.created_at
        {
            return false;
        }
        // A closed listing stays until it expires, so an older open copy arriving late
        // from another relay can't bring the game back.
        let changed = self.listings.get(&key) != Some(&listing);
        self.listings.insert(key.clone(), listing);
        self.evict(&key.0);
        changed && self.listings.contains_key(&key)
    }

    fn evict(&mut self, host: &PublicKey) {
        while self.listings.values().filter(|l| l.host == *host).count() > LISTINGS_PER_HOST {
            self.remove_oldest(|l| l.host == *host);
        }
        while self.listings.len() > BOARD_MAX {
            self.remove_oldest(|_| true);
        }
    }

    fn remove_oldest(&mut self, of: impl Fn(&Listing) -> bool) {
        let oldest = self
            .listings
            .iter()
            .filter(|(_, l)| of(l))
            .min_by_key(|(_, l)| (l.created_at, l.game.clone()))
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            self.listings.remove(&k);
        }
    }

    /// Forgets expired listings; returns whether any went.
    pub fn prune(&mut self, now: u64) -> bool {
        let before = self.listings.len();
        self.listings.retain(|_, l| !l.is_expired(now));
        self.listings.len() != before
    }

    /// Live listings, by the host's `tier` (lowest first), then newest first.
    pub fn games(&self, now: u64, tier: impl Fn(&PublicKey) -> u8) -> Vec<Listing> {
        let mut games: Vec<Listing> = self
            .listings
            .values()
            .filter(|l| l.content.state != ListingState::Closed && !l.is_expired(now))
            .cloned()
            .collect();
        games.sort_by(|a, b| {
            tier(&a.host)
                .cmp(&tier(&b.host))
                .then(b.created_at.cmp(&a.created_at))
                .then(a.game.cmp(&b.game))
        });
        games
    }
}

mod bool01 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &bool, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(u8::from(*value))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
        match u8::deserialize(d)? {
            0 => Ok(false),
            1 => Ok(true),
            n => Err(serde::de::Error::custom(format!(
                "expected 0 or 1, got {n}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = "0123456789abcdef";
    const NOW: u64 = 1_800_000_000;

    fn seat(slot: u8, kind: SeatKind) -> Seat {
        Seat {
            slot,
            kind,
            name: None,
            pubkey: None,
            side: Side::Arm,
            color: slot,
            rgb: None,
            team: 0,
            computer: None,
            ready: None,
        }
    }

    fn content() -> ListingContent {
        let host = Keys::parse("6b911fd37cdf5c81d4c0adb1ab7fa822ed253ab0ad9aa18d77257c88b29b718e")
            .unwrap()
            .public_key();
        ListingContent {
            title: "Friday 1v1".into(),
            map: "Lava Run".into(),
            commander_death: true,
            options: Default::default(),
            ask: true,
            btm: "0.1.3 (a7e3c43)".into(),
            seats: vec![
                Seat {
                    name: Some("host".into()),
                    pubkey: Some(host),
                    kind: SeatKind::Human,
                    ..seat(0, SeatKind::Human)
                },
                Seat {
                    side: Side::Core,
                    team: 2,
                    ..seat(1, SeatKind::Open)
                },
                Seat {
                    name: Some("AI".into()),
                    ..seat(2, SeatKind::Ai)
                },
            ],
            mods: Some(vec![RoomMod::new(crate::mods::Digest([7; 32]))]),
            mods_rev: 3,
            state: ListingState::Open,
            watch: false,
        }
    }

    #[test]
    fn mods_that_cannot_be_read_leave_the_listing_readable() {
        let digest = "07".repeat(32);
        let c = content();
        let mut v: serde_json::Value = serde_json::to_value(&c).unwrap();
        assert_eq!(v["mods"], serde_json::json!([{ "digest": digest }]));
        for bad in [
            serde_json::json!("x"),
            serde_json::Value::Null,
            serde_json::json!([{ "digest": "07" }]),
            serde_json::json!([{ "digest": digest }, { "digest": digest }]),
            serde_json::json!([{ "digest": digest, "settings": { "a b": "1" } }]),
        ] {
            v["mods"] = bad;
            let got: ListingContent = serde_json::from_value(v.clone()).unwrap();
            assert_eq!(got.mods, None);
        }
        v.as_object_mut().unwrap().remove("mods");
        v.as_object_mut().unwrap().remove("mods_rev");
        let got: ListingContent = serde_json::from_value(v).unwrap();
        assert_eq!((got.mods, got.mods_rev), (Some(Vec::new()), 0));
    }

    #[test]
    fn game_ids_are_16_hex() {
        let a = new_game_id();
        assert_eq!(a.len(), 16);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(a, new_game_id());
    }

    #[test]
    fn only_16_lowercase_hex_digits_are_game_ids() {
        assert!(is_game_id(&new_game_id()));
        assert!(is_game_id(G));
        let keys = Keys::generate();
        let now = Timestamp::from_secs(1_800_000_000);
        for bad in [
            "",
            "0123456789abcde",
            "0123456789abcdef0",
            "0123456789ABCDEF",
            "0123456789abcdeg",
            "../../../../tmp/",
            "/tmp/evil0000000",
            "..",
            "/etc",
            "C:\\Windows\\x0000",
        ] {
            assert!(!is_game_id(bad), "{bad:?}");
            assert!(content().to_event(&keys, bad, now).is_err(), "{bad:?}");
            let event = EventBuilder::new(listing_kind(), content().to_json())
                .tag(Tag::identifier(bad))
                .tag(Tag::hashtag(LISTING_TAG))
                .finalize(&keys)
                .unwrap();
            assert!(Listing::from_event(&event, NOW).is_err(), "{bad:?}");
            let json = Message::new(bad, Body::Leave { why: None }).to_json();
            assert!(Message::from_json(&json).is_err(), "{bad:?}");
            assert!(
                Message::new(bad, Body::Leave { why: None })
                    .wrap(&keys, &[keys.public_key()], now)
                    .is_err()
            );
            let mut board = ListingBoard::new();
            let mut l = listing(keys.public_key(), G, 100, ListingState::Open);
            l.game = bad.into();
            assert!(!board.apply(l), "{bad:?}");
            assert!(board.games(150, |_| 0).is_empty());
        }
    }

    #[test]
    fn listing_json_matches_the_contract() {
        let c = content();
        let v: serde_json::Value = serde_json::from_str(&c.to_json()).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["commander_death"], 1);
        assert_eq!(v["ask"], 1);
        assert_eq!(v["state"], "open");
        assert_eq!(v["btm"], "0.1.3 (a7e3c43)");
        assert!(v.get("build").is_none());
        assert_eq!(v["seats"][0]["kind"], "human");
        assert_eq!(v["seats"][0]["side"], "ARM");
        assert_eq!(v["seats"][1]["side"], "CORE");
        assert_eq!(v["seats"][2]["kind"], "ai");
        let pk = v["seats"][0]["pubkey"].as_str().unwrap();
        assert_eq!(pk.len(), 64);
        assert!(v["seats"][1].get("name").is_none());
        assert!(v["seats"][1].get("pubkey").is_none());
    }

    #[test]
    fn listing_event_round_trip() {
        let keys = Keys::generate();
        let now = Timestamp::from_secs(1_800_000_000);
        let c = content();
        let event = c.to_event(&keys, "0123456789abcdef", now).unwrap();
        assert_eq!(event.kind, Kind::Custom(30777));
        assert_eq!(
            event.tags.identifier(),
            Some("0123456789abcdef".to_string())
        );
        assert!(event.tags.hashtags().any(|t| t == "btm-lobby"));
        assert_eq!(event.tags.expiration(), Some(now + LISTING_TTL));
        assert!(!event.content.contains("addr"));
        let listing = Listing::from_event(&event, NOW).unwrap().unwrap();
        assert_eq!(listing.content, c);
        assert_eq!(listing.host, keys.public_key());
        assert_eq!(listing.game, "0123456789abcdef");
        assert_eq!(listing.expires_at, Some(now.as_secs() + 120));
        assert_eq!(listing.open_seats(), 1);
        assert!(!listing.is_expired(now.as_secs() + 119));
        assert!(listing.is_expired(now.as_secs() + 120));
    }

    #[test]
    fn closed_listing_expires_sooner() {
        let keys = Keys::generate();
        let now = Timestamp::from_secs(1_800_000_000);
        let mut c = content();
        c.state = ListingState::Closed;
        let event = c.to_event(&keys, G, now).unwrap();
        assert_eq!(event.tags.expiration(), Some(now + CLOSED_TTL));
    }

    #[test]
    fn foreign_or_future_listings_are_ignored() {
        let keys = Keys::generate();
        let other_tag = EventBuilder::new(listing_kind(), content().to_json())
            .tag(Tag::identifier(G))
            .tag(Tag::hashtag("other-game"))
            .finalize(&keys)
            .unwrap();
        assert_eq!(Listing::from_event(&other_tag, NOW).unwrap(), None);

        let v2 = content().to_json().replacen("\"v\":1", "\"v\":2", 1);
        let event = EventBuilder::new(listing_kind(), v2)
            .tag(Tag::identifier(G))
            .tag(Tag::hashtag(LISTING_TAG))
            .finalize(&keys)
            .unwrap();
        assert_eq!(Listing::from_event(&event, NOW).unwrap(), None);

        let no_d = EventBuilder::new(listing_kind(), content().to_json())
            .tag(Tag::hashtag(LISTING_TAG))
            .finalize(&keys)
            .unwrap();
        assert!(Listing::from_event(&no_d, NOW).is_err());
    }

    fn all_bodies() -> Vec<Body> {
        let pk = Keys::generate().public_key();
        vec![
            Body::Join {
                name: "bob".into(),
                btm: "0.1.3 (a7e3c43+dirty)".into(),
                can_ready: false,
            },
            Body::Waiting,
            Body::Accept {
                slot: 3,
                invite: "INVITE-CODE".into(),
            },
            Body::Refuse {
                reason: RefuseReason::Full,
            },
            Body::Refuse {
                reason: RefuseReason::Declined,
            },
            Body::Room {
                seats: content().seats,
                map: "Lava Run".into(),
                commander_death: false,
                options: Default::default(),
                seq: 7,
                invite: Some("INVITE-CODE".into()),
                mods: Some(Vec::new()),
                mods_rev: 0,
                started: false,
                own_colors: false,
                suggest: false,
                rejoin: None,
                watch: None,
            },
            Body::Room {
                seats: vec![],
                map: "Lava Run".into(),
                commander_death: true,
                options: Default::default(),
                seq: 8,
                invite: None,
                mods: Some(Vec::new()),
                mods_rev: 0,
                started: true,
                own_colors: true,
                suggest: true,
                rejoin: None,
                watch: None,
            },
            Body::Suggest {
                what: Suggestion::Map("Lava Run".into()),
                from: None,
            },
            Body::Answer {
                what: Suggestion::Map("Lava Run".into()),
                by: vec![crate::Identity::generate().public_key()],
                accepted: true,
            },
            Body::Suggest {
                what: Suggestion::Mod(crate::mods::Digest([7; 32])),
                from: Some(crate::Identity::generate().public_key()),
            },
            Body::Ready {
                rev: 2,
                on: true,
                seq: 1,
            },
            Body::Seat {
                side: Some(Side::Core),
                color: None,
                rgb: Some(Rgb([212, 255, 30])),
                team: Some(1),
            },
            Body::Addr {
                addr: "203.0.113.5:40001".into(),
                lan: None,
            },
            Body::Addr {
                addr: "203.0.113.5:40001".into(),
                lan: Some("192.168.1.9:40001".into()),
            },
            Body::Leave { why: None },
            Body::Leave {
                why: Some("no answer from the host's address".into()),
            },
            Body::Kick,
            Body::Chat {
                text: "gl hf".into(),
                from: None,
            },
            Body::Chat {
                text: "relayed".into(),
                from: Some(pk),
            },
            Body::Launch { lan: None },
            Body::Launch {
                lan: Some("192.168.1.5:40000".into()),
            },
            Body::Closed,
        ]
    }

    #[test]
    fn every_message_round_trips() {
        for body in all_bodies() {
            let m = Message::new("0123456789abcdef", body);
            let json = m.to_json();
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(v["v"], 1);
            assert_eq!(v["game"], "0123456789abcdef");
            assert!(v["type"].is_string());
            assert_eq!(Message::from_json(&json).unwrap(), Some(m), "{json}");
        }
    }

    #[test]
    fn a_suggestion_is_a_map_or_a_mod() {
        let suggest = |field: &str| {
            let json = format!(r#"{{"v":1,"type":"suggest","game":"{G}"{field}}}"#);
            Message::from_json(&json).map(|m| m.unwrap().body)
        };
        let map = Suggestion::Map("Lava Run".into());
        let got = suggest(",\"map\":\"Lava\u{202e} Run\"").unwrap();
        let from = None;
        assert_eq!(got, Body::Suggest { what: map, from });
        let digest = "07".repeat(32);
        let got = suggest(&format!(",\"mod\":\"{digest}\"")).unwrap();
        let what = Suggestion::Mod(crate::mods::Digest([7; 32]));
        assert_eq!(got, Body::Suggest { what, from });
        for bad in ["", ",\"mod\":\"07\"", ",\"map\":3"] {
            assert!(suggest(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn message_wire_names() {
        let json = Message::new(G, Body::Leave { why: None }).to_json();
        assert_eq!(json, r#"{"v":1,"game":"0123456789abcdef","type":"leave"}"#);
        let json = Message::new(
            G,
            Body::Refuse {
                reason: RefuseReason::Kicked,
            },
        )
        .to_json();
        assert!(json.contains(r#""type":"refuse""#) && json.contains(r#""reason":"kicked""#));
        let json = Message::new(
            G,
            Body::Seat {
                side: None,
                color: Some(4),
                rgb: None,
                team: None,
            },
        )
        .to_json();
        assert_eq!(
            json,
            r#"{"v":1,"game":"0123456789abcdef","type":"seat","color":4}"#
        );
    }

    #[test]
    fn own_colours_are_six_hex_digits_and_older_lobbies_leave_them_out() {
        let green = Rgb([212, 255, 30]);
        assert_eq!(green.to_string(), "D4FF1E");
        for ok in ["D4FF1E", "#d4ff1e"] {
            assert_eq!(ok.parse::<Rgb>().unwrap(), green);
        }
        for bad in [
            "", "#", "D4FF1", "D4FF1E0", "+4FF1E", "D4FF1G", "##D4FF1E", "ééé",
        ] {
            assert!(bad.parse::<Rgb>().is_err(), "{bad:?}");
        }
        let mut s = seat(1, SeatKind::Human);
        assert!(!serde_json::to_string(&s).unwrap().contains("rgb"));
        s.rgb = Some(green);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""rgb":"D4FF1E""#), "{json}");
        assert_eq!(serde_json::from_str::<Seat>(&json).unwrap(), s);
        let old = r#"{"v":1,"game":"0123456789abcdef","type":"room","seats":[],"map":"m","commander_death":0}"#;
        assert!(matches!(
            Message::from_json(old).unwrap().unwrap().body,
            Body::Room {
                own_colors: false,
                suggest: false,
                rejoin: None,
                watch: None,
                ..
            }
        ));
    }

    #[test]
    fn match_options_are_left_out_when_usual_and_kept_in_bounds() {
        let mut c = content();
        assert!(!c.to_json().contains("options"));
        c.options = MatchOptions {
            random_starts: true,
            mapped: true,
            sight: Sight::Permanent,
            difficulty: Difficulty::Hard,
            metal: 5000,
            energy: 200,
        };
        let json: serde_json::Value = serde_json::from_str(&c.to_json()).unwrap();
        let wire = serde_json::json!({
            "random_starts": 1, "mapped": 1, "sight": "permanent", "difficulty": "hard",
            "metal": 5000, "energy": 200
        });
        assert_eq!(json["options"], wire);
        let keys = Keys::generate();
        let event = c.to_event(&keys, G, Timestamp::now()).unwrap();
        let read = Listing::from_event(&event, Timestamp::now().as_secs());
        assert_eq!(read.unwrap().unwrap().content, c);

        let room = |options: serde_json::Value| {
            let json = serde_json::json!({
                "v": 1, "game": G, "type": "room", "seats": [], "map": "m", "commander_death": 0,
                "options": options
            });
            Message::from_json(&json.to_string())
        };
        let some = serde_json::json!({ "sight": "circular", "metal": 4_000_000_000u32 });
        match room(some).unwrap().unwrap().body {
            Body::Room { options, .. } => {
                let kept = MatchOptions {
                    sight: Sight::Circular,
                    metal: RESOURCES_MAX,
                    ..MatchOptions::default()
                };
                assert_eq!(options, kept);
            }
            b => panic!("{b:?}"),
        }
        assert!(room(serde_json::json!({ "sight": "xray" })).is_err());
    }

    #[test]
    fn a_computers_ai_is_optional_and_checked() {
        let mut c = content();
        assert!(!c.to_json().contains("computer"));
        let chosen = SeatComputer {
            digest: Digest([7; 32]),
            name: "hard-2_b".into(),
        };
        c.seats[2].computer = Some(chosen.clone());
        let json = serde_json::to_value(&c.seats[2]).unwrap();
        let wire = serde_json::json!({ "mod": "07".repeat(32), "name": "hard-2_b" });
        assert_eq!(json["computer"], wire);

        let keys = Keys::generate();
        let read = |c: &ListingContent| {
            let event = c.to_event(&keys, G, Timestamp::now()).unwrap();
            Listing::from_event(&event, Timestamp::now().as_secs())
        };
        assert_eq!(read(&c).unwrap().unwrap().content, c);
        let room = |seat: serde_json::Value| {
            let json = serde_json::json!({
                "v": 1, "game": G, "type": "room", "seats": [seat], "map": "m", "commander_death": 0
            });
            Message::from_json(&json.to_string())
        };
        match room(json.clone()).unwrap().unwrap().body {
            Body::Room { seats, .. } => assert_eq!(seats[0].computer, Some(chosen)),
            b => panic!("{b:?}"),
        }

        let with = |computer: serde_json::Value| {
            let mut seat = json.clone();
            seat["computer"] = computer;
            room(seat)
        };
        let d = "07".repeat(32);
        for name in ["", "Hard", "a b", "a,1:b", "é", "a\n", &"a".repeat(33)] {
            let bad = with(serde_json::json!({ "mod": d, "name": name }));
            assert!(bad.is_err(), "{name:?}");
            c.seats[2].computer.as_mut().unwrap().name = name.into();
            assert!(read(&c).is_err(), "{name:?}");
        }
        for bad in [
            serde_json::json!({ "mod": "07", "name": "a" }),
            serde_json::json!({ "mod": d }),
            serde_json::json!({ "name": "a" }),
            serde_json::json!("a"),
        ] {
            assert!(with(bad.clone()).is_err(), "{bad}");
        }
        assert!(with(serde_json::json!({ "mod": d, "name": "a".repeat(32) })).is_ok());
        for kind in ["human", "open"] {
            let mut seat = json.clone();
            seat["kind"] = kind.into();
            assert!(room(seat).is_err(), "{kind}");
        }
    }

    #[test]
    fn a_field_of_a_seat_that_this_lobby_does_not_know_is_ignored() {
        let plain = seat(2, SeatKind::Ai);
        let mut json = serde_json::to_value(&plain).unwrap();
        json["later"] = serde_json::json!({ "mod": "x", "name": 1 });
        assert_eq!(serde_json::from_value::<Seat>(json).unwrap(), plain);
    }

    #[test]
    fn join_carries_no_address_and_waiting_and_declined_have_wire_names() {
        let json = Message::new(
            G,
            Body::Join {
                name: "bob".into(),
                btm: "b".into(),
                can_ready: false,
            },
        )
        .to_json();
        assert!(!json.contains("addr"), "{json}");
        assert_eq!(
            Message::new(G, Body::Waiting).to_json(),
            r#"{"v":1,"game":"0123456789abcdef","type":"waiting"}"#
        );
        let json = Message::new(
            G,
            Body::Refuse {
                reason: RefuseReason::Declined,
            },
        )
        .to_json();
        assert!(json.contains(r#""reason":"declined""#), "{json}");
        let old = r#"{"v":1,"game":"0123456789abcdef","type":"join","name":"bob","btm":"b","addr":"203.0.113.5:1"}"#;
        assert_eq!(
            Message::from_json(old).unwrap().unwrap().body,
            Body::Join {
                name: "bob".into(),
                btm: "b".into(),
                can_ready: false,
            },
            "an older guest's addr is ignored"
        );
    }

    #[test]
    fn ready_has_wire_names_and_older_lobbies_leave_it_out() {
        assert_eq!(
            Message::new(
                G,
                Body::Ready {
                    rev: 3,
                    on: true,
                    seq: 1
                }
            )
            .to_json(),
            r#"{"v":1,"game":"0123456789abcdef","type":"ready","rev":3,"on":1,"seq":1}"#
        );
        let mut s = seat(1, SeatKind::Human);
        assert!(!serde_json::to_string(&s).unwrap().contains("ready"));
        for (on, wire) in [
            (true, r#""ready":{"rev":2,"on":1,"seq":4}"#),
            (false, r#""ready":{"rev":2,"on":0,"seq":4}"#),
        ] {
            s.ready = Some(SeatReady { rev: 2, on, seq: 4 });
            let json = serde_json::to_string(&s).unwrap();
            assert!(json.contains(wire), "{json}");
            assert_eq!(serde_json::from_str::<Seat>(&json).unwrap(), s);
        }
        let old = r#"{"v":1,"game":"0123456789abcdef","type":"room","seats":[{"slot":1,"kind":"human","side":"ARM","color":1,"team":0}],"map":"m","commander_death":0}"#;
        match Message::from_json(old).unwrap().unwrap().body {
            Body::Room { seats, started, .. } => {
                assert_eq!((seats[0].ready, started), (None, false))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_listing_without_ask_lets_everyone_in() {
        let mut c = content();
        c.ask = false;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&c.to_json()).unwrap()["ask"],
            0
        );
        let old = c.to_json().replace(r#""ask":0,"#, "");
        assert!(!old.contains("ask"));
        let keys = Keys::generate();
        let event = EventBuilder::new(listing_kind(), old)
            .tag(Tag::identifier(G))
            .tag(Tag::hashtag(LISTING_TAG))
            .tag(Tag::expiration(Timestamp::from_secs(NOW + 60)))
            .custom_created_at(Timestamp::from_secs(NOW))
            .finalize(&keys)
            .unwrap();
        let l = Listing::from_event(&event, NOW).unwrap().unwrap();
        assert!(!l.content.ask);
    }

    #[test]
    fn unknown_version_or_type_is_ignored() {
        assert_eq!(
            Message::from_json(r#"{"v":2,"game":"0123456789abcdef","type":"leave"}"#).unwrap(),
            None
        );
        assert_eq!(
            Message::from_json(r#"{"game":"0123456789abcdef","type":"leave"}"#).unwrap(),
            None
        );
        assert_eq!(
            Message::from_json(r#"{"v":1,"game":"0123456789abcdef","type":"dance"}"#).unwrap(),
            None
        );
        assert_eq!(
            Message::from_json(r#"{"v":1,"game":"0123456789abcdef"}"#).unwrap(),
            None
        );
    }

    #[test]
    fn unknown_fields_and_reasons_are_tolerated() {
        let m =
            Message::from_json(r#"{"v":1,"game":"0123456789abcdef","type":"leave","extra":true}"#)
                .unwrap()
                .unwrap();
        assert_eq!(m.body, Body::Leave { why: None });
        let m = Message::from_json(
            r#"{"v":1,"game":"0123456789abcdef","type":"refuse","reason":"bored"}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            m.body,
            Body::Refuse {
                reason: RefuseReason::Other
            }
        );
        let m = Message::from_json(
            r#"{"v":1,"game":"0123456789abcdef","type":"room","seats":[],"map":"m","commander_death":0}"#,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(m.body, Body::Room { seq: 0, .. }));
    }

    #[test]
    fn malformed_known_messages_are_errors() {
        for json in [
            "not json",
            "[1]",
            r#"{"v":1,"game":"0123456789abcdef","type":"accept"}"#,
            r#"{"v":1,"type":"leave"}"#,
            r#"{"v":1,"game":"","type":"leave"}"#,
            r#"{"v":1,"game":"0123456789abcdef","type":"accept","slot":10,"invite":"x"}"#,
            r#"{"v":1,"game":"0123456789abcdef","type":"room","seats":[],"map":"m","commander_death":2}"#,
        ] {
            assert!(Message::from_json(json).is_err(), "{json}");
        }
        let long = "x".repeat(CHAT_MAX + 1);
        let json = Message::new(
            G,
            Body::Chat {
                text: long,
                from: None,
            },
        )
        .to_json();
        assert!(Message::from_json(&json).is_err());
        let ok = "é".repeat(CHAT_MAX);
        let json = Message::new(
            G,
            Body::Chat {
                text: ok,
                from: None,
            },
        )
        .to_json();
        assert!(Message::from_json(&json).unwrap().is_some());
    }

    #[test]
    fn builds_are_read_from_the_btm_field() {
        assert_eq!(
            Build::parse("v0.1.4"),
            Some(Build::Release("v0.1.4".into()))
        );
        assert_eq!(
            Build::parse("20261219-9efdd87"),
            Some(Build::Release("20261219-9efdd87".into()))
        );
        let local = Build::parse("local 0.1.4 (f37c4f5+dirty)").unwrap();
        assert_eq!(local, Build::Local("0.1.4 (f37c4f5+dirty)".into()));
        assert_eq!(local.wire(), "local 0.1.4 (f37c4f5+dirty)");
        assert_eq!(Build::Release("v0.1.4".into()).wire(), "v0.1.4");
        for bad in [
            "",
            "local ",
            "0.1.3 (a7e3c43)",
            "../x",
            ".hidden",
            "a/b",
            "a\\b",
            "x y",
        ] {
            assert_eq!(Build::parse(bad), None, "{bad:?}");
        }
        assert!(!is_release_id(&"a".repeat(RELEASE_ID_MAX + 1)));
    }

    #[test]
    fn btm_labels_are_capped_printable_ascii() {
        let keys = Keys::generate();
        let now = Timestamp::from_secs(1_800_000_000);
        let join = |btm: &str| {
            Message::new(
                G,
                Body::Join {
                    name: "bob".into(),
                    btm: btm.into(),
                    can_ready: false,
                },
            )
        };
        for good in ["", "0.1.3-dev (unknown)", &"x".repeat(BTM_MAX)] {
            let mut c = content();
            c.btm = good.into();
            let event = c.to_event(&keys, G, now).unwrap();
            assert_eq!(
                Listing::from_event(&event, NOW)
                    .unwrap()
                    .unwrap()
                    .content
                    .btm,
                good
            );
            assert!(Message::from_json(&join(good).to_json()).unwrap().is_some());
        }
        for bad in [
            &"x".repeat(BTM_MAX + 1),
            "0.1.3\n(a7e3c43)",
            "0.1.3\t",
            "0.1.3 (é)",
            "\u{7f}",
        ] {
            let mut c = content();
            c.btm = bad.into();
            assert!(c.to_event(&keys, G, now).is_err(), "{bad:?}");
            let event = EventBuilder::new(listing_kind(), c.to_json())
                .tag(Tag::identifier(G))
                .tag(Tag::hashtag(LISTING_TAG))
                .finalize(&keys)
                .unwrap();
            assert!(Listing::from_event(&event, NOW).is_err(), "{bad:?}");
            assert!(Message::from_json(&join(bad).to_json()).is_err(), "{bad:?}");
            assert!(
                join(bad).wrap(&keys, &[keys.public_key()], now).is_err(),
                "{bad:?}"
            );
        }
        let old = content().to_json().replace(r#""btm":"#, r#""build":"#);
        let event = EventBuilder::new(listing_kind(), old)
            .tag(Tag::identifier(G))
            .tag(Tag::hashtag(LISTING_TAG))
            .finalize(&keys)
            .unwrap();
        assert!(
            Listing::from_event(&event, NOW).is_err(),
            "a listing with only a build digest"
        );
    }

    fn signed(c: &ListingContent, created_at: u64, expiration: Option<u64>) -> Event {
        let mut b = EventBuilder::new(listing_kind(), c.to_json())
            .tag(Tag::identifier(G))
            .tag(Tag::hashtag(LISTING_TAG))
            .custom_created_at(Timestamp::from_secs(created_at));
        if let Some(t) = expiration {
            b = b.tag(Tag::expiration(Timestamp::from_secs(t)));
        }
        b.finalize(&Keys::generate()).unwrap()
    }

    #[test]
    fn a_listing_needs_an_expiration_within_its_ttl() {
        let c = content();
        let ttl = LISTING_TTL.as_secs() + EXPIRATION_SLACK.as_secs();
        assert!(Listing::from_event(&signed(&c, NOW, None), NOW).is_err());
        assert!(Listing::from_event(&signed(&c, NOW, Some(NOW + ttl + 1)), NOW).is_err());
        assert!(Listing::from_event(&signed(&c, NOW, Some(u64::MAX)), NOW).is_err());
        let l = Listing::from_event(&signed(&c, NOW, Some(NOW + ttl)), NOW)
            .unwrap()
            .unwrap();
        assert_eq!(l.expires_at, Some(NOW + ttl));
    }

    #[test]
    fn a_listing_from_the_future_is_an_error() {
        let c = content();
        let at = NOW + CLOCK_SKEW;
        assert!(Listing::from_event(&signed(&c, at, Some(at + 120)), NOW).is_ok());
        let at = NOW + CLOCK_SKEW + 1;
        assert!(Listing::from_event(&signed(&c, at, Some(at + 120)), NOW).is_err());
    }

    #[test]
    fn listing_text_over_its_limit_is_an_error() {
        let keys = Keys::generate();
        let now = Timestamp::from_secs(NOW);
        let parse =
            |c: &ListingContent| Listing::from_event(&c.to_event(&keys, G, now).unwrap(), NOW);
        let mut c = content();
        c.title = "é".repeat(TITLE_MAX);
        c.map = "é".repeat(MAP_MAX);
        c.seats[0].name = Some("é".repeat(NAME_MAX));
        assert!(parse(&c).unwrap().is_some());
        for long in 0..3 {
            let mut c = c.clone();
            match long {
                0 => c.title.push('x'),
                1 => c.map.push('x'),
                _ => c.seats[0].name.as_mut().unwrap().push('x'),
            }
            assert!(parse(&c).is_err(), "{long}");
        }
    }

    #[test]
    fn listing_text_is_cleaned() {
        let keys = Keys::generate();
        let mut c = content();
        c.title = "Friday\u{202E}1v1\u{200B}".into();
        c.map = "\u{2066}Lava Run\u{2069}\n".into();
        c.seats[0].name = Some("Al\u{200F} · friend".into());
        c.seats[2].name = Some("\u{200B}".into());
        let event = c.to_event(&keys, G, Timestamp::now()).unwrap();
        let l = Listing::from_event(&event, NOW).unwrap().unwrap();
        assert_eq!(l.content.title, "Friday1v1");
        assert_eq!(l.content.map, "Lava Run");
        assert_eq!(l.content.seats[0].name.as_deref(), Some("Al · friend"));
        assert_eq!(l.content.seats[2].name, None);
    }

    #[test]
    fn message_text_is_cleaned() {
        let parse = |body: Body| {
            Message::from_json(&Message::new(G, body).to_json())
                .unwrap()
                .unwrap()
                .body
        };
        assert_eq!(
            parse(Body::Chat {
                text: "gl\u{202E} hf\u{7}".into(),
                from: None
            }),
            Body::Chat {
                text: "gl hf".into(),
                from: None
            }
        );
        match parse(Body::Join {
            name: "\u{2067}bob\u{2069}".into(),
            btm: "b".into(),
            can_ready: false,
        }) {
            Body::Join { name, .. } => assert_eq!(name, "bob"),
            other => panic!("{other:?}"),
        }
        let mut seats = content().seats;
        seats[1].name = Some("x\u{200D}y".into());
        match parse(Body::Room {
            seats,
            map: "Lava\u{00AD} Run".into(),
            commander_death: false,
            options: Default::default(),
            seq: 1,
            invite: None,
            mods: Some(Vec::new()),
            mods_rev: 0,
            started: false,
            own_colors: false,
            suggest: false,
            rejoin: None,
            watch: None,
        }) {
            Body::Room { seats, map, .. } => {
                assert_eq!(seats[1].name.as_deref(), Some("xy"));
                assert_eq!(map, "Lava Run");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn bad_seats_are_errors() {
        let mut c = content();
        c.seats[1].color = 10;
        let body = Body::Room {
            seats: c.seats.clone(),
            map: "m".into(),
            commander_death: false,
            options: Default::default(),
            seq: 1,
            invite: None,
            mods: Some(Vec::new()),
            mods_rev: 0,
            started: false,
            own_colors: false,
            suggest: false,
            rejoin: None,
            watch: None,
        };
        assert!(Message::from_json(&Message::new(G, body).to_json()).is_err());
        let mut c = content();
        c.seats[1].team = 5;
        let keys = Keys::generate();
        let event = c.to_event(&keys, G, Timestamp::now()).unwrap();
        assert!(Listing::from_event(&event, NOW).is_err());
    }

    #[test]
    fn gift_wrap_round_trip() {
        let alice = Keys::generate();
        let bob = Keys::generate();
        let carol = Keys::generate();
        let now = Timestamp::now();
        let m = Message::new(
            "0123456789abcdef",
            Body::Chat {
                text: "hello".into(),
                from: None,
            },
        );
        let wraps = m
            .wrap(&alice, &[bob.public_key(), carol.public_key()], now)
            .unwrap();
        assert_eq!(wraps.len(), 2);
        for wrap in &wraps {
            assert_eq!(wrap.kind, Kind::GiftWrap);
            assert_ne!(wrap.pubkey, alice.public_key());
            assert_eq!(wrap.tags.expiration(), Some(now + MESSAGE_TTL));
            assert!(wrap.created_at <= now);
            assert!(wrap.created_at.as_secs() + WRAP_BACKDATE_MAX.as_secs() >= now.as_secs());
            assert!(!wrap.content.contains("hello"));
            wrap.verify().unwrap();
        }
        let got = Incoming::unwrap(&bob, &wraps[0]).unwrap().unwrap();
        assert_eq!(got.sender, alice.public_key());
        assert_eq!(got.message, m);
        assert_eq!(got.created_at, now.as_secs());
        let got = Incoming::unwrap(&carol, &wraps[1]).unwrap().unwrap();
        assert_eq!(got.sender, alice.public_key());
        assert!(Incoming::unwrap(&carol, &wraps[0]).is_err());
        let eve = Keys::generate();
        assert!(Incoming::unwrap(&eve, &wraps[0]).is_err());
    }

    #[test]
    fn other_rumor_kinds_are_ignored() {
        let alice = Keys::generate();
        let bob = Keys::generate();
        let now = Timestamp::now();
        let rumor = EventBuilder::new(Kind::PrivateDirectMessage, "hi")
            .finalize_unsigned(alice.public_key());
        let seal = GiftWrapSealBuilder::new(rumor, bob.public_key())
            .finalize(&alice)
            .unwrap();
        let wrap = gift_wrap(seal, bob.public_key(), now, None).unwrap();
        assert_eq!(Incoming::unwrap(&bob, &wrap).unwrap(), None);
    }

    fn listing(host: PublicKey, game: &str, at: u64, state: ListingState) -> Listing {
        let mut c = content();
        c.state = state;
        Listing {
            game: game.into(),
            host,
            created_at: at,
            expires_at: Some(at + 120),
            content: c,
        }
    }

    #[test]
    fn board_keeps_newest_and_orders_by_tier() {
        let a = Keys::generate().public_key();
        let b = Keys::generate().public_key();
        let c = Keys::generate().public_key();
        let mut board = ListingBoard::new();
        assert!(board.apply(listing(a, "00000000000000a1", 100, ListingState::Open)));
        assert!(board.apply(listing(b, "00000000000000a2", 110, ListingState::Open)));
        assert!(!board.apply(listing(a, "00000000000000a1", 90, ListingState::Open)));
        assert!(!board.apply(listing(a, "00000000000000a1", 100, ListingState::Open)));

        assert!(board.apply(listing(c, "00000000000000a3", 105, ListingState::Open)));
        let none = |_: &PublicKey| 0;
        let ids = |games: Vec<Listing>| games.into_iter().map(|l| l.game).collect::<Vec<_>>();
        assert_eq!(
            ids(board.games(150, none)),
            ["00000000000000a2", "00000000000000a3", "00000000000000a1"]
        );
        let tiers = |pk: &PublicKey| u8::from(*pk != a) + u8::from(*pk == b);
        assert_eq!(
            ids(board.games(150, tiers)),
            ["00000000000000a1", "00000000000000a3", "00000000000000a2"]
        );

        assert!(board.apply(listing(a, "00000000000000a1", 120, ListingState::Closed)));
        assert!(!board.apply(listing(a, "00000000000000a1", 100, ListingState::Open)));
        assert_eq!(board.games(150, none).len(), 2);

        assert!(board.prune(230));
        assert!(board.games(150, none).is_empty());
    }

    #[test]
    fn board_keeps_the_newest_few_per_host() {
        let a = Keys::generate().public_key();
        let b = Keys::generate().public_key();
        let mut board = ListingBoard::new();
        for i in 0..5u64 {
            let game = format!("{:016x}", 0xa0 + i);
            assert!(board.apply(listing(a, &game, 100 + i, ListingState::Open)));
        }
        assert!(board.apply(listing(b, "00000000000000b0", 50, ListingState::Open)));
        let mine: Vec<u64> = board
            .games(150, |_| 0)
            .into_iter()
            .filter(|l| l.host == a)
            .map(|l| l.created_at)
            .collect();
        assert_eq!(mine.len(), LISTINGS_PER_HOST);
        assert_eq!(mine, [104, 103, 102]);
        assert!(
            !board.apply(listing(a, "00000000000000c0", 90, ListingState::Open)),
            "older than all of a's: dropped at once"
        );
        assert_eq!(board.games(150, |_| 0).len(), LISTINGS_PER_HOST + 1);
        let mut no_expiry = listing(b, "00000000000000b1", 60, ListingState::Open);
        no_expiry.expires_at = None;
        assert!(!board.apply(no_expiry));
    }

    #[test]
    fn board_keeps_the_newest_overall() {
        let mut board = ListingBoard::new();
        let hosts: Vec<PublicKey> = (0..BOARD_MAX + 10)
            .map(|_| Keys::generate().public_key())
            .collect();
        for (i, host) in hosts.iter().enumerate() {
            board.apply(listing(*host, G, 1000 + i as u64, ListingState::Open));
        }
        let games = board.games(1000, |_| 0);
        assert_eq!(games.len(), BOARD_MAX);
        assert_eq!(games.last().unwrap().created_at, 1010);
        assert!(!games.iter().any(|l| l.host == hosts[9]));
        assert!(!board.apply(listing(
            Keys::generate().public_key(),
            G,
            5,
            ListingState::Open
        )));
    }
}
