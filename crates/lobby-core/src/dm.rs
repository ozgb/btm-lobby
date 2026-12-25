//! Direct messages between two players, as NIP-17 has them (docs/DESIGN.md 2.6).

use std::collections::HashSet;

use nostr::nips::nip59::{GiftWrapSealBuilder, UnwrappedGift};
use nostr::prelude::{
    Event, EventBuilder, EventId, FinalizeEvent, FinalizeUnsignedEvent, Keys, Kind, PublicKey, Tag,
    Timestamp,
};

use crate::error::Result;
use crate::protocol::gift_wrap;
use crate::text::clean_lines;

/// The longest direct message, in characters.
pub const DM_MAX: usize = 1000;

/// A message from one player to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dm {
    /// The same in every copy, and each time the message is sent again.
    pub id: EventId,
    pub from: PublicKey,
    pub to: PublicKey,
    /// When the sender says it was written, in Unix seconds.
    pub at: u64,
    pub text: String,
}

impl Dm {
    /// `None` when nothing of `text` can be shown.
    pub fn new(from: PublicKey, to: PublicKey, text: &str, at: u64) -> Option<Self> {
        let text = clean_dm(text)?;
        let id = rumor(to, &text, at).finalize_unsigned(from).id();
        Some(Self {
            id,
            from,
            to,
            at,
            text,
        })
    }

    /// The other one of the two, for the player `me`.
    pub fn peer(&self, me: &PublicKey) -> PublicKey {
        if self.from == *me { self.to } else { self.from }
    }

    /// Gift-wraps a message of `keys` to `receiver`: the other player, or the sender for its own copy.
    pub fn wrap(&self, keys: &Keys, receiver: PublicKey, now: Timestamp) -> Result<Event> {
        let mut rumor = rumor(self.to, &self.text, self.at).finalize_unsigned(keys.public_key());
        rumor.ensure_id();
        let seal = GiftWrapSealBuilder::new(rumor, receiver).finalize(keys)?;
        gift_wrap(seal, receiver, now, None)
    }

    /// Unwraps a gift wrap sent to `keys`. `Ok(None)`: not a message between two players, or one
    /// with nothing to show.
    pub fn unwrap(keys: &Keys, event: &Event) -> Result<Option<Self>> {
        let mut gift = UnwrappedGift::from_gift_wrap(keys, event)?;
        if gift.rumor.kind != Kind::PrivateDirectMessage {
            return Ok(None);
        }
        let me = keys.public_key();
        let others: HashSet<PublicKey> = gift
            .rumor
            .tags
            .public_keys()
            .chain([gift.sender])
            .filter(|pk| *pk != me)
            .collect();
        // more than one is a group, whose answers would have to go to all of it
        let [peer] = others.into_iter().collect::<Vec<_>>()[..] else {
            return Ok(None);
        };
        let Some(text) = clean_dm(&gift.rumor.content) else {
            return Ok(None);
        };
        Ok(Some(Self {
            id: gift.rumor.id(),
            from: gift.sender,
            to: if gift.sender == me { peer } else { me },
            at: gift.rumor.created_at.as_secs(),
            text,
        }))
    }
}

fn rumor(to: PublicKey, text: &str, at: u64) -> EventBuilder {
    EventBuilder::new(Kind::PrivateDirectMessage, text)
        .tag(Tag::public_key(to))
        .custom_created_at(Timestamp::from(at))
}

/// Other clients send lines; empty ones go, so that a message can't push the others out of view.
fn clean_dm(text: &str) -> Option<String> {
    let text = clean_lines(text);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let cut: String = lines.join("\n").trim().chars().take(DM_MAX).collect();
    let cut = cut.trim_end();
    (!cut.is_empty()).then(|| cut.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Body, Incoming, Message};

    const AT: u64 = 1_800_000_000;

    #[test]
    fn both_copies_are_the_same_message() {
        let [ann, bob, eve] = [(); 3].map(|()| Keys::generate());
        let dm = Dm::new(
            ann.public_key(),
            bob.public_key(),
            " well played \u{202E}",
            AT,
        )
        .unwrap();
        assert_eq!(dm.text, "well played");
        let now = Timestamp::now();
        for keys in [&bob, &ann] {
            let wrap = dm.wrap(&ann, keys.public_key(), now).unwrap();
            assert_ne!(wrap.pubkey, ann.public_key());
            assert_eq!(wrap.tags.expiration(), None);
            assert!(!wrap.content.contains("well played"));
            assert_eq!(Dm::unwrap(keys, &wrap).unwrap(), Some(dm.clone()));
            assert!(Dm::unwrap(&eve, &wrap).is_err());
            assert_eq!(Incoming::unwrap(keys, &wrap).unwrap(), None);
        }
        assert_eq!(dm.peer(&ann.public_key()), bob.public_key());
        assert_eq!(dm.peer(&bob.public_key()), ann.public_key());
    }

    #[test]
    fn groups_notes_to_self_and_room_messages_are_ignored() {
        let [ann, bob, cid] = [(); 3].map(|()| Keys::generate());
        let sent = |to: &[&Keys]| {
            let rumor = EventBuilder::new(Kind::PrivateDirectMessage, "hi")
                .tags(to.iter().map(|k| Tag::public_key(k.public_key())))
                .finalize_unsigned(ann.public_key());
            let seal = GiftWrapSealBuilder::new(rumor, to[0].public_key())
                .finalize(&ann)
                .unwrap();
            let wrap = gift_wrap(seal, to[0].public_key(), Timestamp::now(), None).unwrap();
            Dm::unwrap(to[0], &wrap).unwrap()
        };
        assert_eq!(sent(&[&bob]).unwrap().from, ann.public_key());
        assert_eq!(sent(&[&bob, &cid]), None);
        assert_eq!(sent(&[&ann]), None);

        let leave = Message::new("0123456789abcdef", Body::Leave { why: None });
        let wraps = leave
            .wrap(&ann, &[bob.public_key()], Timestamp::now())
            .unwrap();
        assert_eq!(Dm::unwrap(&bob, &wraps[0]).unwrap(), None);
    }

    #[test]
    fn text_is_cleaned_and_cut() {
        assert_eq!(clean_dm("a\r\n\n \n\tb\n\n").as_deref(), Some("a\n\tb"));
        assert_eq!(clean_dm(" \n\u{200B}"), None);
        let long = clean_dm(&"é".repeat(DM_MAX + 5)).unwrap();
        assert_eq!(long.chars().count(), DM_MAX);
    }
}
