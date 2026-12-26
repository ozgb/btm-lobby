//! The messages page: the conversations, and the open one.

use btm_lobby::lobby::dms::{Delivery, DmLine, DmMsg, TalkRow};
use btm_lobby::lobby::{Lobby, Msg};
use iced::widget::{column, container, row, scrollable, space, text};
use iced::{Alignment, Element, Fill};
use lobby_core::PublicKey;

use super::profile::{name_link, person_link};
use super::{NEVER_OPENED, trust_badge};
use crate::theme::{self, GAP, PAD, button, empty, quiet, small, strip, text_input};

pub const INPUT: &str = "dm-input";
/// The messages of the open conversation.
pub const TALK: &str = "dm-talk";
/// The list of conversations beside the open one.
const LIST: f32 = 260.0;
const LIKELY_SPAM: &str =
    "These messages were sent by users who've never opened the lobby - likely spam";
/// Between the text of a page and its scrollbar.
const BAR: f32 = 16.0;

fn act(m: DmMsg) -> Msg {
    Msg::Dms(m)
}

/// Opens the conversation with a player.
pub(super) fn message_button(pk: PublicKey) -> Element<'static, Msg> {
    quiet("Message").on_press(act(DmMsg::Open(pk))).into()
}

/// How long ago `at` was, in one unit.
fn ago(now: u64, at: u64) -> String {
    match now.saturating_sub(at) {
        0..60 => "now".into(),
        s @ 60..3600 => format!("{} min", s / 60),
        s @ 3600..86_400 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86_400),
    }
}

pub(super) fn messages(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let (contacts, requests) = lobby.dm_talks();
    let none = contacts.is_empty() && requests.is_empty();
    let failed = lobby.dm_history_failed().map(|why| {
        let says = row![
            text(format!("Older messages may be missing: {why}")).style(text::danger),
            quiet("Try again").on_press(act(DmMsg::Reload)),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center);
        strip(says.wrap(), narrow)
    });
    let page: Element<'_, Msg> = match lobby.open_talk() {
        Some(pk) if narrow => strip(talk(lobby, pk, narrow), narrow).height(Fill).into(),
        None if none => empty(
            "No messages yet",
            "Press Message beside a friend, or on anyone's profile, to write to them.",
            narrow,
        ),
        // The same shape with an empty list, so that the input keeps the focus when a first message
        // comes in.
        open => {
            let tabs = list_tabs(lobby, &requests);
            let shown = if lobby.shows_dm_requests() {
                list(lobby, requests, "No requests")
            } else {
                list(lobby, contacts, "No messages yet")
            };
            let rows = scrollable(container(shown).padding(iced::Padding::ZERO.right(BAR)));
            let list = column![tabs, rows.height(Fill)].spacing(GAP).height(Fill);
            if narrow {
                strip(list, narrow).height(Fill).into()
            } else {
                let beside = match open {
                    Some(pk) => talk(lobby, pk, narrow),
                    None => container(small("Choose a conversation."))
                        .padding([PAD, 0.0])
                        .into(),
                };
                let both = row![list.width(LIST), container(beside).width(Fill)];
                strip(both.spacing(GAP * 3.0), narrow).height(Fill).into()
            }
        }
    };
    // Its own place in the tree, so that the input keeps the focus when the line comes and goes.
    let above: Element<'_, Msg> = failed.map_or_else(|| space().into(), Into::into);
    column![above, container(page).height(Fill)]
        .height(Fill)
        .into()
}

/// Chooses between the conversations and the requests, with how many of these have something new,
/// without those folded away.
fn list_tabs(lobby: &Lobby, requests: &[TalkRow]) -> Element<'static, Msg> {
    let tab = |label: String, on: bool| {
        quiet(label)
            .style(button::tab(on == lobby.shows_dm_requests()))
            .on_press(act(DmMsg::ShowRequests(on)))
    };
    let new = requests
        .iter()
        .filter(|r| r.unread > 0 && !lobby.is_outsider(&r.peer));
    let label = match new.count() {
        0 => "Requests".into(),
        n => format!("Requests ({n})"),
    };
    row![tab("Messages".into(), false), tab(label, true)]
        .spacing(GAP * 2.0)
        .into()
}

