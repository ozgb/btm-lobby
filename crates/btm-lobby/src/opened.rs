//! The signed note that the player has opened the lobby: `opened.json` in the config folder. Kept so
//! that it is never signed again, which would tell when the lobby was opened last (docs/DESIGN.md 2.8).

use std::path::Path;
use std::{fs, io};

const FILE: &str = "opened.json";

pub fn read(config: &Path) -> Option<String> {
    fs::read_to_string(config.join(FILE)).ok()
}

pub fn keep(config: &Path, note: &str) -> io::Result<()> {
    fs::create_dir_all(config)?;
    let tmp = config.join(format!("{FILE}.tmp"));
    fs::write(&tmp, note)?;
    fs::rename(tmp, config.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("new");
        assert_eq!(read(&config), None);
        keep(&config, "{}").unwrap();
        assert_eq!(read(&config).as_deref(), Some("{}"));
    }
}
