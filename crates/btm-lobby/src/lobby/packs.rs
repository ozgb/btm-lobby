//! Mod packs: saving, loading, publishing, and the mods of the last matches (docs/DESIGN.md 7.11).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use lobby_core::marks::{ModKey, Subject};
use lobby_core::mods::{
    DESCRIPTION_MAX, Digest, ModListing, ModVersion, RoomMod, TOPICS_MAX, Topic, check_mods,
    check_room_mods,
};
use lobby_core::packs::{PackBody, PackKey, PublishedPack};
use lobby_core::text::clean_text;
use lobby_core::{EventId, PublicKey};
use lobby_net::{Ended, ModSet, Outcome};

use super::{Connection, Effect, Lobby, Page, Session, Tab};
use crate::packs::{self, Credit, Events, Pack, PackChange, PackRef, Recent, add_recent, day};

/// How many mods of the packs listed are looked up by name, and how many in one request. The page
/// of a pack asks for its own.
const MODS_NAMED_MAX: usize = 1000;
const MODS_ASKED_AT_ONCE: usize = 100;

/// Work for the outside world about packs.
#[derive(Debug)]
pub enum PackEffect {
    /// Changes the saved packs and reads them; answered by `PackMsg::Saved`.
    Files(Vec<PackChange>),
    /// Reads the mods of the last matches; answered by `PackMsg::Recent`.
    ReadRecent,
    WriteRecent(Vec<Recent>),
    /// Asks the relays for the packs of `authors`, and of everyone too if `everyone`; answered
    /// by `PackMsg::Catalog`.
    Catalog {
        token: u64,
        authors: Vec<PublicKey>,
        everyone: bool,
    },
    /// Asks for these versions and all others of the same mods; answered by `PackMsg::Versions`.
    Versions {
        token: u64,
        events: Vec<EventId>,
    },
    /// Finds which mod each version a published pack names is of; answered by
    /// `PackMsg::Installed`.
    Install {
        pack: Box<Pack>,
        versions: Vec<EventId>,
    },
    /// Asks for the forks of `of` by the same rule as `Catalog`, and for the newest events of `also`;
    /// answered by `PackMsg::Forks`.
    Forks {
        token: u64,
        of: Option<PackKey>,
        also: Vec<PackKey>,
        authors: Vec<PublicKey>,
        everyone: bool,
    },
    /// Answered by `PackMsg::Published`.
    Publish(Box<ToPublish>),
    /// Answered by `PackMsg::Withdrawn`.
    Withdraw {
        id: String,
        last: Option<u64>,
        delete: bool,
    },
}

/// A pack to check and publish.
#[derive(Debug, Clone)]
pub struct ToPublish {
    pub pack: Pack,
    /// Its mods without the settings a room can't carry.
    pub mods: Vec<RoomMod>,
    /// The btm that has to take them.
    pub program: PathBuf,
    pub set: ModSet,
    /// Whose version of a mod the player picked.
    pub picks: HashMap<Digest, EventId>,
    pub followed: Vec<PublicKey>,
    pub names: HashMap<Digest, String>,
}

/// How publishing ended.
#[derive(Debug, Clone)]
pub enum PublishAnswer {
    Done(Box<Pack>),
    /// Several keys publish these, and the player has to say whose the pack names.
    Pick(Vec<(Digest, Vec<ModVersion>)>),
}

/// What happens to the lobby's packs.
#[derive(Debug, Clone)]
pub enum PackMsg {
    /// Asks for the name to publish the game's mods under; the form to publish them comes next.
    PublishGame,
    /// Asks for the name to bookmark these mods under, with one filled in.
    Bookmark(ModsOf),
    /// Text typed for that name.
    Name(String),
    /// Saves them as a pack of that name.
    Save,
    CloseSave,
    /// Loads a list in place of the game's mods, after a question when there are any.
    Pick(Source),
    Ask(Question),
    /// Answers the question.
    Answer(bool),
    PlayAgain,
    /// Forgets the mods of one of the last matches, or of all.
    Forget(Option<usize>),

    OpenLoader,
    CloseLoader,
    /// Adds a list to those to load, or takes it out.
    Tick(Source),
    /// Plays another version of a list's mod.
    Version(Source, Digest, Digest),
    /// Sets every version at once: the latest, or the pack's.
    Latest(bool),
    /// Plays a mod that is there already as this list has it.
    Theirs(Source, Digest, bool),
    /// Loads the ticked lists: on top of the game's mods, or in their place.
    Load {
        add: bool,
    },

    /// Shows packs on the mods page, or mods again.
    Show(bool),
    Filter(PackFilter),
    Search(String),
    Refresh,
    Open(Option<PackRef>),
    Install(PackRef),
    /// Makes a private pack of the player's own from a saved one.
    Fork(PackRef),

    Edit(String),
    CloseForm,
    FormName(String),
    FormDescription(String),
    FormTopic(Topic, bool),
    FormPick(Digest, EventId),
    FormSave,
    Publish,

    /// The saved packs, and why a change of them failed.
    Saved(Vec<Pack>, Option<String>),
    Recent(Vec<Recent>),
    Catalog {
        token: u64,
        result: Result<Vec<PublishedPack>, String>,
    },
    Versions {
        token: u64,
        result: Result<(Vec<ModListing>, Vec<ModVersion>), String>,
    },
    Forks {
        token: u64,
        result: Result<Vec<PublishedPack>, String>,
    },
    Installed(Box<Pack>),
    Published(Result<PublishAnswer, String>),
    Withdrawn {
        id: String,
        delete: bool,
        result: Result<(), String>,
    },
}

/// A saved list of mods.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    Pack(PackRef),
    /// Of the last matches, counted from the newest.
    Recent(usize),
}

/// Whose mods to bookmark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModsOf {
    /// The form or room the player is in.
    Game,
    LastMatch,
    Recent(usize),
    Listing {
        game: String,
        host: PublicKey,
    },
}

/// What the player is asked before it is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    /// Loading it drops the game's mods.
    Load(Source),
    Delete(PackRef),
    /// Making the player's pack with this id private.
    Withdraw(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PackFilter {
    #[default]
    All,
    Installed,
    Mine,
    Topic(Topic),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackState {
    Private,
    Public,
    /// Public, with changes that aren't published.
    Changed,
    /// Someone else's, or the player's from another computer.
    Installed,
    Install,
}

/// A pack of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackRow {
    pub at: PackRef,
    pub author: PublicKey,
    pub followed: bool,
    pub name: String,
    pub description: String,
    pub topics: Vec<Topic>,
    pub mods: Vec<RoomMod>,
    /// How many of its mods aren't from someone the player follows.
    pub strangers: usize,
    /// How many of its mods have a newer version, in the player's own packs.
    pub outdated: usize,
    pub state: PackState,
    /// The relays have a newer version than the copy here.
    pub newer: bool,
    pub forked_from: Option<PackKey>,
}

impl PackRow {
    pub fn count(&self) -> usize {
        self.mods.iter().filter(|m| m.bans.is_empty()).count()
    }

    pub fn banned(&self) -> usize {
        self.mods.iter().map(|m| m.bans.len()).sum()
    }
}

/// The "Load pack" screen.
#[derive(Debug, Default)]
pub struct Loader {
    /// In the order they are loaded.
    pub picked: Vec<Source>,
    versions: HashMap<(Source, Digest), Digest>,
    theirs: HashSet<(Source, Digest)>,
    known: Vec<ModVersion>,
    listings: Vec<ModListing>,
    asked: HashSet<EventId>,
    waiting: HashMap<u64, Vec<EventId>>,
    /// Why newer versions can't be looked up.
    pub failed: Option<String>,
}

impl Loader {
    pub fn is_looking(&self) -> bool {
        !self.waiting.is_empty()
    }
}

/// A version of a mod to choose in the loader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionChoice {
    pub digest: Digest,
    pub version: String,
    pub latest: bool,
    /// The one the list has.
    pub packs: bool,
}

