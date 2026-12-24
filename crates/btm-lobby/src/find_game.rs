//! Finds installed copies of Total Annihilation in the places installers put them.
//!
//! [`find`] looks at a fixed list of places. [`search`] goes through whole directories, for a player
//! whose game is in none of them. A place that can't be read is passed over.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;

const STEAM_APP: &str = "298030";
const GOG_ID: &str = "1207658880";

/// Where installers put the game on a C: drive, real or Wine's.
const ON_DRIVE: &[&str] = &[
    "GOG Games/Total Annihilation",
    "GOG Games/Total Annihilation - Commander Pack",
    "Program Files (x86)/GOG Galaxy/Games/Total Annihilation",
    "Program Files (x86)/GalaxyClient/Games/Total Annihilation",
    "Program Files (x86)/GOG.com/Total Annihilation",
    "Program Files/GOG.com/Total Annihilation",
    "Program Files (x86)/Steam/steamapps/common/Total Annihilation",
    "CAVEDOG/TOTALA",
];

/// The places to look in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Places {
    /// Directories that may be the game's own.
    pub games: Vec<PathBuf>,
    /// Steam's own directories, which hold `steamapps`.
    pub steam: Vec<PathBuf>,
    /// Heroic Games Launcher's config directories.
    pub heroic: Vec<PathBuf>,
    /// C: drives.
    pub drives: Vec<PathBuf>,
    /// Wine prefixes, which hold `drive_c`.
    pub prefixes: Vec<PathBuf>,
    /// Directories whose entries are Wine prefixes or games.
    pub collections: Vec<PathBuf>,
    /// Directories of macOS apps; GOG's Mac version is a Wine prefix in an app.
    pub applications: Vec<PathBuf>,
}

impl Places {
    /// The places on this computer.
    pub fn of_this_computer() -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        let config = dirs::config_dir().unwrap_or_default();
        let mut places = if cfg!(windows) {
            let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
            Self::windows(&home, &config, Path::new(&format!("{drive}\\")))
        } else if cfg!(target_os = "macos") {
            Self::macos(&home, Path::new("/Applications"))
        } else {
            Self::linux(&home, &config, &dirs::data_dir().unwrap_or_default())
        };
        #[cfg(windows)]
        places.add_registry();
        let env = |k| std::env::var_os(k).filter(|v| !v.is_empty());
        if let Some(dir) = env("TA_DIR") {
            places.games.insert(0, dir.into());
        }
        if let Some(dir) = env("WINEPREFIX") {
            places.prefixes.insert(0, dir.into());
        }
        places
    }

    pub fn linux(home: &Path, config: &Path, data: &Path) -> Self {
        let flatpak = home.join(".var/app");
        let steam_flatpak = flatpak.join("com.valvesoftware.Steam");
        Self {
            games: vec![home.join(".ta")],
            steam: vec![
                data.join("Steam"),
                home.join(".local/share/Steam"),
                home.join(".steam/steam"),
                home.join(".steam/debian-installation"),
                steam_flatpak.join(".local/share/Steam"),
                steam_flatpak.join("data/Steam"),
                home.join("snap/steam/common/.local/share/Steam"),
            ],
            heroic: vec![
                config.join("heroic"),
                flatpak.join("com.heroicgameslauncher.hgl/config/heroic"),
            ],
            drives: Vec::new(),
            prefixes: vec![home.join(".wine")],
            collections: vec![
                // Lutris's default
                home.join("Games"),
                home.join("Games/Heroic"),
                home.join("Games/Heroic/Prefixes"),
                home.join("Games/Heroic/Prefixes/default"),
                data.join("bottles/bottles"),
                flatpak.join("com.usebottles.bottles/data/bottles/bottles"),
                home.join(".PlayOnLinux/wineprefix"),
            ],
            applications: Vec::new(),
        }
    }

    pub fn macos(home: &Path, applications: &Path) -> Self {
        let support = home.join("Library/Application Support");
        Self {
            games: vec![home.join(".ta")],
            steam: vec![support.join("Steam")],
            heroic: vec![support.join("heroic")],
            drives: Vec::new(),
            prefixes: vec![home.join(".wine")],
            collections: vec![
                home.join("Games"),
                home.join("Games/Heroic"),
                home.join("Games/Heroic/Prefixes"),
                home.join("Games/Heroic/Prefixes/default"),
                support.join("CrossOver/Bottles"),
            ],
            applications: vec![applications.to_path_buf(), home.join("Applications")],
        }
    }

    pub fn windows(home: &Path, config: &Path, drive: &Path) -> Self {
        Self {
            games: vec![home.join(".ta")],
            steam: vec![drive.join("Program Files (x86)").join("Steam")],
            heroic: vec![config.join("heroic")],
            drives: vec![drive.to_path_buf()],
            ..Self::default()
        }
    }

    #[cfg(windows)]
    fn add_registry(&mut self) {
        use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
        for software in [r"SOFTWARE\WOW6432Node", "SOFTWARE"] {
            if let Ok(dir) = LOCAL_MACHINE
                .open(format!(r"{software}\GOG.com\Games\{GOG_ID}"))
                .and_then(|k| k.get_string("path"))
            {
                self.games.push(dir.into());
            }
            if let Ok(dir) = LOCAL_MACHINE
                .open(format!(r"{software}\Valve\Steam"))
                .and_then(|k| k.get_string("InstallPath"))
            {
                self.steam.push(dir.into());
            }
        }
        if let Ok(dir) = CURRENT_USER
            .open(r"Software\Valve\Steam")
            .and_then(|k| k.get_string("SteamPath"))
        {
            self.steam.push(dir.into());
        }
    }
}

