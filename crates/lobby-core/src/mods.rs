//! Mods in rooms (DESIGN 7.8), and on Nostr: a version of a mod (7.2) and its listing (7.3).

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use nostr::prelude::{
    Event, EventBuilder, EventId, FinalizeEvent, Keys, Kind, PublicKey, Tag, Timestamp,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use url::Url;

use crate::error::{Error, Result};
use crate::text::{clean_lines, clean_text};

/// Addressable listing of a mod, signed by its author.
pub const MOD_LISTING_KIND: u16 = 30778;
/// The `t` tag of every mod version and listing.
pub const MOD_TAG: &str = "btm-mod";
/// The most [`Topic`]s a mod can have.
pub const TOPICS_MAX: usize = 3;
/// The most mods a room can have.
pub const MODS_MAX: usize = 64;
/// The longest JSON of a room's mods, in bytes: a `room` message must stay well under NIP-44's 65535.
pub const MODS_JSON_MAX: usize = 16 << 10;
/// The longest description, in characters.
pub const DESCRIPTION_MAX: usize = 500;
/// The longest README, in bytes of UTF-8.
pub const README_MAX: usize = 32 << 10;
/// The longest README as a JSON string, which leaves the rest of its event 4 KiB.
const README_JSON_MAX: usize = 60 << 10;
/// Many relays refuse an event whose JSON is longer, in bytes.
const EVENT_JSON_MAX: usize = 65536;
/// The longest mod id, setting name and setting value, in bytes.
pub const MOD_WORD_MAX: usize = 64;
/// The most units a room can ban: a guest's lobby writes a file that grows with them.
pub const BANS_MAX: usize = 1000;
/// The longest unit name btm keeps, in bytes.
const UNIT_NAME_MAX: usize = 31;
const URL_MAX: usize = 2048;
const FALLBACKS_MAX: usize = 16;
const PART_URLS_MAX: usize = 256;

pub fn mod_version_kind() -> Kind {
    Kind::FileMetadata
}

pub fn mod_listing_kind() -> Kind {
    Kind::from_u16(MOD_LISTING_KIND)
}

/// The SHA-256 of a file, written as 64 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Digest(pub [u8; 32]);

impl Digest {
    /// The first 12 hex digits, as btm's messages show a digest.
    pub fn short(&self) -> String {
        self.to_string()[..12].to_string()
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Digest {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let hex = s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !hex {
            return Err(Error::Protocol("bad digest".into()));
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
                .map_err(|_| Error::Protocol("bad digest".into()))?;
        }
        Ok(Digest(out))
    }
}

impl Serialize for Digest {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// One mod of a room, with the settings that aren't at their defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMod {
    pub digest: Digest,
    /// Values as text, as btm's `--mod-setting` takes them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, String>,
    /// The units nobody can build, when this is the mod every lobby makes of them (DESIGN 7.9).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bans: Vec<String>,
}

impl RoomMod {
    pub fn new(digest: Digest) -> Self {
        Self {
            digest,
            settings: BTreeMap::new(),
            bans: Vec::new(),
        }
    }
}

/// Whether a unit of this name can be on a room's list of banned units.
pub fn is_unit_name(s: &str) -> bool {
    (1..=UNIT_NAME_MAX).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn is_setting_name(s: &str) -> bool {
    (1..=MOD_WORD_MAX).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_setting_value(s: &str) -> bool {
    (1..=MOD_WORD_MAX).contains(&s.len()) && s.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// Whether a room can carry these mods.
pub fn check_room_mods(mods: &[RoomMod]) -> Result<()> {
    check_mods(mods)?;
    if serde_json::to_string(mods).map_or(true, |j| j.len() > MODS_JSON_MAX) {
        return Err(Error::Protocol(
            "the mods and their settings are too large to send".into(),
        ));
    }
    Ok(())
}

/// `check_room_mods` without the size of a message, for mods that no room sends.
pub fn check_mods(mods: &[RoomMod]) -> Result<()> {
    let bad = |why: &str| Err(Error::Protocol(why.into()));
    if mods.len() > MODS_MAX {
        return bad("more than 64 mods");
    }
    let mut seen = HashSet::new();
    if !mods.iter().all(|m| seen.insert(m.digest)) {
        return bad("a mod is there twice");
    }
    let settings_ok = mods.iter().all(|m| {
        m.settings.len() <= MOD_WORD_MAX
            && m.settings
                .iter()
                .all(|(k, v)| is_setting_name(k) && is_setting_value(v))
    });
    if !settings_ok {
        return bad("a mod setting can't be sent");
    }
    let bans_ok = mods.iter().enumerate().all(|(i, m)| {
        m.bans.is_empty()
            || (i + 1 == mods.len()
                && m.settings.is_empty()
                && m.bans.len() <= BANS_MAX
                && m.bans.iter().all(|u| is_unit_name(u))
                && m.bans.is_sorted_by(|a, b| a < b))
    });
    if !bans_ok {
        return bad("the banned units can't be sent");
    }
    Ok(())
}

/// The `mods` field of a listing or `room`: `None` when this lobby can't read it, so that the
/// rest of the message still counts.
pub(crate) mod field {
    use super::*;

    pub fn empty() -> Option<Vec<RoomMod>> {
        Some(Vec::new())
    }

    pub fn is_empty(mods: &Option<Vec<RoomMod>>) -> bool {
        mods.as_ref().is_none_or(Vec::is_empty)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Option<Vec<RoomMod>>, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        Ok(serde_json::from_value::<Vec<RoomMod>>(value)
            .ok()
            .filter(|m| check_room_mods(m).is_ok()))
    }
}

/// Whether `id` can be a mod id.
pub fn is_mod_id(id: &str) -> bool {
    (1..=MOD_WORD_MAX).contains(&id.len())
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// A URL a mod's files may come from: `http` or `https`, with a host and no user name, which
/// could make one host look like another.
pub fn source_url(s: &str) -> Option<Url> {
    if s.len() > URL_MAX {
        return None;
    }
    let url = Url::parse(s).ok()?;
    let ok = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().len() <= URL_MAX;
    ok.then_some(url)
}

/// A folder that a mod's files sit under.
pub fn base_url(s: &str) -> Option<Url> {
    source_url(s)
        .filter(|u| u.path().ends_with('/') && u.query().is_none() && u.fragment().is_none())
}

/// Why a mod can't be published with this README, if it can't.
pub fn readme_problem(text: &str) -> Option<String> {
    if clean_lines(text).trim().is_empty() {
        return Some("it is empty".into());
    }
    if text.len() > README_MAX {
        return Some(format!(
            "it is {} bytes long, and {README_MAX} is the most. Shorten it",
            text.len()
        ));
    }
    let json = serde_json::to_string(text).map_or(usize::MAX, |j| j.len());
    (json > README_JSON_MAX).then(|| {
        format!(
            "it is {json} bytes long as relays store it, where a line end, a quote mark and a backslash take two bytes each, and {README_JSON_MAX} is the most. Shorten it"
        )
    })
}

/// Whether this can be a GitHub repository's `owner/repo`.
pub fn is_github_repo(repo: &str) -> bool {
    let word = |s: &str| {
        (1..=100).contains(&s.len())
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    repo.split_once('/')
        .is_some_and(|(owner, name)| word(owner) && word(name))
}

/// A GitHub release that holds a mod's files.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GithubRelease {
    pub owner: String,
    pub repo: String,
    pub tag: String,
}

impl GithubRelease {
    /// `None` unless `repo` is `owner/repo` and the tag is plain text.
    pub fn new(repo: &str, tag: &str) -> Option<Self> {
        let (owner, name) = repo.split_once('/')?;
        let tag_ok = (1..=200).contains(&tag.len())
            && tag.bytes().all(|b| b.is_ascii_graphic())
            // these would climb out of the API's path
            && !tag.split(['/', '\\']).any(|s| s == "." || s == "..");
        (is_github_repo(repo) && tag_ok).then(|| Self {
            owner: owner.into(),
            repo: name.into(),
            tag: tag.into(),
        })
    }

    /// `owner/repo`.
    pub fn repo(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

/// Where the parts of a mod can be downloaded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartSources {
    pub base: Option<Url>,
    pub github: Option<GithubRelease>,
    pub parts: Vec<(Digest, Url)>,
}

/// A version of a mod, as a key published it (kind 1063).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModVersion {
    pub id: EventId,
    pub author: PublicKey,
    pub created_at: u64,
    pub digest: Digest,
    /// The manifest's name and version as published, to compare with the manifest. Not for
    /// showing: see [`ModVersion::shown_name`].
    pub name: String,
    pub version: String,
    /// The manifest's URL, then its fallbacks.
    pub urls: Vec<Url>,
    pub sources: PartSources,
    /// The id of the author's own listing this is a version of.
    pub mod_id: Option<String>,
    pub description: String,
    pub topics: Vec<Topic>,
}

/// What a mod is about, as its author says. The list is fixed, so that the mods of one kind are
/// found together and no author can make up a word that misleads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Topic {
    Units,
    Gameplay,
    Maps,
    Interface,
    Graphics,
    Sound,
    Conversion,
}

impl Topic {
    pub const ALL: [Self; 7] = [
        Self::Units,
        Self::Gameplay,
        Self::Maps,
        Self::Interface,
        Self::Graphics,
        Self::Sound,
        Self::Conversion,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Units => "Units",
            Self::Gameplay => "Gameplay",
            Self::Maps => "Maps",
            Self::Interface => "Interface",
            Self::Graphics => "Graphics",
            Self::Sound => "Sound",
            Self::Conversion => "Conversion",
        }
    }

    /// Its `t` tag, such as `btm-mod:units`.
    pub(crate) fn hashtag(self) -> String {
        format!("{MOD_TAG}:{}", self.name().to_lowercase())
    }

    /// The first [`TOPICS_MAX`] of an event, in the order of [`Topic::ALL`]; tags of no topic
    /// this lobby knows are passed over.
    pub(crate) fn of(event: &Event) -> Vec<Self> {
        let has = |t: &Self| event.tags.hashtags().any(|h| h == t.hashtag());
        Self::ALL.into_iter().filter(has).take(TOPICS_MAX).collect()
    }
}

fn values<'a>(event: &'a Event, name: &'a str) -> impl Iterator<Item = &'a [String]> {
    event
        .tags
        .iter()
        .map(|t| t.as_slice())
        .filter(move |t| t.len() > 1 && t[0] == name)
        .map(|t| &t[1..])
}

fn first<'a>(event: &'a Event, name: &'a str) -> Option<&'a str> {
    values(event, name).next().map(|v| v[0].as_str())
}

fn is_mod_event(event: &Event, kind: Kind) -> bool {
    event.kind == kind && event.tags.hashtags().any(|t| t == MOD_TAG)
}

impl ModVersion {
    /// `None` for an event that isn't a mod version this lobby can use.
    pub fn from_event(event: &Event) -> Option<Self> {
        if !is_mod_event(event, mod_version_kind()) {
            return None;
        }
        let name = first(event, "name")?.to_string();
        let version = first(event, "version")?.to_string();
        if clean_text(&name, 64).is_empty() || name.len() > 64 || version.len() > 32 {
            return None;
        }
        let own_listing = format!("{MOD_LISTING_KIND}:{}:", event.pubkey.to_hex());
        Some(Self {
            id: event.id,
            author: event.pubkey,
            created_at: event.created_at.as_secs(),
            digest: first(event, "x")?.parse().ok()?,
            urls: values(event, "url")
                .take(1)
                .chain(values(event, "fallback").take(FALLBACKS_MAX))
                .filter_map(|v| source_url(&v[0]))
                .collect(),
            sources: PartSources {
                base: first(event, "base").and_then(base_url),
                github: values(event, "github")
                    .next()
                    .and_then(|v| GithubRelease::new(&v[0], v.get(1)?)),
                parts: values(event, "part")
                    .filter_map(|v| Some((v[0].parse().ok()?, source_url(v.get(1)?)?)))
                    .take(PART_URLS_MAX)
                    .collect(),
            },
            mod_id: values(event, "a")
                .find_map(|v| v[0].strip_prefix(&own_listing))
                .filter(|id| is_mod_id(id))
                .map(str::to_string),
            description: clean_text(&event.content, DESCRIPTION_MAX),
            topics: Topic::of(event),
            name,
            version,
        })
    }

    pub fn shown_name(&self) -> String {
        clean_text(&self.name, 64)
    }

    pub fn shown_version(&self) -> String {
        clean_text(&self.version, 32)
    }
}

/// A mod's listing, which points at its latest version (kind 30778).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModListing {
    pub author: PublicKey,
    pub created_at: u64,
    pub mod_id: String,
    /// Not for showing as it is: see [`ModListing::shown_name`].
    pub name: String,
    pub digest: Digest,
    /// The event of the latest version.
    pub version: EventId,
    /// Markdown by the author, without hidden characters; Markdown can still spell them out.
    pub readme: Option<Arc<str>>,
}

impl ModListing {
    /// `None` for an event that isn't a mod listing this lobby can use.
    pub fn from_event(event: &Event) -> Option<Self> {
        if !is_mod_event(event, mod_listing_kind()) {
            return None;
        }
        Some(Self {
            author: event.pubkey,
            created_at: event.created_at.as_secs(),
            mod_id: event
                .tags
                .identifier()
                .filter(|d| is_mod_id(d))?
                .to_string(),
            name: first(event, "name").unwrap_or_default().to_string(),
            digest: first(event, "x")?.parse().ok()?,
            version: EventId::from_hex(first(event, "e")?).ok()?,
            // without a summary the content is the description
            readme: first(event, "summary")
                .filter(|_| event.content.len() <= README_MAX)
                .map(|_| clean_lines(&event.content))
                .filter(|text| !text.trim().is_empty())
                .map(Arc::from),
        })
    }

    pub fn shown_name(&self) -> String {
        clean_text(&self.name, 64)
    }

    /// The newest listing of each mod.
    pub fn newest(listings: impl IntoIterator<Item = ModListing>) -> Vec<ModListing> {
        let mut newest: BTreeMap<(PublicKey, String), ModListing> = BTreeMap::new();
        for l in listings {
            let key = (l.author, l.mod_id.clone());
            // NIP-01: of two with one created_at, the lower event id stays; ours points at
            // versions, so either will do as long as every run picks the same one
            let newer = newest
                .get(&key)
                .is_none_or(|old| (l.created_at, old.version) > (old.created_at, l.version));
            if newer {
                newest.insert(key, l);
            }
        }
        newest.into_values().collect()
    }
}

/// A mod version its author has checked and is about to publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModDraft {
    pub mod_id: String,
    pub digest: Digest,
    /// The manifest's size in bytes.
    pub size: u64,
    pub name: String,
    pub version: String,
    pub url: Url,
    pub sources: PartSources,
    pub description: String,
    /// The whole README, in Markdown.
    pub readme: Option<Arc<str>>,
    /// At most [`TOPICS_MAX`].
    pub topics: Vec<Topic>,
}

impl ModDraft {
    /// The signed version event and the listing that points at it.
    pub fn to_events(
        &self,
        keys: &Keys,
        version_at: Timestamp,
        listing_at: Timestamp,
    ) -> Result<(Event, Event)> {
        if !is_mod_id(&self.mod_id) {
            return Err(Error::Protocol("bad mod id".into()));
        }
        if self.topics.len() > TOPICS_MAX {
            return Err(Error::Protocol(format!("more than {TOPICS_MAX} topics")));
        }
        let topics = || self.topics.iter().map(|t| Tag::hashtag(t.hashtag()));
        let digest = self.digest.to_string();
        let description = clean_text(&self.description, DESCRIPTION_MAX);
        let coordinate = format!(
            "{MOD_LISTING_KIND}:{}:{}",
            keys.public_key().to_hex(),
            self.mod_id
        );
        let mut tags = vec![
            Tag::custom("url", [self.url.as_str()]),
            Tag::custom("x", [digest.as_str()]),
            Tag::custom("m", ["application/json"]),
            Tag::custom("size", [self.size.to_string()]),
            Tag::hashtag(MOD_TAG),
            Tag::custom("a", [coordinate]),
            Tag::custom("name", [self.name.as_str()]),
            Tag::custom("version", [self.version.as_str()]),
        ];
        tags.extend(topics());
        if let Some(base) = &self.sources.base {
            tags.push(Tag::custom("base", [base.as_str()]));
        }
        if let Some(g) = &self.sources.github {
            tags.push(Tag::custom("github", [g.repo(), g.tag.clone()]));
        }
        for (d, url) in &self.sources.parts {
            tags.push(Tag::custom("part", [d.to_string(), url.to_string()]));
        }
        let version = EventBuilder::new(mod_version_kind(), description.clone())
            .tags(tags)
            .custom_created_at(version_at)
            .finalize(keys)?;
        let content = match &self.readme {
            Some(text) => match readme_problem(text) {
                Some(why) => return Err(Error::Protocol(format!("the README: {why}"))),
                None => text.to_string(),
            },
            None => description.clone(),
        };
        let summary = self.readme.is_some();
        let summary = summary.then(|| Tag::custom("summary", [description]));
        let listing = EventBuilder::new(mod_listing_kind(), content)
            .tag(Tag::identifier(self.mod_id.as_str()))
            .tag(Tag::hashtag(MOD_TAG))
            .tag(Tag::custom("x", [digest]))
            .tag(Tag::custom("e", [version.id.to_hex()]))
            .tag(Tag::custom("name", [self.name.as_str()]))
            .tags(summary)
            .tags(topics())
            .custom_created_at(listing_at)
            .finalize(keys)?;
        if serde_json::to_string(&listing).map_or(true, |j| j.len() >= EVENT_JSON_MAX) {
            return Err(Error::Protocol(
                "the README and the description are too large for one event".into(),
            ));
        }
        Ok((version, listing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(n: u8) -> Digest {
        Digest([n; 32])
    }

    fn draft() -> ModDraft {
        ModDraft {
            mod_id: "tadr-keys".into(),
            digest: digest(1),
            size: 900,
            name: "TADR keys".into(),
            version: "0.2".into(),
            url: source_url("https://example.com/m/mod.json").unwrap(),
            sources: PartSources {
                base: base_url("https://example.com/m/"),
                github: GithubRelease::new("me/mods", "v1"),
                parts: vec![(digest(2), source_url("https://example.com/p").unwrap())],
            },
            description: "Keys\u{202E} from TADR".into(),
            readme: None,
            topics: vec![Topic::Units, Topic::Sound],
        }
    }

    #[test]
    fn a_published_mod_reads_back() {
        let keys = Keys::generate();
        let d = draft();
        let (v, l) = d
            .to_events(&keys, Timestamp::from(100), Timestamp::from(101))
            .unwrap();
        let version = ModVersion::from_event(&v).unwrap();
        assert_eq!(version.author, keys.public_key());
        assert_eq!(version.digest, d.digest);
        assert_eq!(version.urls, std::slice::from_ref(&d.url));
        assert_eq!(version.sources, d.sources);
        assert_eq!(version.mod_id.as_deref(), Some("tadr-keys"));
        assert_eq!(version.description, "Keys from TADR");
        let listing = ModListing::from_event(&l).unwrap();
        assert_eq!((listing.digest, listing.version), (d.digest, v.id));
        assert_eq!(listing.mod_id, "tadr-keys");
        assert_eq!(
            (l.content.as_str(), listing.readme),
            ("Keys from TADR", None)
        );
        assert_eq!(first(&l, "summary"), None);
        assert!(ModVersion::from_event(&l).is_none() && ModListing::from_event(&v).is_none());
    }

    fn listing_with(readme: &str, description: &str) -> Result<Event> {
        let d = ModDraft {
            readme: Some(readme.into()),
            description: description.into(),
            ..draft()
        };
        let events = d.to_events(&Keys::generate(), 100.into(), 100.into())?;
        assert_eq!(events.0.content, clean_text(description, DESCRIPTION_MAX));
        Ok(events.1)
    }

    #[test]
    fn a_listing_carries_the_whole_readme() {
        let text = "# Keys\n\n\t- \"q\" \\ ü 日本\n";
        let l = listing_with(text, "Keys").unwrap();
        assert_eq!(l.content, text);
        assert_eq!(first(&l, "summary"), Some("Keys"));
        let read = ModListing::from_event(&l).unwrap();
        assert_eq!(read.readme.as_deref(), Some(text));

        let l = listing_with("a\r\nb\u{202E}c\u{7}", "").unwrap();
        let read = ModListing::from_event(&l).unwrap();
        assert_eq!(read.readme.as_deref(), Some("a\nbc"), "no description");
    }

    #[test]
    fn a_readme_has_to_fit_in_an_event() {
        for (text, why) in [
            (" \n\u{200B}".to_string(), "empty"),
            ("x".repeat(README_MAX + 1), "32769 bytes"),
            ("\n".repeat(20_000) + &"\"".repeat(12_000), "64002 bytes"),
        ] {
            let e = listing_with(&text, "").unwrap_err().to_string();
            assert!(e.contains(why), "{e}");
        }
        let most = "é".repeat(README_MAX / 2);
        let description = "\"\u{1F980}".repeat(DESCRIPTION_MAX / 2);
        let l = listing_with(&most, &description).unwrap();
        assert_eq!(
            ModListing::from_event(&l).unwrap().readme.as_deref(),
            Some(&*most)
        );
        let longest = "\"".repeat((28 << 10) - 2) + &"x".repeat(4 << 10);
        assert!(serde_json::to_string(&longest).unwrap().len() <= README_JSON_MAX);
        let l = listing_with(&longest, &description).unwrap();
        assert!(serde_json::to_string(&l).unwrap().len() < EVENT_JSON_MAX);
    }

    #[test]
    fn a_readme_over_the_limit_is_not_read() {
        let event = |content: &str| {
            EventBuilder::new(mod_listing_kind(), content)
                .tags([
                    Tag::identifier("keys"),
                    Tag::hashtag(MOD_TAG),
                    Tag::custom("x", [digest(1).to_string()]),
                    Tag::custom("e", [EventId::from_byte_array([1; 32]).to_hex()]),
                    Tag::custom("summary", ["s"]),
                ])
                .finalize(&Keys::generate())
                .unwrap()
        };
        let read = |content: &str| ModListing::from_event(&event(content)).unwrap().readme;
        assert!(read(&"x".repeat(README_MAX)).is_some());
        assert_eq!(read(&"x".repeat(README_MAX + 1)), None);
        assert_eq!(read("\u{202E}\n"), None);
    }

    #[test]
    fn a_version_names_only_its_authors_listing() {
        let keys = Keys::generate();
        let other = Keys::generate().public_key().to_hex();
        let event = EventBuilder::new(mod_version_kind(), "")
            .tags([
                Tag::hashtag(MOD_TAG),
                Tag::custom("x", [digest(1).to_string()]),
                Tag::custom("name", ["n"]),
                Tag::custom("version", ["1"]),
                Tag::custom("url", ["https://example.com@evil.example/mod.json"]),
                Tag::custom("fallback", ["ftp://example.com/mod.json"]),
                Tag::custom("fallback", ["https://example.com/mod.json"]),
                Tag::custom("base", ["https://example.com/no-slash"]),
                Tag::custom("github", ["a/b/c", "v1"]),
                Tag::custom("a", [format!("30778:{other}:x")]),
            ])
            .finalize(&keys)
            .unwrap();
        let v = ModVersion::from_event(&event).unwrap();
        assert_eq!(v.mod_id, None);
        assert_eq!(v.urls.len(), 1, "{:?}", v.urls);
        assert_eq!(v.sources, PartSources::default());
    }

    #[test]
    fn the_newest_listing_of_each_mod_counts() {
        let author = Keys::generate().public_key();
        let l = |id: &str, at, n| ModListing {
            name: String::new(),
            author,
            created_at: at,
            mod_id: id.into(),
            digest: digest(n),
            version: EventId::from_byte_array([n; 32]),
            readme: None,
        };
        let got = ModListing::newest([l("a", 5, 1), l("a", 9, 2), l("b", 1, 3), l("a", 7, 4)]);
        let got: Vec<_> = got.iter().map(|l| (l.mod_id.as_str(), l.digest)).collect();
        assert_eq!(got, [("a", digest(2)), ("b", digest(3))]);
        let tie = [l("a", 5, 1), l("a", 5, 2)];
        let mut back = tie.clone();
        back.reverse();
        assert_eq!(ModListing::newest(tie), ModListing::newest(back));
    }

    #[test]
    fn room_mods_are_checked() {
        let mut m = RoomMod::new(digest(1));
        assert!(check_room_mods(&[m.clone(), RoomMod::new(digest(2))]).is_ok());
        assert!(check_room_mods(&[m.clone(), m.clone()]).is_err());
        m.settings.insert("mode".into(), "b c".into());
        assert!(check_room_mods(std::slice::from_ref(&m)).is_ok());
        m.settings.insert("bad name".into(), "1".into());
        assert!(check_room_mods(std::slice::from_ref(&m)).is_err());
        m.settings = [("x".to_string(), "a\nb".to_string())].into();
        assert!(check_room_mods(&[m]).is_err());
        let many: Vec<RoomMod> = (0..=MODS_MAX as u8)
            .map(|n| RoomMod::new(digest(n)))
            .collect();
        assert!(check_room_mods(&many[..MODS_MAX]).is_ok());
        assert!(check_room_mods(&many).is_err());
        let large: Vec<RoomMod> = many[..MODS_MAX]
            .iter()
            .map(|m| RoomMod {
                digest: m.digest,
                settings: (0..8).map(|i| (format!("s{i}"), "v".repeat(60))).collect(),
                bans: Vec::new(),
            })
            .collect();
        assert!(check_room_mods(&large).is_err());
        assert!(check_mods(&large).is_ok(), "nothing is sent");
    }

    #[test]
    fn banned_units_come_last_sorted_and_plain() {
        let ban = |units: &[&str]| RoomMod {
            bans: units.iter().map(|u| u.to_string()).collect(),
            ..RoomMod::new(digest(9))
        };
        let good = ban(&["ARMLLT", "CORLAB"]);
        let json = serde_json::to_value(&good).unwrap();
        assert_eq!(json["bans"], serde_json::json!(["ARMLLT", "CORLAB"]));
        assert_eq!(serde_json::from_value::<RoomMod>(json).unwrap(), good);
        assert!(check_room_mods(&[RoomMod::new(digest(1)), good.clone()]).is_ok());
        assert!(check_room_mods(&[good, RoomMod::new(digest(1))]).is_err());
        let long = "A".repeat(32);
        for bad in [
            &["CORLAB", "ARMLLT"][..],
            &["ARMLLT", "ARMLLT"],
            &["armllt"],
            &["../ARMLLT"],
            &["A\"B"],
            &[""],
            &[&long],
        ] {
            assert!(check_room_mods(&[ban(bad)]).is_err(), "{bad:?}");
        }
        let many: Vec<String> = (0..=BANS_MAX).map(|n| format!("U{n:04}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(check_room_mods(&[ban(&many[..BANS_MAX])]).is_ok());
        assert!(check_room_mods(&[ban(&many)]).is_err());
    }

    #[test]
    fn digests_are_64_lowercase_hex_digits() {
        let d = digest(0xab);
        assert_eq!(d.to_string().parse::<Digest>().unwrap(), d);
        assert_eq!(d.short(), "abababababab");
        for bad in [d.to_string().to_uppercase(), "ab".into(), "é".repeat(32)] {
            assert!(bad.parse::<Digest>().is_err(), "{bad}");
        }
    }

    #[test]
    fn topics_go_with_both_events_and_unknown_ones_are_passed_over() {
        let keys = Keys::generate();
        let at = Timestamp::from(1_800_000_000);
        let (version, listing) = draft().to_events(&keys, at, at).unwrap();
        for event in [&version, &listing] {
            assert_eq!(Topic::of(event), [Topic::Units, Topic::Sound]);
        }
        assert_eq!(
            ModVersion::from_event(&version).unwrap().topics,
            draft().topics
        );

        let odd = EventBuilder::new(mod_version_kind(), "")
            .tag(Tag::hashtag("btm-mod:official"))
            .tag(Tag::hashtag("units"))
            .tags(Topic::ALL.map(|t| Tag::hashtag(t.hashtag())))
            .finalize(&keys)
            .unwrap();
        assert_eq!(Topic::of(&odd), Topic::ALL[..TOPICS_MAX]);

        let mut many = draft();
        many.topics = Topic::ALL.to_vec();
        assert!(many.to_events(&keys, at, at).is_err());
    }
}
