//! Mod packs on this computer (docs/DESIGN.md 7.11): `packs/<pubkey>/<id>.json` in the config
//! folder, by author, and `recent_mods.json`, the mods of the last matches.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use lobby_core::mods::{Digest, ModVersion, RoomMod, TOPICS_MAX, Topic, check_mods, is_mod_id};
use lobby_core::packs::{PACK_NAME_MAX, PackContent, PackKey};
use lobby_core::text::clean_text;
use lobby_core::{EventId, PublicKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::store::sha256;

/// Leaves room for a number in an id's 64 characters.
const ID_FROM_NAME_MAX: usize = 56;
const FILE_MAX: u64 = 1 << 20;
const VERSION: u64 = 1;
const RECENT_FILE: &str = "recent_mods.json";
/// How many matches are kept, each list of mods once.
pub const RECENT_MAX: usize = 20;
const RECENT_FILE_MAX: u64 = 32 << 20;

/// The version event each mod was taken from.
pub type Events = BTreeMap<Digest, EventId>;

/// Which saved or published pack.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackRef {
    /// `None` for the player's own.
    pub by: Option<PublicKey>,
    pub id: String,
}

impl PackRef {
    pub fn own(id: impl Into<String>) -> Self {
        Self {
            by: None,
            id: id.into(),
        }
    }
}

/// A list of mods with their order, settings and banned units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pack {
    #[serde(skip)]
    pub id: String,
    /// Its author, when that isn't the player.
    #[serde(skip)]
    pub by: Option<PublicKey>,
    v: u64,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, with = "topic_words")]
    pub topics: Vec<Topic>,
    pub mods: Vec<RoomMod>,
    #[serde(default)]
    pub events: Events,
    /// When it was published, for a copy of a published pack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    /// `contents` as it was then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<Digest>,
    /// The public pack it was copied from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<PackKey>,
    /// What else the file has, which saving over the pack keeps.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

mod topic_words {
    use super::*;

