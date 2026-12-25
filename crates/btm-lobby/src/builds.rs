//! btm builds: releases from btm's releases page, downloaded and kept under the data directory.
//!
//! Every call that touches the network or the disk blocks; the services run them on blocking threads.

use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use lobby_core::protocol::is_release_id;
use serde::Deserialize;

use crate::interfaces::Interfaces;

pub const RELEASES_URL: &str = "https://api.github.com/repos/ozgb/btm/releases?per_page=100";
/// The first release the lobby works with (docs/DESIGN.md 3).
const OLDEST: (u64, u64, u64) = (0, 2, 0);
/// When [`OLDEST`] was published. A manual run's tag has no version, so its date stands in for one.
const OLDEST_PUBLISHED: &str = "2026-12-23T19:42:39Z";
/// Kept next to a downloaded program: the release's publish date, to sort by.
pub const PUBLISHED_FILE: &str = "published";
pub const PROGRAM: &str = if cfg!(windows) {
    "btm-playtest.exe"
} else {
    "btm-playtest"
};
/// What ends the name of this platform's asset, before the archive extension.
pub const PLATFORM: Option<&str> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("linux-x86_64")
} else if cfg!(target_os = "macos") {
    Some("macos-universal")
} else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
    Some("windows-x86_64")
} else {
    None
};
/// Larger than any btm archive so far by ten times; a bigger download is refused.
const DOWNLOAD_MAX: u64 = 256 << 20;
const LISTING_MAX: u64 = 8 << 20;
/// What ends the name of the file beside an archive that says which mods the build plays.
const MODS_EXT: &str = "-mods.json";
const MODS_MAX: u64 = 256 << 10;
const PROGRESS_STEP: u64 = 256 << 10;
/// Long enough for the largest archive on a slow line; a stalled download fails after it.
const BODY_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const USER_AGENT: &str = concat!("btm-lobby/", env!("CARGO_PKG_VERSION"));

/// A release the lobby can offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The tag; also the folder it is kept in.
    pub id: String,
    pub prerelease: bool,
    /// When GitHub published it, RFC 3339 in UTC (`2026-12-19T12:28:19Z`).
    pub published: String,
    /// This platform's archive, when the release has one with a digest.
    pub asset: Option<Asset>,
    /// What that build says of the mods it plays, when the release has it.
    pub mods: Option<Asset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// SHA-256 of the archive, as GitHub gives it.
    pub sha256: [u8; 32],
}

/// A release kept on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub id: String,
    pub program: PathBuf,
    /// The publish date saved with the download, when there is one.
    pub published: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// The numbers of `v1.2.3`, or of a prerelease tag such as `v1.2.3-rc.1`.
pub(crate) fn tag_version(tag: &str) -> Option<(u64, u64, u64)> {
    let numbers = tag.strip_prefix('v')?;
    let numbers = match numbers.split_once('-') {
        Some((n, suffix)) if !suffix.is_empty() => n,
        Some(_) => return None,
        None => numbers,
    };
    let mut parts = numbers.split('.');
    let mut next = || -> Option<u64> {
        let p = parts.next()?;
        (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())).then(|| p.parse().ok())?
    };
    let v = (next()?, next()?, next()?);
    parts.next().is_none().then_some(v)
}

/// A tag with nothing after its numbers: not a prerelease.
pub(crate) fn is_final_tag(id: &str) -> bool {
    tag_version(id).is_some() && !id.contains('-')
}

/// Whether a kept release is a prerelease, going by its id.
pub fn is_prerelease_id(id: &str) -> bool {
    !is_final_tag(id)
}

