//! The lobby's mods: the store's, those on the relays, a room's, the download prompt and
//! publishing (docs/DESIGN.md 7).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use crate::builds::Release;
use crate::interfaces::Interfaces;
use lobby_core::comments::{CommentVote, ModComment};
use lobby_core::marks::{MarkChange, ModKey, ModMark, Subject, Vote};
use lobby_core::mods::{
    Digest, GithubRelease, MOD_WORD_MAX, ModDraft, ModListing, ModVersion, PartSources, RoomMod,
    TOPICS_MAX, Topic, base_url, check_mods, check_room_mods, is_mod_id, source_url,
};
use lobby_core::text::clean_text;
use lobby_core::{EventId, PublicKey};

use super::comments::CommentMsg;
use super::profile::Loaded;
use lobby_net::{ModArg, ModSet};

use url::Url;

use super::readme::{Readme, ReadmeMsg};
use super::{BtmChoice, Effect, GuestPhase, HostPhase, Lobby, Page, Session, Sub, Tab, send};
use crate::btm_config::SHADER_SETTINGS;
use crate::conflicts::{self, Conflict};
use crate::fetch::{
    GithubLink, LinkedMod, ModFetch, Progress, PublishRequest, SourceLine, check_pinned,
};
use crate::manifest::{Manifest, PartKind, SettingKind};
use crate::store::InstalledMod;
use crate::units::{bans_as_said, is_ban_mod};

/// Shown wherever mods by keys the player doesn't follow are (docs/DESIGN.md 7.5).
pub const WARNING: &str = "Anyone can publish a mod under any name, including the name of a mod you know. A mod changes the game and runs its code in it. Only install mods from people you trust.";
/// Seconds between two tries of `tick_mods`.
const AGAIN_EVERY: u64 = 20;
pub const NOT_FOLLOWED: &str = "Not from someone you follow";

/// What the store holds.
#[derive(Debug, Clone, PartialEq)]
pub struct ModScan {
    /// Counts up with each scan started, as they can end in another order.
    pub number: u64,
    pub store: PathBuf,
    pub mods: Vec<InstalledMod>,
    /// The commanders of the mods that change them: btm can't start without them.
    pub commanders: HashMap<Digest, BTreeSet<String>>,
    /// Those that came through the download prompt, whether or not they are still there.
    pub downloaded: HashSet<Digest>,
}

/// Work on mods' files that reports as it goes, through `Sub::Mods`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModJob {
    /// Downloads each; `ModMsg::Progress` and `ModMsg::Fetched`.
    Fetch(Vec<ModFetch>),
    /// Finds what to fill in the publish form with; `ModMsg::LinkRead`.
    ReadLink(GithubLink),
    /// Checks a mod before it is published; `ModMsg::Progress` and `ModMsg::Checked`.
    Check(Box<PublishRequest>),
}

/// Work for the outside world about mods.
#[derive(Debug)]
pub enum ModEffect {
    /// Reads the store, once the mod that bans these units is in it; answered by
    /// `ModMsg::Scanned`.
    Scan(Vec<String>),
    /// Asks the relays for the mods of `authors`, and of everyone too if `everyone`; answered by
    /// `ModMsg::Catalog`.
    Catalog {
        token: u64,
        authors: Vec<PublicKey>,
        everyone: bool,
    },
    /// Asks the relays who published these installed mods, and whether that is all they know;
    /// answered by `ModMsg::Publishers`.
    Publishers {
        digests: Vec<Digest>,
        followed: Vec<PublicKey>,
    },
    /// Asks the relays for every version of these mods; answered by `ModMsg::Updates`.
    Updates(Vec<ModKey>),
    /// Asks the relays for the listing and the versions of a mod whose page is open; answered by
    /// `ModMsg::Listing`.
    Listing(ModKey),
    /// Asks the relays who published these; answered by `ModMsg::Found`.
    Find {
        digests: Vec<Digest>,
        followed: Vec<PublicKey>,
    },
    /// Asks the relays what players say of these mods, and whom the friends follow; answered by
    /// `ModMsg::Marks`.
    Marks {
        mods: Vec<Subject>,
        friends: Vec<PublicKey>,
        follows: Vec<PublicKey>,
    },
    /// Says in public that the player downloaded a mod, or votes on it; answered by
    /// `ModMsg::Marked`.
    Mark {
        of: Subject,
        change: MarkChange,
        /// What the lobby last heard that the player says.
        known: Option<ModMark>,
    },
    /// Asks the relays for the comments on a mod, those by `first` before the rest; answered by
    /// `CommentMsg::Read`.
    Comments {
        of: Subject,
        first: Vec<PublicKey>,
    },
    /// Asks the relays for what goes with these comments; answered by `CommentMsg::Details`.
    CommentDetails {
        of: Subject,
        comments: Vec<ModComment>,
        first: Vec<PublicKey>,
    },
    /// Publishes a comment, or a reply to `parent`; answered by `CommentMsg::Posted`.
    Comment {
        of: Subject,
        parent: Option<ModComment>,
        text: String,
    },
    /// Votes on a comment; answered by `CommentMsg::Voted`.
    VoteComment {
        of: Subject,
        on: EventId,
        vote: Option<Vote>,
        /// The player's vote the lobby last heard of.
        known: Option<CommentVote>,
    },
    /// Deletes one of the player's own; answered by `CommentMsg::Removed`.
    RemoveComment {
        of: Subject,
        id: EventId,
    },
    /// Finds every source of these for the download prompt; answered by `ModMsg::LookedUp`.
    LookUp {
        token: u64,
        digests: Vec<Digest>,
        /// The keys whose mods the player picked.
        first: HashMap<Digest, PublicKey>,
        followed: Vec<PublicKey>,
        /// The player's own Blossom servers.
        blossom: Vec<String>,
    },
    Run {
        token: u64,
        job: ModJob,
    },
    /// Deletes these from the store; answered by `ModMsg::Uninstalled`.
    Uninstall(Vec<Digest>),
    /// Answered by `ModMsg::Published`.
    Publish(Box<ModDraft>),
    /// Takes the player's mod of this id down, whose newest known listing is of `last`; answered
    /// by `ModMsg::Withdrawn`.
    Withdraw {
        id: String,
        last: Option<u64>,
    },
    /// Asks a btm which mods it plays; answered by `ModMsg::Support`.
    Support(PathBuf),
    /// Has a btm check a room's mods; answered by `ModMsg::SetChecked`.
    CheckSet(PathBuf, ModSet),
    /// Reads what a release not kept yet publishes of the mods it plays; answered by
    /// `ModMsg::ReleaseMods`.
    ReleaseMods(Release),
    /// Opens a web address in the player's browser.
    OpenLink(Url),
}

/// What happens to the lobby's mods.
#[derive(Debug, Clone)]
pub enum ModMsg {
    /// Shows mods by keys the player doesn't follow too.
    Everyone(bool),
    /// Shows only some of the mods.
    Show(ModFilter),
    /// Shows only the mods with this in their name or description.
    Search(String),
    /// Opens the list at the installed mods, those with a newer version first.
    ShowUpdates,
    /// Turns to a page of the list, counted from 0.
    Page(usize),
    Refresh,
    /// Opens the download prompt for a mod of the list, as this key publishes it.
    Install(Digest, Option<PublicKey>),
    /// Asks whether to uninstall a mod, or takes the question back.
    AskUninstall(Option<Digest>),
    /// Uninstalls the mod asked about.
    Uninstall,
    /// Asks whether to take the player's published mod of this id down, or takes the question back.
    AskWithdraw(Option<String>),
    /// Takes down the mod asked about.
    Withdraw,
    /// Opens the download prompt for the room's missing mods.
    Download,
    /// Starts the download the prompt shows.
    Confirm,
    ClosePrompt,

    /// Adds a mod of the store to the host form or the hosted room.
    /// Puts a mod in the player's game, installing it first when it isn't: by the key it was
    /// picked from.
    Choose(Digest, Option<PublicKey>),
    Add(Digest),
    /// Puts the newest version of a mod of the player's game in its place, or that of every mod
    /// that has one, after the download prompt when any isn't installed.
    Update(Option<Digest>),
    /// Opens the download prompt for the newer version of every installed mod that has one.
    UpdateInstalled,
    Remove(usize),
    MoveUp(usize),
    MoveDown(usize),
    /// Puts the mod at the first place right after the one at the second.
    MoveAfter(usize, usize),
    /// Text typed for a setting that isn't set yet.
    Draft(usize, String, String),
    /// Gives a setting of the mod at this place a value.
    Set(usize, String, String),

    OpenPublish,
    ClosePublish,
    PublishLink(String),
    /// Fills in the form from the link.
    ReadLink,
    /// Shows the field for the mod id.
    PublishChangeId,
    /// Shows the fields to fill in by hand, or the link again.
    PublishByHand(bool),
    PublishUrl(String),
    PublishId(String),
    PublishDescription(String),
    /// Whether the mod to publish is about this.
    PublishTopic(Topic, bool),
    PublishBase(String),
    PublishRepo(String),
    PublishTag(String),
    Publish,

    Readme(ReadmeMsg),
    /// Votes on a mod, or takes the vote back.
    Vote(Subject, Option<Vote>),
    Comment(Subject, CommentMsg),

    Marks {
        mods: Vec<Subject>,
        /// `None` when no relay answered.
        known_to_friends: Option<HashSet<PublicKey>>,
        marks: Vec<ModMark>,
    },
    Marked(MarkChange, Result<ModMark, String>),
    Scanned(Result<ModScan, String>),
    Uninstalled(Result<(), String>),
    Catalog {
        token: u64,
        result: Result<(Vec<ModListing>, Vec<ModVersion>), String>,
    },
    Found {
        digests: Vec<Digest>,
        versions: Vec<ModVersion>,
    },
    Publishers {
        digests: Vec<Digest>,
        /// The versions, and whether every connected relay told all it knows.
        result: Result<(Vec<ModVersion>, bool), String>,
    },
    Updates {
        mods: Vec<ModKey>,
        result: Result<(Vec<ModListing>, Vec<ModVersion>), String>,
    },
    Listing {
        of: ModKey,
        result: Result<(Vec<ModListing>, Vec<ModVersion>), String>,
    },
    LookedUp {
        token: u64,
        result: Result<Vec<ModFetch>, String>,
    },
    Progress {
        token: u64,
        /// `None` while a mod is checked for publishing.
        digest: Option<Digest>,
        progress: Progress,
    },
    Fetched {
        token: u64,
        digest: Digest,
        result: Result<InstalledMod, String>,
    },
    LinkRead {
        token: u64,
        result: Result<Box<LinkedMod>, String>,
    },
    Checked {
        token: u64,
        result: Result<Box<ModDraft>, String>,
    },
    Published(Result<(), String>),
    /// What took the place of the mod's listing.
    Withdrawn(Result<ModListing, String>),
    Support {
        program: PathBuf,
        /// `None` when it plays no mods.
        result: Result<Option<Interfaces>, String>,
    },
    SetChecked {
        program: PathBuf,
        set: ModSet,
        result: SetAnswer,
    },
    ReleaseMods {
        id: String,
        result: Result<Interfaces, String>,
    },
}

/// btm's reason to refuse a room's mods, if it has one; or why it couldn't be asked.
pub type SetAnswer = Result<Result<(), String>, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModState {
    /// Every file is in the store.
    Downloaded,
    Waiting,
    Fetching(Progress),
    Failed(String),
    /// Nobody the relays know of publishes it.
    NoSource,
}

/// A mod in the download prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptMod {
    pub fetch: ModFetch,
    pub state: ModState,
}

