//! Which direct messages the player has read: `dm-read.json` in the config folder, their ids by the
//! player they came from. The messages themselves stay on the relays (docs/DESIGN.md 2.6).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::{fs, io};

use lobby_core::{EventId, PublicKey};

use crate::lobby::dms::TALK_MAX;

const FILE: &str = "dm-read.json";
/// More than a conversation shows, as they are noted in the order they are read.
const IDS_MAX: usize = TALK_MAX * 2;

pub type ReadIds = BTreeMap<PublicKey, Vec<EventId>>;

pub fn read(config: &Path) -> ReadIds {
    let text = fs::read_to_string(config.join(FILE)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

/// Notes that these messages from `pk` are read.
pub fn mark(config: &Path, pk: PublicKey, ids: &[EventId]) -> io::Result<()> {
    static MARKING: Mutex<()> = Mutex::new(());
    let _one = MARKING.lock().unwrap();
    let mut all = read(config);
    let known = all.entry(pk).or_default();
    for id in ids {
        if !known.contains(id) {
            known.push(*id);
        }
    }
    known.drain(..known.len().saturating_sub(IDS_MAX));
    fs::create_dir_all(config)?;
    let tmp = config.join(format!("{FILE}.tmp"));
    fs::write(&tmp, serde_json::to_string(&all)?)?;
    fs::rename(tmp, config.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lobby_core::Identity;
    use lobby_core::dm::Dm;

    #[test]
    fn the_newest_marks_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b] = [(); 2].map(|()| Identity::generate().public_key());
        let ids: Vec<EventId> = (0..IDS_MAX as u64 + 2)
            .map(|n| Dm::new(a, b, "x", n).unwrap().id)
            .collect();
        assert!(read(dir.path()).is_empty());
        mark(dir.path(), a, &ids[..2]).unwrap();
        mark(dir.path(), b, &ids[..1]).unwrap();
        mark(dir.path(), a, &ids[1..3]).unwrap();
        let first = ReadIds::from([(a, ids[..3].to_vec()), (b, ids[..1].to_vec())]);
        assert_eq!(read(dir.path()), first);
        mark(dir.path(), a, &ids).unwrap();
        assert_eq!(read(dir.path())[&a], ids[2..]);
        fs::write(dir.path().join(FILE), "{").unwrap();
        assert!(read(dir.path()).is_empty());
    }
}
