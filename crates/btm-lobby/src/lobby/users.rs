//! Who has never opened the lobby, so that what they write can be kept apart (docs/DESIGN.md 2.8).

use std::collections::{HashMap, HashSet};

use lobby_core::PublicKey;

use super::{Effect, Lobby};

#[derive(Debug, Default)]
pub(super) struct Users {
    /// Whether each player ever opened the lobby, where the relays said.
    known: HashMap<PublicKey, bool>,
    /// Those the relays are being asked about.
    asked: HashSet<PublicKey>,
    /// Those to ask about after that: relays allow few questions at once.
    waiting: HashSet<PublicKey>,
}

impl Lobby {
    /// Whether the relays have no note that this player ever opened the lobby. `false` while that
    /// isn't known, and for friends, whose note a relay may have lost. Whom this player follows is
    /// enough for that: who follows back can be unknown.
    pub fn never_opened(&self, pk: &PublicKey) -> bool {
        *pk != self.me && !self.is_following(pk) && self.users.known.get(pk) == Some(&false)
    }

    /// Whether what this player writes is folded away: they never opened the lobby, and nobody this
    /// player knows follows them.
    pub fn is_outsider(&self, pk: &PublicKey) -> bool {
        self.never_opened(pk) && !self.is_in_circle(pk)
    }

    pub(super) fn is_user_unknown(&self, pk: &PublicKey) -> bool {
        !self.users.known.contains_key(pk)
    }

    /// Asks about those not known to have opened it, once the last question is answered.
    pub(super) fn check_users(
        &mut self,
        keys: impl IntoIterator<Item = PublicKey>,
    ) -> Option<Effect> {
        let users = &mut self.users;
        let new = keys.into_iter().filter(|pk| {
            *pk != self.me && users.known.get(pk) != Some(&true) && !users.asked.contains(pk)
        });
        users.waiting.extend(new);
        if !users.asked.is_empty() || users.waiting.is_empty() {
            return None;
        }
        users.asked = std::mem::take(&mut users.waiting);
        let mut keys: Vec<PublicKey> = users.asked.iter().copied().collect();
        keys.sort();
        Some(Effect::CheckUsers(keys))
    }

    pub(super) fn users_checked(&mut self, found: HashMap<PublicKey, bool>) -> Option<Effect> {
        for (pk, has) in found {
            // a relay that lacks the note can't undo it
            *self.users.known.entry(pk).or_default() |= has;
        }
        self.ask_users_again()
    }

    /// Goes on with those who wait, when the last question is answered or its connection is gone.
    pub(super) fn ask_users_again(&mut self) -> Option<Effect> {
        self.users.asked.clear();
        self.check_users([])
    }
}
