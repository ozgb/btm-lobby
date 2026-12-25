//! The comments at the end of a mod's page. They are strangers' text: each is one plain paragraph
//! under the name of who wrote it, and its links can't be pressed.

use btm_lobby::lobby::comments::CommentMsg;
use btm_lobby::lobby::mods::ModMsg;
use btm_lobby::lobby::profile::Loaded;
use btm_lobby::lobby::{Lobby, Msg, short_npub};
use iced::widget::text::Wrapping;
use iced::widget::{column, row, text};
use iced::{Alignment, Element, Fill};
use lobby_core::client::COMMENTS_MAX;
use lobby_core::comments::{COMMENT_MAX, ModComment};
use lobby_core::marks::ModKey;

use super::profile::person_link;
use super::readme::days_ago;
use super::trust_badge;
use crate::theme::{self, GAP, PAD, TEXT, Tone, badge, button, quiet, small, text_input};

pub(super) fn section(lobby: &Lobby, of: ModKey, narrow: bool) -> Element<'static, Msg> {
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
    let hint = if thread.draft.chars().count() >= COMMENT_MAX {
        format!("A comment can have at most {COMMENT_MAX} characters.")
    } else {
        "Comments are public. The author's and those of your circle come first.".into()
    };
    let form = column![
        theme::section("Comments"),
        row![input.width(Fill), post]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center),
        small(hint),
    ]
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
    let all = lobby.comments(&of);
    if all.is_empty() && matches!(thread.list, Loaded::Ready(_)) {
        list = list.push(small("The relays asked know of none."));
    }
    for (i, c) in all.into_iter().enumerate() {
        list = list.push((i > 0).then(theme::faint_rule)).push(comment(
            lobby,
            c,
            thread.asked == Some(c.id),
        ));
    }
    if matches!(&thread.list, Loaded::Ready(l) if l.more) {
        list = list.push(small(format!(
            "At most {COMMENTS_MAX} are asked for, so some may be missing."
        )));
    }
    let gap = if narrow { PAD } else { PAD * 1.5 };
    column![theme::rule(), form, list].spacing(gap).into()
}

fn comment(lobby: &Lobby, c: &ModComment, asked: bool) -> Element<'static, Msg> {
    let act = |m| Msg::Mods(ModMsg::Comment(c.of.clone(), m));
    let mine = c.by == lobby.me();
    let mut who = row![person_link(lobby.person_label(&c.by), TEXT, c.by)]
        .spacing(GAP)
        .align_y(Alignment::Center);
    if lobby.profile_name(&c.by).is_some() && !mine {
        who = who.push(small(short_npub(&c.by)));
    }
    if c.by == c.of.author {
        who = who.push(theme::tag("author"));
    }
    if mine {
        who = who.push(badge("you", Tone::Good));
    } else if let Some(t) = lobby.trust(&c.by) {
        who = who.push(trust_badge(t));
    }
    who = who.push(small(days_ago(lobby.days_ago(c.created_at))));
    if asked {
        who = who
            .push(text("Delete this comment?"))
            .push(quiet("Delete").on_press(act(CommentMsg::Remove)))
            .push(quiet("Keep").on_press(act(CommentMsg::AskRemove(None))));
    } else if mine {
        who = who.push(quiet("Delete").on_press(act(CommentMsg::AskRemove(Some(c.id)))));
    }
    column![
        who.wrap(),
        text(c.text.clone()).wrapping(Wrapping::WordOrGlyph),
    ]
    .spacing(4.0)
    .into()
}
