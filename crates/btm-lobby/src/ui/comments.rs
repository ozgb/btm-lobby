//! The comments at the end of a mod's page. They are strangers' text: each is one plain paragraph
//! under the name of who wrote it, and its links can't be pressed.

use btm_lobby::lobby::comments::{CommentMsg, Reply, Talk, Thread};
use btm_lobby::lobby::marks::Count;
use btm_lobby::lobby::mods::ModMsg;
use btm_lobby::lobby::profile::Loaded;
use btm_lobby::lobby::{Lobby, Msg, short_npub};
use iced::widget::text::Wrapping;
use iced::widget::{column, container, row, text};
use iced::{Alignment, Element, Fill, Padding};
use lobby_core::PublicKey;
use lobby_core::client::COMMENTS_MAX;
use lobby_core::comments::{COMMENT_MAX, ModComment};
use lobby_core::marks::{Subject, Vote, What};

use super::profile::person_link;
use super::readme::days_ago;
use super::{NEVER_OPENED, reply_input, trust_badge};
use crate::theme::{self, GAP, PAD, TEXT, Tone, badge, button, quiet, small, text_input};

/// How many replies to a comment are shown at first, so that a flood of them doesn't push the
/// other comments away.
const REPLIES_SHOWN: usize = 3;

const LIKELY_SPAM: &str =
    "These comments were left by users who've never opened the lobby - likely spam";

/// The votes on a mod or a mod pack, with how many comments it has. `None` until the relays have
/// been asked.
pub(super) fn feedback(lobby: &Lobby, of: &Subject) -> Option<Element<'static, Msg>> {
    let t = lobby.tally(of)?;
    let all = |count: Count, vote| {
        let own = t.vote == Some(vote);
        let change = if own { None } else { Some(vote) };
        let press = (of.author != lobby.me()).then(|| Msg::Mods(ModMsg::Vote(of.clone(), change)));
        theme::vote(vote, count.all.to_string(), own, press)
    };
    let read = matches!(lobby.thread(of).map(|t| &t.list), Some(Loaded::Ready(_)));
    let everyone = row![all(t.up, Vote::Up), all(t.down, Vote::Down)]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    let line = row![everyone]
        .push(theme::circle_votes(t.up.circle, t.down.circle))
        .push(read.then(|| theme::comment_count(lobby.comment_count(of))))
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center);
    Some(line.wrap().into())
}

pub(super) fn section(lobby: &Lobby, of: Subject, narrow: bool) -> Element<'static, Msg> {
    let Some(thread) = lobby.thread(&of) else {
        return column![].into();
    };
    let act = |m| Msg::Mods(ModMsg::Comment(of.clone(), m));
    let can_post = lobby.can_comment(&of);
    let to = of.clone();
    let input = text_input("Write a comment", &thread.draft)
        .on_input(move |s| Msg::Mods(ModMsg::Comment(to.clone(), CommentMsg::Draft(s))))
        .on_submit_maybe(can_post.then(|| act(CommentMsg::Post)));
    let post = button("Post").on_press_maybe(can_post.then(|| act(CommentMsg::Post)));
    let is_long = thread.draft.chars().count() >= COMMENT_MAX;
    let form = column![
        theme::section("Comments"),
        row![input.width(Fill), post]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center),
    ]
    .push(is_long.then(|| small(too_long())))
    .spacing(GAP);

    let mut list = column![].spacing(PAD);
    match &thread.list {
        Loaded::Asking => list = list.push(small("Asking the relays for comments…")),
        Loaded::Failed(e) => {
            let again = quiet("Try again").on_press(act(CommentMsg::Reload));
            let says = text(format!("Could not read the comments: {e}")).style(text::danger);
            let line = row![says, again].spacing(GAP).align_y(Alignment::Center);
            list = list.push(line.wrap());
        }
        Loaded::Ready(_) => {}
    }
    let talks = lobby.talks(&of);
    let hidden = lobby.hidden_comments(&of);
    if talks.is_empty() && hidden.is_empty() && matches!(thread.list, Loaded::Ready(_)) {
        list = list.push(small("The relays asked know of none."));
    }
    for (i, t) in talks.into_iter().enumerate() {
        list = list
            .push((i > 0).then(theme::faint_rule))
            .push(talk(lobby, thread, &of, t, narrow));
    }
    if !hidden.is_empty() {
        let shown = thread.show_outsiders;
        let label = if shown {
            "Hide these comments"
        } else {
            "Show hidden comments"
        };
        list = list.push(quiet(label).on_press(act(CommentMsg::ShowOutsiders(!shown))));
        if shown {
            list = list.push(text(LIKELY_SPAM).style(text::warning));
            let all = lobby.comments(&of);
            for (i, c) in hidden.into_iter().enumerate() {
                let to = c.parent.and_then(|p| all.iter().find(|a| a.id == p));
                list = list.push((i > 0).then(theme::faint_rule)).push(comment(
                    lobby,
                    thread,
                    c,
                    to.map(|a| a.by),
                ));
            }
        }
    }
    if matches!(&thread.list, Loaded::Ready(l) if l.more) {
        list = list.push(small(format!(
            "Some may be missing: at most {COMMENTS_MAX} are read, and a relay may not have sent all."
        )));
    }
    let gap = if narrow { PAD } else { PAD * 1.5 };
    column![theme::rule(), form, list].spacing(gap).into()
}

