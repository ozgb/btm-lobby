//! What players write under a mod or a mod pack in public (DESIGN 7.13): NIP-22 comments on its
//! listing.

use std::collections::BTreeMap;

use nostr::prelude::{
    Event, EventBuilder, EventId, FinalizeEvent, Keys, Kind, PublicKey, Tag, Timestamp,
};

use crate::error::{Error, Result};
use crate::marks::{Subject, Vote, mod_mark_kind};
use crate::text::clean_text;

/// The longest comment, in characters.
pub const COMMENT_MAX: usize = 1000;

/// A comment on a mod or a mod pack, or a reply to one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModComment {
    pub id: EventId,
    pub by: PublicKey,
    pub of: Subject,
    /// The comment it replies to.
    pub parent: Option<EventId>,
    pub created_at: u64,
    pub text: String,
}

/// A player's vote on a comment: one event for each player and comment, so nobody counts twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentVote {
    pub by: PublicKey,
    pub on: EventId,
    pub created_at: u64,
    /// `None` when it was taken back.
    pub vote: Option<Vote>,
}

/// The comments on a mod or a mod pack.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommentList {
    pub comments: Vec<ModComment>,
    /// Some were left out, or may have been.
    pub more: bool,
    /// Every relay sent all it was asked for.
    pub complete: bool,
}

/// What goes with these comments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommentDetails {
    /// What some of them reply to.
    pub parents: Vec<ModComment>,
    /// Those their author took back.
    pub removed: Vec<EventId>,
    /// The newest vote of each player on each of them.
    pub votes: Vec<CommentVote>,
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
    /// `None` for an event that isn't a comment on either or a reply to one.
    pub fn from_event(event: &Event) -> Option<Self> {
        if event.kind != Kind::Comment {
            return None;
        }
        let value = |name: &str| {
            let mut tags = event.tags.iter().map(|t| t.as_slice());
            tags.find(|t| t.len() > 1 && t[0] == name)
                .map(|t| t[1].as_str())
        };
        let on = value("A")?;
        let parent = match value("a") {
            Some(a) if a == on => None,
            Some(_) => return None,
            None if value("k") == Some(&Kind::Comment.as_u16().to_string()) => {
                Some(EventId::from_hex(value("e")?).ok()?)
            }
            None => return None,
        };
        let text = clean_comment(&event.content);
        (!text.is_empty()).then_some(Self {
            id: event.id,
            by: event.pubkey,
            of: Subject::from_address(on)?,
            parent,
            created_at: event.created_at.as_secs(),
            text,
        })
    }

    /// Signs a new comment, or a reply to `parent`.
    pub fn to_event(
        of: &Subject,
        parent: Option<&ModComment>,
        text: &str,
        keys: &Keys,
        at: Timestamp,
    ) -> Result<Event> {
        let text = clean_comment(text);
        if text.is_empty() {
            return Err(Error::Protocol("an empty comment".into()));
        }
        let (address, kind) = (of.address(), of.kind().to_string());
        let author = of.author.to_hex();
        let to = match parent {
            None => [
                ("a", address.clone()),
                ("k", kind.clone()),
                ("p", author.clone()),
            ],
            Some(c) => [
                ("e", c.id.to_hex()),
                ("k", Kind::Comment.as_u16().to_string()),
                ("p", c.by.to_hex()),
            ],
        };
        let root = [("A", address), ("K", kind), ("P", author)];
        let tags = root.into_iter().chain(to);
        Ok(EventBuilder::new(Kind::Comment, text)
            .tags(tags.map(|(name, value)| Tag::custom(name, [value])))
            .custom_created_at(at)
            .finalize(keys)?)
    }
}

impl CommentVote {
    /// `None` for an event that isn't a vote on a comment.
    pub fn from_event(event: &Event) -> Option<Self> {
        if event.kind != mod_mark_kind() {
            return None;
        }
        let id = event.tags.identifier()?;
        let on = EventId::from_hex(&id).ok()?;
        // only one spelling, or a player could vote more than once
        (on.to_hex() == *id).then_some(Self {
            by: event.pubkey,
            on,
            created_at: event.created_at.as_secs(),
            vote: Vote::said_in(event),
        })
    }

