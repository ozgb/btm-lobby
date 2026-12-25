//! Fetching mods (docs/DESIGN.md 7.4) and checking one before it is published (7.7). Everything here blocks.
//!
//! The download prompt shows [`ModFetch::sources`], and a fetch contacts nothing else.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use lobby_core::PublicKey;
use lobby_core::mods::{
    Digest, GithubRelease, ModDraft, ModVersion, PartSources, Topic, is_github_repo,
    readme_problem, source_url,
};
use serde::Deserialize;
use url::Url;

use crate::manifest::{self, Manifest, Part, PartKind};
use crate::originals;
use crate::store::{Hasher, InstalledMod, MANIFEST_MAX, Store};

mod link;
pub use link::{GithubLink, LinkedMod};

const PART_MAX: u64 = 64 << 20;
const MOD_MAX: u64 = 512 << 20;
const RELEASE_MAX: u64 = 8 << 20;
/// Enough of a README to say how much too long it is.
const README_READ_MAX: u64 = 1 << 20;
const REDIRECTS_MAX: usize = 5;
/// How many mods are fetched at the same time, and how many files of each.
pub(crate) const MODS_AT_ONCE: usize = 3;
const PARTS_AT_ONCE: usize = 6;
/// The file of a mod's GitHub release that has its parts compressed, by their paths in the mod's folder.
const ARCHIVE: &str = "parts.zip";
/// How many files of one name are read from an archive: only one of them can be the part.
const TRIES_MAX: usize = 4;
/// How many originals of a mod's releases are looked in, `MOD_MAX` of them in all.
const ORIGINALS_MAX: usize = 64;
const PROGRESS_STEP: u64 = 256 << 10;
/// A body has to bring `SLOW_BYTES` in this time, or the next source is tried.
const SLOW_AFTER: Duration = Duration::from_secs(30);
const SLOW_BYTES: u64 = 32 << 10;
/// How long a cancelled fetch may take to notice.
const TURN: Duration = Duration::from_millis(500);
const RAW_HOST: &str = "raw.githubusercontent.com";
/// Publishing keys whose sources are used for one mod: anyone can publish for any digest.
const PUBLISHERS_MAX: usize = 8;

/// The parts to be found at each folded path, and how many files there were read.
type Wanted<'a> = HashMap<Vec<u8>, (Vec<&'a Part>, usize)>;

/// Where GitHub's API and its repositories' files are, and the hosts a release asset may come from.
#[derive(Debug, Clone)]
struct Github {
    api: String,
    raw: String,
    hosts: Vec<String>,
}

impl Default for Github {
    fn default() -> Self {
        Self {
            api: "https://api.github.com".into(),
            raw: format!("https://{RAW_HOST}"),
            hosts: [
                "api.github.com",
                "github.com",
                "objects.githubusercontent.com",
                "release-assets.githubusercontent.com",
            ]
            .map(String::from)
            .to_vec(),
        }
    }
}

/// A mod to fetch, with every source the player is asked to allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModFetch {
    pub digest: Digest,
    /// The version events that name it, the one to show first.
    pub versions: Vec<ModVersion>,
    /// The Blossom servers of the authors, then the player's own.
    pub blossom: Vec<Url>,
}

/// One line of the download prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLine {
    /// What learns the player's address.
    pub host: String,
    pub detail: String,
}

fn host_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    }
}

/// Whether a URL is one of github.com's, which answers with a redirect to where the file is.
fn is_github(url: &Url) -> bool {
    matches!(url.host_str(), Some("github.com" | "www.github.com"))
}

/// `owner/repo` of the GitHub repository that a file's URL is in.
fn repo_of(url: &Url) -> Option<String> {
    let mut path = url.path_segments()?;
    let repo = format!("{}/{}", path.next()?, path.next()?);
    let in_repo = if is_github(url) {
        // it has files outside of repositories too, such as those attached to a comment
        matches!(path.next(), Some("raw" | "releases"))
    } else {
        url.host_str() == Some(RAW_HOST)
    };
    (in_repo && is_github_repo(&repo)).then_some(repo)
}

/// `owner/repo` of the GitHub repository a mod is published from, by its publisher's word: the
/// manifest's, else that of its parts.
pub fn github_repo(v: &ModVersion) -> Option<String> {
    let parts = &v.sources;
    v.urls
        .iter()
        .find_map(repo_of)
        .or_else(|| parts.github.as_ref().map(GithubRelease::repo))
        .or_else(|| parts.base.as_ref().and_then(repo_of))
}

/// The hosts a listed URL may send the lobby to.
fn hosts_for(url: &Url) -> Vec<String> {
    let mut hosts = vec![host_of(url)];
    if is_github(url) {
        hosts.extend(Github::default().hosts);
        hosts.push(RAW_HOST.into());
    }
    hosts
}

