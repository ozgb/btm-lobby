//! The config directory and `settings.toml` (DESIGN section 1).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::de::IntoDeserializer;
use serde::de::value::Error as ValueError;
use serde::{Deserialize, Deserializer, Serialize};

use crate::PublicKey;
use crate::error::{Error, Result};
use crate::identity::parse_public_key;
use crate::protocol::{Rgb, is_game_id};
use crate::text::clean_text;

/// Replaces the config directory, so two lobbies can run on one machine.
pub const CONFIG_DIR_ENV: &str = "BTM_LOBBY_CONFIG_DIR";
/// Replaces the data directory, where downloaded btm releases and btm's logs are kept.
pub const DATA_DIR_ENV: &str = "BTM_LOBBY_DATA_DIR";
/// Comma-separated relay URLs that replace `Settings::relays`.
pub const RELAYS_ENV: &str = "BTM_LOBBY_RELAYS";
pub const SETTINGS_FILE: &str = "settings.toml";
pub const RUNS_DIR: &str = "runs";
/// Under the data directory: one folder per downloaded btm release.
pub const VERSIONS_DIR: &str = "versions";
/// Under the data directory: what btm printed in the last matches.
pub const LOGS_DIR: &str = "logs";
/// btm's own settings, under `<platform config dir>/btm`.
pub const BTM_CONFIG_FILE: &str = "btm-config.toml";
/// The longest name btm shows, in characters.
pub const NAME_MAX: usize = 12;

/// Own colours kept to choose again.
pub const RECENT_COLORS_MAX: usize = 12;

/// Relays a new install starts with; players can change them in `settings.toml`.
pub const DEFAULT_RELAYS: &[&str] = &[
    "wss://relay.damus.io",
    "wss://nos.lol",
    "wss://relay.primal.net",
];

/// The lobby's config directory: `BTM_LOBBY_CONFIG_DIR`, else `<platform config dir>/btm-lobby`.
pub fn config_dir() -> Result<PathBuf> {
    match std::env::var_os(CONFIG_DIR_ENV) {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => dirs::config_dir()
            .map(|d| d.join("btm-lobby"))
            .ok_or(Error::NoConfigDir),
    }
}

/// The lobby's data directory: `BTM_LOBBY_DATA_DIR`, else `<platform data dir>/btm-lobby`.
pub fn data_dir() -> Result<PathBuf> {
    match std::env::var_os(DATA_DIR_ENV) {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => dirs::data_dir()
            .map(|d| d.join("btm-lobby"))
            .ok_or(Error::NoDataDir),
    }
}

/// The `--net-out` directory of one match; an error unless `game` is a game id.
pub fn run_dir(config_dir: &Path, game: &str) -> Result<PathBuf> {
    // an absolute id would replace the base, and `..` would climb out of it
    if !is_game_id(game) {
        return Err(Error::Protocol(format!("bad game id {game:?}")));
    }
    Ok(config_dir.join(RUNS_DIR).join(game))
}

/// What a desktop notification can be about, each of which the player can mute (DESIGN 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum News {
    Message,
    Request,
    Joined,
    Suggested,
    Accepted,
    Hosting,
    ModUpdate,
    NewBtm,
}

impl News {
    /// In the order the settings list them.
    pub const ALL: [News; 8] = [
        News::Message,
        News::Hosting,
        News::Request,
        News::Joined,
        News::Suggested,
        News::Accepted,
        News::ModUpdate,
        News::NewBtm,
    ];
}

/// The contents of `settings.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Shown in btm; at most [`NAME_MAX`] characters.
    pub name: String,
    pub game_dir: Option<PathBuf>,
    pub relays: Vec<String>,
    /// The local build last chosen, to fill in the host form and the join prompt.
    #[serde(alias = "btm")]
    pub local_btm: Option<PathBuf>,
    /// Offer prereleases (release candidates) in the host and single-player forms.
    pub show_prereleases: bool,
    /// Blossom servers to look for mods' files on, after their authors' own (DESIGN 7.4).
    pub blossom_servers: Vec<String>,
    /// An installed lobby asks GitHub for a newer one when it starts (DESIGN 8).
    pub check_updates: bool,
    /// Look for newer releases of btm while the lobby runs (DESIGN 6).
    pub check_btm: bool,
    /// The landscape and colours of the window, by name; one at random each start when empty.
    pub world: String,
    /// Says in public which mods the player downloads, for their counts (DESIGN 7.10).
    pub count_downloads: bool,
    /// Desktop notifications while the player is in another window (DESIGN 5).
    pub notifications: bool,
    /// What not to notify of while `notifications` is on.
    #[serde(deserialize_with = "readable_news")]
    pub muted_notifications: BTreeSet<News>,
    /// The player's own colours last used, the newest first; at most [`RECENT_COLORS_MAX`].
    #[serde(deserialize_with = "readable_colors")]
    pub recent_colors: Vec<Rgb>,
    /// Players this one wants nothing from (DESIGN 2.7).
    #[serde(deserialize_with = "readable_keys")]
    pub blocked: Vec<PublicKey>,
    /// Those of `blocked` that another account blocked, until the follows of the one imported
    /// since are known: whom it follows is unblocked, rather than unfollowed.
    #[serde(deserialize_with = "readable_keys")]
    pub blocked_before_import: Vec<PublicKey>,
    /// The account whose nsec the player has seen, so the lobby doesn't ask them for a backup.
    #[serde(deserialize_with = "readable_key")]
    pub nsec_viewed: Option<PublicKey>,
    /// The player's own values of mods' client settings, by the mod's name, so that they outlast
    /// its versions (DESIGN 7.8).
    #[serde(deserialize_with = "readable_mod_settings")]
    pub mod_settings: BTreeMap<String, BTreeMap<String, String>>,
}

