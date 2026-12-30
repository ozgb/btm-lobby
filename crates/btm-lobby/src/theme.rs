//! The lobby's look: type sizes, spacing, and the styles and small widgets of its pages. The
//! colours are those of the [`World`] being shown.
//!
//! `button`, `text_input`, `pick_list` and `checkbox` stand in for iced's: import them from here,
//! and `button::secondary` and the others are this module's.
//!
//! A page is a column of strips as wide as the window. One of them can be [`light`]: what the
//! player selected, or their own seat. Everything in it takes the light row's theme, so the same
//! widgets go in both.

use std::borrow::Borrow;
use std::cell::RefCell;

use iced::font::Family;
use iced::gradient::Linear;
use iced::theme::Palette;
use iced::theme::palette::{Background, Danger, Extended, Pair, Primary, Secondary, Success};
use iced::theme::palette::{Warning, mix};
use iced::widget::image::Handle;
use iced::widget::{Button, Checkbox, Container, PickList, Row, Text, TextInput};
use iced::widget::{column, container, image, rich_text, row, space, span, text, themer, tooltip};
use iced::{Alignment, Border, Color, Element, Fill, Font, Gradient, Radians, Shadow, Theme};
use iced::{Length, color};

use lobby_core::marks::Vote;

use crate::worlds::{self, World};

pub const GAP: f32 = 8.0;
pub const PAD: f32 = 12.0;
/// Between a strip's content and the window's edge.
pub const SIDE: f32 = 32.0;
/// The same in a narrow window.
pub const SIDE_NARROW: f32 = 16.0;
/// The widest a strip's content gets.
pub const PAGE_WIDTH: f32 = 960.0;
/// The width of the names of a form's rows.
const LABELS: f32 = 170.0;

/// Jersey 15 with Pixelify Sans's 1, both under the SIL Open Font License (`fonts/`).
pub const DISPLAY_FONT: &[u8] = include_bytes!("../fonts/BtmLobbyDisplay.ttf");
pub const DISPLAY: Font = Font {
    family: Family::Name("Btm Lobby Display"),
    ..Font::DEFAULT
};

pub const TEXT: f32 = 15.0;
pub const TITLE: f32 = 36.0;
pub const NAME: f32 = 30.0;
pub const SECTION: f32 = 24.0;
const SMALL: f32 = 13.0;

const CAUTION: Color = color!(0xf2b84b);
const LIGHT_BAD: Color = color!(0x8a1c0c);
const LIGHT_CAUTION: Color = color!(0x6b4300);
const LIGHT_GOOD: Color = color!(0x2f5014);

/// A world's theme, and the one of its light row.
pub fn themes(w: &World) -> [Theme; 2] {
    let dark = Palette {
        background: w.ground,
        text: w.text,
        primary: w.action,
        success: w.good,
        warning: CAUTION,
        danger: w.bad,
    };
    let light = Palette {
        background: w.text,
        text: w.ground,
        primary: w.ground,
        success: LIGHT_GOOD,
        warning: LIGHT_CAUTION,
        danger: LIGHT_BAD,
    };
    let (on_action, muted, line) = (w.on_action, w.muted, w.line);
    let on_light = w.text;
    [
        Theme::custom_with_fn(w.name, dark, move |p| extended(p, on_action, muted, line)),
        Theme::custom_with_fn(format!("{} light", w.name), light, move |p| {
            extended(p, on_light, line, p.text)
        }),
    ]
}

fn extended(p: Palette, on_action: Color, muted: Color, line: Color) -> Extended {
    let on = |color| Pair {
        color,
        text: p.text,
    };
    let step = |by| on(mix(p.background, line, by));
    let label = if p.success.relative_contrast(p.background) > 4.5 {
        p.background
    } else {
        p.text
    };
    let bright = |color| Pair {
        color: mix(color, p.text, 0.15),
        text: label,
    };
    let of = |color| Pair { color, text: label };
    let away = if on_action.relative_luminance() > 0.3 {
        Color::BLACK
    } else {
        Color::WHITE
    };
    let dim = |color| on(mix(color, p.background, 0.85));
    Extended {
        background: Background {
            base: on(p.background),
            weakest: step(0.1),
            weaker: step(0.2),
            weak: step(0.35),
            neutral: step(0.5),
            strong: on(line),
            stronger: on(line),
            strongest: on(line),
        },
        primary: Primary {
            base: Pair {
                color: p.primary,
                text: on_action,
            },
            weak: dim(p.primary),
            strong: Pair {
                // away from the label's colour, so it stays as readable
                color: mix(p.primary, away, 0.12),
                text: on_action,
            },
        },
        // iced draws its secondary text and placeholders in the base colour.
        secondary: Secondary {
            base: of(muted),
            weak: step(0.35),
            strong: bright(muted),
        },
        success: Success {
            base: of(p.success),
            weak: dim(p.success),
            strong: bright(p.success),
        },
        warning: Warning {
            base: of(p.warning),
            weak: dim(p.warning),
            strong: bright(p.warning),
        },
        danger: Danger {
            base: of(p.danger),
            weak: dim(p.danger),
            strong: bright(p.danger),
        },
        is_dark: true,
    }
}

/// A button for a page's main action; [`quiet`] ones are for the rest.
pub fn button<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>) -> Button<'a, M> {
    iced::widget::button(content)
        .padding([7, 16])
        .style(button::primary)
}

