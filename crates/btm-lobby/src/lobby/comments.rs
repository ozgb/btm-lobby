//! What players write under a mod or a mod pack, on its page, with the replies and votes (docs/DESIGN.md 7.13).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use lobby_core::comments::{
    COMMENT_MAX, CommentDetails, CommentList, CommentVote, ModComment, clean_comment,
};
use lobby_core::marks::{Subject, Vote};
use lobby_core::{EventId, PublicKey};

use super::marks::Count;
use super::mods::ModEffect;
use super::profile::Loaded;
use super::{Connection, Effect, Lobby};

/// What happens to the comments on a mod or a mod pack.
#[derive(Debug, Clone)]
pub enum CommentMsg {
    /// Asks the relays again.
    Reload,
    /// Text typed for a new comment.
    Draft(String),
    Post,
    /// Opens the field for a reply to a comment, or closes it.
    Reply(Option<EventId>),
    ReplyDraft(String),
    PostReply,
    /// Shows all replies to a comment.
    ShowReplies(EventId),
    /// Shows the comments of those who never opened the lobby, or folds them away.
    ShowOutsiders(bool),
    /// Votes on a comment, or takes the vote back.
    Vote(EventId, Option<Vote>),
    /// Asks whether to delete one of the player's own, or takes the question back.
    AskRemove(Option<EventId>),
    /// Deletes the one asked about.
    Remove,

    Read(Result<CommentList, String>),
    Details(CommentDetails),
    Posted(Result<ModComment, String>),
    Voted(Result<CommentVote, String>),
    Removed(EventId, Result<(), String>),
}

/// A reply being written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub to: EventId,
    pub draft: String,
}

/// The comments on one mod or mod pack.
#[derive(Debug)]
pub struct Thread {
    pub list: Loaded<CommentList>,
    pub draft: String,
    pub reply: Option<Reply>,
    /// The text being published, and what it replies to.
    sending: Option<(Option<EventId>, String)>,
    /// The comment the player is asked about.
    pub asked: Option<EventId>,
    /// The comments with all their replies shown.
    open: HashSet<EventId>,
    /// The comments of those who never opened the lobby are shown.
    pub show_outsiders: bool,
    /// The votes of others on each comment.
    votes: HashMap<EventId, HashMap<PublicKey, CommentVote>>,
    own_votes: HashMap<EventId, CommentVote>,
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
            reply: None,
            sending: None,
            asked: None,
            open: HashSet::new(),
            show_outsiders: false,
            votes: HashMap::new(),
            own_votes: HashMap::new(),
            posted: Vec::new(),
            removed: HashSet::new(),
        }
    }
}

impl Thread {
    pub fn shows_all_replies(&self, to: &EventId) -> bool {
        self.open.contains(to)
    }

    /// Adds what the relays said to what is known; not all of them may have answered.
    fn read(&mut self, mut list: CommentList) {
        if let Loaded::Ready(old) = &mut self.list
            && (list.more || !list.complete)
        {
            let have: HashSet<EventId> = list.comments.iter().map(|c| c.id).collect();
            let old = old.comments.drain(..).filter(|c| !have.contains(&c.id));
            list.comments.extend(old);
        }
        self.list = Loaded::Ready(list);
    }

    fn add_details(&mut self, d: CommentDetails, me: PublicKey) {
        if let Loaded::Ready(list) = &mut self.list {
            for c in d.parents {
                if !list.comments.iter().any(|have| have.id == c.id) {
                    list.comments.push(c);
                }
            }
        }
        self.removed.extend(d.removed);
        for v in d.votes {
            if v.by == me {
                self.keep_own_vote(v);
                continue;
            }
            let on = self.votes.entry(v.on).or_default();
            if on
                .get(&v.by)
                .is_none_or(|old| old.created_at < v.created_at)
            {
                on.insert(v.by, v);
            }
        }
    }

    fn keep_own_vote(&mut self, v: CommentVote) {
        let old = self.own_votes.get(&v.on);
        if old.is_none_or(|old| old.created_at <= v.created_at) {
            self.own_votes.insert(v.on, v);
        }
    }
}

