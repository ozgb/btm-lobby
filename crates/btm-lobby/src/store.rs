//! The mod store btm reads (docs/DESIGN.md 7.1): files named by their SHA-256.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use lobby_core::mods::Digest;

use crate::manifest::{self, Manifest};

pub const STORE_ENV: &str = "BTM_MOD_STORE";
/// The largest manifest.
pub const MANIFEST_MAX: u64 = 1 << 20;

/// A mod the store has every file of, with a manifest btm takes.
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledMod {
    pub digest: Digest,
    pub manifest: Arc<Manifest>,
}

/// The store. Cheap to clone; clones share what they know of files already checked.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    /// Files whose digest was right when they had this length and time, so that a store of
    /// gigabytes isn't hashed again on every change of a room.
    checked: Arc<Mutex<HashMap<Digest, (u64, SystemTime)>>>,
}

pub(crate) struct Hasher(ring::digest::Context);

impl Hasher {
    pub fn new() -> Self {
        Self(ring::digest::Context::new(&ring::digest::SHA256))
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn finish(self) -> Digest {
        let mut out = [0; 32];
        out.copy_from_slice(self.0.finish().as_ref());
        Digest(out)
    }
}

pub fn sha256(bytes: &[u8]) -> Digest {
    let mut h = Hasher::new();
    h.update(bytes);
    h.finish()
}

fn env(k: &str) -> Option<PathBuf> {
    std::env::var_os(k)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn default_root() -> Option<PathBuf> {
    if cfg!(windows) {
        env("LOCALAPPDATA").map(|d| d.join("btm").join("store"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|d| d.join("Library/Application Support/btm/store"))
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|d| d.join(".local/share")))
            .map(|d| d.join("btm").join("store"))
    }
}

impl Store {
    /// The store btm reads by default: `BTM_MOD_STORE`, else the user's data folder.
    pub fn locate() -> Option<Self> {
        env(STORE_ENV).or_else(default_root).map(Self::at)
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            checked: Arc::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn path_of(&self, d: &Digest) -> PathBuf {
        let hex = d.to_string();
        self.root.join("blobs").join(&hex[..2]).join(hex)
    }

    /// Whether the store has the file and its bytes have its digest.
    pub fn has(&self, d: &Digest) -> bool {
        let path = self.path_of(d);
        let stamp = |m: fs::Metadata| Some((m.len(), m.modified().ok()?));
        let Some(now) = fs::metadata(&path)
            .ok()
            .filter(fs::Metadata::is_file)
            .and_then(stamp)
        else {
            return false;
        };
        if self.checked.lock().unwrap().get(d) == Some(&now) {
            return true;
        }
        let hash = || -> io::Result<Digest> {
            let mut file = File::open(&path)?;
            let mut h = Hasher::new();
            let mut buf = vec![0; 64 << 10];
            loop {
                match file.read(&mut buf)? {
                    0 => return Ok(h.finish()),
                    n => h.update(&buf[..n]),
                }
            }
        };
        let right = hash().is_ok_and(|got| got == *d);
        if right {
            self.checked.lock().unwrap().insert(*d, now);
        }
        right
    }

    /// When the file was put in the store.
    pub(crate) fn kept_at(&self, d: &Digest) -> Option<SystemTime> {
        fs::metadata(self.path_of(d)).ok()?.modified().ok()
    }

    pub(crate) fn remove(&self, d: &Digest) {
        let _ = fs::remove_file(self.path_of(d));
    }

    /// The bytes of a file of the store, when it is no larger than a manifest may be.
    pub fn small_file(&self, d: &Digest) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        File::open(self.path_of(d))
            .ok()?
            .take(MANIFEST_MAX + 1)
            .read_to_end(&mut out)
            .ok()?;
        (out.len() as u64 <= MANIFEST_MAX && sha256(&out) == *d).then_some(out)
    }

    /// The mod of that manifest digest, when all of it is here.
    pub fn installed(&self, d: &Digest) -> Option<InstalledMod> {
        let manifest = manifest::read_checked(&self.small_file(d)?).ok()?;
        manifest
            .parts
            .iter()
            .all(|p| self.has(&p.digest))
            .then(|| InstalledMod {
                digest: *d,
                manifest: Arc::new(manifest),
            })
    }