/// A mod that several of the lists to load have, not all in the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub source: Source,
    pub digest: Digest,
    pub there: RoomMod,
    pub theirs: RoomMod,
    pub takes_theirs: bool,
}

/// The name, description and tags of one of the player's packs, being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackForm {
    pub id: String,
    pub name: String,
    pub description: String,
    pub topics: Vec<Topic>,
    pub is_publishing: bool,
    /// Where the game is whose mods these are, to go back to.
    pub from: Option<Tab>,
    pub picks: Vec<(Digest, Vec<ModVersion>)>,
    pub picked: HashMap<Digest, EventId>,
}

impl PackForm {
    fn new(p: &Pack, from: Option<Tab>) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            description: p.description.clone(),
            topics: p.topics.clone(),
            is_publishing: false,
            from,
            picks: Vec::new(),
            picked: HashMap::new(),
        }
    }
}

/// Mods to save as a pack once they have a name.
#[derive(Debug, Clone, PartialEq)]
pub struct PackToSave {
    pub name: String,
    /// A bookmark is always a new pack and stays private. The other kind replaces the player's
    /// pack of its name, and the form to publish it comes next.
    pub is_bookmark: bool,
    pub mods: Vec<RoomMod>,
    events: Events,
}

/// What the lobby knows about packs.
#[derive(Debug, Default)]
pub(super) struct Packs {
    saved: Vec<Pack>,
    recent: Vec<Recent>,
    saving: Option<PackToSave>,
    /// The id and mods of the pack whose form opens once it is saved.
    publish_next: Option<(String, Vec<RoomMod>)>,
    question: Option<Question>,
    /// The version each mod was installed as, or a loaded list names.
    origins: Events,
    /// What the player plays alone now.
    playing: Option<Recent>,
    last: Option<Recent>,
    published: Vec<PublishedPack>,
    /// The relays have said which packs the player published.
    own_known: bool,
    fetching: Option<u64>,
    shown: bool,
    filter: PackFilter,
    search: String,
    open: Option<PackRef>,
    /// The pack the forks were last asked for, and whether it was public then.
    forks_for: Option<(PackRef, bool)>,
    /// The query for the forks of the open pack.
    forks_asked: Option<u64>,
    forks_failed: Option<String>,
    /// What it found, kept apart as a new list of packs may not have them.
    related: Vec<PublishedPack>,
    form: Option<PackForm>,
    loader: Option<Loader>,
}

fn files(changes: Vec<PackChange>) -> Effect {
    Effect::Packs(PackEffect::Files(changes))
}

fn save(pack: Pack) -> Effect {
    files(vec![PackChange::Save {
        pack: Box::new(pack),
        new: false,
    }])
}

impl Lobby {
    /// Every saved pack, by name.
    pub fn packs(&self) -> &[Pack] {
        &self.packs.saved
    }

    /// The mods of the last matches, the newest first.
    pub fn recent_mods(&self) -> &[Recent] {
        &self.packs.recent
    }

    /// What the player is naming, to save it as a pack.
    pub fn pack_to_save(&self) -> Option<&PackToSave> {
        self.packs.saving.as_ref()
    }

    /// The player's saved pack that has the name typed.
    pub fn pack_of_that_name(&self) -> Option<&Pack> {
        packs::with_name(&self.packs.saving.as_ref()?.name, &self.packs.saved)
    }

    pub fn pack_question(&self) -> Option<&Question> {
        self.packs.question.as_ref()
    }

    fn saved_pack(&self, at: &PackRef) -> Option<&Pack> {
        self.packs.saved.iter().find(|p| p.at() == *at)
    }

    /// The name and the mods of a list.
    pub fn source(&self, s: &Source) -> Option<(String, &[RoomMod])> {
        let (name, mods, _) = self.source_with_events(s)?;
        Some((name, mods))
    }

    fn source_with_events(&self, s: &Source) -> Option<(String, &[RoomMod], &Events)> {
        match s {
            Source::Pack(at) => {
                let p = self.saved_pack(at)?;
                Some((p.name.clone(), &p.mods, &p.events))
            }
            Source::Recent(i) => {
                let r = self.packs.recent.get(*i)?;
                Some((self.recent_name(r), &r.mods, &r.events))
            }
        }
    }

    /// How a match of the past is called: as the pack with its mods, if there is one.
    pub fn recent_name(&self, r: &Recent) -> String {
        let game = if r.title.is_empty() {
            "Single player".to_string()
        } else {
            clean_text(&r.title, 64)
        };
        match self.bookmarked(&r.mods) {
            Some(p) => format!("{} ({game})", p.name),
            None => game,
        }
    }

    /// The player's pack that has exactly these mods.
    pub fn bookmarked(&self, mods: &[RoomMod]) -> Option<&Pack> {
        let mut own = self.packs.saved.iter().filter(|p| p.by.is_none());
        own.find(|p| p.mods == mods)
    }

    fn mods_of(&self, of: &ModsOf) -> Option<(&str, &[RoomMod])> {
        match of {
            ModsOf::Game => {
                let title = match (&self.session, &self.host_form) {
                    (Session::None, Some(f)) if f.single => "",
                    (Session::None, Some(f)) => &f.title,
                    _ => self.room_title(),
                };
                Some((title, self.room_mods()?))
            }
            ModsOf::LastMatch => self
                .packs
                .last
                .as_ref()
                .map(|r| (&r.title[..], &r.mods[..])),
            ModsOf::Recent(i) => self
                .packs
                .recent
                .get(*i)
                .map(|r| (&r.title[..], &r.mods[..])),
            ModsOf::Listing { .. } => None,
        }
    }

    fn open_bookmark(&mut self, of: &ModsOf) {
        let listing = match of {
            ModsOf::Listing { game, host } => {
                let mut games = self.games().into_iter();
                games.find(|l| l.game == *game && l.host == *host)
            }
            _ => None,
        };
        let found = match &listing {
            Some(l) => l.content.mods.as_deref().map(|m| (&l.content.title[..], m)),
            None => self.mods_of(of),
        };
        let Some((title, mods)) = found.filter(|(_, m)| !m.is_empty()) else {
            return;
        };
        if self.bookmarked(mods).is_some() {
            return;
        }
        let name = match clean_text(title, 64) {
            t if t.is_empty() => format!("Mods of {}", day(self.now)),
            t => t,
        };
        let known = match of {
            ModsOf::LastMatch => self.packs.last.as_ref().map(|r| &r.events),
            ModsOf::Recent(i) => self.packs.recent.get(*i).map(|r| &r.events),
            _ => None,
        };
        self.packs.saving = Some(PackToSave {
            name,
            is_bookmark: true,
            mods: mods.to_vec(),
            events: self.events_of(mods, known),
        });
    }

    /// The version event of each of these mods, as far as the lobby can tell whose it is.
    fn events_of(&self, mods: &[RoomMod], known: Option<&Events>) -> Events {
        let versions: Vec<ModVersion> = self.known_versions().cloned().collect();
        let listed = mods.iter().filter(|m| m.bans.is_empty());
        listed
            .filter_map(|m| {
                let d = m.digest;
                let from = known
                    .and_then(|k| k.get(&d))
                    .or_else(|| self.packs.origins.get(&d));
                let id = from.copied().or_else(|| {
                    let follows = |pk: &PublicKey| self.is_following(pk);
                    match packs::credit(&d, None, &versions, &self.me, follows) {
                        Credit::One(id) => {
                            let by = versions.iter().find(|v| v.id == id)?.author;
                            (by == self.me || self.is_following(&by)).then_some(id)
                        }
                        Credit::Several(_) | Credit::Nobody => None,
                    }
                });
                Some((d, id?))
            })
            .collect()
    }

    /// Notes which version a mod was installed as. One that a list named (`listed`) stays.
    pub(super) fn note_origin(&mut self, v: &ModVersion, listed: bool) {
        if !listed || !self.packs.origins.contains_key(&v.digest) {
            self.packs.origins.insert(v.digest, v.id);
        }
    }

