//! Desktop notifications (docs/DESIGN.md 5).

use lobby_core::PublicKey;

use super::{BtmState, Effect, Lobby};

/// Seconds before the same person can cause the same notification again, or any stranger can: keys
/// are free to make.
const GAP: u64 = 30;

/// What somebody did that the player may want to know in another window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum News {
    Message,
    Request,
    Joined,
    Accepted,
    Hosting,
}

impl Lobby {
    /// Tells the player in another window what `who` did, unless they turned that off or are
    /// playing.
    pub(super) fn notify(&mut self, who: PublicKey, news: News) -> Option<Effect> {
        if !self.settings.notifications || self.focused == Some(true) || self.btm != BtmState::Idle
        {
            return None;
        }
        let now = self.now;
        self.notified.retain(|_, at| now < *at + GAP);
        let is_strangers = matches!(news, News::Request | News::Joined) && !self.is_friend(&who);
        let key = ((!is_strangers).then_some(who), news);
        if self.notified.contains_key(&key) {
            return None;
        }
        self.notified.insert(key, now);
        // not the name in the room, which could be a friend's
        let name = self.person_label(&who);
        Some(Effect::Notify(match news {
            News::Message => format!("{name} sent you a message"),
            News::Request => format!("{name} asks to join your game"),
            News::Joined => format!("{name} joined your game"),
            News::Accepted => format!("{name} let you into the game"),
            News::Hosting => format!("{name} is hosting a game"),
        }))
    }
}
