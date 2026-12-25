//! Mod packs on Nostr (DESIGN 7.11): a list of mods that its author published.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use nostr::prelude::{
    Event, EventBuilder, EventId, FinalizeEvent, Keys, Kind, PublicKey, Tag, Timestamp,
};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::mods::{
    DESCRIPTION_MAX, MODS_MAX, RoomMod, TOPICS_MAX, Topic, check_room_mods, is_mod_id,
};
use crate::text::clean_text;

/// Addressable event of a mod pack, signed by its author.
pub const PACK_KIND: u16 = 30780;
pub const PACK_TAG: &str = "btm-modpack";
/// The longest name, in characters.
pub const PACK_NAME_MAX: usize = 64;
const CONTENT_MAX: usize = 32 << 10;
const VERSION: u64 = 1;

pub fn pack_kind() -> Kind {
    Kind::from_u16(PACK_KIND)
}

#[derive(Serialize, Deserialize)]
struct Content {
    v: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mods: Option<Vec<RoomMod>>,
    #[serde(default, skip_serializing_if = "is_zero")]
    withdrawn: u8,
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// Which published pack, whatever its version.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackKey {
    pub author: PublicKey,
    pub id: String,
}

/// Its address on Nostr (NIP-01).
impl fmt::Display for PackKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PACK_KIND}:{}:{}", self.author.to_hex(), self.id)
    }
}

impl FromStr for PackKey {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let key = || {
            let (author, id) = s
                .strip_prefix(&format!("{PACK_KIND}:"))?
                .split_once(':')
                .filter(|(_, id)| is_mod_id(id))?;
            Some(Self {
                author: PublicKey::from_hex(author).ok()?,
                id: id.to_string(),
            })
        };
        key().ok_or_else(|| Error::Protocol("bad mod pack address".into()))
    }
}

impl Serialize for PackKey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PackKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// What a pack holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackContent {
    pub name: String,
    pub description: String,
    /// At most [`TOPICS_MAX`].
    pub topics: Vec<Topic>,
    pub mods: Vec<RoomMod>,
    /// The version events its author took the mods from, in no order that says which is whose.
    pub versions: Vec<EventId>,
    /// The pack its author says it was copied from.
    pub forked_from: Option<PackKey>,
}

/// The state of a pack as one event has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackBody {
    Listed(PackContent),
    /// Its author made it private again.
    Withdrawn,
    /// Still the newest there is, so that no older event takes its place.
    Unreadable,
}

/// A pack as a key published it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedPack {
    pub author: PublicKey,
    pub created_at: u64,
    pub event: EventId,
    pub id: String,
    pub body: PackBody,
}

impl PublishedPack {
    /// `None` for an event that isn't a pack at all.
    pub fn from_event(event: &Event) -> Option<Self> {
        if event.kind != pack_kind() || !event.tags.hashtags().any(|t| t == PACK_TAG) {
            return None;
        }
        Some(Self {
            author: event.pubkey,
            created_at: event.created_at.as_secs(),
            event: event.id,
            id: event
                .tags
                .identifier()
                .filter(|d| is_mod_id(d))?
                .to_string(),
            body: body(event).unwrap_or(PackBody::Unreadable),
        })
    }

    pub fn key(&self) -> PackKey {
        PackKey {
            author: self.author,
            id: self.id.clone(),
        }
    }

    pub fn content(&self) -> Option<&PackContent> {
        match &self.body {
            PackBody::Listed(c) => Some(c),
            _ => None,
        }
    }

    /// The newest event of each pack, whatever is in it.
    pub fn newest(packs: impl IntoIterator<Item = PublishedPack>) -> Vec<PublishedPack> {
        let mut newest: BTreeMap<(PublicKey, String), PublishedPack> = BTreeMap::new();
        for p in packs {
            let key = (p.author, p.id.clone());
            // NIP-01: of two with one created_at, the lower event id stays
            let newer = newest
                .get(&key)
                .is_none_or(|old| (p.created_at, old.event) > (old.created_at, p.event));
            if newer {
                newest.insert(key, p);
            }
        }
        newest.into_values().collect()
    }
}

fn body(event: &Event) -> Option<PackBody> {
    if event.content.len() > CONTENT_MAX {
        return None;
    }
    let content: Content = serde_json::from_str(&event.content).ok()?;
    if content.v != VERSION {
        return None;
    }
    if content.withdrawn != 0 {
        return Some(PackBody::Withdrawn);
    }
    let mods = content.mods.filter(|m| check_room_mods(m).is_ok())?;
    let values = |name: &'static str| {
        let tags = event.tags.iter().map(|t| t.as_slice());
        tags.filter(move |t| t.len() > 1 && t[0] == name)
            .map(|t| t[1].as_str())
    };
    let name = clean_text(values("name").next()?, PACK_NAME_MAX);
    if name.is_empty() || mods.is_empty() {
        return None;
    }
    Some(PackBody::Listed(PackContent {
        name,
        description: clean_text(&content.description, DESCRIPTION_MAX),
        topics: Topic::of(event),
        mods,
        versions: values("e")
            .filter_map(|id| EventId::from_hex(id).ok())
            .take(MODS_MAX)
            .collect(),
        forked_from: values("a").find_map(|a| a.parse().ok()),
    }))
}