impl PromptMod {
    pub fn sources(&self) -> Vec<SourceLine> {
        self.fetch.sources()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptStage {
    LookingUp,
    /// Waiting for the player to say yes.
    Asking,
    Fetching,
    /// Ended with a mod that failed.
    Failed,
}

/// The download prompt (docs/DESIGN.md 7.6).
#[derive(Debug, Clone, PartialEq)]
pub struct ModPrompt {
    token: u64,
    /// The profile it was opened on.
    over: Option<u64>,
    /// The mod goes into the player's game once it is there.
    add: Option<Digest>,
    /// The list, and its name, that takes the place of the game's mods once all of it is there.
    load: Option<(String, Vec<RoomMod>)>,
    /// The mods of the game that newer versions take the place of once all of them are there.
    update: Vec<(Digest, Digest)>,
    /// The mods are of a list, which says itself where each is from.
    listed: bool,
    pub stage: PromptStage,
    pub mods: Vec<PromptMod>,
}

impl ModPrompt {
    /// The mods Download would fetch.
    pub fn to_fetch(&self) -> impl Iterator<Item = &PromptMod> {
        self.mods.iter().filter(|m| m.state == ModState::Waiting)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishStage {
    Editing,
    ReadingLink { token: u64 },
    Checking { token: u64, progress: Progress },
    Publishing,
}

/// The "publish mod" form (docs/DESIGN.md 7.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishForm {
    pub link: String,
    /// What the link led to, until the manifest's URL changes.
    pub linked: Option<LinkedMod>,
    pub by_hand: bool,
    pub url: String,
    pub mod_id: String,
    /// The player typed it, so a link doesn't replace it.
    id_typed: bool,
    pub changes_id: bool,
    pub description: String,
    description_typed: bool,
    /// At most [`TOPICS_MAX`].
    pub topics: Vec<Topic>,
    topics_picked: bool,
    pub base: String,
    /// The player typed a `base`, so it no longer follows the URL.
    base_typed: bool,
    pub repo: String,
    pub tag: String,
    pub stage: PublishStage,
    /// The version and digest the check read.
    checked: Option<(String, Digest)>,
}

impl PublishForm {
    fn new() -> Self {
        Self {
            link: String::new(),
            linked: None,
            by_hand: false,
            url: String::new(),
            mod_id: String::new(),
            id_typed: false,
            changes_id: false,
            description: String::new(),
            description_typed: false,
            topics: Vec::new(),
            topics_picked: false,
            base: String::new(),
            base_typed: false,
            repo: String::new(),
            tag: String::new(),
            stage: PublishStage::Editing,
            checked: None,
        }
    }

    /// Whether there is enough to check: by hand always, so that the check can say what is wrong.
    pub fn can_check(&self) -> bool {
        self.stage == PublishStage::Editing
            && (self.by_hand || self.linked.as_ref().is_some_and(|l| l.missing.is_empty()))
    }

    /// Fills in where `linked` says the mod is.
    fn fill(&mut self, linked: LinkedMod) {
        // a field cleared before this look-up may be filled in again
        self.id_typed &= !self.mod_id.is_empty();
        self.description_typed &= !self.description.is_empty();
        self.url = linked.url.to_string();
        let sources = &linked.sources;
        self.base = sources
            .base
            .as_ref()
            .map(Url::to_string)
            .unwrap_or_default();
        self.base_typed = false;
        let github = sources.github.as_ref();
        self.repo = github.map(GithubRelease::repo).unwrap_or_default();
        self.tag = github.map(|g| g.tag.clone()).unwrap_or_default();
        if !linked.description.is_empty() {
            // the form shows it as the manifest's, so nothing typed before may stand in for it
            self.description = linked.description.clone();
            self.description_typed = false;
        }
        self.linked = Some(linked);
    }

    fn suggest(&mut self, mod_id: String, description: String, topics: Vec<Topic>) {
        if !self.topics_picked {
            self.topics = topics;
        }
        if !self.id_typed {
            self.mod_id = mod_id;
        }
        if !self.description_typed {
            self.description = description;
        }
    }

    fn request(&self) -> Result<PublishRequest, String> {
        let url = source_url(self.url.trim()).ok_or("Enter the https:// URL of the manifest.")?;
        check_pinned(&url)?;
        let mod_id = self.mod_id.trim().to_string();
        if !is_mod_id(&mod_id) {
            return Err("A mod id is 1 to 64 of a-z, 0-9, _ and -.".into());
        }
        let base = match self.base.trim() {
            "" => None,
            b => {
                let base = base_url(b).ok_or("The folder must be an https:// URL ending in /.")?;
                check_pinned(&base)?;
                Some(base)
            }
        };
        let github = match (self.repo.trim(), self.tag.trim()) {
            ("", "") => None,
            (repo, tag) => Some(
                GithubRelease::new(repo, tag)
                    .ok_or("A GitHub release is owner/repo and a tag, or neither.")?,
            ),
        };
        Ok(PublishRequest {
            url,
            mod_id,
            description: self.description.trim().to_string(),
            topics: self.topics.clone(),
            sources: PartSources {
                base,
                github,
                parts: Vec::new(),
            },
        })
    }
}

/// A mod the player published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnMod {
    pub id: String,
    /// Its name and version, for showing.
    pub title: String,
    pub description: String,
    pub topics: Vec<Topic>,
    /// The player took it down.
    pub is_withdrawn: bool,
}

/// A mod id made of a name, empty when nothing of the name can be in one.
fn id_from(name: &str) -> String {
    let words = name
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty());
    let mut id = words.collect::<Vec<_>>().join("-").to_ascii_lowercase();
    id.truncate(MOD_WORD_MAX);
    id.trim_end_matches('-').to_string()
}

/// A mod as a screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModLabel {
    pub digest: Digest,
    pub name: String,
    pub version: String,
    /// `None` when no version event for it is known.
    pub author: Option<PublicKey>,
    /// A key the player follows, or the player, publishes it.
    pub followed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    Installed,
    Install,
    /// The store has another version of this mod.
    Update,
}

/// How many copies of one version of a mod nobody publishes a game can choose from.
const COPIES_OFFERED: usize = 3;

/// Which mods the list shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ModFilter {
    #[default]
    All,
    /// Those of the store, whoever published them.
    Installed,
    Topic(Topic),
}

/// A mod of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModRow {
    pub label: ModLabel,
    /// The mod through all its versions, when its author published it as one.
    pub key: Option<ModKey>,
    pub description: String,
    pub topics: Vec<Topic>,
    pub offer: Offer,
    /// The installed mods this row stands for, when it isn't in the list itself.
    pub copies: Vec<Digest>,
    /// The README of its listing.
    pub readme: Option<Arc<str>>,
}

/// A setting of a mod in a room.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingRow {
    pub name: String,
    pub kind: SettingKind,
    /// The value it has in the room, or for this player.
    pub value: String,
    /// Each player picks it for itself, and the room says nothing of it.
    pub own: bool,
    /// What is typed for it, when that isn't set yet.
    pub draft: Option<String>,
}

/// A mod of the host form or a room, in load order.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomModRow {
    pub label: ModLabel,
    pub description: String,
    pub installed: bool,
    /// The newest version, when this player can put it in this one's place.
    pub newer: Option<ModLabel>,
    pub settings: Vec<SettingRow>,
}

/// What the lobby knows about mods.
#[derive(Debug, Default)]
pub(super) struct Mods {
    store: Option<PathBuf>,
    pub(super) installed: Vec<InstalledMod>,
    commanders: HashMap<Digest, BTreeSet<String>>,
    /// Those that came through the download prompt.
    downloaded: HashSet<Digest>,
    /// The store has been read since the room's mods last changed.
    fresh: bool,
    problem: Option<String>,
    everyone: bool,
    filter: ModFilter,
    search: String,
    page: usize,
    /// The mod the player is asked about before it is uninstalled.
    uninstalling: Option<Digest>,
    /// The id of the published mod the player is asked about before it is taken down.
    pub(super) withdrawing: Option<String>,
    /// The id of the published mod that is being taken down.
    taking_down: Option<String>,
    pub(super) listings: Vec<ModListing>,
    pub(super) listed: Vec<ModVersion>,
    /// The relays have been asked for the player's own mods, and answered.
    own_known: bool,
    /// The catalog query waited for; answers to older ones are dropped.
    fetching: Option<u64>,
    /// Who published a digest, for those asked about.
    found: HashMap<Digest, Vec<ModVersion>>,
    pub(super) prompt: Option<ModPrompt>,
    publish: Option<PublishForm>,
    /// The list shows in place of the form, which keeps what was typed.
    publish_aside: bool,
    /// The mod page open over the mods page, or over the mods of the room or the host form.
    pub(super) readme: Option<Readme>,
    drafts: HashMap<(Digest, String), String>,
    /// The number of the newest scan heard of.
    scan: u64,
    support: Option<(PathBuf, Result<Option<Interfaces>, String>)>,
    /// What the room's btm says of these mods.
    checked: Option<(PathBuf, ModSet, SetAnswer)>,
    checking: Option<(PathBuf, ModSet)>,
    /// What releases not kept publish, `None` while asked.
    releases: HashMap<String, Option<Result<Interfaces, String>>>,
    /// When `tick_mods` next says or asks something again.
    again_at: u64,
}

impl Lobby {
    /// A digest's mod, when the store has all of it.
    pub fn installed_mod(&self, d: &Digest) -> Option<&InstalledMod> {
        self.mods.installed.iter().find(|m| m.digest == *d)
    }

    /// Every mod the store has all of, apart from lists of banned units.
    pub fn installed_mods(&self) -> Vec<ModLabel> {
        let mods = self.mods.installed.iter();
        mods.filter(|m| !is_ban_mod(&m.manifest))
            .map(|m| self.mod_label(&m.digest))
            .collect()
    }

    /// The mods of the store that aren't in the list: by keys the player doesn't follow, or
    /// published by nobody the relays know of. The latter share a row by name, or a modder's own
    /// builds would fill the list.
    pub(super) fn unlisted_mods(&self) -> Vec<ModRow> {
        self.unlisted_mods_but(&HashSet::new())
    }

    /// The same without those of `but`, which another row stands for.
    pub(super) fn unlisted_mods_but(&self, but: &HashSet<Digest>) -> Vec<ModRow> {
        let listed = self.all_with_versions(self.all_mod_rows().iter().map(|r| r.label.digest));
        let known: HashSet<Digest> = self.known_versions().map(|v| v.digest).collect();
        let mut rows: Vec<ModRow> = Vec::new();
        // where the row of a name is, for the copies nobody is known to publish
        let mut unknown: HashMap<String, usize> = HashMap::new();
        let mut taken = but.clone();
        for label in self.installed_mods() {
            if listed.contains(&label.digest) || taken.contains(&label.digest) {
                continue;
            }
            let copies =
                if known.contains(&label.digest) || self.mods.downloaded.contains(&label.digest) {
                    let mut all = self.with_versions(&label.digest);
                    all.retain(|d| self.installed_mod(d).is_some() && !but.contains(d));
                    taken.extend(all.iter().copied());
                    all
                } else {
                    let at = *unknown
                        .entry(label.name.to_lowercase())
                        .or_insert(rows.len());
                    if let Some(row) = rows.get_mut(at) {
                        row.copies.push(label.digest);
                        continue;
                    }
                    vec![label.digest]
                };
            let mut versions = self.known_versions();
            let key = versions
                .find(|v| v.digest == label.digest && Some(v.author) == label.author)
                .and_then(|v| Some((v.author, v.mod_id.clone()?)))
                .map(|(author, id)| ModKey { author, id });
            // the list may only hide its author
            let mut listings = self.mods.listings.iter();
            let readme = listings
                .find(|l| key.as_ref().is_some_and(|k| *k == ModKey::from(*l)))
                .and_then(|l| l.readme.clone());
            rows.push(ModRow {
                description: self
                    .installed_mod(&label.digest)
                    .map_or_else(String::new, |m| {
                        clean_text(&m.manifest.description, lobby_core::mods::DESCRIPTION_MAX)
                    }),
                key,
                label,
                topics: Vec::new(),
                offer: Offer::Installed,
                copies,
                readme,
            });
        }
        rows
    }

    /// The installed mods to choose from for a game. Of copies with one name and version that
    /// nobody publishes, such as builds of a mod being made, only the newest few.
    pub fn mods_to_add(&self) -> Vec<ModLabel> {
        let mut seen: HashMap<(String, String), usize> = HashMap::new();
        let mut mods = self.installed_mods();
        mods.retain(|l| {
            !self.is_local(&l.digest) || {
                let version = (l.name.to_lowercase(), l.version.clone());
                let n = seen.entry(version).or_default();
                *n += 1;
                *n <= COPIES_OFFERED
            }
        });
        mods
    }

    /// What goes when this mod is uninstalled: its other versions by its author, or, when nobody
    /// is known to publish it, the copies that share its row.
    pub(super) fn to_uninstall(&self, d: &Digest) -> Vec<Digest> {
        let here = |d: &Digest| self.installed_mod(d).is_some();
        let known = self.known_versions().any(|v| v.digest == *d);
        if known || self.mods.downloaded.contains(d) {
            let mut all = self.with_versions(d);
            all.retain(here);
            return all;
        }
        let mut rows = self.unlisted_mods().into_iter();
        let mut all = rows
            .find(|r| r.copies.contains(d))
            .map_or_else(|| vec![*d], |r| r.copies);
        all.retain(here);
        // the rest can go while one is played with
        let used = self.room_mods().unwrap_or_default();
        let unused = |d: &Digest| !used.iter().any(|m| m.digest == *d);
        if all.iter().any(unused) {
            all.retain(unused);
        }
        all
    }

