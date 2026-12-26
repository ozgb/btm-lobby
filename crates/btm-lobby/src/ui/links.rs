//! The window that warns before a link to a website opens.

use btm_lobby::lobby::links::{Link, LinkMsg};
use btm_lobby::lobby::{Lobby, Msg};
use iced::widget::text::Wrapping;
use iced::widget::{column, container, row, text};
use iced::{Alignment, Element, Fill};

use super::dialog;
use crate::theme::{self, GAP, NAME, PAD, button, gap, heading, quiet};

pub fn modal(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let close = |label| quiet(label).on_press(Msg::Link(LinkMsg::Close));
    let address = |s: String| {
        container(text(s).wrapping(Wrapping::Glyph))
            .padding(PAD)
            .width(Fill)
            .style(theme::note)
    };
    let card = match lobby.link()? {
        Link::Asking(url) => column![
            heading("Open an external site?", NAME),
            text(format!(
                "This link leads out of the lobby, to {}:",
                url.host_str().unwrap_or_default()
            ))
            .wrapping(Wrapping::WordOrGlyph),
            address(url.to_string()),
            text("The lobby doesn't check other sites. Open it only if you trust it.")
                .style(text::warning),
            row![
                close("Cancel"),
                gap(),
                quiet("Copy link").on_press(Msg::Link(LinkMsg::Copy)),
                button("Open in browser").on_press(Msg::Link(LinkMsg::Open)),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center),
        ],
        Link::Refused(to) => column![
            heading("This link can't be opened", NAME),
            text("The lobby opens only links to web addresses. This one leads to:"),
            address(to.clone()),
            close("Close"),
        ],
    };
    Some(dialog(card, Msg::Link(LinkMsg::Close)))
}
