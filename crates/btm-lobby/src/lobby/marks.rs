//! How many players downloaded a mod and like it, in all and in the player's circle
//! (docs/DESIGN.md 7.10).

use std::collections::{HashMap, HashSet};

use lobby_core::PublicKey;
use lobby_core::marks::{MarkChange, ModKey, ModMark};
use lobby_core::mods::Digest;

use super::mods::ModEffect;
use super::{Effect, Lobby};
use crate::fetch::ModFetch;

/// What the relays said of mods.
#[derive(Debug, Default)]
pub(super) struct Marks {
    /// Everyone the player's friends follow.
    known_to_friends: HashSet<PublicKey>,
    /// The marks of each mod asked about.
    of: HashMap<ModKey, HashMap<PublicKey, ModMark>>,
}

/// A count in all, and of the player's circle: whom the player follows and whom their friends
/// follow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Count {
    pub all: usize,
    pub circle: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub downloads: Count,
    pub likes: Count,
    /// The player is one of those who like it.
    pub liked: bool,
}

impl Lobby {
    /// What players say of a mod; `None` until the relays have been asked. Its author doesn't
    /// count.
    pub fn tally(&self, of: &ModKey) -> Option<Tally> {
        let marks = self.marks.of.get(of)?;
        let mut tally = Tally::default();
        for (by, m) in marks.iter().filter(|(by, _)| **by != of.author) {
            let circle = *by != self.me
                && (self.is_following(by) || self.marks.known_to_friends.contains(by));
            for (says, count) in [
                (m.downloaded, &mut tally.downloads),
                (m.liked, &mut tally.likes),
            ] {
                count.all += usize::from(says);
                count.circle += usize::from(says && circle);
            }
            tally.liked |= m.liked && *by == self.me;
        }
        Some(tally)
    }

    pub(super) fn downloads(&self, of: Option<&ModKey>) -> usize {
        of.and_then(|k| self.tally(k))
            .map_or(0, |t| t.downloads.all)
    }

    /// Asks what players say of these mods.
    pub(super) fn ask_marks(&self, mods: Vec<ModKey>) -> Option<Effect> {
        (!mods.is_empty()).then(|| {
            Effect::Mods(ModEffect::Marks {
                mods,
                friends: self.friends(),
                follows: self.follows.clone(),
            })
        })
    }

    pub(super) fn got_marks(
        &mut self,
        mods: Vec<ModKey>,
        known_to_friends: HashSet<PublicKey>,
        marks: Vec<ModMark>,
    ) {
        self.marks.known_to_friends = known_to_friends;
        for m in mods {
            let of = self.marks.of.entry(m).or_default();
            // a relay may not have passed on yet what the player said a moment ago
            of.retain(|by, _| *by == self.me);
        }
        for m in marks {
            self.keep_mark(m);
        }
    }

    pub(super) fn keep_mark(&mut self, m: ModMark) {
        let of = self.marks.of.entry(m.of.clone()).or_default();
        if of
            .get(&m.by)
            .is_none_or(|old| old.created_at <= m.created_at)
        {
            of.insert(m.by, m);
        }
    }

    pub(super) fn like(&mut self, of: ModKey, on: bool) -> Vec<Effect> {
        if !matches!(self.connection, super::Connection::Online(_)) {
            return self.fail("Liking a mod needs a relay connection.");
        }
        if of.author == self.me {
            return Vec::new();
        }
        let change = MarkChange::Like(on);
        vec![Effect::Mods(ModEffect::Mark { of, change })]
    }

    /// Whether to say in public that the player downloads this one, and of which mod it is.
    pub fn counts_download(&self, m: &ModFetch) -> Option<ModKey> {
        let v = m.versions.first()?;
        let of = ModKey {
            author: v.author,
            id: v.mod_id.clone()?,
        };
        (self.settings.count_downloads && of.author != self.me).then_some(of)
    }

    /// Says that the player downloaded the mod of the prompt with this digest.
    pub(super) fn count_download(&self, d: &Digest) -> Option<Effect> {
        let prompt = self.mods.prompt.as_ref()?;
        let m = prompt.mods.iter().find(|m| m.fetch.digest == *d)?;
        let of = self.counts_download(&m.fetch)?;
        let marks = self.marks.of.get(&of);
        let said = marks.and_then(|m| m.get(&self.me));
        let change = MarkChange::Downloaded;
        (!said.is_some_and(|m| m.downloaded))
            .then_some(Effect::Mods(ModEffect::Mark { of, change }))
    }
}
