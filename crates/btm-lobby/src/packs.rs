//! The mod packs the player saved (docs/DESIGN.md 7.11): `packs/<pubkey>/<id>.json` in the config
//! folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use lobby_core::PublicKey;
use lobby_core::mods::{RoomMod, check_mods, is_mod_id};
use lobby_core::text::clean_text;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const NAME_MAX: usize = 64;
/// Leaves room for a number in an id's 64 characters.
const ID_FROM_NAME_MAX: usize = 56;
const FILE_MAX: u64 = 1 << 20;
const VERSION: u64 = 1;

/// A list of mods with their order, settings and banned units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pack {
    #[serde(skip)]
    pub id: String,
    v: u64,
    pub name: String,
    pub mods: Vec<RoomMod>,
    /// What else the file has, which saving over the pack keeps.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Pack {
    /// `mods` under this name: over the pack of `all` that has the name, or a new one.
    pub fn named(name: &str, mods: Vec<RoomMod>, all: &[Pack]) -> Option<Self> {
        let name = clean_text(name, NAME_MAX);
        if name.is_empty() {
            return None;
        }
        if let Some(old) = with_name(&name, all) {
            return Some(Self {
                name,
                mods,
                ..old.clone()
            });
        }
        let rest = json!({"description": "", "topics": [], "events": {}});
        Some(Self {
            id: new_id(&name, all),
            v: VERSION,
            name,
            mods,
            rest: rest.as_object().cloned().unwrap_or_default(),
        })
    }

    /// The mods themselves, without the banned units.
    pub fn listed(&self) -> impl Iterator<Item = &RoomMod> {
        self.mods.iter().filter(|m| m.bans.is_empty())
    }
}

/// The pack of this name, whatever its case.
pub fn with_name<'a>(name: &str, all: &'a [Pack]) -> Option<&'a Pack> {
    let name = clean_text(name, NAME_MAX).to_lowercase();
    all.iter().find(|p| p.name.to_lowercase() == name)
}

fn new_id(name: &str, all: &[Pack]) -> String {
    let words: Vec<String> = name
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    let mut base: String = words.join("-").chars().take(ID_FROM_NAME_MAX).collect();
    if base.is_empty() {
        base = "pack".into();
    }
    let taken = |id: &str| all.iter().any(|p| p.id == id);
    if !taken(&base) {
        return base;
    }
    let mut numbered = (2..).map(|n| format!("{base}-{n}"));
    numbered.find(|id| !taken(id)).unwrap_or(base)
}

fn folder(config: &Path, me: &PublicKey) -> PathBuf {
    config.join("packs").join(me.to_hex())
}

fn read_one(path: &Path) -> Option<Pack> {
    let id = path.file_name()?.to_str()?.strip_suffix(".json")?;
    if !is_mod_id(id) || fs::metadata(path).ok()?.len() > FILE_MAX {
        return None;
    }
    let mut pack: Pack = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    pack.id = id.into();
    pack.name = clean_text(&pack.name, NAME_MAX);
    let ok = pack.v == VERSION && !pack.name.is_empty() && check_mods(&pack.mods).is_ok();
    ok.then_some(pack)
}

/// The player's packs by name. A file that can't be read as one is left out, and left alone.
pub fn read(config: &Path, me: &PublicKey) -> Result<Vec<Pack>, String> {
    let dir = folder(config, me);
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let mut all: Vec<Pack> = entries.filter_map(|e| read_one(&e.ok()?.path())).collect();
    all.sort_by_cached_key(|p| (p.name.to_lowercase(), p.id.clone()));
    Ok(all)
}