/// The tick that accepts something, which is grey without `press`; `says` what it does.
pub fn tick<'a, M: Clone + 'a>(
    press: Option<M>,
    says: impl text::IntoFragment<'a>,
) -> Element<'a, M> {
    let color = match press {
        Some(_) => worlds::theme().extended_palette().success.base.text,
        None => worlds::world().muted,
    };
    sign(Icon::Tick, color, button::accept, press, says)
}

/// The cross that turns something down, beside a [`tick`]; grey without `press` too.
pub fn cross<'a, M: Clone + 'a>(
    press: Option<M>,
    says: impl text::IntoFragment<'a>,
) -> Element<'a, M> {
    let w = worlds::world();
    let color = if press.is_some() { w.text } else { w.muted };
    sign(Icon::Cross, color, button::outlined, press, says)
}

fn sign<'a, M: Clone + 'a>(
    of: Icon,
    color: Color,
    style: fn(&Theme, button::Status) -> button::Style,
    press: Option<M>,
    says: impl text::IntoFragment<'a>,
) -> Element<'a, M> {
    let button = iced::widget::button(icon(of, THUMB, color))
        .padding(7)
        .style(style)
        .on_press_maybe(press);
    hint(button, says)
}

/// Underlined words to press.
pub fn quiet<'a, M: Clone + 'a>(label: impl text::IntoFragment<'a>) -> Button<'a, M> {
    iced::widget::button(text(label).size(TEXT).wrapping(text::Wrapping::None))
        .padding([4, 0])
        .height(QUIET)
        .style(button::secondary)
}

/// The height of a [`quiet`] button, which its underline is a part of.
const QUIET: f32 = 28.0;

pub mod button {
    use super::*;
    pub use iced::widget::button::{Status, Style};

    pub fn primary(theme: &Theme, status: Status) -> Style {
        let p = theme.extended_palette().primary;
        filled(theme, status, p.base, p.strong)
    }

    /// Accepts a player.
    pub fn accept(theme: &Theme, status: Status) -> Style {
        let p = theme.extended_palette().success;
        filled(theme, status, p.base, p.strong)
    }

    /// Words on a line; see [`quiet`].
    pub fn secondary(theme: &Theme, status: Status) -> Style {
        let p = theme.extended_palette();
        match status {
            Status::Active => underlined(p.background.base.text, p.secondary.base.color),
            Status::Hovered | Status::Pressed => {
                underlined(p.background.base.text, p.background.base.text)
            }
            Status::Disabled => underlined(p.secondary.base.color, Color::TRANSPARENT),
        }
    }

    /// A box around a sign, such as the + of a counter.
    pub fn outlined(theme: &Theme, status: Status) -> Style {
        let p = theme.extended_palette();
        let (label, edge) = match status {
            Status::Active => (p.background.base.text, p.secondary.base.color),
            Status::Hovered | Status::Pressed => (p.background.base.text, p.background.base.text),
            Status::Disabled => (p.secondary.base.color, p.background.strong.color),
        };
        Style {
            text_color: label,
            border: border(edge),
            ..Style::default()
        }
    }

    /// A name that leads somewhere, in the text's own colour.
    pub fn text(theme: &Theme, status: Status) -> Style {
        let p = theme.extended_palette();
        Style {
            text_color: match status {
                Status::Active => p.background.base.text,
                Status::Hovered | Status::Pressed | Status::Disabled => p.secondary.base.color,
            },
            ..Style::default()
        }
    }

    /// Nothing but its content, for a button that is a picture or a whole row.
    pub fn bare(theme: &Theme, status: Status) -> Style {
        let p = theme.extended_palette();
        Style {
            text_color: p.background.base.text,
            background: matches!(status, Status::Hovered | Status::Pressed)
                .then(|| p.background.weaker.color.into()),
            ..Style::default()
        }
    }

    /// A row of a list that opens something: its words keep their colours, and a soft light behind
    /// them shows that it can be pressed.
    pub fn row(theme: &Theme, status: Status) -> Style {
        let p = theme.extended_palette();
        let light = match status {
            Status::Hovered => p.background.weaker.color,
            Status::Pressed => p.background.weak.color,
            _ => Color::TRANSPARENT,
        };
        // It fades at both ends, as the row's words start and end where the page's do.
        let clear = Color { a: 0.0, ..light };
        let face = Linear::new(Radians(std::f32::consts::FRAC_PI_2))
            .add_stop(0.0, clear)
            .add_stop(0.2, light)
            .add_stop(0.45, light)
            .add_stop(1.0, clear);
        Style {
            background: Some(Gradient::Linear(face).into()),
            text_color: p.background.base.text,
            ..Style::default()
        }
    }

    /// A tab of the header; `open` is the page being shown.
    pub fn tab(open: bool) -> impl Fn(&Theme, Status) -> Style {
        move |theme, status| {
            let p = theme.extended_palette();
            match (open, status) {
                (true, _) => underlined(p.background.base.text, worlds::world().mark),
                (false, Status::Hovered | Status::Pressed) => {
                    underlined(p.background.base.text, p.background.strong.color)
                }
                (false, _) => underlined(p.secondary.base.color, Color::TRANSPARENT),
            }
        }
    }

    fn filled(theme: &Theme, status: Status, base: Pair, strong: Pair) -> Style {
        let face = match status {
            Status::Active | Status::Pressed => base,
            Status::Hovered => strong,
            Status::Disabled => {
                let p = theme.extended_palette();
                return Style {
                    text_color: p.secondary.base.color,
                    border: border(p.background.strong.color),
                    ..Style::default()
                };
            }
        };
        Style {
            background: Some(face.color.into()),
            text_color: face.text,
            border: border(face.color),
            ..Style::default()
        }
    }

    /// iced has no underline for a button, so it is the last two pixels of the background.
    fn underlined(label: Color, line: Color) -> Style {
        let from = 1.0 - 2.0 / QUIET;
        let clear = Color { a: 0.0, ..line };
        let face = Linear::new(Radians(std::f32::consts::PI))
            .add_stop(0.0, clear)
            .add_stop(from - 0.001, clear)
            .add_stop(from, line)
            .add_stop(1.0, line);
        Style {
            background: Some(Gradient::Linear(face).into()),
            text_color: label,
            ..Style::default()
        }
    }
}

fn border(color: Color) -> Border {
    Border {
        color,
        width: 2.0,
        radius: 0.into(),
    }
}

/// The style of a frame around someone else's page of text; nothing of the lobby's looks like it.
pub fn foreign(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(theme.extended_palette().background.base.color.into()),
        border: border(CAUTION),
        ..container::Style::default()
    }
}