fn list(lobby: &Lobby, talks: Vec<TalkRow>, none: &'static str) -> Element<'static, Msg> {
    let (outsiders, talks): (Vec<TalkRow>, Vec<TalkRow>) = talks
        .into_iter()
        .partition(|r| lobby.is_dm_request(&r.peer) && lobby.is_outsider(&r.peer));
    let mut col = column![].width(Fill);
    if talks.is_empty() {
        col = col.push(container(small(none)).padding([PAD, 0.0]));
    }
    for r in talks {
        col = col.push(talk_row(lobby, r));
    }
    if !outsiders.is_empty() {
        let shown = lobby.shows_outsider_dms();
        let label = if shown {
            "Hide these messages"
        } else {
            "Show hidden messages"
        };
        let about = column![quiet(label).on_press(act(DmMsg::ShowOutsiders(!shown)))]
            .push(shown.then(|| text(LIKELY_SPAM).style(text::warning)))
            .spacing(GAP);
        col = col.push(container(about).padding([PAD, 0.0]));
        for r in outsiders.into_iter().filter(|_| shown) {
            col = col.push(talk_row(lobby, r));
        }
    }
    col.into()
}

fn talk_row(lobby: &Lobby, r: TalkRow) -> Element<'static, Msg> {
    let open = lobby.open_talk() == Some(r.peer);
    let first = r.last.text.lines().next().unwrap_or_default();
    let last = if r.last.from == r.peer {
        first.to_string()
    } else {
        format!("You: {first}")
    };
    let one_line = |t: iced::widget::Text<'static>| {
        container(t.wrapping(text::Wrapping::None))
            .width(Fill)
            .clip(true)
    };
    let name = text(r.label).size(theme::TEXT);
    let new = (r.unread > 0).then(|| text(format!("{} new", r.unread)).style(text::success));
    let lines = column![
        row![one_line(name)]
            .push(new)
            .push(small(ago(lobby.now(), r.last.at)))
            .spacing(GAP),
        one_line(small(last)),
    ]
    .spacing(2.0);
    button(lines)
        .padding([GAP, 0.0])
        .width(Fill)
        .style(move |theme, status| {
            let lit = open && status == button::Status::Active;
            button::row(theme, if lit { button::Status::Hovered } else { status })
        })
        .on_press(act(DmMsg::Open(r.peer)))
        .into()
}

fn talk(lobby: &Lobby, pk: PublicKey, narrow: bool) -> Element<'_, Msg> {
    let name = container(name_link(lobby.person_label(&pk), theme::NAME, pk)).clip(true);
    let mut top = row![name].spacing(GAP * 2.0).align_y(Alignment::Center);
    match lobby.trust(&pk) {
        Some(t) => top = top.push(trust_badge(t)),
        None => top = top.push(small("You don't follow them.")),
    }
    top = top.push(lobby.never_opened(&pk).then(|| small(NEVER_OPENED)));
    let close = quiet(if narrow { "Back" } else { "Close" }).on_press(act(DmMsg::Close));
    let top = row![container(top.wrap()).width(Fill), close]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);

    let mut lines = column![]
        .spacing(GAP)
        .padding(iced::Padding::ZERO.right(BAR))
        .width(Fill);
    let talk = lobby.talk(&pk);
    if talk.is_empty() {
        lines = lines.push(small("Only the two of you can read what you write here."));
    }
    for l in talk {
        lines = lines.push(line(lobby, l));
    }
    // Always in the tree, so that the input keeps the focus when the request is answered.
    let request: Element<'_, Msg> = if lobby.is_dm_request(&pk) {
        let says = "This is a request: you aren't friends. Answer to move it to your messages.";
        row![
            small(says).width(Fill),
            quiet("Block").on_press(Msg::Block(pk))
        ]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center)
        .into()
    } else {
        space().into()
    };
    let can = lobby.can_send_dm().then(|| act(DmMsg::Send));
    let input = row![
        text_input("Write a message", lobby.dm_input())
            .id(INPUT)
            .on_input(|v| act(DmMsg::Input(v)))
            .on_submit_maybe(can.clone()),
        button("Send").on_press_maybe(can),
    ]
    .spacing(PAD);
    column![
        top,
        scrollable(lines)
            .id(TALK)
            .anchor_bottom()
            .width(Fill)
            .height(Fill),
        request,
        input
    ]
    .spacing(PAD)
    .padding(iced::Padding::ZERO.bottom(PAD))
    .height(Fill)
    .into()
}

fn line<'a>(lobby: &Lobby, l: &'a DmLine) -> Element<'a, Msg> {
    let who = format!("{}:", lobby.person_label(&l.dm.from));
    let when = match &l.delivery {
        Delivery::Done => ago(lobby.now(), l.dm.at),
        Delivery::Sending => "sending…".into(),
        Delivery::Failed(_) => String::new(),
    };
    let said = row![
        person_link(who, theme::TEXT, l.dm.from),
        text(&l.dm.text)
            .width(Fill)
            .wrapping(text::Wrapping::WordOrGlyph),
        small(when),
    ]
    .spacing(GAP);
    let Delivery::Failed(why) = &l.delivery else {
        return said.into();
    };
    let again = lobby.can_send_dm().then(|| act(DmMsg::Retry(l.dm.id)));
    column![
        said,
        row![
            text(format!("Not sent: {why}")).style(text::danger),
            quiet("Send again").on_press_maybe(again),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center)
        .wrap(),
    ]
    .into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_have_one_unit() {
        let ago = |s: u64| super::ago(100_000_000, 100_000_000 - s);
        assert_eq!(
            [ago(59), ago(60), ago(7200), ago(200_000)],
            ["now", "1 min", "2 h", "2 d"]
        );
        assert_eq!(super::ago(5, 9), "now", "a clock ahead of ours");
    }
}
