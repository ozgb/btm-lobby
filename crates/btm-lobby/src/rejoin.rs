//! Coming back into a match (docs/DESIGN.md 3.10): what is kept in the run's folder to start btm
//! again, also after the lobby was closed or the computer lost power.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use lobby_core::PublicKey;
use lobby_core::protocol::is_game_id;
use lobby_core::settings::RUNS_DIR;
use lobby_net::{GuestLaunch, ModArg, ModSet, REJOIN_FILE};
use serde::{Deserialize, Serialize};

/// The file in a run's folder that keeps a [`Saved`]. It has the invite code, so only the player
/// can read it, and it goes when the seat's time is over.
pub const SAVED_FILE: &str = "rejoin.json";
/// Larger than any file the lobby writes: a match has at most 64 mods.
const SAVED_MAX: u64 = 1 << 20;

/// What it takes to start a guest's btm again, without the ticket, which btm keeps in
/// `rejoin.txt` and the lobby never reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub game: String,
    pub host: PublicKey,
    pub title: String,
    pub map: String,
    /// The room's build, as a listing names it.
    pub btm: String,
    /// The launch btm was in the match with; its `net_out` is the run's folder.
    pub launch: GuestLaunch,
    /// When btm was last known to be in the match, in Unix seconds.
    pub seen: u64,
}

/// A seat the host may still be keeping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub saved: Saved,
    /// How long the seat is kept, from `rejoin.txt`.
    pub secs: u32,
}

impl Offer {
    pub fn until(&self) -> u64 {
        self.saved.seen.saturating_add(u64::from(self.secs))
    }

    /// The seconds left, 0 once the time is over.
    pub fn left(&self, now: u64) -> u64 {
        self.until().saturating_sub(now)
    }
}

#[derive(Serialize, Deserialize)]
struct File {
    v: u32,
    host: PublicKey,
    title: String,
    map: String,
    btm: String,
    program: PathBuf,
    game_dir: PathBuf,
    port: u16,
    slot: u8,
    name: String,
    store: PathBuf,
    mods: Vec<FileMod>,
    invite: String,
    seen: u64,
}

#[derive(Serialize, Deserialize)]
struct FileMod {
    digest: String,
    settings: BTreeMap<String, String>,
    client_settings: BTreeMap<String, String>,
}

/// Writes `saved` into its run's folder, readable by this player alone.
pub fn save(saved: &Saved) -> std::io::Result<()> {
    let launch = &saved.launch;
    let map = |v: &[(String, String)]| v.iter().cloned().collect();
    let file = File {
        v: 1,
        host: saved.host,
        title: saved.title.clone(),
        map: saved.map.clone(),
        btm: saved.btm.clone(),
        program: launch.btm.clone(),
        game_dir: launch.game_dir.clone(),
        port: launch.port,
        slot: launch.slot,
        name: launch.name.clone(),
        store: launch.mods.store.clone(),
        mods: launch
            .mods
            .mods
            .iter()
            .map(|m| FileMod {
                digest: m.digest.clone(),
                settings: map(&m.settings),
                client_settings: map(&m.client_settings),
            })
            .collect(),
        invite: launch.invite.clone(),
        seen: saved.seen,
    };
    let json = serde_json::to_vec(&file)?;
    std::fs::create_dir_all(&launch.net_out)?;
    // replaced in one step: a computer that loses power keeps the file it had
    let part = launch.net_out.join("rejoin.json.part");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(&part)?;
    out.write_all(&json)?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&part, launch.net_out.join(SAVED_FILE))
}