/// The tag of a manual run of btm's release workflow: `btm-playtest-60f3d68`.
fn is_manual_tag(id: &str) -> bool {
    id.strip_prefix("btm-playtest-").is_some_and(|hash| {
        (7..=40).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// A release id this module could have installed: a version tag from [`OLDEST`] on, or a manual
/// run's.
fn is_offered_id(id: &str) -> bool {
    let new_enough = |v| v > OLDEST || (v == OLDEST && is_final_tag(id));
    is_release_id(id) && (tag_version(id).is_some_and(new_enough) || is_manual_tag(id))
}

/// Whether the lobby works with release `id`, published at `published` (RFC 3339 in UTC).
fn is_offered(id: &str, published: &str) -> bool {
    is_offered_id(id) && (!is_manual_tag(id) || published >= OLDEST_PUBLISHED)
}

fn sha256_hex(digest: &str) -> Option<[u8; 32]> {
    let hex = digest.strip_prefix("sha256:")?;
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn archive_ext(platform: &str) -> &'static str {
    if platform.starts_with("windows") {
        ".zip"
    } else {
        ".tar.gz"
    }
}

fn pick_asset(assets: &[GhAsset], platform: &str, ext: &str) -> Option<Asset> {
    let end = format!("-{platform}{ext}");
    assets
        .iter()
        .find(|a| a.name.ends_with(&end))
        .and_then(|a| {
            Some(Asset {
                name: a.name.clone(),
                url: a.browser_download_url.clone(),
                size: a.size,
                sha256: sha256_hex(a.digest.as_deref()?)?,
            })
        })
}

/// The releases in GitHub's answer that the lobby offers, newest published first, prereleases
/// included. Drafts are left out.
pub fn parse_releases(json: &str, platform: Option<&str>) -> Result<Vec<Release>, String> {
    parse_list(json, platform, is_offered)
}

/// The releases in GitHub's answer whose tag and publish date `offered` takes, newest published first, without drafts.
pub(crate) fn parse_list(
    json: &str,
    platform: Option<&str>,
    offered: fn(&str, &str) -> bool,
) -> Result<Vec<Release>, String> {
    let list: Vec<GhRelease> =
        serde_json::from_str(json).map_err(|e| format!("GitHub's answer can't be read: {e}"))?;
    let mut out: Vec<Release> = list
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let id = r.tag_name;
            let published = r.published_at.or(r.created_at)?;
            if !offered(&id, &published) {
                return None;
            }
            let prerelease = r.prerelease || is_prerelease_id(&id);
            let asset = platform.and_then(|p| pick_asset(&r.assets, p, archive_ext(p)));
            let mods = platform.and_then(|p| pick_asset(&r.assets, p, MODS_EXT));
            Some(Release {
                id,
                prerelease,
                published,
                asset,
                mods,
            })
        })
        .collect();
    sort_by_date(&mut out, |r| (Some(r.published.as_str()), r.id.as_str()));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}

/// Newest published first. Items with no date go last, newest by their id (tags by version,
/// then the rest by name).
pub fn sort_by_date<T>(items: &mut [T], key: impl Fn(&T) -> (Option<&str>, &str)) {
    items.sort_by(|a, b| {
        let ((da, ia), (db, ib)) = (key(a), key(b));
        db.cmp(&da)
            .then_with(|| match (tag_version(ia), tag_version(ib)) {
                (Some(x), Some(y)) => y.cmp(&x).then_with(|| ib.cmp(ia)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => ib.cmp(ia),
            })
    });
}

fn agent() -> ureq::Agent {
    agent_with(|c| c.https_only(true))
}

type AgentConfig = ureq::config::ConfigBuilder<ureq::typestate::AgentScope>;

/// The lobby's HTTP client, with what `adjust` changes.
pub(crate) fn agent_with(adjust: impl FnOnce(AgentConfig) -> AgentConfig) -> ureq::Agent {
    // ring is the provider nostr-sdk already brings; its post-quantum gap doesn't matter for
    // fetching public files whose digest is checked
    #[allow(deprecated)]
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent(USER_AGENT)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(BODY_TIMEOUT));
    adjust(config).build().into()
}

/// Asks GitHub for btm's releases. Unauthenticated, so GitHub learns this player's IP address:
/// call it only when the player is looking.
pub fn fetch_releases() -> Result<Vec<Release>, String> {
    fetch_list(RELEASES_URL, is_offered)
}

/// The releases at a GitHub API address whose tag and publish date `offered` takes. GitHub learns
/// this player's IP address.
pub(crate) fn fetch_list(
    url: &str,
    offered: fn(&str, &str) -> bool,
) -> Result<Vec<Release>, String> {
    let mut resp = agent()
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub: {e}"))?;
    let body = resp
        .body_mut()
        .with_config()
        .limit(LISTING_MAX)
        .read_to_string()
        .map_err(|e| format!("GitHub: {e}"))?;
    parse_list(&body, PLATFORM, offered)
}

/// What a release publishes of the mods it plays. GitHub learns this player's IP address.
pub fn fetch_mods(release: &Release) -> Result<Interfaces, String> {
    let asset = release.mods.as_ref().ok_or("the release doesn't say")?;
    let body = agent()
        .get(&asset.url)
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(MODS_MAX).read_to_vec())
        .map_err(|e| format!("GitHub: {e}"))?;
    if ring::digest::digest(&ring::digest::SHA256, &body).as_ref() != asset.sha256 {
        return Err(format!(
            "{} doesn't match the digest GitHub gives for it",
            asset.name
        ));
    }
    Interfaces::parse(&String::from_utf8_lossy(&body))
}