/// A comment on the subject itself and all that was said below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Talk<'a> {
    pub id: EventId,
    /// `None` when it was deleted, the relays don't have it, or a blocked player wrote it.
    pub top: Option<&'a ModComment>,
    /// A blocked player wrote what the replies are below.
    pub is_top_blocked: bool,
    /// The oldest first, those to another reply among them.
    pub replies: Vec<&'a ModComment>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommentTally {
    pub up: Count,
    pub down: Count,
    /// The player's own vote.
    pub vote: Option<Vote>,
}

impl Lobby {
    /// The comments on a mod or a mod pack whose page has been opened.
    pub fn thread(&self, of: &Subject) -> Option<&Thread> {
        self.threads.get(of)
    }

    /// The comments and replies there are, in no order.
    pub fn comments(&self, of: &Subject) -> Vec<&ModComment> {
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
        all
    }

    /// Whether `c` is kept back because its author never opened the lobby.
    fn is_outsiders(&self, c: &ModComment) -> bool {
        self.is_outsider(&c.by) && c.by != c.of.author
    }

    /// How many comments and replies are shown.
    pub fn comment_count(&self, of: &Subject) -> usize {
        let talks = self.talks(of).into_iter();
        talks
            .map(|t| t.replies.len() + usize::from(t.top.is_some()))
            .sum()
    }

    /// The comments [`Self::talks`] leaves out because their authors never opened the lobby, the
    /// newest first.
    pub fn hidden_comments(&self, of: &Subject) -> Vec<&ModComment> {
        let talks = self.talks(of);
        let shown = talks.iter().flat_map(|t| t.top.iter().chain(&t.replies));
        let shown: HashSet<EventId> = shown.map(|c| c.id).collect();
        let mut hidden = self.comments(of);
        hidden.retain(|c| !self.is_blocked(&c.by) && !shown.contains(&c.id));
        hidden.sort_by_key(|c| (Reverse(c.created_at), c.id));
        hidden
    }