    /// The files that could be manifests.
    fn json_files(&self) -> impl Iterator<Item = Digest> + '_ {
        let entries = |dir: &Path| {
            fs::read_dir(dir)
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
        };
        entries(&self.root.join("blobs"))
            .flat_map(move |d| entries(&d.path()))
            .filter(|f| f.metadata().is_ok_and(|m| m.len() <= MANIFEST_MAX))
            .filter_map(|f| f.file_name().to_str()?.parse::<Digest>().ok())
            .filter(|d| self.looks_like_json(d))
    }

    /// Deletes these mods, and the files of theirs that no other manifest names.
    ///
    /// A manifest goes before its files, so that stopping half-way leaves files too many and not
    /// a mod with some missing.
    pub fn uninstall(&self, mods: &[Digest]) -> Result<(), String> {
        let mut parts: Vec<Digest> = mods
            .iter()
            .filter_map(|d| manifest::read_checked(&self.small_file(d)?).ok())
            .flat_map(|m| m.parts.into_iter().map(|p| p.digest))
            .collect();
        parts.sort();
        parts.dedup();
        for d in mods {
            self.delete(d)?;
        }
        // by their text, as a manifest this lobby can't read may name them too
        for d in self.json_files() {
            let text = fs::read(self.path_of(&d)).map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&text);
            parts.retain(|p| *p != d && !text.contains(&p.to_string()));
        }
        parts.iter().try_for_each(|d| self.delete(d))
    }

    fn delete(&self, d: &Digest) -> Result<(), String> {
        self.checked.lock().unwrap().remove(d);
        let path = self.path_of(d);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                Err(format!("{}: {e}", path.display()))
            }
            _ => Ok(()),
        }
    }

    /// Every whole mod in the store, by name, the newest copy first.
    pub fn scan(&self) -> Vec<InstalledMod> {
        let mut out: Vec<InstalledMod> = self
            .json_files()
            .filter_map(|d| self.installed(&d))
            .collect();
        out.sort_by_cached_key(|m| {
            let kept = Reverse(self.kept_at(&m.digest));
            (m.manifest.name.to_lowercase(), kept, m.digest)
        });
        out
    }

    // most small files in a store are scripts and game data, not worth hashing on every scan
    fn looks_like_json(&self, d: &Digest) -> bool {
        let mut start = [0; 64];
        let read = File::open(self.path_of(d)).and_then(|mut f| f.read(&mut start));
        // a manifest may start with any amount of space
        read.is_ok_and(|n| matches!(start[..n].trim_ascii_start().first(), None | Some(b'{')))
    }

    /// A file to download `d` into, its own for each attempt.
    pub fn begin(&self, d: &Digest) -> Result<Incoming<'_>, String> {
        static ATTEMPT: AtomicU64 = AtomicU64::new(0);
        let n = ATTEMPT.fetch_add(1, Ordering::Relaxed);
        let dir = self.root.join("tmp");
        let path = dir.join(format!("{d}.{}-{n}.download", std::process::id()));
        let file = fs::create_dir_all(&dir)
            .and_then(|()| File::create(&path))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Incoming {
            store: self,
            want: *d,
            path,
            file: Some(file),
        })
    }

    /// A file for something whose digest isn't known yet.
    pub fn scratch(&self) -> Result<Incoming<'_>, String> {
        self.begin(&Digest([0; 32]))
    }

    /// Keeps `bytes` under their digest.
    pub fn put(&self, bytes: &[u8]) -> Result<Digest, String> {
        let d = sha256(bytes);
        let mut f = self.begin(&d)?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        f.keep(d)?;
        Ok(d)
    }
}

/// A download on its way into the store; dropping it deletes it.
pub struct Incoming<'a> {
    store: &'a Store,
    want: Digest,
    path: PathBuf,
    file: Option<File>,
}