    fn publish_game(&mut self) -> Vec<Effect> {
        let mods = self.room_mods().unwrap_or_default().to_vec();
        if mods.is_empty() {
            return Vec::new();
        }
        if self.packs.form.as_ref().is_some_and(|f| f.is_publishing) {
            return self.fail("Another mod pack is still being published.");
        }
        let name = match (self.public_pack_with(&mods), self.bookmarked(&mods)) {
            (None, Some(p)) => p.name.clone(),
            _ => String::new(),
        };
        self.packs.saving = Some(PackToSave {
            name,
            is_bookmark: false,
            events: self.events_of(&mods, None),
            mods,
        });
        Vec::new()
    }

    /// The player's pack with exactly these mods that others can see as it is.
    pub fn public_pack_with(&self, mods: &[RoomMod]) -> Option<&Pack> {
        let mut own = self.packs.saved.iter().filter(|p| p.by.is_none());
        own.find(|p| p.mods == mods && p.created_at.is_some() && !p.is_changed())
    }

    /// Where the game is whose mods can be published, unless a match has taken its place.
    fn game_tab(&self) -> Option<Tab> {
        if !self.tabs().contains(&Tab::Mods) {
            return None;
        }
        if self.is_in_session() {
            return Some(Tab::Room);
        }
        self.host_form.is_some().then_some(Tab::Games)
    }

    /// Whether the form is for the mods of the game that is open.
    pub fn publishes_game(&self) -> bool {
        let form = self.packs.form.as_ref();
        form.is_some_and(|f| f.from.is_some() && f.from == self.game_tab())
    }

    /// The form would come up over the mods of the next game.
    pub(super) fn drop_form_of_past_game(&mut self) {
        let now = self.game_tab();
        self.packs
            .form
            .take_if(|f| !f.is_publishing && f.from.is_some() && f.from != now);
    }

    /// Shows the form over the mods page, which lists mods and not packs while a game is open.
    fn open_form_from_game(&mut self, p: &Pack) -> Vec<Effect> {
        let from = self.game_tab();
        if from.is_none() {
            self.notice = Some(format!(
                "Saved as the mod pack {}, but not published. You can publish it under Mod packs on the mods page.",
                p.name
            ));
            return Vec::new();
        }
        self.packs.form = Some(PackForm::new(p, from));
        self.open_tab(Tab::Mods)
    }

    /// Opens the form once the pack to publish is saved with the game's mods.
    fn publish_saved(&mut self) -> Vec<Effect> {
        let Some((id, mods)) = &self.packs.publish_next else {
            return Vec::new();
        };
        let saved = self.saved_pack(&PackRef::own(id));
        // another change may have been written first
        let Some(p) = saved.filter(|p| p.mods == *mods).cloned() else {
            return Vec::new();
        };
        self.packs.publish_next = None;
        self.open_form_from_game(&p)
    }

    /// Goes back to the game whose mods the form had, unless the player has left the form's page.
    fn back_to_game(&mut self, from: Option<Tab>) -> Vec<Effect> {
        match from {
            Some(tab) if self.page == Page::Mods => self.open_tab(tab),
            _ => Vec::new(),
        }
    }

    fn save_named(&mut self) -> Vec<Effect> {
        let Some(s) = &self.packs.saving else {
            return Vec::new();
        };
        let is_bookmark = s.is_bookmark;
        let there = self.pack_of_that_name().filter(|p| p.mods == s.mods);
        if let Some(p) = there.filter(|_| !is_bookmark).cloned() {
            self.packs.saving = None;
            return self.open_form_from_game(&p);
        }
        let new = is_bookmark || self.pack_of_that_name().is_none();
        let make = if is_bookmark { Pack::new } else { Pack::named };
        // a name of nothing that can be shown leaves the window open
        let Some(mut pack) = make(&s.name, s.mods.clone(), &self.packs.saved) else {
            return Vec::new();
        };
        if new {
            pack.id = self.fresh_id(&pack.name);
        }
        pack.events = s.events.clone();
        self.packs.saving = None;
        if is_bookmark {
            self.notice = Some(format!(
                "Bookmarked as {}. Only you can see it, under Mod packs on the mods page.",
                pack.name
            ));
        } else {
            self.packs.publish_next = Some((pack.id.clone(), pack.mods.clone()));
        }
        vec![files(vec![PackChange::Save {
            pack: Box::new(pack),
            new,
        }])]
    }

    fn load_source(&mut self, s: &Source) -> Vec<Effect> {
        let Some((name, mods, events)) = self.source_with_events(s) else {
            return Vec::new();
        };
        let (mods, events) = (mods.to_vec(), events.clone());
        self.load_mods(name, mods, events)
    }

    /// Puts mods in the game in place of its own, after the download prompt when some of them
    /// aren't installed.
    fn load_mods(&mut self, name: String, mods: Vec<RoomMod>, events: Events) -> Vec<Effect> {
        if !self.can_edit_mods() {
            return Vec::new();
        }
        let listed = mods.iter().filter(|m| m.bans.is_empty());
        let missing: Vec<Digest> = listed
            .map(|m| m.digest)
            .filter(|d| self.installed_mod(d).is_none())
            .collect();
        self.packs.origins.extend(events);
        if missing.is_empty() {
            return self.put_mods(&name, &mods);
        }
        self.open_prompt_for(missing, name, mods)
    }

    /// Takes away the settings that the mod doesn't take, and says which of the room's those were.
    pub(super) fn fit_settings(&self, m: &mut RoomMod) -> Vec<String> {
        let mut left_out = Vec::new();
        let Some(manifest) = self.installed_mod(&m.digest).map(|i| i.manifest.clone()) else {
            return left_out;
        };
        // a pack made for playing alone has the settings that no room sends
        let single = self.is_single_form();
        let own = manifest.client_settings.iter().filter(|_| single);
        let known: Vec<_> = manifest.settings.iter().chain(own).collect();
        m.settings.retain(|name, value| {
            let ok = known
                .iter()
                .any(|s| s.name == *name && s.kind.accepts(value));
            if !ok && !manifest.client_settings.iter().any(|s| s.name == *name) {
                left_out.push(format!("{name} of {}", manifest.name));
            }
            ok
        });
        left_out
    }

    pub(super) fn put_mods(&mut self, name: &str, list: &[RoomMod]) -> Vec<Effect> {
        let single = self.is_single_form();
        let mut left_out = Vec::new();
        let mut mods: Vec<RoomMod> = list.iter().filter(|m| m.bans.is_empty()).cloned().collect();
        for m in &mut mods {
            left_out.extend(self.fit_settings(m));
        }
        let bans = list.iter().flat_map(|m| m.bans.iter().cloned());
        let bans: BTreeSet<String> = bans.collect();
        let mut says = String::new();
        if !left_out.is_empty() {
            says = format!(
                " These settings are at their defaults, as the mod doesn't take the pack's: {}.",
                left_out.join(", ")
            );
        }
        if !single {
            mods.extend(crate::units::ban_mod(bans));
        } else if !bans.is_empty() {
            // its form can't show or change them
            says += " Its banned units are left out, as only a room can ban units.";
        }
        let before = self.notice.take();
        let fx = self.edit_all_mods(|all| *all = mods);
        if self.notice.is_none() {
            self.notice = if says.is_empty() {
                before
            } else {
                Some(format!("{name} was loaded.{says}"))
            };
        }
        fx
    }

    /// The mods of the last match in a room, while its outcome shows.
    pub fn last_match_mods(&self) -> Option<&[RoomMod]> {
        let last = self
            .packs
            .last
            .as_ref()
            .filter(|_| self.outcome.is_some())?;
        Some(&last.mods)
    }

    /// The player starts playing alone with these mods.
    pub(super) fn note_single_start(&mut self, mods: &[RoomMod]) {
        self.packs.playing = (!mods.is_empty()).then(|| Recent {
            played_at: self.now,
            title: String::new(),
            map: String::new(),
            host: None,
            events: self.events_of(mods, None),
            mods: mods.to_vec(),
        });
    }

