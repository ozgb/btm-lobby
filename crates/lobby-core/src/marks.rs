//! What a player says of a mod in public: that they downloaded it, and that they like it
//! (DESIGN 7.10). One addressable event for each player and mod, so nobody counts twice and
//! either can be taken back.

use std::collections::BTreeMap;

use nostr::prelude::{Event, EventBuilder, FinalizeEvent, Keys, Kind, PublicKey, Tag, Timestamp};

use crate::error::Result;
use crate::mods::{MOD_LISTING_KIND, MOD_TAG, ModListing, is_mod_id};

pub const MOD_MARK_KIND: u16 = 30779;
const DOWNLOADED: &str = "downloaded";
const LIKED: &str = "liked";

pub fn mod_mark_kind() -> Kind {
    Kind::from_u16(MOD_MARK_KIND)
}

/// A mod through all its versions: its author, and the author's id for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModKey {
    pub author: PublicKey,
    pub id: String,
}

impl ModKey {
    /// How events name it: the address of its listing.
    pub fn address(&self) -> String {
        format!("{MOD_LISTING_KIND}:{}:{}", self.author, self.id)
    }

    fn from_address(s: &str) -> Option<Self> {
        let (kind, rest) = s.split_once(':')?;
        let (author, id) = rest.split_once(':')?;
        let key = Self {
            author: PublicKey::from_hex(author).ok()?,
            id: id.to_string(),
        };
        // only one spelling, or a player could mark a mod more than once
        (kind.parse() == Ok(MOD_LISTING_KIND) && is_mod_id(id) && key.address() == s).then_some(key)
    }
}

impl From<&ModListing> for ModKey {
    fn from(l: &ModListing) -> Self {
        Self {
            author: l.author,
            id: l.mod_id.clone(),
        }
    }
}

/// What a player says of a mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModMark {
    pub by: PublicKey,
    pub of: ModKey,
    pub created_at: u64,
    pub downloaded: bool,
    pub liked: bool,
}

/// A change of the player's own mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkChange {
    Downloaded,
    Like(bool),
}

impl ModMark {
    /// `None` for an event that isn't a mark this lobby can use.
    pub fn from_event(event: &Event) -> Option<Self> {
        if event.kind != mod_mark_kind() || !event.tags.hashtags().any(|t| t == MOD_TAG) {
            return None;
        }
        let says = |what: &str| {
            let mut tags = event.tags.iter().map(|t| t.as_slice());
            tags.any(|t| t.len() > 1 && t[0] == "mark" && t[1] == what)
        };
        Some(Self {
            by: event.pubkey,
            of: ModKey::from_address(&event.tags.identifier()?)?,
            created_at: event.created_at.as_secs(),
            downloaded: says(DOWNLOADED),
            liked: says(LIKED),
        })
    }

    pub fn none(by: PublicKey, of: ModKey) -> Self {
        Self {
            by,
            of,
            created_at: 0,
            downloaded: false,
            liked: false,
        }
    }

    #[must_use]
    pub fn with(mut self, change: MarkChange) -> Self {
        match change {
            MarkChange::Downloaded => self.downloaded = true,
            MarkChange::Like(on) => self.liked = on,
        }
        self
    }

    pub fn to_event(&self, keys: &Keys) -> Result<Event> {
        let address = self.of.address();
        let mut tags = vec![
            Tag::identifier(address.as_str()),
            Tag::custom("a", [address.as_str()]),
            Tag::hashtag(MOD_TAG),
        ];
        for (on, what) in [(self.downloaded, DOWNLOADED), (self.liked, LIKED)] {
            if on {
                tags.push(Tag::custom("mark", [what]));
            }
        }
        Ok(EventBuilder::new(mod_mark_kind(), "")
            .tags(tags)
            .custom_created_at(Timestamp::from(self.created_at))
            .finalize(keys)?)
    }

    /// The newest mark of each player on each mod.
    pub fn newest(marks: impl IntoIterator<Item = ModMark>) -> Vec<ModMark> {
        let mut newest: BTreeMap<(ModKey, PublicKey), ModMark> = BTreeMap::new();
        for m in marks {
            let key = (m.of.clone(), m.by);
            if newest
                .get(&key)
                .is_none_or(|old| m.created_at > old.created_at)
            {
                newest.insert(key, m);
            }
        }
        newest.into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(by: &Keys, at: u64) -> ModMark {
        let of = ModKey {
            author: Keys::generate().public_key(),
            id: "keys".into(),
        };
        ModMark {
            created_at: at,
            ..ModMark::none(by.public_key(), of)
        }
    }

    #[test]
    fn a_mark_goes_there_and_back() {
        let me = Keys::generate();
        for (downloaded, liked) in [(false, false), (true, false), (false, true), (true, true)] {
            let m = ModMark {
                downloaded,
                liked,
                ..mark(&me, 7)
            };
            assert_eq!(ModMark::from_event(&m.to_event(&me).unwrap()), Some(m));
        }
        let m = mark(&me, 1).with(MarkChange::Downloaded);
        let liked = m.clone().with(MarkChange::Like(true));
        assert!(liked.downloaded && liked.liked, "one keeps the other");
        assert_eq!(liked.with(MarkChange::Like(false)), m);
    }

    #[test]
    fn a_mod_has_one_address() {
        let author = Keys::generate().public_key();
        let good = format!("30778:{author}:keys");
        assert!(ModKey::from_address(&good).is_some());
        for bad in [
            format!("030778:{author}:keys"),
            format!("30778:{}:keys", author.to_hex().to_uppercase()),
            format!("30779:{author}:keys"),
            format!("30778:{author}:Keys"),
            format!("30778:{author}:"),
            "30778:keys".into(),
        ] {
            assert_eq!(ModKey::from_address(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_player_counts_once_for_a_mod() {
        let me = Keys::generate();
        let old = mark(&me, 1).with(MarkChange::Like(true));
        let new = ModMark {
            created_at: 2,
            liked: false,
            ..old.clone()
        };
        let other = mark(&me, 1);
        let got = ModMark::newest([new.clone(), old, other.clone()]);
        assert_eq!(got.len(), 2);
        assert!(got.contains(&new) && got.contains(&other));
    }
}
