//! The nsec: the warning to backup, its row in the settings and the window that shows it.

use btm_lobby::lobby::backup::{Backup, BackupMsg, ImportForm};
use btm_lobby::lobby::{Lobby, Msg, Page, Tab};
use iced::widget::{column, container, mouse_area, opaque, row, scrollable, text};
use iced::{Alignment, Color, Element, Fill};

use crate::theme::{self, GAP, NAME, PAD, button, gap, heading, quiet, small, text_input};

const WINDOW: f32 = 520.0;
pub const INPUT: &str = "nsec-input";

pub fn banner(lobby: &Lobby, narrow: bool) -> Option<Element<'_, Msg>> {
    let says = || {
        row![
            text("Backup your nsec: without it, a lost account can't be recovered.")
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
        import_button(),
        quiet("Backup nsec").on_press(Msg::Backup(BackupMsg::Open)),
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center);
    theme::field("Your nsec", "The key to your account", hidden, narrow)
}

fn import_button<'a>() -> Element<'a, Msg> {
    quiet("Import nsec")
        .on_press(Msg::Backup(BackupMsg::OpenImport))
        .into()
}

/// The offer on the first-run page to go on with an account the player has.
pub fn setup_field<'a>(narrow: bool) -> Element<'a, Msg> {
    let offer = row![
        text("You get a new account. Have one already, from another computer or a Nostr app?")
            .width(Fill),
        import_button(),
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center);
    theme::field("Your account", "", offer, narrow)
}

fn import<'a>(lobby: &'a Lobby, f: &'a ImportForm) -> iced::widget::Column<'a, Msg> {
    let refusal = lobby.import_refusal();
    let can = f.can_import() && refusal.is_none();
    let go = can.then_some(Msg::Backup(BackupMsg::Import));
    let on_input = (!f.busy).then_some(|t: String| Msg::Backup(BackupMsg::Type(t.into())));
    let mut col = column![
        heading("Import your nsec", NAME),
        text("Paste the nsec of the account to use here."),
        text_input("nsec1…", f.typed.as_str())
            .id(INPUT)
            .secure(true)
            .on_input_maybe(on_input)
            .on_submit_maybe(go.clone()),
    ];
    if let Some(e) = &f.failed {
        col = col.push(text(format!("Not imported: {e}.")).style(text::danger));
    }
    if let Some(why) = refusal {
        col = col.push(text(why).style(text::danger));
    }
    if lobby.page() == Page::Settings {
        col = col.push(
            text("It takes the place of the account you use now, with its friends and messages.")
                .style(text::warning),
        );
        col = col.push(small(format!(
            "The nsec you have now is kept in {}",
            lobby.config_dir().display()
        )));
    }
    col.push(small(
        "Your name in the lobby becomes the account's name on Nostr. The rest of its profile stays.",
    ))
    .push(
        row![
            quiet("Cancel").on_press_maybe((!f.busy).then_some(Msg::Backup(BackupMsg::Close))),
            gap(),
            button("Import nsec").on_press_maybe(go),
        ]
        .align_y(Alignment::Center),
    )
}

/// The window about the nsec, over everything else.
pub fn modal(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let close = |label| quiet(label).on_press(Msg::Backup(BackupMsg::Close));
    let card = match lobby.backup()? {
        Backup::About => column![
            heading("Backup your nsec", NAME),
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
        Backup::Import(f) => import(lobby, f),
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
