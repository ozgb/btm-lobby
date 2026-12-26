//! Players this one wants nothing from (docs/DESIGN.md 2.7).

use lobby_core::PublicKey;

use super::{Effect, HostPhase, Lobby, Session};

impl Lobby {
    /// Everyone this player has blocked.
    pub fn blocked(&self) -> &[PublicKey] {
        &self.settings.blocked
    }

    pub fn is_blocked(&self, pk: &PublicKey) -> bool {
        self.settings.blocked.contains(pk)
    }

    pub(super) fn block(&mut self, pk: PublicKey) -> Vec<Effect> {
        if pk == self.me || self.is_blocked(&pk) {
            return Vec::new();
        }
        self.settings.blocked.push(pk);
        self.settings.blocked_before_import.retain(|k| *k != pk);
        let mut fx = vec![Effect::SaveSettings(self.settings.clone())];
        if self.is_following(&pk) {
            fx.push(Effect::Unfollow(pk));
        }
        self.forget_talk(&pk);
        if let Session::Host(h) = &self.session
            && let Some(room) = &h.room
        {
            if room.guest(&pk).is_none() {
                fx.extend(self.with_room(|r| Ok(r.bar(&pk))));
            } else if h.phase == HostPhase::Open {
                fx.extend(self.kick(pk));
            }
        }
        fx
    }

    pub(super) fn unblock(&mut self, pk: PublicKey) -> Vec<Effect> {
        if !self.is_blocked(&pk) {
            return Vec::new();
        }
        self.settings.blocked.retain(|k| *k != pk);
        self.settings.blocked_before_import.retain(|k| *k != pk);
        let mut fx = vec![Effect::SaveSettings(self.settings.clone())];
        // what they wrote meanwhile was dropped
        fx.extend(self.restore_dms());
        fx
    }

    /// Unblocks whom an imported account follows, once its follows are known.
    pub(super) fn settle_imported_blocks(&mut self) -> Vec<Effect> {
        let before = std::mem::take(&mut self.settings.blocked_before_import);
        if before.is_empty() {
            return Vec::new();
        }
        let follows = &self.follows;
        let had = self.settings.blocked.len();
        self.settings
            .blocked
            .retain(|pk| !(before.contains(pk) && follows.contains(pk)));
        let mut fx = vec![Effect::SaveSettings(self.settings.clone())];
        if self.settings.blocked.len() != had {
            fx.extend(self.restore_dms());
        }
        fx
    }

    /// Unfollows a blocked player who is still followed: the follows weren't known when they were
    /// blocked, or saving them failed. One at a time, as each answer brings the follows again.
    pub(super) fn unfollow_blocked(&self) -> Option<Effect> {
        let pk = self.follows.iter().find(|pk| self.is_blocked(pk))?;
        Some(Effect::Unfollow(*pk))
    }

    pub(super) fn follow(&mut self, pk: PublicKey) -> Vec<Effect> {
        if self.is_blocked(&pk) {
            return self.fail("You blocked this player. Unblock them first.");
        }
        vec![Effect::Follow(pk)]
    }
}