    /// Keeps the mods of the match that just ended, when it was played.
    pub(super) fn note_match(&mut self, result: &Result<Ended, String>) -> Option<Effect> {
        self.packs.last = None;
        // a match only watched isn't one this player played
        if self.is_watching() {
            return None;
        }
        let mut recent = if self.playing_alone {
            self.packs.playing.take()?
        } else {
            let mods = self.room_mods().filter(|m| !m.is_empty())?.to_vec();
            let recent = Recent {
                played_at: self.now,
                title: self.room_title().to_string(),
                map: self.room_map().to_string(),
                host: match &self.session {
                    Session::Guest(g) => Some(g.listing.host),
                    _ => None,
                },
                events: self.events_of(&mods, None),
                mods,
            };
            self.packs.last = Some(recent.clone());
            recent
        };
        recent.played_at = self.now;
        let stopped = self.kill_requested || self.left.is_some();
        let played = match result.as_ref().ok()?.outcome {
            Outcome::Error | Outcome::NeverStarted => false,
            Outcome::Stopped => !stopped,
            _ => true,
        };
        if !played {
            return None;
        }
        self.drop_recent_picks();
        add_recent(&mut self.packs.recent, recent);
        Some(self.write_recent())
    }

    /// Takes back what was picked of the last matches: a pick is a place in a list that changes.
    fn drop_recent_picks(&mut self) {
        if matches!(self.packs.question, Some(Question::Load(Source::Recent(_)))) {
            self.packs.question = None;
        }
        if let Some(l) = &mut self.packs.loader {
            let pack = |s: &Source| matches!(s, Source::Pack(_));
            l.picked.retain(pack);
            l.versions.retain(|(s, _), _| pack(s));
            l.theirs.retain(|(s, _)| pack(s));
        }
    }

    fn write_recent(&self) -> Effect {
        Effect::Packs(PackEffect::WriteRecent(self.packs.recent.clone()))
    }

    fn play_again(&mut self) -> Vec<Effect> {
        let Some(last) = self.packs.last.clone().filter(|_| self.outcome.is_some()) else {
            return Vec::new();
        };
        self.outcome = None;
        self.page = Page::Games;
        self.host_form = None;
        self.forget_form_mods();
        self.close_loader();
        let mut fx = self.open_host_form(false);
        let name = self.recent_name(&last);
        fx.extend(self.load_mods(name, last.mods, last.events));
        fx
    }

    /// The "Load pack" screen, over the form or room it is for.
    pub fn loader(&self) -> Option<&Loader> {
        let shown = self.can_edit_mods() && self.mod_prompt().is_none();
        self.packs.loader.as_ref().filter(|_| shown)
    }

    pub(super) fn close_loader(&mut self) {
        self.packs.loader = None;
        if !matches!(
            self.packs.question,
            Some(Question::Delete(_) | Question::Withdraw(_))
        ) {
            self.packs.question = None;
        }
    }

    /// Every list to choose from in the loader.
    pub fn sources(&self) -> Vec<Source> {
        let packs = self.packs.saved.iter().map(|p| Source::Pack(p.at()));
        let recent = (0..self.packs.recent.len()).map(Source::Recent);
        packs.chain(recent).collect()
    }

    fn tick_source(&mut self, s: Source) -> Vec<Effect> {
        let events: Vec<EventId> = self
            .source_with_events(&s)
            .map(|(_, _, e)| e.values().copied().collect())
            .unwrap_or_default();
        let online = matches!(self.connection, Connection::Online(_));
        let token = self.next_token();
        let Some(l) = &mut self.packs.loader else {
            return Vec::new();
        };
        if l.picked.contains(&s) {
            l.picked.retain(|p| *p != s);
            l.versions.retain(|(p, _), _| *p != s);
            l.theirs.retain(|(p, _)| *p != s);
            return Vec::new();
        }
        l.picked.push(s);
        if !online {
            l.failed = Some("not connected to a relay".into());
            return Vec::new();
        }
        let events: Vec<EventId> = events.into_iter().filter(|e| l.asked.insert(*e)).collect();
        if events.is_empty() {
            return Vec::new();
        }
        l.failed = None;
        l.waiting.insert(token, events.clone());
        vec![Effect::Packs(PackEffect::Versions { token, events })]
    }

    /// The versions of a list's mod to choose from: the list's own first, then the others its
    /// publisher released, the newest first.
    pub fn version_choices(&self, s: &Source, d: &Digest) -> Vec<VersionChoice> {
        let mut out = vec![VersionChoice {
            digest: *d,
            version: self.mod_label(d).version,
            latest: false,
            packs: true,
        }];
        let event = self
            .source_with_events(s)
            .and_then(|(_, _, e)| e.get(d).copied());
        let Some(l) = &self.packs.loader else {
            return out;
        };
        let named = l
            .known
            .iter()
            .find(|v| Some(v.id) == event && v.digest == *d);
        let Some((named, id)) = named.and_then(|v| Some((v, v.mod_id.as_ref()?))) else {
            return out;
        };
        out[0].version = named.shown_version();
        let mut same: Vec<&ModVersion> = l
            .known
            .iter()
            .filter(|v| v.author == named.author && v.mod_id.as_ref() == Some(id))
            .collect();
        same.sort_by_key(|v| std::cmp::Reverse((v.created_at, v.id)));
        for v in same {
            if !out.iter().any(|c| c.digest == v.digest) {
                out.push(VersionChoice {
                    digest: v.digest,
                    version: v.shown_version(),
                    latest: false,
                    packs: false,
                });
            }
        }
        let mut listings = l.listings.iter();
        let listing = listings.find(|l| l.author == named.author && l.mod_id == *id);
        if let Some(listing) = listing {
            for c in &mut out {
                c.latest = listing.latest.is_some_and(|l| l.digest == c.digest);
            }
        }
        out
    }

    /// The version of a list's mod that will be loaded.
    pub fn chosen_version(&self, s: &Source, d: &Digest) -> Digest {
        let l = self.packs.loader.as_ref();
        let chosen = l.and_then(|l| l.versions.get(&(s.clone(), *d)));
        chosen.copied().unwrap_or(*d)
    }

    fn choose_versions(&mut self, latest: bool) {
        let mut chosen = HashMap::new();
        let picked = self.packs.loader.as_ref().map(|l| l.picked.clone());
        for s in picked.iter().flatten().filter(|_| latest) {
            let mods = self.source(s).map(|(_, m)| m).unwrap_or_default();
            for m in mods.iter().filter(|m| m.bans.is_empty()) {
                let choices = self.version_choices(s, &m.digest);
                if let Some(c) = choices.iter().find(|c| c.latest) {
                    chosen.insert((s.clone(), m.digest), c.digest);
                }
            }
        }
        if let Some(l) = &mut self.packs.loader {
            l.versions = chosen;
        }
    }

    /// Whether two digests are versions of one mod by one key.
    fn is_same_mod(&self, a: &Digest, b: &Digest) -> bool {
        let of = |d: Digest| {
            let looked_up = self.packs.loader.iter().flat_map(|l| &l.known);
            let known = self.known_versions().chain(looked_up);
            known
                .filter(move |v| v.digest == d)
                .filter_map(|v| Some((v.author, v.mod_id.as_deref()?)))
        };
        a == b || of(*a).any(|k| of(*b).any(|o| o == k))
    }

