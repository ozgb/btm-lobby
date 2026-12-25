//! The colour of a seat: its list in the room, and the picker of a colour of the player's own.

use btm_lobby::colors::Hsl;
use btm_lobby::lobby::ColorPicker;
use iced::gradient::Linear;
use iced::widget::column;
use iced::widget::slider::{self, Handle, HandleShape, Rail};
use iced::{Gradient, Radians};
use lobby_core::protocol::{Rgb, Seat};

use super::*;

const BIG_SWATCH: f32 = 96.0;
const RECENT_SWATCH: f32 = 34.0;

/// The colours a seat can take: its own and those no other seat has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorOpt {
    Game(u8),
    Own(Rgb),
    /// Opens the picker.
    Pick,
}

impl fmt::Display for ColorOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ColorOpt::Game(c) => f.write_str(NAMES.get(usize::from(*c)).copied().unwrap_or("?")),
            ColorOpt::Own(c) => write!(f, "#{c}"),
            ColorOpt::Pick => f.write_str("Custom…"),
        }
    }
}

impl ColorOpt {
    fn of(seat: &Seat) -> Self {
        seat.rgb.map_or(ColorOpt::Game(seat.color), ColorOpt::Own)
    }

    fn color(self, lobby: &Lobby) -> Option<Color> {
        match self {
            ColorOpt::Game(c) => {
                let of_game = lobby.player_colors().get(usize::from(c)).copied();
                Some(to_color(Rgb(of_game.unwrap_or_default())))
            }
            ColorOpt::Own(c) => Some(to_color(c)),
            ColorOpt::Pick => None,
        }
    }
}

fn to_color(Rgb([r, g, b]): Rgb) -> Color {
    Color::from_rgb8(r, g, b)
}

