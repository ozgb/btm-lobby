//! The lobby's state machine: messages in, state and effects out. No I/O, no window, no clock.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lobby_core::client::{Profile, RelayState};
use lobby_core::identity::{npub, parse_public_key};
use lobby_core::marks::Subject;
use lobby_core::mods::{Digest, RoomMod};
use lobby_core::protocol::{
    Body, Build, Difficulty, Incoming, Listing, ListingBoard, ListingContent, MAX_SEATS, MIN_SEATS,
    MatchOptions, RefuseReason, Rgb, Seat, SeatComputer, SeatKind, SeatReady, Side, Sight,
    Suggestion, new_game_id,
};
use lobby_core::room::{
    Admit, ChatLine, GuestEvent, GuestStatus, GuestView, LaunchPlan, Near, Outgoing, PlayerKind,
    Room, RoomError, RoomSetup, RoomState, SeatChange,
};
use lobby_core::settings::{BtmConfig, News, Settings, check_relay_url, clean_name, run_dir};
use lobby_core::{Nsec, PublicKey};
use lobby_net::{
    BtmLog, BtmVersion, Ended, GuestLaunch, HostLaunch, ModSet, Outcome, Outside, Role, Secret,
    SingleLaunch, WATCHERS_MAX, Watchers, invite_addr, invite_code, lan_invite,
};

use crate::btm_config::{self, BtmSettings};
use crate::builds::{Installed, Release};
use crate::colors::{self, Hsl, PlayerColors};
use crate::maps::{self, MapInfo};
use crate::rejoin::{Offer, Saved};
use crate::store::InstalledMod;

pub mod backup;
pub mod bans;
mod block;
mod btm_news;
pub mod comments;
pub mod computers;
pub mod dms;
pub mod install;
pub mod links;
pub mod marks;
pub mod mods;
mod notify;
pub mod packs;
pub mod profile;
pub mod readme;
mod returning;
pub mod suggestions;
pub mod updates;
mod users;
mod watching;
pub use watching::{DEFAULT_WATCH_DELAY, WATCH_DELAYS, WATCH_RULES, WatchSetting};

use backup::{Backup, BackupMsg};
use bans::{BanMsg, Bans};
use computers::ComputerChoice;
use dms::{DmEffect, DmMsg, Dms};
use install::{InstallEffect, InstallMsg, Own};
use links::{Link, LinkMsg};
use mods::{ModEffect, ModMsg, Mods};
use packs::{PackEffect, PackMsg, Packs};
use profile::{ProfileEffect, ProfileMsg, Trail};
use suggestions::SuggestionMsg;

/// Seconds between `join`s while the host hasn't answered.
pub const JOIN_RESEND: u64 = 5;
/// `join`s sent before giving up on a host.
pub const JOIN_TRIES: u32 = 6;
/// Seconds a guest waits on the host's request list before it gives up and leaves.
pub const WAIT_MAX: u64 = 600;
/// Seconds between `ready`s from a guest that is ready, or that the host has otherwise.
pub const READY_RESEND: u64 = 20;
/// Ticks between relay status and outside address checks.
pub const SLOW_TICKS: u64 = 5;
pub const DEFAULT_MAP: &str = "Painted Desert";
pub const DEFAULT_SEATS: usize = 4;
/// How long a new room keeps a dropped player's seat, in seconds.
pub const DEFAULT_REJOIN_SECS: u32 = 300;
/// What the room offers for it; 0 is off.
pub const REJOIN_CHOICES: [u32; 4] = [0, 120, 300, 600];

/// What the screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Setup,
    Games,
    Mods,
    Friends,
    Messages,
    Settings,
    Profile,
    Room,
    Match,
    Outcome,
}

/// How this player knows a key, for the marker next to its games.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Friend,
    Following,
}

/// Who joins a hosted room without the host accepting them first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JoinRule {
    /// Keys followed both ways.
    #[default]
    Friends,
    /// Keys the host follows, friends included.
    Following,
    Everyone,
    Nobody,
}

impl JoinRule {
    pub const ALL: [JoinRule; 4] = [
        JoinRule::Friends,
        JoinRule::Following,
        JoinRule::Everyone,
        JoinRule::Nobody,
    ];
}

/// The pages reachable from the tab bar outside a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Games,
    Mods,
    Friends,
    Messages,
    Settings,
    /// Back to the room from its settings page.
    Room,
}

/// The port the lobby holds and its address from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetInfo {
    pub port: u16,
    pub outside: Outside,
    /// This machine's address on its own network.
    pub lan: Option<Ipv4Addr>,
    /// Loopback mode (`BTM_LOBBY_NET=loopback`): every peer is on this machine.
    pub loopback: bool,
}

/// A long-lived stream the lobby wants to receive from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sub {
    /// Listings from the relay connection of this generation.
    Listings(u64),
    /// Private messages from the relay connection of this generation.
    Messages(u64),
    /// Direct messages from the relay connection of this generation.
    Dms(u64),
    /// `Msg::Tick` every second.
    Tick,
    /// The progress and end of the download `Effect::Download` with this token started.
    Download(u64),
    /// The progress and end of the work on mods `ModEffect::Run` with this token started.
    Mods(u64),
    /// The progress and end of the update `InstallEffect::Update` with this token started.
    Update(u64),
}

/// Work for the outside world; its result, if any, comes back as a `Msg`.
#[derive(Debug)]
pub enum Effect {
    /// Has the desktop point at the window, when the player is in another one: somebody asks to join.
    AskAttention,
    /// Shows a desktop notification.
    Notify(String),
    SaveSettings(Settings),
    /// Reads btm's own settings for first-run defaults; answered by `Msg::BtmDefaults`.
    ReadBtmConfig,
    /// Looks for the game where installers put it; answered by `Msg::GameDirsFound`.
    FindGameDir,
    /// Looks for the game through the home directory and the other disks.
    SearchDisks,
    /// Asks a btm for its settings and reads their values; answered by `Msg::BtmSettings`.
    ReadBtmSettings(PathBuf),
    /// Reads which settings keep btm from running mods' shaders; answered by `Msg::ShadersOff`.
    ReadShadersOff,
    /// Changes values in btm's settings file; answered by `Msg::BtmSettingsSaved`.
    SaveBtmSettings(Vec<btm_config::Change>),
    Mods(ModEffect),
    Packs(PackEffect),
    Profile(ProfileEffect),
    Dms(DmEffect),
    /// Installing and updating the lobby itself.
    Install(InstallEffect),
    /// Runs a local build's `--version`; answered by `Msg::VersionChecked`.
    CheckBtm(PathBuf),
    /// Asks GitHub for btm's releases; answered by `Msg::Releases`.
    FetchReleases,
    /// The same without the player asking; answered by `Msg::LookedForBtm`.
    LookForBtm,
    /// Lists the releases kept on disk; answered by `Msg::Builds`.
    ScanBuilds,
    /// Downloads and keeps a release; `Sub::Download(token)` carries its progress and end.
    Download {
        token: u64,
        release: Release,
    },
    /// Deletes a kept release; answered by `Msg::Builds`.
    RemoveBuild(String),
    /// Replaces the relay connection; answered by `Msg::Connected`.
    Connect(Vec<String>),
    SetProfile(String),
    /// Answered by `Msg::Follows`.
    FetchFollows,
    /// Answered by `Msg::Followers`.
    FetchFollowers,
    /// Answered by `Msg::Profiles`.
    FetchProfiles(Vec<PublicKey>),
    /// Notes in public that this player has opened the lobby.
    NoteOpened,
    /// Asks whether these players ever opened the lobby; answered by `Msg::Users`.
    CheckUsers(Vec<PublicKey>),
    /// Answered by `Msg::Followed`.
    Follow(PublicKey),
    /// Answered by `Msg::Followed`.
    Unfollow(PublicKey),
    /// Answered by `Msg::Relays`.
    RelayStatus,
    /// Binds a port and discovers its outside address; answered by `Msg::Discovered`.
    OpenEndpoint {
        token: u64,
        role: Role,
    },
    /// Answered by `Msg::Outside`.
    QueryOutside {
        token: u64,
    },
    /// Asks the room's btm whether it shows players in colours of their own; answered by
    /// `Msg::OwnColors`.
    AskOwnColors {
        token: u64,
        program: PathBuf,
    },
    /// Asks the room's btm whether it keeps the seat of a dropped player; answered by
    /// `Msg::MatchFlags`.
    AskMatchFlags {
        token: u64,
        program: PathBuf,
    },
    /// Binds the port of an earlier match again and discovers its outside address; answered by
    /// `Msg::Discovered`.
    ReopenEndpoint {
        token: u64,
        port: u16,
    },
    /// Writes lines to the stdin of the running host's btm.
    TellBtm(Vec<String>),
    /// What is kept on disk of the way back into a match.
    Rejoin(RejoinEffect),
    /// Drops the endpoint if it is still this token's.
    CloseEndpoint {
        token: u64,
    },
    /// Relay writes (`Send` and the listing effects) go out in the order they were made.
    Send(Vec<Outgoing>),
    HostListing {
        game: String,
        content: ListingContent,
    },
    UpdateListing(ListingContent),
    CloseListing,
    /// Punches, releases the port (keeping its mapping until btm exits) and starts btm; answered by `Msg::BtmStarted`.
    StartHost {
        token: u64,
        launch: HostLaunch,
        punch: Vec<SocketAddr>,
    },
    /// Releases the port and starts btm; answered by `Msg::BtmStarted`.
    StartGuest {
        token: u64,
        launch: GuestLaunch,
    },
    /// Starts btm again on the port `StartGuest` released; answered by `Msg::BtmStarted`.
    RestartGuest(GuestLaunch),
    /// Has btm check the mods, if any, then starts it on its own menus; answered by
    /// `Msg::BtmStarted`. `KillBtm` ends the check too.
    StartSingle(SingleLaunch),
    /// Answered by `Msg::BtmEnded`.
    WaitBtm,
    KillBtm,
    /// Puts text on the clipboard.
    Copy(String),
    /// Reads the player's secret key; answered by `BackupMsg::Read`.
    ReadNsec,
    /// Puts the secret key on the clipboard.
    CopyNsec(Nsec),
    /// Makes another key the player's, keeping the old one; answered by `BackupMsg::Imported`.
    ImportNsec(Nsec),
    /// Starts the lobby anew with these settings, as the account that is stored now.
    Reload(Settings),
    /// Reads the maps and player colours of a game directory; answered by `Msg::MapsLoaded`.
    LoadMaps(PathBuf),
    /// Reads the maps of a game directory as these mods leave them; answered by
    /// `Msg::ModMapsLoaded`.
    LoadModMaps {
        dir: PathBuf,
        mods: Vec<InstalledMod>,
    },
    /// Reads the units of a game directory; answered by `BanMsg::Loaded`.
    LoadUnits(PathBuf),
}

/// Work on the files a way back into a match is kept in (docs/DESIGN.md 3.10).
#[derive(Debug)]
pub enum RejoinEffect {
    /// Looks for a seat still kept in the runs under the config directory; answered by
    /// `Msg::RejoinLoaded`.
    Load { config_dir: PathBuf, now: u64 },
    /// Writes it into its run's folder.
    Save(Box<Saved>),
    /// Removes what a run's folder keeps of it.
    Remove(PathBuf),
}

/// Everything that can happen to the lobby: the player's input and the results of effects.
#[derive(Debug, Clone)]
pub enum Msg {
    FormName(String),
    FormGameDir(String),
    FindGameDir,
    FormRelays(String),
    FinishSetup,
    SaveSettings,
    /// A new value for one of btm's settings, not saved yet.
    BtmSetting(String, btm_config::Value),
    /// Puts one of btm's settings back to its default, not saved yet.
    ResetBtmSetting(String),
    SaveBtmSettings,
    /// Turns on what btm runs mods' shaders with, and saves it.
    TurnOnShaders,
    Mods(ModMsg),
    Packs(PackMsg),
    Profile(ProfileMsg),
    Dms(DmMsg),
    Bans(BanMsg),
    Suggestions(SuggestionMsg),
    Backup(BackupMsg),
    Install(InstallMsg),
    ShowPrereleases(bool),
    /// The world the window shows, by name; empty for another one each start.
    /// Whether to say in public which mods the player downloads.
    CountDownloads(bool),
    Notifications(bool),
    /// Whether to notify of this while notifications are on.
    NotifyOf(News, bool),
    World(String),
    /// The pointer is over this game in the list.
    PointGame(String),
    /// Opens or closes the room's rules.
    RoomRules(bool),
    /// Asks GitHub for btm's releases again.
    RefreshReleases,
    /// Asks GitHub for btm's newest release and keeps it.
    DownloadNewest,
    /// Downloads and keeps this release.
    DownloadBtm(String),
    /// Whether to look for newer releases of btm without being asked.
    LookForBtm(bool),
    RemoveBuild(String),
    /// The path of a local build, in the host form or the join prompt.
    LocalPath(String),
    /// Runs `--version` on the local build's path.
    CheckBtm,
    CancelDownload,
    Tab(Tab),
    CopyNpub,
    Link(LinkMsg),
    CopyLogPath,
    DismissNotice,

    OpenHostForm,
    /// Opens the host form for playing alone.
    OpenSinglePlayer,
    CloseHostForm,
    HostTitle(String),
    HostMap(String),
    HostSeats(usize),
    HostCommanderDeath(bool),
    HostJoinRule(JoinRule),
    HostBtm(BtmChoice),
    CreateRoom,
    PlaySingle,
    Join {
        game: String,
        host: PublicKey,
    },
    /// Joins the game of the join prompt with the checked local build.
    JoinLocal,
    CloseJoinPrompt,

    ChatInput(String),
    SendChat,
    SeatSide(u8, Side),
    SeatColor(u8, u8),
    /// Opens the picker of a colour of one's own, for the seat in this slot.
    OpenColorPicker(u8),
    CloseColorPicker,
    PickColor(Hsl),
    /// The text of the picker's field: a colour once it is six hex digits.
    ColorHex(String),
    /// Gives the picker's seat this colour.
    UseColor(Rgb),
    /// Moves the colours of the seats in these two slots apart.
    FixColors(u8, u8),
    SeatTeam(u8, u8),
    AddComputer(u8),
    RemoveComputer(u8),
    /// Has another AI play this computer's seat, `None` being btm's own.
    SeatComputer(u8, Option<SeatComputer>),
    Kick(PublicKey),
    JoinRule(JoinRule),
    AcceptRequest(PublicKey),
    DeclineRequest(PublicKey),
    AddSeat,
    RemoveSeat,
    MapDraft(String),
    ApplyMap,
    OpenMapPicker,
    CloseMapPicker,
    MapFilter(String),
    /// Shows a map's details in the picker.
    PickMap(String),
    /// Makes the picked map the game's, or suggests it to the host of a room.
    UseMap,
    ReloadMaps,
    CommanderDeath(bool),
    MatchOptions(MatchOptions),
    /// Tells the host that this guest is ready, or no longer is.
    Ready(bool),
    Start,
    Leave,
    StopBtm,
    CloseOutcome,

    FriendInput(String),
    Follow,
    FollowBack(PublicKey),
    Unfollow(PublicKey),
    /// Unfollows a player too, and takes them out of this player's room.
    Block(PublicKey),
    Unblock(PublicKey),

    VersionChecked {
        path: PathBuf,
        result: Result<BtmVersion, String>,
    },
    BtmDefaults(BtmConfig),
    GameDirsFound(Vec<PathBuf>),
    BtmSettings(Result<BtmSettings, String>),
    BtmSettingsSaved(Result<(), String>),
    /// The keys of `btm_config::SHADER_SETTINGS` that are off.
    ShadersOff(Vec<&'static str>),
    Releases(Result<Arc<Vec<Release>>, String>),
    LookedForBtm(Result<Arc<Vec<Release>>, String>),
    Builds(Vec<Installed>),
    DownloadProgress {
        token: u64,
        received: u64,
        total: u64,
    },
    Downloaded {
        token: u64,
        result: Result<Installed, String>,
    },
    Connected(Result<u64, String>),
    Relays(Vec<RelayState>),
    /// Whether the window has the keyboard, so that the player sees what is on it.
    Focused(bool),
    Listing(Listing),
    Incoming(Incoming),
    /// The time now, in Unix seconds.
    Tick(u64),
    Discovered {
        token: u64,
        result: Result<NetInfo, String>,
    },
    OwnColors {
        token: u64,
        takes: bool,
    },
    MatchFlags {
        token: u64,
        rejoin: bool,
        watch: bool,
        options: bool,
    },
    /// How long the room keeps a dropped player's seat, in seconds; 0 for not at all.
    RejoinSecs(u32),
    /// "Let people watch" of the hosted room.
    WatchOn(bool),
    WatchWho(JoinRule),
    /// Seconds behind the players.
    WatchDelay(u32),
    /// Asks to watch a running match.
    Watch {
        game: String,
        host: PublicKey,
    },
    /// Goes back into the match this player was dropped from.
    Rejoin,
    RejoinLoaded(Option<Box<Offer>>),
    Outside {
        token: u64,
        outside: Option<Outside>,
        lan: Option<Ipv4Addr>,
    },
    BtmStarted(Result<(), String>),
    BtmEnded(Result<Ended, String>),
    Follows(Result<Vec<PublicKey>, String>),
    Followers(Result<Vec<PublicKey>, String>),
    Profiles(HashMap<PublicKey, Profile>),
    /// Whether players ever opened the lobby, without those it isn't known of.
    Users(HashMap<PublicKey, bool>),
    Followed(Result<(), String>),
    ModMapsLoaded {
        dir: PathBuf,
        mods: Vec<Digest>,
        result: Result<Arc<Vec<MapInfo>>, String>,
    },
    MapsLoaded {
        dir: PathBuf,
        result: Result<Arc<Vec<MapInfo>>, String>,
        /// `None` when they couldn't be read.
        colors: Option<PlayerColors>,
    },
    Failed(String),
}

/// The text fields of the first-run and settings screens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsForm {
    pub name: String,
    pub game_dir: String,
    /// Relay URLs, separated by commas or new lines.
    pub relays: String,
}

