//! The player's Nostr keypair, made on first run (DESIGN section 1).

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use nostr::nips::nip19::{FromBech32, ToBech32};
use nostr::prelude::{Keys, PublicKey, SecretKey};

use crate::error::{Error, Result};

pub const IDENTITY_FILE: &str = "identity.nsec";

/// The player's keypair. Debug output shows only the public key.
#[derive(Clone)]
pub struct Identity {
    keys: Keys,
}

/// A secret key as `nsec1…`, or what the player typed as one. Debug output leaves it out.
#[derive(Clone, PartialEq, Eq)]
pub struct Nsec(String);

impl Nsec {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for Nsec {
    fn from(typed: String) -> Self {
        Self(typed)
    }
}

impl fmt::Debug for Nsec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Nsec(…)")
    }
}

impl Identity {
    /// Loads `identity.nsec` from `dir`, or makes a new keypair and stores it there.
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        let path = dir.join(IDENTITY_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                restrict_permissions(&path)?;
                let keys = Keys::parse(text.trim()).map_err(|_| Error::Config {
                    path,
                    message: "not a Nostr secret key".into(),
                })?;
                Ok(Self { keys })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let identity = Self::generate();
                identity.store(dir, IDENTITY_FILE)?;
                Ok(identity)
            }
            Err(e) => Err(Error::io(path, e)),
        }
    }

    /// A new random keypair, not stored.
    pub fn generate() -> Self {
        Self {
            keys: Keys::generate(),
        }
    }

    pub fn public_key(&self) -> PublicKey {
        self.keys.public_key()
    }

    /// The public key as `npub1…`.
    pub fn npub(&self) -> String {
        npub(&self.public_key())
    }

    /// The secret key, for the player to backup.
    pub fn nsec(&self) -> Nsec {
        let Ok(nsec) = self.keys.secret_key().to_bech32();
        Nsec(nsec)
    }

    pub fn keys(&self) -> &Keys {
        &self.keys
    }

    /// Makes `nsec` the identity stored in `dir`, and keeps this one beside it in
    /// `identity-<npub>.nsec`.
    pub fn replace(&self, dir: &Path, nsec: &Nsec) -> Result<Self> {
        let keys = SecretKey::from_bech32(nsec.as_str().trim())
            .map(Keys::new)
            .map_err(|_| Error::SecretKey)?;
        if keys.public_key() == self.public_key() {
            return Err(Error::SameAccount);
        }
        let new = Self { keys };
        self.store(dir, &format!("identity-{}.nsec", self.npub()))?;
        new.store(dir, IDENTITY_FILE)?;
        Ok(new)
    }

    fn store(&self, dir: &Path, name: &str) -> Result<()> {
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        let path = dir.join(name);
        let tmp: PathBuf = dir.join(format!("{name}.tmp"));
        let nsec = self.nsec();
        let mut file = open_private(&tmp).map_err(|e| Error::io(&tmp, e))?;
        file.write_all(format!("{}\n", nsec.as_str()).as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| Error::io(&tmp, e))?;
        drop(file);
        std::fs::rename(&tmp, &path).map_err(|e| Error::io(&path, e))
    }
}

impl From<Keys> for Identity {
    /// Not stored.
    fn from(keys: Keys) -> Self {
        Self { keys }
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("npub", &self.npub())
            .finish()
    }
}

/// A public key as `npub1…`.
pub fn npub(public_key: &PublicKey) -> String {
    public_key
        .to_bech32()
        .unwrap_or_else(|_| public_key.to_hex())
}

/// Parses an `npub1…`, a `nostr:npub1…` URI or 64 hex digits.
pub fn parse_public_key(text: &str) -> Result<PublicKey> {
    let text = text.trim();
    PublicKey::parse(text).map_err(|_| Error::PublicKey(text.to_string()))
}

#[cfg(unix)]
fn open_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_private(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::create(path)
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path).map_err(|e| Error::io(path, e))?;
    if meta.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| Error::io(path, e))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_creates_then_reloads_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("btm-lobby");
        let a = Identity::load_or_create(&sub).unwrap();
        let text = std::fs::read_to_string(sub.join(IDENTITY_FILE)).unwrap();
        assert!(text.starts_with("nsec1"));
        assert_eq!(text.lines().count(), 1);
        let b = Identity::load_or_create(&sub).unwrap();
        assert_eq!(a.public_key(), b.public_key());
        assert!(!sub.join(format!("{IDENTITY_FILE}.tmp")).exists());
    }

    #[cfg(unix)]
    #[test]
    fn key_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        Identity::load_or_create(dir.path()).unwrap();
        let path = dir.path().join(IDENTITY_FILE);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        Identity::load_or_create(dir.path()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn debug_never_shows_the_secret() {
        let id = Identity::generate();
        let nsec = id.keys().secret_key().to_bech32().unwrap();
        let hex = id.keys().secret_key().to_secret_hex();
        let debug = format!("{id:?}");
        assert!(debug.contains(&id.npub()));
        assert!(!debug.contains(&nsec));
        assert!(!debug.contains(&hex));
        assert_eq!(id.nsec().as_str(), nsec);
        assert!(!format!("{:?}", id.nsec()).contains(&nsec));
    }

    #[test]
    fn an_import_replaces_the_key_and_keeps_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let old = Identity::load_or_create(dir.path()).unwrap();
        for bad in ["", "nsec1nope", &old.npub()] {
            let e = old.replace(dir.path(), &Nsec::from(bad.to_string()));
            assert!(matches!(e, Err(Error::SecretKey)), "{bad}");
        }
        let e = old.replace(dir.path(), &old.nsec());
        assert!(matches!(e, Err(Error::SameAccount)));

        let other = Identity::generate();
        let typed = Nsec::from(format!(" {}\n", other.nsec().as_str()));
        let new = old.replace(dir.path(), &typed).unwrap();
        assert_eq!(new.public_key(), other.public_key());
        let loaded = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(loaded.public_key(), other.public_key());
        let kept = dir.path().join(format!("identity-{}.nsec", old.npub()));
        let text = std::fs::read_to_string(&kept).unwrap();
        assert_eq!(text.trim(), old.nsec().as_str());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn corrupt_key_file_is_an_error_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(IDENTITY_FILE), "garbage\n").unwrap();
        assert!(Identity::load_or_create(dir.path()).is_err());
        let text = std::fs::read_to_string(dir.path().join(IDENTITY_FILE)).unwrap();
        assert_eq!(text, "garbage\n");
    }

    #[test]
    fn parses_npub_and_hex() {
        let id = Identity::generate();
        let pk = id.public_key();
        assert_eq!(parse_public_key(&id.npub()).unwrap(), pk);
        assert_eq!(
            parse_public_key(&format!(" nostr:{} ", id.npub())).unwrap(),
            pk
        );
        assert_eq!(parse_public_key(&pk.to_hex()).unwrap(), pk);
        assert!(parse_public_key("npub1nope").is_err());
    }
}