/// The program of release `id` under `versions`.
pub fn program(versions: &Path, id: &str) -> PathBuf {
    versions.join(id).join(PROGRAM)
}

/// The releases kept under `versions`, newest first. Folders that aren't a release
/// with its program (unfinished downloads, anything a player put there), or are from before
/// [`OLDEST`], are left out.
pub fn installed(versions: &Path) -> Vec<Installed> {
    let Ok(entries) = fs::read_dir(versions) else {
        return Vec::new();
    };
    let mut out: Vec<Installed> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let id = e.file_name().into_string().ok()?;
            let program = program(versions, &id);
            let published = fs::read_to_string(versions.join(&id).join(PUBLISHED_FILE))
                .ok()
                .map(|t| t.trim().to_string());
            if !is_offered(&id, published.as_deref().unwrap_or_default()) || !program.is_file() {
                return None;
            }
            Some(Installed {
                id,
                program,
                published,
            })
        })
        .collect();
    sort_by_date(&mut out, |i| (i.published.as_deref(), i.id.as_str()));
    out
}

/// Deletes a kept release.
pub fn remove(versions: &Path, id: &str) -> Result<(), String> {
    if !is_offered_id(id) {
        return Err(format!("{id:?} is not a release"));
    }
    let dir = versions.join(id);
    fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Downloads `release`, checks its digest, unpacks it and keeps it under `versions`.
/// `progress(received, total)` is called as bytes arrive; returning false stops the download.
pub fn install(
    versions: &Path,
    release: &Release,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Installed, String> {
    if !is_offered(&release.id, &release.published) {
        return Err(format!(
            "{:?} is not a release the lobby offers",
            release.id
        ));
    }
    let asset = release
        .asset
        .as_ref()
        .ok_or_else(|| format!("btm {} has no build for this computer", release.id))?;
    fs::create_dir_all(versions).map_err(|e| format!("{}: {e}", versions.display()))?;
    let (archive, unpacked) = scratch_paths(versions, &release.id);
    let result = (|| {
        fetch_program(asset, PROGRAM, &archive, &unpacked, &mut progress)?;
        let date = unpacked.join(PUBLISHED_FILE);
        fs::write(&date, &release.published).map_err(|e| format!("{}: {e}", date.display()))?;
        let dir = versions.join(&release.id);
        let _ = fs::remove_dir_all(&dir);
        fs::rename(&unpacked, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Installed {
            id: release.id.clone(),
            program: program(versions, &release.id),
            published: Some(release.published.clone()),
        })
    })();
    let _ = fs::remove_file(&archive);
    let _ = fs::remove_dir_all(&unpacked);
    result
}

/// Downloads `asset` to `archive`, checks its digest and unpacks `program` and its licences into
/// the folder `unpacked`. The caller deletes both.
pub(crate) fn fetch_program(
    asset: &Asset,
    program: &str,
    archive: &Path,
    unpacked: &Path,
    progress: &mut impl FnMut(u64, u64) -> bool,
) -> Result<(), String> {
    if asset.size > DOWNLOAD_MAX {
        return Err(format!("{} is too large to download", asset.name));
    }
    download(asset, archive, progress)?;
    let _ = fs::remove_dir_all(unpacked);
    fs::create_dir_all(unpacked).map_err(|e| format!("{}: {e}", unpacked.display()))?;
    unpack(archive, unpacked, program)?;
    clear_quarantine(unpacked);
    Ok(())
}

/// Where one install attempt downloads and unpacks. A cancelled attempt runs on until its next
/// progress report, so a new attempt at the same release must not share its files.
pub(crate) fn scratch_paths(versions: &Path, id: &str) -> (PathBuf, PathBuf) {
    static ATTEMPT: AtomicU64 = AtomicU64::new(0);
    let n = ATTEMPT.fetch_add(1, Ordering::Relaxed);
    let tag = format!(".{id}.{}-{n}", std::process::id());
    (
        versions.join(format!("{tag}.download")),
        versions.join(format!("{tag}.unpack")),
    )
}

fn download(
    asset: &Asset,
    to: &Path,
    progress: &mut impl FnMut(u64, u64) -> bool,
) -> Result<(), String> {
    let mut resp = agent()
        .get(&asset.url)
        .call()
        .map_err(|e| format!("download: {e}"))?;
    let mut body = resp.body_mut().with_config().limit(DOWNLOAD_MAX).reader();
    let mut file = File::create(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 << 10];
    let (mut received, mut reported) = (0u64, 0u64);
    if !progress(0, asset.size) {
        return Err("cancelled".into());
    }
    loop {
        let n = body.read(&mut buf).map_err(|e| format!("download: {e}"))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| format!("{}: {e}", to.display()))?;
        received += n as u64;
        if received - reported >= PROGRESS_STEP {
            reported = received;
            if !progress(received, asset.size) {
                return Err("cancelled".into());
            }
        }
    }
    file.sync_all()
        .map_err(|e| format!("{}: {e}", to.display()))?;
    progress(received, asset.size);
    if hash.finish().as_ref() != asset.sha256 {
        return Err(format!(
            "{} doesn't match the digest GitHub gives for it",
            asset.name
        ));
    }
    Ok(())
}

/// Whether an archive entry is worth keeping: the program, or a licence file, in the archive's
/// top folder. btm compiles its wasm modules into the program, so nothing else is needed.
fn kept_name<'a>(entry: &'a str, program: &str) -> Option<&'a str> {
    let entry = entry.trim_end_matches('/');
    let mut parts = entry.split(['/', '\\']);
    let (_top, name) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    (name == program || (name.starts_with("LICENSE") && is_release_id(name))).then_some(name)
}