/// Writes a pack. A new one never takes the place of a file that is there, readable or not.
pub fn save(config: &Path, me: &PublicKey, pack: &Pack, new: bool) -> Result<(), String> {
    let dir = folder(config, me);
    let path = dir.join(format!("{}.json", pack.id));
    let says = |e: io::Error| format!("{}: {e}", path.display());
    if new && path.exists() {
        return Err(format!("{} is there already", path.display()));
    }
    let text = serde_json::to_string_pretty(pack).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(says)?;
    let tmp = dir.join(format!("{}.json.tmp", pack.id));
    fs::write(&tmp, text).map_err(says)?;
    fs::rename(&tmp, &path).map_err(says)
}

pub fn delete(config: &Path, me: &PublicKey, id: &str) -> Result<(), String> {
    let path = folder(config, me).join(format!("{id}.json"));
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use lobby_core::Identity;
    use lobby_core::mods::Digest;

    use super::*;

    fn mods(n: u8) -> Vec<RoomMod> {
        let mut m = RoomMod::new(Digest([n; 32]));
        m.settings.insert("speed".into(), "2".into());
        vec![m, RoomMod::new(Digest([n + 1; 32]))]
    }

    #[test]
    fn a_pack_is_saved_read_replaced_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let me = Identity::generate().public_key();
        assert_eq!(read(dir.path(), &me), Ok(Vec::new()));
        let friday = Pack::named(" Friday night! ", mods(1), &[]).unwrap();
        assert_eq!(
            (&friday.id[..], &friday.name[..]),
            ("friday-night", "Friday night!")
        );
        save(dir.path(), &me, &friday, true).unwrap();
        assert_eq!(read(dir.path(), &me), Ok(vec![friday.clone()]));
        assert!(save(dir.path(), &me, &friday, true).is_err());

        let path = folder(dir.path(), &me).join("friday-night.json");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            text.replace(r#""description": """#, r#""description": "Ours""#),
        )
        .unwrap();
        let all = read(dir.path(), &me).unwrap();
        let again = Pack::named("friday NIGHT!", mods(5), &all).unwrap();
        assert_eq!(again.id, "friday-night");
        save(dir.path(), &me, &again, false).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("Ours"));
        assert_eq!(read(dir.path(), &me).unwrap()[0].mods, mods(5));

        let other = Identity::generate().public_key();
        assert_eq!(read(dir.path(), &other), Ok(Vec::new()));
        delete(dir.path(), &me, "friday-night").unwrap();
        delete(dir.path(), &me, "friday-night").unwrap();
        assert_eq!(read(dir.path(), &me), Ok(Vec::new()));
    }

    #[test]
    fn ids_are_made_of_the_name_and_never_shared() {
        let a = Pack::named("Big: battle", mods(1), &[]).unwrap();
        let b = Pack::named("Big battle", mods(1), std::slice::from_ref(&a)).unwrap();
        assert_eq!([&a.id[..], &b.id[..]], ["big-battle", "big-battle-2"]);
        assert_eq!(Pack::named("雪", mods(1), &[]).unwrap().id, "pack");
        assert_eq!(Pack::named("  ", mods(1), &[]), None);
        let long = Pack::named(&"x".repeat(500), mods(1), &[]).unwrap();
        assert!(is_mod_id(&long.id) && is_mod_id(&format!("{}-9999", long.id)));
    }

    #[test]
    fn files_that_are_no_packs_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let me = Identity::generate().public_key();
        let folder = folder(dir.path(), &me);
        fs::create_dir_all(&folder).unwrap();
        let twice = r#"{"v": 1, "name": "x", "mods": [{"digest": "D"}, {"digest": "D"}]}"#;
        for (file, text) in [
            ("a.json", "{"),
            ("b.json", r#"{"v": 2, "name": "x", "mods": []}"#),
            ("c.json", &twice.replace('D', &"0".repeat(64))),
            ("D.json", r#"{"v": 1, "name": "x", "mods": []}"#),
            ("e.txt", r#"{"v": 1, "name": "x", "mods": []}"#),
        ] {
            fs::write(folder.join(file), text).unwrap();
        }
        assert_eq!(read(dir.path(), &me), Ok(Vec::new()));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 5);
    }
}
