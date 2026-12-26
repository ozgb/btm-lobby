//! Who has never opened the lobby, so that what they write can be kept apart (docs/DESIGN.md 2.7).

use std::collections::HashMap;

use lobby_core::PublicKey;

use super::{Effect, Lobby};

impl Lobby {
    /// Whether the relays have no note that this player ever opened the lobby. `false` while that
    /// isn't known.
    pub fn never_opened(&self, pk: &PublicKey) -> bool {
        *pk != self.me && self.users.get(pk) == Some(&false)
    }

    /// Asks about those not known to have opened it.
    pub(super) fn check_users(&self, keys: impl IntoIterator<Item = PublicKey>) -> Option<Effect> {
        let mut unknown: Vec<PublicKey> = keys
            .into_iter()
            .filter(|pk| *pk != self.me && self.users.get(pk) != Some(&true))
            .collect();
        unknown.sort();
        unknown.dedup();
        (!unknown.is_empty()).then_some(Effect::CheckUsers(unknown))
    }

    pub(super) fn users_checked(&mut self, found: HashMap<PublicKey, bool>) {
        for (pk, has) in found {
            // a relay that lacks the note can't undo it
            *self.users.entry(pk).or_default() |= has;
        }
    }
}