impl Write for Incoming<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.file {
            Some(f) => f.write(buf),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Incoming<'_> {
    /// What was written, to read from its start.
    pub fn reopen(&self) -> Result<File, String> {
        File::open(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// Moves the file into place as `d`, the digest of what was written.
    pub fn keep_as(mut self, d: Digest) -> Result<(), String> {
        self.want = d;
        self.keep(d).map(|_| ())
    }

    /// Moves the file into place if `got`, the digest of what was written, is the one wanted;
    /// `false` if it isn't.
    pub fn keep(mut self, got: Digest) -> Result<bool, String> {
        if got != self.want {
            return Ok(false);
        }
        let to = self.store.path_of(&self.want);
        let io = |e: io::Error| format!("{}: {e}", to.display());
        if let Some(f) = self.file.take() {
            f.sync_all().map_err(io)?;
        }
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir).map_err(io)?;
        }
        match fs::rename(&self.path, &to) {
            Ok(()) => Ok(true),
            // Windows refuses to replace a file btm has open, and then it is there already
            Err(_) if self.store.has(&self.want) => Ok(true),
            Err(e) => Err(io(e)),
        }
    }
}

impl Drop for Incoming<'_> {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(part: &Digest) -> String {
        format!(
            r#" {{"format": 1, "name": "M", "version": "1", "parts": [{{"kind": "lua", "digest": "{part}", "name": "main.lua"}}]}}"#
        )
    }

    #[test]
    fn a_mod_is_installed_once_every_part_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::at(dir.path());
        assert!(s.scan().is_empty());
        let part = sha256(b"return 1");
        let m = s.put(manifest(&part).as_bytes()).unwrap();
        s.put(b"{ not a manifest").unwrap();
        assert!(s.scan().is_empty() && !s.has(&part));
        s.put(b"return 1").unwrap();
        let got = s.scan();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].digest, got[0].manifest.name.as_str()), (m, "M"));
        let hex = m.to_string();
        assert!(
            dir.path()
                .join("blobs")
                .join(&hex[..2])
                .join(&hex)
                .is_file()
        );
        assert_eq!(fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);
    }

    #[test]
    fn a_changed_file_no_longer_counts() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::at(dir.path());
        let d = s.put(b"return 1").unwrap();
        assert!(s.has(&d) && s.has(&d));
        fs::write(s.path_of(&d), b"return 22").unwrap();
        assert!(!s.has(&d));
    }

    #[test]
    fn a_wrong_download_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::at(dir.path());
        let want = sha256(b"right");
        let mut f = s.begin(&want).unwrap();
        f.write_all(b"wrong").unwrap();
        assert_eq!(f.keep(sha256(b"wrong")), Ok(false));
        assert!(!s.has(&want));
        drop(s.begin(&want).unwrap());
        assert_eq!(fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);
    }

    #[test]
    fn a_manifest_after_much_space_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::at(dir.path());
        let json = format!(
            r#"{}{{"format": 1, "name": "Keys", "version": "1", "parts": []}}"#,
            " ".repeat(100)
        );
        let d = s.put(json.as_bytes()).unwrap();
        assert_eq!(s.scan()[0].digest, d);
    }

    #[test]
    fn uninstalling_keeps_what_another_mod_needs() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::at(dir.path());
        let mod_of = |name: &str, parts: &[&Digest]| {
            let parts: Vec<String> = parts
                .iter()
                .enumerate()
                .map(|(i, d)| format!(r#"{{"kind": "lua", "digest": "{d}", "name": "{i}.lua"}}"#))
                .collect();
            let json = format!(
                r#"{{"format": 1, "name": "{name}", "version": "1", "parts": [{}]}}"#,
                parts.join(", ")
            );
            s.put(json.as_bytes()).unwrap()
        };
        let [own, shared, foreign] =
            ["return 1", "return 2", "return 3"].map(|t| s.put(t.as_bytes()).unwrap());
        let gone = mod_of("Gone", &[&own, &shared, &foreign]);
        let kept = mod_of("Kept", &[&shared]);
        // a manifest of a later btm, which this lobby can't read
        let later = format!(r#"{{"format": 9, "files": ["{foreign}"]}}"#);
        s.put(later.as_bytes()).unwrap();
        assert_eq!(s.scan().len(), 2);

        s.uninstall(&[gone]).unwrap();
        let left: Vec<Digest> = s.scan().iter().map(|m| m.digest).collect();
        assert_eq!(left, [kept]);
        assert!(!s.has(&gone) && !s.has(&own));
        assert!(s.has(&shared) && s.has(&foreign));
        s.uninstall(&[gone]).unwrap();
    }
}
