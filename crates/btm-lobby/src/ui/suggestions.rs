//! What guests suggest, as lines of the chat that the host can accept or dismiss.

use btm_lobby::lobby::suggestions::{SuggestedItem, SuggestionMsg, SuggestionRow};
use btm_lobby::lobby::{Lobby, Msg};
use iced::widget::{column, container, row, text};
use iced::{Alignment, Element, Fill};
use lobby_core::PublicKey;
use lobby_core::mods::Digest;
use lobby_core::protocol::Suggestion;

use super::{map_facts, map_picture, mod_author, mod_title, person_link};
use crate::theme::{self, GAP, heading, small};

const PICTURE: f32 = 40.0;

pub fn card(lobby: &Lobby, from: PublicKey, r: SuggestionRow) -> Element<'static, Msg> {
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
    // None when the host can't accept it
    let (words, accepts) = match r.item {
        SuggestedItem::Map { name, problem } => {
            let info = lobby.map_info(&name);
            line = line.push(info.map(|m| map_picture(m, PICTURE)));
            let accepts = problem.is_none().then_some("Play this map");
            let words = column![says("suggests the map", name)]
                .push(
                    info.filter(|_| problem.is_none())
                        .map(|m| small(map_facts(m))),
                )
                .push(problem.map(|why| text(why).style(text::warning)));
            (words, accepts)
        }
        SuggestedItem::Mod {
            label,
            replaces,
            is_missing,
        } => {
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
            let missing = is_missing.then(|| small("You don't have it yet. Accept to install it."));
            let accepts = if is_missing {
                "Install and add"
            } else {
                "Add to the room"
            };
            (words.push(warning).push(missing), Some(accepts))
        }
    };
    line = line.push(words.spacing(2.0).width(Fill));
    if r.is_waiting {
        let accept = Msg::Suggestions(SuggestionMsg::Accept(r.what.clone()));
        let dismiss = Msg::Suggestions(SuggestionMsg::Dismiss(r.what));
        let tick = theme::tick(
            accepts.map(|_| accept),
            accepts.unwrap_or("You can't play this map"),
        );
        line = line.push(row![theme::cross(Some(dismiss), "Dismiss"), tick].spacing(GAP));
    } else if let Some(accepted) = r.accepted {
        line = line.push(if accepted {
            theme::tick(None, "Accepted")
        } else {
            theme::cross(None, "Dismissed")
        });
    }
    container(theme::panel(line, r.is_waiting))
        .padding([4.0, 0.0])
        .into()
}

pub fn suggest(d: Digest) -> Msg {
    Msg::Suggestions(SuggestionMsg::Make(Suggestion::Mod(d)))
}
