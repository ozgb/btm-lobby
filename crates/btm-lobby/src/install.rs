//! The lobby's own program on this computer: installing the running copy, and replacing the installed
//! one with a newer release (docs/DESIGN.md 8).
//!
//! Every call that touches the network or the disk blocks; the services run them on blocking threads.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lobby_core::protocol::is_release_id;

use crate::builds::{self, Release};

pub const RELEASES_URL: &str = "https://api.github.com/repos/ozgb/btm-lobby/releases?per_page=100";
/// What `--version` shows.
pub const VERSION: &str = env!("BTM_LOBBY_VERSION");
const PROGRAM: &str = if cfg!(windows) {
    "btm-lobby.exe"
} else {
    "btm-lobby"
};
/// Where a developer has Windows install the lobby, in place of the player's own folders.
pub const INSTALL_DIR_ENV: &str = "BTM_LOBBY_INSTALL_DIR";
/// What starts the name of a program that was running when a newer one took its place.
const OLD: &str = "btm-lobby.old-";
/// In every text file the lobby installs, to know its own from another's.
const MARK: &str = "Written by btm-lobby";
const ICON: &str = include_str!("../assets/btm-lobby.svg");

type Version = (u64, u64, u64);

/// Where an installed lobby's files go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub program: PathBuf,
    /// The entry in the applications menu; on Windows a shortcut in the Start menu.
    pub entry: PathBuf,
    /// The command: a link to the program in a folder for programs. Windows has none.
    pub command: Option<PathBuf>,
    /// The entry's icon. Windows has none.
    pub icon: Option<PathBuf>,
}

/// The copy of the lobby that is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThisCopy {
    pub version: String,
    pub place: Place,
    /// Where the installed program is, or goes.
    pub program: PathBuf,
    /// It is an installed release, which newer releases can replace.
    pub updates: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// This is the installed copy.
    Installed,
    /// Nothing is installed.
    NotInstalled,
    /// Another copy is installed: its version, when it says one.
    Other(Option<String>),
}

/// What an install left for the player to know.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// The lobby is in the applications menu.
    pub in_menu: bool,
    /// Files that were there already and aren't the lobby's, so they were left alone.
    pub kept: Vec<PathBuf>,
    /// What could not be written beside the program, and why.
    pub failed: Vec<String>,
    /// The line that puts the command on `PATH`, when it isn't.
    pub path_line: Option<String>,
}

impl Layout {
    /// The player's own folders; `None` where the lobby can't install itself.
    pub fn locate() -> Option<Self> {
        if cfg!(windows) {
            if let Some(dir) = std::env::var_os(INSTALL_DIR_ENV).filter(|d| !d.is_empty()) {
                let dir = std::path::absolute(dir).ok()?;
                return Some(Self::windows(&dir, &dir.join("Start Menu")));
            }
            return Some(Self::windows(&dirs::data_local_dir()?, &start_menu()?));
        }
        if !cfg!(target_os = "linux") {
            return None;
        }
        Some(Self::linux(&dirs::data_dir()?, &dirs::executable_dir()?))
    }

    pub fn linux(data: &Path, bin: &Path) -> Self {
        Self {
            program: data.join("btm-lobby").join("app").join(PROGRAM),
            entry: data.join("applications").join("btm-lobby.desktop"),
            command: Some(bin.join(PROGRAM)),
            icon: Some(data.join("icons/hicolor/scalable/apps/btm-lobby.svg")),
        }
    }

    /// `local` is the player's local `AppData` folder, `menu` that of the programs in their Start menu.
    pub fn windows(local: &Path, menu: &Path) -> Self {
        Self {
            program: local.join("Programs").join("btm-lobby").join(PROGRAM),
            entry: menu.join("btm-lobby.lnk"),
            command: None,
            icon: None,
        }
    }
}

/// The numbers of a final release's version; `None` for a development build or a prerelease.
fn release_version(version: &str) -> Option<Version> {
    let tag = format!("v{version}");
    builds::is_final_tag(&tag)
        .then(|| builds::tag_version(&tag))
        .flatten()
}

fn is_offered(tag: &str) -> bool {
    is_release_id(tag) && builds::is_final_tag(tag)
}

fn at(path: &Path) -> impl Fn(io::Error) -> String {
    move |e| format!("{}: {e}", path.display())
}