    /// The mods the game would have with the ticked lists, on top of its own or in their place,
    /// and where two of them disagree about a mod.
    pub fn combined(&self, add: bool) -> Result<(Vec<RoomMod>, Vec<Difference>), String> {
        let mut out: Vec<RoomMod> = Vec::new();
        let mut bans = BTreeSet::new();
        let mut differences = Vec::new();
        for m in self.room_mods().unwrap_or_default().iter().filter(|_| add) {
            if m.bans.is_empty() {
                out.push(m.clone());
            }
            bans.extend(m.bans.iter().cloned());
        }
        let Some(l) = &self.packs.loader else {
            return Ok((out, differences));
        };
        for s in &l.picked {
            let Some((name, mods)) = self.source(s) else {
                continue;
            };
            let mut own = HashSet::new();
            for m in mods {
                if !m.bans.is_empty() {
                    bans.extend(m.bans.iter().cloned());
                    continue;
                }
                let theirs = RoomMod {
                    digest: self.chosen_version(s, &m.digest),
                    ..m.clone()
                };
                if !own.insert(theirs.digest) {
                    let twice = self.mod_label(&theirs.digest).name;
                    return Err(format!("With these versions {name} has {twice} twice."));
                }
                let same = |o: &RoomMod| self.is_same_mod(&o.digest, &theirs.digest);
                match out.iter().position(same) {
                    None => out.push(theirs),
                    Some(at) if out[at] != theirs => {
                        let takes_theirs = l.theirs.contains(&(s.clone(), m.digest));
                        differences.push(Difference {
                            source: s.clone(),
                            digest: m.digest,
                            there: out[at].clone(),
                            theirs: theirs.clone(),
                            takes_theirs,
                        });
                        if takes_theirs {
                            out[at] = theirs;
                        }
                    }
                    Some(_) => {}
                }
            }
        }
        out.extend(crate::units::ban_mod(bans));
        let check = if self.is_single_form() {
            check_mods
        } else {
            check_room_mods
        };
        check(&out).map_err(|e| format!("Together these can't be used: {e}."))?;
        Ok((out, differences))
    }

    fn load_ticked(&mut self, add: bool) -> Vec<Effect> {
        let Some(l) = self.packs.loader.as_ref().filter(|l| !l.picked.is_empty()) else {
            return Vec::new();
        };
        let mods = match self.combined(add) {
            Ok((mods, _)) => mods,
            Err(e) => return self.fail(&e),
        };
        let mut events = Events::new();
        let mut names = Vec::new();
        for s in &l.picked {
            let Some((name, _, named)) = self.source_with_events(s) else {
                continue;
            };
            names.push(name);
            for (d, id) in named {
                let key = l.known.iter().find(|v| v.id == *id);
                let key = key.map(|v| (v.author, v.mod_id.clone()));
                let chosen = self.chosen_version(s, d);
                let id = if chosen == *d {
                    Some(*id)
                } else {
                    let mut known = l.known.iter();
                    known
                        .find(|v| v.digest == chosen && Some((v.author, v.mod_id.clone())) == key)
                        .map(|v| v.id)
                };
                if let Some(id) = id {
                    events.entry(chosen).or_insert(id);
                }
            }
        }
        self.packs.loader = None;
        self.load_mods(names.join(" and "), mods, events)
    }

    /// Whether the mods page lists packs.
    pub fn shows_packs(&self) -> bool {
        self.packs.shown
    }

    /// Has the mods page show mods.
    pub(super) fn show_mods(&mut self) {
        self.packs.shown = false;
    }

    pub fn pack_filter(&self) -> PackFilter {
        self.packs.filter
    }

    pub fn pack_search(&self) -> &str {
        &self.packs.search
    }

    pub fn is_fetching_packs(&self) -> bool {
        self.packs.fetching.is_some()
    }

    pub fn pack_form(&self) -> Option<&PackForm> {
        self.packs.form.as_ref()
    }

    pub fn open_pack_ref(&self) -> Option<&PackRef> {
        self.packs.open.as_ref()
    }

    /// The pack whose page is open.
    pub fn open_pack(&self) -> Option<PackRow> {
        let at = self.packs.open.as_ref()?;
        self.all_pack_rows().into_iter().find(|r| r.at == *at)
    }

    fn all_pack_rows(&self) -> Vec<PackRow> {
        let live = |p: &PublishedPack| p.content().is_some();
        let published = self.packs.published.iter().filter(|p| live(p));
        let mut rows: Vec<PackRow> = Vec::new();
        for p in &self.packs.saved {
            let at = p.at();
            let newer = published.clone().any(|o| {
                self.pack_ref(o) == at && p.created_at.is_some_and(|mine| o.created_at > mine)
            });
            let state = match (p.by, p.created_at) {
                (None, None) => PackState::Private,
                (None, _) if p.is_changed() => PackState::Changed,
                (None, _) => PackState::Public,
                (Some(_), _) => PackState::Installed,
            };
            let row = self.pack_row(at, &p.name, &p.description, &p.topics, &p.mods, state);
            let own = p.listed().filter(|_| p.by.is_none());
            let outdated = own.filter(|m| self.has_newer(&m.digest, &p.events)).count();
            rows.push(PackRow {
                newer,
                outdated,
                forked_from: p.forked_from.clone(),
                ..row
            });
        }
        for o in published {
            let at = self.pack_ref(o);
            let own_copy = |p: &Pack| p.at() == at && (p.by.is_some() || p.created_at.is_some());
            if let Some(c) = o.content()
                && !self.packs.saved.iter().any(own_copy)
            {
                let state = PackState::Install;
                let row = self.pack_row(at, &c.name, &c.description, &c.topics, &c.mods, state);
                rows.push(PackRow {
                    forked_from: c.forked_from.clone(),
                    ..row
                });
            }
        }
        rows.sort_by_cached_key(|r| {
            (
                r.author != self.me,
                !r.followed,
                r.name.to_lowercase(),
                r.at.id.clone(),
            )
        });
        rows
    }

    fn pack_key(&self, at: &PackRef) -> PackKey {
        PackKey {
            author: at.by.unwrap_or(self.me),
            id: at.id.clone(),
        }
    }

    /// What players vote and comment on for this pack; a private one is known to nobody else.
    pub fn pack_subject(&self, r: &PackRow) -> Option<Subject> {
        (r.state != PackState::Private).then(|| self.pack_key(&r.at).into())
    }

    pub(super) fn open_pack_subject(&self) -> Option<Subject> {
        self.open_pack().and_then(|r| self.pack_subject(&r))
    }

    /// Asks for the votes and the comments on the pack whose page is open.
    fn ask_feedback(&mut self) -> Vec<Effect> {
        let Some(of) = self.open_pack_subject() else {
            return Vec::new();
        };
        let marks = self.ask_marks(vec![of.clone()]);
        marks.into_iter().chain([self.ask_comments(of)]).collect()
    }

    /// The pack that this one says it was copied from, when the lobby knows it.
    pub fn origin_of(&self, r: &PackRow) -> Option<PackRow> {
        let from = r.forked_from.as_ref()?;
        let mut rows = self.all_pack_rows().into_iter();
        rows.find(|o| self.pack_key(&o.at) == *from)
    }

    /// The packs that say they were copied from this one, by the rule of the list.
    pub fn forks_of(&self, r: &PackRow) -> Vec<PackRow> {
        let of = self.pack_key(&r.at);
        let mut rows = self.all_pack_rows();
        rows.retain(|o| {
            o.forked_from.as_ref() == Some(&of)
                && o.at != r.at
                && (o.followed || o.at.by.is_none() || self.shows_everyones_mods())
        });
        rows
    }

    pub fn is_asking_forks(&self) -> bool {
        self.packs.forks_asked.is_some()
    }

    pub fn forks_failed(&self) -> Option<&str> {
        self.packs.forks_failed.as_deref()
    }

    fn ask_forks(&mut self) -> Option<Effect> {
        self.packs.forks_asked = None;
        self.packs.forks_failed = None;
        self.packs.forks_for = None;
        self.packs.related.clear();
        let r = self.open_pack()?;
        let key = self.pack_key(&r.at);
        let public = r.state != PackState::Private;
        self.packs.forks_for = Some((r.at.clone(), public));
        // a new list of packs may not have the one whose page this is
        let open = self.packs.published.iter().filter(|p| p.key() == key);
        self.packs.related = open.cloned().collect();
        let of = public.then(|| key.clone());
        if of.is_none() && r.forked_from.is_none() {
            return None;
        }
        if !matches!(self.connection, Connection::Online(_)) {
            self.packs.forks_failed = Some("not connected to a relay".into());
            return None;
        }
        let known = self
            .packs
            .published
            .iter()
            .filter(|p| of.is_some() && p.content().is_some_and(|c| c.forked_from == of));
        let mut also: Vec<PackKey> = known.map(PublishedPack::key).collect();
        also.extend(r.forked_from);
        also.extend(of.clone());
        let token = self.next_token();
        self.packs.forks_asked = Some(token);
        Some(Effect::Packs(PackEffect::Forks {
            token,
            of,
            also,
            authors: self.followed_authors(),
            everyone: self.shows_everyones_mods(),
        }))
    }