/// Leaves out what isn't a mod's table or a text in one, as [`readable_colors`] does with colours.
fn readable_mod_settings<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeMap<String, BTreeMap<String, String>>, D::Error> {
    let all = toml::Value::deserialize(d)?;
    let mods = all.as_table().into_iter().flatten();
    Ok(mods
        .filter_map(|(name, of)| {
            let values = of.as_table()?.iter();
            let values = values.filter_map(|(n, v)| Some((n.clone(), v.as_str()?.to_string())));
            Some((name.clone(), values.collect()))
        })
        .collect())
}

/// Leaves out what this version doesn't notify of, as [`readable_colors`] does with colours.
fn readable_news<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<BTreeSet<News>, D::Error> {
    let list = toml::Value::deserialize(d)?;
    let names = list.as_array().into_iter().flatten();
    let names = names.filter_map(|n| n.as_str());
    Ok(names
        .filter_map(|n| {
            News::deserialize(IntoDeserializer::<ValueError>::into_deserializer(n)).ok()
        })
        .collect())
}

/// Leaves out what isn't a key, as [`readable_colors`] does with colours.
fn readable_keys<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<PublicKey>, D::Error> {
    let list = toml::Value::deserialize(d)?;
    let keys = list.as_array().into_iter().flatten();
    Ok(keys
        .filter_map(|k| parse_public_key(k.as_str()?).ok())
        .collect())
}

/// `None` for what isn't a key, as [`readable_keys`] leaves it out.
fn readable_key<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<PublicKey>, D::Error> {
    let key = toml::Value::deserialize(d)?;
    Ok(key.as_str().and_then(|k| parse_public_key(k).ok()))
}

/// Leaves out what isn't a colour, so that a slip in the file doesn't cost the other settings.
fn readable_colors<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<Rgb>, D::Error> {
    let list = toml::Value::deserialize(d)?;
    let colors = list.as_array().into_iter().flatten();
    let colors = colors.filter_map(|c| c.as_str()?.parse().ok());
    Ok(colors.take(RECENT_COLORS_MAX).collect())
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: String::new(),
            game_dir: None,
            relays: DEFAULT_RELAYS.iter().map(|r| r.to_string()).collect(),
            local_btm: None,
            show_prereleases: false,
            blossom_servers: Vec::new(),
            check_updates: true,
            check_btm: true,
            world: String::new(),
            count_downloads: true,
            notifications: true,
            muted_notifications: BTreeSet::new(),
            recent_colors: Vec::new(),
            blocked: Vec::new(),
            blocked_before_import: Vec::new(),
            nsec_viewed: None,
            mod_settings: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Reads `settings.toml` from `dir`; defaults when the file doesn't exist.
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(SETTINGS_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(Error::io(path, e)),
        };
        toml::from_str(&text).map_err(|e| Error::Config {
            path,
            message: e.to_string(),
        })
    }

    /// Writes `settings.toml` into `dir`, creating the directory.
    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        let path = dir.join(SETTINGS_FILE);
        let text = toml::to_string_pretty(self).map_err(|e| Error::Config {
            path: path.clone(),
            message: e.to_string(),
        })?;
        let tmp = dir.join(format!("{SETTINGS_FILE}.tmp"));
        std::fs::write(&tmp, text).map_err(|e| Error::io(&tmp, e))?;
        std::fs::rename(&tmp, &path).map_err(|e| Error::io(path, e))
    }

    /// Puts a colour first in `recent_colors`.
    pub fn note_color(&mut self, color: Rgb) {
        self.recent_colors.retain(|c| *c != color);
        self.recent_colors.insert(0, color);
        self.recent_colors.truncate(RECENT_COLORS_MAX);
    }

    /// Keeps the player's own value of a mod's client setting.
    pub fn set_mod_setting(&mut self, of: &str, name: &str, value: String) {
        let values = self.mod_settings.entry(of.to_string()).or_default();
        values.insert(name.to_string(), value);
    }

    /// Whether first-run setup is done: a name and a game directory.
    pub fn is_complete(&self) -> bool {
        !self.name.trim().is_empty() && self.game_dir.is_some()
    }

    /// Sets the name, trimmed and cut to [`NAME_MAX`] characters.
    pub fn set_name(&mut self, name: &str) {
        self.name = clean_name(name);
    }

    /// The relays to use: `BTM_LOBBY_RELAYS` when set, else `relays`; each checked.
    pub fn effective_relays(&self) -> Result<Vec<String>> {
        let from_env = std::env::var(RELAYS_ENV)
            .ok()
            .filter(|v| !v.trim().is_empty());
        let relays: Vec<String> = match from_env {
            Some(list) => list.split(',').map(|r| r.trim().to_string()).collect(),
            None => self.relays.clone(),
        };
        let relays: Vec<String> = relays.into_iter().filter(|r| !r.is_empty()).collect();
        for relay in &relays {
            check_relay_url(relay)?;
        }
        if relays.is_empty() {
            return Err(Error::NoRelays);
        }
        Ok(relays)
    }
}

