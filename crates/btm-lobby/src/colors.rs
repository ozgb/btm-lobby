//! The player colours: the game's ten, as btm draws them, and the sums for a player's own.
//!
//! btm takes a player's colour from the middle of its minimap mark, frame `color` of
//! `radlogo` in `anims\fx.gaf`, in the colours of `palettes\palette.pal`.

use btm_files::gaf::{GafLimits, GafSource};
use btm_files::pal::Palette;
use lobby_core::protocol::{MAX_COLOR, Rgb};

pub const COLORS: usize = MAX_COLOR as usize + 1;

/// Red, green and blue of each player colour.
pub type PlayerColors = [[u8; 3]; COLORS];

/// What the colours of the standard game are called, by number.
pub const NAMES: [&str; COLORS] = [
    "Blue",
    "Red",
    "White",
    "Green",
    "Dark blue",
    "Purple",
    "Yellow",
    "Black",
    "Light blue",
    "Tan",
];

/// The standard game's colours, for when the player's files can't be read.
pub const FALLBACK: PlayerColors = [
    [23, 71, 231],
    [211, 43, 0],
    [255, 255, 255],
    [27, 159, 19],
    [7, 31, 123],
    [155, 119, 191],
    [255, 255, 0],
    [0, 0, 0],
    [131, 183, 207],
    [171, 171, 131],
];

/// The colours in the game's own `fx.gaf`, or `None` when it lacks any of them.
pub fn from_game(fx_gaf: Vec<u8>, palette: &Palette) -> Option<PlayerColors> {
    let bank = GafSource::new(fx_gaf, GafLimits::default()).ok()?;
    let mut colors = FALLBACK;
    for (i, color) in colors.iter_mut().enumerate() {
        let logo = bank.frame("radlogo", i, 1 << 16).ok()?;
        if logo.width == 0 || logo.height == 0 {
            return None;
        }
        let (index, _) = logo.at(i32::from(logo.width) / 2, i32::from(logo.height) / 2);
        let c = palette.colors[usize::from(index)];
        *color = [c.r, c.g, c.b];
    }
    Some(colors)
}

/// A colour as the picker's sliders have it: degrees and two percentages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hsl {
    pub hue: u16,
    pub saturation: u8,
    pub lightness: u8,
}

impl From<Rgb> for Hsl {
    fn from(Rgb(c): Rgb) -> Self {
        let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let (chroma, sum) = (max - min, max + min);
        let sixth = if chroma == 0.0 {
            0.0
        } else if max == r {
            ((g - b) / chroma).rem_euclid(6.0)
        } else if max == g {
            (b - r) / chroma + 2.0
        } else {
            (r - g) / chroma + 4.0
        };
        let saturation = if chroma == 0.0 {
            0.0
        } else {
            chroma / (1.0 - (sum - 1.0).abs())
        };
        Hsl {
            hue: (sixth * 60.0).round() as u16 % 360,
            saturation: (saturation * 100.0).round() as u8,
            lightness: (sum * 50.0).round() as u8,
        }
    }
}

impl From<Hsl> for Rgb {
    fn from(c: Hsl) -> Self {
        let (s, l) = (
            f32::from(c.saturation) / 100.0,
            f32::from(c.lightness) / 100.0,
        );
        let reach = s * l.min(1.0 - l);
        Rgb([0.0, 8.0, 4.0].map(|n| {
            let k = (n + f32::from(c.hue) / 30.0) % 12.0;
            let v = l - reach * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
            (v * 255.0).round() as u8
        }))
    }
}

/// Colours nearer than this are hard to tell apart on small units. The standard game's two
/// nearest are 35 apart.
const TOO_CLOSE: f32 = 25.0;

/// Whether two players in these colours are hard to tell apart.
pub fn too_close(a: Rgb, b: Rgb) -> bool {
    difference(a, b) < TOO_CLOSE
}