/// A listed URL's line in the prompt, with `and` after it.
fn url_line(url: &Url, and: &str) -> SourceLine {
    let mut detail = format!("{url}{and}");
    if is_github(url) {
        detail.push_str(
            "; github.com sends the lobby on to raw.githubusercontent.com, \
             objects.githubusercontent.com or release-assets.githubusercontent.com",
        );
    }
    SourceLine {
        host: host_of(url),
        detail,
    }
}

/// Whether the lobby fetches from this URL at all; `http` only in loopback mode.
pub fn is_usable(url: &Url, loopback: bool) -> bool {
    url.scheme() == "https" || (loopback && url.scheme() == "http")
}

fn blossom_url(server: &Url, d: &Digest) -> Option<Url> {
    let root = server.as_str().split(['?', '#']).next()?;
    Url::parse(&format!("{}/{d}", root.trim_end_matches('/'))).ok()
}

/// Percent-encodes every byte outside `A-Z a-z 0-9 - . _ ~ /`.
fn encode_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn is_original(url: &Url) -> bool {
    url.path_segments()
        .and_then(|mut s| s.next_back())
        .is_some_and(originals::is_original)
}

/// The path of a part's file in the mod's folder.
fn file_name(part: &Part) -> &str {
    match &part.kind {
        PartKind::Data { path, .. } => path,
        PartKind::Lua { name, .. } | PartKind::Module { name, .. } => name,
    }
}

/// The file of a part under a `base`.
fn base_file(base: &Url, part: &Part) -> Option<Url> {
    let url = Url::parse(&format!("{base}{}", encode_path(file_name(part)))).ok()?;
    // a part named `..` would climb out of the folder the player was shown
    (url.as_str().starts_with(base.as_str()) && url != *base).then_some(url)
}

fn is_in_release(manifest: &Url) -> bool {
    matches!(
        GithubLink::parse(manifest.as_str()),
        Some(GithubLink::Release { .. })
    )
}

/// Whether a release has a file attached under the same name: GitHub changes others.
fn is_release_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    name.bytes().all(plain) && !name.starts_with('.') && !name.ends_with('.')
}

/// Where the README at `path` of a mod's folder is: a release has files and no folders.
fn readme_url(manifest: &Url, base: Option<&Url>, path: &str) -> Option<Url> {
    let (folder, path) = if is_in_release(manifest) {
        (manifest.join(".").ok()?, path.rsplit('/').next()?)
    } else {
        let folder = base.cloned().or_else(|| manifest.join(".").ok())?;
        (folder, path)
    };
    source_url(&format!("{folder}{}", encode_path(path)))
}

impl ModFetch {
    /// `versions` with the one by `first` first, then those by `followed` keys, then the rest in
    /// any order, and only as many publishing keys as the lobby asks. `servers` are the authors' Blossom servers, `own` the player's.
    pub fn new(
        digest: Digest,
        mut versions: Vec<ModVersion>,
        first: Option<PublicKey>,
        followed: impl Fn(&PublicKey) -> bool,
        servers: &HashMap<PublicKey, Vec<Url>>,
        own: &[Url],
        loopback: bool,
    ) -> Self {
        // the newest event of each key counts
        versions.sort_by_key(|v| std::cmp::Reverse((v.created_at, v.id)));
        let mut seen = BTreeSet::new();
        versions.retain(|v| v.digest == digest && seen.insert(v.author));
        // everything in an event is its publisher's to choose, so only chance is fair to the rest
        let chance = RandomState::new();
        versions.sort_by_cached_key(|v| {
            (
                Some(v.author) != first,
                !followed(&v.author),
                chance.hash_one(v.author),
            )
        });
        versions.truncate(PUBLISHERS_MAX);
        for v in &mut versions {
            let s = &mut v.sources;
            v.urls.retain(|u| is_usable(u, loopback));
            s.parts.retain(|(_, u)| is_usable(u, loopback));
            s.base.take_if(|u| !is_usable(u, loopback));
        }
        let mut blossom: Vec<Url> = Vec::new();
        for u in versions
            .iter()
            .filter_map(|v| servers.get(&v.author))
            .flatten()
            .chain(own)
        {
            if is_usable(u, loopback) && !blossom.contains(u) {
                blossom.push(u.clone());
            }
        }
        Self {
            digest,
            versions,
            blossom,
        }
    }

    /// Every source a fetch may contact, in the order they are tried.
    pub fn sources(&self) -> Vec<SourceLine> {
        let mut out: Vec<SourceLine> = Vec::new();
        let mut add = |line: SourceLine| {
            if !out.contains(&line) {
                out.push(line);
            }
        };
        for u in self.versions.iter().flat_map(|v| &v.urls) {
            add(url_line(u, ""));
        }
        for (_, u) in self.versions.iter().flat_map(|v| &v.sources.parts) {
            add(url_line(u, ""));
        }
        for g in self
            .versions
            .iter()
            .filter_map(|v| v.sources.github.as_ref())
        {
            add(SourceLine {
                host: "api.github.com".into(),
                detail: format!(
                    "the release {} of {}; its files come from github.com and GitHub's download hosts \
                     objects.githubusercontent.com and release-assets.githubusercontent.com",
                    g.tag,
                    g.repo()
                ),
            });
        }
        for u in self.versions.iter().filter_map(|v| v.sources.base.as_ref()) {
            add(url_line(u, " and the files under it"));
        }
        for u in &self.blossom {
            add(SourceLine {
                host: host_of(u),
                detail: format!("Blossom server {u}"),
            });
        }
        out
    }
}