impl SettingsForm {
    fn from_settings(s: &Settings) -> Self {
        let path = |p: &Option<PathBuf>| {
            p.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        Self {
            name: s.name.clone(),
            game_dir: path(&s.game_dir),
            relays: s.relays.join(", "),
        }
    }

    fn relay_list(&self) -> Vec<String> {
        self.relays
            .split(['\n', ','])
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// The settings this form describes, or why it can't.
    fn to_settings(&self, base: &Settings) -> Result<Settings, String> {
        let mut s = base.clone();
        s.set_name(&self.name);
        if s.name.is_empty() {
            return Err("Enter a name.".into());
        }
        let dir = self.game_dir.trim();
        if dir.is_empty() {
            return Err("Enter the game directory.".into());
        }
        s.game_dir = Some(PathBuf::from(dir));
        let relays = self.relay_list();
        if relays.is_empty() {
            return Err("Enter at least one relay.".into());
        }
        for r in &relays {
            check_relay_url(r).map_err(|e| e.to_string())?;
        }
        s.relays = relays;
        Ok(s)
    }
}

/// The search for the game directory, for the page that asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameSearch {
    NotRun,
    /// In the places installers use.
    Running,
    /// In the home directory and the other disks, as those places had none.
    Further,
    Done(Vec<PathBuf>),
}

/// The state of the local build's `--version` check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionCheck {
    NotChecked,
    Checking(PathBuf),
    Ok(PathBuf, BtmVersion),
    Failed(PathBuf, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Offline,
    Connecting,
    Online(u64),
    Failed(String),
}

/// The maps of the configured game directory.
#[derive(Debug, Clone)]
pub enum MapList {
    /// No game directory is set.
    None,
    Loading(PathBuf),
    Ready(PathBuf, Arc<Vec<MapInfo>>),
    Failed(PathBuf, String),
}

/// The website that says what Nostr is.
pub const NOSTR_URL: &str = "https://nostr.org";

/// What is said when the mods hide every map.
pub const NO_MAPS_LEFT: &str = "The mods leave no maps to play on.";

/// The maps as the mods of the room or the host form leave them.
#[derive(Debug, Clone, Default)]
struct ModMapList {
    /// The game directory and the installed mods that change the maps, in load order; `None`
    /// when no mod does.
    of: Option<(PathBuf, Vec<Digest>)>,
    /// `None` while they are read.
    result: Option<Result<Arc<Vec<MapInfo>>, String>>,
}

/// btm's own settings, for the settings page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BtmSettingsState {
    /// There is no btm on this machine to ask.
    NoBtm,
    Loading,
    Ready(BtmSettings),
    Failed(String),
}

/// The map picker, open over the host form or the room, where a guest picks one to suggest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapPicker {
    pub filter: String,
    /// The map whose details are shown.
    pub picked: Option<String>,
}

/// The picker of a player's own colour, open over the room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorPicker {
    pub slot: u8,
    pub color: Rgb,
    /// Where the sliders are, which a grey `color` can't say.
    pub hsl: Hsl,
    pub hex: String,
}

impl ColorPicker {
    fn new(slot: u8, color: Rgb) -> Self {
        Self {
            slot,
            color,
            hsl: color.into(),
            hex: color.to_string(),
        }
    }

    fn slide(&mut self, hsl: Hsl) {
        self.hsl = hsl;
        self.color = hsl.into();
        self.hex = self.color.to_string();
    }

    fn type_hex(&mut self, hex: String) {
        if let Ok(color) = hex.trim().parse() {
            self.color = color;
            self.hsl = color.into();
        }
        self.hex = hex;
    }

    /// Whether the field holds a colour, which is then the picked one.
    pub fn is_hex_read(&self) -> bool {
        self.hex.trim().parse::<Rgb>().is_ok()
    }
}

/// Two taken seats whose colours are hard to tell apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorWarning {
    pub says: String,
    pub slots: (u8, u8),
    /// Whether this player may move the two apart, which only the host may.
    pub can_fix: bool,
}

/// Which btm the host form runs the room on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BtmChoice {
    Release(String),
    Local,
}

/// A release the host form offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseOption {
    pub id: String,
    pub prerelease: bool,
    pub installed: bool,
    pub published: Option<String>,
}

/// btm's releases, as GitHub last listed them.
#[derive(Debug, Clone)]
pub enum ReleaseList {
    NotFetched,
    Fetching,
    Ready(Arc<Vec<Release>>),
    Failed(String),
}

/// What to do once a download is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterDownload {
    /// Open the room of the host form, or start btm when the form is for playing alone.
    Host,
    Join {
        game: String,
        host: PublicKey,
    },
    /// Only keep it.
    Keep,
}

/// A release being downloaded, or waiting for GitHub's list to say where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub id: String,
    /// `None` while the releases are being listed.
    pub token: Option<u64>,
    pub received: u64,
    pub total: u64,
    pub then: AfterDownload,
    /// GitHub has been asked since this download began, so a release missing from the list
    /// really is gone.
    pub fresh: bool,
}

/// Asks for a local build to join a host that runs one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinPrompt {
    pub game: String,
    pub host: PublicKey,
    /// The host's version label.
    pub label: String,
}

/// The btm a room runs on, and where it is on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomBuild {
    pub build: Build,
    pub program: PathBuf,
}

/// The "host a game" form, and the single-player one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostForm {
    /// For playing alone: only `btm` and `mods` count, the rest is chosen in btm's menus.
    pub single: bool,
    pub title: String,
    pub map: String,
    pub seats: usize,
    pub commander_death: bool,
    pub join_rule: JoinRule,
    /// `None` until there is a build to offer.
    pub btm: Option<BtmChoice>,
    /// The player chose `btm`, so a newer release doesn't take its place.
    btm_picked: bool,
    /// In load order.
    pub mods: Vec<RoomMod>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPhase {
    /// Discovering the outside address.
    Preparing,
    Open,
    /// `start` done, btm starting or running.
    Started,
}

/// A room this lobby hosts.
#[derive(Debug)]
pub struct HostSession {
    pub phase: HostPhase,
    pub form: HostForm,
    pub token: u64,
    pub net: Option<NetInfo>,
    secret: Secret,
    pub room: Option<Room>,
    pub map_draft: String,
    pub join_rule: JoinRule,
    pub build: RoomBuild,
    /// Whether `build` shows players in colours of their own, once it has said so.
    own_colors: bool,
    /// How long a dropped player's seat is to be kept, in seconds; 0 for not at all.
    pub rejoin_secs: u32,
    /// Whether `build` can keep it, once it has said so.
    pub takes_rejoin: bool,
    /// "Let people watch", with who may and how many seconds behind.
    pub watch_on: bool,
    pub watch_who: JoinRule,
    pub watch_delay: u32,
    /// Whether `build` can be watched, once it has said so.
    pub takes_watch: bool,
    /// Whether `build` can play with other match options, once it has said.
    pub takes_options: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestPhase {
    Discovering,
    Joining {
        sent_at: u64,
        tries: u32,
    },
    /// On the host's request list since `since`.
    Waiting {
        since: u64,
    },
    Seated,
    Launched,
}

/// A room this lobby has joined.
#[derive(Debug)]
pub struct GuestSession {
    pub phase: GuestPhase,
    pub listing: Listing,
    pub view: GuestView,
    pub token: u64,
    pub net: Option<NetInfo>,
    pub build: RoomBuild,
    /// The room's `mods_rev` this lobby last looked at.
    mods_seen: Option<u64>,
    /// When this lobby last sent `ready`.
    ready_sent_at: u64,
    /// The launch with the invite as it came, while btm tries the host's LAN address.
    fallback: Option<GuestLaunch>,
    /// What btm was last started with.
    launch: Option<GuestLaunch>,
    /// This player was dropped from the match and is on its way back in: there is no room, and
    /// nothing this lobby does may stop the others' match.
    pub returning: bool,
    /// The offer it was taken up from, which a try that doesn't get in goes back to.
    dropped: Option<Offer>,
    /// The `addr`s still to send again while btm asks the host to be let back in.
    addr_resends: u8,
    /// When a watcher last sent its address, and how often it has.
    watch_addr: Option<(u64, u32)>,
}

#[derive(Debug)]
pub enum Session {
    None,
    Host(Box<HostSession>),
    Guest(Box<GuestSession>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtmState {
    Idle,
    Starting,
    Running,
}

/// How the last match ended, for the outcome screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub outcome: Option<Outcome>,
    pub text: String,
    pub code: Option<i32>,
    /// `lockstep.txt`, as btm wrote it.
    pub lockstep: Option<String>,
    pub log: Option<BtmLog>,
    /// This player only watched: it was no match of theirs.
    pub watched: bool,
}

/// A seat as the room screen shows it, with what this player may do to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatRow {
    pub seat: Seat,
    pub label: String,
    pub mine: bool,
    /// Side, colour and team can be changed.
    pub editable: bool,
    /// They could be, had this player not said it is ready.
    pub frozen: bool,
    pub can_add_computer: bool,
    pub can_remove_computer: bool,
    /// The AIs the host can have play it; none when there is nothing to choose.
    pub computers: Vec<ComputerChoice>,
    pub can_kick: bool,
}

/// A join request as the host's room screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestRow {
    pub pubkey: PublicKey,
    /// The key's profile name, else its short npub.
    pub label: String,
    /// The name the requester put in its `join`, which it chose itself.
    pub name: String,
    pub follows_me: bool,
    /// Times the host has declined this key in this room.
    pub declined: u8,
}

/// The lobby.
#[derive(Debug)]
pub struct Lobby {
    config_dir: PathBuf,
    me: PublicKey,
    npub: String,
    settings: Settings,
    page: Page,
    form: SettingsForm,
    version: VersionCheck,
    connection: Connection,
    relays: Vec<RelayState>,
    board: ListingBoard,
    now: u64,
    ticks: u64,
    follows: Vec<PublicKey>,
    followers: Vec<PublicKey>,
    profiles: HashMap<PublicKey, Profile>,
    users: users::Users,
    friend_input: String,
    host_form: Option<HostForm>,
    session: Session,
    token: u64,
    btm: BtmState,
    kill_requested: bool,
    /// The btm starting or running is a single-player one.
    playing_alone: bool,
    /// The guest whose `leave` made the host stop its btm, and the reason it gave.
    left: Option<(String, Option<String>)>,
    outcome: Option<Finished>,
    chat_input: String,
    notice: Option<String>,
    maps: MapList,
    mod_maps: ModMapList,
    game_search: GameSearch,
    /// The game the pointer was last over.
    pointed: Option<String>,
    rules_open: bool,
    colors: Option<PlayerColors>,
    map_picker: Option<MapPicker>,
    color_picker: Option<ColorPicker>,
    releases: ReleaseList,
    installed: Vec<Installed>,
    download: Option<Download>,
    /// The newest release is downloaded once GitHub has listed them.
    finding_newest: bool,
    local_path: String,
    join_prompt: Option<JoinPrompt>,
    mods: Mods,
    packs: Packs,
    updates: updates::Updates,
    btm_news: btm_news::BtmNews,
    marks: marks::Marks,
    /// The comments on the mods whose pages were opened.
    threads: HashMap<Subject, comments::Thread>,
    trail: Trail,
    dms: Dms,
    /// `None` until the window says: one that opens behind another may never do.
    focused: Option<bool>,
    /// When a notification was last shown, by what was done and by whom; `None` for any stranger.
    notified: HashMap<(Option<PublicKey>, News), u64>,
    /// Each friend's game last heard of. The board forgets one whose listings stop for a while.
    friends_games: HashMap<PublicKey, String>,
    bans: Bans,
    btm_settings: BtmSettingsState,
    /// Values changed on the settings page and not saved.
    btm_changes: BTreeMap<String, Option<btm_config::Value>>,
    /// Those being saved now.
    btm_saving: Vec<btm_config::Change>,
    /// The settings that keep btm from running mods' shaders; empty until the file is read.
    shaders_off: Vec<&'static str>,
    own: Own,
    backup: Option<Backup>,
    link: Option<Link>,
    /// A seat in a match this player was dropped from, or is in now.
    rejoin: Option<Offer>,
    /// The run's folder that has it on disk.
    rejoin_kept: Option<PathBuf>,
    /// Rooms that closed while no room of theirs was joined: what is kept for one is no use.
    /// The match this player asked to watch rather than join.
    watch_wanted: Option<String>,
    closed_rooms: Vec<(PublicKey, String)>,
}

impl Lobby {
    /// The lobby at start-up, with the effects to run first. `now` is the time in Unix seconds.
    pub fn new(
        config_dir: PathBuf,
        settings: Settings,
        me: PublicKey,
        now: u64,
    ) -> (Self, Vec<Effect>) {
        let complete = settings.is_complete();
        let mut lobby = Self {
            config_dir,
            me,
            npub: npub(&me),
            form: SettingsForm::from_settings(&settings),
            settings,
            page: if complete { Page::Games } else { Page::Setup },
            version: VersionCheck::NotChecked,
            connection: Connection::Offline,
            relays: Vec::new(),
            board: ListingBoard::new(),
            now,
            ticks: 0,
            follows: Vec::new(),
            followers: Vec::new(),
            profiles: HashMap::new(),
            users: users::Users::default(),
            friend_input: String::new(),
            host_form: None,
            session: Session::None,
            token: 0,
            btm: BtmState::Idle,
            kill_requested: false,
            playing_alone: false,
            left: None,
            outcome: None,
            chat_input: String::new(),
            notice: None,
            maps: MapList::None,
            mod_maps: ModMapList::default(),
            game_search: GameSearch::NotRun,
            pointed: None,
            rules_open: false,
            colors: None,
            map_picker: None,
            color_picker: None,
            releases: ReleaseList::NotFetched,
            installed: Vec::new(),
            download: None,
            finding_newest: false,
            local_path: String::new(),
            join_prompt: None,
            mods: Mods::default(),
            packs: Packs::default(),
            updates: updates::Updates::default(),
            btm_news: btm_news::BtmNews::default(),
            marks: marks::Marks::default(),
            threads: HashMap::new(),
            trail: Trail::default(),
            dms: Dms::default(),
            focused: None,
            notified: HashMap::new(),
            friends_games: HashMap::new(),
            bans: Bans::default(),
            btm_settings: BtmSettingsState::NoBtm,
            btm_changes: BTreeMap::new(),
            btm_saving: Vec::new(),
            shaders_off: Vec::new(),
            own: Own::default(),
            backup: None,
            link: None,
            rejoin: None,
            rejoin_kept: None,
            watch_wanted: None,
            closed_rooms: Vec::new(),
        };
        let mut fx = vec![
            Effect::ScanBuilds,
            Effect::Packs(PackEffect::Files(Vec::new())),
            Effect::Packs(PackEffect::ReadRecent),
            Effect::Dms(DmEffect::LoadRead),
            Effect::Rejoin(RejoinEffect::Load {
                config_dir: lobby.config_dir.clone(),
                now,
            }),
        ];
        if complete {
            fx.extend(lobby.connect());
        } else {
            fx.push(Effect::ReadBtmConfig);
        }
        fx.extend(lobby.load_maps());
        fx.push(Effect::Install(InstallEffect::Look));
        (lobby, fx)
    }

    pub fn page(&self) -> Page {
        self.page
    }

    pub fn me(&self) -> PublicKey {
        self.me
    }

