//! The public note that a player has opened the lobby (DESIGN 2.7).

use nostr::prelude::{Event, EventBuilder, FinalizeEvent, Keys, Kind, Tag, Timestamp};

use crate::error::Result;

pub const USER_KIND: u16 = 30781;
/// The `d` and the `t` of the note: one for each player.
pub const USER_TAG: &str = "btm-lobby";

pub fn user_kind() -> Kind {
    Kind::from_u16(USER_KIND)
}

/// Signs the note that this player has opened the lobby.
pub fn to_event(keys: &Keys, now: Timestamp) -> Result<Event> {
    Ok(EventBuilder::new(user_kind(), r#"{"v":1}"#)
        .tag(Tag::identifier(USER_TAG))
        .tag(Tag::hashtag(USER_TAG))
        .custom_created_at(now)
        .finalize(keys)?)
}

/// Whether `event` says that its author has opened the lobby.
pub fn is_user_note(event: &Event) -> bool {
    event.kind == user_kind() && event.tags.identifier().as_deref() == Some(USER_TAG)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_goes_there_and_back() {
        let keys = Keys::generate();
        let note = to_event(&keys, 7.into()).unwrap();
        assert!(note.verify().is_ok() && is_user_note(&note));
        assert_eq!(note.pubkey, keys.public_key());
        let other = EventBuilder::new(user_kind(), "")
            .tag(Tag::identifier("other"))
            .finalize(&keys)
            .unwrap();
        assert!(!is_user_note(&other));
    }
}
