//! What players write under a mod in public (DESIGN 7.13): NIP-22 comments on its listing.

use nostr::prelude::{
    Event, EventBuilder, EventId, FinalizeEvent, Keys, Kind, PublicKey, Tag, Timestamp,
};

use crate::error::{Error, Result};
use crate::marks::ModKey;
use crate::mods::MOD_LISTING_KIND;
use crate::text::clean_text;

/// The longest comment, in characters.
pub const COMMENT_MAX: usize = 1000;

/// A comment on a mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModComment {
    pub id: EventId,
    pub by: PublicKey,
    pub of: ModKey,
    pub created_at: u64,
    pub text: String,
}

/// The comments on a mod.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommentList {
    pub comments: Vec<ModComment>,
    /// Some were left out, or may have been.
    pub more: bool,
}

/// A comment as the lobby shows it: one paragraph, so that it can't pass for several.
pub fn clean_comment(s: &str) -> String {
    let words: Vec<&str> = s.split_whitespace().collect();
    // a word of hidden characters leaves two spaces
    let clean = clean_text(&words.join(" "), usize::MAX);
    let words: Vec<&str> = clean.split_whitespace().collect();
    clean_text(&words.join(" "), COMMENT_MAX)
}

impl ModComment {
    /// `None` for an event that isn't a comment on a mod itself, such as a reply to another
    /// comment.
    pub fn from_event(event: &Event) -> Option<Self> {
        if event.kind != Kind::Comment {
            return None;
        }
        let value = |name: &str| {
            let mut tags = event.tags.iter().map(|t| t.as_slice());
            tags.find(|t| t.len() > 1 && t[0] == name)
                .map(|t| t[1].as_str())
        };
        let on = value("a")?;
        if value("A") != Some(on) {
            return None;
        }
        let text = clean_comment(&event.content);
        (!text.is_empty()).then_some(Self {
            id: event.id,
            by: event.pubkey,
            of: ModKey::from_address(on)?,
            created_at: event.created_at.as_secs(),
            text,
        })
    }

    /// Signs a new comment.
    pub fn to_event(of: &ModKey, text: &str, keys: &Keys, at: Timestamp) -> Result<Event> {
        let text = clean_comment(text);
        if text.is_empty() {
            return Err(Error::Protocol("an empty comment".into()));
        }
        let (address, kind) = (of.address(), MOD_LISTING_KIND.to_string());
        let author = of.author.to_hex();
        let tags = [
            ("A", &address),
            ("K", &kind),
            ("P", &author),
            ("a", &address),
            ("k", &kind),
            ("p", &author),
        ];
        Ok(EventBuilder::new(Kind::Comment, text)
            .tags(tags.map(|(name, value)| Tag::custom(name, [value.as_str()])))
            .custom_created_at(at)
            .finalize(keys)?)
    }
}

/// Signs the request to delete one of the player's own comments (NIP-09).
pub(crate) fn removal(id: EventId, keys: &Keys) -> Result<Event> {
    let kind = Kind::Comment.as_u16().to_string();
    Ok(EventBuilder::new(Kind::EventDeletion, "")
        .tags([Tag::custom("e", [id.to_hex()]), Tag::custom("k", [kind])])
        .finalize(keys)?)
}

/// Whether `event` takes back `comment`: only its own author can.
pub(crate) fn removes(event: &Event, comment: &ModComment) -> bool {
    event.kind == Kind::EventDeletion
        && event.pubkey == comment.by
        && event.tags.event_ids().any(|id| id == comment.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(author: &Keys) -> ModKey {
        ModKey {
            author: author.public_key(),
            id: "keys".into(),
        }
    }

    #[test]
    fn a_comment_goes_there_and_back() {
        let (author, me) = (Keys::generate(), Keys::generate());
        let of = key(&author);
        for by in [&me, &author] {
            let e = ModComment::to_event(&of, " Good\n\nmod ", by, 7.into()).unwrap();
            let tags: Vec<&[String]> = e.tags.iter().map(|t| t.as_slice()).collect();
            let (address, author) = (of.address(), of.author.to_hex());
            assert_eq!(
                tags,
                [
                    ["A", &address],
                    ["K", "30778"],
                    ["P", &author],
                    ["a", &address],
                    ["k", "30778"],
                    ["p", &author]
                ]
            );
            let c = ModComment::from_event(&e).unwrap();
            assert_eq!((c.by, c.created_at), (by.public_key(), 7));
            assert_eq!((c.text.as_str(), c.of), ("Good mod", of.clone()));
        }
        assert!(ModComment::to_event(&of, " \u{202E}\n", &me, 7.into()).is_err());
    }

    #[test]
    fn a_reply_or_a_comment_on_something_else_is_passed_over() {
        let me = Keys::generate();
        let good = key(&me).address();
        let event = |tags: &[(&str, &str)]| {
            EventBuilder::new(Kind::Comment, "hi")
                .tags(tags.iter().map(|(n, v)| Tag::custom(*n, [*v])))
                .finalize(&me)
                .unwrap()
        };
        assert!(ModComment::from_event(&event(&[("A", &good), ("a", &good)])).is_some());
        let blog = good.replace("30778", "30023");
        let id = "0".repeat(64);
        for tags in [
            &[("A", good.as_str()), ("e", id.as_str())][..],
            &[("a", &good)],
            &[("A", &blog), ("a", &blog)],
            &[("A", &blog), ("a", &good)],
        ] {
            assert_eq!(ModComment::from_event(&event(tags)), None, "{tags:?}");
        }
    }

    #[test]
    fn a_comment_is_one_paragraph_within_its_limit() {
        assert_eq!(clean_comment("a\n\n\u{202E}b \u{200B} \t c\r\n"), "a b c");
        let long = "é ".repeat(COMMENT_MAX);
        assert!(clean_comment(&long).chars().count() <= COMMENT_MAX);
    }

    #[test]
    fn only_its_author_takes_a_comment_back() {
        let (me, other) = (Keys::generate(), Keys::generate());
        let of = key(&other);
        let comment = |by: &Keys| {
            let e = ModComment::to_event(&of, "hi", by, 7.into()).unwrap();
            ModComment::from_event(&e).unwrap()
        };
        let (mine, theirs) = (comment(&me), comment(&other));
        assert!(removes(&removal(mine.id, &me).unwrap(), &mine));
        assert!(!removes(&removal(mine.id, &me).unwrap(), &theirs));
        assert!(!removes(&removal(theirs.id, &me).unwrap(), &theirs));
    }
}
