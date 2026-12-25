//! The lobby's shortcut in the Start menu.

use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SLGP_RAWPATH, ShellLink,
};
use windows::core::{HSTRING, Interface, Result};

/// The longest path a shortcut keeps, in UTF-16 units.
const PATH_MAX: usize = 1024;

/// The folder of the programs in the player's Start menu, which can be anywhere.
pub fn start_menu() -> Result<PathBuf> {
    // SAFETY: on success the call gives a string that ends in a zero, which is freed once, after its
    // last use.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)?;
        let folder = std::ffi::OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(folder.into())
    }
}

/// Makes `entry` a shortcut to `program`, unless something other than that is there: then `false`.
pub fn write(entry: &Path, program: &Path) -> Result<bool> {
    with_com(|| {
        match entry.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            // a file that can't be read as a shortcut isn't the lobby's
            Ok(_) if !read(entry).is_ok_and(|to| is_same(&to, program)) => return Ok(false),
            Ok(_) => {}
        }
        let link = new_link()?;
        // SAFETY: `link` is a live interface, and every string outlives its call.
        unsafe {
            link.SetPath(&HSTRING::from(program))?;
            if let Some(dir) = program.parent() {
                link.SetWorkingDirectory(&HSTRING::from(dir))?;
            }
            link.SetDescription(&HSTRING::from("Internet play, friends and chat for btm"))?;
            link.cast::<IPersistFile>()?
                .Save(&HSTRING::from(entry), true)?;
        }
        Ok(true)
    })
}

/// Whether two paths are of one file. Windows gives a shortcut's path back in its long form and real
/// case, however it was written.
pub fn is_same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
    }
}

/// What the shortcut at `entry` starts.
#[cfg(test)]
pub fn target(entry: &Path) -> Result<PathBuf> {
    with_com(|| read(entry))
}

fn read(entry: &Path) -> Result<PathBuf> {
    let link = new_link()?;
    let mut path = [0u16; PATH_MAX];
    // SAFETY: `link` is a live interface; the call gets `path` with its length.
    unsafe {
        link.cast::<IPersistFile>()?
            .Load(&HSTRING::from(entry), STGM_READ)?;
        link.GetPath(&mut path, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
    }
    let len = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    Ok(std::ffi::OsString::from_wide(&path[..len]).into())
}

fn new_link() -> Result<IShellLinkW> {
    // SAFETY: only called inside `with_com`.
    unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
}

/// Runs `work` with COM started on this thread. No interface may leave `work`.
fn with_com<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: paired with `CoUninitialize` below. It fails when the thread already has COM in another
    // mode, which serves as well and must not be ended here.
    let started = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let result = work();
    if started {
        // SAFETY: `work` has dropped its interfaces.
        unsafe { CoUninitialize() };
    }
    result
}