pub fn text_input<'a, M: Clone + 'a>(placeholder: &str, value: &str) -> TextInput<'a, M> {
    use iced::widget::text_input::{Status, Style};
    iced::widget::text_input(placeholder, value)
        .padding([7, 10])
        .style(|theme: &Theme, status| {
            let p = theme.extended_palette();
            Style {
                background: p.background.base.color.into(),
                border: border(match status {
                    Status::Focused { .. } | Status::Hovered => p.background.base.text,
                    Status::Active => p.secondary.base.color,
                    Status::Disabled => p.background.strong.color,
                }),
                icon: p.secondary.base.color,
                placeholder: p.secondary.base.color,
                value: p.background.base.text,
                selection: mix(p.secondary.base.color, p.background.base.color, 0.5),
            }
        })
}

/// What is behind selected words, which keep the colour they have.
pub fn selection(theme: &Theme) -> Color {
    let p = theme.extended_palette();
    // a light page takes more of the muted colour before it shows
    let base = p.background.base;
    let is_light = base.color.relative_luminance() > base.text.relative_luminance();
    let by = if is_light { 0.3 } else { 0.2 };
    mix(base.color, p.secondary.base.color, by)
}

pub fn pick_list<'a, T, L, V, M>(
    options: L,
    selected: Option<V>,
    on_selected: impl Fn(T) -> M + 'a,
) -> PickList<'a, T, L, V, M>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
    M: Clone,
{
    use iced::overlay::menu;
    use iced::widget::pick_list::{Status, Style};
    iced::widget::pick_list(options, selected, on_selected)
        .padding([7, 10])
        .style(|theme: &Theme, status| {
            let p = theme.extended_palette();
            Style {
                text_color: p.background.base.text,
                placeholder_color: p.background.base.text,
                handle_color: p.background.base.text,
                background: p.background.base.color.into(),
                border: border(match status {
                    Status::Active => p.background.strong.color,
                    Status::Hovered | Status::Opened { .. } => p.background.base.text,
                }),
            }
        })
        .menu_style(|theme: &Theme| {
            let p = theme.extended_palette();
            menu::Style {
                background: p.background.base.color.into(),
                border: border(p.background.base.text),
                text_color: p.background.base.text,
                selected_text_color: p.background.base.color,
                selected_background: p.background.base.text.into(),
                shadow: Shadow::default(),
            }
        })
}

/// What a [`pick_list`] shows once it can't be opened, in its place and of its height.
pub fn frozen<'a, M: 'a>(shown: impl Into<Element<'a, M>>) -> Container<'a, M> {
    container(shown)
        .padding([7, 10])
        .width(Fill)
        .style(|theme: &Theme| {
            let p = theme.extended_palette();
            container::Style {
                text_color: Some(p.secondary.base.color),
                border: border(mix(p.secondary.base.color, p.background.base.color, 0.6)),
                ..container::Style::default()
            }
        })
}

pub fn checkbox<'a, M: 'a>(checked: bool) -> Checkbox<'a, M> {
    use iced::widget::checkbox::{Status, Style};
    iced::widget::checkbox(checked)
        .size(16)
        .spacing(GAP)
        .style(|theme: &Theme, status| {
            let p = theme.extended_palette();
            let (on, edge) = match status {
                Status::Active { is_checked } => (is_checked, p.secondary.base.color),
                Status::Hovered { is_checked } => (is_checked, p.background.base.text),
                Status::Disabled { is_checked } => (is_checked, p.background.strong.color),
            };
            let face = if on {
                p.background.base.text
            } else {
                p.background.base.color
            };
            Style {
                background: face.into(),
                icon_color: p.background.base.color,
                border: border(if on { p.background.base.text } else { edge }),
                text_color: None,
            }
        })
}