/// How far a mod's download is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    /// Files in the store, and how many the mod has; 0 until its manifest is read.
    pub files: usize,
    pub files_total: usize,
    pub received: u64,
}

enum Miss {
    /// This source doesn't have the file; the next one may.
    Source(String),
    /// No source can help.
    Stop(String),
}

impl fmt::Display for Miss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Miss::Source(s) | Miss::Stop(s) => f.write_str(s),
        }
    }
}

#[derive(Deserialize)]
struct GhRelease {
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

impl GhRelease {
    fn assets(&self) -> Assets {
        let urls = self.assets.iter().map(|a| &a.browser_download_url);
        Assets {
            all: urls.filter_map(|u| Url::parse(u).ok()).collect(),
            by_digest: self.by_digest(),
        }
    }

    /// The files GitHub gives a digest for.
    fn by_digest(&self) -> HashMap<Digest, Url> {
        self.assets
            .iter()
            .filter_map(|a| {
                let d = a.digest.as_deref()?.strip_prefix("sha256:")?.parse().ok()?;
                Some((d, Url::parse(&a.browser_download_url).ok()?))
            })
            .collect()
    }
}

/// A release's files.
#[derive(Debug, Clone)]
struct Assets {
    all: Vec<Url>,
    by_digest: HashMap<Digest, Url>,
}

impl Assets {
    fn archive(&self) -> Option<&Url> {
        self.all.iter().find(|u| link::is_named(u, ARCHIVE))
    }

    /// The files the mod's maps may first have been given out as.
    fn originals(&self) -> impl Iterator<Item = &Url> {
        self.all.iter().filter(|u| is_original(u))
    }
}

/// Runs `f` on `items`, started in their order, on up to `n` threads. Once it returns false, no more are started.
pub(crate) fn each_at_once<T: Sync>(n: usize, items: &[T], f: impl Fn(&T) -> bool + Sync) {
    let next = AtomicUsize::new(0);
    let work = || {
        while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
            if !f(item) {
                next.store(items.len(), Ordering::Relaxed);
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 0..n.min(items.len()) {
            s.spawn(work);
        }
    });
}

type Report<'a> = &'a mut (dyn FnMut(Progress) -> bool + Send);

/// What the threads that fetch a mod's files share.
struct Shared<'a> {
    progress: Progress,
    /// The bytes of the files that were the right ones.
    kept: u64,
    report: Report<'a>,
}

type Answer = Arc<OnceLock<Result<Assets, String>>>;

/// Downloads the files of one mod.
pub struct Fetcher<'a> {
    store: &'a Store,
    loopback: bool,
    github: Github,
    agent: ureq::Agent,
    releases: Mutex<HashMap<GithubRelease, Answer>>,
    shared: Mutex<Shared<'a>>,
    /// A part failed, so the others being fetched are given up.
    failed: AtomicBool,
    parts_at_once: usize,
    slow_after: Duration,
    /// How much is read out of one archive, so that a small one can't fill the disk.
    unpacked_max: u64,
}

impl<'a> Fetcher<'a> {
    /// `report` is called as bytes arrive; returning false stops the fetch.
    pub fn new(store: &'a Store, loopback: bool, report: Report<'a>) -> Self {
        Self {
            store,
            loopback,
            github: Github::default(),
            agent: crate::builds::agent_with(|c| {
                c.max_redirects(0)
                    .max_redirects_will_error(false)
                    .http_status_as_error(false)
                    .max_idle_connections_per_host(PARTS_AT_ONCE)
            }),
            releases: Mutex::default(),
            shared: Mutex::new(Shared {
                progress: Progress::default(),
                kept: 0,
                report,
            }),
            failed: AtomicBool::new(false),
            parts_at_once: PARTS_AT_ONCE,
            slow_after: SLOW_AFTER,
            unpacked_max: MOD_MAX,
        }
    }

    fn reported(&self) -> Result<(), Miss> {
        self.advance(|_| ())
    }

