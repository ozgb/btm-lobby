//! The maps of the game directory, for the map picker: what btm's skirmish screen reads.
//!
//! A map is a \`maps\<name>.ota\` with a network schema; its picture is the minimap of
//! \`maps\<name>.tnt\` in the colours of \`palettes\palette.pal\`.

use std::path::Path;

use btm_files::ota::Ota;
use btm_files::pal::Palette;
use btm_files::vfs::{GameFiles, LoadOutcome, ReadAtOutcome};
use iced::widget::image::Handle;
use lobby_core::protocol::MAP_MAX;
use lobby_core::text::clean_text;

use crate::colors::{self, PlayerColors};

/// The longest minimap side read; retail minimaps are 252 by 252.
const MINIMAP_MAX: u32 = 1024;
const TNT_HEADER: usize = 0x40;

/// One map, as the picker shows it.
#[derive(Debug, Clone)]
pub struct MapInfo {
    /// The file's base name: what btm's \`--map\` takes.
    pub name: String,
    /// The header's \`missionname\`, when it says something other than \`name\`.
    pub title: Option<String>,
    pub description: String,
    /// \`numplayers\` as authored, such as "2, 3, 4".
    pub players: String,
    /// \`size\` as authored, else from the terrain.
    pub size: String,
    pub planet: String,
    pub wind: Option<(i64, i64)>,
    pub tidal: Option<i64>,
    pub gravity: Option<i64>,
    pub picture: Option<Picture>,
}

impl MapInfo {
    /// Whether \`query\` is part of the map's name or title, ignoring case.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty()
            || self.name.to_lowercase().contains(&q)
            || self
                .title
                .as_ref()
                .is_some_and(|t| t.to_lowercase().contains(&q))
    }

    /// Why a room can't use this map, if it can't: the protocol cleans map names and cuts
    /// them to `MAP_MAX`, and btm would get a name it can't find.
    pub fn room_problem(&self) -> Option<&'static str> {
        if clean_text(&self.name, MAP_MAX) == self.name {
            None
        } else if self.name.chars().count() > MAP_MAX {
            Some("Name too long for the lobby")
        } else {
            Some("Name the lobby can't send")
        }
    }
}

/// A map's minimap or a unit's picture, made once so the window uploads it once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub handle: Handle,
}

/// The map named \`name\` (ignoring case, as btm's lookup does).
pub fn find<'a>(maps: &'a [MapInfo], name: &str) -> Option<&'a MapInfo> {
    let name = name.trim();
    maps.iter().find(|m| m.name.eq_ignore_ascii_case(name))
}

/// What the lobby shows of the game directory.
#[derive(Debug, Clone)]
pub struct GameData {
    /// Every multiplayer map, sorted by name ignoring case.
    pub maps: Vec<MapInfo>,
    /// `None` when the game's files don't have them.
    pub colors: Option<PlayerColors>,
}

/// Reads the maps and player colours of the game in `game_dir`.
pub fn scan(game_dir: &Path) -> Result<GameData, String> {
    let files = mounted(game_dir)?;
    let palette = match files.load(b"palettes\\palette.pal") {
        LoadOutcome::Data(d) => Palette::parse(&d).ok(),
        _ => None,
    };
    let colors = palette
        .as_ref()
        .and_then(|p| match files.load(b"anims\\fx.gaf") {
            LoadOutcome::Data(d) => colors::from_game(d.to_vec(), p),
            _ => None,
        });
    let mut seen: Vec<String> = Vec::new();
    let mut maps = Vec::new();
    for file in files.list(b"maps\\*.ota", false) {
        let Some(base) = file
            .len()
            .checked_sub(4)
            .filter(|&i| file[i..].eq_ignore_ascii_case(b".ota"))
            .map(|i| &file[..i])
        else {
            continue;
        };
        let name = decode(base);
        if name.is_empty() || seen.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
            continue;
        }
        seen.push(name.clone());
        let ota = match files.load(&path(base, b".ota")) {
            LoadOutcome::Data(d) => d,
            _ => continue,
        };
        let tnt = read_tnt(&files, &path(base, b".tnt"));
        if let Some(info) = map_info(&name, &ota, tnt.as_ref(), palette.as_ref()) {
            maps.push(info);
        }
    }
    maps.sort_by_key(|m| m.name.to_lowercase());
    Ok(GameData { maps, colors })
}

