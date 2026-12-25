//! Which mods came through the download prompt: `downloaded-mods` in the config folder, a digest on
//! each line. The relays can lose a mod's version, and then nothing else tells a stranger's mod
//! from one the player made (docs/DESIGN.md 7.5).

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use lobby_core::mods::Digest;

const FILE: &str = "downloaded-mods";

pub fn read(config: &Path) -> HashSet<Digest> {
    let text = fs::read_to_string(config.join(FILE)).unwrap_or_default();
    text.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

pub fn add(config: &Path, d: Digest) {
    // mods are downloaded at the same time, and a line is written in pieces
    static ADDING: Mutex<()> = Mutex::new(());
    let _one = ADDING.lock().unwrap();
    if read(config).contains(&d) {
        return;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(config.join(FILE));
    if let Err(e) = file.and_then(|mut f| writeln!(f, "{d}")) {
        eprintln!("btm-lobby: could not note the download of a mod: {e}");
    }
}

#[cfg(test)]
mod tests {
    use lobby_core::mods::Digest;

    #[test]
    fn a_download_is_noted_once() {
        let dir = tempfile::tempdir().unwrap();
        assert!(super::read(dir.path()).is_empty());
        let [a, b] = [Digest([1; 32]), Digest([2; 32])];
        for d in [a, b, a] {
            super::add(dir.path(), d);
        }
        assert_eq!(super::read(dir.path()), [a, b].into());
        let text = std::fs::read_to_string(dir.path().join(super::FILE)).unwrap();
        assert_eq!(text.lines().count(), 2);
    }
}