    /// Changes the progress and reports it, in one step so that reports never go back in time.
    fn advance(&self, change: impl FnOnce(&mut Progress)) -> Result<(), Miss> {
        let mut shared = self.shared.lock().unwrap();
        change(&mut shared.progress);
        let progress = shared.progress;
        if (shared.report)(progress) && !self.failed.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(Miss::Stop("cancelled".into()))
        }
    }

    /// `get`, which counts what arrives towards the mod's size only when `want` says the file is
    /// the right one, so a source's junk can't use up the limit.
    fn get_as(
        &self,
        want: impl FnOnce(&Digest) -> bool,
        url: &Url,
        hosts: &[String],
        limit: u64,
        out: &mut dyn Write,
    ) -> Result<Digest, Miss> {
        let mut size = 0;
        let got = self.stream(url, hosts, limit, out, &mut size);
        let mut shared = self.shared.lock().unwrap();
        if got.as_ref().is_ok_and(want) {
            shared.kept += size;
            // the files that came at the same time each fitted without the others
            if shared.kept > MOD_MAX {
                return Err(mod_too_large());
            }
        } else {
            shared.progress.received -= size;
        }
        got
    }

    /// `get_as`, for a file whose digest isn't known.
    fn get(
        &self,
        url: &Url,
        hosts: &[String],
        limit: u64,
        out: &mut dyn Write,
    ) -> Result<Digest, Miss> {
        self.get_as(|_| true, url, hosts, limit, out)
    }

    /// Streams `url` into `out`, following redirects only to `hosts`; returns the digest of the body.
    /// `size` is what arrived, also when it fails.
    fn stream(
        &self,
        url: &Url,
        hosts: &[String],
        limit: u64,
        out: &mut dyn Write,
        size: &mut u64,
    ) -> Result<Digest, Miss> {
        let first = host_of(url);
        let miss = |why: String| Miss::Source(format!("{first}: {why}"));
        let mut url = url.clone();
        let mut resp = None;
        for _ in 0..=REDIRECTS_MAX {
            if !is_usable(&url, self.loopback) {
                return Err(miss("not an https address".into()));
            }
            if !hosts.contains(&host_of(&url)) {
                return Err(miss(format!(
                    "it redirects to {}, which wasn't in the prompt",
                    host_of(&url)
                )));
            }
            self.reported()?;
            let r = self
                .agent
                .get(url.as_str())
                .call()
                .map_err(|e| miss(e.to_string()))?;
            match r.status().as_u16() {
                200 => {
                    resp = Some(r);
                    break;
                }
                301 | 302 | 303 | 307 | 308 => {
                    url = r
                        .headers()
                        .get("location")
                        .and_then(|l| url.join(l.to_str().ok()?).ok())
                        .ok_or_else(|| miss("a redirect to nowhere".into()))?;
                }
                s => return Err(miss(format!("HTTP {s}"))),
            }
        }
        let resp = resp.ok_or_else(|| miss("too many redirects".into()))?;
        let body = resp.into_body().into_with_config().limit(limit + 1);
        let chunks = read_apart(body.reader());
        let mut hash = Hasher::new();
        let mut unreported = 0;
        let (mut since, mut brought) = (Instant::now(), 0);
        loop {
            if since.elapsed() >= self.slow_after {
                if brought < SLOW_BYTES {
                    return Err(miss("too slow".into()));
                }
                (since, brought) = (Instant::now(), 0);
            }
            let chunk = match chunks.recv_timeout(TURN.min(self.slow_after)) {
                Ok(c) => c.map_err(|e| miss(e.to_string()))?,
                Err(RecvTimeoutError::Timeout) => {
                    self.reported()?;
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let n = chunk.len();
            brought += n as u64;
            *size += n as u64;
            unreported += n as u64;
            let kept = {
                let mut shared = self.shared.lock().unwrap();
                shared.progress.received += n as u64;
                shared.kept
            };
            if *size > limit {
                return Err(miss(format!("larger than {} MB", limit >> 20)));
            }
            if kept + *size > MOD_MAX {
                return Err(mod_too_large());
            }
            hash.update(&chunk);
            out.write_all(&chunk)
                .map_err(|e| Miss::Stop(e.to_string()))?;
            if unreported >= PROGRESS_STEP {
                unreported = 0;
                self.reported()?;
            }
        }
        Ok(hash.finish())
    }

    /// Fetches the file `d` from `url` into the store.
    fn keep(&self, d: &Digest, url: &Url, hosts: &[String]) -> Result<(), Miss> {
        let mut file = self.store.begin(d).map_err(Miss::Stop)?;
        let got = self.get_as(|got| got == d, url, hosts, PART_MAX, &mut file)?;
        if file.keep(got).map_err(Miss::Stop)? {
            Ok(())
        } else {
            Err(Miss::Source(format!(
                "{}: another file than the one published",
                host_of(url)
            )))
        }
    }

    /// The assets of a release, asked for once.
    fn release(&self, g: &GithubRelease) -> Result<Assets, String> {
        let answer = self
            .releases
            .lock()
            .unwrap()
            .entry(g.clone())
            .or_default()
            .clone();
        let ask = || {
            let path = format!("repos/{}/releases/tags/{}", g.repo(), encode_path(&g.tag));
            self.api::<GhRelease>(&path)
                .map(|r| r.assets())
                .map_err(|m| m.to_string())
        };
        answer.get_or_init(ask).clone()
    }

    /// Fetches the manifest's bytes from the first source that has it.
    fn manifest(&self, d: &Digest, urls: &[Url]) -> Result<Vec<u8>, Miss> {
        let mut why = Vec::new();
        for url in urls {
            let mut bytes = Vec::new();
            match self.get_as(
                |got| got == d,
                url,
                &hosts_for(url),
                MANIFEST_MAX,
                &mut bytes,
            ) {
                Ok(got) if got == *d => return Ok(bytes),
                Ok(_) => why.push(format!("{}: another file", host_of(url))),
                Err(Miss::Source(e)) => why.push(e),
                Err(stop) => return Err(stop),
            }
        }
        Err(Miss::Stop(format!(
            "no source has its manifest{}",
            reasons(&why)
        )))
    }

    /// Fetches one part from the first source that has it, in the order of 7.4.
    fn part(&self, part: &Part, sources: &[&PartSources], blossom: &[Url]) -> Result<(), Miss> {
        let d = &part.digest;
        let mut why = Vec::new();
        let mut attempt = |url: &Url, hosts: &[String]| match self.keep(d, url, hosts) {
            Ok(()) => Ok(true),
            Err(Miss::Source(e)) => {
                why.push(e);
                Ok(false)
            }
            Err(stop) => Err(stop),
        };
        for (_, url) in sources
            .iter()
            .flat_map(|s| &s.parts)
            .filter(|(p, _)| p == d)
        {
            if attempt(url, &hosts_for(url))? {
                return Ok(());
            }
        }
        let mut releases = Vec::new();
        for g in sources.iter().filter_map(|s| s.github.as_ref()) {
            let assets = self.release(g);
            self.reported()?;
            match assets.map(|a| a.by_digest.get(d).cloned()) {
                Ok(Some(url)) => {
                    let hosts = self.github.hosts.clone();
                    if attempt(&url, &hosts)? {
                        return Ok(());
                    }
                }
                Ok(None) => releases.push(format!("{} {}: no such file", g.repo(), g.tag)),
                Err(e) => releases.push(e),
            }
        }
        let bases = sources.iter().filter_map(|s| s.base.as_ref());
        for url in bases
            .filter_map(|b| base_file(b, part))
            .chain(blossom.iter().filter_map(|s| blossom_url(s, d)))
        {
            if attempt(&url, &hosts_for(&url))? {
                return Ok(());
            }
        }
        releases.extend(why);
        Err(Miss::Source(format!(
            "no source has the part {}{}",
            d.short(),
            reasons(&releases)
        )))
    }

    /// The archives of the sources' releases that aren't in `tried`.
    fn archives(&self, sources: &[&PartSources], tried: &BTreeSet<Url>) -> Vec<Url> {
        let releases = sources.iter().filter_map(|s| s.github.as_ref());
        let mut urls: Vec<Url> = releases
            .filter_map(|g| self.release(g).ok()?.archive().cloned())
            .filter(|u| !tried.contains(u))
            .collect();
        urls.dedup();
        urls
    }

    /// Gets what it can of `parts` from the first archive that has any, and says which. What is
    /// wrong with an archive only means that its parts come from elsewhere.
    fn archived(
        &self,
        parts: &[&Part],
        sources: &[&PartSources],
        tried: &mut BTreeSet<Url>,
    ) -> Result<BTreeSet<Digest>, Miss> {
        for url in self.archives(sources, tried) {
            self.reported()?;
            tried.insert(url.clone());
            let mut size = 0;
            let got = match self.unpack(&url, parts, &mut size) {
                Ok(got) => got,
                Err(Miss::Source(_)) => BTreeSet::new(),
                Err(stop) => return Err(stop),
            };
            if !got.is_empty() {
                return Ok(got);
            }
            self.shared.lock().unwrap().progress.received -= size;
        }
        Ok(BTreeSet::new())
    }

    fn unpack(&self, url: &Url, parts: &[&Part], size: &mut u64) -> Result<BTreeSet<Digest>, Miss> {
        let bad = |e: String| Miss::Source(format!("{ARCHIVE}: {e}"));
        let mut file = self.store.scratch().map_err(Miss::Stop)?;
        // so that an archive over the limit is this source's fault, not the mod's
        let limit = MOD_MAX.saturating_sub(self.shared.lock().unwrap().kept);
        self.stream(url, &self.github.hosts, limit, &mut file, size)?;
        let archive = file.reopen().map_err(Miss::Stop)?;
        let mut zip = zip::ZipArchive::new(archive).map_err(|e| bad(e.to_string()))?;
        // the parts of each name not found yet, and how many files of that name were read
        let mut wanted: HashMap<&str, (Vec<&Part>, usize)> = HashMap::new();
        for p in parts {
            wanted.entry(file_name(p)).or_default().0.push(p);
        }
        let mut got = BTreeSet::new();
        let mut budget = self.unpacked_max;
        for i in 0..zip.len() {
            if budget == 0 || got.len() == parts.len() {
                break;
            }
            self.reported()?;
            let Ok(mut entry) = zip.by_index(i) else {
                continue;
            };
            let Ok(name) = entry.name().map(|n| n.replace('\\', "/")) else {
                continue;
            };
            let name = name.strip_prefix("./").unwrap_or(&name);
            // the files may lie in one folder, as when a folder is what was compressed
            let inside = name.split_once('/').map_or("", |(_, rest)| rest);
            let name = if wanted.contains_key(name) {
                name
            } else {
                inside
            };
            let Some((named, tries)) = wanted.get_mut(name).filter(|_| entry.is_file()) else {
                continue;
            };
            if named.is_empty() || *tries == TRIES_MAX {
                continue;
            }
            *tries += 1;
            if let Some(d) = self.unpack_one(&mut entry, named, &mut budget)? {
                named.retain(|p| p.digest != d);
                got.insert(d);
            }
        }
        Ok(got)
    }

    /// The originals of these sources, each once.
    fn originals(&self, sources: &[&PartSources]) -> Vec<Url> {
        let mut seen = BTreeSet::new();
        let releases = sources.iter().filter_map(|s| s.github.as_ref());
        releases
            .filter_map(|g| self.release(g).ok())
            .flat_map(|a| a.originals().cloned().collect::<Vec<_>>())
            .filter(|u| seen.insert(u.clone()))
            .take(ORIGINALS_MAX)
            .collect()
    }

    /// Gets what it can of `parts`, which nothing else has, from the originals, and says which.
    fn take_from_originals(
        &self,
        parts: &[&Part],
        sources: &[&PartSources],
    ) -> Result<BTreeSet<Digest>, Miss> {
        let mut wanted: Wanted<'_> = HashMap::new();
        for p in parts {
            if let PartKind::Data { path, .. } = &p.kind {
                let at = manifest::fold(path.as_bytes());
                wanted.entry(at).or_default().0.push(p);
            }
        }
        let mut got = BTreeSet::new();
        let (mut left, mut budget) = (MOD_MAX, self.unpacked_max);
        for url in self.originals(sources) {
            if left == 0 || budget == 0 || wanted.values().all(|(p, _)| p.is_empty()) {
                break;
            }
            self.reported()?;
            let (mut size, before) = (0, got.len());
            match self.unpack_original(&url, left, &mut wanted, &mut budget, &mut got, &mut size) {
                Ok(()) | Err(Miss::Source(_)) => {}
                Err(stop) => return Err(stop),
            }
            left = left.saturating_sub(size);
            if got.len() == before {
                self.shared.lock().unwrap().progress.received -= size;
            }
        }
        Ok(got)
    }

    fn unpack_original(
        &self,
        url: &Url,
        left: u64,
        wanted: &mut Wanted<'_>,
        budget: &mut u64,
        got: &mut BTreeSet<Digest>,
        size: &mut u64,
    ) -> Result<(), Miss> {
        let mut file = self.store.scratch().map_err(Miss::Stop)?;
        let limit = left.min(originals::FILE_MAX);
        self.stream(url, &self.github.hosts, limit, &mut file, size)?;
        let mut bytes = Vec::new();
        file.reopen()
            .and_then(|mut f| f.read_to_end(&mut bytes).map_err(|e| e.to_string()))
            .map_err(Miss::Stop)?;
        let mut stopped = None;
        originals::read(&bytes, |found| {
            let one = self.reported().and_then(|()| {
                let Some((path, read)) = found else {
                    return Ok(());
                };
                let Some((parts, tries)) = wanted.get_mut(path) else {
                    return Ok(());
                };
                if parts.is_empty() || *tries == TRIES_MAX {
                    return Ok(());
                }
                *tries += 1;
                let Some(file) = read() else {
                    return Ok(());
                };
                if let Some(d) = self.unpack_one(&mut &file[..], parts, budget)? {
                    parts.retain(|p| p.digest != d);
                    got.insert(d);
                }
                Ok(())
            });
            stopped = one.err();
            stopped.is_none() && *budget > 0
        });
        stopped.map_or(Ok(()), Err)
    }

    /// Keeps a file of an archive when it is one of `parts`, and says which. What it reads comes
    /// off `budget`.
    fn unpack_one(
        &self,
        entry: &mut impl Read,
        parts: &[&Part],
        budget: &mut u64,
    ) -> Result<Option<Digest>, Miss> {
        // a synced and an unsynced part can have one name; which this is, only its digest says
        let mut file = self.store.scratch().map_err(Miss::Stop)?;
        let mut hash = Hasher::new();
        let mut buf = vec![0; 64 << 10];
        let mut size = 0;
        loop {
            let n = match entry.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => return Ok(None),
            };
            size += n as u64;
            let left = budget.checked_sub(n as u64);
            *budget = left.unwrap_or(0);
            if left.is_none() || size > PART_MAX {
                return Ok(None);
            }
            hash.update(&buf[..n]);
            file.write_all(&buf[..n])
                .map_err(|e| Miss::Stop(e.to_string()))?;
        }
        let d = hash.finish();
        if !parts.iter().any(|p| p.digest == d) {
            return Ok(None);
        }
        file.keep_as(d).map_err(Miss::Stop)?;
        let mut shared = self.shared.lock().unwrap();
        shared.kept += size;
        if shared.kept > MOD_MAX {
            return Err(mod_too_large());
        }
        Ok(Some(d))
    }

    /// Fetches every part, those already in the store too when `again`.
    fn parts(
        &self,
        m: &Manifest,
        sources: &[&PartSources],
        blossom: &[Url],
        again: bool,
    ) -> Result<(), Miss> {
        let mut seen = BTreeSet::new();
        let parts: Vec<&Part> = m.parts.iter().filter(|p| seen.insert(p.digest)).collect();
        self.shared.lock().unwrap().progress.files_total = parts.len() + 1;
        let lacking: Vec<&Part> = parts
            .iter()
            .filter(|p| again || !self.store.has(&p.digest))
            .copied()
            .collect();
        let mut tried = BTreeSet::new();
        // for a few files of a large mod, such as an update's, the archive is the longer way
        let unpacked = if lacking.len() > 1 && lacking.len() * 2 >= parts.len() {
            self.archived(&lacking, sources, &mut tried)?
        } else {
            BTreeSet::new()
        };
        let failure = Mutex::new(None);
        // parts no source has singly, and why, while there are archives to look in
        let unfound = Mutex::new(Vec::new());
        each_at_once(self.parts_at_once, &parts, |p| {
            let get = || {
                let here = unpacked.contains(&p.digest) || !again && self.store.has(&p.digest);
                if !here {
                    match self.part(p, sources, blossom) {
                        Err(Miss::Source(why))
                            if !self.archives(sources, &tried).is_empty()
                                || matches!(p.kind, PartKind::Data { .. })
                                    && !self.originals(sources).is_empty() =>
                        {
                            unfound.lock().unwrap().push((*p, why));
                            return Ok(());
                        }
                        done => done?,
                    }
                }
                self.advance(|now| now.files += 1)
            };
            let Err(e) = get() else {
                return true;
            };
            // only the first says what went wrong: the others stop because of it
            failure.lock().unwrap().get_or_insert(e);
            self.failed.store(true, Ordering::Relaxed);
            false
        });
        self.failed.store(false, Ordering::Relaxed);
        if let Some(e) = failure.into_inner().unwrap() {
            return Err(e);
        }
        let mut unfound = unfound.into_inner().unwrap();
        let mut opened = false;
        while let Some((_, why)) = unfound.first() {
            let left: Vec<&Part> = unfound.iter().map(|(p, _)| *p).collect();
            let mut got = self.archived(&left, sources, &mut tried)?;
            if got.is_empty() && !std::mem::replace(&mut opened, true) {
                got = self.take_from_originals(&left, sources)?;
            }
            if got.is_empty() {
                return Err(Miss::Stop(why.clone()));
            }
            unfound.retain(|(p, _)| !got.contains(&p.digest));
            self.advance(|now| now.files += got.len())?;
        }
        Ok(())
    }

    /// Fetches what the store doesn't have of a mod. The manifest is kept last, so a mod whose
    /// manifest is there is whole.
    pub fn fetch(&self, want: &ModFetch) -> Result<InstalledMod, String> {
        let d = &want.digest;
        let run = |f: &Self| {
            let bytes = match f.store.small_file(d) {
                Some(b) => b,
                None => {
                    let mut urls: Vec<Url> = Vec::new();
                    let events = want.versions.iter().flat_map(|v| v.urls.iter().cloned());
                    let blossom = want.blossom.iter().filter_map(|s| blossom_url(s, d));
                    for u in events.chain(blossom) {
                        if !urls.contains(&u) {
                            urls.push(u);
                        }
                    }
                    f.manifest(d, &urls)?
                }
            };
            let m = checked(&bytes)?;
            let sources: Vec<&PartSources> = want
                .versions
                .iter()
                .filter(|v| v.name == m.name && v.version == m.version)
                .map(|v| &v.sources)
                .collect();
            f.parts(&m, &sources, &want.blossom, false)?;
            f.store.put(&bytes).map_err(Miss::Stop)?;
            Ok(m)
        };
        match run(self) {
            Ok(m) => Ok(InstalledMod {
                digest: *d,
                manifest: Arc::new(m),
            }),
            Err(e) => Err(Miss::to_string(&e)),
        }
    }

    /// The README that a manifest names, as text that can be published.
    fn readme(
        &self,
        m: &Manifest,
        manifest: &Url,
        base: Option<&Url>,
    ) -> Result<Option<Arc<str>>, Miss> {
        let Some(path) = &m.readme else {
            return Ok(None);
        };
        let bad = |why: String| Miss::Stop(format!("its README {path} can't be published: {why}."));
        if is_in_release(manifest) && !is_release_name(path) {
            return Err(bad(
                "GitHub changes such a file name in a release. Use only A-Z, a-z, 0-9, - _ and . \
                 inside the name, such as README.md"
                    .into(),
            ));
        }
        let url = readme_url(manifest, base, path)
            .ok_or_else(|| bad("its address is too long".into()))?;
        let mut bytes = Vec::new();
        let hosts = hosts_for(&url);
        match self.get_as(|_| false, &url, &hosts, README_READ_MAX, &mut bytes) {
            Err(Miss::Source(e)) => {
                return Err(bad(format!(
                    "{url} gives no such file ({e}). Put it there, or take the key readme out of mod.json"
                )));
            }
            got => got?,
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| bad("it isn't UTF-8 text. Save it as UTF-8".into()))?;
        let text = text.trim_start_matches('\u{FEFF}');
        match readme_problem(text) {
            Some(why) => Err(bad(why)),
            None => Ok(Some(text.into())),
        }
    }

    /// Does all a player's lobby would to get the mod, without Blossom, and makes what to publish.
    pub fn check(&self, r: &PublishRequest) -> Result<ModDraft, String> {
        let mut bytes = Vec::new();
        let run = |f: &Self, bytes: &mut Vec<u8>| {
            let digest = f.get(&r.url, &hosts_for(&r.url), MANIFEST_MAX, bytes)?;
            let m = checked(bytes)?;
            let readme = f.readme(&m, &r.url, r.sources.base.as_ref())?;
            f.parts(&m, &[&r.sources], &[], true)?;
            f.store.put(bytes).map_err(Miss::Stop)?;
            Ok((digest, m, readme))
        };
        let (digest, m, readme) = run(self, &mut bytes).map_err(|e: Miss| e.to_string())?;
        Ok(ModDraft {
            mod_id: r.mod_id.clone(),
            digest,
            size: bytes.len() as u64,
            name: m.name,
            version: m.version,
            url: r.url.clone(),
            sources: r.sources.clone(),
            description: if r.description.is_empty() {
                m.description
            } else {
                r.description.clone()
            },
            readme,
            topics: r.topics.clone(),
        })
    }
}