/// The version a lobby program says it is.
fn version_of(program: &Path) -> Result<String, String> {
    let text = lobby_net::version_text(program).map_err(|e| e.to_string())?;
    text.trim_end()
        .strip_prefix("btm-lobby ")
        .filter(|v| is_release_id(v))
        .map(str::to_string)
        .ok_or_else(|| format!("{} isn't a btm-lobby", program.display()))
}

/// What the copy of `version` running from `running` is.
pub fn look(layout: &Layout, running: &Path, version: &str) -> ThisCopy {
    let real = |p: &Path| fs::canonicalize(p).ok();
    let installed = real(&layout.program);
    let place = if installed.is_some() && installed == real(running) {
        Place::Installed
    } else if fs::symlink_metadata(&layout.program).is_ok() {
        Place::Other(version_of(&layout.program).ok())
    } else {
        Place::NotInstalled
    };
    ThisCopy {
        version: version.to_string(),
        updates: place == Place::Installed
            && release_version(version).is_some()
            && builds::PLATFORM.is_some(),
        place,
        program: layout.program.clone(),
    }
}

/// Whether `installed` is a newer release than `version`, which then must not replace it.
pub fn is_older(version: &str, installed: &str) -> bool {
    matches!(
        (release_version(version), release_version(installed)),
        (Some(this), Some(that)) if this < that
    )
}

/// Installs `source`, the program of `version`, for this player. `path` is the `PATH` variable.
/// Files at the command, menu entry and icon that the lobby didn't write are left alone.
pub fn install(
    layout: &Layout,
    source: &Path,
    version: &str,
    path: Option<&OsStr>,
) -> Result<Report, String> {
    if let Ok(there) = version_of(&layout.program)
        && is_older(version, &there)
    {
        return Err(format!("btm-lobby {there}, which is newer, is installed"));
    }
    let dir = folder(&layout.program)?;
    let (temp, _) = builds::scratch_paths(dir, "install");
    let placed = (|| {
        let mut from = File::open(source).map_err(at(source))?;
        let mut to = File::create(&temp).map_err(at(&temp))?;
        io::copy(&mut from, &mut to).map_err(at(&temp))?;
        drop(to);
        builds::make_runnable(&temp)?;
        put_in_place(&temp, &layout.program)
    })();
    if placed.is_err() {
        let _ = fs::remove_file(&temp);
    }
    placed?;

    // the program is installed by now, so the rest goes as far as it can
    let mut report = Report::default();
    if let Some(icon) = &layout.icon {
        report.add(icon, write_own(icon, ICON));
    }
    let entry = if cfg!(windows) {
        shortcut(&layout.entry, &layout.program)
    } else {
        menu_entry(&layout.program).and_then(|text| write_own(&layout.entry, &text))
    };
    report.in_menu = report.add(&layout.entry, entry);
    if let Some(command) = &layout.command
        && report.add(command, link(command, &layout.program))
        && let Some(bin) = command.parent()
    {
        report.path_line = path_line_for(bin, path);
    }
    Ok(report)
}

impl Report {
    /// Notes how `file` went: written, left to its owner, or failed. Returns whether it was written.
    fn add(&mut self, file: &Path, result: Result<bool, String>) -> bool {
        match result {
            Ok(true) => return true,
            Ok(false) => self.kept.push(file.to_path_buf()),
            Err(e) => self.failed.push(e),
        }
        false
    }
}

/// The folder of `file`, made if it isn't there.
fn folder(file: &Path) -> Result<&Path, String> {
    let dir = file.parent().ok_or("a file without a folder")?;
    fs::create_dir_all(dir).map_err(at(dir))?;
    Ok(dir)
}