    pub fn to_event(&self, keys: &Keys) -> Result<Event> {
        let id = self.on.to_hex();
        let mut tags = vec![
            Tag::identifier(id.as_str()),
            Tag::custom("e", [id.as_str()]),
        ];
        tags.extend(self.vote.map(|v| Tag::custom("mark", [v.word()])));
        Ok(EventBuilder::new(mod_mark_kind(), "")
            .tags(tags)
            .custom_created_at(Timestamp::from(self.created_at))
            .finalize(keys)?)
    }

    /// The newest vote of each player on each comment.
    pub fn newest(votes: impl IntoIterator<Item = CommentVote>) -> Vec<CommentVote> {
        let mut newest: BTreeMap<(EventId, PublicKey), CommentVote> = BTreeMap::new();
        for v in votes {
            let old = newest.get(&(v.on, v.by));
            if old.is_none_or(|old| v.created_at > old.created_at) {
                newest.insert((v.on, v.by), v);
            }
        }
        newest.into_values().collect()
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
    use crate::marks::What;

    fn key(author: &Keys) -> Subject {
        Subject {
            what: What::Mod,
            author: author.public_key(),
            id: "keys".into(),
        }
    }

    #[test]
    fn a_comment_goes_there_and_back() {
        let (author, me) = (Keys::generate(), Keys::generate());
        let of = key(&author);
        for by in [&me, &author] {
            let e = ModComment::to_event(&of, None, " Good\n\nmod ", by, 7.into()).unwrap();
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
        let pack = Subject {
            what: What::Pack,
            ..of.clone()
        };
        let e = ModComment::to_event(&pack, None, "hi", &me, 7.into()).unwrap();
        assert!(e.tags.iter().any(|t| t.as_slice() == ["K", "30780"]));
        assert_eq!(ModComment::from_event(&e).unwrap().of, pack);
        assert!(ModComment::to_event(&of, None, " \u{202E}\n", &me, 7.into()).is_err());
    }

    #[test]
    fn a_comment_on_something_else_is_passed_over() {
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
            &[("A", &good), ("e", &id), ("k", "30778")],
            &[("A", &good), ("e", "no id"), ("k", "1111")],
            &[("a", &good)],
            &[("A", &blog), ("a", &blog)],
            &[("A", &blog), ("a", &good)],
        ] {
            assert_eq!(ModComment::from_event(&event(tags)), None, "{tags:?}");
        }
    }

    #[test]
    fn a_reply_names_the_comment_it_is_to() {
        let (author, me) = (Keys::generate(), Keys::generate());
        let of = key(&author);
        let read = |parent: Option<&ModComment>, by: &Keys| {
            let e = ModComment::to_event(&of, parent, "hi", by, 7.into()).unwrap();
            ModComment::from_event(&e).unwrap()
        };
        let top = read(None, &author);
        let reply = read(Some(&top), &me);
        let again = read(Some(&reply), &author);
        assert_eq!(top.parent, None);
        assert_eq!((reply.parent, &reply.of), (Some(top.id), &of));
        assert_eq!((again.parent, &again.of), (Some(reply.id), &of));
    }

    #[test]
    fn a_player_has_one_vote_on_a_comment() {
        let me = Keys::generate();
        let on = EventId::from_hex(&"ab".repeat(32)).unwrap();
        let vote = |vote, created_at| CommentVote {
            by: me.public_key(),
            on,
            created_at,
            vote,
        };
        for v in [None, Some(Vote::Up), Some(Vote::Down)] {
            let v = vote(v, 7);
            let e = v.to_event(&me).unwrap();
            assert_eq!(CommentVote::from_event(&e), Some(v));
            assert_eq!(crate::marks::ModMark::from_event(&e), None);
        }
        let other = EventBuilder::new(mod_mark_kind(), "")
            .tag(Tag::identifier("AB".repeat(32)))
            .finalize(&me)
            .unwrap();
        assert_eq!(CommentVote::from_event(&other), None, "another spelling");
        let (old, new) = (vote(Some(Vote::Up), 1), vote(None, 2));
        assert_eq!(CommentVote::newest([new.clone(), old]), [new]);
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
            let e = ModComment::to_event(&of, None, "hi", by, 7.into()).unwrap();
            ModComment::from_event(&e).unwrap()
        };
        let (mine, theirs) = (comment(&me), comment(&other));
        assert!(removes(&removal(mine.id, &me).unwrap(), &mine));
        assert!(!removes(&removal(mine.id, &me).unwrap(), &theirs));
        assert!(!removes(&removal(theirs.id, &me).unwrap(), &theirs));
    }
}
