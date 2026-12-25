//! The maps of the game directory and of a game's mods, for the map picker: what btm's skirmish
//! screen reads.
//!
//! A map is a \`maps\<name>.ota\` with a network schema; its picture is the minimap of
//! \`maps\<name>.tnt\` in the colours of \`palettes\palette.pal\`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use btm_files::ota::Ota;
use btm_files::pal::Palette;
use btm_files::vfs::{FindSource, GameFiles, LoadOutcome, ReadAtOutcome};
use iced::widget::image::Handle;
use lobby_core::mods::Digest;
use lobby_core::protocol::MAP_MAX;
use lobby_core::text::clean_text;

use crate::colors::{self, PlayerColors};
use crate::manifest::{Manifest, PartKind, fold};
use crate::store::{InstalledMod, Store};

/// The longest minimap side read; retail minimaps are 252 by 252.
const MINIMAP_MAX: u32 = 1024;
const TNT_HEADER: usize = 0x40;

/// Where a map comes from, in the order the picker shows them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MapSource {
    /// The mod of this name.
    Mod(String),
    TotalAnnihilation,
    CoreContingency,
    BattleTactics,
    /// Another archive of the game directory, by its file name.
    Archive(String),
    /// Loose files of the game directory, and archives with one map each.
    Folder,
}

impl MapSource {
    /// By the name of an archive of the game directory: the ones the game and its expansions
    /// come in, else the archive itself.
    fn of_archive(name: &str) -> Self {
        let n = name.to_ascii_lowercase();
        let numbered = |stem: &str| {
            let digits = n.strip_prefix(stem).and_then(|n| n.strip_suffix(".hpi"));
            digits.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        };
        match n.as_str() {
            "rev31.gp3" | "worlds.hpi" => Self::TotalAnnihilation,
            "ccdata.ccx" | "ccmaps.ccx" | "ccmiss.ccx" => Self::CoreContingency,
            "btdata.ccx" | "btmaps.ccx" => Self::BattleTactics,
            _ if numbered("totala") => Self::TotalAnnihilation,
            _ if numbered("tactics") => Self::BattleTactics,
            _ => Self::Archive(name.to_string()),
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Mod(name) | Self::Archive(name) => name,
            Self::TotalAnnihilation => "Total Annihilation",
            Self::CoreContingency => "The Core Contingency",
            Self::BattleTactics => "Battle Tactics",
            Self::Folder => "Added to your game folder",
        }
    }
}

/// The longest side of a map's picture; a larger minimap is shown smaller.
const PICTURE_MAX: usize = 256;
/// How many bytes the pictures of one list take at most, some 500 maps: the rest go without, so
/// that a small mod naming one minimap thousands of times can't fill the memory.
const PICTURES_MAX: usize = 128 << 20;
/// The longest text shown of a map.
const TEXT_MAX: usize = 1000;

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
    pub source: MapSource,
}

impl MapInfo {
    /// Whether \`query\` is part of the map's name, title or source, ignoring case.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty()
            || self.name.to_lowercase().contains(&q)
            || self.source.label().to_lowercase().contains(&q)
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
    let mut files = mounted(game_dir)?;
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
    let archives = files.mount().mounted;
    let maps = list(&files, &archives, palette.as_ref(), &ModMaps::default());
    Ok(GameData { maps, colors })
}

/// The files a mod's maps are made of, by the path in the game's namespace.
fn is_map_file(path: &str) -> bool {
    let path = fold(path.as_bytes());
    path.strip_prefix(b"MAPS/")
        .is_some_and(|f| !f.contains(&b'/') && (f.ends_with(b".OTA") || f.ends_with(b".TNT")))
}

/// Whether a mod can change which maps there are, or what the picker shows of one.
pub fn changes_maps(m: &Manifest) -> bool {
    let has = m
        .parts
        .iter()
        .any(|p| matches!(&p.kind, PartKind::Data { path, synced: true } if is_map_file(path)));
    has || m.hides.iter().any(|h| {
        let h = fold(h.as_bytes());
        h == b"MAPS" || h.starts_with(b"MAPS/")
    })
}