/// Whether `dir` holds Total Annihilation 3.1: its main archive and the 3.1 patch's.
pub fn is_game_dir(dir: &Path) -> bool {
    ["totala1.hpi", "rev31.gp3"]
        .iter()
        .all(|name| below(dir, name).iter().any(|p| p.is_file()))
}

/// The game directories in `places`, each once however many ways lead to it.
pub fn find(places: &Places) -> Vec<PathBuf> {
    let mut dirs = places.games.clone();
    let mut prefixes = places.prefixes.clone();
    for steam in &places.steam {
        for library in steam_libraries(steam) {
            dirs.extend(steam_game(&library));
            // the prefixes of games added to Steam by hand, GOG's installer among them
            for data in below(&library, "steamapps/compatdata") {
                prefixes.extend(children(&data).into_iter().map(|d| d.join("pfx")));
            }
        }
    }
    for config in &places.heroic {
        dirs.extend(heroic_games(config));
    }
    for collection in &places.collections {
        let entries = children(collection);
        dirs.extend(entries.iter().cloned());
        prefixes.extend(entries);
    }
    for app in places.applications.iter().flat_map(|d| children(d)) {
        let name = app.file_name().unwrap_or_default().to_string_lossy();
        if name.to_lowercase().starts_with("total annihilation") {
            prefixes.push(app.join("Contents/Resources"));
            prefixes.push(app);
        }
    }
    let drives = prefixes.iter().flat_map(|p| below(p, "drive_c"));
    for drive in places.drives.iter().cloned().chain(drives) {
        dirs.extend(ON_DRIVE.iter().flat_map(|p| below(&drive, p)));
    }

    let mut seen = Vec::new();
    let mut found = Vec::new();
    for dir in dirs {
        // the settings keep the directory as text
        if !dir.is_absolute() || dir.to_str().is_none() || !is_game_dir(&dir) {
            continue;
        }
        let real = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen.contains(&real) {
            seen.push(real);
            found.push(dir);
        }
    }
    found
}

/// How many directories deep [`search`] looks.
const DEEPEST: usize = 9;
/// [`search`] ends when it has this many copies.
const COPIES_MAX: usize = 8;
/// Directories with many files and never the game.
const PASSED_OVER: &[&str] = &[
    "$recycle.bin",
    ".cache",
    ".cargo",
    ".git",
    ".rustup",
    ".trash",
    "caches",
    "node_modules",
    "system volume information",
];

/// Whether this is a directory with many files and never the game. A folder called Windows is one
/// only when Windows is in it: on Linux it can be where that disk is mounted.
fn is_passed_over(dir: &Path, name: &str) -> bool {
    PASSED_OVER.contains(&name) || (name == "windows" && !below(dir, "System32").is_empty())
}

/// The directories [`search`] starts in: the home directory and the other disks.
pub fn disks() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = dirs::home_dir().into_iter().collect();
    if cfg!(windows) {
        roots.extend(('C'..='Z').map(|d| PathBuf::from(format!("{d}:\\"))));
    } else if cfg!(target_os = "macos") {
        roots.push("/Volumes".into());
    } else {
        roots.extend(["/media", "/run/media", "/mnt"].map(PathBuf::from));
    }
    roots
}

