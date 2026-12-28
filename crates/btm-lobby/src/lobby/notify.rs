//! Desktop notifications (docs/DESIGN.md 5).

use lobby_core::PublicKey;
use lobby_core::settings::News;

use super::{BtmState, Effect, Lobby};

/// Seconds before the same person can cause the same notification again, or any stranger can: keys
/// are free to make.
const GAP: u64 = 30;

impl Lobby {
    fn can_notify(&self, news: News) -> bool {
        let away = self.focused != Some(true) && self.btm == BtmState::Idle;
        let wanted =
            self.settings.notifications && !self.settings.muted_notifications.contains(&news);
        away && wanted
    }

    /// Tells the player in another window that these installed mods have a newer version now.
    pub(super) fn notify_updates(&self, names: &[String]) -> Option<Effect> {
        let says = match names {
            [] => return None,
            [one] => format!("{one} has an update"),
            all => format!("{} of your mods have updates", all.len()),
        };
        self.can_notify(News::ModUpdate)
            .then_some(Effect::Notify(says))
    }

    /// Tells the player in another window that this release of btm came out.
    pub(super) fn notify_btm(&self, id: &str) -> Option<Effect> {
        let says = format!("btm {id} is out");
        self.can_notify(News::NewBtm)
            .then_some(Effect::Notify(says))
    }

    /// Tells the player in another window what `who` did, unless they turned that off or are
    /// playing.
    pub(super) fn notify(&mut self, who: PublicKey, news: News) -> Option<Effect> {
        if !self.can_notify(news) {
            return None;
        }
        let now = self.now;
        self.notified.retain(|_, at| now < *at + GAP);
        let is_strangers =
            matches!(news, News::Request | News::Joined | News::Suggested) && !self.is_friend(&who);
        let key = ((!is_strangers).then_some(who), news);
        if self.notified.contains_key(&key) {
            return None;
        }
        self.notified.insert(key, now);
        // not the name in the room, which could be a friend's
        let name = self.person_label(&who);
        let says = match news {
            News::Message => format!("{name} sent you a message"),
            News::Request => format!("{name} asks to join your game"),
            News::Joined => format!("{name} joined your game"),
            News::Suggested => format!("{name} suggests something to play"),
            News::Accepted => format!("{name} let you into the game"),
            News::Hosting => format!("{name} is hosting a game"),
            News::ModUpdate | News::NewBtm => return None,
        };
        Some(Effect::Notify(says))
    }
}
