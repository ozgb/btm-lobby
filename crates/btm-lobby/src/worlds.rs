//! The worlds: a landscape along the bottom of the window, and the colours that go with it.
//!
//! One is picked at random each time the lobby starts, unless the settings name one. The pictures
//! are the lobby's own, rendered for it; nothing in them is from the game.

use std::cell::RefCell;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use iced::widget::image::{self, FilterMethod, Handle};
use iced::widget::space;
use iced::{Color, ContentFit, Element, Fill, Size, Theme, color};

use crate::theme;

/// The size of every picture, in its own pixels: low, so that it stays a skyline under the page,
/// and wide enough for a large window without larger pixels.
const WIDTH: usize = 1280;
const HEIGHT: usize = 76;
/// The rows in which the sky fades.
const FADE: usize = 24;
/// Fewer rows than this say nothing, so the picture is left out.
const ROWS_MIN: usize = 40;
/// The window's pixels to one of the picture's.
const SCALE: f32 = 2.0;

pub struct World {
    pub name: &'static str,
    /// Behind everything.
    pub ground: Color,
    pub text: Color,
    /// Text of less weight.
    pub muted: Color,
    /// Borders, and lesser text on the light row.
    pub line: Color,
    /// The one main button of a page, and its label.
    pub action: Color,
    pub on_action: Color,
    /// Good news, and the button that accepts a player.
    pub good: Color,
    /// Bad news.
    pub bad: Color,
    /// Marks the page being shown.
    pub mark: Color,
    png: &'static [u8],
    /// A planet or moon (centre and radius), which stays whole while the sky around it fades.
    keep: Option<[f32; 3]>,
    /// Whether the sky fades into the ground's colour; a black one already is it.
    fades: bool,
}

pub static WORLDS: [World; 5] = [
    World {
        name: "Rust",
        ground: color!(0x17120e),
        text: color!(0xeadfc8),
        muted: color!(0xad9c82),
        line: color!(0x5a4634),
        action: color!(0xa8431f),
        on_action: color!(0xfff6e4),
        good: color!(0x8e9a4e),
        bad: color!(0xf08a6a),
        mark: color!(0xd9733a),
        png: include_bytes!("../art/rust.png"),
        keep: Some([620.7, 22.2, 14.8]),
        fades: true,
    },
    World {
        name: "Frost",
        ground: color!(0x0c1820),
        text: color!(0xe4efef),
        muted: color!(0x8faab5),
        line: color!(0x3a5563),
        action: color!(0x1f6c9a),
        on_action: color!(0xffffff),
        good: color!(0x8cc4c0),
        bad: color!(0xf79a86),
        mark: color!(0x5fb2d6),
        png: include_bytes!("../art/frost.png"),
        keep: Some([664.1, 19.3, 6.1]),
        fades: true,
    },
    World {
        name: "Lagoon",
        ground: color!(0x0f1d1a),
        text: color!(0xefe8c2),
        muted: color!(0x9db49c),
        line: color!(0x46573f),
        action: color!(0xe0b84a),
        on_action: color!(0x10201c),
        good: color!(0x8fb35a),
        bad: color!(0xf59a78),
        mark: color!(0xe0b84a),
        png: include_bytes!("../art/lagoon.png"),
        keep: None,
        fades: true,
    },
    World {
        name: "Ember",
        ground: color!(0x140a08),
        text: color!(0xffe2b4),
        muted: color!(0xbc937a),
        line: color!(0x6b4030),
        action: color!(0xf0601a),
        on_action: color!(0x140a08),
        good: color!(0xe3b36c),
        bad: color!(0xff8e70),
        mark: color!(0xf0601a),
        png: include_bytes!("../art/ember.png"),
        keep: None,
        fades: true,
    },
    World {
        name: "Eclipse",
        ground: color!(0x000000),
        text: color!(0xe4dfd3),
        muted: color!(0x9c978c),
        line: color!(0x55514a),
        action: color!(0x24699c),
        on_action: color!(0xffffff),
        good: color!(0x9cb56a),
        bad: color!(0xf28f78),
        mark: color!(0x5fa8dc),
        png: include_bytes!("../art/eclipse.png"),
        keep: None,
        fades: false,
    },
];

/// The world being shown, as an index of [`WORLDS`].
static SHOWN: AtomicUsize = AtomicUsize::new(0);

/// Shows the world called `name`, or one at random when there is none of that name.
pub fn choose(name: &str) {
    let at = WORLDS.iter().position(|w| w.name == name);
    SHOWN.store(at.unwrap_or_else(any), Ordering::Relaxed);
}

fn any() -> usize {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |d| d.subsec_micros() as usize) % WORLDS.len()
}

fn shown() -> usize {
    SHOWN.load(Ordering::Relaxed)
}

/// The colours of the world being shown.
pub fn world() -> &'static World {
    &WORLDS[shown()]
}

/// A world's theme, and the one of its light row.
static THEMES: LazyLock<Vec<[Theme; 2]>> =
    LazyLock::new(|| WORLDS.iter().map(theme::themes).collect());

pub fn theme() -> Theme {
    THEMES[shown()][0].clone()
}

pub fn light_theme() -> Theme {
    THEMES[shown()][1].clone()
}

/// Red, green, blue and alpha of a world's picture.
fn pixels(png: &[u8]) -> Vec<u8> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().expect("a picture built in is a PNG");
    let mut out = vec![0; reader.output_buffer_size().expect("a small picture")];
    reader.next_frame(&mut out).expect("a whole picture");
    assert_eq!(out.len(), WIDTH * HEIGHT * 4, "the size of a picture");
    out
}