/// Moves `new` over `to` in one step, once its bytes are on the disk. Windows refuses that while `to`
/// is a running program, but lets it be renamed: there it goes aside first, and comes back if `new`
/// can't take its place.
fn put_in_place(new: &Path, to: &Path) -> Result<(), String> {
    OpenOptions::new()
        .read(true)
        // Windows flushes only a file that is open for writing
        .write(cfg!(windows))
        .open(new)
        .and_then(|f| f.sync_all())
        .map_err(at(new))?;
    let moved = fs::rename(new, to);
    if !cfg!(windows) || moved.is_ok() {
        return moved.map_err(at(to));
    }
    static ASIDE: AtomicU64 = AtomicU64::new(0);
    let n = ASIDE.fetch_add(1, Ordering::Relaxed);
    // still a program by its name, so that the player can start it if this is cut off
    let old = folder(to)?.join(format!("{OLD}{}-{n}.exe", std::process::id()));
    if fs::rename(to, &old).is_err() {
        return moved.map_err(at(to));
    }
    if let Err(e) = fs::rename(new, to) {
        // `clear_old` of a lobby that starts now may have put it back already
        let back = move_to_free(&old, to).is_ok() || to.exists();
        let e = at(to)(e);
        return Err(if back {
            e
        } else {
            format!("{e}; the old version is now {}", old.display())
        });
    }
    // stays while it runs: `clear_old` deletes it at a later start
    let _ = fs::remove_file(&old);
    Ok(())
}

/// Renames `from` to `to`, unless something is there: that is an error, and stays as it is.
#[cfg(windows)]
fn move_to_free(from: &Path, to: &Path) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
    use windows::core::HSTRING;
    let (from, to) = (HSTRING::from(from), HSTRING::from(to));
    // SAFETY: both strings outlive the call.
    unsafe { MoveFileExW(&from, &to, MOVE_FILE_FLAGS(0)) }.map_err(io::Error::from)
}

#[cfg(not(windows))]
fn move_to_free(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

/// Deletes the programs that updates put aside and that no longer run. When an update was cut off
/// before the new program was in place, the newest of them gets its place back first.
pub fn clear_old(layout: &Layout) {
    let files = layout.program.parent().and_then(|d| fs::read_dir(d).ok());
    let mut old: Vec<_> = files
        .into_iter()
        .flatten()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().starts_with(OLD))
        .collect();
    if !old.is_empty() && !layout.program.exists() {
        old.sort_by_key(|f| f.metadata().and_then(|m| m.modified()).ok());
        // another lobby may be updating right now, and its new program must not be replaced
        let newest = old.pop().map(|f| move_to_free(&f.path(), &layout.program));
        if !matches!(newest, Some(Ok(()))) {
            return;
        }
    }
    for file in old {
        let _ = fs::remove_file(file.path());
    }
}

/// Writes a text file, unless another program's is there: then `false`.
fn write_own(path: &Path, text: &str) -> Result<bool, String> {
    let dir = folder(path)?;
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(at(path)(e)),
        Ok(m) => {
            let ours = m.is_file()
                && fs::read(path).is_ok_and(|b| String::from_utf8_lossy(&b).contains(MARK));
            if !ours {
                return Ok(false);
            }
        }
    }
    let (temp, _) = builds::scratch_paths(dir, PROGRAM);
    let written = fs::write(&temp, text)
        .map_err(at(&temp))
        .and_then(|()| put_in_place(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written.map(|()| true)
}

/// Links `command` to `program`, unless something else is there: then `false`.
fn link(command: &Path, program: &Path) -> Result<bool, String> {
    folder(command)?;
    if fs::read_link(command).is_ok_and(|to| to == program) {
        return Ok(true);
    }
    match symlink(program, command) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(at(command)(e)),
    }
}

#[cfg(unix)]
fn symlink(program: &Path, command: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(program, command)
}

#[cfg(not(unix))]
fn symlink(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The folder of the programs in the player's Start menu.
#[cfg(windows)]
fn start_menu() -> Option<PathBuf> {
    windows_shortcut::start_menu().ok()
}

#[cfg(not(windows))]
fn start_menu() -> Option<PathBuf> {
    None
}

/// Puts a shortcut to `program` at `entry`, unless something else is there: then `false`.
#[cfg(windows)]
fn shortcut(entry: &Path, program: &Path) -> Result<bool, String> {
    folder(entry)?;
    windows_shortcut::write(entry, program).map_err(|e| format!("{}: {e}", entry.display()))
}

#[cfg(not(windows))]
fn shortcut(entry: &Path, _: &Path) -> Result<bool, String> {
    Err(at(entry)(io::ErrorKind::Unsupported.into()))
}

/// The line for `~/.profile` that puts `dir` on `PATH`, unless it is there.
fn path_line_for(dir: &Path, path: Option<&OsStr>) -> Option<String> {
    let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let on_path = path.is_some_and(|p| std::env::split_paths(p).any(|d| real(&d) == real(dir)));
    let quoted = escaped(&dir.to_string_lossy(), "\\");
    (!on_path).then(|| format!("export PATH=\"{quoted}:$PATH\""))
}

/// `text` for inside double quotes, with `escape` before what a shell would read there.
fn escaped(text: &str, escape: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if matches!(c, '"' | '\x60' | '$' | '\\') {
            out.push_str(escape);
        }
        out.push(c);
        // in a menu entry a backslash is itself written as two
        if c == '\\' && escape.len() > 1 {
            out.push(c);
        }
    }
    out
}

