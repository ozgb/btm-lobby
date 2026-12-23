//! The ten player colours, as btm draws them.
//!
//! btm takes a player's colour from the middle of its minimap mark, frame `color` of
//! `radlogo` in `anims\fx.gaf`, in the colours of `palettes\palette.pal`.

use btm_files::gaf::{GafLimits, GafSource};
use btm_files::pal::Palette;
use lobby_core::protocol::MAX_COLOR;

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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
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