impl PackContent {
    pub fn to_event(&self, id: &str, keys: &Keys, at: Timestamp) -> Result<Event> {
        let bad = |why: &str| Err(Error::Protocol(why.into()));
        let name = clean_text(&self.name, PACK_NAME_MAX);
        if name.is_empty() {
            return bad("a mod pack needs a name");
        }
        if self.mods.is_empty() {
            return bad("the mod pack is empty");
        }
        if self.topics.len() > TOPICS_MAX {
            return Err(Error::Protocol(format!("more than {TOPICS_MAX} topics")));
        }
        check_room_mods(&self.mods)?;
        let content = Content {
            v: VERSION,
            description: clean_text(&self.description, DESCRIPTION_MAX),
            mods: Some(self.mods.clone()),
            withdrawn: 0,
        };
        let content =
            serde_json::to_string(&content).map_err(|e| Error::Protocol(e.to_string()))?;
        if content.len() > CONTENT_MAX {
            return bad("the mod pack is too large for one event");
        }
        let mut tags = tags(id)?;
        tags.push(Tag::custom("name", [name]));
        tags.extend(self.topics.iter().map(|t| Tag::hashtag(t.hashtag())));
        tags.extend(self.versions.iter().map(|e| Tag::custom("e", [e.to_hex()])));
        tags.extend(
            self.forked_from
                .iter()
                .map(|k| Tag::custom("a", [k.to_string()])),
        );
        sign(content, tags, keys, at)
    }
}

/// The event that takes the place of a pack its author makes private.
pub fn withdrawal(id: &str, keys: &Keys, at: Timestamp) -> Result<Event> {
    let content = format!(r#"{{"v":{VERSION},"withdrawn":1}}"#);
    sign(content, tags(id)?, keys, at)
}

fn tags(id: &str) -> Result<Vec<Tag>> {
    if !is_mod_id(id) {
        return Err(Error::Protocol("bad mod pack id".into()));
    }
    Ok(vec![Tag::identifier(id), Tag::hashtag(PACK_TAG)])
}

fn sign(content: String, tags: Vec<Tag>, keys: &Keys, at: Timestamp) -> Result<Event> {
    Ok(EventBuilder::new(pack_kind(), content)
        .tags(tags)
        .custom_created_at(at)
        .finalize(keys)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods::Digest;

    fn content() -> PackContent {
        let mut keys = RoomMod::new(Digest([1; 32]));
        keys.settings.insert("speed".into(), "7".into());
        let mut bans = RoomMod::new(Digest([2; 32]));
        bans.bans = vec!["ARMFLASH".into()];
        PackContent {
            name: "Friday".into(),
            description: "What we play".into(),
            topics: vec![Topic::Units, Topic::Sound],
            mods: vec![keys, bans],
            versions: vec![EventId::from_byte_array([7; 32])],
            forked_from: Some(PackKey {
                author: Keys::generate().public_key(),
                id: "thursday".into(),
            }),
        }
    }

    #[test]
    fn a_published_pack_reads_back() {
        let keys = Keys::generate();
        let content = content();
        let event = content.to_event("friday", &keys, 5.into()).unwrap();
        let p = PublishedPack::from_event(&event).unwrap();
        assert_eq!((p.author, p.created_at), (keys.public_key(), 5));
        assert_eq!(p.id, "friday");
        assert_eq!(p.body, PackBody::Listed(content));
    }

    #[test]
    fn a_withdrawn_or_unreadable_pack_hides_the_older_ones() {
        let keys = Keys::generate();
        let at = |t: u64| content().to_event("friday", &keys, t.into()).unwrap();
        let gone = withdrawal("friday", &keys, 6.into()).unwrap();
        let odd = sign("{}".into(), tags("friday").unwrap(), &keys, 7.into()).unwrap();
        for (event, body) in [(gone, PackBody::Withdrawn), (odd, PackBody::Unreadable)] {
            let all = [at(5), event].map(|e| PublishedPack::from_event(&e).unwrap());
            for all in [all.clone().to_vec(), all.into_iter().rev().collect()] {
                let newest = PublishedPack::newest(all);
                assert_eq!(newest.len(), 1);
                assert_eq!(newest[0].body, body);
            }
        }
        let again =
            PublishedPack::newest([5, 8].map(|t| PublishedPack::from_event(&at(t)).unwrap()));
        assert!(again[0].content().is_some());
    }

    #[test]
    fn what_no_lobby_could_read_is_not_published() {
        let keys = Keys::generate();
        let refused = |change: fn(&mut PackContent)| {
            let mut c = content();
            change(&mut c);
            c.to_event("friday", &keys, 5.into()).is_err()
        };
        assert!(refused(|c| c.name = " ".into()));
        assert!(refused(|c| c.mods.clear()));
        assert!(refused(|c| c.mods.swap(0, 1)));
        assert!(refused(|c| c.topics = Topic::ALL[..4].to_vec()));
        assert!(content().to_event("Not an id", &keys, 5.into()).is_err());
    }
}