fn menu_entry(program: &Path) -> Result<String, String> {
    let path = program
        .to_str()
        .filter(|p| !p.chars().any(char::is_control))
        .ok_or_else(|| format!("{} can't be in a menu entry", program.display()))?;
    let exec = escaped(path, r"\\").replace('%', "%%");
    Ok(format!(
        "[Desktop Entry]\n\
         # {MARK}, which replaces this file when it is installed again.\n\
         Type=Application\n\
         Name=btm-lobby\n\
         Comment=Internet play, friends and chat for btm\n\
         Exec=\"{exec}\"\n\
         Icon=btm-lobby\n\
         Terminal=false\n\
         Categories=Game;StrategyGame;\n\
         StartupWMClass=btm-lobby\n"
    ))
}

/// Asks GitHub for the lobby's newest release, if it is newer than `version`. GitHub learns this
/// player's IP address.
pub fn find_update(version: &str) -> Result<Option<Release>, String> {
    Ok(newest(
        builds::fetch_list(RELEASES_URL, |tag, _| is_offered(tag))?,
        version,
    ))
}

/// The highest release above `version` with a build for this computer.
fn newest(list: Vec<Release>, version: &str) -> Option<Release> {
    let have = release_version(version)?;
    list.into_iter()
        .filter(|r| !r.prerelease && r.asset.is_some())
        .filter(|r| builds::tag_version(&r.id) > Some(have))
        .max_by_key(|r| builds::tag_version(&r.id))
}

/// Replaces the installed program with `release` and returns the version that is installed after it.
/// The old program stays until the new one is downloaded, has its digest and has started once.
/// `progress` is as for [`builds::install`].
pub fn update(
    layout: &Layout,
    release: &Release,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<String, String> {
    if !is_offered(&release.id) {
        return Err(format!("{:?} is not a release", release.id));
    }
    let asset = release
        .asset
        .as_ref()
        .ok_or_else(|| format!("btm-lobby {} has no build for this computer", release.id))?;
    if let Some(there) = already(layout, release)? {
        return Ok(there);
    }
    let dir = folder(&layout.program)?;
    let (archive, unpacked) = builds::scratch_paths(dir, &release.id);
    let result = builds::fetch_program(asset, PROGRAM, &archive, &unpacked, &mut progress)
        .and_then(|()| {
            let go_on = || progress(asset.size, asset.size);
            replace(layout, release, &unpacked.join(PROGRAM), go_on)
        });
    let _ = fs::remove_file(&archive);
    let _ = fs::remove_dir_all(&unpacked);
    result
}

/// The installed version when it is `release` or newer, as after an update by another running lobby.
fn already(layout: &Layout, release: &Release) -> Result<Option<String>, String> {
    let there = version_of(&layout.program)?;
    match release_version(&there) {
        None => Err(format!("the installed btm-lobby {there} is not a release")),
        have => Ok((have >= builds::tag_version(&release.id)).then_some(there)),
    }
}

/// Puts `new` in the installed program's place if it starts and is the release it should be.
fn replace(
    layout: &Layout,
    release: &Release,
    new: &Path,
    go_on: impl FnOnce() -> bool,
) -> Result<String, String> {
    let version = version_of(new).map_err(|e| format!("the new version doesn't start: {e}"))?;
    if release.id.strip_prefix('v') != Some(&version) {
        return Err(format!("the download is btm-lobby {version}"));
    }
    if let Some(there) = already(layout, release)? {
        return Ok(there);
    }
    if !go_on() {
        return Err("cancelled".into());
    }
    put_in_place(new, &layout.program)?;
    Ok(version)
}

#[cfg(windows)]
#[path = "install/windows_shortcut.rs"]
mod windows_shortcut;

#[cfg(test)]
#[path = "install/tests.rs"]
mod tests;
