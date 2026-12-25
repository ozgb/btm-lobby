//! How many players downloaded a mod, and voted on it or on a mod pack, in all and in the player's circle
//! (docs/DESIGN.md 7.10).

use std::collections::{BTreeSet, HashMap, HashSet};

use lobby_core::PublicKey;
use lobby_core::marks::{MarkChange, ModKey, ModMark, Subject, Vote};
use lobby_core::mods::Digest;

use super::mods::ModEffect;
use super::{Effect, Lobby, Page};
use crate::fetch::ModFetch;

/// What the relays said of mods and mod packs.
#[derive(Debug, Default)]
pub(super) struct Marks {
    /// Everyone the player's friends follow.
    known_to_friends: HashSet<PublicKey>,
    /// The marks by others of each one the relays have been asked about.
    of: HashMap<Subject, HashMap<PublicKey, ModMark>>,
    /// The player's own, whether or not the relays were asked.
    own: HashMap<Subject, ModMark>,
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
    pub up: Count,
    pub down: Count,
    /// The player's own vote.
    pub vote: Option<Vote>,
}

impl Lobby {
    /// What players say of a mod or a mod pack; `None` until the relays have been asked. Its author doesn't
    /// count.
    pub fn tally(&self, of: &Subject) -> Option<Tally> {
        let marks = self.marks.of.get(of)?;
        let mut tally = Tally::default();
        let own = self.marks.own.get(of).map(|m| (&self.me, m));
        let all = marks.iter().chain(own);
        for (by, m) in all.filter(|(by, _)| **by != of.author) {
            let circle = *by != self.me && self.is_in_circle(by);
            for (says, count) in [
                (m.downloaded, &mut tally.downloads),
                (m.vote == Some(Vote::Up), &mut tally.up),
                (m.vote == Some(Vote::Down), &mut tally.down),
            ] {
                count.all += usize::from(says);
                count.circle += usize::from(says && circle);
            }
            if *by == self.me {
                tally.vote = m.vote;
            }
        }
        Some(tally)
    }

    /// Whether the player follows `pk`, or a friend of theirs does.
    pub(super) fn is_in_circle(&self, pk: &PublicKey) -> bool {
        self.is_following(pk) || self.marks.known_to_friends.contains(pk)
    }

    pub(super) fn known_to_friends(&self) -> impl Iterator<Item = PublicKey> {
        self.marks.known_to_friends.iter().copied()
    }

    pub(super) fn downloads(&self, of: Option<&ModKey>) -> usize {
        of.and_then(|k| self.tally(&k.clone().into()))
            .map_or(0, |t| t.downloads.all)
    }

    /// Asks what players say of these.
    pub(super) fn ask_marks(&self, mods: Vec<Subject>) -> Option<Effect> {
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
        mods: Vec<Subject>,
        known_to_friends: Option<HashSet<PublicKey>>,
        marks: Vec<ModMark>,
    ) -> Vec<Effect> {
        // unanswered, what was known still holds
        let mut circle_changed = false;
        if let Some(known) = known_to_friends {
            circle_changed = known != self.marks.known_to_friends;
            self.marks.known_to_friends = known;
        }
        for m in mods {
            self.marks.of.insert(m, HashMap::new());
        }
        for m in marks {
            if m.by == self.me {
                self.keep_own_mark(m);
            } else if let Some(of) = self.marks.of.get_mut(&m.of) {
                of.insert(m.by, m);
            }
        }
        // those of the circle are asked for by name
        let open = circle_changed.then(|| self.open_subject()).flatten();
        open.map(|of| self.ask_comments(of)).into_iter().collect()
    }

    /// A relay may not have passed on yet what the player said a moment ago.
    pub(super) fn keep_own_mark(&mut self, m: ModMark) {
        let old = self.marks.own.get(&m.of);
        if old.is_none_or(|old| old.created_at <= m.created_at) {
            self.marks.own.insert(m.of.clone(), m);
        }
    }

    /// The mods of the mods page that can have marks, and the pack whose page is open.
    fn marked(&self) -> Vec<Subject> {
        let rows = self.all_mod_rows().into_iter().chain(self.unlisted_mods());
        let keys = rows.filter_map(|r| r.key).map(Subject::from);
        let all: BTreeSet<Subject> = keys.chain(self.open_pack_subject()).collect();
        all.into_iter().collect()
    }

    /// Asks again about all of the mods page.
    pub(super) fn ask_all_marks(&self) -> Option<Effect> {
        let shown = self.page_below() == Page::Mods;
        shown.then(|| self.ask_marks(self.marked())).flatten()
    }

    /// Asks about those of the mods page the relays weren't asked about.
    pub(super) fn ask_missing_marks(&self) -> Option<Effect> {
        if self.page_below() != Page::Mods {
            return None;
        }
        let mut mods = self.marked();
        mods.retain(|m| !self.marks.of.contains_key(m));
        self.ask_marks(mods)
    }

    pub(super) fn vote(&mut self, of: Subject, vote: Option<Vote>) -> Vec<Effect> {
        if !matches!(self.connection, super::Connection::Online(_)) {
            return self.fail("Voting needs a relay connection.");
        }
        if of.author == self.me {
            return Vec::new();
        }
        let change = MarkChange::Vote(vote);
        vec![self.mark(of, change)]
    }

    fn mark(&self, of: Subject, change: MarkChange) -> Effect {
        let known = self.marks.own.get(&of).cloned();
        Effect::Mods(ModEffect::Mark { of, change, known })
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
        let of = self.counts_download(&m.fetch)?.into();
        let said = self.marks.own.get(&of).is_some_and(|m| m.downloaded);
        (!said).then(|| self.mark(of, MarkChange::Downloaded))
    }
}
