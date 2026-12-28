//! What guests suggest, for the host to accept or dismiss, below whatever page the host is on.

use btm_lobby::lobby::suggestions::{SuggestedItem, SuggestionMsg, SuggestionRow};
use btm_lobby::lobby::{Lobby, Msg};
use iced::widget::{column, row, space, text};
use iced::{Alignment, Element, Fill};
use lobby_core::mods::Digest;
use lobby_core::protocol::Suggestion;

use super::{map_facts, map_picture, mod_author, mod_title, person_link};
use crate::theme::{self, GAP, button, heading, quiet, small};

/// Suggestions shown at once, so that the room stays in view; the next moves up when one goes.
const SHOWN: usize = 3;
const SHOWN_NARROW: usize = 1;
const PICTURE: f32 = 40.0;

pub fn stack(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let rows = lobby.suggestion_rows();
    if rows.is_empty() {
        return space().into();
    }
    let shown = if narrow { SHOWN_NARROW } else { SHOWN };
    let more = rows.len().saturating_sub(shown);
    let mut cards = column![].spacing(GAP);
    for (i, r) in rows.into_iter().take(shown).enumerate() {
        cards = cards
            .push((i > 0).then(theme::faint_rule))
            .push(card(lobby, r, narrow));
    }
    if more > 0 {
        cards = cards.push(small(format!("and {more} more")));
    }
    theme::light(cards, narrow)
}

fn card(lobby: &Lobby, r: SuggestionRow, narrow: bool) -> Element<'static, Msg> {
    let who = r.by.first();
    let who = who.map(|pk| person_link(lobby.name_of(pk), theme::TEXT, *pk));
    let others = r.by.len().saturating_sub(1);
    let says = |what: &str, name: String| {
        let what = match others {
            0 => format!("suggests the {what}"),
            n => format!("and {n} more suggest the {what}"),
        };
        row![]
            .push(who)
            .push(small(what))
            .push(heading(name, theme::NAME))
            .spacing(GAP)
            .align_y(Alignment::Center)
            .wrap()
    };
    let mut line = row![].spacing(GAP * 2.0).align_y(Alignment::Center);
    let (words, can_accept) = match r.item {
        SuggestedItem::Map { name, problem } => {
            let info = lobby.map_info(&name);
            line = line.push(info.map(|m| map_picture(m, PICTURE)));
            let can = problem.is_none();
            let words = column![says("map", name)]
                .push(info.filter(|_| can).map(|m| small(map_facts(m))))
                .push(problem.map(|why| text(why).style(text::warning)));
            (words, can)
        }
        SuggestedItem::Mod { label, replaces } => {
            let words = column![says("mod", mod_title(&label)), mod_author(lobby, &label),];
            let warning = replaces.map(|old| {
                let old = mod_title(&old);
                let says =
                    format!("Takes the place of {old}, whose settings in the room are lost.");
                text(says).style(text::warning)
            });
            (words.push(warning), true)
        }
    };
    line = line.push(words.spacing(2.0).width(Fill));
    let actions = row![
        quiet("Dismiss").on_press(Msg::Suggestions(SuggestionMsg::Dismiss(r.what.clone()))),
        button("Accept")
            .style(button::accept)
            .on_press_maybe(can_accept.then_some(Msg::Suggestions(SuggestionMsg::Accept(r.what)))),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center);
    if narrow {
        return column![line, actions].spacing(4.0).into();
    }
    line.push(actions).into()
}

pub fn suggest(d: Digest) -> Msg {
    Msg::Suggestions(SuggestionMsg::Make(Suggestion::Mod(d)))
}
