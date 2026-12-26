//! The nsec: the warning to back it up, its row in the settings and the window that shows it.

use btm_lobby::lobby::backup::{Backup, BackupMsg};
use btm_lobby::lobby::{Lobby, Msg, Tab};
use iced::widget::{column, container, mouse_area, opaque, row, scrollable, text};
use iced::{Alignment, Color, Element, Fill};

use crate::theme::{self, GAP, NAME, PAD, button, gap, heading, quiet, small};

const WINDOW: f32 = 520.0;

pub fn banner(lobby: &Lobby, narrow: bool) -> Option<Element<'_, Msg>> {
    let says = || {
        row![
            text("Back up your nsec: without it, a lost account can't be recovered.")
                .style(text::warning)
                .width(Fill),
            quiet("Open Settings").on_press(Msg::Tab(Tab::Settings)),
        ]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center)
    };
    lobby.warns_of_backup().then(|| theme::news(says(), narrow))
}

pub fn field<'a>(narrow: bool) -> Element<'a, Msg> {
    let hidden = row![
        text("nsec1••••••••••••").width(Fill),
        quiet("Back up nsec").on_press(Msg::Backup(BackupMsg::Open)),
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center);
    theme::field("Your nsec", "The key to your account", hidden, narrow)
}

/// The window about the nsec, over everything else.
pub fn modal(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let close = |label| quiet(label).on_press(Msg::Backup(BackupMsg::Close));
    let card = match lobby.backup()? {
        Backup::About => column![
            heading("Back up your nsec", NAME),
            text("Your nsec is the secret key to your account. It is what proves that you are you, to your friends and in every room."),
            text("If you lose your nsec, you lose your account. Nobody can reset it or get it back for you.")
                .style(text::warning),
            text("Keep a copy somewhere safe, such as a password manager or a password-protected file."),
            text("Never give it to anyone: whoever has it can act as you."),
            row![
                close("Close"),
                gap(),
                button("View nsec").on_press(Msg::Backup(BackupMsg::View)),
            ]
            .align_y(Alignment::Center),
        ],
        Backup::Shown(nsec) => column![
            heading("Your nsec", NAME),
            container(text(nsec.as_str()).wrapping(text::Wrapping::Glyph))
                .padding(PAD)
                .width(Fill)
                .style(theme::note),
            small("Keep it somewhere safe, and never give it to anyone."),
            row![
                close("Done"),
                gap(),
                button("Copy nsec").on_press(Msg::Backup(BackupMsg::Copy)),
            ]
            .align_y(Alignment::Center),
        ],
    };
    let card = container(scrollable(card.spacing(PAD).padding(PAD * 2.0)))
        .max_width(WINDOW)
        .style(theme::note);
    let behind = container(opaque(card))
        .padding(PAD)
        .center(Fill)
        .style(|_| {
            container::background(Color {
                a: 0.7,
                ..Color::BLACK
            })
        });
    Some(opaque(
        mouse_area(behind).on_press(Msg::Backup(BackupMsg::Close)),
    ))
}