/// A strip across the window, its content no wider than [`PAGE_WIDTH`].
pub fn strip<'a, M: 'a>(content: impl Into<Element<'a, M>>, narrow: bool) -> Container<'a, M> {
    let side = if narrow { SIDE_NARROW } else { SIDE };
    container(
        container(content)
            .padding([0.0, side])
            .max_width(PAGE_WIDTH)
            .width(Fill),
    )
    .center_x(Fill)
}

/// The one light strip of a page.
pub fn light<'a, M: 'a>(content: impl Into<Element<'a, M>>, narrow: bool) -> Element<'a, M> {
    let face = strip(content, narrow)
        .padding([PAD, 0.0])
        .style(|theme: &Theme| {
            let base = theme.extended_palette().background.base;
            container::Style {
                background: Some(base.color.into()),
                text_color: Some(base.text),
                ..container::Style::default()
            }
        });
    themer(Some(worlds::light_theme()), face).into()
}

/// One item among lines of text, on a ground of its own. The bar at its side is bright while the
/// item `waits` for the player.
pub fn panel<'a, M: 'a>(content: impl Into<Element<'a, M>>, waits: bool) -> Element<'a, M> {
    let face = container(content)
        .padding([GAP, PAD])
        .width(Fill)
        .style(|theme: &Theme| {
            container::background(theme.extended_palette().background.weak.color)
        });
    container(face)
        .padding(iced::Padding::ZERO.left(4))
        .style(move |theme: &Theme| {
            let p = theme.extended_palette();
            container::background(if waits {
                p.success.base.color
            } else {
                p.background.strong.color
            })
        })
        .into()
}

/// A named row of a form or a page: the name on the left, or on top in a narrow window.
pub fn field<'a, M: 'a>(
    label: &'a str,
    sub: &'a str,
    body: impl Into<Element<'a, M>>,
    narrow: bool,
) -> Element<'a, M> {
    let mut name = column![section(label)];
    if !sub.is_empty() {
        name = name.push(small(sub));
    }
    if narrow {
        return column![name, body.into()].spacing(GAP).width(Fill).into();
    }
    row![name.width(LABELS), container(body).width(Fill)]
        .spacing(20)
        .align_y(Alignment::Center)
        .into()
}

/// A named row whose body is a list, with the name level with the list's start.
pub fn list_field<'a, M: 'a>(
    label: &'a str,
    body: impl Into<Element<'a, M>>,
    narrow: bool,
) -> Element<'a, M> {
    if narrow {
        return field(label, "", body, narrow);
    }
    row![
        container(section(label)).width(LABELS),
        container(body).width(Fill)
    ]
    .spacing(20)
    .into()
}

/// Parts of a page with a line between each two.
pub fn parts<'a, M: 'a>(
    parts: impl IntoIterator<Item = Element<'a, M>>,
) -> iced::widget::Column<'a, M> {
    let mut col = column![].spacing(PAD);
    for (i, part) in parts.into_iter().enumerate() {
        if i > 0 {
            col = col.push(rule());
        }
        col = col.push(part);
    }
    col
}

/// The style of words that show under the pointer.
pub fn note(theme: &Theme) -> container::Style {
    let p = theme.extended_palette().background;
    container::Style {
        background: Some(p.base.color.into()),
        text_color: Some(p.base.text),
        border: border(p.base.text),
        ..container::Style::default()
    }
}

/// A line of news under or over a list, between two rules.
pub fn news<'a, M: 'a>(content: impl Into<Element<'a, M>>, narrow: bool) -> Element<'a, M> {
    column![rule(), strip(content, narrow).padding([GAP, 0.0]), rule()].into()
}

/// A line between two parts of a page.
pub fn rule<'a, M: 'a>() -> Element<'a, M> {
    container(space().width(Fill).height(2))
        .style(|theme: &Theme| {
            container::background(theme.extended_palette().background.strong.color)
        })
        .into()
}

/// A line between two items of one part.
pub fn faint_rule<'a, M: 'a>() -> Element<'a, M> {
    container(space().width(Fill).height(1))
        .style(|theme: &Theme| {
            let color = theme.extended_palette().background.strong.color;
            container::background(color.scale_alpha(0.6))
        })
        .into()
}

/// A page's title.
pub fn title<'a>(label: impl text::IntoFragment<'a>) -> Text<'a> {
    heading(label, TITLE)
}

/// Words in the display font, which is for names and titles.
pub fn heading<'a>(label: impl text::IntoFragment<'a>, size: f32) -> Text<'a> {
    text(label).size(size).line_height(1.1).font(DISPLAY)
}

/// The title of a group.
pub fn section<'a, M: 'a>(label: &'a str) -> Element<'a, M> {
    heading(label, SECTION).into()
}

/// Words of less weight.
pub fn small<'a>(label: impl text::IntoFragment<'a>) -> Text<'a> {
    text(label).size(TEXT).style(text::secondary)
}

/// `taken` squares filled of `all`.
pub fn seats<'a, M: 'a>(taken: usize, all: usize) -> Element<'a, M> {
    let square = |full: bool| {
        container(space().width(10).height(10))
            .style(move |theme: &Theme| {
                let c = theme.extended_palette().background.base.text;
                container::Style {
                    background: full.then(|| c.into()),
                    border: border(c),
                    ..container::Style::default()
                }
            })
            .into()
    };
    Row::with_children((0..all).map(|i| square(i < taken)))
        .spacing(4)
        .into()
}

/// How far something is, from 0 to 1.
pub fn progress<'a, M: 'a>(done: f32) -> Element<'a, M> {
    const WIDTH: f32 = 160.0;
    let full = (WIDTH - 4.0) * done.clamp(0.0, 1.0);
    container(
        container(space().width(full).height(8)).style(|theme: &Theme| {
            container::background(theme.extended_palette().background.base.text)
        }),
    )
    .width(WIDTH)
    .padding(2)
    .style(|theme: &Theme| container::Style {
        border: border(theme.extended_palette().secondary.base.color),
        ..container::Style::default()
    })
    .into()
}