/// The game directories below `roots`, nearest first, as far as `time` allows. Links aren't
/// followed.
pub fn search(roots: &[PathBuf], time: Duration) -> Vec<PathBuf> {
    let end = Instant::now() + time;
    let mut found: Vec<PathBuf> = Vec::new();
    let mut next: VecDeque<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    while let Some((dir, depth)) = next.pop_front() {
        if Instant::now() > end || found.len() == COPIES_MAX {
            break;
        }
        let (mut archive, mut patch) = (false, false);
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            archive |= name == "totala1.hpi";
            patch |= name == "rev31.gp3";
            if depth < DEEPEST
                && entry.file_type().is_ok_and(|t| t.is_dir())
                && !is_passed_over(&entry.path(), &name)
            {
                next.push_back((entry.path(), depth + 1));
            }
        }
        // the settings keep the directory as text
        if archive && patch && dir.to_str().is_some() && !found.contains(&dir) {
            found.push(dir);
        }
    }
    found
}

/// What `path` (split at `/`) leads to below `base`, ignoring case.
fn below(base: &Path, path: &str) -> Vec<PathBuf> {
    let mut at = vec![base.to_path_buf()];
    for part in path.split('/') {
        at = at
            .iter()
            .flat_map(|dir| match fs::read_dir(dir) {
                Ok(entries) => entries
                    .flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case(part))
                    })
                    .map(|e| e.path())
                    .collect(),
                Err(_) => Vec::new(),
            })
            .collect();
    }
    at.sort();
    at
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    all.sort();
    all
}

fn read_text(path: &Path) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Steam's own directory and the libraries its `libraryfolders.vdf` names.
fn steam_libraries(steam: &Path) -> Vec<PathBuf> {
    let mut out = vec![steam.to_path_buf()];
    for file in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
        for text in below(steam, file).iter().filter_map(|p| read_text(p)) {
            for (depth, key, value) in vdf_pairs(&text) {
                // before 2021 the libraries were "1" "path", right in the outer block
                let old = depth == 1 && key.parse::<u32>().is_ok();
                let library = PathBuf::from(value);
                if (old || key.eq_ignore_ascii_case("path")) && !out.contains(&library) {
                    out.push(library);
                }
            }
        }
    }
    out
}

/// Where a Steam library has the game: the directory its manifest names, else the usual one.
fn steam_game(library: &Path) -> Vec<PathBuf> {
    let manifest = format!("steamapps/appmanifest_{STEAM_APP}.acf");
    let mut names: Vec<String> = below(library, &manifest)
        .iter()
        .filter_map(|p| read_text(p))
        .flat_map(|text| vdf_pairs(&text))
        .filter(|(_, key, value)| {
            key.eq_ignore_ascii_case("installdir") && !value.contains(['/', '\\'])
        })
        .map(|(_, _, value)| value)
        .collect();
    names.push("Total Annihilation".into());
    names
        .iter()
        .flat_map(|name| below(library, &format!("steamapps/common/{name}")))
        .collect()
}

/// The key and value pairs of Valve's text format, with how many blocks each is in.
fn vdf_pairs(text: &str) -> Vec<(usize, String, String)> {
    let mut pairs = Vec::new();
    let mut depth = 0usize;
    let mut key: Option<String> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                depth += 1;
                key = None;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                key = None;
            }
            '"' => {
                let mut word = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => word.extend(chars.next()),
                        c => word.push(c),
                    }
                }
                match key.take() {
                    Some(k) => pairs.push((depth, k, word)),
                    None => key = Some(word),
                }
            }
            _ => {}
        }
    }
    pairs
}

#[derive(Deserialize)]
struct HeroicInstalled {
    installed: Vec<serde_json::Value>,
}