/// The threshold of an ordered dither at a pixel, above 0 and below 1.
fn threshold(x: usize, y: usize) -> f32 {
    let mut v = 0;
    for bit in 0..3 {
        let (x, y) = (x >> bit & 1, y >> bit & 1);
        v = v * 4 + [[0, 2], [3, 1]][y][x];
    }
    (v as f32 + 0.5) / 64.0
}

/// The middle `columns` and first `rows` of a picture, its sky dissolved into nothing at the top.
fn cut(w: &World, columns: usize, rows: usize) -> Vec<u8> {
    let mut px = pixels(w.png);
    if w.fades {
        fade(&mut px, w.keep);
    }
    let left = (WIDTH - columns) / 2;
    px.chunks(WIDTH * 4)
        .take(rows)
        .flat_map(|row| &row[left * 4..(left + columns) * 4])
        .copied()
        .collect()
}

/// Dissolves the top of a picture, but for the circle `keep`.
fn fade(px: &mut [u8], keep: Option<[f32; 3]>) {
    for y in 0..FADE {
        let t = (y as f32 + 0.5) / FADE as f32;
        let shown = t * t * (3.0 - 2.0 * t);
        for x in 0..WIDTH {
            let kept = keep
                .is_some_and(|[cx, cy, r]| (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) <= r);
            if !kept && shown <= threshold(x, y) {
                let at = (y * WIDTH + x) * 4;
                px[at..at + 4].fill(0);
            }
        }
    }
}

/// The picture in this size. The last one made is kept, as a new handle is a new upload.
fn picture(columns: usize, rows: usize) -> Handle {
    thread_local! {
        static LAST: RefCell<Option<([usize; 3], Handle)>> = const { RefCell::new(None) };
    }
    let key = [shown(), columns, rows];
    LAST.with_borrow_mut(|last| match last {
        Some((k, handle)) if *k == key => handle.clone(),
        _ => {
            let px = cut(&WORLDS[key[0]], columns, rows);
            let handle = Handle::from_rgba(columns as u32, rows as u32, px);
            *last = Some((key, handle.clone()));
            handle
        }
    })
}

/// The most of the window's height the landscape takes.
const SHARE: f32 = 0.24;

/// The pixels of the window to one of the picture's, and the picture's rows, in a window of this size.
fn measure(window: Size) -> (f32, usize) {
    let scale = (window.width / WIDTH as f32).ceil().max(SCALE);
    let rows = ((window.height * SHARE / scale) as usize).min(HEIGHT);
    (scale, if rows < ROWS_MIN { 0 } else { rows })
}

/// How much of a window of this size the landscape takes at the bottom; 0 when it is too low for one.
pub fn landscape_height(window: Size) -> f32 {
    let (scale, rows) = measure(window);
    rows as f32 * scale
}

/// The landscape along the bottom of the window. Its place and height follow from the window's
/// size alone, so that it stays where it is from one page to the next.
///
/// Each of its pixels is two of the window's across, and more only when the window is wider than
/// that makes the picture.
pub fn landscape<'a, M: 'a>(window: Size) -> Element<'a, M> {
    let (scale, rows) = measure(window);
    if rows == 0 {
        return space().into();
    }
    let columns = ((window.width / scale).ceil() as usize).min(WIDTH);
    image::Image::new(picture(columns, rows))
        .content_fit(ContentFit::None)
        .filter_method(FilterMethod::Nearest)
        .scale(scale)
        .width(Fill)
        .height(rows as f32 * scale)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_landscape_is_left_out_of_a_low_window_and_never_more_than_its_share() {
        assert_eq!(landscape_height(Size::new(860.0, 640.0)), 152.0);
        assert_eq!(landscape_height(Size::new(360.0, 320.0)), 0.0);
        for height in 100..2000 {
            let h = height as f32;
            assert!(landscape_height(Size::new(860.0, h)) <= h * SHARE);
        }
    }

    #[test]
    fn every_picture_decodes_and_fades_from_nothing() {
        for w in &WORLDS {
            let px = cut(w, WIDTH, HEIGHT);
            assert_eq!(px.len(), WIDTH * HEIGHT * 4, "{}", w.name);
            let opaque = |y: usize| {
                let row = &px[y * WIDTH * 4..(y + 1) * WIDTH * 4];
                row.chunks(4).filter(|p| p[3] == 255).count()
            };
            assert_eq!(opaque(HEIGHT - 1), WIDTH, "{}", w.name);
            assert_eq!(opaque(0) == 0, w.fades, "{}", w.name);

            // a narrower one is the middle of the whole
            let narrow = cut(w, 200, 50);
            assert_eq!(narrow.len(), 200 * 50 * 4);
            let at = (49 * WIDTH + 540) * 4;
            assert_eq!(narrow[49 * 200 * 4..], px[at..at + 200 * 4]);
        }
    }

    #[test]
    fn the_dither_uses_every_threshold_once() {
        let mut all: Vec<u32> = (0..64)
            .map(|i| (threshold(i % 8, i / 8) * 128.0) as u32)
            .collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 64);
    }

    #[test]
    fn a_world_is_chosen_by_name() {
        assert!(any() < WORLDS.len());
        let at = WORLDS.iter().position(|w| w.name == "Lagoon");
        assert_eq!(at, Some(2));
    }
}
