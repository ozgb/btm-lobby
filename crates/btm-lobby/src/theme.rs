//! The lobby's look: palette, type sizes, spacing, and the styles and small widgets of its pages.
//!
//! `button` stands in for iced's: import it from here and `button::secondary` and the others are
//! this module's.

use iced::border::Radius;
use iced::font::{Family, Weight};
use iced::gradient::Linear;
use iced::theme::Palette;
use iced::theme::palette::{Background, Danger, Extended, Pair, Primary, Secondary, Success};
use iced::theme::palette::{Warning, mix};
use iced::widget::{Button, Container, Text, column, container, row, space, text};
use iced::{Alignment, Border, Color, Element, Fill, Font, Gradient, Radians, Theme, color};

pub const GAP: f32 = 8.0;
pub const PAD: f32 = 12.0;
/// The widest a page's text and panels get.
pub const PAGE_WIDTH: f32 = 960.0;

/// Chakra Petch, under the SIL Open Font License (`fonts/ChakraPetch-OFL.txt`).
pub const DISPLAY_FONT: &[u8] = include_bytes!("../fonts/ChakraPetch-SemiBold.ttf");
const DISPLAY: Font = Font {
    family: Family::Name("Chakra Petch"),
    weight: Weight::Semibold,
    ..Font::DEFAULT
};

const TITLE: f32 = 22.0;
const SECTION: f32 = 17.0;
const SMALL: f32 = 12.0;

const HULL: Color = color!(0x0d1317);
const PAPER: Color = color!(0x05080a);
const PLATE: Color = color!(0x151e24);
const STEEL: Color = color!(0x22303a);
const EDGE: Color = color!(0x3f5563);
const TEXT: Color = color!(0xdce5e8);
const MUTED: Color = color!(0x9db0b9);
const INK: Color = color!(0x06141a);
const ACCENT: Color = color!(0x58b7d3);
const GOOD: Color = color!(0x7fd68a);
const CAUTION: Color = color!(0xf2b84b);
const ALERT: Color = color!(0xff8a80);

pub fn theme() -> Theme {
    let palette = Palette {
        background: HULL,
        text: TEXT,
        primary: ACCENT,
        success: GOOD,
        warning: CAUTION,
        danger: ALERT,
    };
    Theme::custom_with_fn("btm-lobby", palette, extended)
}

fn extended(p: Palette) -> Extended {
    let on = |color| Pair { color, text: TEXT };
    let ink = |color| Pair { color, text: INK };
    let dim = |color| on(mix(color, HULL, 0.85));
    let bright = |color| ink(mix(color, Color::WHITE, 0.25));
    Extended {
        background: Background {
            base: on(HULL),
            weakest: on(PLATE),
            weaker: on(color!(0x1a252c)),
            weak: on(STEEL),
            neutral: on(color!(0x2a3b46)),
            strong: on(EDGE),
            stronger: on(color!(0x476170)),
            strongest: on(color!(0x4e6878)),
        },
        primary: Primary {
            base: ink(p.primary),
            weak: dim(p.primary),
            strong: bright(p.primary),
        },
        // iced draws its secondary text and placeholders in the base colour.
        secondary: Secondary {
            base: ink(MUTED),
            weak: on(STEEL),
            strong: bright(MUTED),
        },
        success: Success {
            base: ink(p.success),
            weak: dim(p.success),
            strong: bright(p.success),
        },
        warning: Warning {
            base: ink(p.warning),
            weak: dim(p.warning),
            strong: bright(p.warning),
        },
        danger: Danger {
            base: ink(p.danger),
            weak: dim(p.danger),
            strong: bright(p.danger),
        },
        is_dark: true,
    }
}

/// A button for a page's main action; `button::secondary` and `button::danger` are for the rest.
pub fn button<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>) -> Button<'a, M> {
    iced::widget::button(content)
        .padding([5, 12])
        .style(button::primary)
}

pub mod button {
    use super::*;
    pub use iced::widget::button::{Status, Style};

    pub fn primary(_: &Theme, status: Status) -> Style {
        plate(ACCENT, INK, ACCENT, status)
    }

    pub fn secondary(_: &Theme, status: Status) -> Style {
        plate(STEEL, TEXT, EDGE, status)
    }

    /// An outline until it is hovered, so a row of these doesn't shout.
    pub fn danger(_: &Theme, status: Status) -> Style {
        match status {
            Status::Hovered | Status::Pressed => plate(ALERT, INK, ALERT, status),
            _ => plate(PLATE, ALERT, mix(ALERT, HULL, 0.5), status),
        }
    }

    /// Words to press, for a small action beside a field.
    pub fn text(_: &Theme, status: Status) -> Style {
        Style {
            text_color: match status {
                Status::Hovered | Status::Pressed => mix(ACCENT, Color::WHITE, 0.25),
                Status::Active => ACCENT,
                Status::Disabled => mix(TEXT, PLATE, 0.7),
            },
            ..Style::default()
        }
    }

    /// A tab of the header; `open` is the page being shown.
    pub fn tab(open: bool) -> impl Fn(&Theme, Status) -> Style {
        move |_, status| match (open, status) {
            (true, _) => plate(mix(ACCENT, HULL, 0.88), TEXT, ACCENT, Status::Active),
            (false, Status::Active) => Style {
                text_color: MUTED,
                ..Style::default()
            },
            (false, _) => plate(STEEL, TEXT, EDGE, Status::Active),
        }
    }