    pub fn npub(&self) -> &str {
        &self.npub
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// Whether the window has the focus, once it has said so.
    pub fn focused(&self) -> Option<bool> {
        self.focused
    }

    pub fn form(&self) -> &SettingsForm {
        &self.form
    }

    pub fn game_search(&self) -> &GameSearch {
        &self.game_search
    }

    /// The game of `list` to show as selected: the one last pointed at, else the first.
    pub fn selected_game<'a>(&self, list: &'a [Listing]) -> Option<&'a str> {
        let pointed = |l: &&Listing| Some(&l.game) == self.pointed.as_ref();
        let l = list.iter().find(pointed).or(list.first())?;
        Some(&l.game)
    }

    /// Whether the room shows its rules and mods in place of its seats.
    pub fn is_rules_open(&self) -> bool {
        self.rules_open
    }

    pub fn version(&self) -> &VersionCheck {
        &self.version
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn relays(&self) -> &[RelayState] {
        &self.relays
    }

    /// Everyone this player follows.
    pub fn follows(&self) -> &[PublicKey] {
        &self.follows
    }

    /// Everyone who follows this player.
    pub fn followers(&self) -> &[PublicKey] {
        &self.followers
    }

    pub fn is_following(&self, pk: &PublicKey) -> bool {
        self.follows.contains(pk)
    }

    pub fn follows_me(&self, pk: &PublicKey) -> bool {
        self.followers.contains(pk)
    }

    /// Followed and following back.
    pub fn is_friend(&self, pk: &PublicKey) -> bool {
        self.is_following(pk) && self.follows_me(pk)
    }

    /// Keys followed both ways.
    pub fn friends(&self) -> Vec<PublicKey> {
        self.follows
            .iter()
            .filter(|pk| self.follows_me(pk))
            .copied()
            .collect()
    }

    /// Keys this player follows that don't follow back.
    pub fn following_only(&self) -> Vec<PublicKey> {
        self.follows
            .iter()
            .filter(|pk| !self.follows_me(pk))
            .copied()
            .collect()
    }

    /// Keys following this player that it doesn't follow back.
    pub fn followers_only(&self) -> Vec<PublicKey> {
        self.followers
            .iter()
            .filter(|pk| !self.is_following(pk))
            .copied()
            .collect()
    }

    pub fn friend_input(&self) -> &str {
        &self.friend_input
    }

    pub fn host_form(&self) -> Option<&HostForm> {
        self.host_form.as_ref()
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn btm(&self) -> BtmState {
        self.btm
    }

    pub fn outcome(&self) -> Option<&Finished> {
        self.outcome.as_ref()
    }

    /// The time of the last tick, in Unix seconds.
    pub fn now(&self) -> u64 {
        self.now
    }

    pub fn chat_input(&self) -> &str {
        &self.chat_input
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn maps(&self) -> &MapList {
        &self.maps
    }

    /// The player colours: the game's own once they are read.
    pub fn player_colors(&self) -> &PlayerColors {
        self.colors.as_ref().unwrap_or(&colors::FALLBACK)
    }

    /// The maps the game can be played on: those of the game directory, as the mods of the room
    /// or the host form leave them. Empty until they are read.
    pub fn map_list(&self) -> &[MapInfo] {
        if let Some(Ok(list)) = &self.mod_maps.result {
            return list;
        }
        match &self.maps {
            MapList::Ready(_, list) => list,
            _ => &[],
        }
    }

    /// Whether the maps of the mods are being read.
    pub fn is_reading_mod_maps(&self) -> bool {
        self.mod_maps.of.is_some() && self.mod_maps.result.is_none()
    }

    /// Why the maps of the mods could not be read.
    pub fn mod_maps_error(&self) -> Option<&str> {
        match &self.mod_maps.result {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    /// Why no match can start on the map `name`, as far as this player's files say.
    pub fn map_problem(&self, name: &str) -> Option<String> {
        // the game's own list says nothing of what the mods hide
        if self.is_reading_mod_maps() {
            return Some("Reading the maps of the mods…".into());
        }
        if self.mods_leave_no_maps() {
            return Some(NO_MAPS_LEFT.into());
        }
        // without a list the host types the map, and btm says whether it has it
        if self.map_list().is_empty()
            || self.mod_maps_error().is_some()
            || self.map_info(name).is_some()
        {
            return None;
        }
        Some(format!(
            "{name} is in neither your game nor the mods. Choose another map."
        ))
    }

    /// Whether the mods hide every map there is.
    pub fn mods_leave_no_maps(&self) -> bool {
        matches!(&self.mod_maps.result, Some(Ok(list)) if list.is_empty())
    }

    /// The map of that name in this player's game data and mods.
    pub fn map_info(&self, name: &str) -> Option<&MapInfo> {
        maps::find(self.map_list(), name)
    }

    /// The map picker, while it is open and there is a map to set.
    pub fn map_picker(&self) -> Option<&MapPicker> {
        let open = match &self.session {
            Session::Host(h) => h.room.is_some() && h.phase == HostPhase::Open,
            Session::None => self.host_form.is_some() && self.page == Page::Games,
            Session::Guest(_) => self.can_suggest(),
        };
        self.map_picker.as_ref().filter(|_| open)
    }

    /// Whether seats can have a colour of the player's own.
    pub fn takes_own_colors(&self) -> bool {
        match &self.session {
            Session::Host(h) => h.room.as_ref().is_some_and(Room::takes_own_colors),
            Session::Guest(g) => g.view.takes_own_colors(),
            Session::None => false,
        }
    }

    /// The colour picker, while it is open and its seat can take what it picks.
    pub fn color_picker(&self) -> Option<&ColorPicker> {
        let p = self.color_picker.as_ref()?;
        let editable = |r: &SeatRow| r.seat.slot == p.slot && r.editable;
        (self.takes_own_colors() && self.seat_rows().iter().any(editable)).then_some(p)
    }

    pub fn releases(&self) -> &ReleaseList {
        &self.releases
    }

    /// The releases kept on disk, newest first.
    pub fn installed(&self) -> &[Installed] {
        &self.installed
    }

    pub fn download(&self) -> Option<&Download> {
        self.download.as_ref()
    }

    /// Whether GitHub is being asked which release is the newest, to download it.
    pub fn is_finding_newest(&self) -> bool {
        self.finding_newest
    }

    pub fn local_path(&self) -> &str {
        &self.local_path
    }

    pub fn btm_settings(&self) -> &BtmSettingsState {
        &self.btm_settings
    }

    /// The value the settings page shows for one of btm's settings: the unsaved one, else the
    /// file's, else the default.
    pub fn btm_value(&self, s: &btm_config::Setting) -> btm_config::Value {
        let of_file = match &self.btm_settings {
            BtmSettingsState::Ready(b) => b.values.get(&s.key),
            _ => None,
        };
        match self.btm_changes.get(&s.key) {
            Some(change) => change.as_ref(),
            None => of_file,
        }
        .cloned()
        .unwrap_or_else(|| s.kind.default_value())
    }

    /// Whether one of btm's settings has a value of its own, saved or not, that a reset would drop.
    pub fn can_reset_btm(&self, key: &str) -> bool {
        match self.btm_changes.get(key) {
            Some(change) => change.is_some(),
            None => self.is_in_btm_file(key),
        }
    }

    fn is_in_btm_file(&self, key: &str) -> bool {
        matches!(&self.btm_settings, BtmSettingsState::Ready(b) if b.in_file.contains(key))
    }

    pub fn has_btm_changes(&self) -> bool {
        !self.btm_changes.is_empty()
    }

    pub fn join_prompt(&self) -> Option<&JoinPrompt> {
        self.join_prompt.as_ref()
    }

    fn installed_program(&self, id: &str) -> Option<PathBuf> {
        self.installed
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.program.clone())
    }

    /// The version label of the local build in the path field, once checked.
    pub fn local_label(&self) -> Option<String> {
        match &self.version {
            VersionCheck::Ok(p, v) if Some(p) == local_path(&self.local_path).as_ref() => {
                Some(v.label())
            }
            _ => None,
        }
    }

    /// The releases the host form offers, newest published first: those kept, and those GitHub
    /// lists for this computer (prereleases only with "Show prereleases").
    pub fn release_options(&self) -> Vec<ReleaseOption> {
        let listed: &[Release] = match &self.releases {
            ReleaseList::Ready(list) => list,
            _ => &[],
        };
        self.options_among(listed)
    }

    /// The same when GitHub lists `listed`.
    fn options_among(&self, listed: &[Release]) -> Vec<ReleaseOption> {
        let mut out: Vec<ReleaseOption> = self
            .installed
            .iter()
            .map(|i| ReleaseOption {
                id: i.id.clone(),
                prerelease: crate::builds::is_prerelease_id(&i.id),
                installed: true,
                published: i.published.clone().or_else(|| {
                    listed
                        .iter()
                        .find(|r| r.id == i.id)
                        .map(|r| r.published.clone())
                }),
            })
            .collect();
        for r in listed {
            let offered = r.asset.is_some() && (!r.prerelease || self.settings.show_prereleases);
            if offered && !out.iter().any(|o| o.id == r.id) {
                out.push(ReleaseOption {
                    id: r.id.clone(),
                    prerelease: r.prerelease,
                    installed: false,
                    published: Some(r.published.clone()),
                });
            }
        }
        crate::builds::sort_by_date(&mut out, |o| (o.published.as_deref(), o.id.as_str()));
        out
    }

    /// The release the lobby picks by itself: the newest offered. A prerelease that joining a game
    /// brought is offered too, but is picked only with "Show prereleases".
    fn newest_release(&self) -> Option<ReleaseOption> {
        self.release_options()
            .into_iter()
            .find(|o| !o.prerelease || self.settings.show_prereleases)
    }

    /// The build a listing names, and whether this player has it: `None` when the listing's
    /// `btm` can't be read.
    pub fn listing_build(&self, listing: &Listing) -> Option<(Build, bool)> {
        let build = Build::parse(&listing.content.btm)?;
        let have = match &build {
            Build::Release(id) => self.installed_program(id).is_some(),
            Build::Local(_) => false,
        };
        Some((build, have))
    }

    /// Live games: friends' first, then those of keys this player follows, then the rest,
    /// without those of blocked players.
    pub fn games(&self) -> Vec<Listing> {
        let mut games = self.board.games(self.now, |pk| match self.trust(pk) {
            Some(Trust::Friend) => 0,
            Some(Trust::Following) => 1,
            None => 2,
        });
        games.retain(|l| !self.is_blocked(&l.host));
        games
    }

    /// Whether this player can join `listing` now.
    pub fn can_join(&self, listing: &Listing) -> bool {
        listing.host != self.me
            && listing.open_seats() > 0
            && listing.content.state == lobby_core::protocol::ListingState::Open
            && matches!(self.session, Session::None)
            && !self.is_downloading_for_a_game()
            && Build::parse(&listing.content.btm).is_some()
            && listing.content.mods.is_some()
            && matches!(self.connection, Connection::Online(_))
    }

    /// Whether this player can host now.
    pub fn can_host(&self) -> bool {
        matches!(self.session, Session::None)
            && !self.is_downloading_for_a_game()
            && matches!(self.connection, Connection::Online(_))
    }

    /// Whether this player can start btm to play alone now; that needs no relay.
    pub fn can_play_single(&self) -> bool {
        matches!(self.session, Session::None)
            && !self.is_downloading_for_a_game()
            && self.btm == BtmState::Idle
    }

    pub fn is_playing_alone(&self) -> bool {
        self.playing_alone
    }

    fn is_downloading_for_a_game(&self) -> bool {
        self.download
            .as_ref()
            .is_some_and(|d| d.then != AfterDownload::Keep)
    }

    /// A name for a key: its seat in the room, its profile, or a short npub.
    pub fn name_of(&self, pk: &PublicKey) -> String {
        if *pk == self.me {
            return self.settings.name.clone();
        }
        let seat_name = self
            .seats()
            .iter()
            .find(|s| s.pubkey.as_ref() == Some(pk))
            .and_then(|s| s.name.clone());
        seat_name
            .or_else(|| self.profiles.get(pk).and_then(|p| p.name.clone()))
            .unwrap_or_else(|| short_npub(pk))
    }

    /// How this player knows `pk`, if at all.
    pub fn trust(&self, pk: &PublicKey) -> Option<Trust> {
        if self.is_friend(pk) {
            Some(Trust::Friend)
        } else if self.is_following(pk) {
            Some(Trust::Following)
        } else {
            None
        }
    }

    /// Who hosts `listing`: the host key's profile name, else its short npub. The listing's
    /// own seat names are the host's to choose, so they never stand in for the key.
    pub fn host_label(&self, listing: &Listing) -> String {
        self.profile_name(&listing.host)
            .map_or_else(|| short_npub(&listing.host), str::to_string)
    }

    /// A key's profile name, if it has one.
    pub fn profile_name(&self, pk: &PublicKey) -> Option<&str> {
        self.profiles.get(pk).and_then(|p| p.name.as_deref())
    }

    /// The room's seats (hosting or joined).
    pub fn seats(&self) -> &[Seat] {
        match &self.session {
            Session::Host(h) => h.room.as_ref().map(|r| r.seats()).unwrap_or(&[]),
            Session::Guest(g) => g.view.seats(),
            Session::None => &[],
        }
    }

    /// How many seats the map being picked is for: the room's, else the host form's.
    pub fn picker_seats(&self) -> usize {
        match (&self.session, &self.host_form) {
            (Session::None, Some(form)) => form.seats,
            _ => self.seats().len(),
        }
    }

    pub fn room_map(&self) -> &str {
        match &self.session {
            Session::Host(h) => h.room.as_ref().map(|r| r.map()).unwrap_or(&h.form.map),
            Session::Guest(g) => g.view.map(),
            Session::None => "",
        }
    }

    pub fn room_commander_death(&self) -> bool {
        match &self.session {
            Session::Host(h) => h
                .room
                .as_ref()
                .map(|r| r.commander_death())
                .unwrap_or(h.form.commander_death),
            Session::Guest(g) => g.view.commander_death(),
            Session::None => false,
        }
    }

    pub fn room_options(&self) -> MatchOptions {
        match &self.session {
            Session::Host(h) => h.room.as_ref().map(Room::options).unwrap_or_default(),
            Session::Guest(g) => g.view.options(),
            Session::None => MatchOptions::default(),
        }
    }

    /// Whether this player chooses the match options.
    pub fn can_set_options(&self) -> bool {
        matches!(&self.session, Session::Host(h)
            if h.phase == HostPhase::Open && h.takes_options == Some(true))
    }

    fn set_match_options(&mut self, options: MatchOptions) -> Vec<Effect> {
        if !self.can_set_options() {
            return Vec::new();
        }
        self.with_room(|r| r.set_options(options))
    }

    pub fn room_title(&self) -> &str {
        match &self.session {
            Session::Host(h) => h.room.as_ref().map(|r| r.title()).unwrap_or(&h.form.title),
            Session::Guest(g) => &g.listing.content.title,
            Session::None => "",
        }
    }

    pub fn is_host(&self) -> bool {
        matches!(self.session, Session::Host(_))
    }

    /// The room's chat log, oldest first, without what blocked players said.
    pub fn chat(&self) -> Vec<ChatLine> {
        let mut lines: Vec<ChatLine> = match &self.session {
            Session::Host(h) => h
                .room
                .as_ref()
                .map(|r| r.chat().cloned().collect())
                .unwrap_or_default(),
            Session::Guest(g) => g.view.chat().cloned().collect(),
            Session::None => Vec::new(),
        };
        lines.retain(|l| !self.is_blocked(&l.from));
        lines
    }

    /// What the room screen says about the room's state, when anything.
    pub fn room_status(&self) -> Option<String> {
        match &self.session {
            Session::Host(h) if h.phase == HostPhase::Preparing => {
                Some("Setting up the network…".into())
            }
            Session::Guest(g) if g.view.is_watching() => Some(match g.phase {
                GuestPhase::Discovering => "Setting up the network…".into(),
                GuestPhase::Joining { .. } => "Asking the host to let you watch…".into(),
                GuestPhase::Seated if g.watch_addr.is_some() => "Waiting for the host…".into(),
                _ => "Getting ready to watch…".into(),
            }),
            Session::Guest(g) => match g.phase {
                GuestPhase::Discovering => Some("Setting up the network…".into()),
                GuestPhase::Joining { .. } => Some("Asking the host for a seat…".into()),
                GuestPhase::Waiting { .. } => Some("Waiting for the host to accept you…".into()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Warnings about btm version labels that differ.
    pub fn btm_warnings(&self) -> Vec<String> {
        match &self.session {
            Session::Host(h) => h
                .room
                .as_ref()
                .map(|r| {
                    r.btm_mismatches()
                        .iter()
                        .map(|pk| {
                            let theirs = r.guest(pk).map_or("", |g| g.btm.as_str());
                            format!(
                                "{} has btm {theirs}, not {}: the match may not start.",
                                self.name_of(pk),
                                r.btm()
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
            Session::Guest(g) => {
                let mine = g.build.build.wire();
                if mine == g.listing.content.btm {
                    Vec::new()
                } else {
                    vec![format!(
                        "The host has btm {}, not {mine}: the match may not start.",
                        g.listing.content.btm
                    )]
                }
            }
            Session::None => Vec::new(),
        }
    }

    /// Whether the host can start, or why not.
    pub fn check_start(&self) -> Result<(), String> {
        match &self.session {
            Session::Host(h) => match (&h.room, h.phase) {
                (Some(_), HostPhase::Open) if self.room_mods_problem().is_some() => {
                    Err(self.room_mods_problem().unwrap_or_default())
                }
                (Some(_), HostPhase::Open) if self.match_text_problem().is_some() => {
                    Err(self.match_text_problem().unwrap_or_default())
                }
                (Some(r), HostPhase::Open) if self.map_problem(r.map()).is_some() => {
                    Err(self.map_problem(r.map()).unwrap_or_default())
                }
                (Some(r), HostPhase::Open) => r.check_start().map_err(|e| match e {
                    RoomError::NoAddress => {
                        let names: Vec<String> = r
                            .guests_without_addr()
                            .iter()
                            .map(|pk| self.name_of(pk))
                            .collect();
                        format!("Waiting for the network address of {}.", names.join(", "))
                    }
                    RoomError::ModsNotReady => {
                        let names: Vec<String> = r
                            .guests_without_mods()
                            .iter()
                            .map(|pk| self.name_of(pk))
                            .collect();
                        format!("Waiting for the mods of {}.", names.join(", "))
                    }
                    RoomError::NotReady => {
                        let names: Vec<String> = r
                            .guests_not_ready()
                            .iter()
                            .map(|pk| self.name_of(pk))
                            .collect();
                        format!("Waiting for {} to be ready.", names.join(", "))
                    }
                    e => e.to_string(),
                }),
                _ => Err("The room isn't open.".into()),
            },
            _ => Err("Only the host starts.".into()),
        }
    }

    /// What a seated guest and its host wait for, in the guest's words.
    pub fn guest_waits(&self) -> Option<String> {
        let Session::Guest(g) = &self.session else {
            return None;
        };
        if g.phase != GuestPhase::Seated {
            return None;
        }
        let view = &g.view;
        if view.is_starting() {
            return Some("The match is starting…".into());
        }
        if !view.is_ready_asked() {
            return Some("Waiting for the host to start.".into());
        }
        if view.is_ready() {
            let names: Vec<String> = view
                .seats()
                .iter()
                .filter(|s| s.is_ready() == Some(false) && s.pubkey != Some(self.me))
                .map(|s| s.name.clone().unwrap_or_else(|| "Player".into()))
                .collect();
            return Some(if names.is_empty() {
                "You're ready. Waiting for the host to start.".into()
            } else {
                format!("You're ready. Waiting for {}.", names.join(", "))
            });
        }
        Some(
            if !view.is_mods_ready() {
                "You can ready up once you have the room's mods."
            } else if view.is_ready_undone() {
                "The match has changed, so ready up again."
            } else {
                "Ready up when you want to play."
            }
            .into(),
        )
    }

    /// The hosted room's join requests, oldest first.
    pub fn request_rows(&self) -> Vec<RequestRow> {
        let Session::Host(h) = &self.session else {
            return Vec::new();
        };
        let Some(room) = &h.room else {
            return Vec::new();
        };
        room.requests()
            .map(|r| RequestRow {
                pubkey: r.pubkey,
                label: self
                    .profile_name(&r.pubkey)
                    .map_or_else(|| short_npub(&r.pubkey), str::to_string),
                name: r.name.clone(),
                follows_me: self.follows_me(&r.pubkey),
                declined: r.declined,
            })
            .collect()
    }

    /// The oldest join request and how many more there are, while the host is on a page that
    /// doesn't list them.
    pub fn join_popup(&self) -> Option<(RequestRow, usize)> {
        let Session::Host(h) = &self.session else {
            return None;
        };
        let listed = self.page_below() == Page::Room
            && self.profile().is_none()
            && !self.is_rules_open()
            && self.map_picker().is_none()
            && self.color_picker().is_none()
            && self.ban_picker().is_none()
            && self.mod_prompt().is_none();
        if h.phase != HostPhase::Open || listed {
            return None;
        }
        let mut rows = self.request_rows().into_iter();
        Some((rows.next()?, rows.len()))
    }

    /// The join rule of the hosted room, or of the host form.
    pub fn join_rule(&self) -> Option<JoinRule> {
        match &self.session {
            Session::Host(h) => Some(h.join_rule),
            _ => self.host_form.as_ref().map(|f| f.join_rule),
        }
    }

    /// The keys `rule` lets in without asking, from the follow lists as they are now.
    fn admit(&self, rule: JoinRule) -> Admit {
        match rule {
            JoinRule::Everyone => Admit::Everyone,
            JoinRule::Friends => Admit::Keys(self.friends().into_iter().collect()),
            JoinRule::Following => Admit::Keys(self.follows.iter().copied().collect()),
            JoinRule::Nobody => Admit::Keys(HashSet::new()),
        }
    }

    /// The seats with what this player may do to each.
    pub fn seat_rows(&self) -> Vec<SeatRow> {
        let host = match &self.session {
            Session::Host(h) => h.phase == HostPhase::Open && h.room.is_some(),
            _ => false,
        };
        let (guest_seated, ready) = match &self.session {
            Session::Guest(g) => (g.view.status() == GuestStatus::Seated, g.view.is_ready()),
            _ => (false, false),
        };
        let computers = self.computer_choices();
        self.seats()
            .iter()
            .map(|s| {
                let mine = s.kind == SeatKind::Human && s.pubkey == Some(self.me);
                let label = match s.kind {
                    SeatKind::Open => "Open".to_string(),
                    SeatKind::Ai => self.computer_label(s.computer.as_ref()),
                    SeatKind::Human => s.name.clone().unwrap_or_else(|| "Player".into()),
                };
                let mut seat = s.clone();
                if mine && let Session::Guest(g) = &self.session {
                    // what this player just clicked, before the host's answer is back
                    seat.ready = seat.ready.map(|r| SeatReady {
                        on: g.view.is_ready(),
                        ..r
                    });
                }
                SeatRow {
                    seat,
                    label,
                    mine,
                    editable: if host {
                        mine || s.kind != SeatKind::Human
                    } else {
                        mine && guest_seated && !ready
                    },
                    frozen: mine && guest_seated && ready,
                    can_add_computer: host && s.kind == SeatKind::Open,
                    can_remove_computer: host && s.kind == SeatKind::Ai,
                    computers: if s.kind == SeatKind::Ai {
                        computers.clone()
                    } else {
                        Vec::new()
                    },
                    can_kick: host && s.kind == SeatKind::Human && !mine,
                }
            })
            .collect()
    }

    /// Who keeps the seat `slot` from taking `color`: another taken seat that is seen in it.
    pub fn color_holder(&self, slot: u8, color: u8) -> Option<String> {
        self.seat_rows()
            .into_iter()
            .find(|r| {
                let s = &r.seat;
                s.slot != slot && s.kind != SeatKind::Open && s.color == color && s.rgb.is_none()
            })
            .map(|r| r.label)
    }

    /// The colour a seat is shown in.
    fn shown_color(&self, seat: &Seat) -> Rgb {
        let of_game = self.player_colors().get(usize::from(seat.color));
        seat.rgb
            .unwrap_or(Rgb(of_game.copied().unwrap_or_default()))
    }

    /// Whose colour is hard to tell from `rgb` on the seat `slot`: the nearest one's.
    pub fn close_color(&self, slot: u8, rgb: Rgb) -> Option<String> {
        self.seat_rows()
            .into_iter()
            .filter(|r| r.seat.slot != slot && r.seat.kind != SeatKind::Open)
            .map(|r| (self.shown_color(&r.seat), r.label))
            .filter(|(c, _)| colors::too_close(*c, rgb))
            .min_by(|(a, _), (b, _)| {
                colors::difference(*a, rgb).total_cmp(&colors::difference(*b, rgb))
            })
            .map(|(_, label)| label)
    }

    /// The players whose colours are hard to tell apart, a warning for each two.
    pub fn color_warnings(&self) -> Vec<ColorWarning> {
        let mut rows = self.seat_rows();
        rows.retain(|r| r.seat.kind != SeatKind::Open);
        let can_fix = self.can_fix_colors();
        let mut warnings = Vec::new();
        for (i, a) in rows.iter().enumerate() {
            for b in &rows[i + 1..] {
                if colors::too_close(self.shown_color(&a.seat), self.shown_color(&b.seat)) {
                    let slots = (a.seat.slot, b.seat.slot);
                    warnings.push(ColorWarning {
                        says: format!(
                            "{} and {} (seats {} and {}) have colours that are hard to tell apart.",
                            a.label,
                            b.label,
                            slots.0 + 1,
                            slots.1 + 1
                        ),
                        slots,
                        can_fix,
                    });
                }
            }
        }
        warnings
    }

    /// Whether this player has "Fix colours", which moves anyone's: only the host.
    fn can_fix_colors(&self) -> bool {
        let hosting = matches!(&self.session, Session::Host(h) if h.phase == HostPhase::Open);
        self.takes_own_colors() && hosting
    }

    fn fix_colors(&mut self, slots: (u8, u8)) -> Vec<Effect> {
        if !self.can_fix_colors() {
            return Vec::new();
        }
        let mut rows = self.seat_rows();
        rows.retain(|r| r.seat.kind != SeatKind::Open);
        let movable: Vec<usize> = (0..rows.len())
            .filter(|&i| {
                let slot = rows[i].seat.slot;
                slot == slots.0 || slot == slots.1
            })
            .collect();
        let was: Vec<Rgb> = rows.iter().map(|r| self.shown_color(&r.seat)).collect();
        let mut now = was.clone();
        colors::move_apart(&mut now, &movable);
        let changes: Vec<(u8, SeatChange)> = movable
            .into_iter()
            .filter(|&i| now[i] != was[i])
            .map(|i| (rows[i].seat.slot, self.color_change(now[i])))
            .collect();
        self.with_room(|r| r.change_seats(&changes))
    }

    /// The change that shows a seat in `rgb`. One of the game's goes by its number, which the
    /// room gives to one seat only.
    fn color_change(&self, rgb: Rgb) -> SeatChange {
        let of_game = self.game_color(rgb);
        SeatChange {
            color: of_game,
            rgb: of_game.is_none().then_some(rgb),
            ..SeatChange::default()
        }
    }

    /// The number of the game's own colour that is exactly `rgb`.
    fn game_color(&self, rgb: Rgb) -> Option<u8> {
        let at = self.player_colors().iter().position(|c| *c == rgb.0)?;
        u8::try_from(at).ok()
    }

    /// Like `color_holder`, for a colour from the picker.
    pub fn rgb_holder(&self, slot: u8, rgb: Rgb) -> Option<String> {
        if let Some(color) = self.game_color(rgb) {
            return self.color_holder(slot, color);
        }
        self.seat_rows()
            .into_iter()
            .find(|r| {
                r.seat.slot != slot && r.seat.kind != SeatKind::Open && r.seat.rgb == Some(rgb)
            })
            .map(|r| r.label)
    }

    /// The streams to listen to now.
    pub fn subscriptions(&self) -> Vec<Sub> {
        let mut subs = vec![Sub::Tick];
        if let Connection::Online(generation) = self.connection {
            subs.push(Sub::Listings(generation));
            subs.push(Sub::Messages(generation));
            subs.push(Sub::Dms(generation));
        }
        if let Some(token) = self.download.as_ref().and_then(|d| d.token) {
            subs.push(Sub::Download(token));
        }
        subs.extend(self.mod_subscriptions());
        subs.extend(self.update_subscription());
        subs
    }

    /// Takes in one message; returns the effects to run.
    pub fn update(&mut self, msg: Msg) -> Vec<Effect> {
        let page = self.page;
        let mut fx = self.handle(msg);
        // a match can start while the window about a link is open
        if self.page != page {
            self.link = None;
        }
        // else it would open again by itself once its seat can be changed again
        if self.color_picker().is_none() {
            self.color_picker = None;
        }
        self.drop_form_of_past_game();
        fx.extend(self.keep_game_page());
        fx.extend(self.load_mod_maps());
        fx
    }

    /// Reads the maps again when the mods that change them, or the game directory, are others.
    fn load_mod_maps(&mut self) -> Option<Effect> {
        let mods: Vec<&InstalledMod> = self
            .room_mods()
            .unwrap_or_default()
            .iter()
            .filter(|m| m.bans.is_empty())
            .filter_map(|m| self.installed_mod(&m.digest))
            .filter(|m| maps::changes_maps(&m.manifest))
            .collect();
        let digests = mods.iter().map(|m| m.digest).collect();
        let dir = self.settings.game_dir.clone().filter(|_| !mods.is_empty());
        let of = dir.map(|d| (d, digests));
        if self.mod_maps.of == of {
            return None;
        }
        let mods = mods.into_iter().cloned().collect();
        self.mod_maps = ModMapList { of, result: None };
        let (dir, _) = self.mod_maps.of.clone()?;
        Some(Effect::LoadModMaps { dir, mods })
    }

    fn handle(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::FormName(v) => self.form.name = v,
            Msg::FormGameDir(v) => self.form.game_dir = v,
            Msg::FindGameDir => return self.find_game_dir(),
            Msg::FormRelays(v) => self.form.relays = v,
            Msg::FinishSetup => return self.finish_setup(),
            Msg::SaveSettings => return self.save_settings(),
            Msg::BtmSetting(key, value) => {
                self.btm_changes.insert(key, Some(value));
            }
            Msg::ResetBtmSetting(key) => {
                // a save under way may be putting the key in the file
                let saving = self.btm_saving.iter().any(|(k, _)| *k == key);
                if saving || self.is_in_btm_file(&key) {
                    self.btm_changes.insert(key, None);
                } else {
                    self.btm_changes.remove(&key);
                }
            }
            Msg::SaveBtmSettings => return self.save_btm_settings(),
            Msg::TurnOnShaders => return self.turn_on_shaders(),
            Msg::Mods(m) => return self.update_mods(m),
            Msg::Packs(m) => return self.update_packs(m),
            Msg::Profile(m) => return self.update_profile(m),
            Msg::Dms(m) => return self.update_dms(m),
            Msg::Bans(m) => return self.update_bans(m),
            Msg::Suggestions(m) => return self.update_suggestions(m),
            Msg::Backup(m) => return self.update_backup(m),
            Msg::Install(m) => return self.update_install(m),
            Msg::CountDownloads(on) => {
                self.settings.count_downloads = on;
                return vec![Effect::SaveSettings(self.settings.clone())];
            }
            Msg::Notifications(on) => {
                self.settings.notifications = on;
                return vec![Effect::SaveSettings(self.settings.clone())];
            }
            Msg::NotifyOf(news, on) => {
                let muted = &mut self.settings.muted_notifications;
                if on {
                    muted.remove(&news);
                } else {
                    muted.insert(news);
                }
                return vec![Effect::SaveSettings(self.settings.clone())];
            }
            Msg::World(name) => {
                self.settings.world = name;
                return vec![Effect::SaveSettings(self.settings.clone())];
            }
            Msg::PointGame(game) => self.pointed = Some(game),
            Msg::RoomRules(open) => self.rules_open = open,
            Msg::ShowPrereleases(on) => {
                self.settings.show_prereleases = on;
                let hidden = match self.host_form.as_ref().and_then(|f| f.btm.as_ref()) {
                    Some(BtmChoice::Release(id)) if !self.host_downloading() => {
                        !on && crate::builds::is_prerelease_id(id)
                            && self.installed_program(id).is_none()
                    }
                    _ => false,
                };
                if hidden {
                    self.edit_host_form(|f| f.btm = None);
                }
                self.choose_default_btm();
                let mut fx = vec![Effect::SaveSettings(self.settings.clone())];
                fx.extend(self.ask_release_mods());
                return fx;
            }
            Msg::RemoveBuild(id) => return self.remove_build(id),
            Msg::RefreshReleases => return self.fetch_releases(),
            Msg::DownloadNewest => {
                if self.download.is_some() {
                    return self.fail("Another btm is downloading.");
                }
                self.finding_newest = true;
                return self.fetch_releases();
            }
            Msg::DownloadBtm(id) => {
                if self.download.is_some() {
                    return self.fail("Another btm is downloading.");
                }
                // an older list may have it without its archive for this computer
                if matches!(self.releases, ReleaseList::Ready(_)) {
                    self.releases = ReleaseList::NotFetched;
                }
                return self.begin_download(id, AfterDownload::Keep);
            }
            Msg::LookForBtm(on) => {
                self.settings.check_btm = on;
                return vec![Effect::SaveSettings(self.settings.clone())];
            }
            Msg::LocalPath(v) => {
                self.local_path = v;
                self.keep_local_btm();
            }
            Msg::CheckBtm => {
                self.keep_local_btm();
                return match local_path(&self.local_path) {
                    Some(p) => vec![self.check_btm(p)],
                    None => self.fail("Enter the path of btm-playtest."),
                };
            }
            Msg::CancelDownload => self.download = None,
            Msg::Tab(tab) => return self.open_tab(tab),
            Msg::CopyNpub => return vec![Effect::Copy(self.npub.clone())],
            Msg::Link(m) => return self.update_link(m),
            Msg::CopyLogPath => {
                let log = self.outcome.as_ref().and_then(|f| f.log.as_ref());
                return log
                    .map(|l| Effect::Copy(l.path.display().to_string()))
                    .into_iter()
                    .collect();
            }
            Msg::DismissNotice => self.notice = None,

            Msg::OpenHostForm => return self.open_host_form(false),
            Msg::OpenSinglePlayer => return self.open_host_form(true),
            Msg::CloseHostForm => {
                self.host_form = None;
                self.close_loader();
                self.forget_form_mods();
                self.map_picker = None;
                self.bans.picker = None;
                if self
                    .download
                    .as_ref()
                    .is_some_and(|d| d.then == AfterDownload::Host)
                {
                    self.download = None;
                }
            }
            Msg::HostBtm(choice) => {
                if self.host_downloading() {
                    return Vec::new();
                }
                let local = choice == BtmChoice::Local;
                self.edit_host_form(|f| {
                    f.btm = Some(choice);
                    f.btm_picked = true;
                });
                if local {
                    return self.fill_local_path();
                }
                return self.ask_release_mods().into_iter().collect();
            }
            Msg::HostTitle(v) => self.edit_host_form(|f| f.title = v),
            Msg::HostMap(v) => self.edit_host_form(|f| f.map = v),
            Msg::HostSeats(n) => {
                self.edit_host_form(|f| f.seats = n.clamp(MIN_SEATS, MAX_SEATS));
            }
            Msg::HostCommanderDeath(on) => self.edit_host_form(|f| f.commander_death = on),
            Msg::HostJoinRule(rule) => self.edit_host_form(|f| f.join_rule = rule),
            Msg::CreateRoom => return self.create_room(),
            Msg::PlaySingle => return self.play_single(),
            Msg::Join { game, host } => {
                self.watch_wanted = None;
                return self.join(&game, host);
            }
            Msg::Watch { game, host } => return self.watch(&game, host),
            Msg::WatchOn(on) => return self.edit_watch(|h| h.watch_on = on),
            Msg::WatchWho(who) => return self.edit_watch(|h| h.watch_who = who),
            Msg::WatchDelay(secs) => return self.edit_watch(|h| h.watch_delay = secs),
            Msg::JoinLocal => return self.join_local(),
            Msg::CloseJoinPrompt => {
                self.join_prompt = None;
            }

            Msg::ChatInput(v) => self.chat_input = v,
            Msg::SendChat => return self.send_chat(),
            Msg::SeatSide(slot, side) => {
                return self.change_seat(
                    slot,
                    SeatChange {
                        side: Some(side),
                        ..SeatChange::default()
                    },
                );
            }
            Msg::SeatColor(slot, color) => {
                return self.change_seat(
                    slot,
                    SeatChange {
                        color: Some(color),
                        ..SeatChange::default()
                    },
                );
            }
            Msg::OpenColorPicker(slot) => {
                let Some(seat) = self.seats().iter().find(|s| s.slot == slot) else {
                    return Vec::new();
                };
                self.color_picker = Some(ColorPicker::new(slot, self.shown_color(seat)));
            }
            Msg::CloseColorPicker => self.color_picker = None,
            Msg::PickColor(hsl) => {
                if let Some(p) = &mut self.color_picker {
                    p.slide(hsl);
                }
            }
            Msg::ColorHex(v) => {
                if let Some(p) = &mut self.color_picker {
                    p.type_hex(v);
                }
            }
            Msg::UseColor(color) => return self.use_color(color),
            Msg::FixColors(a, b) => return self.fix_colors((a, b)),
            Msg::SeatTeam(slot, team) => {
                return self.change_seat(
                    slot,
                    SeatChange {
                        team: Some(team),
                        ..SeatChange::default()
                    },
                );
            }
            Msg::AddComputer(slot) => return self.with_room(|r| r.add_ai(slot)),
            Msg::RemoveComputer(slot) => return self.with_room(|r| r.remove_ai(slot)),
            Msg::SeatComputer(slot, computer) => return self.set_computer(slot, computer),
            Msg::Kick(pk) => return self.kick(pk),
            Msg::JoinRule(rule) => {
                if let Session::Host(h) = &mut self.session {
                    h.join_rule = rule;
                }
                return self.refresh_admit();
            }
            Msg::AcceptRequest(pk) => return self.with_room(|r| r.accept_request(&pk)),
            Msg::DeclineRequest(pk) => return self.with_room(|r| r.decline_request(&pk)),
            Msg::AddSeat => {
                let n = self.seats().len() + 1;
                return self.with_room(|r| r.set_seat_count(n));
            }
            Msg::RemoveSeat => {
                let n = self.seats().len().saturating_sub(1);
                return self.with_room(|r| r.set_seat_count(n));
            }
            Msg::MapDraft(v) => {
                if let Session::Host(h) = &mut self.session {
                    h.map_draft = v;
                }
            }
            Msg::ApplyMap => {
                let map = match &self.session {
                    Session::Host(h) => h.map_draft.trim().to_string(),
                    _ => return Vec::new(),
                };
                if map.is_empty() {
                    return self.fail("Enter a map name.");
                }
                return self.with_room(|r| r.set_map(&map));
            }
            Msg::OpenMapPicker => {
                let current = match &self.session {
                    Session::Host(h) => h.room.as_ref().map(|r| r.map().to_string()),
                    Session::Guest(_) if !self.can_suggest() => return Vec::new(),
                    Session::Guest(g) => Some(g.view.map().to_string()),
                    Session::None => self.host_form.as_ref().map(|f| f.map.clone()),
                };
                self.map_picker = Some(MapPicker {
                    filter: String::new(),
                    picked: current
                        .and_then(|m| self.map_info(&m))
                        .map(|m| m.name.clone()),
                });
            }
            Msg::CloseMapPicker => self.map_picker = None,
            Msg::MapFilter(v) => {
                if let Some(p) = &mut self.map_picker {
                    p.filter = v;
                }
            }
            Msg::PickMap(name) => {
                if let Some(p) = &mut self.map_picker {
                    p.picked = Some(name);
                }
            }
            Msg::UseMap => return self.use_map(),
            Msg::ReloadMaps => {
                self.mod_maps = ModMapList::default();
                return self.load_maps().into_iter().collect();
            }
            Msg::MatchOptions(options) => return self.set_match_options(options),
            Msg::CommanderDeath(on) => return self.with_room(|r| r.set_commander_death(on)),
            Msg::Ready(on) => return self.ready_up(on),
            Msg::Start => return self.start(),
            Msg::Leave => return self.leave(),
            Msg::StopBtm => {
                if self.btm != BtmState::Idle {
                    self.kill_requested = true;
                    return vec![Effect::KillBtm];
                }
            }
            Msg::CloseOutcome => {
                self.outcome = None;
                if self.page == Page::Outcome {
                    self.page = Page::Games;
                }
            }

            Msg::FriendInput(v) => self.friend_input = v,
            Msg::Follow => match parse_public_key(&self.friend_input) {
                Ok(pk) if pk == self.me => return self.fail("That is your own key."),
                Ok(pk) => {
                    self.friend_input.clear();
                    return self.follow(pk);
                }
                Err(e) => return self.fail(&e.to_string()),
            },
            Msg::FollowBack(pk) => return self.follow(pk),
            Msg::Unfollow(pk) => return vec![Effect::Unfollow(pk)],
            Msg::Block(pk) => return self.block(pk),
            Msg::Unblock(pk) => return self.unblock(pk),

            Msg::VersionChecked { path, result } => {
                if matches!(&self.version, VersionCheck::Checking(p) if *p == path) {
                    self.version = match result {
                        Ok(v) => VersionCheck::Ok(path, v),
                        Err(e) => VersionCheck::Failed(path, e),
                    };
                }
            }
            Msg::BtmDefaults(c) => {
                if self.page == Page::Setup && self.form.game_dir.trim().is_empty() {
                    match c.game_dir {
                        Some(d) => self.form.game_dir = d.display().to_string(),
                        None => return self.find_game_dir(),
                    }
                }
            }
            Msg::GameDirsFound(found) => {
                match self.game_search {
                    // a disk is worth reading only for a player who has no directory to offer
                    GameSearch::Running
                        if found.is_empty() && self.form.game_dir.trim().is_empty() =>
                    {
                        self.game_search = GameSearch::Further;
                        return vec![Effect::SearchDisks];
                    }
                    GameSearch::Running | GameSearch::Further => {
                        if let Some(dir) = found.first()
                            && self.form.game_dir.trim().is_empty()
                        {
                            self.form.game_dir = dir.display().to_string();
                        }
                        self.game_search = GameSearch::Done(found);
                    }
                    GameSearch::NotRun | GameSearch::Done(_) => {}
                }
            }
            Msg::BtmSettings(result) => {
                self.btm_settings = match result {
                    Ok(b) => BtmSettingsState::Ready(b),
                    Err(e) => BtmSettingsState::Failed(e),
                };
            }
            Msg::BtmSettingsSaved(Ok(())) => {
                for (key, saved) in std::mem::take(&mut self.btm_saving) {
                    if self.btm_changes.get(&key) == Some(&saved) {
                        self.btm_changes.remove(&key);
                    }
                    if let BtmSettingsState::Ready(b) = &mut self.btm_settings {
                        b.saved(key, saved);
                    }
                }
                self.notice = Some("btm's settings saved.".into());
                let mut fx = self.read_btm_settings();
                fx.push(Effect::ReadShadersOff);
                return fx;
            }
            Msg::BtmSettingsSaved(Err(e)) => {
                self.btm_saving.clear();
                return self.fail(&format!("Could not save btm's settings: {e}"));
            }
            Msg::ShadersOff(keys) => self.shaders_off = keys,
            Msg::Releases(result) => return self.releases_listed(result),
            Msg::LookedForBtm(result) => {
                return self.looked_for_btm(result).into_iter().collect();
            }
            Msg::Builds(list) => {
                self.installed = list;
                if self.choose_default_btm() {
                    return self.ask_release_mods().into_iter().collect();
                }
            }
            Msg::DownloadProgress {
                token,
                received,
                total,
            } => {
                if let Some(d) = &mut self.download
                    && d.token == Some(token)
                {
                    d.received = received;
                    d.total = total;
                }
            }
            Msg::Downloaded { token, result } => return self.downloaded(token, result),
            Msg::Connected(Ok(generation)) => {
                self.connection = Connection::Online(generation);
                let mut fx = vec![
                    Effect::SetProfile(self.settings.name.clone()),
                    Effect::NoteOpened,
                    Effect::FetchFollows,
                    Effect::FetchFollowers,
                    Effect::RelayStatus,
                    self.connect_dms(generation),
                ];
                fx.extend(self.fetch_unknown_profiles(self.blocked().to_vec()));
                fx.extend(self.ask_users_again());
                // whether a newer version of an installed mod is out
                self.restart_updates();
                if !self.has_scanned_mods() {
                    fx.push(self.scan_mods());
                }
                return fx;
            }
            Msg::Connected(Err(e)) => self.connection = Connection::Failed(e),
            Msg::Relays(r) => return self.relays_changed(r),
            Msg::Focused(on) => {
                self.focused = Some(on);
                return self.read_open_talk();
            }
            Msg::Listing(l) => {
                let (host, game) = (l.host, l.game.clone());
                let closed = l.content.state == lobby_core::protocol::ListingState::Closed;
                let mut fx = Vec::new();
                if closed {
                    fx = self.room_closed(host, &game);
                }
                let is_known = self.board.has(&host, &game);
                let is_open = self.can_join(&l);
                if self.board.apply(l) && self.is_friend(&host) {
                    let last = self.friends_games.insert(host, game.clone());
                    if !is_known && last != Some(game) && is_open {
                        fx.extend(self.notify(host, News::Hosting));
                    }
                }
                return fx;
            }
            Msg::Incoming(m) => return self.incoming(m),
            Msg::Tick(now) => {
                let mut fx = self.tick(now);
                fx.extend(self.tick_mods());
                fx.extend(self.tick_updates());
                fx.extend(self.tick_btm_news());
                return fx;
            }
            Msg::Discovered { token, result } => return self.discovered(token, result),
            Msg::OwnColors { token, takes } => {
                if let Session::Host(h) = &mut self.session
                    && h.token == token
                    && h.phase != HostPhase::Started
                {
                    h.own_colors = takes;
                    return self.with_room(|r| r.set_own_colors(takes));
                }
            }
            Msg::Outside {
                token,
                outside,
                lan,
            } => return self.outside_changed(token, outside, lan),
            Msg::MatchFlags {
                token,
                rejoin,
                watch,
                options,
            } => return self.match_flags(token, rejoin, watch, options),
            Msg::RejoinSecs(secs) => return self.set_rejoin_secs(secs),
            Msg::Rejoin => return self.rejoin_match(),
            Msg::RejoinLoaded(offer) => return self.rejoin_loaded(offer.map(|o| *o)),
            Msg::BtmStarted(result) => return self.btm_started(result),
            Msg::BtmEnded(result) => return self.btm_ended(result),
            Msg::Follows(Ok(keys)) => {
                self.follows = keys;
                self.dms.follows_known = true;
                self.refresh_own_profile();
                let mut fx = self.settle_imported_blocks();
                fx.extend(self.refresh_admit());
                fx.extend(self.sort_talks());
                fx.extend(self.unfollow_blocked());
                if !self.follows.is_empty() {
                    fx.push(Effect::FetchProfiles(self.follows.clone()));
                }
                if self.page_below() == Page::Mods {
                    fx.extend(self.fetch_catalog());
                    fx.extend(self.fetch_packs());
                }
                self.settle_updates();
                fx.extend(self.ask_updates());
                return fx;
            }
            Msg::Follows(Err(e)) => return self.follows_failed(&e.to_string()),
            Msg::Followers(Ok(mut keys)) => {
                keys.retain(|pk| *pk != self.me);
                let before = self.friends();
                self.followers = keys;
                self.dms.followers_known = true;
                let mut fx = self.refresh_admit();
                fx.extend(self.sort_talks());
                if self.friends() != before {
                    // the circle has changed
                    fx.extend(self.ask_all_marks());
                }
                let unknown: Vec<PublicKey> = self
                    .followers
                    .iter()
                    .filter(|pk| !self.profiles.contains_key(pk))
                    .copied()
                    .collect();
                if !unknown.is_empty() {
                    fx.push(Effect::FetchProfiles(unknown));
                }
                return fx;
            }
            Msg::Followers(Err(e)) => {
                self.followers_failed();
                return self.fail(&format!("Could not read your followers: {e}"));
            }
            Msg::Profiles(p) => self.profiles.extend(p),
            Msg::Users(found) => return self.users_checked(found).into_iter().collect(),
            Msg::Followed(Ok(())) => return vec![Effect::FetchFollows],
            Msg::Followed(Err(e)) => {
                return self.fail(&format!("Could not save your follows: {e}"));
            }
            Msg::MapsLoaded {
                dir,
                result,
                colors,
            } => {
                if self.settings.game_dir.as_ref() == Some(&dir) {
                    self.colors = colors;
                    self.maps = match result {
                        Ok(list) => MapList::Ready(dir, list),
                        Err(e) => MapList::Failed(dir, e),
                    };
                }
            }
            Msg::ModMapsLoaded { dir, mods, result } => {
                if self.mod_maps.of == Some((dir, mods)) {
                    self.mod_maps.result = Some(result);
                }
            }
            Msg::Failed(e) => self.notice = Some(e),
        }
        Vec::new()
    }

    fn fail(&mut self, why: &str) -> Vec<Effect> {
        self.notice = Some(why.to_string());
        Vec::new()
    }

    fn find_game_dir(&mut self) -> Vec<Effect> {
        if matches!(self.game_search, GameSearch::Running | GameSearch::Further) {
            return Vec::new();
        }
        self.game_search = GameSearch::Running;
        vec![Effect::FindGameDir]
    }

    fn check_btm(&mut self, path: PathBuf) -> Effect {
        self.version = VersionCheck::Checking(path.clone());
        Effect::CheckBtm(path)
    }

    fn connect(&mut self) -> Vec<Effect> {
        match self.settings.effective_relays() {
            Ok(relays) => {
                self.connection = Connection::Connecting;
                vec![Effect::Connect(relays)]
            }
            Err(e) => {
                self.connection = Connection::Failed(e.to_string());
                Vec::new()
            }
        }
    }

    /// Reads the maps of the game directory, unless they are being read already.
    fn load_maps(&mut self) -> Option<Effect> {
        let Some(dir) = self.settings.game_dir.clone() else {
            self.maps = MapList::None;
            self.colors = None;
            return None;
        };
        if matches!(&self.maps, MapList::Loading(d) if *d == dir) {
            return None;
        }
        self.maps = MapList::Loading(dir.clone());
        Some(Effect::LoadMaps(dir))
    }

    fn use_map(&mut self) -> Vec<Effect> {
        let Some(name) = self.map_picker().and_then(|p| p.picked.clone()) else {
            return Vec::new();
        };
        if let Some(why) = self.map_info(&name).and_then(|m| m.room_problem()) {
            return self.fail(why);
        }
        self.map_picker = None;
        if matches!(self.session, Session::Guest(_)) {
            return self.suggest(Suggestion::Map(name));
        }
        if matches!(&self.session, Session::Host(h) if h.room.is_some()) {
            return self.with_room(|r| r.set_map(&name));
        }
        self.edit_host_form(|f| f.map = name);
        Vec::new()
    }

    fn finish_setup(&mut self) -> Vec<Effect> {
        let settings = match self.form.to_settings(&self.settings) {
            Ok(s) => s,
            Err(e) => return self.fail(&e),
        };
        self.settings = settings.clone();
        self.form = SettingsForm::from_settings(&settings);
        self.page = Page::Games;
        self.game_search = GameSearch::NotRun;
        let mut fx = vec![Effect::SaveSettings(settings)];
        fx.extend(self.connect());
        fx.extend(self.load_maps());
        fx
    }

    fn save_settings(&mut self) -> Vec<Effect> {
        // new relays or another game directory would pull the ground from under the room
        if self.is_in_session() {
            return self.fail("Leave the room to change the lobby's settings.");
        }
        let settings = match self.form.to_settings(&self.settings) {
            Ok(s) => s,
            Err(e) => return self.fail(&e),
        };
        let old = std::mem::replace(&mut self.settings, settings.clone());
        self.form = SettingsForm::from_settings(&settings);
        let mut fx = vec![Effect::SaveSettings(settings.clone())];
        if old.relays != settings.relays {
            fx.extend(self.connect());
        } else if old.name != settings.name && matches!(self.connection, Connection::Online(_)) {
            fx.push(Effect::SetProfile(settings.name.clone()));
        }
        if old.game_dir != settings.game_dir || matches!(self.maps, MapList::Failed(..)) {
            fx.extend(self.load_maps());
        }
        if old.game_dir != settings.game_dir {
            fx.extend(self.units_moved());
        }
        self.notice = Some("Settings saved.".into());
        fx
    }

    /// The pages the player can switch between now.
    pub fn tabs(&self) -> &'static [Tab] {
        match (self.page, self.is_in_session()) {
            (Page::Room | Page::Mods | Page::Messages | Page::Settings | Page::Profile, true) => {
                &[Tab::Room, Tab::Mods, Tab::Messages, Tab::Settings]
            }
            (
                Page::Games
                | Page::Mods
                | Page::Friends
                | Page::Messages
                | Page::Settings
                | Page::Profile,
                false,
            ) => &[
                Tab::Games,
                Tab::Mods,
                Tab::Friends,
                Tab::Messages,
                Tab::Settings,
            ],
            _ => &[],
        }
    }

    pub fn is_in_session(&self) -> bool {
        !matches!(self.session, Session::None)
    }

    fn open_tab(&mut self, tab: Tab) -> Vec<Effect> {
        if !self.tabs().contains(&tab) {
            return Vec::new();
        }
        if tab == Tab::Settings && self.page != Page::Settings {
            self.form = SettingsForm::from_settings(&self.settings);
            self.game_search = GameSearch::NotRun;
        }
        let from = self.page;
        self.page = match tab {
            Tab::Games => Page::Games,
            Tab::Mods => Page::Mods,
            Tab::Friends => Page::Friends,
            Tab::Messages => Page::Messages,
            Tab::Settings => Page::Settings,
            Tab::Room => Page::Room,
        };
        self.mods.readme = None;
        self.backup = None;
        match tab {
            // A subscription would miss unfollows: the new list no longer carries our p tag.
            Tab::Friends if matches!(self.connection, Connection::Online(_)) => {
                vec![Effect::FetchFollowers]
            }
            Tab::Mods => self.refresh_mods(),
            Tab::Messages => self.read_open_talk(),
            Tab::Settings => {
                if from != Page::Settings {
                    self.btm_changes.clear();
                }
                self.read_btm_settings()
            }
            _ => Vec::new(),
        }
    }

    /// The btm of the single-player form, when it is on this machine.
    fn single_program(&self) -> Option<PathBuf> {
        match self.host_form.as_ref().filter(|f| f.single)?.btm.as_ref()? {
            BtmChoice::Release(id) => self.installed_program(id),
            BtmChoice::Local => self
                .local_label()
                .and_then(|_| local_path(&self.local_path)),
        }
    }

    /// Asks the room's btm, else the single-player form's, else the newest release kept, else the local build, what settings it has.
    fn read_btm_settings(&mut self) -> Vec<Effect> {
        let program = match &self.session {
            Session::Host(h) => Some(h.build.program.clone()),
            Session::Guest(g) => Some(g.build.program.clone()),
            Session::None => self
                .single_program()
                .or_else(|| self.installed.first().map(|i| i.program.clone()))
                .or_else(|| self.settings.local_btm.clone()),
        };
        match program {
            Some(p) => {
                // what is there stays on screen while it is read again
                if !matches!(self.btm_settings, BtmSettingsState::Ready(_)) {
                    self.btm_settings = BtmSettingsState::Loading;
                }
                vec![Effect::ReadBtmSettings(p)]
            }
            None => {
                self.btm_settings = BtmSettingsState::NoBtm;
                Vec::new()
            }
        }
    }

    fn save_btm_settings(&mut self) -> Vec<Effect> {
        let BtmSettingsState::Ready(b) = &self.btm_settings else {
            return Vec::new();
        };
        if !self.btm_saving.is_empty() {
            return Vec::new();
        }
        let mut changes = Vec::new();
        for s in &b.settings {
            let Some(v) = self.btm_changes.get(&s.key) else {
                continue;
            };
            if let Some(v) = v
                && let Err(why) = s.kind.check(v)
            {
                let label = s.label.clone();
                return self.fail(&format!("{label} takes {why}."));
            }
            changes.push((s.key.clone(), v.clone()));
        }
        if changes.is_empty() {
            return Vec::new();
        }
        self.btm_saving.clone_from(&changes);
        vec![Effect::SaveBtmSettings(changes)]
    }

    /// Whether the settings that keep mods' shaders from running can be turned on now.
    pub fn can_turn_on_shaders(&self) -> bool {
        !self.shaders_off.is_empty() && self.btm_saving.is_empty()
    }

    fn turn_on_shaders(&mut self) -> Vec<Effect> {
        if !self.can_turn_on_shaders() {
            return Vec::new();
        }
        let on = |key: &&str| (key.to_string(), Some(btm_config::Value::Bool(true)));
        self.btm_saving = self.shaders_off.iter().map(on).collect();
        vec![Effect::SaveBtmSettings(self.btm_saving.clone())]
    }

    fn open_host_form(&mut self, single: bool) -> Vec<Effect> {
        if self.host_form.is_some() {
            return Vec::new();
        }
        let usable = self.map_list().iter().find(|m| m.room_problem().is_none());
        let map = match usable {
            Some(first) if self.map_info(DEFAULT_MAP).is_none() => first.name.clone(),
            _ => DEFAULT_MAP.into(),
        };
        self.host_form = Some(HostForm {
            single,
            title: format!("{}'s game", self.settings.name),
            map,
            seats: DEFAULT_SEATS,
            commander_death: true,
            join_rule: JoinRule::default(),
            btm: None,
            btm_picked: false,
            mods: Vec::new(),
        });
        self.join_prompt = None;
        self.choose_default_btm();
        let mut fx = self.fill_local_path();
        fx.extend(self.fetch_releases());
        fx.push(self.scan_mods());
        fx.push(Effect::ReadShadersOff);
        fx
    }

    /// Gives the form a build, unless the player picked one: the newest release offered, also in
    /// place of an older one when GitHub's list comes in, else the last local build. Returns
    /// whether the build is another one now.
    fn choose_default_btm(&mut self) -> bool {
        if self.host_downloading() {
            return false;
        }
        let newest = self.newest_release();
        let local = self.settings.local_btm.is_some();
        let Some(form) = &mut self.host_form else {
            return false;
        };
        if form.btm.is_some() && form.btm_picked {
            return false;
        }
        let btm = match newest {
            Some(o) => Some(BtmChoice::Release(o.id)),
            None if local => Some(BtmChoice::Local),
            None => None,
        };
        form.btm_picked = false;
        let changed = form.btm != btm;
        form.btm = btm;
        changed
    }

    /// A player who fills in the local build's field has picked it.
    fn keep_local_btm(&mut self) {
        self.edit_host_form(|f| f.btm_picked |= f.btm == Some(BtmChoice::Local));
    }

    /// Whether the host form's release is downloading; its build can't change meanwhile.
    pub fn host_downloading(&self) -> bool {
        self.download
            .as_ref()
            .is_some_and(|d| d.then == AfterDownload::Host)
    }

    /// Fills the local path from the last one used and checks it again: the build at a path
    /// may have been rebuilt since the last check.
    fn fill_local_path(&mut self) -> Vec<Effect> {
        if self.local_path.trim().is_empty()
            && let Some(p) = &self.settings.local_btm
        {
            self.local_path = p.display().to_string();
        }
        let Some(path) = local_path(&self.local_path) else {
            return Vec::new();
        };
        if matches!(&self.version, VersionCheck::Checking(p) if *p == path) {
            return Vec::new();
        }
        vec![self.check_btm(path)]
    }

    /// Asks GitHub for the releases, unless it is being asked already.
    fn fetch_releases(&mut self) -> Vec<Effect> {
        if matches!(self.releases, ReleaseList::Fetching) {
            return Vec::new();
        }
        self.releases = ReleaseList::Fetching;
        vec![Effect::FetchReleases]
    }

    fn releases_listed(&mut self, result: Result<Arc<Vec<Release>>, String>) -> Vec<Effect> {
        let mut news = None;
        self.releases = match result {
            Ok(list) => {
                news = self.learn_btm(list.clone());
                ReleaseList::Ready(list)
            }
            Err(e) => ReleaseList::Failed(e),
        };
        self.choose_default_btm();
        self.retry_release_mods();
        let mut fx: Vec<Effect> = news.into_iter().collect();
        fx.extend(self.ask_release_mods());
        fx.extend(self.resume_download());
        if std::mem::take(&mut self.finding_newest) {
            fx.extend(self.download_newest());
        }
        fx
    }

    /// Gets the newest release offered, now that GitHub has answered.
    fn download_newest(&mut self) -> Vec<Effect> {
        if let ReleaseList::Failed(e) = &self.releases {
            let why = format!("Could not list btm's releases: {e}");
            return self.fail(&why);
        }
        match self.newest_release() {
            None => self.fail("btm has no release for this computer."),
            Some(o) if o.installed => {
                self.fail(&format!("You have the newest btm already, {}.", o.id))
            }
            Some(o) => self.begin_download(o.id, AfterDownload::Keep),
        }
    }

    /// Starts the download that waits for GitHub's list or for what its release says of the mods.
    pub(super) fn resume_download(&mut self) -> Vec<Effect> {
        match &self.download {
            Some(d) if d.token.is_none() => self.start_download(),
            _ => Vec::new(),
        }
    }

    fn listed_release(&self, id: &str) -> Option<&Release> {
        match &self.releases {
            ReleaseList::Ready(list) => list.iter().find(|r| r.id == id),
            _ => None,
        }
    }

    /// Gets release `id`, then carries on with `then`.
    fn begin_download(&mut self, id: String, then: AfterDownload) -> Vec<Effect> {
        self.finding_newest = false;
        if let Some(d) = &mut self.download {
            if d.then != AfterDownload::Keep {
                return self.fail("Another btm is downloading.");
            }
            if d.id == id {
                d.then = then;
                return Vec::new();
            }
        }
        let cached = matches!(self.releases, ReleaseList::Ready(_));
        self.download = Some(Download {
            id,
            token: None,
            received: 0,
            total: 0,
            then,
            fresh: !cached,
        });
        if cached {
            self.start_download()
        } else {
            self.fetch_releases()
        }
    }

    /// Starts the waiting download, now that GitHub's list is in (or failed).
    fn start_download(&mut self) -> Vec<Effect> {
        let Some((id, fresh)) = self.download.as_ref().map(|d| (d.id.clone(), d.fresh)) else {
            return Vec::new();
        };
        let listed = match &self.releases {
            ReleaseList::Ready(list) => list.iter().any(|r| r.id == id),
            _ => false,
        };
        // a release newer than the cached list
        if !listed && !fresh && matches!(self.releases, ReleaseList::Ready(_)) {
            if let Some(d) = self.download.as_mut() {
                d.fresh = true;
            }
            return self.fetch_releases();
        }
        let found = match &self.releases {
            ReleaseList::Ready(list) => {
                list.iter().find(|r| r.id == id).cloned().ok_or_else(|| {
                    format!("btm {id} is not on the releases page, or is too old for this lobby.")
                })
            }
            ReleaseList::Failed(e) => Err(format!("Could not list btm's releases: {e}")),
            _ => return Vec::new(),
        };
        let release = match found.and_then(|r| {
            r.asset
                .is_some()
                .then_some(r)
                .ok_or_else(|| format!("btm {id} has no build for this computer."))
        }) {
            Ok(r) => r,
            Err(e) => {
                self.download = None;
                return self.fail(&e);
            }
        };
        if self.host_downloading() {
            let ask = self.ask_release_mods();
            if self.is_asking_release_mods() {
                return ask.into_iter().collect();
            }
            if let Some(why) = self.form_mods_refusal() {
                self.download = None;
                return self.fail(&why);
            }
        }
        let token = self.next_token();
        let Some(d) = self.download.as_mut() else {
            return Vec::new();
        };
        d.token = Some(token);
        d.total = release.asset.as_ref().map_or(0, |a| a.size);
        vec![Effect::Download { token, release }]
    }

    fn downloaded(&mut self, token: u64, result: Result<Installed, String>) -> Vec<Effect> {
        let wanted = self.download.take_if(|d| d.token == Some(token));
        let installed = match (result, &wanted) {
            (Ok(i), _) => i,
            (Err(e), Some(d)) => {
                return self.fail(&format!("Could not download btm {}: {e}", d.id));
            }
            (Err(_), None) => return Vec::new(),
        };
        self.installed.retain(|i| i.id != installed.id);
        self.installed.push(installed);
        crate::builds::sort_by_date(&mut self.installed, |i| {
            (i.published.as_deref(), i.id.as_str())
        });
        let Some(d) = wanted else {
            return Vec::new();
        };
        if d.then == AfterDownload::Host {
            let id = d.id.clone();
            self.edit_host_form(|f| f.btm = Some(BtmChoice::Release(id)));
        }
        let mut fx = vec![Effect::ScanBuilds];
        fx.extend(match d.then {
            AfterDownload::Host if self.host_form.as_ref().is_some_and(|f| f.single) => {
                self.play_single()
            }
            AfterDownload::Host => self.create_room(),
            AfterDownload::Join { game, host } => self.join(&game, host),
            AfterDownload::Keep if self.page == Page::Settings => self.read_btm_settings(),
            AfterDownload::Keep => Vec::new(),
        });
        fx
    }

    fn remove_build(&mut self, id: String) -> Vec<Effect> {
        let in_use = match &self.session {
            Session::Host(h) => h.build.build == Build::Release(id.clone()),
            Session::Guest(g) => g.build.build == Build::Release(id.clone()),
            Session::None => false,
        };
        if in_use {
            return self.fail("That btm is in use.");
        }
        if self.download.as_ref().is_some_and(|d| d.id == id) {
            return self.fail("That btm is downloading.");
        }
        if let Some(f) = &mut self.host_form
            && f.btm == Some(BtmChoice::Release(id.clone()))
        {
            f.btm = None;
        }
        vec![Effect::RemoveBuild(id)]
    }

    fn edit_host_form(&mut self, f: impl FnOnce(&mut HostForm)) {
        if let Some(form) = &mut self.host_form {
            f(form);
        }
    }

    /// Gives the hosted room the keys its join rule lets in, as the follow lists are now.
    fn refresh_admit(&mut self) -> Vec<Effect> {
        let Session::Host(h) = &self.session else {
            return Vec::new();
        };
        let admit = self.admit(h.join_rule);
        let watch = self.admit(h.watch_who);
        self.with_room(|r| {
            r.set_admit(admit);
            r.set_watch_admit(watch);
            Ok(Vec::new())
        })
    }

    fn next_token(&mut self) -> u64 {
        self.token += 1;
        self.token
    }

    fn create_room(&mut self) -> Vec<Effect> {
        let Some(form) = self.host_form.clone() else {
            return Vec::new();
        };
        if !self.can_host() {
            return self.fail("Hosting needs a relay connection.");
        }
        if self.is_downloading_mods() {
            return self.fail(MODS_FIRST);
        }
        if form.map.trim().is_empty() {
            return self.fail("Enter a map name.");
        }
        if let Some(why) = self.form_mods_refusal() {
            return self.fail(&why);
        }
        let build = match self.form_build(form.btm.as_ref()) {
            Ok(b) => b,
            Err(fx) => return fx,
        };
        let mut fx = self.remember_local(&build);
        let program = build.program.clone();
        let token = self.next_token();
        self.finding_newest = false;
        self.session = Session::Host(Box::new(HostSession {
            phase: HostPhase::Preparing,
            map_draft: form.map.trim().to_string(),
            join_rule: form.join_rule,
            form,
            token,
            net: None,
            secret: Secret::random(),
            room: None,
            build,
            own_colors: false,
            rejoin_secs: DEFAULT_REJOIN_SECS,
            takes_rejoin: false,
            watch_on: false,
            watch_who: JoinRule::Friends,
            watch_delay: DEFAULT_WATCH_DELAY,
            takes_watch: false,
            takes_options: None,
        }));
        fx.extend(self.end_rejoin());
        self.host_form = None;
        self.close_loader();
        self.map_picker = None;
        self.bans.picker = None;
        self.close_mod_prompt();
        self.forget_mod_support();
        self.chat_input.clear();
        self.page = Page::Room;
        fx.push(Effect::OpenEndpoint {
            token,
            role: Role::Host,
        });
        fx.push(Effect::AskOwnColors {
            token,
            program: program.clone(),
        });
        fx.push(Effect::AskMatchFlags { token, program });
        fx
    }

    /// The build the host form chose, or what to do instead of going on: its download, or
    /// nothing after a notice.
    fn form_build(&mut self, choice: Option<&BtmChoice>) -> Result<RoomBuild, Vec<Effect>> {
        match choice {
            None => Err(self.fail("Choose a btm build.")),
            Some(BtmChoice::Release(id)) => match self.installed_program(id) {
                Some(program) => Ok(RoomBuild {
                    build: Build::Release(id.clone()),
                    program,
                }),
                None => Err(self.begin_download(id.clone(), AfterDownload::Host)),
            },
            Some(BtmChoice::Local) => match (local_path(&self.local_path), self.local_label()) {
                (Some(program), Some(label)) => Ok(RoomBuild {
                    build: Build::Local(label),
                    program,
                }),
                _ => Err(self.fail("Check the local build first.")),
            },
        }
    }

    /// Starts btm on its own menus. The form stays, to change something and play again.
    fn play_single(&mut self) -> Vec<Effect> {
        let Some(form) = self.host_form.clone().filter(|f| f.single) else {
            return Vec::new();
        };
        if !self.can_play_single() {
            return Vec::new();
        }
        let Some(game_dir) = self.settings.game_dir.clone() else {
            return self.fail("Set the game directory first.");
        };
        if self.is_downloading_mods() {
            return self.fail(MODS_FIRST);
        }
        if let Some(why) = self.form_mods_refusal() {
            return self.fail(&why);
        }
        let build = match self.form_build(form.btm.as_ref()) {
            Ok(b) => b,
            Err(fx) => return fx,
        };
        let net_out = match run_dir(&self.config_dir, &new_game_id()) {
            Ok(dir) => dir,
            Err(e) => return self.fail(&e.to_string()),
        };
        let mut fx = self.remember_local(&build);
        fx.push(Effect::StartSingle(SingleLaunch {
            btm: build.program,
            game_dir,
            mods: self.launch_mod_set(&form.mods),
            net_out,
        }));
        self.note_single_start(&form.mods);
        self.btm = BtmState::Starting;
        self.kill_requested = false;
        self.playing_alone = true;
        self.notice = None;
        self.page = Page::Match;
        fx
    }

    /// The single-player btm is gone: back to its form, by way of the outcome when it failed.
    fn single_ended(&mut self, result: Result<Ended, String>) -> Vec<Effect> {
        self.playing_alone = false;
        self.page = Page::Games;
        let stopped = std::mem::take(&mut self.kill_requested);
        let failed = match result {
            Ok(e) if stopped || e.outcome == Outcome::Finished => return Vec::new(),
            Ok(e) => Finished {
                outcome: Some(e.outcome),
                text: match e.outcome {
                    Outcome::Stopped => e.outcome.text(),
                    _ => "btm stopped with an error.".into(),
                },
                code: e.code,
                lockstep: e.lockstep,
                log: e.log,
                watched: false,
            },
            Err(e) => Finished {
                outcome: None,
                text: format!("Lost track of btm: {e}"),
                code: None,
                lockstep: None,
                log: None,
                watched: false,
            },
        };
        self.outcome = Some(failed);
        self.page = Page::Outcome;
        Vec::new()
    }

    /// Saves the path of the local build just used, to fill it in next time.
    fn remember_local(&mut self, build: &RoomBuild) -> Vec<Effect> {
        let program = Some(&build.program);
        if matches!(build.build, Build::Release(_)) || self.settings.local_btm.as_ref() == program {
            return Vec::new();
        }
        self.settings.local_btm = program.cloned();
        vec![Effect::SaveSettings(self.settings.clone())]
    }

    fn joinable(&mut self, game: &str, host: PublicKey) -> Result<Listing, Vec<Effect>> {
        let Some(listing) = self
            .games()
            .into_iter()
            .find(|l| l.game == game && l.host == host)
        else {
            return Err(self.fail("That game is gone."));
        };
        let watching = self.watch_wanted.as_deref() == Some(game);
        let can = if watching {
            self.can_watch(&listing)
        } else {
            self.can_join(&listing)
        };
        if !can {
            return Err(self.fail("You can't join that game now."));
        }
        Ok(listing)
    }

    /// Joins with the host's release, downloading it first if needed; a host on a local
    /// build gets the join prompt.
    fn join(&mut self, game: &str, host: PublicKey) -> Vec<Effect> {
        let listing = match self.joinable(game, host) {
            Ok(l) => l,
            Err(fx) => return fx,
        };
        match Build::parse(&listing.content.btm) {
            Some(Build::Release(id)) => match self.installed_program(&id) {
                Some(program) => self.start_join(
                    listing,
                    RoomBuild {
                        build: Build::Release(id),
                        program,
                    },
                ),
                None => self.begin_download(
                    id,
                    AfterDownload::Join {
                        game: game.to_string(),
                        host,
                    },
                ),
            },
            Some(Build::Local(label)) => {
                self.host_form = None;
                self.close_loader();
                self.map_picker = None;
                self.bans.picker = None;
                self.join_prompt = Some(JoinPrompt {
                    game: game.to_string(),
                    host,
                    label,
                });
                self.fill_local_path()
            }
            None => self.fail("That game's btm build can't be read."),
        }
    }

    fn join_local(&mut self) -> Vec<Effect> {
        let Some(prompt) = self.join_prompt.clone() else {
            return Vec::new();
        };
        let (Some(program), Some(mine)) = (local_path(&self.local_path), self.local_label()) else {
            return self.fail("Check your local build first.");
        };
        if mine != prompt.label {
            return self.fail(&format!(
                "Your build is {mine} and the host's is {}: they must be the same.",
                prompt.label
            ));
        }
        let listing = match self.joinable(&prompt.game, prompt.host) {
            Ok(l) => l,
            Err(fx) => {
                self.join_prompt = None;
                return fx;
            }
        };
        let build = RoomBuild {
            build: Build::Local(mine),
            program,
        };
        let mut fx = self.remember_local(&build);
        fx.extend(self.start_join(listing, build));
        fx
    }

    fn start_join(&mut self, listing: Listing, build: RoomBuild) -> Vec<Effect> {
        if self.is_downloading_mods() {
            return self.fail(MODS_FIRST);
        }
        let token = self.next_token();
        let mut view = GuestView::from_listing(&listing, self.me);
        if self.watch_wanted.as_deref() == Some(listing.game.as_str()) {
            view.set_watching();
        }
        self.finding_newest = false;
        self.session = Session::Guest(Box::new(GuestSession {
            phase: GuestPhase::Discovering,
            listing,
            view,
            token,
            net: None,
            build,
            mods_seen: None,
            ready_sent_at: 0,
            fallback: None,
            launch: None,
            returning: false,
            dropped: None,
            addr_resends: 0,
            watch_addr: None,
        }));
        self.join_prompt = None;
        self.host_form = None;
        self.close_loader();
        self.map_picker = None;
        self.bans.picker = None;
        self.close_mod_prompt();
        self.forget_mod_support();
        self.chat_input.clear();
        self.page = Page::Room;
        let mut fx = vec![Effect::OpenEndpoint {
            token,
            role: Role::Guest,
        }];
        fx.extend(self.room_mods_changed());
        // another room: the seat in the last match is given up
        fx.extend(self.end_rejoin());
        fx
    }

    fn discovered(&mut self, token: u64, result: Result<NetInfo, String>) -> Vec<Effect> {
        let name = self.settings.name.clone();
        let me = self.me;
        let now = self.now;
        let admit = match &self.session {
            Session::Host(h) => self.admit(h.join_rule),
            _ => Admit::Keys(HashSet::new()),
        };
        let watch = match &self.session {
            Session::Host(h) => self.watch_rule(h),
            _ => None,
        };
        let ok = match (&mut self.session, result) {
            (Session::Host(h), Ok(net)) if h.token == token && h.phase == HostPhase::Preparing => {
                let setup = RoomSetup {
                    game: new_game_id(),
                    title: h.form.title.trim().to_string(),
                    map: h.form.map.trim().to_string(),
                    commander_death: h.form.commander_death,
                    mods: h.form.mods.clone(),
                    btm: h.build.build.wire(),
                    seats: h.form.seats,
                    invite: invite_code(&net.outside, &h.secret),
                    admit,
                };
                match Room::new(me, &name, setup) {
                    Ok(mut room) => {
                        // nobody is seated to be told
                        let _ = room.set_own_colors(h.own_colors);
                        let kept = h.takes_rejoin.then_some(h.rejoin_secs);
                        let _ = room.set_rejoin_secs(kept);
                        let _ = room.set_watch(watch);
                        let fx = vec![Effect::HostListing {
                            game: room.game().to_string(),
                            content: room.listing(),
                        }];
                        h.room = Some(room);
                        h.net = Some(net);
                        h.phase = HostPhase::Open;
                        Ok(fx)
                    }
                    Err(e) => Err(e.to_string()),
                }
            }
            (Session::Guest(g), Ok(net))
                if g.token == token
                    && g.phase == GuestPhase::Discovering
                    && net.outside.addr.port() == 0 =>
            {
                Err(format!("no usable network address ({})", net.outside.addr))
            }
            (Session::Guest(g), Ok(net))
                if g.token == token && g.phase == GuestPhase::Discovering && g.returning =>
            {
                return self.go_back(net);
            }
            (Session::Guest(g), Ok(net))
                if g.token == token && g.phase == GuestPhase::Discovering =>
            {
                let out = if g.view.is_watching() {
                    g.view.watch(&name, &g.build.build.wire())
                } else {
                    g.view.join(&name, &g.build.build.wire())
                };
                g.net = Some(net);
                g.phase = GuestPhase::Joining {
                    sent_at: now,
                    tries: 1,
                };
                Ok(vec![Effect::Send(vec![out])])
            }
            (Session::Host(h), Err(e)) if h.token == token => Err(e),
            (Session::Guest(g), Err(e)) if g.token == token => Err(e),
            _ => return vec![Effect::CloseEndpoint { token }],
        };
        match ok {
            Ok(mut fx) => {
                if self.is_host() {
                    fx.extend(self.room_mods_changed());
                }
                fx
            }
            Err(e) => {
                let fx = self.end_session();
                self.notice = Some(format!("Network setup failed: {e}"));
                fx
            }
        }
    }

    /// Back to the games list; the endpoint goes.
    fn end_session(&mut self) -> Vec<Effect> {
        let token = match &self.session {
            Session::Host(h) => Some(h.token),
            Session::Guest(g) => Some(g.token),
            Session::None => None,
        };
        self.session = Session::None;
        self.rules_open = false;
        self.map_picker = None;
        self.color_picker = None;
        self.bans.picker = None;
        self.close_loader();
        if !self.is_prompt_over_profile() {
            self.close_mod_prompt();
        }
        self.chat_input.clear();
        if matches!(self.page, Page::Room | Page::Match) {
            self.page = Page::Games;
        }
        if self.trail.from == Page::Room {
            self.trail.from = Page::Games;
        }
        token
            .map(|token| vec![Effect::CloseEndpoint { token }])
            .unwrap_or_default()
    }

    fn send_chat(&mut self) -> Vec<Effect> {
        let text = std::mem::take(&mut self.chat_input);
        let out = match &mut self.session {
            Session::Host(h) => h.room.as_mut().map(|r| r.say(&text)).unwrap_or_default(),
            Session::Guest(g) => g.view.say(&text).into_iter().collect(),
            Session::None => Vec::new(),
        };
        send(out)
    }

    fn change_seat(&mut self, slot: u8, change: SeatChange) -> Vec<Effect> {
        if let Session::Guest(g) = &self.session {
            if g.view.my_slot() != Some(slot) || g.view.is_ready() {
                return Vec::new();
            }
            return send(g.view.change_seat(change).into_iter().collect());
        }
        self.with_room(|r| r.change_seat(slot, change))
    }

    /// Gives the picker's seat a colour, and keeps it to choose again.
    fn use_color(&mut self, color: Rgb) -> Vec<Effect> {
        let Some(slot) = self.color_picker().map(|p| p.slot) else {
            return Vec::new();
        };
        if let Some(who) = self.rgb_holder(slot, color) {
            return self.fail(&format!("{who} has that colour."));
        }
        self.color_picker = None;
        self.settings.note_color(color);
        let mut fx = vec![Effect::SaveSettings(self.settings.clone())];
        fx.extend(self.change_seat(slot, self.color_change(color)));
        fx
    }

    fn ready_up(&mut self, on: bool) -> Vec<Effect> {
        let now = self.now;
        let Session::Guest(g) = &mut self.session else {
            return Vec::new();
        };
        g.ready_sent_at = now;
        self.color_picker = None;
        send(g.view.set_ready(on).into_iter().collect())
    }

    /// Runs a change on the hosted room and publishes what it changed.
    fn with_room(
        &mut self,
        f: impl FnOnce(&mut Room) -> Result<Vec<Outgoing>, RoomError>,
    ) -> Vec<Effect> {
        let Session::Host(h) = &mut self.session else {
            return Vec::new();
        };
        let Some(room) = h.room.as_mut() else {
            return Vec::new();
        };
        let before = room.listing();
        match f(room) {
            Ok(out) => {
                if let Some(r) = &h.room {
                    h.map_draft = r.map().to_string();
                }
                host_changes(h.room.as_ref(), before, out)
            }
            Err(e) => self.fail(&e.to_string()),
        }
    }

    fn kick(&mut self, pk: PublicKey) -> Vec<Effect> {
        let Session::Host(h) = &mut self.session else {
            return Vec::new();
        };
        let h = &mut **h;
        let Some(room) = h.room.as_mut() else {
            return Vec::new();
        };
        let before = room.listing();
        // btm's host seats anyone who has the secret, so the kicked guest's copy must stop
        // working before the match starts.
        let secret = Secret::random();
        let invite = match (h.phase, h.net) {
            (HostPhase::Open, Some(net)) => Some(invite_code(&net.outside, &secret)),
            _ => None,
        };
        let rotated = invite.is_some();
        let out = match room.kick(&pk, invite) {
            Ok(out) => out,
            Err(e) => return self.fail(&e.to_string()),
        };
        if rotated {
            h.secret = secret;
        }
        host_changes(h.room.as_ref(), before, out)
    }

    fn start(&mut self) -> Vec<Effect> {
        let Some(game_dir) = self.settings.game_dir.clone() else {
            return self.fail("Set the game directory first.");
        };
        if self.btm != BtmState::Idle {
            return Vec::new();
        }
        if let Session::Host(h) = &self.session
            && h.phase == HostPhase::Open
            && h.room.is_some()
            && let Err(why) = self.check_start()
        {
            return self.fail(&why);
        }
        let name = self.settings.name.clone();
        let config_dir = self.config_dir.clone();
        let mods = self.launch_mod_set(self.room_mods().unwrap_or_default());
        let Session::Host(h) = &mut self.session else {
            return Vec::new();
        };
        let (Some(room), Some(net), HostPhase::Open) = (h.room.as_mut(), h.net, h.phase) else {
            return Vec::new();
        };
        let net_out = match run_dir(&config_dir, room.game()) {
            Ok(dir) => dir,
            Err(e) => return self.fail(&e.to_string()),
        };
        let before = room.listing();
        let (plan, out) = match room.start() {
            Ok(x) => x,
            Err(e) => return self.fail(&e.to_string()),
        };
        h.phase = HostPhase::Started;
        let punch = punch_targets(&plan, &net);
        let btm = h.build.program.clone();
        let secret = h.secret.clone();
        let launch = host_launch(&plan, btm, game_dir, net, secret, mods, name, net_out);
        let token = h.token;
        let mut launch = launch;
        launch.rejoin_secs = h.takes_rejoin.then_some(h.rejoin_secs);
        launch.options = (h.takes_options == Some(true)).then(|| btm_options(&plan.options));
        launch.watch = (h.takes_watch && h.watch_on).then_some(Watchers {
            max: WATCHERS_MAX,
            delay: h.watch_delay,
        });
        let mut fx = host_changes(h.room.as_ref(), before, out);
        fx.push(Effect::StartHost {
            token,
            launch,
            punch,
        });
        self.btm = BtmState::Starting;
        self.kill_requested = false;
        self.left = None;
        self.page = Page::Match;
        fx
    }

    fn leave(&mut self) -> Vec<Effect> {
        if self.btm != BtmState::Idle {
            return Vec::new();
        }
        let mut fx = Vec::new();
        match &mut self.session {
            Session::Host(h) => {
                if let Some(room) = h.room.as_mut() {
                    fx.extend(send(room.close()));
                    fx.push(Effect::CloseListing);
                }
            }
            Session::Guest(g) => {
                if g.phase != GuestPhase::Discovering && !g.returning {
                    fx.push(Effect::Send(vec![g.view.leave()]));
                }
            }
            Session::None => return Vec::new(),
        }
        fx.extend(self.end_session());
        fx
    }

    fn incoming(&mut self, m: Incoming) -> Vec<Effect> {
        let btm_busy = self.btm != BtmState::Idle;
        let now = self.now;
        let is_blocked = self.is_blocked(&m.sender);
        if matches!(m.message.body, lobby_core::protocol::Body::Closed) {
            let closed = self.room_closed(m.sender, &m.message.game);
            if !closed.is_empty() {
                return closed;
            }
        }
        match &mut self.session {
            Session::Host(h) => {
                let Some(room) = h.room.as_mut() else {
                    return Vec::new();
                };
                // a seat of a running match stays, but its player gets nothing more
                if is_blocked
                    && (room.guest(&m.sender).is_none() || room.state() == RoomState::Started)
                {
                    room.bar(&m.sender);
                }
                // btm has no timeout of its own while waiting for players
                let left = match (&m.message.body, room.guest(&m.sender)) {
                    (Body::Leave { why }, Some(g))
                        if m.message.game == room.game() && !room.leaves_as_watcher(&m.sender) =>
                    {
                        Some((g.name.clone(), why.clone()))
                    }
                    _ => None,
                };
                let was_requesting = room.is_requesting(&m.sender);
                let was_guest = room.guest(&m.sender).is_some();
                let before = room.listing();
                let last = room.suggestions().last().cloned();
                let out = room.handle(m.sender, &m.message, now);
                let suggested = room.suggestions().last().cloned().filter(|s| {
                    let is_new = matches!(m.message.body, Body::Suggest { .. });
                    is_new && last.as_ref().is_none_or(|l| l.what != s.what)
                });
                let heard = room.take_heard();
                let new_request = !was_requesting && room.is_requesting(&m.sender);
                let has_joined = !was_guest && room.guest(&m.sender).is_some();
                let mut fx = host_changes(h.room.as_ref(), before, out);
                if let Some(heard) = heard
                    && !is_blocked
                    && self.btm == BtmState::Running
                {
                    if h.room.as_ref().is_some_and(|r| r.is_watching(&heard.from)) {
                        fx.extend(watching::tell_watched(h, heard));
                    } else {
                        fx.extend(returning::tell_btm(h, heard));
                    }
                }
                if let Some(left) = left
                    && btm_busy
                {
                    self.left.get_or_insert(left);
                    self.kill_requested = true;
                    fx.push(Effect::KillBtm);
                }
                if new_request {
                    fx.push(Effect::AskAttention);
                    fx.extend(self.notify(m.sender, News::Request));
                    if !self.profiles.contains_key(&m.sender) {
                        fx.push(Effect::FetchProfiles(vec![m.sender]));
                    }
                }
                if has_joined {
                    fx.extend(self.notify(m.sender, News::Joined));
                }
                if let Some(s) = suggested {
                    fx.extend(self.notify(m.sender, News::Suggested));
                    if let Suggestion::Mod(d) = s.what {
                        fx.extend(self.find([d]));
                    }
                }
                fx
            }
            Session::Guest(g) => {
                let Some(event) = g.view.handle(m.sender, &m.message) else {
                    return Vec::new();
                };
                let mut fx = self.guest_event(event);
                if let Session::Guest(g) = &self.session {
                    fx.extend(if g.mods_seen == Some(g.view.mods_rev()) {
                        self.tell_mods_ready()
                    } else {
                        self.room_mods_changed()
                    });
                }
                fx
            }
            Session::None => Vec::new(),
        }
    }

    fn guest_event(&mut self, event: GuestEvent) -> Vec<Effect> {
        let btm_busy = self.btm != BtmState::Idle;
        let name = self.settings.name.clone();
        let game_dir = self.settings.game_dir.clone();
        let config_dir = self.config_dir.clone();
        let now = self.now;
        let mods = self.launch_mod_set(self.room_mods().unwrap_or_default());
        let Session::Guest(g) = &mut self.session else {
            return Vec::new();
        };
        match event {
            GuestEvent::Waiting => {
                if matches!(g.phase, GuestPhase::Joining { .. }) {
                    g.phase = GuestPhase::Waiting { since: now };
                }
                Vec::new()
            }
            GuestEvent::Accepted { .. } => {
                let is_news = g.phase != GuestPhase::Seated;
                let host = g.view.host();
                g.phase = GuestPhase::Seated;
                g.ready_sent_at = now;
                let addr = g.net.and_then(|net| my_addr(&g.view, &net));
                let mut fx = send(addr.into_iter().collect());
                if is_news {
                    fx.extend(self.notify(host, News::Accepted));
                }
                fx
            }
            GuestEvent::Watching => {
                g.phase = GuestPhase::Seated;
                Vec::new()
            }
            GuestEvent::Refused(reason) => {
                let watching = g.view.is_watching();
                let why = match reason {
                    RefuseReason::Full if watching => "too many are watching",
                    RefuseReason::Declined if watching => "it doesn't let you watch this match",
                    RefuseReason::Full => "the room is full",
                    RefuseReason::Started => "the match has started",
                    RefuseReason::Build => "your btm version differs from the host's",
                    RefuseReason::Kicked => "you were removed from this room",
                    RefuseReason::Addr => "it could not use your network address",
                    RefuseReason::Declined => "it declined your request",
                    RefuseReason::Other => "no reason given",
                };
                let fx = self.end_session();
                self.notice = Some(format!("The host refused: {why}."));
                fx
            }
            GuestEvent::Kicked => {
                let mut fx = self.end_session();
                fx.extend(self.end_rejoin());
                self.notice = Some("The host removed you from the room.".into());
                fx
            }
            GuestEvent::Closed => {
                if g.returning && !btm_busy {
                    let mut fx = self.end_session();
                    fx.extend(self.end_rejoin());
                    self.notice = Some("The host closed the room.".into());
                    return fx;
                }
                if btm_busy || g.phase == GuestPhase::Launched {
                    return Vec::new();
                }
                let fx = self.end_session();
                self.notice = Some("The host closed the room.".into());
                fx
            }
            GuestEvent::Launch { slot, invite, lan } => {
                let (Some(net), Some(game_dir)) = (g.net, game_dir) else {
                    return Vec::new();
                };
                let btm = g.build.program.clone();
                if !g.view.is_mods_ready() {
                    let why = "the host started before the room's mods were here";
                    let mut fx = vec![Effect::Send(vec![g.view.leave_because(Some(why.into()))])];
                    fx.extend(self.end_session());
                    self.notice = Some(
                        "Not starting btm: the host started before you had the room's mods.".into(),
                    );
                    return fx;
                }
                // btm would connect wherever the invite points, so a host could aim it at the
                // guest's own network
                let host_addr = invite_addr(&invite);
                if !host_addr.is_some_and(|a| usable_peer(a, net.loopback)) {
                    let why = match host_addr {
                        Some(a) => format!("its address {a} isn't a public one"),
                        None => "its invite code can't be read".into(),
                    };
                    let told = format!("btm wasn't started with this host: {why}");
                    let mut fx = vec![Effect::Send(vec![g.view.leave_because(Some(told))])];
                    fx.extend(self.end_session());
                    self.notice = Some(format!("Not starting btm with this host: {why}."));
                    return fx;
                }
                let near_invite = lan
                    .filter(|a| host_addr.is_some_and(|h| is_near(&net, h, *a)))
                    .and_then(|a| lan_invite(&invite, a));
                let net_out = match run_dir(&config_dir, g.view.game()) {
                    Ok(dir) => dir,
                    Err(e) => {
                        let fx = self.end_session();
                        self.notice = Some(e.to_string());
                        return fx;
                    }
                };
                g.phase = GuestPhase::Launched;
                let mut launch = GuestLaunch {
                    btm,
                    game_dir,
                    port: net.port,
                    slot,
                    mods,
                    name,
                    net_out,
                    invite,
                    rejoin: false,
                    watch: g.view.is_watching(),
                };
                if let Some(near) = near_invite {
                    g.fallback = Some(launch.clone());
                    launch.invite = near;
                }
                g.launch = Some(launch.clone());
                let token = g.token;
                self.btm = BtmState::Starting;
                self.kill_requested = false;
                self.left = None;
                self.page = Page::Match;
                vec![Effect::StartGuest { token, launch }]
            }
            GuestEvent::Chat(line) => match line.suggests {
                Some(Suggestion::Mod(d)) => self.find([d]).into_iter().collect(),
                _ => Vec::new(),
            },
            GuestEvent::RoomChanged => Vec::new(),
        }
    }

    fn tick(&mut self, now: u64) -> Vec<Effect> {
        self.now = now;
        self.ticks += 1;
        self.board.prune(now);
        let mut fx = Vec::new();
        let name = self.settings.name.clone();
        let mut gave_up = None;
        if let Session::Guest(g) = &mut self.session {
            let watching = g.view.is_watching();
            match g.phase {
                GuestPhase::Joining { sent_at, tries } if now >= sent_at + JOIN_RESEND => {
                    if tries >= JOIN_TRIES {
                        gave_up = Some("The host didn't answer.");
                    } else {
                        let btm = g.build.build.wire();
                        let again = if watching {
                            g.view.watch(&name, &btm)
                        } else {
                            g.view.join(&name, &btm)
                        };
                        fx.push(Effect::Send(vec![again]));
                        g.phase = GuestPhase::Joining {
                            sent_at: now,
                            tries: tries + 1,
                        };
                    }
                }
                GuestPhase::Waiting { since } if now >= since + WAIT_MAX => {
                    gave_up = Some("The host didn't accept you in time.");
                }
                GuestPhase::Seated if now >= g.ready_sent_at + READY_RESEND => {
                    if let Some(again) = g.view.ready_again() {
                        g.ready_sent_at = now;
                        fx.push(Effect::Send(vec![again]));
                    }
                }
                _ => {}
            }
        }
        let (again, silent) = self.tick_watch();
        fx.extend(again);
        if let Some(why) = gave_up.or(silent) {
            fx.extend(self.leave());
            self.notice = Some(why.into());
        }
        fx.extend(self.tick_rejoin());
        if self.ticks.is_multiple_of(SLOW_TICKS) {
            if matches!(self.connection, Connection::Online(_)) {
                fx.push(Effect::RelayStatus);
            }
            if let Some(token) = self.held_endpoint() {
                fx.push(Effect::QueryOutside { token });
            }
        }
        fx
    }

    /// The token of the endpoint this lobby holds, when it holds one.
    fn held_endpoint(&self) -> Option<u64> {
        match &self.session {
            Session::Host(h) if h.phase == HostPhase::Open => Some(h.token),
            Session::Guest(g)
                if matches!(
                    g.phase,
                    GuestPhase::Joining { .. } | GuestPhase::Waiting { .. } | GuestPhase::Seated
                ) =>
            {
                Some(g.token)
            }
            _ => None,
        }
    }

    fn outside_changed(
        &mut self,
        token: u64,
        outside: Option<Outside>,
        lan: Option<Ipv4Addr>,
    ) -> Vec<Effect> {
        let Some(outside) = outside else {
            return Vec::new();
        };
        match &mut self.session {
            Session::Host(h) if h.token == token => {
                if let (Some(net), Some(room)) = (h.net.as_mut(), h.room.as_mut()) {
                    net.lan = lan;
                    if net.outside == outside {
                        return Vec::new();
                    }
                    net.outside = outside;
                    return send(room.set_invite(invite_code(&outside, &h.secret)));
                }
                Vec::new()
            }
            Session::Guest(g) if g.token == token => match g.net.as_mut() {
                Some(net) if (net.outside.addr, net.lan) != (outside.addr, lan) => {
                    net.outside = outside;
                    net.lan = lan;
                    send(my_addr(&g.view, net).into_iter().collect())
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn btm_started(&mut self, result: Result<(), String>) -> Vec<Effect> {
        match result {
            Ok(()) => {
                self.btm = BtmState::Running;
                let mut fx = vec![Effect::WaitBtm];
                if self.kill_requested {
                    fx.push(Effect::KillBtm);
                    return fx;
                }
                if let Session::Host(h) = &self.session
                    && let Some(room) = &h.room
                    && let Ok(out) = room.launch(h.net.as_ref().and_then(near))
                {
                    fx.insert(0, Effect::Send(out));
                }
                fx
            }
            Err(e) if self.playing_alone => {
                self.btm = BtmState::Idle;
                self.playing_alone = false;
                self.page = Page::Games;
                if !std::mem::take(&mut self.kill_requested) {
                    self.notice = Some(format!("btm could not start: {e}"));
                }
                Vec::new()
            }
            Err(e) => {
                self.btm = BtmState::Idle;
                self.note_match(&Err(e.clone()));
                self.left = None;
                let watched = self.is_watching();
                self.finish(Finished {
                    outcome: None,
                    text: format!("btm could not start: {e}"),
                    code: None,
                    lockstep: None,
                    log: None,
                    watched,
                })
            }
        }
    }

    fn btm_ended(&mut self, result: Result<Ended, String>) -> Vec<Effect> {
        // the same outside IP and /24 don't prove one network: two homes behind a carrier's NAT
        // can share both
        if let Session::Guest(g) = &mut self.session
            && let Some(launch) = g.fallback.take()
            && !self.kill_requested
            && matches!(&result, Ok(e) if e.outcome == Outcome::NeverStarted)
        {
            g.launch = Some(launch.clone());
            self.btm = BtmState::Starting;
            return vec![Effect::RestartGuest(launch)];
        }
        self.btm = BtmState::Idle;
        let recent = self.note_match(&result);
        if self.playing_alone {
            let mut fx = self.single_ended(result);
            fx.extend(recent);
            return fx;
        }
        self.kill_requested = false;
        let left = self.left.take();
        let kept = self.note_drop(&result);
        let watched = self.is_watching();
        let returning = matches!(&self.session, Session::Guest(g) if g.returning);
        let finished = match result {
            Ok(e) if e.outcome == Outcome::Stopped && left.is_some() => {
                let (name, why) = left.unwrap_or_default();
                Finished {
                    outcome: Some(e.outcome),
                    text: format!("The match never started: {name}'s btm didn't join."),
                    code: e.code,
                    lockstep: e.lockstep.or(why),
                    log: e.log,
                    watched,
                }
            }
            Ok(e) => Finished {
                outcome: Some(e.outcome),
                text: match e.outcome {
                    Outcome::NeverStarted if returning => {
                        "You couldn't come back into the match.".into()
                    }
                    Outcome::NeverStarted | Outcome::Error if watched => {
                        "You couldn't watch the match.".into()
                    }
                    Outcome::Finished | Outcome::Stopped if watched => {
                        "You stopped watching.".into()
                    }
                    outcome => outcome.text(),
                },
                code: e.code,
                lockstep: e.lockstep,
                log: e.log,
                watched,
            },
            Err(e) => Finished {
                outcome: None,
                text: format!("Lost track of btm: {e}"),
                code: None,
                lockstep: None,
                log: None,
                watched,
            },
        };
        let mut fx = self.finish(finished);
        fx.extend(kept);
        fx.extend(recent);
        fx
    }

    /// Shows the outcome and tells the others what they need to know.
    fn finish(&mut self, finished: Finished) -> Vec<Effect> {
        let mut fx = Vec::new();
        match &mut self.session {
            Session::Host(h) => {
                if let Some(room) = h.room.as_mut() {
                    fx.extend(send(room.close()));
                    fx.push(Effect::CloseListing);
                }
            }
            Session::Guest(g) => {
                // the match never began for this guest, so the host's btm would wait forever
                let never_played = matches!(
                    finished.outcome,
                    None | Some(Outcome::Error) | Some(Outcome::NeverStarted)
                );
                // a watcher's `leave` makes room for another
                if g.view.is_watching() {
                    fx.push(Effect::Send(vec![g.view.leave()]));
                } else if never_played && !g.returning {
                    // the others play on: a `leave` would have the host stop its btm
                    fx.push(Effect::Send(vec![
                        g.view.leave_because(Some(why_never_played(&finished))),
                    ]));
                }
            }
            Session::None => {}
        }
        fx.extend(self.end_session());
        self.outcome = Some(finished);
        self.page = Page::Outcome;
        fx
    }
}

fn local_path(text: &str) -> Option<PathBuf> {
    let t = text.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

fn send(out: Vec<Outgoing>) -> Vec<Effect> {
    if out.is_empty() {
        Vec::new()
    } else {
        vec![Effect::Send(out)]
    }
}

/// The messages a room change produced, and the listing when it changed.
fn host_changes(room: Option<&Room>, before: ListingContent, out: Vec<Outgoing>) -> Vec<Effect> {
    let mut fx = send(out);
    if let Some(room) = room {
        let after = room.listing();
        if after != before {
            fx.push(Effect::UpdateListing(after));
        }
    }
    fx
}

/// Whether this lobby, or its btm, may send to an address a peer gave: outside loopback mode
/// only a public unicast one with a port, since anything else would let the peer aim the
/// packets at this player's own machine or network.
fn usable_peer(addr: SocketAddrV4, loopback: bool) -> bool {
    addr.port() != 0 && (loopback || lobby_net::is_public(*addr.ip()))
}

/// Where guests behind this host's router find it; loopback peers use the invite as it is.
fn near(net: &NetInfo) -> Option<Near> {
    let lan = net.lan.filter(|_| !net.loopback)?;
    Some(Near {
        outside: *net.outside.addr.ip(),
        lan: SocketAddrV4::new(lan, net.port),
    })
}

/// A guest's `addr`. Its LAN address goes only to a host that names the same outside IP.
fn my_addr(view: &GuestView, net: &NetInfo) -> Option<Outgoing> {
    let host = view.invite().and_then(invite_addr);
    let lan = near(net)
        .filter(|n| host.is_some_and(|h| *h.ip() == n.outside))
        .map(|n| n.lan);
    view.set_addr(&net.outside.addr.to_string(), lan)
}

/// Whether to send to `lan`, the address on this machine's network that a peer at `peer` gave.
/// Each side knows the other's outside address, so a matching one proves little: this keeps to
/// unprivileged ports of other machines in this one's own /24, and a peer could still name those.
fn is_near(net: &NetInfo, peer: SocketAddrV4, lan: SocketAddrV4) -> bool {
    let Some(me) = net.lan.filter(|_| !net.loopback) else {
        return false;
    };
    peer.ip() == net.outside.addr.ip()
        && lan.port() >= 1024
        && lan.ip().is_private()
        && *lan.ip() != me
        && lan.ip().octets()[..3] == me.octets()[..3]
}

/// What a guest tells the host. Only btm's line on a failed join is passed on: other errors can
/// name paths on this machine.
fn why_never_played(f: &Finished) -> String {
    match (f.outcome, &f.lockstep) {
        (Some(Outcome::NeverStarted), Some(l)) => l.trim().to_string(),
        (Some(o), _) => o.text(),
        (None, _) => "btm could not start".into(),
    }
}

/// Where the host punches to: each guest's address, if [`usable_peer`], and its LAN address, if
/// [`is_near`], so that the host's own firewall lets the guest's btm in.
fn punch_targets(plan: &LaunchPlan, net: &NetInfo) -> Vec<SocketAddr> {
    let mut targets = Vec::new();
    for p in &plan.players {
        let Some(addr) = p.addr.as_ref().and_then(|a| a.parse().ok()) else {
            continue;
        };
        if usable_peer(addr, net.loopback) {
            targets.push(SocketAddr::V4(addr));
        }
        targets.extend(p.lan.filter(|a| is_near(net, addr, *a)).map(SocketAddr::V4));
    }
    targets
}

const MODS_FIRST: &str = "Mods are still downloading: wait, or cancel them on the Mods page.";

#[allow(clippy::too_many_arguments)]
fn host_launch(
    plan: &LaunchPlan,
    btm: PathBuf,
    game_dir: PathBuf,
    net: NetInfo,
    secret: Secret,
    mods: ModSet,
    name: String,
    net_out: PathBuf,
) -> HostLaunch {
    HostLaunch {
        watch: None,
        btm,
        game_dir,
        port: net.port,
        advertise: *net.outside.addr.ip(),
        secret,
        map: plan.map.clone(),
        seats: plan
            .players
            .iter()
            .map(|p| lobby_net::Seat {
                side: match p.side {
                    Side::Arm => lobby_net::Side::Arm,
                    Side::Core => lobby_net::Side::Core,
                },
                team: p.team,
                color: p.color,
                rgb: p.rgb.map(|c| c.0),
                ai: p.kind == PlayerKind::Ai,
                computer: p.computer.as_ref().map(|c| lobby_net::Computer {
                    digest: c.digest.to_string(),
                    name: c.name.clone(),
                }),
            })
            .collect(),
        commander_death: plan.commander_death,
        options: None,
        mods,
        name: clean_name(&name),
        net_out,
        rejoin_secs: None,
    }
}

fn btm_options(o: &MatchOptions) -> lobby_net::MatchOptions {
    lobby_net::MatchOptions {
        random_starts: o.random_starts,
        mapped: o.mapped,
        sight: match o.sight {
            Sight::True => lobby_net::Sight::True,
            Sight::Circular => lobby_net::Sight::Circular,
            Sight::Permanent => lobby_net::Sight::Permanent,
        },
        difficulty: match o.difficulty {
            Difficulty::Easy => lobby_net::Difficulty::Easy,
            Difficulty::Medium => lobby_net::Difficulty::Medium,
            Difficulty::Hard => lobby_net::Difficulty::Hard,
        },
        metal: o.metal,
        energy: o.energy,
    }
}

/// The start of an npub, for keys with no name.
pub fn short_npub(pk: &PublicKey) -> String {
    let n = npub(pk);
    format!("{}…", n.chars().take(14).collect::<String>())
}