/// A comment and, further in, its replies.
fn talk(
    lobby: &Lobby,
    thread: &Thread,
    of: &Subject,
    t: Talk<'_>,
    narrow: bool,
) -> Element<'static, Msg> {
    let mut col = column![match t.top {
        Some(c) => comment(lobby, thread, c, None),
        None if t.is_top_blocked => small("You blocked the player who wrote this comment.").into(),
        None => small("This comment was deleted, or the relays asked don't have it.").into(),
    }]
    .spacing(GAP * 2.0);
    let all = t.replies.len();
    let shown = if thread.shows_all_replies(&t.id) {
        all
    } else {
        all.min(REPLIES_SHOWN)
    };
    let mut replies = column![].spacing(GAP * 2.0);
    for c in &t.replies[..shown] {
        let to = c.parent.filter(|p| *p != t.id);
        let to = to.and_then(|p| t.replies.iter().find(|r| r.id == p));
        replies = replies.push(comment(lobby, thread, c, to.map(|r| r.by)));
    }
    if shown < all {
        let open = Msg::Mods(ModMsg::Comment(of.clone(), CommentMsg::ShowReplies(t.id)));
        replies = replies.push(quiet(format!("Show all {all} replies")).on_press(open));
    }
    if all > 0 {
        let inset = if narrow { PAD } else { PAD * 2.0 };
        col = col.push(container(replies).padding(Padding::ZERO.left(inset)));
    }
    col.into()
}

/// One comment. `to` wrote the reply it answers, when it isn't to the comment above them all.
fn comment(
    lobby: &Lobby,
    thread: &Thread,
    c: &ModComment,
    to: Option<PublicKey>,
) -> Element<'static, Msg> {
    let act = |m| Msg::Mods(ModMsg::Comment(c.of.clone(), m));
    let mine = c.by == lobby.me();
    let mut who = row![person_link(lobby.person_label(&c.by), TEXT, c.by)]
        .spacing(GAP)
        .align_y(Alignment::Center);
    if c.by == c.of.author {
        let (mark, says) = match c.of.what {
            What::Mod => ("MA", "Mod Author"),
            What::Pack => ("PA", "Pack Author"),
        };
        who = who.push(theme::hint(theme::tag(mark), says));
    }
    if lobby.profile_name(&c.by).is_some() && !mine {
        who = who.push(small(short_npub(&c.by)));
    }
    if mine {
        who = who.push(badge("you", Tone::Good));
    } else if let Some(t) = lobby.trust(&c.by) {
        who = who.push(trust_badge(t));
    }
    if lobby.never_opened(&c.by) {
        who = who.push(theme::hint(theme::tag("not a lobby user"), NEVER_OPENED));
    }
    if let Some(to) = to {
        who = who
            .push(small("to"))
            .push(person_link(lobby.person_label(&to), TEXT, to));
    }
    who = who.push(small(days_ago(lobby.days_ago(c.created_at))));

    let tally = lobby.comment_tally(c);
    let vote = |n: Count, vote: Vote| {
        let own = tally.vote == Some(vote);
        let change = if own { None } else { Some(vote) };
        let press = (!mine).then(|| act(CommentMsg::Vote(c.id, change)));
        theme::vote(vote, n.all.to_string(), own, press)
    };
    let mut actions = row![vote(tally.up, Vote::Up), vote(tally.down, Vote::Down)]
        .push(theme::circle_votes(tally.up.circle, tally.down.circle))
        .push(quiet("Reply").on_press(act(CommentMsg::Reply(Some(c.id)))))
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    if thread.asked == Some(c.id) {
        actions = actions
            .push(text("Delete this comment?"))
            .push(quiet("Delete").on_press(act(CommentMsg::Remove)))
            .push(quiet("Keep").on_press(act(CommentMsg::AskRemove(None))));
    } else if mine {
        actions = actions.push(quiet("Delete").on_press(act(CommentMsg::AskRemove(Some(c.id)))));
    }
    let reply = thread.reply.as_ref().filter(|r| r.to == c.id);
    column![
        who.wrap(),
        text(c.text.clone()).wrapping(Wrapping::WordOrGlyph),
        actions.wrap(),
    ]
    .push(reply.map(|r| reply_form(lobby, &c.of, r)))
    .spacing(4.0)
    .into()
}

fn reply_form(lobby: &Lobby, of: &Subject, r: &Reply) -> Element<'static, Msg> {
    let act = |m| Msg::Mods(ModMsg::Comment(of.clone(), m));
    let can_post = lobby.can_reply(of);
    let to = of.clone();
    let input = text_input("Write a reply", &r.draft)
        .id(reply_input(of))
        .on_input(move |s| Msg::Mods(ModMsg::Comment(to.clone(), CommentMsg::ReplyDraft(s))))
        .on_submit_maybe(can_post.then(|| act(CommentMsg::PostReply)));
    let limit = (r.draft.chars().count() >= COMMENT_MAX).then(|| small(too_long()));
    column![
        row![
            input.width(Fill),
            button("Reply").on_press_maybe(can_post.then(|| act(CommentMsg::PostReply))),
            quiet("Cancel").on_press(act(CommentMsg::Reply(None))),
        ]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center)
    ]
    .push(limit)
    .spacing(4.0)
    .into()
}

fn too_long() -> String {
    format!("A comment can have at most {COMMENT_MAX} characters.")
}