/// What a page says when it has nothing to list, and what to do about it.
pub fn empty<'a, M: 'a>(says: &'a str, hint: &'a str, narrow: bool) -> Element<'a, M> {
    strip(
        column![heading(says, NAME), small(hint)].spacing(GAP),
        narrow,
    )
    .padding([SIDE, 0.0])
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Alert,
}

/// The lobby's own word on a player or a mod. Always a box of its own, and never with text from
/// other people in it, so nobody's chosen name can pass for it.
pub fn badge<'a, M: 'a>(label: &'static str, tone: Tone) -> Element<'a, M> {
    let color = move |theme: &Theme| {
        let p = theme.palette();
        match tone {
            Tone::Good => p.success,
            Tone::Alert => p.danger,
        }
    };
    container(
        text(label)
            .size(SMALL)
            .style(move |theme: &Theme| text::Style {
                color: Some(color(theme)),
            }),
    )
    .padding([1, 6])
    .style(move |theme: &Theme| container::Style {
        border: border(color(theme)),
        ..container::Style::default()
    })
    .into()
}

/// One of a fixed set of words an author can put on a mod. Quieter than a [`badge`], which is the
/// lobby's own word.
pub fn tag<'a, M: 'a>(label: &'static str) -> Element<'a, M> {
    container(text(label).size(SMALL).style(text::secondary))
        .padding([1, 6])
        .style(|theme: &Theme| container::Style {
            border: border(theme.extended_palette().background.strong.color),
            ..container::Style::default()
        })
        .into()
}

/// How many downloaded something: the number and an arrow into a tray.
pub fn download_count<'a, M: 'a>(n: usize) -> Element<'a, M> {
    row![
        text(n).wrapping(text::Wrapping::None),
        icon(Icon::Download, ICON, worlds::world().text),
    ]
    .spacing(4.0)
    .align_y(Alignment::Center)
    .into()
}

/// A thumb and what it counts, to press for a vote or, when it is the player's `own`, to take it
/// back. Without `press` it only counts.
pub fn vote<'a, M: Clone + 'a>(
    vote: Vote,
    count: String,
    own: bool,
    press: Option<M>,
) -> Element<'a, M> {
    let w = worlds::world();
    let color = match (own, press.is_some()) {
        (true, _) => w.mark,
        (false, true) => w.text,
        (false, false) => w.muted,
    };
    let content = row![
        icon(Icon::Thumb { vote, full: own }, THUMB, color),
        text(count).size(TEXT).wrapping(text::Wrapping::None),
    ]
    .spacing(6.0)
    .align_y(Alignment::Center);
    let says = match (vote, own) {
        (Vote::Up, false) => "Thumbs up, which is public",
        (Vote::Down, false) => "Thumbs down, which is public",
        (Vote::Up, true) => "Take back your thumbs up",
        (Vote::Down, true) => "Take back your thumbs down",
    };
    let thumb: Element<'a, M> = if press.is_some() {
        let button = iced::widget::button(content)
            .padding([4, 0])
            .height(QUIET)
            .on_press_maybe(press);
        if own {
            button.style(button::tab(true)).into()
        } else {
            button.style(button::secondary).into()
        }
    } else {
        container(content).style(text_muted).into()
    };
    hint(thumb, says)
}

/// The button that bookmarks a game's mods.
pub fn bookmark<'a, M: Clone + 'a>(press: M) -> Element<'a, M> {
    let color = worlds::world().text;
    let button = iced::widget::button(bookmark_line(false, color, "Bookmark".into()))
        .padding([4, 0])
        .height(QUIET)
        .style(button::secondary)
        .on_press(press);
    hint(
        button,
        "Save these mods for yourself, as a private mod pack",
    )
}

/// Stands in place of [`bookmark`] for mods that have one.
pub fn bookmarked<'a, M: 'a>(says: String) -> Element<'a, M> {
    bookmark_line(true, worlds::world().mark, says).into()
}

fn bookmark_line<'a, M: 'a>(full: bool, color: Color, says: String) -> Row<'a, M> {
    row![
        icon(Icon::Bookmark { full }, THUMB, color),
        text(says).size(TEXT).wrapping(text::Wrapping::None),
    ]
    .spacing(6.0)
    .align_y(Alignment::Center)
}

/// The thumbs that the player's circle gave, with how many; none for a count of zero.
pub fn circle_votes<'a, M: 'a>(up: usize, down: usize) -> Option<Element<'a, M>> {
    let up = (up > 0).then(|| circle_vote(Vote::Up, up));
    let down = (down > 0).then(|| circle_vote(Vote::Down, down));
    (up.is_some() || down.is_some()).then(|| {
        let thumbs = row![].push(up).push(down).spacing(GAP * 2.0);
        thumbs.align_y(Alignment::Center).into()
    })
}

fn circle_vote<'a, M: 'a>(vote: Vote, n: usize) -> Element<'a, M> {
    let says = match vote {
        Vote::Up => "Thumbs up in your circle",
        Vote::Down => "Thumbs down in your circle",
    };
    counted(Icon::Thumb { vote, full: false }, n, true, says)
}

/// How many downloaded a mod: everyone, or the player's `circle`.
pub fn downloads<'a, M: 'a>(n: usize, circle: bool) -> Element<'a, M> {
    let says = if circle {
        "Downloads in your circle"
    } else {
        "Downloads"
    };
    counted(Icon::Download, n, circle, says)
}