/// Where Heroic installed GOG's copy.
fn heroic_games(config: &Path) -> Vec<PathBuf> {
    let Some(list) = read_text(&config.join("gog_store/installed.json"))
        .and_then(|t| serde_json::from_str::<HeroicInstalled>(&t).ok())
    else {
        return Vec::new();
    };
    list.installed
        .iter()
        .filter(|g| g["appName"] == GOG_ID)
        .filter_map(|g| g["install_path"].as_str())
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn install(dir: &Path) -> PathBuf {
        write(&dir.join("TOTALA1.HPI"), "");
        write(&dir.join("rev31.GP3"), "");
        dir.to_path_buf()
    }

    fn linux(home: &Path) -> Places {
        Places::linux(home, &home.join(".config"), &home.join(".local/share"))
    }

    /// A path as Steam and Heroic write it, with its backslashes escaped.
    fn escaped(path: &Path) -> String {
        path.display().to_string().replace('\\', "\\\\")
    }

    #[test]
    fn an_empty_or_missing_home_has_no_game() {
        let home = tempfile::tempdir().unwrap();
        assert!(find(&linux(home.path())).is_empty());
        assert!(find(&linux(&home.path().join("missing"))).is_empty());
        assert!(find(&Places::default()).is_empty());
    }

    #[test]
    fn a_game_directory_has_the_main_archive_and_the_patch() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("TotalA1.hpi"), "");
        assert!(!is_game_dir(dir.path()), "not patched to 3.1");
        fs::create_dir(dir.path().join("rev31.gp3")).unwrap();
        assert!(!is_game_dir(dir.path()), "a directory is not an archive");
        fs::remove_dir(dir.path().join("rev31.gp3")).unwrap();
        write(&dir.path().join("REV31.GP3"), "");
        assert!(is_game_dir(dir.path()));
    }

    #[test]
    fn finds_steams_copy_in_another_library() {
        let home = tempfile::tempdir().unwrap();
        let disk = tempfile::tempdir().unwrap();
        let game = install(&disk.path().join("SteamApps/common/TA Classic"));
        write(
            &disk.path().join("SteamApps/appmanifest_298030.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\"298030\"\n\t\"installdir\"\t\"ta classic\"\n}\n",
        );
        write(
            &home
                .path()
                .join(".local/share/Steam/steamapps/libraryfolders.vdf"),
            &format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t\t\"apps\"\n\t\t{{\n\t\t\t\"298030\"\t\"1\"\n\t\t}}\n\t}}\n}}\n",
                escaped(disk.path())
            ),
        );
        assert_eq!(find(&linux(home.path())), [game]);
    }

    #[test]
    fn reads_old_and_new_library_lists() {
        let steam = tempfile::tempdir().unwrap();
        write(
            &steam.path().join("steamapps/libraryfolders.vdf"),
            r#""LibraryFolders" { "TimeNextStatsReport" "15" "1" "D:\\Games\\Steam" }"#,
        );
        write(
            &steam.path().join("config/libraryfolders.vdf"),
            r#""libraryfolders" { "0" { "path" "/mnt/a \"b\"" "apps" { "298030" "123" } } } } "path"#,
        );
        assert_eq!(
            steam_libraries(steam.path()),
            [
                steam.path().to_path_buf(),
                PathBuf::from(r"D:\Games\Steam"),
                PathBuf::from("/mnt/a \"b\""),
            ]
        );
    }

    #[test]
    fn a_manifest_cant_lead_out_of_the_library() {
        let library = tempfile::tempdir().unwrap();
        install(&library.path().join("elsewhere"));
        write(
            &library.path().join("steamapps/appmanifest_298030.acf"),
            r#""AppState" { "installdir" "../../elsewhere" }"#,
        );
        fs::create_dir_all(library.path().join("steamapps/common")).unwrap();
        assert!(steam_game(library.path()).is_empty());
    }

    #[test]
    fn finds_every_kind_of_linux_install() {
        for place in [
            ".ta",
            ".local/share/Steam/steamapps/common/Total Annihilation",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Total Annihilation",
            ".local/share/Steam/steamapps/compatdata/123/pfx/drive_c/GOG Games/Total Annihilation",
            ".wine/drive_c/Cavedog/TotalA",
            "Games/Total Annihilation",
            "Games/total-annihilation/drive_c/GOG Games/Total Annihilation",
            "Games/Heroic/Prefixes/default/TA/drive_c/Program Files/GOG.com/Total Annihilation",
            ".local/share/bottles/bottles/TA/drive_c/GOG Games/Total Annihilation - Commander Pack",
            ".PlayOnLinux/wineprefix/TotalAnnihilationCP_gog/drive_c/GOG Games/Total Annihilation",
        ] {
            let home = tempfile::tempdir().unwrap();
            let game = install(&home.path().join(place));
            assert_eq!(find(&linux(home.path())), [game], "{place}");
        }
    }

    #[test]
    fn looks_in_every_prefix_of_a_big_steam_library() {
        let home = tempfile::tempdir().unwrap();
        let prefixes = home.path().join(".local/share/Steam/steamapps/compatdata");
        let mut games = Vec::new();
        for i in 1000..1300 {
            let pfx = prefixes.join(i.to_string()).join("pfx");
            fs::create_dir_all(&pfx).unwrap();
            if i % 100 == 0 {
                games.push(install(&pfx.join("drive_c/GOG Games/Total Annihilation")));
            }
        }
        assert_eq!(find(&linux(home.path())), games);
    }

    #[test]
    fn looks_no_deeper_than_the_list() {
        let home = tempfile::tempdir().unwrap();
        install(&home.path().join("Documents/Total Annihilation"));
        install(&home.path().join("Games/old/Total Annihilation"));
        assert!(find(&linux(home.path())).is_empty());
    }

    #[test]
    fn finds_what_heroic_installed() {
        let home = tempfile::tempdir().unwrap();
        let game = install(&home.path().join("disk/TA"));
        let other = install(&home.path().join("disk/other"));
        write(
            &home.path().join(".config/heroic/gog_store/installed.json"),
            &format!(
                r#"{{"installed": [{{"appName": "1", "install_path": "{}"}}, {{"appName": "1207658880", "install_path": "{}"}}, 5]}}"#,
                escaped(&other),
                escaped(&game)
            ),
        );
        assert_eq!(find(&linux(home.path())), [game]);
        write(
            &home.path().join(".config/heroic/gog_store/installed.json"),
            "{",
        );
        assert!(find(&linux(home.path())).is_empty());
    }

    #[test]
    fn finds_gogs_mac_app_and_a_crossover_bottle() {
        let root = tempfile::tempdir().unwrap();
        let (home, apps) = (root.path().join("home"), root.path().join("Applications"));
        let gog = install(&apps.join(
            "Total Annihilation Commander Pack.app/Contents/Resources/drive_c/Program Files/GOG.com/Total Annihilation",
        ));
        let bottle = install(&home.join(
            "Library/Application Support/CrossOver/Bottles/TA/drive_c/GOG Games/Total Annihilation",
        ));
        assert_eq!(find(&Places::macos(&home, &apps)), [bottle, gog]);
    }

    #[test]
    fn finds_several_on_a_windows_drive() {
        let root = tempfile::tempdir().unwrap();
        let drive = root.path().join("c");
        let steam =
            install(&drive.join("Program Files (x86)/Steam/steamapps/common/Total Annihilation"));
        let gog = install(&drive.join("GOG Games/Total Annihilation"));
        let cd = install(&drive.join("CAVEDOG/TOTALA"));
        let home = drive.join("Users/me");
        let found = find(&Places::windows(
            &home,
            &home.join("AppData/Roaming"),
            &drive,
        ));
        assert_eq!(found, [steam, gog, cd]);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_reached_twice_is_found_once() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let steam = home.path().join(".local/share/Steam");
        install(&steam.join("steamapps/common/Total Annihilation"));
        fs::create_dir(home.path().join(".steam")).unwrap();
        symlink(&steam, home.path().join(".steam/steam")).unwrap();
        symlink(
            steam.join("steamapps/common/Total Annihilation"),
            home.path().join(".ta"),
        )
        .unwrap();
        assert_eq!(find(&linux(home.path())), [home.path().join(".ta")]);
    }

    #[test]
    fn a_search_finds_the_game_wherever_it_is_but_passes_over_caches() {
        let dir = tempfile::tempdir().unwrap();
        let put = |at: &str| {
            let d = dir.path().join(at);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("TOTALA1.HPI"), b"").unwrap();
            fs::write(d.join("rev31.gp3"), b"").unwrap();
            d
        };
        let deep = put("old disk/games/strategy/ta");
        let near = put("ta");
        put(".cache/ta");
        put("os/Windows/ta");
        fs::create_dir_all(dir.path().join("os/Windows/System32")).unwrap();
        let mounted = put("windows/ta");
        fs::create_dir_all(dir.path().join("half")).unwrap();
        fs::write(dir.path().join("half/totala1.hpi"), b"").unwrap();
        let roots = [dir.path().to_path_buf()];
        assert_eq!(
            search(&roots, Duration::from_secs(20)),
            [near, mounted, deep]
        );
        assert!(search(&[dir.path().join("none")], Duration::from_secs(1)).is_empty());
    }
}