/// How different two colours look: their distance in CIELAB (ΔE*ab, CIE 1976).
pub fn difference(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (cielab(a), cielab(b));
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

/// L*, a* and b* of an sRGB colour, for its white, D65.
fn cielab(Rgb(c): Rgb) -> [f32; 3] {
    let [r, g, b] = c.map(|v| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let f = |t: f32| {
        if t > 216.0 / 24389.0 {
            t.cbrt()
        } else {
            (24389.0 / 27.0 * t + 16.0) / 116.0
        }
    };
    let x = f((0.41246 * r + 0.35758 * g + 0.18044 * b) / 0.95047);
    let y = f(0.21267 * r + 0.71515 * g + 0.07218 * b);
    let z = f((0.01933 * r + 0.11919 * g + 0.9503 * b) / 1.08883);
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn hsl_goes_both_ways() {
        for (rgb, hsl) in [
            ([255, 0, 0], (0, 100, 50)),
            ([0, 255, 0], (120, 100, 50)),
            ([0, 0, 255], (240, 100, 50)),
            ([255, 255, 0], (60, 100, 50)),
            ([255, 0, 255], (300, 100, 50)),
            ([0, 0, 0], (0, 0, 0)),
            ([255, 255, 255], (0, 0, 100)),
        ] {
            let (hue, saturation, lightness) = hsl;
            let hsl = Hsl {
                hue,
                saturation,
                lightness,
            };
            assert_eq!(Hsl::from(Rgb(rgb)), hsl);
            assert_eq!(Rgb::from(hsl), Rgb(rgb));
        }
        for c in [
            [150, 90, 220],
            [212, 255, 30],
            [7, 31, 123],
            [254, 255, 255],
        ] {
            let back = Rgb::from(Hsl::from(Rgb(c)));
            let off = (0..3).map(|i| back.0[i].abs_diff(c[i])).max();
            assert!(off <= Some(4), "{c:?} became {back}");
        }
    }

    #[test]
    fn close_colours_are_told_by_cielab() {
        let lab = cielab(Rgb([255, 0, 0]));
        for (got, known) in lab.into_iter().zip([53.24, 80.09, 67.2]) {
            assert!((got - known).abs() < 0.1, "{lab:?}");
        }
        assert!((difference(Rgb([0; 3]), Rgb([255; 3])) - 100.0).abs() < 0.1);
        assert!(too_close(Rgb([255, 128, 0]), Rgb([255, 165, 0])));
        assert!(!too_close(Rgb([255, 0, 0]), Rgb([0, 0, 255])));
        for (i, a) in FALLBACK.iter().enumerate() {
            for b in &FALLBACK[i + 1..] {
                assert!(!too_close(Rgb(*a), Rgb(*b)), "{a:?} {b:?}");
            }
        }
    }

    use btm_files::write::{GafWriteEntry, GafWriteFrame, encode_gaf};

    /// An `fx.gaf` whose minimap marks have a ring of 89 around 100 plus the colour.
    pub(crate) fn fx_gaf(frames: u8) -> Vec<u8> {
        let frames = (0..frames)
            .map(|c| GafWriteFrame {
                width: 4,
                height: 4,
                pixels: (0..16)
                    .map(|i| {
                        if [5, 6, 9, 10].contains(&i) {
                            100 + c
                        } else {
                            89
                        }
                    })
                    .collect(),
                ..Default::default()
            })
            .collect();
        encode_gaf(&[GafWriteEntry {
            name: "radlogo".into(),
            loop_: false,
            frames,
        }])
        .unwrap()
    }

    fn palette() -> Palette {
        let raw: Vec<u8> = (0..=255u8).flat_map(|i| [i, 255 - i, 7, 0]).collect();
        Palette::parse(&raw).unwrap()
    }

    #[test]
    fn a_colour_is_the_middle_of_its_minimap_mark() {
        let colors = from_game(fx_gaf(10), &palette()).unwrap();
        assert_eq!(colors[0], [100, 155, 7]);
        assert_eq!(colors[9], [109, 146, 7]);
    }

    #[test]
    fn no_colours_from_a_file_without_all_ten() {
        assert!(from_game(fx_gaf(9), &palette()).is_none());
        assert!(from_game(b"not a gaf".to_vec(), &palette()).is_none());
    }
}