    fn pack_ref(&self, p: &PublishedPack) -> PackRef {
        PackRef {
            by: (p.author != self.me).then_some(p.author),
            id: p.id.clone(),
        }
    }

    fn pack_row(
        &self,
        at: PackRef,
        name: &str,
        description: &str,
        topics: &[Topic],
        mods: &[RoomMod],
        state: PackState,
    ) -> PackRow {
        let author = at.by.unwrap_or(self.me);
        let listed = || mods.iter().filter(|m| m.bans.is_empty());
        let strange =
            |m: &&RoomMod| !self.mod_label(&m.digest).followed && !self.is_local(&m.digest);
        PackRow {
            followed: self.follows_author(&author),
            strangers: listed().filter(strange).count(),
            outdated: 0,
            at,
            author,
            name: name.to_string(),
            description: clean_text(description, DESCRIPTION_MAX),
            topics: topics.to_vec(),
            mods: mods.to_vec(),
            state,
            newer: false,
            forked_from: None,
        }
    }

    /// The packs the list shows.
    pub fn pack_rows(&self) -> Vec<PackRow> {
        let mut rows = self.all_pack_rows();
        let installed = |r: &PackRow| r.state != PackState::Install;
        rows.retain(|r| match self.packs.filter {
            PackFilter::Installed => installed(r),
            PackFilter::Mine => r.at.by.is_none(),
            f => {
                (r.followed || self.shows_everyones_mods())
                    && match f {
                        PackFilter::Topic(t) => r.topics.contains(&t),
                        _ => true,
                    }
            }
        });
        let search = self.packs.search.trim().to_lowercase();
        let has = |s: &str| s.to_lowercase().contains(&search);
        rows.retain(|r| has(&r.name) || has(&r.description));
        rows
    }

    /// The filters to choose from: topics only when some pack has them, or when chosen.
    pub fn pack_filters(&self) -> Vec<PackFilter> {
        let rows = self.all_pack_rows();
        let topics = Topic::ALL.into_iter().filter(|t| {
            self.packs.filter == PackFilter::Topic(*t) || rows.iter().any(|r| r.topics.contains(t))
        });
        [PackFilter::All, PackFilter::Installed, PackFilter::Mine]
            .into_iter()
            .chain(topics.map(PackFilter::Topic))
            .collect()
    }

    /// The saved packs that have any of these mods, and how many of the last matches do.
    pub fn lists_with(&self, mods: &[Digest]) -> (Vec<&str>, usize) {
        let has = |list: &[RoomMod]| list.iter().any(|m| mods.contains(&m.digest));
        let packs = self.packs.saved.iter().filter(|p| has(&p.mods));
        let recent = self.packs.recent.iter().filter(|r| has(&r.mods));
        (packs.map(|p| &p.name[..]).collect(), recent.count())
    }

    pub(super) fn fetch_packs(&mut self) -> Option<Effect> {
        let wanted = self.packs.shown || self.packs.form.is_some();
        if !wanted || !matches!(self.connection, Connection::Online(_)) {
            return None;
        }
        let token = self.next_token();
        self.packs.fetching = Some(token);
        Some(Effect::Packs(PackEffect::Catalog {
            token,
            authors: self.followed_authors(),
            everyone: self.shows_everyones_mods(),
        }))
    }

    fn got_catalog(&mut self, packs: Vec<PublishedPack>) -> Vec<Effect> {
        let related = self.packs.related.iter().cloned();
        self.packs.published = PublishedPack::newest(packs.into_iter().chain(related));
        self.packs.own_known = true;
        let mut changes = Vec::new();
        for o in self.packs.published.iter().filter(|p| p.author == self.me) {
            let Some(mine) = self.saved_pack(&PackRef::own(&o.id)) else {
                continue;
            };
            let mut pack = mine.clone();
            match (&o.body, mine.created_at) {
                // made private on another computer
                (PackBody::Withdrawn, Some(at)) if o.created_at >= at => {
                    (pack.created_at, pack.published) = (None, None);
                }
                // the lobby closed between publishing it and noting that
                (PackBody::Listed(c), None) => {
                    let copy = Pack::copy_of(mine.at(), c, o.created_at);
                    let mut sent = mine.clone();
                    sent.mods = self.without_client_settings(&mine.mods);
                    if copy.contents() != sent.contents() {
                        continue;
                    }
                    pack.created_at = copy.created_at;
                    pack.published = Some(mine.contents());
                }
                _ => continue,
            }
            changes.push(PackChange::Save {
                pack: Box::new(pack),
                new: false,
            });
        }
        let rows = self.all_pack_rows();
        let authors: Vec<PublicKey> = rows.iter().map(|r| r.author).collect();
        let mut fx = self.name_mods(&rows);
        fx.extend(self.ask_forks());
        fx.extend(self.ask_feedback());
        fx.extend(self.fetch_unknown_profiles(authors));
        if !changes.is_empty() {
            fx.push(files(changes));
        }
        fx
    }

    /// Looks up the mods of these packs, those of the first ones first.
    fn name_mods(&self, rows: &[PackRow]) -> Vec<Effect> {
        let listed = rows.iter().flat_map(|r| &r.mods);
        let listed = listed.filter(|m| m.bans.is_empty()).map(|m| m.digest);
        let mut seen = HashSet::new();
        let digests: Vec<Digest> = listed
            .filter(|d| seen.insert(*d))
            .take(MODS_NAMED_MAX)
            .collect();
        let batches = digests.chunks(MODS_ASKED_AT_ONCE);
        batches
            .filter_map(|b| self.find(b.iter().copied()))
            .collect()
    }

    fn install_pack(&mut self, at: &PackRef) -> Vec<Effect> {
        let mut published = self.packs.published.iter();
        let found = published.find(|p| self.pack_ref(p) == *at);
        let Some((p, c)) = found.and_then(|p| Some((p, p.content()?))) else {
            return Vec::new();
        };
        vec![Effect::Packs(PackEffect::Install {
            pack: Box::new(Pack::copy_of(at.clone(), c, p.created_at)),
            versions: c.versions.clone(),
        })]
    }

    fn fork(&mut self, at: &PackRef) -> Vec<Effect> {
        let Some(from) = self.saved_pack(at) else {
            return Vec::new();
        };
        let Some(mut pack) = Pack::new(&from.name, from.mods.clone(), &self.packs.saved) else {
            return Vec::new();
        };
        pack.id = self.fresh_id(&pack.name);
        pack.description.clone_from(&from.description);
        pack.topics.clone_from(&from.topics);
        pack.events.clone_from(&from.events);
        // a published fork would give a private pack away
        pack.forked_from = if from.by.is_some() || from.created_at.is_some() {
            Some(self.pack_key(at))
        } else {
            from.forked_from.clone()
        };
        self.notice = Some(format!(
            "{} is a private pack of yours now. To change its mods, load it in a game and save them under its name.",
            pack.name
        ));
        self.packs.open = Some(pack.at());
        vec![files(vec![PackChange::Save {
            pack: Box::new(pack),
            new: true,
        }])]
    }

    fn pack_installed(&mut self, pack: Pack) -> Vec<Effect> {
        let mut changes = Vec::new();
        let there = self.saved_pack(&pack.at());
        // what only this computer has gives way under a new id
        let only_here = |p: &&Pack| p.by.is_none() && (p.created_at.is_none() || p.is_changed());
        if let Some(mine) = there.filter(only_here) {
            let mut moved = mine.clone();
            (moved.created_at, moved.published) = (None, None);
            moved.id = self.fresh_id(&moved.name);
            changes.push(PackChange::Save {
                pack: Box::new(moved),
                new: true,
            });
        }
        let missing: Vec<Digest> = pack
            .listed()
            .map(|m| m.digest)
            .filter(|d| self.installed_mod(d).is_none())
            .collect();
        self.packs.origins.extend(&pack.events);
        changes.push(PackChange::Save {
            pack: Box::new(pack),
            new: false,
        });
        let mut fx = vec![files(changes)];
        if !missing.is_empty() {
            fx.extend(self.open_prompt(missing, None));
            self.keep_origins();
        }
        fx
    }