/// How many comments there are.
pub fn comment_count<'a, M: 'a>(n: usize) -> Element<'a, M> {
    counted(Icon::Comment, n, false, "Comments, at the end of this page")
}

/// An icon and a number. One of the player's `circle` has the colour of the friend marker.
fn counted<'a, M: 'a>(of: Icon, n: usize, circle: bool, says: &'static str) -> Element<'a, M> {
    let w = worlds::world();
    let number = text(n).size(TEXT).wrapping(text::Wrapping::None);
    let count = row![
        icon(of, THUMB, if circle { w.good } else { w.text }),
        if circle {
            number.style(text::success)
        } else {
            number
        },
    ]
    .spacing(6.0)
    .align_y(Alignment::Center);
    hint(count, says)
}

/// A link to a mod's repository on GitHub, for a [`light`] strip.
pub fn github_link<'a, M: Clone + 'a>(repo: String, press: M) -> Element<'a, M> {
    let name = span::<(), Font>(repo).underline(true);
    let name = rich_text([name])
        .size(TEXT)
        .wrapping(text::Wrapping::WordOrGlyph);
    let content = row![icon(Icon::Github, THUMB, worlds::world().ground), name]
        .spacing(6.0)
        .align_y(Alignment::Center);
    let link = iced::widget::button(content)
        .padding(0)
        .style(button::text)
        .on_press(press);
    hint(link, "The GitHub repository its publisher names")
}

/// Says this while the pointer is on `of`.
pub fn hint<'a, M: 'a>(
    of: impl Into<Element<'a, M>>,
    says: impl text::IntoFragment<'a>,
) -> Element<'a, M> {
    let says = container(small(says)).padding([4, 8]).style(note);
    tooltip(of, says, tooltip::Position::Bottom).into()
}

fn text_muted(theme: &Theme) -> container::Style {
    container::Style {
        text_color: Some(theme.extended_palette().secondary.base.color),
        ..container::Style::default()
    }
}

/// The size of an icon beside text, and the square its strokes are drawn on.
const ICON: f32 = 14.0;
/// The size of an icon that is pressed or has a tooltip.
const THUMB: f32 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Icon {
    Download,
    Comment,
    Github,
    Thumb { vote: Vote, full: bool },
    Bookmark { full: bool },
    Tick,
    Cross,
}

fn icon<'a, M: 'a>(icon: Icon, size: f32, color: Color) -> Element<'a, M> {
    image(icon_handle(icon, size, color))
        .width(size)
        .height(size)
        .into()
}

/// The icon in this colour. Those made last are kept, as a new handle is a new upload.
fn icon_handle(icon: Icon, size: f32, color: Color) -> Handle {
    /// More than the icons of one world.
    const KEPT: usize = 24;
    type Made = (Icon, usize, Color, Handle);
    thread_local! {
        static LAST: RefCell<Vec<Made>> = const { RefCell::new(Vec::new()) };
    }
    // two pixels to one of the window's, for screens that show more of them
    let side = size as usize * 2;
    LAST.with_borrow_mut(|last| {
        let mut made = last.iter();
        if let Some((.., handle)) = made.find(|m| (m.0, m.1, m.2) == (icon, side, color)) {
            return handle.clone();
        }
        let handle = Handle::from_rgba(side as u32, side as u32, draw_icon(icon, side, color));
        if last.len() == KEPT {
            last.remove(0);
        }
        last.push((icon, side, color, handle.clone()));
        handle
    })
}

/// The outline of GitHub's mark, on a square of [`ICON`]: `mark-github` of its Octicons (MIT
/// licence), with its curves as short lines.
#[rustfmt::skip]
const GITHUB: &[&[[f32; 2]]] = &[&[
    [5.92, 9.91], [4.97, 9.68], [4.15, 9.25], [3.71, 8.86], [3.42, 8.53], [3.02, 7.75],
    [2.86, 7.02], [2.87, 6.32], [3.09, 5.5], [3.5, 4.8], [3.4, 4.32], [3.39, 3.68],
    [3.52, 3.07], [3.56, 2.99], [3.66, 2.99], [4.05, 3.02], [4.51, 3.15], [4.95, 3.37],
    [5.28, 3.61], [6.09, 3.43], [6.95, 3.36], [7.88, 3.42], [8.72, 3.6], [9.09, 3.33],
    [9.54, 3.13], [10.01, 3.01], [10.45, 2.99], [10.56, 3.36], [10.6, 3.85], [10.58, 4.36],
    [10.49, 4.79], [10.92, 5.5], [11.14, 6.38], [11.14, 7.02], [10.98, 7.75], [10.57, 8.52],
    [10.29, 8.85], [9.84, 9.23], [9.02, 9.66], [8.05, 9.9], [8.47, 10.32], [8.74, 10.94],
    [8.83, 11.47], [8.84, 13.1], [8.91, 13.33], [9.05, 13.48], [9.23, 13.55], [9.43, 13.55],
    [10.04, 13.31], [10.91, 12.82], [11.7, 12.2], [12.41, 11.47], [12.87, 10.85], [13.26, 10.17],
    [13.57, 9.45], [13.91, 8.15], [13.99, 7.31], [13.99, 6.67], [13.92, 5.96], [13.78, 5.27],
    [13.31, 3.99], [12.61, 2.83], [11.7, 1.83], [10.62, 1.02], [9.4, 0.43], [8.05, 0.08],
    [7.35, 0.01], [6.63, 0.01], [5.92, 0.08], [5.24, 0.22], [3.95, 0.7], [2.8, 1.4],
    [1.81, 2.31], [1.01, 3.39], [0.42, 4.62], [0.14, 5.61], [0.01, 6.67], [0.03, 7.68],
    [0.18, 8.59], [0.44, 9.48], [0.89, 10.43], [1.39, 11.2], [2.09, 11.99], [2.79, 12.59],
    [3.68, 13.15], [4.59, 13.54], [4.97, 13.5], [5.16, 13.34], [5.24, 13.14], [5.25, 11.95],
    [4.85, 12.06], [4.43, 12.08], [4.05, 12.02], [3.66, 11.85], [3.38, 11.63], [3.15, 11.35],
    [2.54, 10.26], [2.33, 10.1], [1.99, 10.0], [1.93, 9.84], [2.06, 9.7], [2.3, 9.61],
    [2.58, 9.6], [2.83, 9.67], [3.24, 9.95], [3.91, 10.73], [4.16, 10.87], [4.44, 10.92],
    [4.76, 10.89], [5.05, 10.75], [5.92, 9.91],
]];