/// Forgets the way back into the match of this run's folder, the ticket too.
pub fn remove(net_out: &Path) -> std::io::Result<()> {
    for name in [SAVED_FILE, REJOIN_FILE] {
        match std::fs::remove_file(net_out.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

fn read(game: &str, net_out: PathBuf) -> Option<Saved> {
    let mut json = Vec::new();
    let file = std::fs::File::open(net_out.join(SAVED_FILE)).ok()?;
    file.take(SAVED_MAX).read_to_end(&mut json).ok()?;
    let f: File = serde_json::from_slice(&json).ok()?;
    if f.v != 1 {
        return None;
    }
    let pairs = |m: BTreeMap<String, String>| m.into_iter().collect();
    Some(Saved {
        game: game.to_string(),
        host: f.host,
        title: f.title,
        map: f.map,
        btm: f.btm,
        launch: GuestLaunch {
            btm: f.program,
            game_dir: f.game_dir,
            port: f.port,
            slot: f.slot,
            mods: ModSet {
                store: f.store,
                mods: f
                    .mods
                    .into_iter()
                    .map(|m| ModArg {
                        digest: m.digest,
                        settings: pairs(m.settings),
                        client_settings: pairs(m.client_settings),
                    })
                    .collect(),
            },
            name: f.name,
            net_out,
            invite: f.invite,
            rejoin: true,
            watch: false,
        },
        seen: f.seen,
    })
}

/// The newest seat that may still be kept, by the runs under `config_dir`. What is kept for
/// seats whose time is over is removed.
pub fn load(config_dir: &Path, now: u64) -> Option<Offer> {
    let runs = std::fs::read_dir(config_dir.join(RUNS_DIR)).ok()?;
    let mut newest: Option<Offer> = None;
    for run in runs.flatten() {
        let name = run.file_name();
        let Some(game) = name.to_str().filter(|g| is_game_id(g)) else {
            continue;
        };
        let dir = run.path();
        if !dir.join(SAVED_FILE).exists() {
            continue;
        }
        let offer = read(game, dir.clone())
            .zip(lobby_net::rejoin_secs(&dir))
            .map(|(saved, secs)| Offer { saved, secs })
            .filter(|o| o.left(now) > 0);
        match offer {
            Some(o) if newest.as_ref().is_none_or(|n| o.until() > n.until()) => newest = Some(o),
            Some(_) => {}
            None => {
                if let Err(e) = remove(&dir) {
                    eprintln!("cannot remove what is kept in {}: {e}", dir.display());
                }
            }
        }
    }
    newest
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = "0123456789abcdef";

    fn saved(config: &Path, seen: u64) -> Saved {
        Saved {
            game: GAME.into(),
            host: lobby_core::identity::Identity::generate().public_key(),
            title: "Friday".into(),
            map: "Lava Run".into(),
            btm: "v0.5.0".into(),
            launch: GuestLaunch {
                btm: "/btm".into(),
                game_dir: "/games/ta".into(),
                port: 40000,
                slot: 1,
                mods: ModSet {
                    store: "/store".into(),
                    mods: vec![ModArg {
                        digest: "a".repeat(64),
                        settings: vec![("deep".into(), "1".into())],
                        client_settings: Vec::new(),
                    }],
                },
                name: "guest".into(),
                net_out: config.join(RUNS_DIR).join(GAME),
                invite: "BTM-AAAA".into(),
                rejoin: true,
                watch: false,
            },
            seen,
        }
    }

    #[test]
    fn what_is_kept_is_read_back_until_the_time_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let kept = saved(dir.path(), 1000);
        let run = kept.launch.net_out.clone();
        save(&kept).unwrap();
        assert_eq!(load(dir.path(), 1000), None, "btm has written no ticket");
        assert!(!run.join(SAVED_FILE).exists());

        save(&kept).unwrap();
        let ticket = "btm-rejoin 1\nslot 1\nsecs 300\nticket 0011\n";
        std::fs::write(run.join(REJOIN_FILE), ticket).unwrap();
        let text = std::fs::read_to_string(run.join(SAVED_FILE)).unwrap();
        assert!(!text.contains("0011"), "the ticket stays where btm put it");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(run.join(SAVED_FILE)).unwrap();
            assert_eq!(mode.permissions().mode() & 0o777, 0o600);
        }
        let offer = load(dir.path(), 1100).unwrap();
        assert_eq!(offer.saved, kept);
        assert_eq!((offer.secs, offer.left(1100)), (300, 200));

        assert_eq!(load(dir.path(), 1300), None);
        assert!(!run.join(SAVED_FILE).exists() && !run.join(REJOIN_FILE).exists());
    }
}