    /// Whether the relays have a pack of the player's by this id.
    fn is_published(&self, id: &str) -> bool {
        let mut published = self.packs.published.iter();
        published.any(|p| p.author == self.me && p.id == id && p.content().is_some())
    }

    /// An id that no pack of the player's has or had: the votes and comments on one that was
    /// deleted are still on the relays.
    fn fresh_id(&self, name: &str) -> String {
        packs::new_id(name, &self.packs.saved, |id| {
            let mut published = self.packs.published.iter();
            published.any(|p| p.author == self.me && p.id == id)
        })
    }

    fn edit_form(&mut self, f: impl FnOnce(&mut PackForm)) {
        if let Some(form) = self.packs.form.as_mut().filter(|f| !f.is_publishing) {
            f(form);
        }
    }

    fn open_form(&mut self, id: &str) {
        let Some(p) = self.saved_pack(&PackRef::own(id)) else {
            return;
        };
        self.packs.form = Some(PackForm::new(p, None));
    }

    /// The pack as the form has it.
    fn form_pack(&self) -> Result<Pack, String> {
        let form = self.packs.form.as_ref().ok_or("no form is open")?;
        let saved = self.saved_pack(&PackRef::own(&form.id));
        let mut pack = saved.ok_or("That mod pack isn't there any more.")?.clone();
        pack.name = clean_text(&form.name, lobby_core::packs::PACK_NAME_MAX);
        if pack.name.is_empty() {
            return Err("Give the mod pack a name.".into());
        }
        if packs::with_name(&pack.name, &self.packs.saved).is_some_and(|p| p.id != pack.id) {
            return Err("Another of your mod packs has that name.".into());
        }
        pack.description = clean_text(&form.description, DESCRIPTION_MAX);
        pack.topics.clone_from(&form.topics);
        Ok(pack)
    }

    fn save_form(&mut self) -> Vec<Effect> {
        if self.packs.form.as_ref().is_none_or(|f| f.is_publishing) {
            return Vec::new();
        }
        match self.form_pack() {
            Ok(pack) => {
                let from = self.packs.form.take().and_then(|f| f.from);
                let mut fx = vec![save(pack)];
                fx.extend(self.back_to_game(from));
                fx
            }
            Err(e) => self.fail(&e),
        }
    }

    fn without_client_settings(&self, mods: &[RoomMod]) -> Vec<RoomMod> {
        let mut mods = mods.to_vec();
        for m in &mut mods {
            if let Some(i) = self.installed_mod(&m.digest) {
                let own = &i.manifest.client_settings;
                m.settings.retain(|n, _| !own.iter().any(|s| s.name == *n));
            }
        }
        mods
    }

    fn publish_pack(&mut self) -> Vec<Effect> {
        if self.packs.form.as_ref().is_none_or(|f| f.is_publishing) {
            return Vec::new();
        }
        if !matches!(self.connection, Connection::Online(_)) {
            return self.fail("Publishing needs a relay connection.");
        }
        let from_game = self.packs.form.as_ref().is_some_and(|f| f.from.is_some());
        if !self.packs.own_known && from_game {
            // the list with its Refresh isn't shown while a game is open
            let mut fx = self.fail("The relays haven't said yet which mod packs you published. The lobby is asking them: try again in a moment.");
            if self.packs.fetching.is_none() {
                fx.extend(self.fetch_packs());
            }
            return fx;
        }
        if !self.packs.own_known {
            return self.fail("The relays haven't said yet which mod packs you published. Press Refresh on the list of packs and try again.");
        }
        let mut pack = match self.form_pack() {
            Ok(p) => p,
            Err(e) => return self.fail(&e),
        };
        let names: HashMap<Digest, String> = pack
            .listed()
            .map(|m| (m.digest, self.mod_label(&m.digest).name))
            .collect();
        let missing = pack
            .listed()
            .find(|m| self.installed_mod(&m.digest).is_none());
        if let Some(m) = missing {
            let name = names[&m.digest].clone();
            return self.fail(&format!(
                "You don't have {name}, so btm can't check the pack. Load the pack in a game first to download it."
            ));
        }
        let mods = self.without_client_settings(&pack.mods);
        if let Err(e) = check_room_mods(&mods) {
            return self.fail(&format!("This mod pack can't be published: {e}."));
        }
        let kept = self.installed.first().map(|i| i.program.clone());
        let Some(program) = kept.or_else(|| self.settings.local_btm.clone()) else {
            return self.fail("btm has to check the mods first. Download a btm in the settings.");
        };
        if pack.created_at.is_none() && self.is_published(&pack.id) {
            pack.id = self.fresh_id(&pack.name);
        }
        let picks = self.packs.form.as_ref().map(|f| f.picked.clone());
        self.edit_form(|f| f.is_publishing = true);
        vec![Effect::Packs(PackEffect::Publish(Box::new(ToPublish {
            set: self.mod_set(&mods),
            pack,
            mods,
            program,
            picks: picks.unwrap_or_default(),
            followed: self.follows.clone(),
            names,
        })))]
    }

    fn pack_published(&mut self, result: Result<PublishAnswer, String>) -> Vec<Effect> {
        match result {
            Ok(PublishAnswer::Done(mut pack)) => {
                let mut changes = Vec::new();
                let mut from = None;
                if let Some(form) = self.packs.form.take() {
                    from = form.from;
                    // its mods may have been replaced meanwhile
                    if let Some(now) = self.saved_pack(&PackRef::own(&form.id)) {
                        pack.mods.clone_from(&now.mods);
                        for (d, id) in &now.events {
                            pack.events.entry(*d).or_insert(*id);
                        }
                    }
                    if form.id != pack.id {
                        changes.push(PackChange::Delete(PackRef::own(form.id)));
                    }
                }
                self.notice = Some(format!("{} is public now.", pack.name));
                if from.is_none() {
                    self.packs.open = Some(pack.at());
                }
                changes.insert(0, PackChange::Save { pack, new: false });
                let mut fx = vec![files(changes)];
                fx.extend(self.back_to_game(from));
                self.packs.fetching = None;
                fx.extend(self.fetch_packs());
                fx
            }
            Ok(PublishAnswer::Pick(picks)) => {
                if let Some(f) = &mut self.packs.form {
                    f.is_publishing = false;
                    f.picks = picks;
                }
                self.fail("Several people publish some of these mods. Pick whose the pack uses, then publish it.")
            }
            Err(e) => {
                if let Some(f) = &mut self.packs.form {
                    f.is_publishing = false;
                }
                self.fail(&format!("Could not publish the mod pack: {e}"))
            }
        }
    }

    fn withdraw(&mut self, id: String, delete: bool) -> Vec<Effect> {
        if !matches!(self.connection, Connection::Online(_)) {
            return self.fail("Making a mod pack private needs a relay connection.");
        }
        let Some(p) = self.saved_pack(&PackRef::own(&id)) else {
            return Vec::new();
        };
        let last = p.created_at;
        vec![Effect::Packs(PackEffect::Withdraw { id, last, delete })]
    }

    fn answered(&mut self, yes: bool) -> Vec<Effect> {
        let Some(question) = self.packs.question.take().filter(|_| yes) else {
            return Vec::new();
        };
        match question {
            Question::Load(s) => self.load_source(&s),
            Question::Withdraw(id) => self.withdraw(id, false),
            Question::Delete(at) => {
                let public = self
                    .saved_pack(&at)
                    .is_some_and(|p| p.by.is_none() && p.created_at.is_some());
                if public {
                    return self.withdraw(at.id, true);
                }
                if self.packs.open.as_ref() == Some(&at) {
                    self.packs.open = None;
                }
                vec![files(vec![PackChange::Delete(at)])]
            }
        }
    }