fn mod_too_large() -> Miss {
    Miss::Stop(format!("the mod is larger than {} MB", MOD_MAX >> 20))
}

/// Reads `body` on a thread of its own, so that waiting for it can be given up: a read can't.
/// The thread of a body given up ends with its next chunk or the agent's timeout.
fn read_apart(mut body: impl Read + Send + 'static) -> Receiver<io::Result<Vec<u8>>> {
    let (tx, rx) = sync_channel(4);
    std::thread::spawn(move || {
        let mut buf = vec![0; 64 << 10];
        loop {
            let chunk = match body.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => Ok(buf[..n].to_vec()),
                Err(e) => Err(e),
            };
            let last = chunk.is_err();
            if tx.send(chunk).is_err() || last {
                return;
            }
        }
    });
    rx
}

fn checked(bytes: &[u8]) -> Result<Manifest, Miss> {
    manifest::read_checked(bytes)
        .map_err(|e| Miss::Stop(format!("btm would refuse its manifest: {e}")))
}

fn reasons(why: &[String]) -> String {
    if why.is_empty() {
        return String::new();
    }
    let mut shown = why[..why.len().min(3)].join("; ");
    if why.len() > 3 {
        shown.push_str(&format!("; and {} more", why.len() - 3));
    }
    format!(" ({shown})")
}

/// A mod to check and then publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishRequest {
    pub url: Url,
    pub mod_id: String,
    pub description: String,
    pub topics: Vec<Topic>,
    pub sources: PartSources,
}

fn is_commit(reference: &str) -> bool {
    reference.len() == 40 && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Refuses a GitHub file URL that names a branch or a tag: the files under it change with the
/// next push, and the published digests stay.
pub fn check_pinned(url: &Url) -> Result<(), String> {
    let path: Vec<&str> = url.path_segments().into_iter().flatten().collect();
    let reference = match (url.host_str(), &path[..]) {
        (Some("raw.githubusercontent.com"), [_, _, r, ..]) => r,
        (Some("github.com" | "www.github.com"), [_, _, "raw", r, ..]) => r,
        _ => return Ok(()),
    };
    if is_commit(reference) {
        return Ok(());
    }
    Err(format!(
        "{url} must name a commit by its 40 digits: a branch or tag can change after you publish."
    ))
}

#[cfg(test)]
mod tests;