    /// The comments as they are shown: first those where the player, the subject's author or the
    /// player's circle said something, the newest first. Those of blocked players are left out, and
    /// those of players who never opened the lobby, unless someone else replied to them.
    pub fn talks(&self, of: &Subject) -> Vec<Talk<'_>> {
        let all = self.comments(of);
        let by_id: HashMap<EventId, &ModComment> = all.iter().map(|c| (c.id, *c)).collect();
        let mut talks: HashMap<EventId, Talk<'_>> = HashMap::new();
        let mut answered: HashSet<EventId> = HashSet::new();
        for c in all
            .iter()
            .filter(|c| !self.is_blocked(&c.by) && !self.is_outsiders(c))
        {
            let mut parent = c.parent;
            while let Some(p) = parent.filter(|p| answered.insert(*p)) {
                parent = by_id.get(&p).and_then(|c| c.parent);
            }
        }
        for c in &all {
            if self.is_outsiders(c) && !answered.contains(&c.id) {
                continue;
            }
            let id = top_of(&by_id, c);
            let talk = talks.entry(id).or_insert_with(|| Talk {
                id,
                top: by_id.get(&id).copied(),
                is_top_blocked: false,
                replies: Vec::new(),
            });
            if c.id != id {
                talk.replies.push(c);
            }
        }
        let known =
            |c: &ModComment| c.by == self.me || c.by == of.author || self.is_in_circle(&c.by);
        let mut talks: Vec<Talk<'_>> = talks.into_values().collect();
        for t in &mut talks {
            t.is_top_blocked = t.top.take_if(|c| self.is_blocked(&c.by)).is_some();
            t.replies.retain(|c| !self.is_blocked(&c.by));
            t.replies.sort_by_key(|c| (c.created_at, c.id));
        }
        talks.retain(|t| t.top.is_some() || !t.replies.is_empty());
        talks.sort_by_cached_key(|t| {
            let first = t.top.or(t.replies.first().copied());
            let strangers = !t.top.iter().chain(&t.replies).any(|c| known(c));
            (strangers, Reverse(first.map(|c| c.created_at)), t.id)
        });
        talks
    }

    /// The votes on a comment. Its author doesn't count.
    pub fn comment_tally(&self, c: &ModComment) -> CommentTally {
        let mut tally = CommentTally::default();
        let Some(t) = self.threads.get(&c.of) else {
            return tally;
        };
        tally.vote = t.own_votes.get(&c.id).and_then(|v| v.vote);
        let own = tally.vote.map(|v| (&self.me, v));
        let others = t.votes.get(&c.id).into_iter().flatten();
        let all = others.filter_map(|(by, v)| Some((by, v.vote?))).chain(own);
        for (by, vote) in all.filter(|(by, _)| **by != c.by) {
            let count = match vote {
                Vote::Up => &mut tally.up,
                Vote::Down => &mut tally.down,
            };
            count.all += 1;
            count.circle += usize::from(*by != self.me && self.is_in_circle(by));
        }
        tally
    }

    /// Whether the player can publish the comment they typed.
    pub fn can_comment(&self, of: &Subject) -> bool {
        let t = self.threads.get(of);
        t.is_some_and(|t| self.can_send(t, &t.draft))
    }

    /// Whether the player can publish the reply they typed.
    pub fn can_reply(&self, of: &Subject) -> bool {
        let t = self.threads.get(of);
        t.is_some_and(|t| {
            let draft = t.reply.as_ref().map(|r| &r.draft);
            draft.is_some_and(|d| self.can_send(t, d))
        })
    }

    fn can_send(&self, t: &Thread, draft: &str) -> bool {
        matches!(self.connection, Connection::Online(_))
            && t.sending.is_none()
            && !clean_comment(draft).is_empty()
    }

    /// Asks for the comments; what is known of them stays until the answer.
    pub(super) fn ask_comments(&mut self, of: Subject) -> Effect {
        let first = self.circle_first(&of);
        let t = self.threads.entry(of.clone()).or_default();
        if matches!(t.list, Loaded::Failed(_)) {
            t.list = Loaded::Asking;
        }
        Effect::Mods(ModEffect::Comments { of, first })
    }

    /// Whose comments are asked for by name: only so many are, so those that matter most first.
    fn circle_first(&self, of: &Subject) -> Vec<PublicKey> {
        let mut seen = HashSet::new();
        [self.me, of.author]
            .into_iter()
            .chain(self.follows.iter().copied())
            .chain(self.known_to_friends())
            .filter(|pk| seen.insert(*pk))
            .collect()
    }

    /// Publishes the typed comment, or the typed reply to `to`.
    fn send_comment(&mut self, of: Subject, to: Option<EventId>) -> Vec<Effect> {
        let parent = to.and_then(|id| self.comments(&of).into_iter().find(|c| c.id == id).cloned());
        if parent.is_none() && to.is_some() {
            return self.fail("The comment you reply to was deleted.");
        }
        let Some(t) = self.threads.get_mut(&of) else {
            return Vec::new();
        };
        let text = match (&t.reply, to) {
            (Some(r), Some(_)) => r.draft.clone(),
            _ => t.draft.clone(),
        };
        t.sending = Some((to, text.clone()));
        vec![Effect::Mods(ModEffect::Comment { of, parent, text })]
    }

    fn posted(&mut self, of: &Subject, c: ModComment) {
        let Some(t) = self.threads.get_mut(of) else {
            return;
        };
        // what the player has typed since stays
        match t.sending.take() {
            Some((None, sent)) if sent == t.draft => t.draft.clear(),
            Some((Some(to), draft)) => {
                t.reply.take_if(|r| r.to == to && r.draft == draft);
            }
            _ => {}
        }
        t.posted.push(c.clone());
        let by_id: HashMap<EventId, &ModComment> =
            self.comments(of).into_iter().map(|c| (c.id, c)).collect();
        let top = top_of(&by_id, &c);
        if let Some(t) = self.threads.get_mut(of) {
            t.open.insert(top);
        }
    }

    pub(super) fn update_comments(&mut self, of: Subject, msg: CommentMsg) -> Vec<Effect> {
        let online = matches!(self.connection, Connection::Online(_));
        let me = self.me;
        match msg {
            CommentMsg::Reload => return vec![self.ask_comments(of)],
            CommentMsg::Post => {
                if self.can_comment(&of) {
                    return self.send_comment(of, None);
                }
                return Vec::new();
            }
            CommentMsg::PostReply => {
                let reply = self.threads.get(&of).and_then(|t| t.reply.as_ref());
                if let Some(to) = reply.map(|r| r.to)
                    && self.can_reply(&of)
                {
                    return self.send_comment(of, Some(to));
                }
                return Vec::new();
            }
            CommentMsg::Posted(Ok(c)) => {
                self.posted(&of, c);
                return Vec::new();
            }
            CommentMsg::Vote(..) if !online => {
                return self.fail("Voting on a comment needs a relay connection.");
            }
            _ => {}
        }
        let Some(t) = self.threads.get_mut(&of) else {
            return Vec::new();
        };
        match msg {
            CommentMsg::Reload
            | CommentMsg::Post
            | CommentMsg::PostReply
            | CommentMsg::Posted(Ok(_)) => {}
            CommentMsg::Draft(s) => t.draft = cut(&s),
            CommentMsg::Reply(to) => {
                // what is typed goes along to another comment
                let draft = t.reply.take().map(|r| r.draft).unwrap_or_default();
                t.reply = to.map(|to| Reply { to, draft });
            }
            CommentMsg::ReplyDraft(s) => {
                if let Some(r) = &mut t.reply {
                    r.draft = cut(&s);
                }
            }
            CommentMsg::ShowReplies(to) => {
                t.open.insert(to);
            }
            CommentMsg::ShowOutsiders(on) => t.show_outsiders = on,
            CommentMsg::Vote(on, vote) => {
                let known = t.own_votes.get(&on).cloned();
                return vec![Effect::Mods(ModEffect::VoteComment {
                    of,
                    on,
                    vote,
                    known,
                })];
            }
            CommentMsg::Voted(Ok(v)) => t.keep_own_vote(v),
            CommentMsg::Voted(Err(e)) => return self.fail(&format!("Could not save that: {e}")),
            CommentMsg::AskRemove(id) => t.asked = id,
            CommentMsg::Remove => {
                if let Some(id) = t.asked.take() {
                    return vec![Effect::Mods(ModEffect::RemoveComment { of, id })];
                }
            }
            CommentMsg::Read(Ok(list)) => {
                t.read(list);
                let comments: Vec<ModComment> = self.comments(&of).into_iter().cloned().collect();
                let by = comments.iter().map(|c| c.by);
                let users = self.check_users(by.clone());
                let names = self.fetch_unknown_profiles(by);
                let mut fx: Vec<Effect> = names.into_iter().chain(users).collect();
                if !comments.is_empty() {
                    let first = self.circle_first(&of);
                    fx.push(Effect::Mods(ModEffect::CommentDetails {
                        of,
                        comments,
                        first,
                    }));
                }
                return fx;
            }
            CommentMsg::Details(d) => {
                let by: Vec<PublicKey> = d.parents.iter().map(|c| c.by).collect();
                t.add_details(d, me);
                let users = self.check_users(by.iter().copied());
                let names = self.fetch_unknown_profiles(by);
                return names.into_iter().chain(users).collect();
            }
            CommentMsg::Read(Err(e)) => {
                if matches!(t.list, Loaded::Ready(_)) {
                    return self.fail(&format!("Could not read the comments again: {e}"));
                }
                t.list = Loaded::Failed(e);
            }
            CommentMsg::Posted(Err(e)) => {
                t.sending = None;
                return self.fail(&format!("Could not publish the comment: {e}"));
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

fn cut(s: &str) -> String {
    s.chars().take(COMMENT_MAX).collect()
}

/// The comment on the subject itself that `c` is below, or the last one on the way that is missing.
/// It ends: an id is made from what it replies to, so replies can't go in a circle.
fn top_of(by_id: &HashMap<EventId, &ModComment>, c: &ModComment) -> EventId {
    let (mut id, mut parent) = (c.id, c.parent);
    while let Some(p) = parent {
        id = p;
        parent = by_id.get(&p).and_then(|c| c.parent);
    }
    id
}
