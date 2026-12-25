//! Players this one wants nothing from (docs/DESIGN.md 2.7).

use lobby_core::PublicKey;

use super::dms::DmMsg;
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
        let mut fx = vec![Effect::SaveSettings(self.settings.clone())];
        // what they wrote meanwhile was dropped
        fx.extend(self.update_dms(DmMsg::Reload));
        fx
    }

    pub(super) fn follow(&mut self, pk: PublicKey) -> Vec<Effect> {
        if self.is_blocked(&pk) {
            return self.fail("You blocked this player. Unblock them first.");
        }
        vec![Effect::Follow(pk)]
    }
}