/// The game's files, archives included.
pub(crate) fn mounted(game_dir: &Path) -> Result<GameFiles, String> {
    if !game_dir.is_dir() {
        return Err(format!("{} is not a directory", game_dir.display()));
    }
    let mut files = GameFiles::new(game_dir);
    // Mounting can reveal more archives; btm repeats it until nothing new appears.
    let mut n = 0;
    while files.mount().mounted.len() > n {
        n = files.archive_count();
    }
    Ok(files)
}

fn path(base: &[u8], ext: &[u8]) -> Vec<u8> {
    [b"maps\\".as_slice(), base, ext].concat()
}

/// What the picker needs of a \`.tnt\`: its size in cells and its minimap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TntPart {
    pub width: u32,
    pub height: u32,
    pub minimap: Option<(u32, u32, Vec<u8>)>,
}

fn word(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4)
        .map_or(0, |w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

/// Reads the header and minimap of a terrain file without reading its tiles.
fn read_tnt(files: &GameFiles, name: &[u8]) -> Option<TntPart> {
    let ReadAtOutcome::Buffer(head) = files.read_at(name, 0, TNT_HEADER as i64) else {
        return None;
    };
    let mut part = tnt_header(&head)?;
    let Some((offset, _)) = minimap_offset(&head) else {
        return Some(part);
    };
    if let ReadAtOutcome::Buffer(dims) = files.read_at(name, i64::from(offset), 8) {
        let (w, h) = (word(&dims, 0), word(&dims, 4));
        if (1..=MINIMAP_MAX).contains(&w) && (1..=MINIMAP_MAX).contains(&h) {
            let at = i64::from(offset) + 8;
            if let ReadAtOutcome::Buffer(px) = files.read_at(name, at, i64::from(w * h)) {
                part.minimap = Some((w, h, px));
            }
        }
    }
    Some(part)
}

fn tnt_header(head: &[u8]) -> Option<TntPart> {
    let version = word(head, 0);
    if version != btm_files::tnt::VERSION_CANONICAL && version != btm_files::tnt::VERSION_LEGACY {
        return None;
    }
    Some(TntPart {
        width: word(head, 4),
        height: word(head, 8),
        minimap: None,
    })
}

/// The minimap's offset and the version's layout, when the header says there is one.
fn minimap_offset(head: &[u8]) -> Option<(u32, bool)> {
    let (offset, present) = match word(head, 0) {
        btm_files::tnt::VERSION_CANONICAL => (word(head, 0x28), word(head, 0x2c) & 1 != 0),
        btm_files::tnt::VERSION_LEGACY => (word(head, 0x38), word(head, 0x3c) & 1 != 0),
        _ => return None,
    };
    (present && offset != 0).then_some((offset, true))
}

/// The picker's view of one map, or \`None\` when it isn't a multiplayer map.
pub fn map_info(
    name: &str,
    ota: &[u8],
    tnt: Option<&TntPart>,
    palette: Option<&Palette>,
) -> Option<MapInfo> {
    let ota = Ota::parse(ota).ok()?;
    if !ota.has_network_schema() {
        return None;
    }
    let global = ota.global()?;
    let text = |key: &str| global.first_value(key).map(decode).unwrap_or_default();
    let int = |key: &str| {
        global
            .first_value(key)
            .and_then(|v| decode(v).parse::<i64>().ok())
    };
    let title = decode(&ota.mission_name);
    let mut size = decode(&ota.size);
    if size.is_empty()
        && let Some(t) = tnt
    {
        // A cell is 16 pixels and a map unit 512.
        size = format!("{} x {}", t.width / 32, t.height / 32);
    }
    let wind = match (int("minwindspeed"), int("maxwindspeed")) {
        (Some(a), Some(b)) => Some((a, b)),
        _ => None,
    };
    Some(MapInfo {
        name: name.to_string(),
        title: (!title.is_empty() && !title.eq_ignore_ascii_case(name)).then_some(title),
        description: decode(&ota.mission_description),
        players: decode(&ota.num_players),
        size,
        planet: text("planet"),
        wind,
        tidal: int("tidalstrength"),
        gravity: int("gravity"),
        picture: tnt.zip(palette).and_then(|(t, p)| {
            let (width, height, rgba) = picture_pixels(t, p)?;
            Some(Picture {
                width,
                height,
                handle: Handle::from_rgba(width, height, rgba),
            })
        }),
    })
}

/// The minimap cut to the part the map fills, as RGBA.
///
/// TA letterboxes a map into its square minimap from the top left; the part it fills
/// has the aspect of the playable area, which leaves out 32 pixels across and 128 down
/// (as btm's skirmish picture does).
pub fn picture_pixels(tnt: &TntPart, palette: &Palette) -> Option<(u32, u32, Vec<u8>)> {
    let (mw, mh, px) = tnt.minimap.as_ref()?;
    let (mw, mh) = (*mw as usize, *mh as usize);
    if px.len() < mw * mh {
        return None;
    }
    let aw = (16 * u64::from(tnt.width))
        .checked_sub(32)
        .filter(|&v| v > 0)?;
    let ah = (16 * u64::from(tnt.height))
        .checked_sub(128)
        .filter(|&v| v > 0)?;
    let (w, h) = if aw >= ah {
        (mw, ((ah * mw as u64 / aw) as usize).clamp(1, mh))
    } else {
        (((aw * mh as u64 / ah) as usize).clamp(1, mw), mh)
    };
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for &i in &px[y * mw..y * mw + w] {
            let c = palette.colors[usize::from(i)];
            rgba.extend_from_slice(&[c.r, c.g, c.b, 255]);
        }
    }
    Some((w as u32, h as u32, rgba))
}