/// Red, green, blue and alpha of the icon, `side` pixels wide and high.
fn draw_icon(icon: Icon, side: usize, color: Color) -> Vec<u8> {
    /// Lines through these points, on a square of [`ICON`].
    const DOWNLOAD: &[&[[f32; 2]]] = &[
        &[[7.0, 1.5], [7.0, 8.8]],
        &[[3.9, 5.7], [7.0, 8.8], [10.1, 5.7]],
        &[[1.8, 10.0], [1.8, 12.4], [12.2, 12.4], [12.2, 10.0]],
    ];
    const BUBBLE: &[&[[f32; 2]]] = &[&[
        [1.5, 2.0],
        [12.5, 2.0],
        [12.5, 9.8],
        [6.8, 9.8],
        [3.9, 12.5],
        [3.9, 9.8],
        [1.5, 9.8],
        [1.5, 2.0],
    ]];
    const RIBBON: &[&[[f32; 2]]] = &[&[
        [3.2, 1.6],
        [10.8, 1.6],
        [10.8, 12.4],
        [7.0, 9.2],
        [3.2, 12.4],
        [3.2, 1.6],
    ]];
    const TICK: &[&[[f32; 2]]] = &[&[[2.0, 7.6], [5.4, 11.0], [12.0, 3.4]]];
    const CROSS: &[&[[f32; 2]]] = &[&[[2.8, 2.8], [11.2, 11.2]], &[[11.2, 2.8], [2.8, 11.2]]];
    /// The hand, then its cuff.
    const THUMB_UP: &[&[[f32; 2]]] = &[
        &[
            [4.4, 6.4],
            [6.7, 1.3],
            [7.9, 1.8],
            [8.3, 2.9],
            [8.0, 5.3],
            [11.7, 5.3],
            [12.6, 6.4],
            [11.7, 11.6],
            [10.7, 12.6],
            [4.4, 12.6],
            [4.4, 6.4],
        ],
        &[[4.4, 6.4], [1.6, 6.4], [1.6, 12.6], [4.4, 12.6]],
    ];
    const HALF_WIDTH: f32 = 0.75;
    let (lines, full, turned) = match icon {
        Icon::Download => (DOWNLOAD, false, false),
        Icon::Comment => (BUBBLE, false, false),
        Icon::Github => (GITHUB, true, false),
        Icon::Bookmark { full } => (RIBBON, full, false),
        Icon::Thumb { vote, full } => (THUMB_UP, full, vote == Vote::Down),
        Icon::Tick => (TICK, false, false),
        Icon::Cross => (CROSS, false, false),
    };
    let [r, g, b, _] = color.into_rgba8();
    let scale = side as f32 / ICON;
    let away = |x: f32, y: f32| {
        let from = |[ax, ay]: [f32; 2], [bx, by]: [f32; 2]| {
            let (dx, dy) = (bx - ax, by - ay);
            let along = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy);
            let t = along.clamp(0.0, 1.0);
            (x - ax - t * dx).hypot(y - ay - t * dy)
        };
        let strokes = lines.iter().flat_map(|l| l.windows(2));
        strokes.map(|s| from(s[0], s[1])).fold(f32::MAX, f32::min)
    };
    // a point is inside when a line from it to the right crosses the outline an odd number of times
    let is_within = |x: f32, y: f32| {
        let crossed = lines[0].windows(2).filter(|s| {
            let ([ax, ay], [bx, by]) = (s[0], s[1]);
            (ay > y) != (by > y) && x < ax + (y - ay) / (by - ay) * (bx - ax)
        });
        crossed.count() % 2 == 1
    };
    (0..side * side)
        .flat_map(|i| {
            let at = |v: usize| (v as f32 + 0.5) / scale;
            let (x, y) = (at(i % side), at(i / side));
            let y = if turned { ICON - y } else { y };
            let inside = match (icon, full && is_within(x, y)) {
                // a shape without strokes
                (Icon::Github, true) => away(x, y) * scale + 0.5,
                (Icon::Github, false) => 0.5 - away(x, y) * scale,
                (_, true) => 1.0,
                (_, false) => (HALF_WIDTH - away(x, y)) * scale + 0.5,
            };
            [r, g, b, (inside.clamp(0.0, 1.0) * 255.0) as u8]
        })
        .collect()
}

/// Pushes what follows it to the far side of a row.
pub fn gap<'a, M: 'a>() -> Element<'a, M> {
    space().width(Length::Fill).into()
}

