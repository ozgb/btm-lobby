//! What players write under a mod, on its page (docs/DESIGN.md 7.13).

use std::cmp::Reverse;
use std::collections::HashSet;

use lobby_core::comments::{COMMENT_MAX, CommentList, ModComment, clean_comment};
use lobby_core::marks::ModKey;
use lobby_core::{EventId, PublicKey};

use super::mods::ModEffect;
use super::profile::Loaded;
use super::{Connection, Effect, Lobby};

/// What happens to the comments on a mod.
#[derive(Debug, Clone)]
pub enum CommentMsg {
    /// Asks the relays again.
    Reload,
    /// Text typed for a new comment.
    Draft(String),
    Post,
    /// Asks whether to delete one of the player's own, or takes the question back.
    AskRemove(Option<EventId>),
    /// Deletes the one asked about.
    Remove,

    Read(Result<CommentList, String>),
    Posted(Result<ModComment, String>),
    Removed(EventId, Result<(), String>),
}

/// The comments on one mod.
#[derive(Debug)]
pub struct Thread {
    pub list: Loaded<CommentList>,
    pub draft: String,
    /// The text being published.
    sending: Option<String>,
    /// The comment the player is asked about.
    pub asked: Option<EventId>,
    /// Those the player wrote and deleted since the start, which a relay may not have passed on
    /// yet.
    posted: Vec<ModComment>,
    removed: HashSet<EventId>,
}

impl Default for Thread {
    fn default() -> Self {
        Self {
            list: Loaded::Asking,
            draft: String::new(),
            sending: None,
            asked: None,
            posted: Vec::new(),
            removed: HashSet::new(),
        }
    }
}

impl Lobby {
    /// The comments on a mod whose page has been opened.
    pub fn thread(&self, of: &ModKey) -> Option<&Thread> {
        self.threads.get(of)
    }

    /// The comments to show, those by its author and the player's circle first.
    pub fn comments(&self, of: &ModKey) -> Vec<&ModComment> {
        let Some(t) = self.threads.get(of) else {
            return Vec::new();
        };
        let read = match &t.list {
            Loaded::Ready(l) => &l.comments[..],
            _ => &[],
        };
        let new = t.posted.iter();
        let new = new.filter(|c| !read.iter().any(|r| r.id == c.id));
        let mut all: Vec<&ModComment> = read.iter().chain(new).collect();
        all.retain(|c| !t.removed.contains(&c.id));
        all.sort_by_key(|c| {
            let known = c.by == self.me || c.by == of.author || self.is_in_circle(&c.by);
            (!known, Reverse(c.created_at), c.id)
        });
        all
    }

    /// Whether the player can publish what they typed.
    pub fn can_comment(&self, of: &ModKey) -> bool {
        matches!(self.connection, Connection::Online(_))
            && self
                .threads
                .get(of)
                .is_some_and(|t| t.sending.is_none() && !clean_comment(&t.draft).is_empty())
    }

    /// Asks for the comments on a mod; what is known of them stays until the answer.
    pub(super) fn ask_comments(&mut self, of: ModKey) -> Effect {
        let first = self.circle_first(&of);
        let t = self.threads.entry(of.clone()).or_default();
        if matches!(t.list, Loaded::Failed(_)) {
            t.list = Loaded::Asking;
        }
        Effect::Mods(ModEffect::Comments { of, first })
    }

    /// Whose comments are asked for by name: only so many are, so those that matter most first.
    fn circle_first(&self, of: &ModKey) -> Vec<PublicKey> {
        let mut seen = HashSet::new();
        [self.me, of.author]
            .into_iter()
            .chain(self.follows.iter().copied())
            .chain(self.known_to_friends())
            .filter(|pk| seen.insert(*pk))
            .collect()
    }

    pub(super) fn update_comments(&mut self, of: ModKey, msg: CommentMsg) -> Vec<Effect> {
        if matches!(msg, CommentMsg::Reload) {
            return vec![self.ask_comments(of)];
        }
        let can_post = self.can_comment(&of);
        let Some(t) = self.threads.get_mut(&of) else {
            return Vec::new();
        };
        match msg {
            CommentMsg::Reload => {}
            CommentMsg::Draft(s) => t.draft = s.chars().take(COMMENT_MAX).collect(),
            CommentMsg::Post if can_post => {
                let text = t.draft.clone();
                t.sending = Some(text.clone());
                return vec![Effect::Mods(ModEffect::Comment { of, text })];
            }
            CommentMsg::Post => {}
            CommentMsg::AskRemove(id) => t.asked = id,
            CommentMsg::Remove => {
                if let Some(id) = t.asked.take() {
                    return vec![Effect::Mods(ModEffect::RemoveComment { of, id })];
                }
            }
            CommentMsg::Read(Ok(list)) => {
                let by: Vec<PublicKey> = list.comments.iter().map(|c| c.by).collect();
                t.list = Loaded::Ready(list);
                return self.fetch_unknown_profiles(by).into_iter().collect();
            }
            CommentMsg::Read(Err(e)) => {
                if matches!(t.list, Loaded::Ready(_)) {
                    return self.fail(&format!("Could not read the comments again: {e}"));
                }
                t.list = Loaded::Failed(e);
            }
            CommentMsg::Posted(result) => {
                let sent = t.sending.take();
                match result {
                    Ok(c) => {
                        // unless the player has typed on since
                        if sent.as_ref() == Some(&t.draft) {
                            t.draft.clear();
                        }
                        t.posted.push(c);
                    }
                    Err(e) => return self.fail(&format!("Could not publish the comment: {e}")),
                }
            }
            CommentMsg::Removed(id, Ok(())) => {
                t.removed.insert(id);
            }
            CommentMsg::Removed(_, Err(e)) => {
                return self.fail(&format!("Could not delete the comment: {e}"));
            }
        }
        Vec::new()
    }
}