    /// The versions of these mods, each once, the newest copy's first.
    pub fn versions_among(&self, copies: &[Digest]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for m in copies.iter().filter_map(|d| self.installed_mod(d)) {
            let v = clean_text(&m.manifest.version, 32);
            if !out.contains(&v) {
                out.push(v);
            }
        }
        out
    }

    /// Every mod version the lobby has heard of: from the list, the open profile and the relays'
    /// answers about single digests and newer versions.
    pub(super) fn known_versions(&self) -> impl Iterator<Item = &ModVersion> {
        let profile = match self.profile().map(|p| &p.mods) {
            Some(Loaded::Ready((_, versions))) => &versions[..],
            _ => &[],
        };
        let found = self.mods.found.values().flatten();
        let newer = &self.updates.versions;
        let all = self.mods.listed.iter().chain(profile);
        all.chain(found).chain(newer)
    }

    /// Whether the store has been read since the start.
    pub(super) fn has_scanned_mods(&self) -> bool {
        self.mods.store.is_some()
    }

    /// A mod with the other versions of it the lobby knows its author published.
    pub(super) fn with_versions(&self, d: &Digest) -> Vec<Digest> {
        let mut out = vec![*d];
        for v in self
            .known_versions()
            .filter(|v| v.digest == *d && v.mod_id.is_some())
        {
            let same = |o: &&ModVersion| o.author == v.author && o.mod_id == v.mod_id;
            out.extend(self.known_versions().filter(same).map(|o| o.digest));
        }
        out.sort();
        out.dedup();
        out
    }

    /// What `with_versions` gives for any of these mods, together.
    fn all_with_versions(&self, mods: impl Iterator<Item = Digest>) -> HashSet<Digest> {
        let mut out: HashSet<Digest> = mods.collect();
        let named: HashSet<(PublicKey, &str)> = self
            .known_versions()
            .filter(|v| out.contains(&v.digest))
            .filter_map(|v| Some((v.author, v.mod_id.as_deref()?)))
            .collect();
        let others = self.known_versions().filter(|v| {
            let id = v.mod_id.as_deref();
            id.is_some_and(|id| named.contains(&(v.author, id)))
        });
        out.extend(others.map(|v| v.digest));
        out
    }

    /// Whether the relays have said that nobody publishes this mod.
    pub fn is_unpublished(&self, d: &Digest) -> bool {
        self.mods.found.get(d).is_some_and(Vec::is_empty)
            && !self.known_versions().any(|v| v.digest == *d)
    }

    /// Whether a mod is the player's own copy of what nobody publishes, such as a build of a mod
    /// being made, and so not from a stranger.
    pub fn is_local(&self, d: &Digest) -> bool {
        self.installed_mod(d).is_some()
            && self.is_unpublished(d)
            && !self.mods.downloaded.contains(d)
    }

    /// Asks who published the installed mods that nothing is known of yet.
    pub(super) fn find_installed(&self) -> Option<Effect> {
        if !matches!(self.connection, super::Connection::Online(_)) {
            return None;
        }
        let known: HashSet<Digest> = self.known_versions().map(|v| v.digest).collect();
        let mods = self.installed_mods().into_iter().map(|l| l.digest);
        let mods = mods.filter(|d| !self.updates.is_asking(d));
        self.find(mods.filter(|d| !known.contains(d) && !self.mods.found.contains_key(d)))
    }

    /// The mod the player is asked about, and whether anyone publishes it, so that it can be
    /// downloaded again: `None` until the relays have said, for every copy that would go.
    pub fn uninstalling(&self) -> Option<(Digest, Option<bool>)> {
        let d = self.mods.uninstalling?;
        let same = || self.known_versions().filter(|v| v.digest == d);
        // the lists have none that was taken down
        let again = same().any(|v| !self.is_of_withdrawn(v));
        let asked = || {
            let mut all = self.to_uninstall(&d).into_iter().chain([d]);
            all.all(|d| self.mods.found.contains_key(&d))
        };
        let known = same().next().is_some() || asked();
        Some((d, known.then_some(again)))
    }

    /// How many installed versions go when this mod is uninstalled.
    pub fn uninstalls(&self, d: &Digest) -> usize {
        self.to_uninstall(d).len()
    }

    /// How many installed mods would go with the one the player is asked about.
    pub fn uninstall_count(&self) -> usize {
        let d = self.mods.uninstalling.as_ref();
        d.map_or(0, |d| self.to_uninstall(d).len())
    }

    /// Whether the player can say yes now. Copies share a row by their name alone, so several go
    /// only once it is known that none of them is someone's published mod.
    pub fn can_uninstall(&self) -> bool {
        let answer = self.uninstalling();
        answer.is_some_and(|(_, known)| known.is_some() || self.uninstall_count() < 2)
    }

