//! The units of the game directory, and the mod that bans some of them (docs/DESIGN.md 7.9).

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::Path;

use btm_files::pcx::Pcx;
use btm_files::tdf::Document;
use btm_files::vfs::{GameFiles, LoadOutcome};
use iced::widget::image::Handle;
use lobby_core::mods::{Digest, RoomMod, is_unit_name};

use crate::manifest::{Manifest, PartKind};
use crate::maps::{Picture, decode, mounted};
use crate::store::{InstalledMod, Store, sha256};

/// A unit file from a later version of the game than btm plays: btm leaves its unit out of the
/// match (btm's specs/units.md, LoadUnitTypes, step 2).
const NO_UNIT: &[u8] = b"[UNITINFO]\n\t{\n\tVersion=9;\n\t}\n";
/// The longest side of a unit's picture; the game's are 96 by 96.
const PICTURE_MAX: u16 = 512;
const BAN_MOD_NAME: &str = "Banned units";
/// The lists of banned units the store keeps, so that a host who keeps changing its list can't
/// fill a guest's disk.
const BAN_MODS_KEPT: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitInfo {
    /// The unit file's base name in upper case, such as ARMSOLAR.
    pub id: String,
    pub name: String,
    pub description: String,
    pub side: String,
    /// The one the game shows of it, when its files have it.
    pub picture: Option<Picture>,
}

impl UnitInfo {
    /// Whether `query` is part of what is shown of the unit, ignoring case.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        [&self.id, &self.name, &self.description]
            .iter()
            .any(|t| t.to_lowercase().contains(&q))
    }
}

/// Every unit of the game in `game_dir` that can be banned, by side and name. A side's commander
/// can't: without it btm can't start the match.
pub fn scan(game_dir: &Path) -> Result<Vec<UnitInfo>, String> {
    let files = mounted(game_dir)?;
    let commanders = match files.load(b"gamedata\\sidedata.tdf") {
        LoadOutcome::Data(d) => commanders(&d),
        _ => BTreeSet::new(),
    };
    let mut seen = BTreeSet::new();
    let mut units: Vec<UnitInfo> = files
        .list(b"units\\*.fbi", false)
        .iter()
        .filter_map(|file| {
            let id = decode(file.get(..file.len().checked_sub(4)?)?).to_ascii_uppercase();
            if !is_unit_name(&id) || commanders.contains(&id) || !seen.insert(id.clone()) {
                return None;
            }
            match files.load(&[b"units\\".as_slice(), file].concat()) {
                LoadOutcome::Data(fbi) => unit_info(&files, id, &fbi, &commanders),
                _ => None,
            }
        })
        .collect();
    units.sort_by_cached_key(|u| (u.side.clone(), u.name.to_lowercase(), u.id.clone()));
    Ok(units)
}

/// The sides' commanders, by a `sidedata.tdf`.
fn commanders(sidedata: &[u8]) -> BTreeSet<String> {
    let Ok(doc) = Document::parse(sidedata) else {
        return BTreeSet::new();
    };
    let sides = doc.root().sections();
    sides
        .filter_map(|s| s.last_value("commander"))
        .map(|c| decode(c).to_ascii_uppercase())
        .collect()
}

/// The commanders a mod of the store gives the sides, when it changes them.
pub fn mod_commanders(store: &Store, m: &InstalledMod) -> BTreeSet<String> {
    let sidedata = m.manifest.parts.iter().find(|p| {
        matches!(&p.kind, PartKind::Data { path, .. }
            if path.eq_ignore_ascii_case("gamedata/sidedata.tdf"))
    });
    sidedata
        .and_then(|p| store.small_file(&p.digest))
        .map(|d| commanders(&d))
        .unwrap_or_default()
}

/// `unitpics\\<name>.pcx`, in its own colours.
fn unit_picture(files: &GameFiles, name: &[u8]) -> Option<Picture> {
    let path = [b"unitpics\\".as_slice(), name, b".pcx"].concat();
    let LoadOutcome::Data(d) = files.load(&path) else {
        return None;
    };
    // the sides come first in the file: a huge picture isn't worth decoding
    let side = |at: usize| Some(u16::from_le_bytes([*d.get(at)?, *d.get(at + 1)?]));
    let long = |from, to| Some(side(to)?.checked_sub(side(from)?)? >= PICTURE_MAX);
    if long(4, 8)? || long(6, 10)? {
        return None;
    }
    let p = Pcx::parse(&d).ok()?;
    let (width, height) = (u32::from(p.width), u32::from(p.height));
    let colors = p.pixels.iter().map(|&i| p.palette[usize::from(i)]);
    let rgba: Vec<u8> = colors.flat_map(|c| [c.r, c.g, c.b, 255]).collect();
    Some(Picture {
        width,
        height,
        handle: Handle::from_rgba(width, height, rgba),
    })
}