    pub fn serialize<S: Serializer>(topics: &[Topic], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(topics.iter().map(|t| t.name().to_lowercase()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Topic>, D::Error> {
        let words = Vec::<String>::deserialize(d)?;
        let has = |t: &Topic| words.iter().any(|w| *w == t.name().to_lowercase());
        Ok(Topic::ALL
            .into_iter()
            .filter(has)
            .take(TOPICS_MAX)
            .collect())
    }
}

impl Pack {
    /// `mods` under this name: over the player's pack of `all` that has the name, or a new one.
    pub fn named(name: &str, mods: Vec<RoomMod>, all: &[Pack]) -> Option<Self> {
        let name = clean_text(name, PACK_NAME_MAX);
        if name.is_empty() {
            return None;
        }
        if let Some(old) = with_name(&name, all) {
            return Some(Self {
                name,
                mods,
                ..old.clone()
            });
        }
        Some(Self {
            id: new_id(&name, all, |_| false),
            by: None,
            v: VERSION,
            name,
            description: String::new(),
            topics: Vec::new(),
            mods,
            events: Events::new(),
            created_at: None,
            published: None,
            forked_from: None,
            rest: Map::new(),
        })
    }

    /// A new pack of the player's, with a number after the name when another has it.
    pub fn new(name: &str, mods: Vec<RoomMod>, all: &[Pack]) -> Option<Self> {
        Self::named(&free_name(name, all)?, mods, all)
    }

    /// A copy of a published pack.
    pub fn copy_of(at: PackRef, content: &PackContent, created_at: u64) -> Self {
        let mut pack = Self {
            id: at.id,
            by: at.by,
            v: VERSION,
            name: content.name.clone(),
            description: content.description.clone(),
            topics: content.topics.clone(),
            mods: content.mods.clone(),
            events: Events::new(),
            created_at: Some(created_at),
            published: None,
            forked_from: content.forked_from.clone(),
            rest: Map::new(),
        };
        pack.published = Some(pack.contents());
        pack
    }

    pub fn at(&self) -> PackRef {
        PackRef {
            by: self.by,
            id: self.id.clone(),
        }
    }

    /// The mods themselves, without the banned units.
    pub fn listed(&self) -> impl Iterator<Item = &RoomMod> {
        self.mods.iter().filter(|m| m.bans.is_empty())
    }

    /// Stands for all of the pack that publishing it shows.
    pub fn contents(&self) -> Digest {
        let all = (&self.name, &self.description, &self.mods);
        let topics: Vec<&str> = self.topics.iter().map(|t| t.name()).collect();
        sha256(&serde_json::to_vec(&(all, topics)).unwrap_or_default())
    }

    /// Whether what is published isn't what is here.
    pub fn is_changed(&self) -> bool {
        self.created_at.is_some() && self.published != Some(self.contents())
    }
}

/// The player's pack of this name, whatever its case.
pub fn with_name<'a>(name: &str, all: &'a [Pack]) -> Option<&'a Pack> {
    let name = clean_text(name, PACK_NAME_MAX).to_lowercase();
    all.iter()
        .find(|p| p.by.is_none() && p.name.to_lowercase() == name)
}

fn free_name(name: &str, all: &[Pack]) -> Option<String> {
    let name = clean_text(name, PACK_NAME_MAX);
    if with_name(&name, all).is_none() {
        return Some(name);
    }
    let start = clean_text(&name, PACK_NAME_MAX - 8);
    let mut numbered = (2..).map(|n| format!("{start} {n}"));
    numbered.find(|n| with_name(n, all).is_none())
}

/// An id for a pack of the player's that none of the others has, nor `taken` says is.
pub fn new_id(name: &str, all: &[Pack], taken: impl Fn(&str) -> bool) -> String {
    let words: Vec<String> = name
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    let mut base: String = words.join("-").chars().take(ID_FROM_NAME_MAX).collect();
    if base.is_empty() {
        base = "pack".into();
    }
    let taken = |id: &str| taken(id) || all.iter().any(|p| p.by.is_none() && p.id == id);
    if !taken(&base) {
        return base;
    }
    let mut numbered = (2..).map(|n| format!("{base}-{n}"));
    numbered.find(|id| !taken(id)).unwrap_or(base)
}

/// Whose version of a mod a pack names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credit {
    One(EventId),
    /// The newest of each key that published it, for the player to pick from.
    Several(Vec<ModVersion>),
    Nobody,
}

/// Which of `versions` a pack names for the mod `d`: the one it was taken from (`event`), so that
/// a mirror doesn't take the place of its author, else the player's own, else the only one by
/// someone the player follows.
pub fn credit(
    d: &Digest,
    event: Option<&EventId>,
    versions: &[ModVersion],
    me: &PublicKey,
    follows: impl Fn(&PublicKey) -> bool,
) -> Credit {
    let mut newest: HashMap<PublicKey, &ModVersion> = HashMap::new();
    for v in versions.iter().filter(|v| v.digest == *d) {
        if event == Some(&v.id) {
            return Credit::One(v.id);
        }
        let of = newest.entry(v.author).or_insert(v);
        if (v.created_at, v.id) > (of.created_at, of.id) {
            *of = v;
        }
    }
    if let Some(own) = newest.get(me) {
        return Credit::One(own.id);
    }
    let mut followed = newest.values().filter(|v| follows(&v.author));
    if let (Some(v), None) = (followed.next(), followed.next()) {
        return Credit::One(v.id);
    }
    let mut all: Vec<ModVersion> = newest.into_values().cloned().collect();
    all.sort_by_key(|v| (!follows(&v.author), v.created_at, v.id));
    match &all[..] {
        [] => Credit::Nobody,
        [one] => Credit::One(one.id),
        _ => Credit::Several(all),
    }
}

/// What to do to the saved packs.
#[derive(Debug, Clone, PartialEq)]
pub enum PackChange {
    /// A new one never takes the place of a file that is there.
    Save {
        pack: Box<Pack>,
        new: bool,
    },
    Delete(PackRef),
}