    fn ask_uninstall(&mut self, d: Option<Digest>) -> Vec<Effect> {
        self.mods.uninstalling = d;
        self.mods.withdrawing = None;
        let online = matches!(self.connection, super::Connection::Online(_));
        match self.uninstalling() {
            Some((d, None)) if online => {
                let all = self.to_uninstall(&d).into_iter().chain([d]);
                let all: BTreeSet<Digest> = all.collect();
                self.find(all).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    fn uninstall(&mut self) -> Vec<Effect> {
        if self.mods.uninstalling.is_some() && !self.can_uninstall() {
            return Vec::new();
        }
        let Some(d) = self.mods.uninstalling.take() else {
            return Vec::new();
        };
        // a download counts files as there that this could delete
        if self.is_downloading_mods() || self.is_publishing_mod() {
            return self.fail("Wait until the lobby has finished with the other mod.");
        }
        let all = self.to_uninstall(&d);
        if all.is_empty() {
            return self.fail("That mod isn't installed any more.");
        }
        let used = |m: &RoomMod| all.contains(&m.digest);
        if self.room_mods().is_some_and(|mods| mods.iter().any(used)) {
            return self.fail("Your game plays with this mod. Remove it there first.");
        }
        vec![Effect::Mods(ModEffect::Uninstall(all))]
    }

    /// The newest listing the lobby has heard of for a mod.
    pub(super) fn newest_listing(&self, author: &PublicKey, id: &str) -> Option<&ModListing> {
        let known = self.mods.listings.iter().chain(&self.updates.listings);
        known
            .filter(|l| l.author == *author && l.mod_id == id)
            .max_by_key(|l| (l.created_at, l.latest.is_none()))
    }

    /// Whether the author of a mod took it down, as far as the lobby has heard.
    fn is_withdrawn(&self, author: &PublicKey, id: &str) -> bool {
        let newest = self.newest_listing(author, id);
        newest.is_some_and(|l| l.latest.is_none())
    }

    pub(super) fn is_of_withdrawn(&self, v: &ModVersion) -> bool {
        let id = v.mod_id.as_deref();
        id.is_some_and(|id| self.is_withdrawn(&v.author, id))
    }

    /// The id of a mod that the player can take down: one they published themselves. Not while
    /// they choose mods for a game, as with uninstalling.
    pub fn can_withdraw(&self, r: &ModRow) -> Option<String> {
        let key = r.key.as_ref().filter(|k| k.author == self.me)?;
        if self.can_edit_mods() {
            return None;
        }
        (!self.is_withdrawn(&key.author, &key.id)).then(|| key.id.clone())
    }

    /// The id of the player's mod they are asked about before it is taken down.
    pub fn withdrawing(&self) -> Option<&str> {
        self.mods.withdrawing.as_deref()
    }

    /// The id of the player's mod that is being taken down.
    pub fn taking_down(&self) -> Option<&str> {
        self.mods.taking_down.as_deref()
    }

    fn withdraw_mod(&mut self) -> Vec<Effect> {
        let Some(id) = self.mods.withdrawing.take() else {
            return Vec::new();
        };
        // the mod could be the one being published
        if self.is_publishing_mod() {
            return self.fail("Wait until the lobby has finished with the other mod.");
        }
        let listing = self.newest_listing(&self.me, &id);
        let last = listing.map(|l| l.created_at);
        self.mods.taking_down = Some(id.clone());
        vec![Effect::Mods(ModEffect::Withdraw { id, last })]
    }

    /// The player's mod was taken down: no list has it, whether or not the relays answer again.
    fn withdrawn(&mut self, gone: ModListing) {
        let add = |listings: &mut Vec<ModListing>| {
            let before = std::mem::take(listings);
            *listings = ModListing::newest(before.into_iter().chain([gone.clone()]));
        };
        add(&mut self.mods.listings);
        add(&mut self.updates.listings);
        for p in &mut self.trail.profiles {
            if let Loaded::Ready((listings, _)) = &mut p.mods {
                add(listings);
            }
        }
        self.settle_updates();
        self.close_page_of(&ModKey::from(&gone));
    }

    /// Why the store can't be read.
    pub fn mods_problem(&self) -> Option<&str> {
        self.mods.problem.as_deref()
    }

    pub fn shows_everyones_mods(&self) -> bool {
        self.mods.everyone
    }

    pub fn is_fetching_mods(&self) -> bool {
        self.mods.fetching.is_some()
    }

    pub(super) fn is_downloading_mods(&self) -> bool {
        let p = self.mods.prompt.as_ref();
        p.is_some_and(|p| p.stage == PromptStage::Fetching)
    }

    /// Whether a mod is being read, checked, published or taken down.
    pub(super) fn is_publishing_mod(&self) -> bool {
        let f = self.mods.publish.as_ref();
        self.mods.taking_down.is_some() || f.is_some_and(|f| f.stage != PublishStage::Editing)
    }

    /// The download prompt, on the pages it opens over.
    pub fn mod_prompt(&self) -> Option<&ModPrompt> {
        let shown = |p: &&ModPrompt| match p.over.filter(|t| self.has_profile(*t)) {
            Some(token) => self.profile().is_some_and(|p| p.token == token),
            None => {
                // a pack is also loaded, and mods updated, in the form on the games page
                matches!(self.page, Page::Mods | Page::Room)
                    || self.page == Page::Games && (p.load.is_some() || !p.update.is_empty())
            }
        };
        self.mods.prompt.as_ref().filter(shown)
    }

    pub(super) fn is_prompt_over_profile(&self) -> bool {
        let over = self.mods.prompt.as_ref().and_then(|p| p.over);
        over.is_some_and(|token| self.has_profile(token))
    }

    pub fn publish_form(&self) -> Option<&PublishForm> {
        let form = self.mods.publish.as_ref();
        form.filter(|_| !self.mods.publish_aside)
    }

    /// The player's mod that the form would update.
    pub fn publish_updates(&self) -> Option<OwnMod> {
        let id = self.mods.publish.as_ref()?.mod_id.trim();
        self.own_mod(|own, _| own == id)
    }

    /// Warns that the linked mod has the version number of another one the player published.
    pub fn publish_warning(&self) -> Option<String> {
        let form = self.mods.publish.as_ref()?;
        let linked = form.linked.as_ref()?;
        self.repeated_version(form.mod_id.trim(), &linked.version, &linked.digest)
    }

    fn repeated_version(&self, id: &str, version: &str, digest: &Digest) -> Option<String> {
        let same = self.mods.listed.iter().filter(|v| {
            v.author == self.me && v.mod_id.as_deref() == Some(id) && v.version == version
        });
        let last = same.max_by_key(|v| (v.created_at, v.id))?;
        (last.digest != *digest).then(|| {
            format!(
                "Warning: version {} already published. Raise \"version\" in mod.json.",
                last.shown_version()
            )
        })
    }

    /// Whether the relays have said which mods the player published.
    pub fn knows_own_mods(&self) -> bool {
        self.mods.own_known
    }

    /// The player's mod whose id and name `which` takes, as its newest version has it. One that
    /// they took down only when there is no other.
    fn own_mod(&self, which: impl Fn(&str, &str) -> bool) -> Option<OwnMod> {
        let versions = self.mods.listed.iter().filter(|v| v.author == self.me);
        let version = versions
            .filter_map(|v| Some((v, v.mod_id.as_deref()?)))
            .filter(|(v, id)| which(id, &v.name))
            .map(|(v, id)| (!self.is_of_withdrawn(v), v, id))
            .max_by_key(|(is_listed, v, _)| (*is_listed, v.created_at, v.id))
            .map(|(is_listed, v, id)| OwnMod {
                id: id.to_string(),
                title: format!("{} {}", v.shown_name(), v.shown_version()),
                description: v.description.clone(),
                topics: v.topics.clone(),
                is_withdrawn: !is_listed,
            });
        // the relays may have lost the versions
        let listed = || {
            let mut own = self.mods.listings.iter().filter(|l| l.author == self.me);
            let l = own.find(|l| l.latest.is_some() && which(&l.mod_id, &l.name))?;
            Some(OwnMod {
                id: l.mod_id.clone(),
                title: l.shown_name(),
                description: String::new(),
                topics: Vec::new(),
                is_withdrawn: false,
            })
        };
        match version {
            Some(v) if v.is_withdrawn => listed().or(Some(v)),
            Some(v) => Some(v),
            None => listed(),
        }
    }

    /// Whether the player vouches for a key's mods: a key it follows, or its own.
    pub(super) fn follows_author(&self, pk: &PublicKey) -> bool {
        *pk == self.me || self.is_following(pk)
    }

    pub(super) fn followed_authors(&self) -> Vec<PublicKey> {
        let mut keys = self.follows.clone();
        if !keys.contains(&self.me) {
            keys.push(self.me);
        }
        keys
    }

    /// The version events known for a digest, those by followed keys first, then the oldest.
    fn versions_of(&self, d: &Digest) -> Vec<&ModVersion> {
        let found = self.mods.found.get(d).into_iter().flatten();
        let mut out: Vec<&ModVersion> = found
            .chain(self.mods.listed.iter().filter(|v| v.digest == *d))
            .collect();
        out.sort_by_key(|v| (!self.follows_author(&v.author), v.created_at, v.id));
        out
    }

    /// How a mod is shown. The name is the manifest's own once it is in the store, before that
    /// what its publisher says.
    pub fn mod_label(&self, d: &Digest) -> ModLabel {
        let first = self.versions_of(d).first().copied();
        let (name, version) = match (self.installed_mod(d), first) {
            (Some(m), _) => (
                clean_text(&m.manifest.name, 64),
                clean_text(&m.manifest.version, 32),
            ),
            (None, Some(v)) => (v.shown_name(), v.shown_version()),
            (None, None) => (format!("Unknown mod {}", d.short()), String::new()),
        };
        ModLabel {
            digest: *d,
            name,
            version,
            author: first.map(|v| v.author),
            followed: first.is_some_and(|v| self.follows_author(&v.author)),
        }
    }

    /// How the prompt shows a mod: by the key whose sources come first in it.
    pub fn prompt_label(&self, m: &PromptMod) -> ModLabel {
        let mut label = self.mod_label(&m.fetch.digest);
        if let Some(v) = m.fetch.versions.first() {
            if self.installed_mod(&v.digest).is_none() {
                (label.name, label.version) = (v.shown_name(), v.shown_version());
            }
            label.author = Some(v.author);
            label.followed = self.follows_author(&v.author);
        }
        label
    }

    /// The mod list: each listing's latest version, then the newest version of each mod with no
    /// listing, those by followed keys first.
    pub fn mod_rows(&self) -> Vec<ModRow> {
        let mut rows = self.all_mod_rows();
        if self.mods.filter != ModFilter::Installed {
            rows.sort_by_cached_key(|r| Reverse(self.downloads(r.key.as_ref())));
        }
        match self.mods.filter {
            // the player's own builds can go in a game too, and what is here already comes first
            ModFilter::All if self.can_edit_mods() => {
                rows.extend(self.unlisted_mods());
                rows.sort_by_key(|r| r.offer != Offer::Installed);
            }
            ModFilter::All => {}
            ModFilter::Installed => {
                rows.retain(|r| r.offer != Offer::Install);
                if self.can_edit_mods() {
                    // for a game it is the version that is here that counts
                    rows.extend(self.unlisted_mods());
                } else {
                    rows = self.with_updates(rows);
                }
            }
            ModFilter::Topic(t) => rows.retain(|r| r.topics.contains(&t)),
        }
        let search = self.mods.search.trim().to_lowercase();
        let has = |s: &str| s.to_lowercase().contains(&search);
        rows.retain(|r| has(&r.label.name) || has(&r.description));
        rows
    }

    pub(super) fn all_mod_rows(&self) -> Vec<ModRow> {
        self.rows_of(&self.mods.listings, &self.mods.listed, |pk| {
            self.mods.everyone || self.follows_author(pk)
        })
    }

    /// The filters to choose from: topics only when some mod of the list has them, or when chosen.
    pub fn mod_filters(&self) -> Vec<ModFilter> {
        let rows = self.all_mod_rows();
        let topics = Topic::ALL.into_iter().filter(|t| {
            self.mods.filter == ModFilter::Topic(*t) || rows.iter().any(|r| r.topics.contains(t))
        });
        [ModFilter::All, ModFilter::Installed]
            .into_iter()
            .chain(topics.map(ModFilter::Topic))
            .collect()
    }

    pub fn mod_filter(&self) -> ModFilter {
        self.mods.filter
    }

    pub fn mod_search(&self) -> &str {
        &self.mods.search
    }

    /// The page of the list to show, counted from 0. The list may have become shorter since.
    pub fn mod_page(&self) -> usize {
        self.mods.page
    }

    pub(super) fn rows_of(
        &self,
        listings: &[ModListing],
        published: &[ModVersion],
        shown: impl Fn(&PublicKey) -> bool,
    ) -> Vec<ModRow> {
        // the list is built anew for every view, so each question about it is looked up, not
        // searched: a search within a search shows from a few hundred mods on
        let listed: HashSet<(PublicKey, &str)> = listings
            .iter()
            .map(|l| (l.author, l.mod_id.as_str()))
            .collect();
        let installed: HashSet<Digest> = self.mods.installed.iter().map(|m| m.digest).collect();
        let mut named: HashMap<(PublicKey, EventId, Digest), &ModVersion> = HashMap::new();
        let mut newest: HashMap<(PublicKey, &str), &ModVersion> = HashMap::new();
        // the mods of which some version is installed
        let mut have: HashSet<(PublicKey, &str)> = HashSet::new();
        for v in published {
            named.entry((v.author, v.id, v.digest)).or_insert(v);
            let Some(id) = v.mod_id.as_deref() else {
                continue;
            };
            let of = (v.author, id);
            let best = newest.entry(of).or_insert(v);
            if (v.created_at, v.id) >= (best.created_at, best.id) {
                *best = v;
            }
            if installed.contains(&v.digest) {
                have.insert(of);
            }
        }
        let latest = listings.iter().filter_map(|l| {
            // one that was taken down has none, and hides the versions the relays still have
            let latest = l.latest?;
            named
                .get(&(l.author, latest.version, latest.digest))
                // the relays lost the version it names
                .or_else(|| newest.get(&(l.author, l.mod_id.as_str())))
                .map(|v| (*v, l.readme.clone()))
        });
        // a listing can be lost, or cut off with a long answer (7.3), and its versions not
        let replaced = |v: &ModVersion| {
            v.mod_id.as_deref().is_some_and(|id| {
                let newest = newest.get(&(v.author, id));
                newest.is_some_and(|o| (o.created_at, o.id) > (v.created_at, v.id))
            })
        };
        let unlisted = published
            .iter()
            .filter(|v| {
                let id = v.mod_id.as_deref();
                !id.is_some_and(|id| listed.contains(&(v.author, id))) && !replaced(v)
            })
            .map(|v| (v, None));
        let mut seen = HashSet::new();
        // the player's own have a row for each id: files published under two can be taken down
        // under one of them
        let mut own = HashSet::new();
        let mut rows: Vec<ModRow> = latest
            .chain(unlisted)
            .filter(|(v, _)| shown(&v.author))
            .filter(|&(v, _)| {
                let id = v.mod_id.as_deref().filter(|_| v.author == self.me);
                let is_new_id = id.is_some_and(|id| own.insert(id));
                seen.insert((v.author, v.digest)) || is_new_id
            })
            .map(|(v, readme)| ModRow {
                key: v.mod_id.clone().map(|id| ModKey {
                    author: v.author,
                    id,
                }),
                label: ModLabel {
                    digest: v.digest,
                    name: v.shown_name(),
                    version: v.shown_version(),
                    author: Some(v.author),
                    followed: self.follows_author(&v.author),
                },
                description: v.description.clone(),
                topics: v.topics.clone(),
                offer: if installed.contains(&v.digest) {
                    Offer::Installed
                } else if v
                    .mod_id
                    .as_deref()
                    .is_some_and(|id| have.contains(&(v.author, id)))
                {
                    Offer::Update
                } else {
                    Offer::Install
                },
                copies: Vec::new(),
                readme,
            })
            .collect();
        rows.sort_by_key(|r| (!r.label.followed, r.label.name.to_lowercase()));
        rows
    }

    /// The mods of the room, or of the host form; `None` when this lobby can't read them.
    pub fn room_mods(&self) -> Option<&[RoomMod]> {
        match (&self.session, &self.host_form) {
            (Session::Host(h), _) => Some(h.room.as_ref().map_or(&h.form.mods, |r| r.mods())),
            (Session::Guest(g), _) => g.view.mods(),
            (Session::None, Some(f)) => Some(&f.mods),
            (Session::None, None) => Some(&[]),
        }
    }

    /// Whether a mod of the room changes its computer players. One that isn't installed can't be
    /// told, as only its manifest says so.
    pub(super) fn has_modded_computers(&self) -> bool {
        let mut mods = self.room_mods().unwrap_or_default().iter();
        mods.any(|m| {
            self.installed_mod(&m.digest)
                .is_some_and(|i| i.manifest.changes_computers())
        })
    }

    /// Which mods of the room or the form btm's settings keep from running their shaders on this
    /// player's machine, and what to turn on.
    pub fn shader_warning(&self) -> Option<String> {
        let mut off = SHADER_SETTINGS.to_vec();
        off.retain(|(key, _)| self.shaders_off.contains(key));
        let mods = self.room_mods().unwrap_or_default().iter();
        let names: Vec<String> = mods
            .filter(|m| self.runs_shaders(m))
            .map(|m| self.mod_label(&m.digest).name)
            .collect();
        if off.is_empty() || names.is_empty() {
            return None;
        }
        let labels: Vec<&str> = off.iter().map(|(_, label)| *label).collect();
        Some(format!(
            "{} won't look right without shaders: turn on {} in btm's settings. Do so only for mods you trust, since a faulty shader can hang the graphics adapter.",
            names.join(", "),
            labels.join(" and "),
        ))
    }

    /// Whether btm would run a shader of the mod, if the player's settings let it. One that isn't
    /// installed can't be told.
    fn runs_shaders(&self, m: &RoomMod) -> bool {
        let Some(known) = self.installed_mod(&m.digest) else {
            return false;
        };
        let given = self.client_values(m, &known.manifest);
        let is_on = |switch: &String| {
            let own = &known.manifest.client_settings;
            let default = own.iter().find(|s| s.name == *switch);
            let default = default.map(|s| s.kind.default_text());
            given.get(switch).cloned().or(default).as_deref() == Some("1")
        };
        let parts = known.manifest.parts.iter();
        parts
            .filter(|p| matches!(p.kind, PartKind::Shader { .. }))
            .any(|p| p.when.as_ref().is_none_or(is_on))
    }

    /// Whether this player can change those mods now.
    pub fn can_edit_mods(&self) -> bool {
        match &self.session {
            Session::Host(h) => h.phase == HostPhase::Open && h.room.is_some(),
            Session::Guest(_) => false,
            Session::None => self.host_form.is_some(),
        }
    }

    /// Puts a mod in the player's game, after the download prompt when it isn't installed.
    pub(super) fn choose(&mut self, d: Digest, author: Option<PublicKey>) -> Vec<Effect> {
        if !self.can_edit_mods() {
            return Vec::new();
        }
        if self.installed_mod(&d).is_some() {
            return self.add_mod(d);
        }
        let fx = self.open_prompt(vec![d], author);
        if !fx.is_empty()
            && let Some(p) = &mut self.mods.prompt
        {
            p.add = Some(d);
        }
        fx
    }

    fn add_mod(&mut self, d: Digest) -> Vec<Effect> {
        if self.installed_mod(&d).is_none() {
            return Vec::new();
        }
        let versions = self.with_versions(&d);
        self.edit_mods(|mods| {
            if mods.iter().any(|m| m.digest == d) {
                return;
            }
            // two versions of a mod don't go together
            match mods.iter_mut().find(|m| versions.contains(&m.digest)) {
                Some(old) => *old = RoomMod::new(d),
                None => mods.push(RoomMod::new(d)),
            }
        })
    }

    /// The mods of the player's game that have a newer version, with that one.
    fn game_updates(&self) -> Vec<(Digest, ModLabel)> {
        if !self.can_edit_mods() {
            return Vec::new();
        }
        let mods = self.room_mods().unwrap_or_default();
        // a game can't have a mod twice
        let mut taken: HashSet<Digest> = mods.iter().map(|m| m.digest).collect();
        mods.iter()
            .filter_map(|m| Some((m.digest, self.newer_version(&m.digest)?.clone())))
            .filter(|(_, new)| taken.insert(new.digest))
            .collect()
    }

    fn update_installed(&mut self) -> Vec<Effect> {
        let mut labels: Vec<&ModLabel> = self.mod_updates().iter().map(|u| &u.row.label).collect();
        // two mods can have the same files as their newest version
        let mut taken = HashSet::new();
        labels.retain(|l| taken.insert(l.digest));
        let digests = labels.iter().map(|l| l.digest).collect();
        let by = labels.iter().filter_map(|l| Some((l.digest, l.author?)));
        let by = by.collect();
        self.open_prompt_by(digests, by)
    }

    fn update_game(&mut self, only: Option<Digest>) -> Vec<Effect> {
        let mut found = self.game_updates();
        found.retain(|(old, _)| only.is_none_or(|d| d == *old));
        let update: Vec<(Digest, Digest)> = found.iter().map(|(old, l)| (*old, l.digest)).collect();
        found.retain(|(_, l)| self.installed_mod(&l.digest).is_none());
        if found.is_empty() {
            return self.replace_versions(&update);
        }
        let missing = found.iter().map(|(_, l)| l.digest).collect();
        let by = found
            .iter()
            .filter_map(|(_, l)| Some((l.digest, l.author?)));
        let fx = self.open_prompt_by(missing, by.collect());
        if !fx.is_empty()
            && let Some(p) = &mut self.mods.prompt
        {
            p.update = update;
        }
        fx
    }

    /// Puts the second of each two in the place of the first, with the settings it still takes.
    fn replace_versions(&mut self, update: &[(Digest, Digest)]) -> Vec<Effect> {
        let old_mods = self.room_mods().unwrap_or_default().to_vec();
        let mut mods = old_mods.clone();
        let mut left_out = Vec::new();
        for (old, new) in update {
            // the game's mods may have changed during the download
            if mods.iter().any(|m| m.digest == *new) {
                continue;
            }
            if let Some(m) = mods.iter_mut().find(|m| m.digest == *old) {
                m.digest = *new;
                left_out.extend(self.fit_settings(m));
            }
        }
        let before = self.notice.take();
        let fx = self.edit_all_mods(|all| *all = mods);
        if self.notice.is_none() {
            self.notice = if left_out.is_empty() || self.room_mods() == Some(&old_mods[..]) {
                before
            } else {
                Some(format!(
                    "These settings are at their defaults, as the newer version doesn't take the old ones: {}.",
                    left_out.join(", ")
                ))
            };
        }
        fx
    }

    /// The version of a mod of the list that is here, when the list has a newer one.
    pub fn installed_version(&self, r: &ModRow) -> Option<ModLabel> {
        if r.offer != Offer::Update {
            return None;
        }
        let versions = self.with_versions(&r.label.digest);
        let mut here = self.mods.installed.iter();
        // the newest copy is first
        let m = here.find(|m| versions.contains(&m.digest))?;
        Some(self.mod_label(&m.digest))
    }

    /// Whether the room or the host form has another version of a mod of the list.
    pub fn has_other_version_in_game(&self, r: &ModRow) -> bool {
        self.version_in_game(&r.label.digest).is_some()
    }

    /// The other version of a mod that the room or the host form has.
    pub(super) fn version_in_game(&self, d: &Digest) -> Option<ModLabel> {
        let versions = self.with_versions(d);
        let mut mods = self.room_mods().unwrap_or_default().iter();
        let other = mods.find(|m| m.digest != *d && versions.contains(&m.digest))?;
        Some(self.mod_label(&other.digest))
    }

    /// Where a mod of the list is among those of the room or the host form.
    pub fn place_in_game(&self, r: &ModRow) -> Option<usize> {
        let mut mods = self.room_mods()?.iter();
        mods.position(|m| m.digest == r.label.digest || r.copies.contains(&m.digest))
    }

    /// The mods of the room, or of the host form, as the screen shows them; the banned units
    /// are shown apart.
    pub fn room_mod_rows(&self) -> Vec<RoomModRow> {
        let mods = self.room_mods().unwrap_or_default();
        let single = self.is_single_form();
        let mut newer: HashMap<Digest, ModLabel> = self.game_updates().into_iter().collect();
        mods.iter()
            .filter(|m| m.bans.is_empty())
            .map(|m| {
                let known = self.installed_mod(&m.digest);
                let settings = known.map_or(&[][..], |k| &k.manifest.settings);
                let own = known.map_or(&[][..], |k| &k.manifest.client_settings);
                let mine = known.map_or_else(BTreeMap::new, |k| self.client_values(m, &k.manifest));
                let settings = settings.iter().map(|s| (s, &m.settings, false));
                let label = self.mod_label(&m.digest);
                RoomModRow {
                    description: self.game_description(&label),
                    label,
                    installed: known.is_some(),
                    newer: newer.remove(&m.digest),
                    settings: settings
                        .chain(own.iter().map(|s| (s, &mine, !single)))
                        .map(|(s, values, own)| SettingRow {
                            name: s.name.clone(),
                            kind: s.kind.clone(),
                            own,
                            value: values
                                .get(&s.name)
                                .cloned()
                                .unwrap_or_else(|| s.kind.default_text()),
                            draft: self.mods.drafts.get(&(m.digest, s.name.clone())).cloned(),
                        })
                        .collect(),
                }
            })
            .collect()
    }

    pub fn missing_mods(&self) -> Vec<Digest> {
        let mods = self.room_mods().unwrap_or_default();
        mods.iter()
            .filter(|m| m.bans.is_empty())
            .map(|m| m.digest)
            .filter(|d| self.installed_mod(d).is_none())
            .collect()
    }

    /// Whether Download mods has something to do.
    pub fn can_download_mods(&self) -> bool {
        self.mods.fresh && self.mods.prompt.is_none() && !self.missing_mods().is_empty()
    }

    /// Why this player's btm can't play the room's mods yet, if it can't; in the host form, why
    /// the release it would download can't.
    pub fn room_mods_problem(&self) -> Option<String> {
        if matches!(self.session, Session::None) {
            return self.form_mods_refusal();
        }
        if let Some(e) = self.known_mods_problem() {
            return Some(e);
        }
        let (program, set) = self.set_to_check()?;
        match &self.mods.checked {
            Some((p, s, r)) if *p == program && *s == set => match r {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(format!("btm would refuse these mods: {e}")),
                Err(e) => Some(format!("Could not have btm check the mods: {e}")),
            },
            _ => Some("btm is checking the mods…".into()),
        }
    }

    /// The host form's release, when it isn't kept.
    fn release_to_download(&self) -> Option<&str> {
        let Some(BtmChoice::Release(id)) = &self.host_form.as_ref()?.btm else {
            return None;
        };
        self.installed_program(id).is_none().then_some(id)
    }

    /// Why the release the host form would download can't play its mods.
    pub fn form_mods_refusal(&self) -> Option<String> {
        let id = self.release_to_download()?;
        let Some(Some(Ok(interfaces))) = self.mods.releases.get(id) else {
            return None;
        };
        let why = self.refusal(interfaces, &self.host_form.as_ref()?.mods)?;
        Some(format!("btm {id}: {why}"))
    }

    /// Reads what the host form's release publishes, once there are mods to judge by it.
    pub(super) fn ask_release_mods(&mut self) -> Option<Effect> {
        if self.host_form.as_ref()?.mods.is_empty() {
            return None;
        }
        let r = self.listed_release(self.release_to_download()?)?.clone();
        if r.mods.is_none() || self.mods.releases.contains_key(&r.id) {
            return None;
        }
        self.mods.releases.insert(r.id.clone(), None);
        Some(Effect::Mods(ModEffect::ReleaseMods(r)))
    }

    /// Whether the host form waits to hear if its release plays the mods.
    pub(super) fn is_asking_release_mods(&self) -> bool {
        let asked = self
            .release_to_download()
            .map(|id| self.mods.releases.get(id));
        let mods = self.host_form.as_ref().is_some_and(|f| !f.mods.is_empty());
        mods && matches!(asked, Some(Some(None)))
    }

    /// Lets the releases that couldn't be read be asked again.
    pub(super) fn retry_release_mods(&mut self) {
        self.mods.releases.retain(|_, r| !matches!(r, Some(Err(_))));
    }

    /// The first of these mods a build would refuse, going by the manifests.
    fn refusal(&self, by: &Interfaces, mods: &[RoomMod]) -> Option<String> {
        mods.iter().find_map(|m| {
            let e = by.refusal(&self.installed_mod(&m.digest)?.manifest)?;
            let name = self.mod_label(&m.digest).name;
            Some(format!("btm would refuse {name}: {e}."))
        })
    }

    /// The build of the session.
    fn session_program(&self) -> Option<&PathBuf> {
        match &self.session {
            Session::Host(h) => Some(&h.build.program),
            Session::Guest(g) => Some(&g.build.program),
            Session::None => None,
        }
    }

    /// What the session's btm lets mods ask, once it has said so and when it plays mods.
    pub(super) fn mod_support(&self) -> Option<&Interfaces> {
        match &self.mods.support {
            Some((p, Ok(Some(s)))) if Some(p) == self.session_program() => Some(s),
            _ => None,
        }
    }

    /// The build and the mods of the session, when that btm plays mods.
    fn set_to_check(&self) -> Option<(PathBuf, ModSet)> {
        self.mod_support()?;
        let mods = self.room_mods().filter(|m| !m.is_empty())?;
        Some((self.session_program()?.clone(), self.mod_set(mods)))
    }

    /// Has btm check the mods, when all else about them is in order and it hasn't.
    fn check_set(&mut self) -> Option<Effect> {
        if self.known_mods_problem().is_some() {
            return None;
        }
        let (program, set) = self.set_to_check()?;
        // one at a time: the answer to an outdated check starts the next
        if self.mods.checking.is_some()
            || matches!(&self.mods.checked, Some((p, s, Ok(_))) if *p == program && *s == set)
        {
            return None;
        }
        self.mods.checking = Some((program.clone(), set.clone()));
        Some(Effect::Mods(ModEffect::CheckSet(program, set)))
    }

    /// What the lobby itself knows to be wrong or missing, before btm checks the mods.
    fn known_mods_problem(&self) -> Option<String> {
        let build = match &self.session {
            Session::Host(h) => &h.build,
            Session::Guest(g) => &g.build,
            Session::None => return None,
        };
        let Some(mods) = self.room_mods() else {
            return Some("This lobby can't read the room's mods. Update btm-lobby.".into());
        };
        if mods.is_empty() {
            return None;
        }
        let support = match &self.mods.support {
            Some((p, Ok(Some(s)))) if *p == build.program => s,
            Some((p, Ok(None))) if *p == build.program => {
                return Some(format!("btm {} can't play mods.", build.build.wire()));
            }
            Some((p, Err(e))) if *p == build.program => {
                return Some(format!("Could not ask btm whether it can play mods: {e}"));
            }
            _ => return Some("Checking whether btm can play mods…".into()),
        };
        if let Some(e) = &self.mods.problem {
            return Some(e.clone());
        }
        if !self.mods.fresh {
            return Some("Checking your mods…".into());
        }
        if !mods.iter().all(bans_as_said) {
            return Some("This lobby can't ban the room's units. Update btm-lobby.".into());
        }
        if let Some(why) = self.banned_commander(mods) {
            return Some(why);
        }
        match self.missing_mods().len() {
            0 => {}
            1 => return Some("You don't have one of the mods.".into()),
            n => return Some(format!("You don't have {n} of the mods.")),
        }
        if let Some(e) = self.refusal(support, mods) {
            return Some(e);
        }
        let mut replaced: HashMap<&str, Digest> = HashMap::new();
        for m in mods {
            let parts = self.installed_mod(&m.digest).map(|i| &i.manifest.parts);
            for p in parts.into_iter().flatten() {
                if let PartKind::Module {
                    replaces: Some(r), ..
                } = &p.kind
                    && let Some(other) = replaced.insert(r, m.digest)
                {
                    let (a, b) = (self.mod_label(&other).name, self.mod_label(&m.digest).name);
                    return Some(format!(
                        "btm would refuse these mods: {a} and {b} both replace its module {r}."
                    ));
                }
            }
        }
        mods.iter().find_map(|m| {
            let e = self
                .installed_mod(&m.digest)?
                .manifest
                .check_settings(&m.settings)
                .err()?;
            let name = self.mod_label(&m.digest).name;
            Some(format!("btm would refuse {name}: {e}."))
        })
    }

    fn banned_commander(&self, mods: &[RoomMod]) -> Option<String> {
        let banned = self.banned_units();
        mods.iter().find_map(|m| {
            let of = self.mods.commanders.get(&m.digest)?;
            let unit = banned.iter().find(|u| of.contains(*u))?;
            let name = self.mod_label(&m.digest).name;
            Some(format!(
                "{} is a commander in {name}, so it can't be banned.",
                self.unit_label(unit)
            ))
        })
    }

    /// btm's flags for a room's mods.
    pub(super) fn mod_set(&self, mods: &[RoomMod]) -> ModSet {
        ModSet {
            store: self.mods.store.clone().unwrap_or_default(),
            mods: mods
                .iter()
                .map(|m| ModArg {
                    digest: m.digest.to_string(),
                    settings: m.settings.clone().into_iter().collect(),
                    client_settings: Vec::new(),
                })
                .collect(),
        }
    }

    /// btm's flags for the mods this player is about to play, with their own settings.
    pub(super) fn launch_mod_set(&self, mods: &[RoomMod]) -> ModSet {
        let mut set = self.mod_set(mods);
        for (arg, m) in set.mods.iter_mut().zip(mods) {
            if let Some(known) = self.installed_mod(&m.digest) {
                let own = &known.manifest.client_settings;
                arg.settings
                    .retain(|(name, _)| !own.iter().any(|s| s.name == *name));
                let values = self.client_values(m, &known.manifest);
                arg.client_settings = values.into_iter().collect();
            }
        }
        set
    }

    /// The client settings a mod has for this player, without those at their defaults: the kept
    /// ones this version takes and, when playing alone, those of the form's mods over them.
    fn client_values(&self, m: &RoomMod, manifest: &Manifest) -> BTreeMap<String, String> {
        let kept = self.settings.mod_settings.get(&manifest.name);
        let single = self.is_single_form();
        let own = manifest.client_settings.iter();
        own.filter_map(|s| {
            let here = m.settings.get(&s.name).filter(|_| single);
            let value = here.or_else(|| kept?.get(&s.name))?;
            let counts = s.kind.accepts(value) && *value != s.kind.default_text();
            counts.then(|| (s.name.clone(), value.clone()))
        })
        .collect()
    }

    /// Whether the mods being edited are those of the single-player form.
    pub(super) fn is_single_form(&self) -> bool {
        matches!(self.session, Session::None) && self.host_form.as_ref().is_some_and(|f| f.single)
    }

    pub(super) fn mod_subscriptions(&self) -> Vec<Sub> {
        let mut subs = Vec::new();
        if let Some(p) = &self.mods.prompt
            && p.stage == PromptStage::Fetching
        {
            subs.push(Sub::Mods(p.token));
        }
        if let Some(f) = &self.mods.publish
            && let PublishStage::ReadingLink { token } | PublishStage::Checking { token, .. } =
                f.stage
        {
            subs.push(Sub::Mods(token));
        }
        subs
    }

    /// Asks btm again when it gave no answer, and tells the host again that this guest has the
    /// mods, in case that was lost.
    pub(super) fn tick_mods(&mut self) -> Vec<Effect> {
        if self.now < self.mods.again_at {
            return Vec::new();
        }
        self.mods.again_at = self.now + AGAIN_EVERY;
        let program = match &self.session {
            Session::Host(h) if h.phase == HostPhase::Open => &h.build.program,
            Session::Guest(g) if g.phase != GuestPhase::Launched => &g.build.program,
            _ => return Vec::new(),
        };
        if self.room_mods().is_none_or(<[RoomMod]>::is_empty) {
            return Vec::new();
        }
        if matches!(&self.mods.support, Some((p, Err(_))) if p == program) {
            return vec![Effect::Mods(ModEffect::Support(program.clone()))];
        }
        if let Some(check) = self.check_set() {
            return vec![check];
        }
        match &self.session {
            Session::Guest(g) => send(g.view.mods_ready_again().into_iter().collect()),
            _ => Vec::new(),
        }
    }

    pub(super) fn close_mod_prompt(&mut self) {
        self.mods.prompt = None;
        self.mods.drafts.clear();
    }

    /// The host form closes: what was to go into its game goes nowhere.
    pub(super) fn forget_form_mods(&mut self) {
        self.mods.drafts.clear();
        if let Some(p) = &mut self.mods.prompt {
            p.add = None;
            if p.load.is_some() || !p.update.is_empty() {
                self.close_mod_prompt();
            }
        }
    }

    pub(super) fn scan_mods(&self) -> Effect {
        Effect::Mods(ModEffect::Scan(self.banned_units().to_vec()))
    }

    /// What to find out when the mods page opens.
    pub(super) fn refresh_mods(&mut self) -> Vec<Effect> {
        // asked for once the store is read
        self.restart_updates();
        let mut fx = vec![self.scan_mods()];
        fx.extend(self.fetch_catalog());
        fx.extend(self.fetch_packs());
        fx
    }

    pub(super) fn fetch_catalog(&mut self) -> Option<Effect> {
        if !matches!(self.connection, super::Connection::Online(_)) {
            return None;
        }
        let token = self.next_token();
        self.mods.fetching = Some(token);
        Some(Effect::Mods(ModEffect::Catalog {
            token,
            authors: self.followed_authors(),
            everyone: self.mods.everyone,
        }))
    }

    pub(super) fn find(&self, digests: impl IntoIterator<Item = Digest>) -> Option<Effect> {
        let digests: Vec<Digest> = digests
            .into_iter()
            .filter(|d| self.mods.found.get(d).is_none_or(Vec::is_empty))
            .collect();
        (!digests.is_empty()).then(|| {
            Effect::Mods(ModEffect::Find {
                digests,
                followed: self.followed_authors(),
            })
        })
    }

    /// The room's mods are new or have changed: looks at the store, at btm and at who published
    /// them. A guest answers the host once that is in, or now when there are no mods.
    pub(super) fn room_mods_changed(&mut self) -> Vec<Effect> {
        if let Session::Guest(g) = &mut self.session {
            g.mods_seen = Some(g.view.mods_rev());
        }
        let mods = self.room_mods().unwrap_or_default();
        if mods.is_empty() {
            return self.tell_mods_ready();
        }
        let published = mods.iter().filter(|m| m.bans.is_empty());
        let digests: Vec<Digest> = published.map(|m| m.digest).collect();
        let program = match &self.session {
            Session::Host(h) => h.build.program.clone(),
            Session::Guest(g) => g.build.program.clone(),
            Session::None => return Vec::new(),
        };
        self.mods.fresh = false;
        self.mods.checked = None;
        let mut fx = vec![self.scan_mods(), Effect::ReadShadersOff];
        fx.extend(self.find(digests));
        if !self.banned_units().is_empty() {
            fx.extend(self.load_units());
        }
        if !matches!(&self.mods.support, Some((p, Ok(_))) if *p == program) {
            fx.push(Effect::Mods(ModEffect::Support(program)));
        }
        fx
    }

    /// Forgets what is only true of one session: the build at a path may be another one next time.
    pub(super) fn forget_mod_support(&mut self) {
        self.mods.support = None;
        self.mods.checked = None;
    }

    /// Has btm check the mods when it is time to, then tells the host, once per change of the
    /// mods, that this guest can play them.
    pub(super) fn tell_mods_ready(&mut self) -> Vec<Effect> {
        if let Some(check) = self.check_set() {
            return vec![check];
        }
        if self.room_mods_problem().is_some() {
            return Vec::new();
        }
        if self.is_watching() {
            return self.watch_ready();
        }
        let Session::Guest(g) = &mut self.session else {
            return Vec::new();
        };
        send(g.view.set_mods_ready().into_iter().collect())
    }

    /// Changes the mods of the hosted room, or of the host form, apart from its banned units.
    fn edit_mods(&mut self, f: impl FnOnce(&mut Vec<RoomMod>)) -> Vec<Effect> {
        self.edit_all_mods(|mods| {
            let bans = mods.pop_if(|m| !m.bans.is_empty());
            f(mods);
            mods.extend(bans);
        })
    }

    /// Changes the banned units of the hosted room, or of the host form. Their mod comes last,
    /// so that it also bans a unit another mod changes or adds.
    pub(super) fn set_ban_mod(&mut self, bans: Option<RoomMod>) -> Vec<Effect> {
        self.edit_all_mods(|mods| {
            mods.pop_if(|m| !m.bans.is_empty());
            mods.extend(bans);
        })
    }

    pub(super) fn edit_all_mods(&mut self, f: impl FnOnce(&mut Vec<RoomMod>)) -> Vec<Effect> {
        if !self.can_edit_mods() {
            return Vec::new();
        }
        let Some(mut mods) = self.room_mods().map(<[RoomMod]>::to_vec) else {
            return Vec::new();
        };
        let before = mods.clone();
        f(&mut mods);
        if mods == before {
            return Vec::new();
        }
        if matches!(self.session, Session::None) {
            let check = if self.is_single_form() {
                check_mods
            } else {
                check_room_mods
            };
            if let Err(e) = check(&mods) {
                return self.fail(&format!("Those mods can't be used: {e}"));
            }
            let published = mods.iter().filter(|m| m.bans.is_empty());
            let digests: Vec<Digest> = published.map(|m| m.digest).collect();
            self.edit_host_form(|form| form.mods = mods);
            let added = digests
                .into_iter()
                .filter(|d| !before.iter().any(|m| m.digest == *d));
            let mut fx: Vec<Effect> = self.find(added).into_iter().collect();
            fx.extend(self.ask_release_mods());
            return fx;
        }
        let newer = self.newer_computers(&mods);
        let colors = self.computer_colors();
        let mut fx = self.with_room(|r| r.replace_mods(mods, |c| newer.get(c).copied()));
        fx.extend(self.recolor_computers(&colors));
        if self.room_mods() != Some(&before[..]) {
            fx.extend(self.room_mods_changed());
        }
        fx
    }

    /// Which of the game's mods get in each other's way, by their places among `room_mod_rows`.
    pub fn mod_conflicts(&self) -> Vec<Conflict> {
        let mods = self.room_mods().unwrap_or_default().iter();
        let manifests: Vec<_> = mods
            .filter(|m| m.bans.is_empty())
            .map(|m| self.installed_mod(&m.digest).map(|i| &*i.manifest))
            .collect();
        conflicts::find(&manifests)
    }

    fn set_mod_setting(&mut self, at: usize, name: String, text: &str) -> Vec<Effect> {
        let Some(digest) = self.room_mods().and_then(|m| m.get(at)).map(|m| m.digest) else {
            return Vec::new();
        };
        let Some(manifest) = self.installed_mod(&digest).map(|m| m.manifest.clone()) else {
            return Vec::new();
        };
        let own = manifest.client_settings.iter().any(|s| s.name == name);
        let mut all = manifest.settings.iter().chain(&manifest.client_settings);
        let Some(kind) = all.find(|s| s.name == name).map(|s| &s.kind) else {
            return Vec::new();
        };
        let text = match kind {
            SettingKind::Int { .. } => text.trim(),
            _ => text,
        };
        if !kind.accepts(text) {
            return self.fail(&format!("{name} can't be {text:?}."));
        }
        // one text per number, so that the default is known as such
        let value = match (kind, text.parse::<i32>()) {
            (SettingKind::Int { .. }, Ok(n)) => n.to_string(),
            _ => text.to_string(),
        };
        self.mods.drafts.remove(&(digest, name.clone()));
        let mut fx = Vec::new();
        if own {
            let before = self.settings.mod_settings.clone();
            // also at the default, which another version may have otherwise
            self.settings
                .set_mod_setting(&manifest.name, &name, value.clone());
            if self.settings.mod_settings != before {
                fx.push(Effect::SaveSettings(self.settings.clone()));
            }
            if !self.is_single_form() {
                return fx;
            }
        }
        fx.extend(self.edit_mods(|mods| {
            let settings: &mut BTreeMap<_, _> = &mut mods[at].settings;
            if value == kind.default_text() {
                settings.remove(&name);
            } else {
                settings.insert(name, value);
            }
        }));
        fx
    }

    pub(super) fn open_prompt(
        &mut self,
        digests: Vec<Digest>,
        first: Option<PublicKey>,
    ) -> Vec<Effect> {
        let by = first
            .iter()
            .flat_map(|pk| digests.iter().map(|d| (*d, *pk)));
        let by = by.collect();
        self.open_prompt_by(digests, by)
    }

    /// `open_prompt` for mods as these keys publish them.
    fn open_prompt_by(
        &mut self,
        digests: Vec<Digest>,
        first: HashMap<Digest, PublicKey>,
    ) -> Vec<Effect> {
        if self.mod_prompt().is_some() || digests.is_empty() {
            return Vec::new();
        }
        if self.is_downloading_mods() {
            return self.fail(super::MODS_FIRST);
        }
        if !matches!(self.connection, super::Connection::Online(_)) {
            return self.fail("Finding mods needs a relay connection.");
        }
        let token = self.next_token();
        self.mods.prompt = Some(ModPrompt {
            token,
            over: self.profile().map(|p| p.token),
            add: None,
            load: None,
            update: Vec::new(),
            listed: false,
            stage: PromptStage::LookingUp,
            mods: Vec::new(),
        });
        vec![Effect::Mods(ModEffect::LookUp {
            token,
            digests,
            first,
            followed: self.followed_authors(),
            blossom: self.settings.blossom_servers.clone(),
        })]
    }

    /// `open_prompt` for the mods a list to load lacks.
    pub(super) fn open_prompt_for(
        &mut self,
        missing: Vec<Digest>,
        name: String,
        mods: Vec<RoomMod>,
    ) -> Vec<Effect> {
        let fx = self.open_prompt(missing, None);
        if !fx.is_empty()
            && let Some(p) = &mut self.mods.prompt
        {
            p.load = Some((name, mods));
            p.listed = true;
        }
        fx
    }

    /// The prompt just opened is for the mods of a list.
    pub(super) fn keep_origins(&mut self) {
        if let Some(p) = &mut self.mods.prompt {
            p.listed = true;
        }
    }

    /// The version a mod's listing points at.
    pub(super) fn latest_of(&self, key: &ModKey) -> Option<Digest> {
        let mut listings = self.mods.listings.iter();
        let listing = listings.find(|l| ModKey::from(*l) == *key)?;
        Some(listing.latest?.digest)
    }

    /// The packs, and how many of the last matches, that need what the player is asked about
    /// uninstalling.
    pub fn uninstall_breaks(&self) -> (Vec<&str>, usize) {
        let all = self.mods.uninstalling.map(|d| self.to_uninstall(&d));
        self.lists_with(&all.unwrap_or_default())
    }

    pub(super) fn close_mod_page(&mut self) {
        self.mods.readme = None;
    }

    /// The relays told who published these.
    pub(super) fn found_versions(
        &mut self,
        digests: Vec<Digest>,
        versions: Vec<ModVersion>,
    ) -> Vec<Effect> {
        let authors: Vec<PublicKey> = versions.iter().map(|v| v.author).collect();
        for d in digests {
            let of = versions.iter().filter(|v| v.digest == d);
            // a relay that is gone doesn't take back what it said before
            let all = self.mods.found.entry(d).or_default();
            for v in of {
                if !all.iter().any(|o| o.id == v.id) {
                    all.push(v.clone());
                }
            }
        }
        self.settle_updates();
        let mut fx: Vec<Effect> = self.ask_missing_marks().into_iter().collect();
        fx.extend(self.fetch_unknown_profiles(authors));
        fx.extend(self.ask_updates());
        fx
    }

    fn looked_up(&mut self, token: u64, result: Result<Vec<ModFetch>, String>) -> Vec<Effect> {
        let installed: HashSet<Digest> = self.mods.installed.iter().map(|m| m.digest).collect();
        let Some(p) = self.mods.prompt.as_mut().filter(|p| p.token == token) else {
            return Vec::new();
        };
        let found = match result {
            Ok(f) => f,
            Err(e) => {
                self.mods.prompt = None;
                return self.fail(&format!("Could not look up the mods: {e}"));
            }
        };
        p.stage = PromptStage::Asking;
        p.mods = found
            .into_iter()
            .map(|fetch| PromptMod {
                state: if installed.contains(&fetch.digest) {
                    ModState::Downloaded
                } else if fetch.versions.is_empty() {
                    ModState::NoSource
                } else {
                    ModState::Waiting
                },
                fetch,
            })
            .collect();
        let authors = p.mods.iter().flat_map(|m| &m.fetch.versions);
        let authors: Vec<PublicKey> = authors.map(|v| v.author).collect();
        for m in &p.mods {
            let d = m.fetch.digest;
            self.mods.found.insert(d, m.fetch.versions.clone());
        }
        self.fetch_unknown_profiles(authors).into_iter().collect()
    }

    pub(super) fn fetch_unknown_profiles(
        &self,
        keys: impl IntoIterator<Item = PublicKey>,
    ) -> Option<Effect> {
        let mut unknown: Vec<PublicKey> = keys
            .into_iter()
            .filter(|pk| *pk != self.me && !self.profiles.contains_key(pk))
            .collect();
        unknown.sort();
        unknown.dedup();
        (!unknown.is_empty()).then_some(Effect::FetchProfiles(unknown))
    }

    fn fetched(
        &mut self,
        token: u64,
        digest: Digest,
        result: Result<InstalledMod, String>,
    ) -> Vec<Effect> {
        let ok = result.is_ok();
        let count = ok.then(|| self.count_download(&digest)).flatten();
        let state = match result {
            Ok(m) => {
                self.mods.downloaded.insert(m.digest);
                self.mods.installed.retain(|i| i.digest != m.digest);
                self.mods.installed.push(m);
                self.settle_updates();
                ModState::Downloaded
            }
            Err(e) => ModState::Failed(e),
        };
        let mut fx: Vec<Effect> = count.into_iter().collect();
        let (mut add, mut load, mut update) = (None, None, Vec::new());
        let (mut first, mut origin) = (None, None);
        if let Some(p) = self.mods.prompt.as_mut().filter(|p| p.token == token) {
            if let Some(m) = p.mods.iter_mut().find(|m| m.fetch.digest == digest) {
                m.state = state;
                first = m.fetch.versions.first().cloned();
            }
            origin = first.filter(|_| ok).map(|v| (v, p.listed));
            let ended = !p
                .mods
                .iter()
                .any(|m| matches!(m.state, ModState::Waiting | ModState::Fetching(_)));
            if ended {
                let failed = p
                    .mods
                    .iter()
                    .any(|m| matches!(m.state, ModState::Failed(_) | ModState::NoSource));
                p.stage = PromptStage::Failed;
                if !failed {
                    (add, load) = (p.add, p.load.take());
                    update = std::mem::take(&mut p.update);
                    self.mods.prompt = None;
                }
            }
        }
        if let Some((v, listed)) = origin {
            self.note_origin(&v, listed);
        }
        if ok {
            fx.push(self.scan_mods());
            fx.extend(self.tell_mods_ready());
        }
        if let Some(d) = add {
            fx.extend(self.add_mod(d));
        }
        if let Some((name, mods)) = load {
            fx.extend(self.put_mods(&name, &mods));
        }
        if !update.is_empty() {
            fx.extend(self.replace_versions(&update));
        }
        fx
    }

    fn edit_publish(&mut self, f: impl FnOnce(&mut PublishForm)) {
        if let Some(form) = &mut self.mods.publish
            && form.stage == PublishStage::Editing
        {
            f(form);
        }
    }

    fn read_link(&mut self) -> Vec<Effect> {
        let Some(form) = &self.mods.publish else {
            return Vec::new();
        };
        if form.stage != PublishStage::Editing {
            return Vec::new();
        }
        let Some(link) = GithubLink::parse(&form.link) else {
            return self.fail(
                "That isn't a link to a file or a release on GitHub. Open the mod's manifest there and copy the address, or enter the details by hand.",
            );
        };
        let token = self.next_token();
        self.edit_publish(|f| {
            f.stage = PublishStage::ReadingLink { token };
            f.linked = None;
        });
        vec![Effect::Mods(ModEffect::Run {
            token,
            job: ModJob::ReadLink(link),
        })]
    }

    fn link_read(&mut self, token: u64, result: Result<Box<LinkedMod>, String>) -> Vec<Effect> {
        let reading = PublishStage::ReadingLink { token };
        if self
            .mods
            .publish
            .as_ref()
            .is_none_or(|f| f.stage != reading)
        {
            return Vec::new();
        }
        let Some(form) = &mut self.mods.publish else {
            return Vec::new();
        };
        form.stage = PublishStage::Editing;
        match result {
            Ok(linked) => {
                form.fill(*linked);
                self.suggest_publish();
                Vec::new()
            }
            Err(e) => self.fail(&format!("Could not read the mod: {e}")),
        }
    }

    /// Suggests the id and description for the mod the link led to, going by the player's own mods.
    fn suggest_publish(&mut self) {
        let form = self.mods.publish.as_ref();
        let Some(linked) = form.and_then(|f| f.linked.as_ref()) else {
            return;
        };
        let before = self.own_mod(|_, name| name == linked.name);
        let (id, last, topics) = match before {
            Some(own) => (own.id, own.description, own.topics),
            None => (self.new_id(linked), String::new(), Vec::new()),
        };
        let description = if linked.description.is_empty() {
            last
        } else {
            linked.description.clone()
        };
        self.edit_publish(|f| f.suggest(id, description, topics));
    }

    /// An id for a mod the player hasn't published: none of the player's other mods has it.
    fn new_id(&self, linked: &LinkedMod) -> String {
        let mut id = id_from(&linked.name);
        if id.is_empty() {
            id = id_from(linked.repo.rsplit('/').next().unwrap_or_default());
        }
        let taken = |id: &str| self.own_mod(|own, _| own == id).is_some();
        if id.is_empty() || !taken(&id) {
            return id;
        }
        // room for the number
        id.truncate(MOD_WORD_MAX - 8);
        let mut numbered = (2u32..).map(|n| format!("{id}-{n}"));
        numbered.find(|id| !taken(id)).unwrap_or_default()
    }

    fn publish(&mut self) -> Vec<Effect> {
        let Some(form) = &self.mods.publish else {
            return Vec::new();
        };
        if form.stage != PublishStage::Editing {
            return Vec::new();
        }
        if self.mods.taking_down.is_some() {
            return self.fail("Wait until the lobby has taken the other mod down.");
        }
        if !matches!(self.connection, super::Connection::Online(_)) {
            return self.fail("Publishing needs a relay connection.");
        }
        if !form.mod_id.is_empty() && !form.id_typed && !self.mods.own_known {
            return self.fail(
                "The relays haven't said yet which mods you published, so this may be an update under another id. Press Refresh and try again, or change the mod id yourself.",
            );
        }
        let request = match form.request() {
            Ok(r) => r,
            Err(e) => return self.fail(&e),
        };
        let token = self.next_token();
        self.edit_publish(|f| {
            f.stage = PublishStage::Checking {
                token,
                progress: Progress::default(),
            };
        });
        vec![Effect::Mods(ModEffect::Run {
            token,
            job: ModJob::Check(Box::new(request)),
        })]
    }

    fn checked(&mut self, token: u64, result: Result<Box<ModDraft>, String>) -> Vec<Effect> {
        let Some(form) =
            self.mods.publish.as_mut().filter(
                |f| matches!(f.stage, PublishStage::Checking { token: t, .. } if t == token),
            )
        else {
            return Vec::new();
        };
        match result {
            Ok(draft) => {
                form.stage = PublishStage::Publishing;
                form.checked = Some((draft.version.clone(), draft.digest));
                vec![Effect::Mods(ModEffect::Publish(draft))]
            }
            Err(e) => {
                form.stage = PublishStage::Editing;
                self.fail(&format!("Not published: {e}"))
            }
        }
    }

    pub(super) fn update_mods(&mut self, msg: ModMsg) -> Vec<Effect> {
        match msg {
            ModMsg::Show(filter) => {
                self.mods.filter = filter;
                self.mods.page = 0;
                if filter == ModFilter::Installed {
                    let find = self.find_installed().into_iter();
                    return find.chain(self.ask_missing_marks()).collect();
                }
            }
            ModMsg::Search(v) => {
                self.mods.search = v;
                self.mods.page = 0;
            }
            ModMsg::ShowUpdates => {
                self.show_mods();
                self.mods.publish_aside = true;
                self.mods.filter = ModFilter::Installed;
                self.mods.search.clear();
                self.mods.page = 0;
                return self.open_tab(Tab::Mods);
            }
            ModMsg::Page(page) => self.mods.page = page,
            ModMsg::Everyone(on) => {
                self.mods.everyone = on;
                if on {
                    let mods = self.fetch_catalog();
                    return mods.into_iter().chain(self.fetch_packs()).collect();
                }
            }
            ModMsg::Refresh => return self.refresh_mods(),
            ModMsg::Install(d, author) => return self.open_prompt(vec![d], author),
            ModMsg::Download => {
                let missing = self.missing_mods();
                // the prompt says which of the room's mods are there already
                let mods = self.room_mods().unwrap_or_default();
                let published = mods.iter().filter(|m| m.bans.is_empty());
                let all = published.map(|m| m.digest).collect();
                return self.open_prompt(if missing.is_empty() { missing } else { all }, None);
            }
            ModMsg::Confirm => {
                let Some(p) = &mut self.mods.prompt else {
                    return Vec::new();
                };
                let list: Vec<ModFetch> = p.to_fetch().map(|m| m.fetch.clone()).collect();
                if p.stage != PromptStage::Asking || list.is_empty() {
                    return Vec::new();
                }
                p.stage = PromptStage::Fetching;
                return vec![Effect::Mods(ModEffect::Run {
                    token: p.token,
                    job: ModJob::Fetch(list),
                })];
            }
            ModMsg::ClosePrompt => self.mods.prompt = None,

            ModMsg::Add(d) => {
                return self.add_mod(d);
            }
            ModMsg::Update(only) => return self.update_game(only),
            ModMsg::UpdateInstalled => return self.update_installed(),
            ModMsg::Choose(d, author) => return self.choose(d, author),
            ModMsg::Remove(i) => {
                return self.edit_mods(|mods| {
                    if i < mods.len() {
                        mods.remove(i);
                    }
                });
            }
            ModMsg::MoveUp(i) => {
                return self.edit_mods(|mods| {
                    if i > 0 && i < mods.len() {
                        mods.swap(i - 1, i);
                    }
                });
            }
            ModMsg::MoveAfter(from, to) => {
                return self.edit_mods(|mods| {
                    if from < to && to < mods.len() {
                        mods[from..=to].rotate_left(1);
                    }
                });
            }
            ModMsg::MoveDown(i) => {
                return self.edit_mods(|mods| {
                    if i + 1 < mods.len() {
                        mods.swap(i, i + 1);
                    }
                });
            }
            ModMsg::Draft(i, name, text) => {
                let digest = self.room_mods().and_then(|m| m.get(i)).map(|m| m.digest);
                if let Some(d) = digest {
                    self.mods.drafts.insert((d, name), text);
                }
            }
            ModMsg::Set(i, name, text) => return self.set_mod_setting(i, name, &text),

            ModMsg::OpenPublish => {
                // a mod's page lies over the form
                self.close_mod_page();
                self.mods.publish.get_or_insert_with(PublishForm::new);
                self.mods.publish_aside = false;
            }
            ModMsg::ClosePublish => self.mods.publish = None,
            ModMsg::PublishLink(v) => self.edit_publish(|f| {
                f.link = v;
                f.linked = None;
            }),
            ModMsg::ReadLink => return self.read_link(),
            ModMsg::PublishChangeId => self.edit_publish(|f| f.changes_id = true),
            ModMsg::PublishByHand(on) => self.edit_publish(|f| f.by_hand = on),
            ModMsg::PublishUrl(v) => self.edit_publish(|f| {
                // what was suggested is for the mod at the old URL
                f.linked = None;
                f.suggest(String::new(), String::new(), Vec::new());
                if !f.base_typed {
                    let folder = source_url(v.trim()).and_then(|u| u.join(".").ok());
                    f.base = folder.map(|u| u.to_string()).unwrap_or_default();
                }
                f.url = v;
            }),
            ModMsg::PublishId(v) => self.edit_publish(|f| {
                f.id_typed = true;
                f.changes_id = true;
                f.mod_id = v;
            }),
            ModMsg::PublishDescription(v) => self.edit_publish(|f| {
                f.description_typed = true;
                f.description = v;
            }),
            ModMsg::PublishTopic(topic, on) => self.edit_publish(|f| {
                f.topics_picked = true;
                f.topics.retain(|t| *t != topic);
                if on && f.topics.len() < TOPICS_MAX {
                    f.topics.push(topic);
                    f.topics.sort();
                }
            }),
            ModMsg::PublishBase(v) => self.edit_publish(|f| {
                f.base = v;
                f.base_typed = true;
            }),
            ModMsg::PublishRepo(v) => self.edit_publish(|f| f.repo = v),
            ModMsg::PublishTag(v) => self.edit_publish(|f| f.tag = v),
            ModMsg::Publish => return self.publish(),
            ModMsg::Readme(m) => return self.update_readme(m),
            ModMsg::Vote(of, vote) => return self.vote(of, vote),
            ModMsg::Comment(of, m) => return self.update_comments(of, m),
            ModMsg::Marks {
                mods,
                known_to_friends,
                marks,
            } => return self.got_marks(mods, known_to_friends, marks),
            ModMsg::Marked(_, Ok(mark)) => self.keep_own_mark(mark),
            ModMsg::Marked(MarkChange::Vote(_), Err(e)) => {
                return self.fail(&format!("Could not save that: {e}"));
            }
            // only a count is lost, which is no news to the player
            ModMsg::Marked(MarkChange::Downloaded, Err(_)) => {}

            ModMsg::AskUninstall(d) => return self.ask_uninstall(d),
            ModMsg::Uninstall => return self.uninstall(),
            ModMsg::AskWithdraw(id) => {
                self.mods.withdrawing = id;
                self.mods.uninstalling = None;
            }
            ModMsg::Withdraw => return self.withdraw_mod(),
            ModMsg::Withdrawn(result) => {
                self.mods.taking_down = None;
                match result {
                    Ok(gone) => {
                        self.withdrawn(gone);
                        self.notice = Some("The mod is taken down.".into());
                        return self.refresh_mods();
                    }
                    Err(e) => return self.fail(&format!("Could not take the mod down: {e}")),
                }
            }
            ModMsg::Uninstalled(result) => {
                if let Err(e) = result {
                    self.notice = Some(format!("Could not uninstall the mod: {e}"));
                }
                self.mods.fresh = false;
                return vec![self.scan_mods()];
            }
            ModMsg::Scanned(Ok(mut scan)) => {
                if scan.number < self.mods.scan {
                    return Vec::new();
                }
                self.mods.scan = scan.number;
                // what came while the store was being read
                let came = self.mods.prompt.iter().flat_map(|p| &p.mods);
                for m in came.filter(|m| m.state == ModState::Downloaded) {
                    let d = m.fetch.digest;
                    if !scan.mods.iter().any(|i| i.digest == d) {
                        scan.mods.extend(self.installed_mod(&d).cloned());
                    }
                }
                self.mods.store = Some(scan.store);
                self.mods.installed = scan.mods;
                self.mods.commanders = scan.commanders;
                self.mods.downloaded = scan.downloaded;
                self.mods.problem = None;
                self.close_page_of_gone_mod();
                self.settle_updates();
                // an answer to a scan from before the banned units last changed
                let bans = self.room_mods().and_then(|mods| mods.last());
                let bans = bans.filter(|m| !m.bans.is_empty() && bans_as_said(m));
                if bans.is_some_and(|m| self.installed_mod(&m.digest).is_none()) {
                    self.mods.fresh = false;
                    return vec![self.scan_mods()];
                }
                self.mods.fresh = true;
                // a refusal of mods that were then lacking a file says nothing once they are whole
                if !self.missing_mods().is_empty() {
                    self.mods
                        .checked
                        .take_if(|(_, _, r)| matches!(r, Ok(Err(_))));
                }
                let mut fx = self.tell_mods_ready();
                let updates = self.ask_updates();
                if self.can_edit_mods()
                    || (self.page == Page::Mods && self.mods.filter == ModFilter::Installed)
                {
                    fx.extend(self.find_installed());
                }
                fx.extend(updates);
                return fx;
            }
            ModMsg::Scanned(Err(e)) => self.mods.problem = Some(e),
            ModMsg::Catalog { token, result } => {
                if self.mods.fetching != Some(token) {
                    return Vec::new();
                }
                self.mods.fetching = None;
                match result {
                    Ok((listings, versions)) => {
                        // a relay that is behind doesn't bring back what the player took down
                        let me = self.me;
                        let gone = std::mem::take(&mut self.mods.listings).into_iter();
                        let gone = gone.filter(|l| l.author == me && l.latest.is_none());
                        self.mods.listings = ModListing::newest(listings.into_iter().chain(gone));
                        self.mods.listed = versions;
                        self.mods.own_known = true;
                        self.learn_listed();
                        self.suggest_publish();
                        // whatever the filter hides now
                        let authors: Vec<PublicKey> = self
                            .all_mod_rows()
                            .iter()
                            .filter_map(|r| r.label.author)
                            .collect();
                        let mut fx: Vec<Effect> = self.ask_all_marks().into_iter().collect();
                        fx.extend(self.fetch_unknown_profiles(authors));
                        return fx;
                    }
                    Err(e) => return self.fail(&format!("Could not list mods: {e}")),
                }
            }
            ModMsg::Found { digests, versions } => return self.found_versions(digests, versions),
            ModMsg::Publishers { digests, result } => return self.got_publishers(digests, result),
            ModMsg::Updates { mods, result } => return self.got_updates(mods, result),
            ModMsg::Listing { of, result } => self.got_listing(&of, result),
            ModMsg::LookedUp { token, result } => return self.looked_up(token, result),
            ModMsg::Progress {
                token,
                digest,
                progress: now,
            } => {
                if let Some(form) = &mut self.mods.publish
                    && let PublishStage::Checking { token: t, progress } = &mut form.stage
                    && *t == token
                {
                    *progress = now;
                }
                if let Some(p) = self.mods.prompt.as_mut().filter(|p| p.token == token)
                    && let Some(m) = p.mods.iter_mut().find(|m| Some(m.fetch.digest) == digest)
                {
                    m.state = ModState::Fetching(now);
                }
            }
            ModMsg::Fetched {
                token,
                digest,
                result,
            } => return self.fetched(token, digest, result),
            ModMsg::LinkRead { token, result } => return self.link_read(token, result),
            ModMsg::Checked { token, result } => return self.checked(token, result),
            ModMsg::Published(Ok(())) => {
                // the relays may have answered since the check
                let repeats = self.mods.publish.take().and_then(|f| {
                    let (version, digest) = f.checked?;
                    self.repeated_version(f.mod_id.trim(), &version, &digest)
                });
                self.notice = Some(match repeats {
                    Some(warning) => format!("Mod published. {warning}"),
                    None => "Mod published.".into(),
                });
                return self.refresh_mods();
            }
            ModMsg::Published(Err(e)) => {
                if let Some(f) = &mut self.mods.publish {
                    f.stage = PublishStage::Editing;
                }
                // the version may be on the relays without its listing
                let mut fx = self.refresh_mods();
                fx.extend(self.fail(&format!("Could not publish the mod: {e}")));
                return fx;
            }
            ModMsg::Support { program, result } => {
                self.mods.support = Some((program, result));
                return self.tell_mods_ready();
            }
            ModMsg::SetChecked {
                program,
                set,
                result,
            } => {
                if self
                    .mods
                    .checking
                    .take_if(|(p, s)| *p == program && *s == set)
                    .is_none()
                {
                    return Vec::new();
                }
                let failed = result.is_err();
                let refused = matches!(result, Ok(Err(_)));
                let current = self.set_to_check();
                if current.is_some_and(|(p, s)| p == program && s == set) {
                    self.mods.checked = Some((program, set, result));
                    if failed {
                        return Vec::new();
                    }
                    // btm may have found a file damaged: the store is read again, so that the
                    // lobby notices too and offers the mod for download
                    if refused {
                        return vec![self.scan_mods()];
                    }
                }
                return self.tell_mods_ready();
            }
            ModMsg::ReleaseMods { id, result } => {
                self.mods.releases.insert(id, Some(result));
                return self.resume_download();
            }
        }
        Vec::new()
    }
}