#[cfg(test)]
mod tests {
    use super::button::Status;
    use super::*;
    use crate::worlds::WORLDS;

    fn readable(what: &str, text: Color, on: Color) {
        let c = text.relative_contrast(on);
        assert!(c >= 4.5, "{what}: {c:.2}");
    }

    #[test]
    fn text_is_readable_in_every_world() {
        for w in &WORLDS {
            for theme in themes(w) {
                let p = theme.extended_palette();
                let on = p.background.base.color;
                for (what, color) in [
                    ("text", p.background.base.text),
                    ("muted", p.secondary.base.color),
                    ("good", p.success.base.color),
                    ("bad", p.danger.base.color),
                    ("a warning", p.warning.base.color),
                ] {
                    readable(&format!("{what} in {theme}"), color, on);
                }
            }
        }
    }

    #[test]
    fn a_rows_words_are_readable_while_the_pointer_is_on_it() {
        for w in &WORLDS {
            for theme in themes(w) {
                let p = theme.extended_palette();
                let tag = p.secondary.base.color;
                for light in [p.background.weaker.color, p.background.weak.color] {
                    readable(&format!("text in {theme}"), p.background.base.text, light);
                    let c = tag.relative_contrast(light);
                    assert!(c >= 3.0, "a tag in {theme}: {c:.2}");
                }
            }
        }
    }

    #[test]
    fn a_panels_words_are_readable() {
        for w in &WORLDS {
            let [theme, _] = themes(w);
            let p = theme.extended_palette();
            for (what, color) in [
                ("text", p.background.base.text),
                ("muted", p.secondary.base.color),
                ("bad", p.danger.base.color),
                ("a warning", p.warning.base.color),
            ] {
                let on = p.background.weak.color;
                readable(&format!("{what} in {theme}"), color, on);
            }
        }
    }

    #[test]
    fn selected_words_are_readable_and_stand_out() {
        for w in &WORLDS {
            for theme in themes(w) {
                let p = theme.extended_palette();
                let on = selection(&theme);
                readable(&format!("text in {theme}"), p.background.base.text, on);
                for (what, color) in [
                    ("muted", p.secondary.base.color),
                    ("bad", p.danger.base.color),
                    ("a warning", p.warning.base.color),
                ] {
                    let c = color.relative_contrast(on);
                    assert!(c >= 3.0, "{what} in {theme}: {c:.2}");
                }
                let c = on.relative_contrast(p.background.base.color);
                assert!(c >= 1.3, "the selection in {theme}: {c:.2}");
            }
        }
    }

    #[test]
    fn a_thumb_down_is_a_thumb_up_turned_over_and_an_own_one_is_full() {
        let side = 36;
        let alpha = |vote, full| -> Vec<Vec<u8>> {
            let px = draw_icon(Icon::Thumb { vote, full }, side, Color::WHITE);
            let rows = px.chunks(side * 4);
            rows.map(|r| r.iter().skip(3).step_by(4).copied().collect())
                .collect()
        };
        let mut down = alpha(Vote::Down, false);
        down.reverse();
        let up = alpha(Vote::Up, false);
        let same = up.iter().flatten().zip(down.iter().flatten());
        assert!(same.into_iter().all(|(a, b)| a.abs_diff(*b) <= 1));
        let palm = |rows: &[Vec<u8>]| rows[23][21];
        assert_eq!(palm(&up), 0);
        assert_eq!(palm(&alpha(Vote::Up, true)), 255);
    }

    #[test]
    fn the_download_icon_is_drawn_in_its_colour_and_clear_around() {
        let side = 28;
        let px = draw_icon(Icon::Download, side, color!(0x8fb35a));
        assert_eq!(px.len(), side * side * 4);
        let alpha = |x: usize, y: usize| px[(y * side + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "a corner");
        assert_eq!(alpha(14, 10), 255, "the arrow");
        assert_eq!(alpha(8, 24), 255, "the tray");
        assert_eq!(px[..3], [0x8f, 0xb3, 0x5a]);
    }

    #[test]
    fn githubs_mark_is_a_disc_with_the_cat_cut_out() {
        let side = 28;
        let px = draw_icon(Icon::Github, side, Color::WHITE);
        let alpha = |x: usize, y: usize| px[(y * side + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "a corner");
        assert_eq!(alpha(14, 3), 255, "the disc");
        assert_eq!(alpha(14, 13), 0, "the face");
        assert_eq!(alpha(14, 25), 0, "the body, down to the edge");
    }

    #[test]
    fn button_labels_are_readable_in_every_world() {
        for w in &WORLDS {
            for theme in themes(w) {
                let ground = theme.extended_palette().background.base.color;
                for status in [Status::Active, Status::Hovered, Status::Pressed] {
                    for (what, style) in [
                        ("primary", button::primary(&theme, status)),
                        ("accept", button::accept(&theme, status)),
                        ("secondary", button::secondary(&theme, status)),
                        ("outlined", button::outlined(&theme, status)),
                        ("text", button::text(&theme, status)),
                        ("bare", button::bare(&theme, status)),
                        ("tab", button::tab(false)(&theme, status)),
                    ] {
                        let on = match style.background {
                            Some(iced::Background::Color(c)) => c,
                            // an underline is below the words
                            _ => ground,
                        };
                        readable(&format!("{what} in {theme}"), style.text_color, on);
                    }
                }
            }
        }
    }
}