fn folder(config: &Path, author: &PublicKey) -> PathBuf {
    config.join("packs").join(author.to_hex())
}

fn read_one(path: &Path) -> Option<Pack> {
    let id = path.file_name()?.to_str()?.strip_suffix(".json")?;
    if !is_mod_id(id) || fs::metadata(path).ok()?.len() > FILE_MAX {
        return None;
    }
    let mut pack: Pack = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    pack.id = id.into();
    pack.name = clean_text(&pack.name, PACK_NAME_MAX);
    let ok = pack.v == VERSION && !pack.name.is_empty() && check_mods(&pack.mods).is_ok();
    ok.then_some(pack)
}

/// Every saved pack by name. A file that can't be read as one is left out, and left alone.
pub fn read(config: &Path, me: &PublicKey) -> Result<Vec<Pack>, String> {
    let dir = config.join("packs");
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let mut all = Vec::new();
    for folder in entries.flatten() {
        let name = folder.file_name();
        let Some(author) = name.to_str().and_then(|n| PublicKey::from_hex(n).ok()) else {
            continue;
        };
        let by = (author != *me).then_some(author);
        let Ok(files) = fs::read_dir(folder.path()) else {
            continue;
        };
        let packs = files.flatten().filter_map(|f| read_one(&f.path()));
        all.extend(packs.map(|p| Pack { by, ..p }));
    }
    all.sort_by_cached_key(|p| (p.name.to_lowercase(), p.id.clone(), p.by));
    Ok(all)
}

/// Makes the changes in order, up to one that fails, and reads what is there then.
pub fn change(
    config: &Path,
    me: &PublicKey,
    changes: &[PackChange],
) -> (Vec<Pack>, Option<String>) {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let changed = changes.iter().try_for_each(|c| match c {
        PackChange::Save { pack, new } => save(config, me, pack, *new),
        PackChange::Delete(at) => delete(config, me, at),
    });
    let read = read(config, me);
    let problem = changed.err().or(read.as_ref().err().cloned());
    (read.unwrap_or_default(), problem)
}

fn save(config: &Path, me: &PublicKey, pack: &Pack, new: bool) -> Result<(), String> {
    let dir = folder(config, pack.by.as_ref().unwrap_or(me));
    let path = dir.join(format!("{}.json", pack.id));
    if new && path.exists() {
        return Err(format!("{} is there already", path.display()));
    }
    let text = serde_json::to_string_pretty(pack).map_err(|e| e.to_string())?;
    write_whole(&path, &text)
}

fn write_whole(path: &Path, text: &str) -> Result<(), String> {
    let says = |e: io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(says)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(says)?;
    fs::rename(&tmp, path).map_err(says)
}

fn delete(config: &Path, me: &PublicKey, at: &PackRef) -> Result<(), String> {
    let author = at.by.as_ref().unwrap_or(me);
    let path = folder(config, author).join(format!("{}.json", at.id));
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

/// The mods of a match that was played.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recent {
    /// In Unix seconds.
    pub played_at: u64,
    /// Empty when the player played alone, as is the map.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub map: String,
    /// Its host, when that wasn't the player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<PublicKey>,
    pub mods: Vec<RoomMod>,
    #[serde(default)]
    pub events: Events,
}

#[derive(Serialize, Deserialize)]
struct RecentFile {
    v: u64,
    recent: Vec<Value>,
}

/// Puts a match first, in place of an older one with the same mods.
pub fn add_recent(all: &mut Vec<Recent>, new: Recent) {
    all.retain(|r| r.mods != new.mods);
    all.insert(0, new);
    all.truncate(RECENT_MAX);
}