fn swatch(color: Color, side: f32) -> Element<'static, Msg> {
    container(space().width(side).height(side))
        .style(move |theme: &Theme| container::Style {
            background: Some(color.into()),
            border: Border {
                color: theme.extended_palette().background.base.text,
                width: 2.0,
                radius: 0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// The colour of a seat this player can't change.
pub fn shown(lobby: &Lobby, seat: &Seat) -> Element<'static, Msg> {
    let opt = ColorOpt::of(seat);
    row![
        swatch(opt.color(lobby).unwrap_or_default(), SWATCH),
        text(opt.to_string())
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .into()
}

/// The colours this seat can take, each with its swatch.
pub fn choice(lobby: &Lobby, seat: &Seat) -> Element<'static, Msg> {
    let slot = seat.slot;
    let current = ColorOpt::of(seat);
    let mut options: Vec<ColorOpt> = (0..COLORS as u8)
        .filter(|c| *c == seat.color || lobby.color_holder(slot, *c).is_none())
        .map(ColorOpt::Game)
        .collect();
    if lobby.takes_own_colors() {
        options.push(ColorOpt::Pick);
    }
    let colors = options.iter().map(|c| c.color(lobby)).collect();
    let list = pick_list(options, Some(current), move |c| match c {
        ColorOpt::Game(c) => Msg::SeatColor(slot, c),
        ColorOpt::Own(_) | ColorOpt::Pick => Msg::OpenColorPicker(slot),
    })
    .padding(iced::Padding::from([7, 10]).left(34))
    .width(Fill);
    stack![
        swatches::with_swatches(list, colors, SWATCH, SWATCH_LEFT),
        container(swatch(current.color(lobby).unwrap_or_default(), SWATCH))
            .padding(iced::Padding::ZERO.left(SWATCH_LEFT))
            .center_y(Fill),
    ]
    .into()
}

pub fn picker<'a>(lobby: &'a Lobby, p: &'a ColorPicker, narrow: bool) -> Element<'a, Msg> {
    let holder = lobby.rgb_holder(p.slot, p.color);
    let says = if !p.is_hex_read() {
        small("Six hex digits, such as D4FF1E")
    } else if let Some(who) = &holder {
        small(format!("{who} has that colour"))
    } else if let Some(who) = lobby.close_color(p.slot, p.color) {
        text(format!("Hard to tell from {who}'s colour")).style(text::warning)
    } else {
        small("Every player sees this colour")
    };
    let on = (p.is_hex_read() && holder.is_none()).then_some(Msg::UseColor(p.color));
    let hex = row![
        text("#"),
        text_input("D4FF1E", &p.hex)
            .on_input(Msg::ColorHex)
            .on_submit_maybe(on.clone())
            .width(110),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    let top = row![
        swatch(to_color(p.color), BIG_SWATCH),
        column![hex, says].spacing(GAP).width(Fill),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center);
    let mut col = column![
        theme::light(top, narrow),
        strip(sliders(p), narrow).padding([PAD * 2.0, 0.0]),
    ];
    let recent = &lobby.settings().recent_colors;
    if !recent.is_empty() {
        let swatches = recent.iter().map(|c| {
            iced::widget::button(swatch(to_color(*c), RECENT_SWATCH))
                .padding(3)
                .style(button::row)
                .on_press(Msg::UseColor(*c))
                .into()
        });
        let list = row(swatches).spacing(GAP).wrap().vertical_spacing(GAP);
        col = col.push(strip(
            theme::field("Recent", "Press one to use it", list, narrow),
            narrow,
        ));
    }
    col.into()
}

pub fn picker_header(lobby: &Lobby, p: &ColorPicker, narrow: bool) -> Element<'static, Msg> {
    let free = p.is_hex_read() && lobby.rgb_holder(p.slot, p.color).is_none();
    let actions = vec![
        quiet("Cancel").on_press(Msg::CloseColorPicker).into(),
        button("Use this colour")
            .on_press_maybe(free.then_some(Msg::UseColor(p.color)))
            .into(),
    ];
    top("Choose a colour".into(), actions, narrow)
}

/// A slider on a rail of the colours it passes. `bends` are the values between which the
/// colours run straight.
fn slide(
    name: &'static str,
    (value, max, unit): (u16, u16, &'static str),
    handle: Rgb,
    bends: &'static [u16],
    at: impl Fn(u16) -> Rgb + 'static,
    to: impl Fn(u16) -> Hsl + 'static,
) -> Element<'static, Msg> {
    let part = move |from: u16, to: u16| {
        let across = |v: u16| f32::from(v - from) / f32::from((to - from).max(1));
        let inner = bends.iter().copied().filter(|b| from < *b && *b < to);
        let mut line = Linear::new(Radians(std::f32::consts::FRAC_PI_2));
        for v in std::iter::once(from).chain(inner) {
            line = line.add_stop(across(v), to_color(at(v)));
        }
        Gradient::Linear(line.add_stop(1.0, to_color(at(to)))).into()
    };
    let rail = iced::widget::slider(0..=max, value, move |v| Msg::PickColor(to(v)))
        .height(26)
        .style(move |theme: &Theme, _| {
            let base = theme.extended_palette().background.base;
            slider::Style {
                rail: Rail {
                    backgrounds: (part(0, value), part(value, max)),
                    width: 14.0,
                    border: Border::default(),
                },
                handle: Handle {
                    shape: HandleShape::Rectangle {
                        width: 10,
                        border_radius: 0.into(),
                    },
                    background: to_color(handle).into(),
                    border_width: 2.0,
                    border_color: base.text,
                },
            }
        });
    row![
        text(name).width(76),
        rail.width(Fill),
        text(format!("{value}{unit}")).width(44),
    ]
    .spacing(PAD)
    .align_y(Alignment::Center)
    .into()
}

fn sliders(p: &ColorPicker) -> Element<'static, Msg> {
    let c = p.hsl;
    let hue = move |hue| Hsl { hue, ..c };
    let saturation = move |v| Hsl {
        saturation: v as u8,
        ..c
    };
    let lightness = move |v| Hsl {
        lightness: v as u8,
        ..c
    };
    // at full strength, as a grey's own would be grey all along
    let pure = |hue| {
        Rgb::from(Hsl {
            hue,
            saturation: 100,
            lightness: 50,
        })
    };
    column![
        slide(
            "Hue",
            (c.hue, 359, "°"),
            p.color,
            &[60, 120, 180, 240, 300],
            pure,
            hue
        ),
        slide(
            "Saturation",
            (c.saturation.into(), 100, "%"),
            p.color,
            &[],
            move |v| saturation(v).into(),
            saturation
        ),
        slide(
            "Lightness",
            (c.lightness.into(), 100, "%"),
            p.color,
            &[50],
            move |v| lightness(v).into(),
            lightness
        ),
    ]
    .spacing(PAD)
    .into()
}