/// The files of the mods' maps that stay in the store until they are read, by folded path.
#[derive(Default)]
struct ModMaps {
    terrain: HashMap<Vec<u8>, PathBuf>,
    /// The name of the mod each `.ota` is from.
    names: HashMap<Vec<u8>, String>,
}

/// Reads the maps of the game in `game_dir` as `mods`, in load order, leave them.
pub fn scan_with(
    game_dir: &Path,
    store: &Store,
    mods: &[InstalledMod],
) -> Result<Vec<MapInfo>, String> {
    let mut files = mounted(game_dir)?;
    let palette = match files.load(b"palettes\\palette.pal") {
        LoadOutcome::Data(d) => Palette::parse(&d).ok(),
        _ => None,
    };
    let mut from = ModMaps::default();
    let mut headers = Vec::new();
    // parts can share one file
    let mut read: HashMap<Digest, Arc<Vec<u8>>> = HashMap::new();
    // of two mods with a file at one path, btm uses the later one's
    for m in mods.iter().rev() {
        let name = match clean_text(&m.manifest.name, 64) {
            n if n.is_empty() => format!("Mod {}", m.digest.short()),
            n => n,
        };
        for p in &m.manifest.parts {
            let PartKind::Data { path, synced: true } = &p.kind else {
                continue;
            };
            if !is_map_file(path) {
                continue;
            }
            let folded = fold(path.as_bytes());
            if folded.ends_with(b".TNT") {
                from.terrain
                    .entry(folded)
                    .or_insert_with(|| store.path_of(&p.digest));
            } else {
                from.names.entry(folded).or_insert_with(|| {
                    // one too large to be a map's header still goes before an earlier mod's
                    let bytes = read.entry(p.digest).or_insert_with(|| {
                        Arc::new(store.small_file(&p.digest).unwrap_or_default())
                    });
                    headers.push((path.as_bytes().to_vec(), bytes.clone()));
                    name.clone()
                });
            }
        }
    }
    files.set_mod_files(headers);
    let hides = mods.iter().flat_map(|m| &m.manifest.hides);
    files.set_hidden(hides.map(|h| h.as_bytes().to_vec()).collect());
    let archives = files.mount().mounted;
    Ok(list(&files, &archives, palette.as_ref(), &from))
}