/// The last matches with mods, newest first; what can't be read is left out.
pub fn read_recent(config: &Path) -> Vec<Recent> {
    let path = config.join(RECENT_FILE);
    let small = fs::metadata(&path).is_ok_and(|m| m.len() <= RECENT_FILE_MAX);
    let text = small.then(|| fs::read(&path).ok()).flatten();
    let file = text.and_then(|t| serde_json::from_slice::<RecentFile>(&t).ok());
    let all = file.filter(|f| f.v == VERSION).map(|f| f.recent);
    let mut all: Vec<Recent> = all
        .into_iter()
        .flatten()
        .filter_map(|r| serde_json::from_value(r).ok())
        .filter(|r: &Recent| !r.mods.is_empty() && check_mods(&r.mods).is_ok())
        .collect();
    all.truncate(RECENT_MAX);
    all
}

pub fn write_recent(config: &Path, all: &[Recent]) -> Result<(), String> {
    let recent = all
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>();
    let file = RecentFile {
        v: VERSION,
        recent: recent.map_err(|e| e.to_string())?,
    };
    let text = serde_json::to_string(&file).map_err(|e| e.to_string())?;
    write_whole(&config.join(RECENT_FILE), &text)
}

/// The day of a time in Unix seconds, as 2026-12-25.
pub fn day(secs: u64) -> String {
    // Howard Hinnant's civil_from_days
    let z = secs / 86400 + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use lobby_core::Identity;
    use lobby_core::mods::Digest;

    use super::*;

    fn mods(n: u8) -> Vec<RoomMod> {
        let mut m = RoomMod::new(Digest([n; 32]));
        m.settings.insert("speed".into(), "2".into());
        vec![m, RoomMod::new(Digest([n + 1; 32]))]
    }

    #[test]
    fn a_pack_is_saved_read_replaced_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let me = Identity::generate().public_key();
        assert_eq!(read(dir.path(), &me), Ok(Vec::new()));
        let friday = Pack::named(" Friday night! ", mods(1), &[]).unwrap();
        assert_eq!(
            (&friday.id[..], &friday.name[..]),
            ("friday-night", "Friday night!")
        );
        save(dir.path(), &me, &friday, true).unwrap();
        assert_eq!(read(dir.path(), &me), Ok(vec![friday.clone()]));
        assert!(save(dir.path(), &me, &friday, true).is_err());

        let path = folder(dir.path(), &me).join("friday-night.json");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            text.replace(r#""v": 1"#, r#""v": 1, "colour": "Ours""#),
        )
        .unwrap();
        let all = read(dir.path(), &me).unwrap();
        let again = Pack::named("friday NIGHT!", mods(5), &all).unwrap();
        assert_eq!(again.id, "friday-night");
        save(dir.path(), &me, &again, false).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("Ours"));
        assert_eq!(read(dir.path(), &me).unwrap()[0].mods, mods(5));

        let other = Identity::generate().public_key();
        let theirs = Pack {
            by: Some(me),
            ..again.clone()
        };
        assert_eq!(read(dir.path(), &other), Ok(vec![theirs.clone()]));
        let gone = [
            PackChange::Delete(again.at()),
            PackChange::Delete(again.at()),
        ];
        assert_eq!(change(dir.path(), &me, &gone), (Vec::new(), None));
    }

    #[test]
    fn ids_are_made_of_the_name_and_never_shared() {
        let a = Pack::named("Big: battle", mods(1), &[]).unwrap();
        let b = Pack::named("Big battle", mods(1), std::slice::from_ref(&a)).unwrap();
        assert_eq!([&a.id[..], &b.id[..]], ["big-battle", "big-battle-2"]);
        assert_eq!(Pack::named("雪", mods(1), &[]).unwrap().id, "pack");
        assert_eq!(Pack::named("  ", mods(1), &[]), None);
        let long = Pack::named(&"x".repeat(500), mods(1), &[]).unwrap();
        assert!(is_mod_id(&long.id) && is_mod_id(&format!("{}-9999", long.id)));
    }

    #[test]
    fn the_last_matches_are_kept_once_each() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_recent(dir.path()).is_empty());
        let played = |n: u8, at: u64| Recent {
            played_at: at,
            title: "t".into(),
            map: "m".into(),
            host: None,
            mods: mods(n),
            events: Events::from([(Digest([n; 32]), EventId::from_byte_array([n; 32]))]),
        };
        let mut all = Vec::new();
        for n in 0..25 {
            add_recent(&mut all, played(n * 2, u64::from(n)));
        }
        assert_eq!(all.len(), RECENT_MAX);
        add_recent(&mut all, played(40, 99));
        assert_eq!((all.len(), all[0].played_at), (RECENT_MAX, 99));
        write_recent(dir.path(), &all).unwrap();
        assert_eq!(read_recent(dir.path()), all);
    }

    #[test]
    fn a_change_of_a_public_pack_shows() {
        let content = PackContent {
            name: "Friday".into(),
            description: String::new(),
            topics: vec![Topic::Units],
            mods: mods(1),
            versions: Vec::new(),
            forked_from: None,
        };
        let mut pack = Pack::copy_of(PackRef::own("friday"), &content, 5);
        assert!(!pack.is_changed());
        let dir = tempfile::tempdir().unwrap();
        let me = Identity::generate().public_key();
        save(dir.path(), &me, &pack, true).unwrap();
        assert_eq!(read(dir.path(), &me).unwrap(), [pack.clone()]);
        pack.topics.clear();
        assert!(pack.is_changed());
    }

    #[test]
    fn a_pack_names_the_publisher_its_mod_came_from() {
        use lobby_core::mods::{ModDraft, PartSources};
        let [me, ann, bob] = [(); 3].map(|()| Identity::generate());
        let d = Digest([1; 32]);
        let by = |who: &Identity| {
            let draft = ModDraft {
                mod_id: "keys".into(),
                digest: d,
                size: 1,
                name: "Keys".into(),
                version: "1".into(),
                url: "https://mods.example/mod.json".parse().unwrap(),
                sources: PartSources::default(),
                description: String::new(),
                readme: None,
                topics: Vec::new(),
            };
            let (v, _) = draft.to_events(who.keys(), 5.into(), 5.into()).unwrap();
            ModVersion::from_event(&v).unwrap()
        };
        let (a, b, own) = (by(&ann), by(&bob), by(&me));
        let of = |event: Option<&EventId>, versions: &[ModVersion], followed: &[&Identity]| {
            let follows = |pk: &PublicKey| followed.iter().any(|f| f.public_key() == *pk);
            credit(&d, event, versions, &me.public_key(), follows)
        };
        let both = [a.clone(), b.clone()];
        assert_eq!(of(None, &[], &[]), Credit::Nobody);
        assert_eq!(of(Some(&b.id), &both, &[&ann]), Credit::One(b.id));
        assert_eq!(of(None, &both, &[&ann]), Credit::One(a.id));
        assert!(matches!(of(None, &both, &[]), Credit::Several(v) if v.len() == 2));
        assert!(matches!(of(None, &both, &[&ann, &bob]), Credit::Several(_)));
        let all = [a, b, own.clone()];
        assert_eq!(of(None, &all, &[&ann]), Credit::One(own.id));
    }

    #[test]
    fn days_are_those_of_the_calendar() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(951_782_400), "2000-02-29");
        assert_eq!(day(1_800_000_000), "2027-01-15");
    }

    #[test]
    fn files_that_are_no_packs_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let me = Identity::generate().public_key();
        let folder = folder(dir.path(), &me);
        fs::create_dir_all(&folder).unwrap();
        let twice = r#"{"v": 1, "name": "x", "mods": [{"digest": "D"}, {"digest": "D"}]}"#;
        for (file, text) in [
            ("a.json", "{"),
            ("b.json", r#"{"v": 2, "name": "x", "mods": []}"#),
            ("c.json", &twice.replace('D', &"0".repeat(64))),
            ("D.json", r#"{"v": 1, "name": "x", "mods": []}"#),
            ("e.txt", r#"{"v": 1, "name": "x", "mods": []}"#),
        ] {
            fs::write(folder.join(file), text).unwrap();
        }
        assert_eq!(read(dir.path(), &me), Ok(Vec::new()));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 5);
    }
}