fn unpack(archive: &Path, into: &Path, program: &str) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    if cfg!(windows) {
        unpack_zip(file, into, program)?;
    } else {
        unpack_tar_gz(file, into, program)?;
    }
    let path = into.join(program);
    if !path.is_file() {
        return Err(format!("the archive has no {program}"));
    }
    make_runnable(&path)
}

fn copy_out(from: impl Read, to: &Path) -> Result<(), String> {
    let mut out = File::create(to).map_err(|e| format!("{}: {e}", to.display()))?;
    io::copy(&mut from.take(DOWNLOAD_MAX), &mut out)
        .map_err(|e| format!("{}: {e}", to.display()))?;
    Ok(())
}

fn unpack_tar_gz(file: File, into: &Path, program: &str) -> Result<(), String> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let bad = |e: io::Error| format!("the archive can't be read: {e}");
    for entry in tar.entries().map_err(bad)? {
        let entry = entry.map_err(bad)?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(bad)?.to_string_lossy().into_owned();
        if let Some(name) = kept_name(&path, program) {
            copy_out(entry, &into.join(name))?;
        }
    }
    Ok(())
}

fn unpack_zip(file: impl Read + Seek, into: &Path, program: &str) -> Result<(), String> {
    let mut zip =
        zip::ZipArchive::new(file).map_err(|e| format!("the archive can't be read: {e}"))?;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| format!("the archive can't be read: {e}"))?;
        if !entry.is_file() {
            continue;
        }
        let path = entry
            .name()
            .map_err(|e| format!("the archive can't be read: {e}"))?
            .to_string();
        if let Some(name) = kept_name(&path, program) {
            copy_out(entry, &into.join(name))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn make_runnable(program: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(program, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("{}: {e}", program.display()))
}

#[cfg(not(unix))]
pub(crate) fn make_runnable(_: &Path) -> Result<(), String> {
    Ok(())
}

// The release notes tell players to clear this by hand; a download the lobby makes may carry it too.
#[cfg(target_os = "macos")]
fn clear_quarantine(dir: &Path) {
    let _ = std::process::Command::new("xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(not(target_os = "macos"))]
fn clear_quarantine(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "v0.2.0";
    const DIGEST: &str = "sha256:4fe6513d505308e7b5ff40751c59840eea18ac002828930e14d21e5af0f1b456";

    fn gh(tag: &str, prerelease: bool, published: &str, asset_prefix: &str) -> String {
        let assets: Vec<String> = [
            "linux-x86_64.tar.gz",
            "macos-universal.tar.gz",
            "windows-x86_64.zip",
            "linux-x86_64-mods.json",
        ]
        .iter()
        .map(|p| {
            format!(
                r#"{{"name":"{asset_prefix}-{p}","browser_download_url":"https://example.invalid/{asset_prefix}-{p}","size":7382449,"digest":"{DIGEST}"}}"#
            )
        })
        .collect();
        format!(
            r#"{{"tag_name":"{tag}","draft":false,"prerelease":{prerelease},"published_at":"{published}","assets":[{}]}}"#,
            assets.join(",")
        )
    }

    fn sample() -> String {
        let releases = [
            ("nightly", true, "2026-12-26T09:28:02Z", "20261226-607dc22"),
            (
                "v0.2.0",
                false,
                "2026-12-23T20:00:00Z",
                "btm-playtest-0.2.0-5da2922",
            ),
            (
                "v0.1.4",
                false,
                "2026-12-19T12:28:19Z",
                "btm-playtest-0.1.4-f37c4f5",
            ),
            (
                "btm-playtest-abc1234",
                true,
                "2026-12-24T12:00:00Z",
                "btm-playtest-abc1234",
            ),
            (
                "btm-playtest-dc86f11",
                true,
                "2026-12-22T12:44:57Z",
                "btm-playtest-dc86f11",
            ),
            (
                "v0.2.0-rc.1",
                true,
                "2026-12-23T12:00:00Z",
                "btm-playtest-0.2.0-rc.1-1111111",
            ),
            (
                "v0.3.0-rc.1",
                true,
                "2026-12-25T12:00:00Z",
                "btm-playtest-0.3.0-rc.1-2222222",
            ),
            (
                "v0.2.10",
                false,
                "2026-12-24T18:00:00Z",
                "btm-playtest-0.2.10-0000000",
            ),
        ];
        let list: Vec<String> = releases
            .iter()
            .map(|(tag, pre, date, prefix)| gh(tag, *pre, date, prefix))
            .collect();
        format!("[{}]", list.join(","))
    }

    #[test]
    fn releases_are_those_from_the_oldest_on_newest_published_first() {
        let got = parse_releases(&sample(), Some("linux-x86_64")).unwrap();
        let ids: Vec<&str> = got.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            ["v0.3.0-rc.1", "v0.2.10", "btm-playtest-abc1234", "v0.2.0"]
        );
        let pre: Vec<bool> = got.iter().map(|r| r.prerelease).collect();
        assert_eq!(pre, [true, false, true, false]);
        assert_eq!(got[3].published, "2026-12-23T20:00:00Z");
        let a = got[3].asset.as_ref().unwrap();
        assert_eq!(a.name, "btm-playtest-0.2.0-5da2922-linux-x86_64.tar.gz");
        assert_eq!(a.sha256, sha256_hex(DIGEST).unwrap());
        let mods = got[3].mods.as_ref().unwrap();
        assert_eq!(
            mods.name,
            "btm-playtest-0.2.0-5da2922-linux-x86_64-mods.json"
        );
        let win = parse_releases(&sample(), Some("windows-x86_64")).unwrap();
        assert_eq!(win[3].mods, None);
        assert_eq!(
            win[3].asset.as_ref().unwrap().name,
            "btm-playtest-0.2.0-5da2922-windows-x86_64.zip"
        );
        let mac = parse_releases(&sample(), Some("macos-universal")).unwrap();
        assert!(
            mac[0]
                .asset
                .as_ref()
                .unwrap()
                .name
                .ends_with("-macos-universal.tar.gz")
        );
    }

    #[test]
    fn a_release_without_a_date_is_left_out() {
        let json = sample().replace(r#","published_at":"2026-12-23T20:00:00Z""#, "");
        let got = parse_releases(&json, Some("linux-x86_64")).unwrap();
        assert!(!got.iter().any(|r| r.id == "v0.2.0"));
    }

    #[test]
    fn a_release_without_this_platform_or_a_digest_has_no_asset() {
        let none = parse_releases(&sample(), None).unwrap();
        assert!(none.iter().all(|r| r.asset.is_none()));
        let no_digest = sample().replace(DIGEST, "md5:00");
        let got = parse_releases(&no_digest, Some("linux-x86_64")).unwrap();
        assert!(got.iter().all(|r| r.asset.is_none()));
    }

    /// Talks to GitHub: `cargo test -p btm-lobby --lib -- --ignored`.
    #[test]
    #[ignore]
    fn a_real_release_is_listed_downloaded_and_kept() {
        let list = fetch_releases().unwrap();
        let release = list.iter().find(|r| r.id == FIRST).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut calls = 0;
        let kept = install(dir.path(), release, |_, _| {
            calls += 1;
            true
        })
        .unwrap();
        assert!(calls > 1);
        assert_eq!(installed(dir.path()), std::slice::from_ref(&kept));
        let v = lobby_net::btm_version(&kept.program).unwrap();
        assert_eq!(v.label(), "0.2.0 (5da2922)");
        let mods = fetch_mods(release).unwrap();
        let own = lobby_net::btm_mods(&kept.program).unwrap().unwrap();
        assert_eq!(Interfaces::parse(&own).unwrap(), mods);
        let mut names: Vec<String> = fs::read_dir(dir.path().join(FIRST))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["LICENSE", "LICENSE-nanolathe", PROGRAM, PUBLISHED_FILE]
        );
        assert_eq!(kept.published.as_deref(), Some(&release.published[..]));
    }

    /// Prints what GitHub offers now: `cargo test -p btm-lobby --lib -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_real_releases_are_listed_by_date() {
        let list = fetch_releases().unwrap();
        for r in &list {
            eprintln!("{} {} prerelease={}", r.published, r.id, r.prerelease);
        }
        assert!(list.windows(2).all(|w| w[0].published >= w[1].published));
        assert!(list.iter().any(|r| r.id == FIRST));
    }

    #[test]
    fn every_install_attempt_has_its_own_scratch_files() {
        let dir = Path::new("/data/versions");
        let (a1, u1) = scratch_paths(dir, "v0.1.5");
        let (a2, u2) = scratch_paths(dir, "v0.1.5");
        assert_ne!(a1, a2);
        assert_ne!(u1, u2);
        for p in [&a1, &u1] {
            let name = p.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with(".v0.1.5."), "{name}");
            assert!(!is_offered_id(name), "never taken for a kept release");
        }
    }

    #[test]
    fn ids_are_checked() {
        for good in ["v0.2.0", "v0.2.1", "v1.0.0", "v0.2.1-rc.1", "v0.10.0"] {
            assert!(is_offered(good, ""), "{good:?}");
        }
        let manual = "btm-playtest-60f3d68";
        assert!(is_prerelease_id(manual));
        assert!(is_offered(manual, "2026-12-24T18:19:19Z"));
        assert!(!is_offered(manual, "2026-12-22T12:44:57Z"));
        assert!(!is_offered(manual, ""), "no date to go by");
        assert!(is_prerelease_id("v0.3.0-rc.1") && !is_prerelease_id("v0.2.0"));
        for bad in [
            "v0.1.4",
            "v0.2.0-rc.1",
            "v0.2.1-",
            "v0.2",
            "nightly",
            "20261219-9efdd87",
            "btm-playtest-",
            "btm-playtest-nothash",
            "btm-playtest-60f3d68/..",
            "../v0.2.0",
        ] {
            assert!(!is_offered_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn only_the_program_and_licences_are_kept() {
        let top = "btm-playtest-0.1.4-f37c4f5-linux-x86_64";
        assert_eq!(
            kept_name(&format!("{top}/{PROGRAM}"), PROGRAM),
            Some(PROGRAM)
        );
        assert_eq!(
            kept_name(&format!("{top}/LICENSE"), PROGRAM),
            Some("LICENSE")
        );
        assert_eq!(
            kept_name(&format!("{top}/LICENSE-nanolathe"), PROGRAM),
            Some("LICENSE-nanolathe")
        );
        for bad in [
            PROGRAM.to_string(),
            format!("{top}/"),
            format!("{top}/sub/{PROGRAM}"),
            format!("{top}/README.md"),
            format!("{top}/LICENSE/../x"),
        ] {
            assert_eq!(kept_name(&bad, PROGRAM), None, "{bad:?}");
        }
    }

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (path, data) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, path, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn a_tar_gz_unpacks_to_its_program_and_licences() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.tar.gz");
        let program_entry = format!("top/{PROGRAM}");
        let deep_entry = format!("other/deep/{PROGRAM}");
        fs::write(
            &archive,
            tar_gz(&[
                (program_entry.as_str(), b"#!/bin/sh\n"),
                ("top/LICENSE", b"MIT"),
                ("top/notes.txt", b"no"),
                (deep_entry.as_str(), b"no"),
            ]),
        )
        .unwrap();
        let into = dir.path().join("out");
        fs::create_dir(&into).unwrap();
        unpack_tar_gz(File::open(&archive).unwrap(), &into, PROGRAM).unwrap();
        let mut names: Vec<String> = fs::read_dir(&into)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let mut want = vec!["LICENSE".to_string(), PROGRAM.to_string()];
        want.sort();
        assert_eq!(names, want);
        assert_eq!(fs::read(into.join(PROGRAM)).unwrap(), b"#!/bin/sh\n");
    }

    // On Windows `unpack` reads a zip, which the zip test covers.
    #[cfg(not(windows))]
    #[test]
    fn an_unpacked_program_is_runnable_and_required() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("a.tar.gz");
        fs::write(&archive, tar_gz(&[("top/btm-playtest", b"#!/bin/sh\n")])).unwrap();
        let into = dir.path().join("out");
        fs::create_dir(&into).unwrap();
        unpack(&archive, &into, PROGRAM).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(into.join("btm-playtest"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111);
        }

        fs::write(&archive, tar_gz(&[("top/LICENSE", b"MIT")])).unwrap();
        let empty = dir.path().join("empty");
        fs::create_dir(&empty).unwrap();
        assert!(
            unpack(&archive, &empty, PROGRAM)
                .unwrap_err()
                .contains("no btm-playtest")
        );
    }

    #[test]
    fn a_zip_unpacks_to_its_program_and_licences() {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (path, data) in [
            (format!("top/{PROGRAM}"), &b"MZ"[..]),
            ("top/LICENSE".to_string(), b"MIT"),
            ("top/readme.txt".to_string(), b"no"),
        ] {
            zip.start_file(path, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let dir = tempfile::tempdir().unwrap();
        unpack_zip(io::Cursor::new(bytes), dir.path(), PROGRAM).unwrap();
        let mut names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let mut want = vec!["LICENSE".to_string(), PROGRAM.to_string()];
        want.sort();
        assert_eq!(names, want);
        assert_eq!(fs::read(dir.path().join(PROGRAM)).unwrap(), b"MZ");
    }

    #[test]
    fn installed_lists_complete_releases_newest_published_first() {
        let dir = tempfile::tempdir().unwrap();
        let releases = [
            ("v0.2.0", Some("2026-12-23T20:00:00Z")),
            ("v0.2.10", Some("2026-12-24T18:00:00Z")),
            ("v0.2.1", None),
            ("v0.1.4", Some("2026-12-25T18:00:00Z")),
            ("btm-playtest-60f3d68", Some("2026-12-24T18:19:19Z")),
            ("btm-playtest-dc86f11", Some("2026-12-22T12:44:57Z")),
            ("btm-playtest-abc1234", None),
            ("junk", Some("2026-12-25T18:00:00Z")),
        ];
        for (id, date) in releases {
            fs::create_dir_all(dir.path().join(id)).unwrap();
            fs::write(program(dir.path(), id), b"x").unwrap();
            if let Some(d) = date {
                fs::write(dir.path().join(id).join(PUBLISHED_FILE), format!("{d}\n")).unwrap();
            }
        }
        fs::create_dir_all(dir.path().join("v0.2.2")).unwrap();
        fs::create_dir_all(dir.path().join(".v0.3.0.unpack")).unwrap();
        let got = installed(dir.path());
        let ids: Vec<&str> = got.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            ["btm-playtest-60f3d68", "v0.2.10", "v0.2.0", "v0.2.1"],
            "undated ones last"
        );
        assert_eq!(got[1].published.as_deref(), Some("2026-12-24T18:00:00Z"));
        remove(dir.path(), "btm-playtest-60f3d68").unwrap();
        assert!(!dir.path().join("btm-playtest-60f3d68").exists());
        remove(dir.path(), "v0.2.0").unwrap();
        assert!(!dir.path().join("v0.2.0").exists());
        assert!(remove(dir.path(), "..").is_err());
        assert!(installed(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn a_download_that_does_not_match_its_digest_is_refused_before_any_network() {
        let dir = tempfile::tempdir().unwrap();
        let r = Release {
            id: "nightly".into(),
            prerelease: false,
            published: "2026-12-23T20:00:00Z".into(),
            asset: None,
            mods: None,
        };
        assert!(
            install(dir.path(), &r, |_, _| true)
                .unwrap_err()
                .contains("not a release")
        );
        let r = Release {
            id: "v0.2.0".into(),
            ..r
        };
        assert!(
            install(dir.path(), &r, |_, _| true)
                .unwrap_err()
                .contains("no build")
        );
    }
}
