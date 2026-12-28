//! What guests suggest, as lines of the chat that the host can accept or dismiss.

use btm_lobby::lobby::suggestions::{SuggestedItem, SuggestionMsg, SuggestionRow};
use btm_lobby::lobby::{Lobby, Msg};
use iced::widget::{column, row, text};
use iced::{Alignment, Element, Fill};
use lobby_core::PublicKey;
use lobby_core::mods::Digest;
use lobby_core::protocol::Suggestion;

use super::{map_facts, map_picture, mod_author, mod_title, person_link};
use crate::theme::{self, GAP, button, heading, quiet, small};

const PICTURE: f32 = 40.0;

pub fn card(
    lobby: &Lobby,
    from: PublicKey,
    r: SuggestionRow,
    narrow: bool,
) -> Element<'static, Msg> {
    let says = |what: &'static str, name: String| {
        row![
            person_link(lobby.name_of(&from), theme::TEXT, from),
            small(what),
            heading(name, theme::NAME),
        ]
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
            let words = column![says("suggests the map", name)]
                .push(info.filter(|_| can).map(|m| small(map_facts(m))))
                .push(problem.map(|why| text(why).style(text::warning)));
            (words, can)
        }
        SuggestedItem::Mod { label, replaces } => {
            let words = column![
                says("suggests the mod", mod_title(&label)),
                mod_author(lobby, &label),
            ];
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
    if !r.is_waiting {
        return line.into();
    }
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