/// Every multiplayer map of `files`, sorted by name ignoring case.
fn list(
    files: &GameFiles,
    archives: &[String],
    palette: Option<&Palette>,
    from: &ModMaps,
) -> Vec<MapInfo> {
    let mut seen: Vec<String> = Vec::new();
    let mut pictures = 0;
    let mut maps = Vec::new();
    for entry in files.find(b"maps\\*.ota", -1, 1) {
        // as `GameFiles::list`, with where each file is
        let file = &entry.name;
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
        let terrain = path(base, b".tnt");
        let tnt = match from.terrain.get(&fold(&terrain)) {
            Some(stored) => File::open(stored).ok().and_then(|mut f| {
                read_tnt(|at, len| {
                    let mut bytes = vec![0; len];
                    f.seek(SeekFrom::Start(at)).ok()?;
                    f.read_exact(&mut bytes).ok()?;
                    Some(bytes)
                })
            }),
            None => read_tnt(|at, len| {
                match files.read_at(&terrain, i64::try_from(at).ok()?, i64::try_from(len).ok()?) {
                    ReadAtOutcome::Buffer(b) => Some(b),
                    _ => None,
                }
            }),
        };
        if let Some(mut info) = map_info(&name, &ota, tnt.as_ref(), palette) {
            info.source = match entry.source {
                FindSource::Archive(at) => archives
                    .get(at)
                    .map_or(MapSource::Folder, |a| MapSource::of_archive(a)),
                FindSource::Mod => from
                    .names
                    .get(&fold(&path(base, b".ota")))
                    .map_or(MapSource::Folder, |m| MapSource::Mod(m.clone())),
                FindSource::Disk => MapSource::Folder,
            };
            if let Some(p) = &info.picture {
                pictures += (p.width * p.height * 4) as usize;
            }
            if pictures > PICTURES_MAX {
                info.picture = None;
            }
            maps.push(info);
        }
    }
    // a header for every downloaded map on its own would say nothing its name doesn't
    let mut held: HashMap<MapSource, usize> = HashMap::new();
    for m in &maps {
        *held.entry(m.source.clone()).or_default() += 1;
    }
    for m in &mut maps {
        if matches!(m.source, MapSource::Archive(_)) && held[&m.source] == 1 {
            m.source = MapSource::Folder;
        }
    }
    maps.sort_by_key(|m| m.name.to_lowercase());
    maps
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

/// Reads the header and minimap of a terrain file without reading its tiles. `read` gives the
/// bytes at an offset.
fn read_tnt(mut read: impl FnMut(u64, usize) -> Option<Vec<u8>>) -> Option<TntPart> {
    let head = read(0, TNT_HEADER)?;
    let mut part = tnt_header(&head)?;
    let Some((offset, _)) = minimap_offset(&head) else {
        return Some(part);
    };
    if let Some(dims) = read(u64::from(offset), 8) {
        let (w, h) = (word(&dims, 0), word(&dims, 4));
        if (1..=MINIMAP_MAX).contains(&w)
            && (1..=MINIMAP_MAX).contains(&h)
            && let Some(px) = read(u64::from(offset) + 8, (w * h) as usize)
        {
            part.minimap = Some((w, h, px));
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
    let shown = |bytes: &[u8]| clean_text(&decode(bytes), TEXT_MAX);
    let text = |key: &str| global.first_value(key).map(shown).unwrap_or_default();
    let int = |key: &str| {
        global
            .first_value(key)
            .and_then(|v| decode(v).parse::<i64>().ok())
    };
    let title = shown(&ota.mission_name);
    let mut size = shown(&ota.size);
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
        description: shown(&ota.mission_description),
        players: shown(&ota.num_players),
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
        source: MapSource::Folder,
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
    let step = w.max(h).div_ceil(PICTURE_MAX);
    let mut rgba = Vec::with_capacity(w.div_ceil(step) * h.div_ceil(step) * 4);
    for y in (0..h).step_by(step) {
        for &i in px[y * mw..y * mw + w].iter().step_by(step) {
            let c = palette.colors[usize::from(i)];
            rgba.extend_from_slice(&[c.r, c.g, c.b, 255]);
        }
    }
    Some((w.div_ceil(step) as u32, h.div_ceil(step) as u32, rgba))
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

    /// A mod of the store with these files and hidden paths.
    fn a_mod(store: &Store, name: &str, files: &[(&str, &[u8])], hides: &str) -> InstalledMod {
        let parts: Vec<String> = files
            .iter()
            .map(|(path, bytes)| {
                let digest = store.put(bytes).unwrap();
                format!(r#"{{"kind": "data", "digest": "{digest}", "path": "{path}"}}"#)
            })
            .collect();
        let json = format!(
            r#"{{"format": 1, "name": "{name}", "version": "1", "parts": [{}], "hides": {hides}}}"#,
            parts.join(", ")
        );
        let digest = store.put(json.as_bytes()).unwrap();
        store.installed(&digest).unwrap()
    }

    /// A terrain file with a 4 by 4 minimap all of one colour.
    fn terrain(colour: u8) -> Vec<u8> {
        let mut tnt = vec![0u8; 0x40];
        for (at, v) in [
            (0, btm_files::tnt::VERSION_CANONICAL),
            (4, 16),
            (8, 16),
            (0x28, 0x40),
            (0x2c, 1),
        ] {
            tnt[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        tnt.extend([4u32.to_le_bytes(), 4u32.to_le_bytes()].concat());
        tnt.extend([colour; 16]);
        tnt
    }

    #[test]
    fn an_archive_tells_which_game_a_map_is_from() {
        for (archive, label) in [
            ("totala2.hpi", "Total Annihilation"),
            ("REV31.GP3", "Total Annihilation"),
            ("CCMAPS.CCX", "The Core Contingency"),
            ("btmaps.ccx", "Battle Tactics"),
            ("tactics8.hpi", "Battle Tactics"),
            ("totala.hpi", "totala.hpi"),
            ("AAMaps551.ufo", "AAMaps551.ufo"),
        ] {
            assert_eq!(MapSource::of_archive(archive).label(), label);
        }
    }

    #[test]
    fn a_large_minimap_is_shown_smaller() {
        let large = TntPart {
            width: 4096,
            height: 4096,
            minimap: Some((1024, 1024, vec![3; 1024 * 1024])),
        };
        let (w, h, rgba) = picture_pixels(&large, &palette()).unwrap();
        assert!(w as usize <= PICTURE_MAX && h as usize <= PICTURE_MAX);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }

    #[test]
    fn a_mods_name_is_shown_without_hidden_characters() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().join("store"));
        let labels = |name: &str| {
            let m = a_mod(&store, name, &[("maps/New.ota", OTA)], "[]");
            let maps = scan_with(dir.path(), &store, std::slice::from_ref(&m)).unwrap();
            (maps[0].source.label().to_string(), m.digest.short())
        };
        assert_eq!(labels("Pa\u{202e}ck").0, "Pack");
        let (blank, short) = labels("\u{200b}");
        assert_eq!(blank, format!("Mod {short}"));
    }

    #[test]
    fn mods_add_replace_and_hide_maps() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        std::fs::create_dir_all(game.join("maps")).unwrap();
        std::fs::create_dir_all(game.join("palettes")).unwrap();
        std::fs::write(game.join("palettes/palette.pal"), palette().raw).unwrap();
        for name in ["Old", "Lava Run"] {
            std::fs::write(game.join(format!("maps/{name}.ota")), OTA).unwrap();
        }
        let store = Store::at(dir.path().join("store"));
        let names = |mods: &[InstalledMod]| -> Vec<(String, MapSource)> {
            let maps = scan_with(&game, &store, mods).unwrap();
            maps.into_iter().map(|m| (m.name, m.source)).collect()
        };
        let own = |n: &str| (n.to_string(), MapSource::Folder);
        let of = |n: &str, m: &str| (n.to_string(), MapSource::Mod(m.to_string()));

        let ota = String::from_utf8(OTA.to_vec()).unwrap();
        let other = ota.replace("planet=Lava", "planet=Ice");
        let pack = a_mod(
            &store,
            "Pack",
            &[
                ("maps/New.ota", OTA),
                ("Maps/New.TNT", &terrain(9)),
                ("maps/lava run.ota", OTA),
            ],
            "[]",
        );
        let later = a_mod(
            &store,
            "Later",
            &[("maps/NEW.ota", other.as_bytes())],
            r#"["maps/Old.ota"]"#,
        );
        assert_eq!(names(&[]), [own("Lava Run"), own("Old")]);
        assert_eq!(
            names(std::slice::from_ref(&pack)),
            [of("lava run", "Pack"), of("New", "Pack"), own("Old")]
        );
        let both = [pack.clone(), later.clone()];
        assert_eq!(names(&both), [of("lava run", "Pack"), of("NEW", "Later")]);
        let maps = scan_with(&game, &store, &both).unwrap();
        let new = find(&maps, "new").unwrap();
        assert_eq!(new.planet, "Ice", "the later mod's header");
        assert!(new.picture.is_some(), "with the earlier mod's terrain");
        assert!(new.matches("later"), "found by its mod's name");

        assert!(changes_maps(&pack.manifest) && changes_maps(&later.manifest));
        for (files, hides, changes) in [
            (vec![("units/a.fbi", OTA)], "[]", false),
            (vec![("maps/deep/a.ota", OTA)], "[]", false),
            (vec![], r#"["mapsother"]"#, false),
            (vec![], r#"["maps"]"#, true),
        ] {
            let m = a_mod(&store, "Other", &files, hides);
            assert_eq!(changes_maps(&m.manifest), changes, "{files:?} {hides}");
        }
    }
}