    pub(super) fn update_packs(&mut self, msg: PackMsg) -> Vec<Effect> {
        match msg {
            PackMsg::PublishGame => return self.publish_game(),
            PackMsg::Bookmark(of) => self.open_bookmark(&of),
            PackMsg::Name(name) => {
                if let Some(s) = &mut self.packs.saving {
                    s.name = name;
                }
            }
            PackMsg::Save => return self.save_named(),
            PackMsg::CloseSave => self.packs.saving = None,
            PackMsg::Pick(s) => {
                if !self.can_edit_mods() {
                    return Vec::new();
                }
                if self.room_mods().is_none_or(<[RoomMod]>::is_empty) {
                    return self.load_source(&s);
                }
                self.packs.question = Some(Question::Load(s));
            }
            PackMsg::Ask(q) => self.packs.question = Some(q),
            PackMsg::Answer(yes) => return self.answered(yes),
            PackMsg::PlayAgain => return self.play_again(),
            PackMsg::Forget(which) => {
                match which {
                    Some(i) if i < self.packs.recent.len() => {
                        self.packs.recent.remove(i);
                    }
                    Some(_) => return Vec::new(),
                    None => self.packs.recent.clear(),
                }
                self.drop_recent_picks();
                return vec![self.write_recent()];
            }

            PackMsg::OpenLoader => {
                if self.can_edit_mods() {
                    self.packs.question = None;
                    self.packs.loader = Some(Loader::default());
                }
            }
            PackMsg::CloseLoader => self.close_loader(),
            PackMsg::Tick(s) => return self.tick_source(s),
            PackMsg::Version(s, of, to) => {
                if let Some(l) = &mut self.packs.loader {
                    l.versions.insert((s, of), to);
                }
            }
            PackMsg::Latest(latest) => self.choose_versions(latest),
            PackMsg::Theirs(s, d, on) => {
                if let Some(l) = &mut self.packs.loader {
                    if on {
                        l.theirs.insert((s, d));
                    } else {
                        l.theirs.remove(&(s, d));
                    }
                }
            }
            PackMsg::Load { add } => return self.load_ticked(add),

            PackMsg::Show(on) => {
                self.packs.shown = on;
                self.packs.open = None;
                self.close_mod_page();
                return self.fetch_packs().into_iter().collect();
            }
            PackMsg::Filter(f) => self.packs.filter = f,
            PackMsg::Search(s) => self.packs.search = s,
            PackMsg::Refresh => return self.fetch_packs().into_iter().collect(),
            PackMsg::Open(at) => {
                self.packs.question = None;
                self.packs.open = at;
                let mods = self.open_pack().map(|r| r.mods).unwrap_or_default();
                let listed = mods.iter().filter(|m| m.bans.is_empty());
                let mut fx: Vec<Effect> = self.ask_forks().into_iter().collect();
                fx.extend(self.find(listed.map(|m| m.digest)));
                fx.extend(self.ask_feedback());
                return fx;
            }
            PackMsg::Install(at) => return self.install_pack(&at),
            PackMsg::Fork(at) => return self.fork(&at),

            PackMsg::Edit(id) => self.open_form(&id),
            PackMsg::CloseForm => {
                if let Some(f) = self.packs.form.take_if(|f| !f.is_publishing) {
                    return self.back_to_game(f.from);
                }
            }
            PackMsg::FormName(s) => self.edit_form(|f| f.name = s),
            PackMsg::FormDescription(s) => self.edit_form(|f| f.description = s),
            PackMsg::FormTopic(t, on) => self.edit_form(|f| {
                f.topics.retain(|o| *o != t);
                if on && f.topics.len() < TOPICS_MAX {
                    f.topics.push(t);
                    f.topics.sort();
                }
            }),
            PackMsg::FormPick(d, id) => self.edit_form(|f| {
                f.picked.insert(d, id);
            }),
            PackMsg::FormSave => return self.save_form(),
            PackMsg::Publish => return self.publish_pack(),

            PackMsg::Saved(all, problem) => {
                self.packs.saved = all;
                if let Some(e) = problem {
                    self.packs.publish_next = None;
                    return self.fail(&format!("Mod packs: {e}"));
                }
                let next = self.publish_saved();
                if !next.is_empty() {
                    return next;
                }
                let open = self.open_pack();
                let open = open.map(|r| (r.at, r.state != PackState::Private));
                if open.is_some() && open != self.packs.forks_for {
                    let forks = self.ask_forks();
                    return forks.into_iter().chain(self.ask_feedback()).collect();
                }
            }
            PackMsg::Recent(all) => {
                self.drop_recent_picks();
                self.packs.recent = all;
            }
            PackMsg::Catalog { token, result } => {
                if self.packs.fetching != Some(token) {
                    return Vec::new();
                }
                self.packs.fetching = None;
                return match result {
                    Ok(packs) => self.got_catalog(packs),
                    Err(e) => self.fail(&format!("Could not list mod packs: {e}")),
                };
            }
            PackMsg::Versions { token, result } => {
                let Some(l) = &mut self.packs.loader else {
                    return Vec::new();
                };
                let Some(events) = l.waiting.remove(&token) else {
                    return Vec::new();
                };
                match result {
                    Ok((listings, versions)) => {
                        l.listings.extend(listings);
                        l.known.extend(versions);
                    }
                    Err(e) => {
                        l.asked.retain(|a| !events.contains(a));
                        l.failed = Some(e);
                    }
                }
            }
            PackMsg::Forks { token, result } => {
                if self.packs.forks_asked != Some(token) {
                    return Vec::new();
                }
                self.packs.forks_asked = None;
                match result {
                    Ok(found) => {
                        let authors: Vec<PublicKey> = found.iter().map(|p| p.author).collect();
                        self.packs.related.extend(found.iter().cloned());
                        let keys: HashSet<PackKey> = found.iter().map(|p| p.key()).collect();
                        let known = std::mem::take(&mut self.packs.published);
                        self.packs.published =
                            PublishedPack::newest(known.into_iter().chain(found));
                        let mut rows = self.all_pack_rows();
                        rows.retain(|r| keys.contains(&self.pack_key(&r.at)));
                        let mut fx = self.name_mods(&rows);
                        fx.extend(self.fetch_unknown_profiles(authors));
                        return fx;
                    }
                    Err(e) => self.packs.forks_failed = Some(e),
                }
            }
            PackMsg::Installed(pack) => return self.pack_installed(*pack),
            PackMsg::Published(result) => return self.pack_published(result),
            PackMsg::Withdrawn { id, delete, result } => {
                if let Err(e) = result {
                    return self.fail(&format!("The mod pack is still public: {e}"));
                }
                let at = PackRef::own(id);
                for known in [&mut self.packs.published, &mut self.packs.related] {
                    known.retain(|p| p.author != self.me || p.id != at.id);
                }
                let mut changes = Vec::new();
                if delete {
                    self.packs.open = None;
                    changes.push(PackChange::Delete(at));
                } else if let Some(p) = self.saved_pack(&at) {
                    let mut pack = Box::new(p.clone());
                    (pack.created_at, pack.published) = (None, None);
                    changes.push(PackChange::Save { pack, new: false });
                }
                // a list asked for before may still have it
                self.packs.fetching = None;
                let mut fx = vec![files(changes)];
                fx.extend(self.fetch_packs());
                return fx;
            }
        }
        Vec::new()
    }

    /// Whether whoever a pack has a mod from has published another version as the latest.
    fn has_newer(&self, d: &Digest, events: &Events) -> bool {
        let Some(from) = events.get(d) else {
            return false;
        };
        let named = self.known_versions().find(|v| v.id == *from);
        let key = named.and_then(|v| {
            Some(ModKey {
                author: v.author,
                id: v.mod_id.clone()?,
            })
        });
        key.and_then(|k| self.latest_of(&k))
            .is_some_and(|l| l != *d)
    }
}