fn unit_info(
    files: &GameFiles,
    id: String,
    fbi: &[u8],
    commanders: &BTreeSet<String>,
) -> Option<UnitInfo> {
    let doc = Document::parse(fbi).ok()?;
    let info = doc.root().section("UNITINFO")?;
    let text = |key: &str| info.last_value(key).map(decode).unwrap_or_default();
    // btm goes by this name, which a file may not share
    let unit_name = text("unitname").to_ascii_uppercase();
    if commanders.contains(&unit_name) {
        return None;
    }
    let picture = Some(unit_name)
        .filter(|n| is_unit_name(n))
        .and_then(|n| unit_picture(files, n.as_bytes()))
        .or_else(|| unit_picture(files, id.as_bytes()));
    let name = text("name");
    Some(UnitInfo {
        name: if name.is_empty() { id.clone() } else { name },
        description: text("description"),
        side: text("side").to_uppercase(),
        picture,
        id,
    })
}

/// The manifest of the mod that bans these units. Every lobby must make the same bytes, so a
/// change here keeps players on different versions of the lobby apart.
fn ban_manifest(bans: &[String]) -> String {
    let blob = sha256(NO_UNIT);
    let parts: Vec<String> = bans
        .iter()
        .map(|u| format!(r#"{{"kind":"data","digest":"{blob}","path":"units/{u}.FBI"}}"#))
        .collect();
    format!(
        r#"{{"format":1,"name":"{BAN_MOD_NAME}","version":"1","parts":[{}]}}"#,
        parts.join(",")
    )
}

fn ban_digest(bans: &[String]) -> Digest {
    sha256(ban_manifest(bans).as_bytes())
}

/// The mod of a room that bans these units; `None` when there are none.
pub fn ban_mod(bans: BTreeSet<String>) -> Option<RoomMod> {
    let bans: Vec<String> = bans.into_iter().collect();
    (!bans.is_empty()).then(|| RoomMod {
        bans: bans.clone(),
        ..RoomMod::new(ban_digest(&bans))
    })
}

/// Whether a mod of a room does what it says about banned units.
pub fn bans_as_said(m: &RoomMod) -> bool {
    m.bans.is_empty() || m.digest == ban_digest(&m.bans)
}

/// Whether a mod of the store is a list of banned units, which players don't pick as a mod.
pub fn is_ban_mod(m: &Manifest) -> bool {
    let blob = sha256(NO_UNIT);
    m.name == BAN_MOD_NAME
        && !m.parts.is_empty()
        && m.parts
            .iter()
            .all(|p| p.digest == blob && matches!(p.kind, PartKind::Data { .. }))
}

/// Takes the oldest lists of banned units out of the store, but never the one of `bans`.
pub fn drop_old_ban_mods(store: &Store, mods: &mut Vec<InstalledMod>, bans: &[String]) {
    let current = ban_digest(bans);
    let old = mods.iter().map(|m| (m.digest, &m.manifest));
    let mut old: Vec<Digest> = old
        .filter(|(d, m)| *d != current && is_ban_mod(m))
        .map(|(d, _)| d)
        .collect();
    old.sort_by_cached_key(|d| Reverse(store.kept_at(d)));
    for d in old.iter().skip(BAN_MODS_KEPT) {
        store.remove(d);
        mods.retain(|m| m.digest != *d);
    }
}

/// Puts the mod that bans these units in the store.
pub fn keep_ban_mod(store: &Store, bans: &[String]) -> Result<(), String> {
    if bans.is_empty() || store.installed(&ban_digest(bans)).is_some() {
        return Ok(());
    }
    store.put(NO_UNIT)?;
    store.put(ban_manifest(bans).as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(units: &[&str]) -> BTreeSet<String> {
        units.iter().map(|u| u.to_string()).collect()
    }

    #[test]
    fn a_ban_list_makes_the_same_mod_in_every_lobby() {
        let m = ban_mod(set(&["CORLAB", "ARMSOLAR"])).unwrap();
        assert_eq!(m.bans, ["ARMSOLAR", "CORLAB"]);
        assert_eq!(
            m.digest.to_string(),
            "fea17c529c38015dab44440e0e839bbe20c32095ee4457566b0c1c6e9278571b"
        );
        assert!(bans_as_said(&m));
        let lie = RoomMod {
            bans: vec!["ARMSOLAR".into()],
            ..m
        };
        assert!(!bans_as_said(&lie));
        assert_eq!(ban_mod(set(&[])), None);
    }

    #[test]
    fn the_ban_mod_is_kept_whole() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        let m = ban_mod(set(&["ARMSOLAR", "CORLAB"])).unwrap();
        keep_ban_mod(&store, &m.bans).unwrap();
        keep_ban_mod(&store, &m.bans).unwrap();
        let kept = store.installed(&m.digest).unwrap();
        assert!(is_ban_mod(&kept.manifest));
        assert_eq!(kept.manifest.parts.len(), 2);

        for n in 0..BAN_MODS_KEPT + 5 {
            keep_ban_mod(&store, &[format!("U{n}")]).unwrap();
        }
        let mut mods = store.scan();
        drop_old_ban_mods(&store, &mut mods, &m.bans);
        assert_eq!(mods.len(), BAN_MODS_KEPT + 1);
        assert_eq!(store.scan(), mods);
        assert!(mods.iter().any(|i| i.digest == m.digest), "the room's own");
    }

    #[test]
    fn a_mod_can_name_other_commanders() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        let side = store.put(b"[SIDE0]{commander=armfark;}").unwrap();
        let json = format!(
            r#"{{"format": 1, "name": "Sides", "version": "1", "parts": [
                {{"kind": "data", "digest": "{side}", "path": "GameData/SideData.tdf"}}]}}"#
        );
        let sides = store.installed(&store.put(json.as_bytes()).unwrap());
        assert_eq!(mod_commanders(&store, &sides.unwrap()), set(&["ARMFARK"]));
    }

    #[test]
    fn units_are_read_without_the_commanders() {
        let dir = tempfile::tempdir().unwrap();
        let put_bytes = |path: &str, bytes: &[u8]| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let put = |path: &str, text: &str| put_bytes(path, text.as_bytes());
        // 2 by 1 pixels of colours 1 and 2
        let mut pcx = vec![0; 128];
        (pcx[0], pcx[1], pcx[8]) = (0x0a, 5, 1);
        pcx.extend([1, 2]);
        let mut palette = [0; 768];
        palette[3..9].copy_from_slice(&[10, 20, 30, 40, 50, 60]);
        pcx.extend(palette);
        put_bytes("unitpics/ARMSOLAR.PCX", &pcx);
        (pcx[8], pcx[9]) = (0, 2);
        put_bytes("unitpics/armllt.pcx", &pcx);
        put(
            "gamedata/sidedata.tdf",
            "[SIDE0]{name=ARM;commander=armcom;}",
        );
        let unit = |name: &str, side: &str| {
            format!("[UNITINFO]{{Name={name};Side={side};Description=Does {name};}}")
        };
        put("units/armcom.fbi", &unit("Commander", "ARM"));
        put("units/corlab.fbi", &unit("Kbot Lab", "CORE"));
        put("units/armsolar.fbi", &unit("Solar Collector", "ARM"));
        put("units/armllt.fbi", &unit("L.L.T.", "ARM"));
        put("units/other.fbi", "[UNITINFO]{UnitName=ARMCOM;}");
        put("units/broken.fbi", "nothing");
        let units = scan(dir.path()).unwrap();
        let ids: Vec<&str> = units.iter().map(|u| u.id.as_str()).collect();
        assert_eq!(ids, ["ARMLLT", "ARMSOLAR", "CORLAB"]);
        assert_eq!(units[1].name, "Solar Collector");
        let picture = units[1].picture.as_ref().unwrap();
        assert_eq!((picture.width, picture.height), (2, 1));
        let Handle::Rgba { pixels, .. } = &picture.handle else {
            panic!("{picture:?}");
        };
        assert_eq!(pixels[..], [10, 20, 30, 255, 40, 50, 60, 255]);
        assert_eq!(units[0].picture, None, "too large");
        assert_eq!(units[2].picture, None);
        assert!(units[1].matches(" solar"));
        assert!(!units[1].matches("lab"));
        assert!(scan(&dir.path().join("none")).is_err());
    }
}
