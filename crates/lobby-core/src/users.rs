//! The public note that a player has opened the lobby (DESIGN 2.8).

use nostr::prelude::{Event, EventBuilder, FinalizeEvent, Keys, Kind, PublicKey, Tag, Timestamp};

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

/// The note of `author` in this JSON, if it is one.
pub(crate) fn read_note(json: &str, author: &PublicKey) -> Option<Event> {
    let note = Event::from_json(json).ok()?;
    (note.pubkey == *author && is_user_note(&note) && note.verify().is_ok()).then_some(note)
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
        let read = |by: &Keys| read_note(&note.as_json(), &by.public_key());
        assert_eq!(read(&keys), Some(note.clone()));
        assert_eq!(read(&Keys::generate()), None);
        let other = EventBuilder::new(user_kind(), "")
            .tag(Tag::identifier("other"))
            .finalize(&keys)
            .unwrap();
        assert!(!is_user_note(&other));
    }
}