    fn plate(face: Color, text_color: Color, edge: Color, status: Status) -> Style {
        let light = match status {
            Status::Active | Status::Disabled => 0.015,
            Status::Hovered => 0.08,
            Status::Pressed => 0.0,
        };
        let top = mix(face, Color::WHITE, light);
        let sheen = Linear::new(Radians(std::f32::consts::PI))
            .add_stop(0.0, top)
            .add_stop(1.0, mix(top, HULL, 0.2));
        let style = Style {
            background: Some(Gradient::Linear(sheen).into()),
            text_color,
            border: border(edge),
            ..Style::default()
        };
        if status != Status::Disabled {
            return style;
        }
        Style {
            background: Some(mix(face, PLATE, 0.95).into()),
            text_color: mix(TEXT, PLATE, 0.7),
            border: border(STEEL),
            ..style
        }
    }
}

fn border(color: Color) -> Border {
    Border {
        color,
        width: 1.0,
        radius: Radius::new(3),
    }
}

/// The style of a panel, which holds one group of a page.
pub fn panel(_: &Theme) -> container::Style {
    container::Style {
        background: Some(PLATE.into()),
        border: border(STEEL),
        ..container::Style::default()
    }
}

/// The style of a message the player should notice.
pub fn notice(_: &Theme) -> container::Style {
    container::Style {
        background: Some(STEEL.into()),
        border: border(ACCENT),
        ..container::Style::default()
    }
}

/// The style of a frame around a page of someone else's text; nothing of the lobby's looks like it.
pub fn foreign(_: &Theme) -> container::Style {
    container::Style {
        background: Some(PAPER.into()),
        border: Border {
            color: CAUTION,
            width: 2.0,
            radius: Radius::new(0),
        },
        ..container::Style::default()
    }
}

/// A panel around `content`, as wide as the page.
pub fn group<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Container<'a, M> {
    container(content).padding(PAD).width(Fill).style(panel)
}

/// The bar at the top or the bottom of the window.
pub fn bar<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Container<'a, M> {
    container(content)
        .padding([GAP, PAD])
        .width(Fill)
        .style(|_| container::Style {
            background: Some(PLATE.into()),
            ..container::Style::default()
        })
}

/// A page's title.
pub fn title<'a>(label: impl text::IntoFragment<'a>) -> Text<'a> {
    text(label).size(TITLE).font(DISPLAY)
}

/// The title of a group.
pub fn section<'a, M: 'a>(label: &'a str) -> Element<'a, M> {
    let mark = container(space().width(4).height(SECTION - 3.0)).style(|_| container::Style {
        background: Some(ACCENT.into()),
        ..container::Style::default()
    });
    row![mark, text(label).size(SECTION).font(DISPLAY)]
        .spacing(GAP)
        .align_y(Alignment::Center)
        .into()
}

/// What a page says when it has nothing to list, and what to do about it.
pub fn empty<'a, M: 'a>(says: &'a str, hint: &'a str) -> Element<'a, M> {
    group(
        column![
            text(says).font(DISPLAY).size(SECTION),
            text(hint).size(14).style(text::secondary),
        ]
        .spacing(GAP / 2.0)
        .align_x(Alignment::Center),
    )
    .padding(PAD * 2.0)
    .align_x(Alignment::Center)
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
    let color = match tone {
        Tone::Good => GOOD,
        Tone::Alert => ALERT,
    };
    container(text(label).size(SMALL).color(color))
        .padding([1, 7])
        .style(move |_| container::Style {
            background: Some(tint(color).into()),
            border: border(color),
            ..container::Style::default()
        })
        .into()
}

fn tint(color: Color) -> Color {
    mix(color, HULL, 0.95)
}

#[cfg(test)]
mod tests {
    use super::button::Status;
    use super::*;

    fn readable(what: &str, text: Color, on: Color) {
        let c = text.relative_contrast(on);
        assert!(c >= 4.5, "{what}: {c:.2}");
    }

    #[test]
    fn text_is_readable_on_every_surface() {
        for (at, on) in [HULL, PAPER, PLATE, color!(0x1a252c), STEEL]
            .into_iter()
            .enumerate()
        {
            for text in [TEXT, MUTED, ACCENT, GOOD, CAUTION, ALERT] {
                readable(&format!("{text:?} on surface {at}"), text, on);
            }
        }
        for c in [GOOD, ALERT] {
            readable("a badge", c, tint(c));
        }
    }

    #[test]
    fn the_theme_pairs_readable_colours() {
        let t = theme();
        let p = t.extended_palette();
        let b = p.background;
        for pair in [b.base, b.weakest, b.weaker, b.weak, b.neutral, b.strong]
            .into_iter()
            .chain([b.stronger, b.strongest])
            .chain([p.primary.base, p.primary.weak, p.primary.strong])
            .chain([p.secondary.base, p.secondary.weak, p.secondary.strong])
            .chain([p.success.base, p.success.weak, p.success.strong])
            .chain([p.warning.base, p.warning.weak, p.warning.strong])
            .chain([p.danger.base, p.danger.weak, p.danger.strong])
        {
            readable(&format!("{pair:?}"), pair.text, pair.color);
        }
    }

    #[test]
    fn button_labels_are_readable() {
        let t = theme();
        let check = |what: &str, s: button::Style| {
            let faces = match s.background {
                Some(iced::Background::Gradient(Gradient::Linear(l))) => {
                    l.stops.into_iter().flatten().map(|s| s.color).collect()
                }
                Some(iced::Background::Color(c)) => vec![c],
                None => vec![PLATE],
            };
            for on in faces {
                readable(what, s.text_color, on);
            }
        };
        for status in [Status::Active, Status::Hovered, Status::Pressed] {
            check("primary", button::primary(&t, status));
            check("secondary", button::secondary(&t, status));
            check("danger", button::danger(&t, status));
            check("text", button::text(&t, status));
            check("open tab", button::tab(true)(&t, status));
            check("tab", button::tab(false)(&t, status));
        }
    }
}