/// What btm's own settings say, for first-run defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct BtmConfig {
    pub game_dir: Option<PathBuf>,
}

impl BtmConfig {
    /// `<platform config dir>/btm/btm-config.toml`.
    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("btm").join(BTM_CONFIG_FILE))
    }

    /// Reads the file; empty when it is missing or can't be read, since it only offers defaults.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }
}

/// A name without hidden characters, trimmed and cut to [`NAME_MAX`] characters.
pub fn clean_name(name: &str) -> String {
    clean_text(name, NAME_MAX)
}

/// Checks that `url` is a `ws://` or `wss://` relay URL.
pub fn check_relay_url(url: &str) -> Result<()> {
    let ok = (url.starts_with("ws://") || url.starts_with("wss://"))
        && nostr::prelude::RelayUrl::parse(url).is_ok();
    if ok {
        Ok(())
    } else {
        Err(Error::RelayUrl(url.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path()).unwrap();
        assert_eq!(s, Settings::default());
        assert!(!s.relays.is_empty());
        assert!(!s.is_complete());
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("nested");
        let mut s = Settings::default();
        s.set_name("  Commander Longname  ");
        s.local_btm = Some("/opt/btm/btm-playtest".into());
        s.show_prereleases = true;
        s.check_updates = false;
        s.check_btm = false;
        s.world = "Frost".into();
        s.count_downloads = false;
        s.notifications = false;
        s.muted_notifications = News::ALL.into();
        s.nsec_viewed = Some(crate::Identity::generate().public_key());
        s.note_color(Rgb([212, 255, 30]));
        s.set_mod_setting("Snow. Deep", "tracks", "0".into());
        s.blossom_servers = vec!["https://cdn.example.com".into()];
        s.game_dir = Some("/games/ta".into());
        s.relays = vec!["ws://127.0.0.1:7777".into()];
        s.save(&sub).unwrap();
        let loaded = Settings::load(&sub).unwrap();
        assert_eq!(loaded, s);
        assert_eq!(loaded.name, "Commander Lo");
        assert!(loaded.is_complete());
    }

    #[test]
    fn partial_file_fills_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SETTINGS_FILE), "name = \"x\"\n").unwrap();
        let s = Settings::load(dir.path()).unwrap();
        assert_eq!(s.name, "x");
        assert_eq!(s.relays, Settings::default().relays);
        assert!(s.check_updates && s.check_btm);
    }

    #[test]
    fn recent_colours_are_the_last_used_without_repeats() {
        let mut s = Settings::default();
        for c in (0..20).chain([15]) {
            s.note_color(Rgb([c, 0, 0]));
        }
        let kept: Vec<u8> = s.recent_colors.iter().map(|c| c.0[0]).collect();
        assert_eq!(kept, [15, 19, 18, 17, 16, 14, 13, 12, 11, 10, 9, 8]);
        let file = "name = \"x\"\nrecent_colors = [\"D4FF1E\", \"green\", 112233, \"#0000ff\"]\n";
        let s: Settings = toml::from_str(file).unwrap();
        assert_eq!(s.recent_colors, [Rgb([212, 255, 30]), Rgb([0, 0, 255])]);
        let s: Settings = toml::from_str("name = \"x\"\nrecent_colors = \"D4FF1E\"\n").unwrap();
        assert_eq!((s.name.as_str(), s.recent_colors), ("x", Vec::new()));
    }

    #[test]
    fn an_unknown_muted_notification_is_left_out() {
        let file = "name = \"x\"\nmuted_notifications = [\"new-btm\", \"weather\", 7]\n";
        let s: Settings = toml::from_str(file).unwrap();
        assert_eq!(s.name, "x");
        assert_eq!(s.muted_notifications, [News::NewBtm].into());
        let s: Settings = toml::from_str("name = \"x\"\nmuted_notifications = true\n").unwrap();
        assert_eq!((s.name.as_str(), s.muted_notifications), ("x", [].into()));
    }

    #[test]
    fn a_bad_viewed_key_doesnt_cost_the_other_settings() {
        let s: Settings = toml::from_str("name = \"x\"\nnsec_viewed = true\n").unwrap();
        assert_eq!((s.name.as_str(), s.nsec_viewed), ("x", None));
    }

    #[test]
    fn a_bad_mod_setting_is_left_out() {
        let file = "name = \"x\"\n[mod_settings]\nGlow = 1\n[mod_settings.Snow]\ntracks = \"0\"\ndepth = 3\n";
        let s: Settings = toml::from_str(file).unwrap();
        assert_eq!(s.name, "x");
        assert_eq!(s.mod_settings.len(), 1);
        let snow = [("tracks".to_string(), "0".to_string())];
        assert_eq!(s.mod_settings["Snow"], snow.into());
    }

    #[test]
    fn blocked_players_are_kept_and_a_bad_key_is_left_out() {
        let pk = crate::Identity::generate().public_key();
        let dir = tempfile::tempdir().unwrap();
        let s = Settings {
            blocked: vec![pk],
            ..Settings::default()
        };
        s.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap().blocked, [pk]);
        let npub = crate::identity::npub(&pk);
        let file = format!("name = \"x\"\nblocked = [\"nobody\", 7, \"{npub}\"]\n");
        let s: Settings = toml::from_str(&file).unwrap();
        assert_eq!((s.name.as_str(), s.blocked), ("x", vec![pk]));
    }

    #[test]
    fn an_old_btm_path_becomes_the_local_build() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(SETTINGS_FILE),
            "name = \"x\"\nbtm = \"/opt/btm-playtest\"\ngame_dir = \"/ta\"\n",
        )
        .unwrap();
        let s = Settings::load(dir.path()).unwrap();
        assert_eq!(s.local_btm.as_deref(), Some(Path::new("/opt/btm-playtest")));
        assert!(s.is_complete());
    }

    #[test]
    fn btm_config_gives_defaults_and_tolerates_anything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(BTM_CONFIG_FILE);
        assert_eq!(BtmConfig::load(&path), BtmConfig::default());
        std::fs::write(&path, "game_dir = \"/ta\"\nsize = \"native\"\n").unwrap();
        let c = BtmConfig::load(&path);
        assert_eq!(c.game_dir.as_deref(), Some(Path::new("/ta")));
        std::fs::write(&path, "game_dir = [").unwrap();
        assert_eq!(BtmConfig::load(&path), BtmConfig::default());
    }

    #[test]
    fn bad_toml_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SETTINGS_FILE), "name = [").unwrap();
        assert!(matches!(
            Settings::load(dir.path()),
            Err(Error::Config { .. })
        ));
    }

    #[test]
    fn relay_urls_are_checked() {
        assert!(check_relay_url("wss://relay.damus.io").is_ok());
        assert!(check_relay_url("ws://127.0.0.1:7777").is_ok());
        assert!(check_relay_url("https://relay.damus.io").is_err());
        assert!(check_relay_url("relay.damus.io").is_err());
        let s = Settings {
            relays: vec!["http://x".into()],
            ..Settings::default()
        };
        if std::env::var_os(RELAYS_ENV).is_none() {
            assert!(s.effective_relays().is_err());
            let empty = Settings {
                relays: vec![],
                ..Settings::default()
            };
            assert!(matches!(empty.effective_relays(), Err(Error::NoRelays)));
        }
    }

    #[test]
    fn run_dirs_take_only_game_ids() {
        let base = Path::new("/cfg");
        assert_eq!(
            run_dir(base, "0123456789abcdef").unwrap(),
            Path::new("/cfg/runs/0123456789abcdef")
        );
        for bad in ["/tmp/evil", "../../x", "..", "", "0123456789ABCDEF"] {
            assert!(run_dir(base, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn names_are_cut_by_characters() {
        assert_eq!(clean_name("ÄÖÜäöüßéèêëç-extra"), "ÄÖÜäöüßéèêëç");
        assert_eq!(clean_name("  bob  "), "bob");
        assert_eq!(clean_name("abcdefghijk lmn"), "abcdefghijk");
        assert_eq!(clean_name("Bob\u{202E}\u{200B}"), "Bob");
    }
}