/// Windows-1252 text, as the retail files are written; control characters dropped.
pub(crate) fn decode(bytes: &[u8]) -> String {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9f => HIGH[usize::from(b - 0x80)],
            _ => char::from(b),
        })
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTA: &[u8] = b"[GlobalHeader]
{
    missionname=Lava Run;
    missiondescription=Two hills and a river of lava.;
    planet=Lava;
    numplayers=2, 3;
    size=8 x 6;
    minwindspeed=100;
    maxwindspeed=2000;
    tidalstrength=20;
    gravity=112;
    [Schema 0]
    {
        Type=Network 1;
        [specials]
        {
            [special0] { specialwhat=StartPos1; XPos=10; ZPos=10; }
            [special1] { specialwhat=StartPos2; XPos=20; ZPos=20; }
            [special2] { specialwhat=metal; }
        }
    }
    [Schema 1]
    {
        Type=Network 2;
        [specials]
        {
            [special0] { specialwhat=StartPos1; }
            [special1] { specialwhat=StartPos2; }
            [special2] { specialwhat=StartPos3; }
        }
    }
}
";

    fn palette() -> Palette {
        let mut raw = vec![0u8; 1024];
        for i in 0..256 {
            raw[i * 4] = i as u8;
            raw[i * 4 + 1] = 255 - i as u8;
            raw[i * 4 + 2] = 7;
        }
        Palette::parse(&raw).unwrap()
    }

    #[test]
    fn reads_the_header_of_a_multiplayer_map() {
        let m = map_info("lava run", OTA, None, None).unwrap();
        assert_eq!(m.name, "lava run");
        assert_eq!(
            m.title, None,
            "a title that only differs in case is the name"
        );
        assert_eq!(m.description, "Two hills and a river of lava.");
        assert_eq!(m.players, "2, 3");
        assert_eq!(m.size, "8 x 6");
        assert_eq!(m.planet, "Lava");
        assert_eq!(m.wind, Some((100, 2000)));
        assert_eq!(m.tidal, Some(20));
        assert_eq!(m.gravity, Some(112));
        assert!(m.picture.is_none());
        assert!(m.matches("LAVA"));
        assert!(!m.matches("desert"));
    }

    #[test]
    fn leaves_out_a_map_with_no_network_schema() {
        let ota = b"[GlobalHeader]\n{\nmissionname=Arm 1;\n[Schema 0]\n{\ntype=Easy;\n}\n}\n";
        assert!(map_info("arm01", ota, None, None).is_none());
        assert!(map_info("bad", b"[Other]\n{\n}\n", None, None).is_none());
    }

    #[test]
    fn the_picture_is_the_part_of_the_minimap_the_map_fills() {
        // 16 by 24 cells: the playable area is 224 by 256 pixels, taller than wide.
        let (mw, mh) = (8u32, 8u32);
        let px: Vec<u8> = (0..mw * mh).map(|i| i as u8).collect();
        let tnt = TntPart {
            width: 16,
            height: 24,
            minimap: Some((mw, mh, px)),
        };
        let (w, h, rgba) = picture_pixels(&tnt, &palette()).unwrap();
        assert_eq!((w, h), (7, 8));
        assert_eq!(rgba.len(), 7 * 8 * 4);
        // second row, first pixel: index 8
        assert_eq!(&rgba[7 * 4..7 * 4 + 4], &[8, 247, 7, 255]);
        let m = map_info("Lava Run", OTA, Some(&tnt), Some(&palette())).unwrap();
        let p = m.picture.unwrap();
        assert_eq!((p.width, p.height), (7, 8));
    }

    #[test]
    fn a_wide_map_keeps_the_top_rows() {
        let tnt = TntPart {
            width: 64,
            height: 32,
            minimap: Some((10, 10, vec![1; 100])),
        };
        // 992 by 384 pixels across a 10 pixel square
        assert_eq!(
            picture_pixels(&tnt, &palette()).map(|p| (p.0, p.1)),
            Some((10, 3))
        );
    }

    #[test]
    fn no_picture_from_a_short_or_tiny_minimap() {
        let pal = palette();
        let short = TntPart {
            width: 16,
            height: 16,
            minimap: Some((8, 8, vec![0; 10])),
        };
        assert!(picture_pixels(&short, &pal).is_none());
        let tiny = TntPart {
            width: 2,
            height: 8,
            minimap: Some((8, 8, vec![0; 64])),
        };
        assert!(picture_pixels(&tiny, &pal).is_none());
    }

    #[test]
    fn reads_a_minimap_from_the_game_directory() {
        let dir = tempfile::tempdir().unwrap();
        let maps = dir.path().join("maps");
        std::fs::create_dir_all(&maps).unwrap();
        std::fs::create_dir_all(dir.path().join("palettes")).unwrap();
        std::fs::write(dir.path().join("palettes/palette.pal"), palette().raw).unwrap();
        std::fs::write(maps.join("Lava Run.ota"), OTA).unwrap();
        std::fs::write(
            maps.join("Campaign.ota"),
            b"[GlobalHeader]\n{\n[Schema 0]\n{\ntype=Easy;\n}\n}\n",
        )
        .unwrap();
        let mut tnt = vec![0u8; 0x40];
        let put =
            |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut tnt, 0, btm_files::tnt::VERSION_CANONICAL);
        put(&mut tnt, 4, 16);
        put(&mut tnt, 8, 16);
        put(&mut tnt, 0x28, 0x40);
        put(&mut tnt, 0x2c, 1);
        tnt.extend_from_slice(&4u32.to_le_bytes());
        tnt.extend_from_slice(&4u32.to_le_bytes());
        tnt.extend(0u8..16);
        std::fs::write(maps.join("Lava Run.tnt"), &tnt).unwrap();
        std::fs::write(maps.join(format!("{}.ota", "L".repeat(MAP_MAX + 1))), OTA).unwrap();

        let data = scan(dir.path()).unwrap();
        assert!(data.colors.is_none(), "no fx.gaf");
        let found = data.maps;
        assert_eq!(
            found.len(),
            2,
            "the campaign mission is not a multiplayer map"
        );
        let long = find(&found, &"L".repeat(MAP_MAX + 1)).unwrap();
        assert_eq!(long.room_problem(), Some("Name too long for the lobby"));
        let m = find(&found, "LAVA RUN").unwrap();
        assert_eq!(m.name, "Lava Run");
        // 224 by 128 pixels across 4: 4 by 2
        let p = m.picture.as_ref().unwrap();
        assert_eq!((p.width, p.height), (4, 2));
    }

    #[test]
    fn reads_the_player_colours_from_the_game_directory() {
        let dir = tempfile::tempdir().unwrap();
        for (path, data) in [
            ("palettes/palette.pal", palette().raw),
            ("anims/fx.gaf", colors::tests::fx_gaf(10)),
        ] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        }
        let c = palette().colors[103];
        assert_eq!(
            scan(dir.path()).unwrap().colors.unwrap()[3],
            [c.r, c.g, c.b]
        );
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        assert!(scan(Path::new("/no/such/game/dir")).is_err());
    }

    #[test]
    fn decodes_windows_1252() {
        assert_eq!(decode(b"  Caf\xe9 \x93hot\x94\r\n"), "Café “hot”");
    }
}
