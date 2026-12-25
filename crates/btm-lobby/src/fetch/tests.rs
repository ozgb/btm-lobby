use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::{Barrier, Mutex};

use lobby_core::Identity;
use lobby_core::mods::{base_url, source_url};

use super::*;
use crate::store::sha256;

/// A status, and the body or where a redirect goes, by path.
type Files = HashMap<String, (u16, Vec<u8>)>;

/// Answers GETs of the paths it was given, on 127.0.0.1, and remembers what was asked.
struct Server {
    addr: String,
    files: Arc<Mutex<Files>>,
    asked: Arc<Mutex<Vec<String>>>,
    /// Lets requests under `/pair/` through two at a time.
    pair: Arc<Barrier>,
}

impl Server {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Self {
            addr: listener.local_addr().unwrap().to_string(),
            files: Arc::default(),
            asked: Arc::default(),
            pair: Arc::new(Barrier::new(2)),
        };
        let (files, asked, pair) = (s.files.clone(), s.asked.clone(), s.pair.clone());
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let (files, asked, pair) = (files.clone(), asked.clone(), pair.clone());
                std::thread::spawn(move || answer(conn, &files, &asked, &pair));
            }
        });
        s
    }

    fn put(&self, path: &str, body: impl Into<Vec<u8>>) -> &Self {
        self.files
            .lock()
            .unwrap()
            .insert(path.into(), (200, body.into()));
        self
    }

    fn redirect(&self, path: &str, to: String) {
        self.files
            .lock()
            .unwrap()
            .insert(path.into(), (302, to.into()));
    }

    fn url(&self, path: &str) -> Url {
        source_url(&format!("http://{}{path}", self.addr)).unwrap()
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

fn answer(mut conn: TcpStream, files: &Mutex<Files>, asked: &Mutex<Vec<String>>, pair: &Barrier) {
    let mut lines = BufReader::new(conn.try_clone().unwrap()).lines();
    let Some(Ok(first)) = lines.next() else {
        return;
    };
    while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
    if first.contains("/stall") {
        let _ = write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n");
        std::thread::sleep(Duration::from_secs(20));
        return;
    }
    let path = first.split(' ').nth(1).unwrap_or_default().to_string();
    if path.starts_with("/pair/") {
        pair.wait();
    }
    let found = files.lock().unwrap().get(&path).cloned();
    asked.lock().unwrap().push(path);
    let (status, header, body) = match found {
        Some((200, body)) => ("200 OK", String::new(), body),
        Some((_, to)) => {
            let to = String::from_utf8(to).unwrap();
            ("302 Found", format!("Location: {to}\r\n"), Vec::new())
        }
        None => ("404 Not Found", String::new(), Vec::new()),
    };
    let _ = write!(
        conn,
        "HTTP/1.1 {status}\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = conn.write_all(&body);
}

const SCRIPT: &str = "return 1";
const DATA: &str = "[UNITINFO]";

/// A mod with a script and a data file.
fn manifest() -> String {
    format!(
        r#"{{"format": 1, "name": "Keys", "version": "0.2", "parts": [
            {{"kind": "lua", "digest": "{}", "name": "main.lua"}},
            {{"kind": "data", "digest": "{}", "path": "units/A+B#1.fbi"}}]}}"#,
        sha256(SCRIPT.as_bytes()),
        sha256(DATA.as_bytes())
    )
}

fn version(url: Url, sources: PartSources) -> ModVersion {
    let identity = Identity::generate();
    let keys = identity.keys();
    let draft = ModDraft {
        mod_id: "keys".into(),
        digest: sha256(manifest().as_bytes()),
        size: 1,
        name: "Keys".into(),
        version: "0.2".into(),
        url,
        sources,
        description: String::new(),
        readme: None,
        topics: Vec::new(),
    };
    let (v, _) = draft.to_events(keys, 100.into(), 100.into()).unwrap();
    ModVersion::from_event(&v).unwrap()
}

fn want(versions: Vec<ModVersion>, blossom: &[Url]) -> ModFetch {
    let digest = sha256(manifest().as_bytes());
    ModFetch::new(
        digest,
        versions,
        None,
        |_| false,
        &HashMap::new(),
        blossom,
        true,
    )
}

struct Case {
    dir: tempfile::TempDir,
    server: Server,
}

impl Case {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            server: Server::new(),
        }
    }

    fn store(&self) -> Store {
        Store::at(self.dir.path())
    }

    fn run<T>(&self, f: impl FnOnce(&mut Fetcher<'_>) -> T) -> T {
        let store = self.store();
        let mut report = |_| true;
        let mut fetcher = Fetcher::new(&store, true, &mut report);
        // so that a test can tell what is asked for in which order
        fetcher.parts_at_once = 1;
        fetcher.github = Github {
            api: format!("http://{}", self.server.addr),
            raw: format!("http://{}/raw", self.server.addr),
            hosts: vec![self.server.addr.clone()],
        };
        f(&mut fetcher)
    }

    fn fetch(&self, want: &ModFetch) -> Result<InstalledMod, String> {
        self.run(|f| f.fetch(want))
    }

    fn base(&self) -> PartSources {
        PartSources {
            base: base_url(self.server.url("/m/").as_str()),
            ..PartSources::default()
        }
    }
}

#[test]
fn a_mod_comes_from_its_base_and_only_what_is_missing() {
    let c = Case::new();
    c.server
        .put("/m/mod.json", manifest())
        .put("/m/main.lua", SCRIPT)
        .put("/m/units/A%2BB%231.fbi", DATA);
    let want = want(vec![version(c.server.url("/m/mod.json"), c.base())], &[]);
    c.store().put(SCRIPT.as_bytes()).unwrap();
    let got = c.fetch(&want).unwrap();
    assert_eq!(got.manifest.name, "Keys");
    assert_eq!(c.server.asked(), ["/m/mod.json", "/m/units/A%2BB%231.fbi"]);
    assert_eq!(c.store().scan(), [got]);
    c.fetch(&want).unwrap();
    assert!(c.server.asked().is_empty(), "nothing is fetched twice");
}

#[test]
fn a_wrong_file_counts_as_not_found_and_the_next_source_is_tried() {
    let c = Case::new();
    let script = sha256(SCRIPT.as_bytes());
    c.server
        .put("/bad.json", "{}")
        .put(&format!("/b/{}", sha256(manifest().as_bytes())), manifest())
        .put("/part", "something else")
        .put("/m/main.lua", SCRIPT)
        .put(&format!("/b/{}", sha256(DATA.as_bytes())), DATA);
    let sources = PartSources {
        parts: vec![(script, c.server.url("/part"))],
        ..c.base()
    };
    let blossom = [c.server.url("/b/")];
    let want = want(vec![version(c.server.url("/bad.json"), sources)], &blossom);
    c.fetch(&want).unwrap();
    let asked = c.server.asked();
    assert_eq!(asked[0], "/bad.json");
    assert_eq!(asked[2..4], ["/part", "/m/main.lua"]);
}

#[test]
fn a_part_nobody_has_fails_and_leaves_the_mod_out() {
    let c = Case::new();
    c.server
        .put("/m/mod.json", manifest())
        .put("/m/main.lua", SCRIPT);
    let want = want(vec![version(c.server.url("/m/mod.json"), c.base())], &[]);
    let e = c.fetch(&want).unwrap_err();
    assert!(e.contains(&sha256(DATA.as_bytes()).short()), "{e}");
    assert!(e.contains("HTTP 404"), "{e}");
    let s = c.store();
    assert!(s.scan().is_empty() && !s.has(&want.digest));
    assert!(s.has(&sha256(SCRIPT.as_bytes())), "what came is kept");
}

#[test]
fn a_redirect_goes_only_to_a_host_of_that_source() {
    let c = Case::new();
    let other = Server::new();
    other.put("/mod.json", manifest());
    c.server
        .redirect("/away.json", other.url("/mod.json").to_string());
    let e = c
        .fetch(&want(
            vec![version(c.server.url("/away.json"), c.base())],
            &[],
        ))
        .unwrap_err();
    assert!(e.contains("wasn't in the prompt"), "{e}");
    assert!(other.asked().is_empty());

    c.server.redirect("/here.json", "/m/mod.json".into());
    c.server
        .put("/m/mod.json", manifest())
        .put("/m/main.lua", SCRIPT)
        .put("/m/units/A%2BB%231.fbi", DATA);
    c.fetch(&want(
        vec![version(c.server.url("/here.json"), c.base())],
        &[],
    ))
    .unwrap();
    c.server.redirect("/loop", "/loop".into());
    let store = c.store();
    let mut report = |_| true;
    let f = Fetcher::new(&store, true, &mut report);
    let url = c.server.url("/loop");
    let e = f.get(&url, &[host_of(&url)], 10, &mut Vec::new());
    assert!(matches!(e, Err(Miss::Source(w)) if w.contains("too many redirects")));
}

#[test]
fn release_assets_are_found_by_digest_and_listed_once() {
    let c = Case::new();
    let asset = |name: &str, text: &str| {
        format!(
            r#"{{"name": "{name}", "browser_download_url": "{}", "digest": "sha256:{}"}}"#,
            c.server.url(&format!("/dl/{name}")),
            sha256(text.as_bytes())
        )
    };
    let list = format!(
        r#"{{"assets": [{}, {}, {{"browser_download_url": "x", "digest": null}}]}}"#,
        asset("a", SCRIPT),
        asset("b", DATA)
    );
    c.server
        .put("/mod.json", manifest())
        .put("/repos/me/mods/releases/tags/v1%2B2", list)
        .put("/dl/a", SCRIPT)
        .put("/dl/b", DATA);
    let sources = PartSources {
        github: GithubRelease::new("me/mods", "v1+2"),
        ..PartSources::default()
    };
    c.fetch(&want(
        vec![version(c.server.url("/mod.json"), sources)],
        &[],
    ))
    .unwrap();
    assert_eq!(
        c.server.asked(),
        [
            "/mod.json",
            "/repos/me/mods/releases/tags/v1%2B2",
            "/dl/a",
            "/dl/b"
        ]
    );
}

#[test]
fn an_event_that_lies_about_the_name_gives_no_parts() {
    let c = Case::new();
    c.server
        .put("/m/mod.json", manifest())
        .put("/m/main.lua", SCRIPT)
        .put("/m/units/A%2BB%231.fbi", DATA);
    let mut v = version(c.server.url("/m/mod.json"), c.base());
    v.name = "Better keys".into();
    assert!(c.fetch(&want(vec![v], &[])).is_err());
    assert_eq!(c.server.asked(), ["/m/mod.json"]);
}

#[test]
fn a_manifest_btm_refuses_is_not_installed() {
    let c = Case::new();
    let bad = r#"{"format": 1, "name": "Keys", "version": "0.2", "parts": [], "store": -1}"#;
    c.server.put("/mod.json", bad);
    let mut v = version(c.server.url("/mod.json"), c.base());
    v.digest = sha256(bad.as_bytes());
    let want = ModFetch::new(
        v.digest,
        vec![v],
        None,
        |_| false,
        &HashMap::new(),
        &[],
        true,
    );
    let e = c.fetch(&want).unwrap_err();
    assert!(e.contains("key store is not an integer"), "{e}");
}

#[test]
fn a_file_over_its_limit_or_a_cancelled_fetch_stops() {
    let c = Case::new();
    c.server.put("/big", "x".repeat(2000));
    let url = c.server.url("/big");
    let e = c.run(|f| f.get(&url, &[host_of(&url)], 1999, &mut Vec::new()));
    assert!(matches!(e, Err(Miss::Source(w)) if w.contains("larger than")));
    let store = c.store();
    let mut report = |_| false;
    let f = Fetcher::new(&store, true, &mut report);
    c.server.asked();
    let v = version(url, c.base());
    assert_eq!(f.fetch(&want(vec![v], &[])).unwrap_err(), "cancelled");
    assert!(c.server.asked().is_empty());
}

#[test]
fn plain_http_is_only_for_loopback() {
    let c = Case::new();
    let v = version(c.server.url("/mod.json"), c.base());
    let servers = [c.server.url("/b")];
    let w = ModFetch::new(
        v.digest,
        vec![v],
        None,
        |_| false,
        &HashMap::new(),
        &servers,
        false,
    );
    assert!(w.sources().is_empty(), "{:?}", w.sources());
    let store = c.store();
    let mut report = |_| true;
    let f = Fetcher::new(&store, false, &mut report);
    let url = c.server.url("/x");
    assert!(f.get(&url, &[host_of(&url)], 9, &mut Vec::new()).is_err());
    assert!(c.server.asked().is_empty());
}

#[test]
fn the_prompt_lists_every_source_followed_keys_first() {
    let u = |s: &str| source_url(s).unwrap();
    let theirs = version(u("https://a.example/mod.json"), PartSources::default());
    let mut mine = version(
        u("https://b.example:8443/mod.json"),
        PartSources {
            base: base_url("https://b.example:8443/"),
            github: GithubRelease::new("me/mods", "v1"),
            parts: vec![(sha256(b"x"), u("https://c.example/x"))],
        },
    );
    mine.created_at += 50;
    let me = mine.author;
    let servers = [(me, vec![u("https://blossom.example")])].into();
    let w = ModFetch::new(
        mine.digest,
        vec![theirs, mine],
        None,
        |pk| *pk == me,
        &servers,
        &[u("https://blossom.example"), u("https://own.example")],
        false,
    );
    assert_eq!(w.versions[0].author, me);
    let hosts: Vec<String> = w.sources().into_iter().map(|s| s.host).collect();
    assert_eq!(
        hosts,
        [
            "b.example:8443",
            "a.example",
            "c.example",
            "api.github.com",
            "b.example:8443",
            "blossom.example",
            "own.example"
        ]
    );
}

#[test]
fn a_part_name_cannot_leave_the_base() {
    let base = base_url("https://e.example/m/").unwrap();
    let part = |name: &str| Part {
        kind: PartKind::Lua {
            name: name.into(),
            synced: true,
        },
        digest: sha256(b""),
        when: None,
    };
    assert_eq!(base_file(&base, &part("..")), None);
    assert_eq!(base_file(&base, &part(".")), None);
    let ok = base_file(&base, &part("..lua")).unwrap();
    assert_eq!(ok.as_str(), "https://e.example/m/..lua");
}

#[test]
fn publishing_checks_every_part_from_the_sources_alone() {
    let c = Case::new();
    let request = PublishRequest {
        url: c.server.url("/m/mod.json"),
        mod_id: "keys".into(),
        description: "d".into(),
        sources: c.base(),
        topics: Vec::new(),
    };
    c.server
        .put("/m/mod.json", manifest())
        .put("/m/main.lua", SCRIPT);
    c.store().put(DATA.as_bytes()).unwrap();
    assert!(
        c.run(|f| f.check(&request)).is_err(),
        "a part only the author has"
    );
    c.server.put("/m/units/A%2BB%231.fbi", DATA);
    let draft = c.run(|f| f.check(&request)).unwrap();
    assert_eq!(draft.digest, sha256(manifest().as_bytes()));
    assert_eq!(
        (draft.name.as_str(), draft.version.as_str()),
        ("Keys", "0.2")
    );
    assert_eq!(draft.size, manifest().len() as u64);
}

#[test]
fn github_file_urls_must_name_a_commit() {
    let commit = "0123456789abcdef0123456789abcdef01234567";
    for ok in [
        format!("https://raw.githubusercontent.com/o/r/{commit}/m/mod.json"),
        format!("https://github.com/o/r/raw/{commit}/mod.json"),
        "https://github.com/o/r/releases/download/v1/mod.json".into(),
        "https://example.com/o/r/main/mod.json".into(),
    ] {
        assert_eq!(check_pinned(&source_url(&ok).unwrap()), Ok(()), "{ok}");
    }
    for bad in [
        "https://raw.githubusercontent.com/o/r/main/mod.json",
        "https://raw.githubusercontent.com/o/r/refs/heads/main/mod.json",
        "https://github.com/o/r/raw/v1.0/mod.json",
        "https://github.com/o/r/raw/0123456/mod.json",
    ] {
        assert!(check_pinned(&source_url(bad).unwrap()).is_err(), "{bad}");
    }
}

#[test]
fn a_mods_repository_is_read_from_where_it_is_published() {
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let raw = format!("https://raw.githubusercontent.com/o/r.x/{commit}/m/mod.json");
    let folder = format!("https://raw.githubusercontent.com/o/files/{commit}/");
    let elsewhere = "https://a.example/o/r/releases/mod.json";
    let release = GithubRelease::new("me/parts", "v1");
    let repo = |url: &str, github: &Option<GithubRelease>, base: Option<&str>| {
        let draft = ModDraft {
            mod_id: "keys".into(),
            digest: Digest([1; 32]),
            size: 1,
            name: "Keys".into(),
            version: "1".into(),
            url: source_url(url).unwrap(),
            sources: PartSources {
                base: base.and_then(base_url),
                github: github.clone(),
                parts: Vec::new(),
            },
            description: String::new(),
            readme: None,
            topics: Vec::new(),
        };
        let keys = Identity::generate();
        let events = draft.to_events(keys.keys(), 1.into(), 1.into()).unwrap();
        github_repo(&ModVersion::from_event(&events.0).unwrap())
    };
    let is = |s: &str| Some(s.to_string());
    assert_eq!(repo(&raw, &release, Some(&folder)), is("o/r.x"));
    for url in [
        format!("https://github.com/o/r/raw/{commit}/mod.json"),
        "https://github.com/o/r/releases/download/v1/mod.json".into(),
    ] {
        assert_eq!(repo(&url, &None, None), is("o/r"), "{url}");
    }
    assert_eq!(repo(elsewhere, &release, Some(&folder)), is("me/parts"));
    assert_eq!(repo(elsewhere, &None, Some(&folder)), is("o/files"));
    for url in [
        elsewhere,
        "https://github.com/user-attachments/files/123/mod.json",
        "https://github.com/o",
        "https://raw.githubusercontent.com/o%2F..%2Fp/r/main/mod.json",
        "https://github.com.evil.example/o/r/raw/main/mod.json",
    ] {
        assert_eq!(repo(url, &None, None), None, "{url}");
    }
}

#[test]
fn a_source_that_stalls_is_passed_over() {
    let c = Case::new();
    c.server.put("/mod.json", manifest());
    let urls = [c.server.url("/stall"), c.server.url("/mod.json")];
    let d = sha256(manifest().as_bytes());
    let started = Instant::now();
    let got = c.run(|f| {
        f.slow_after = Duration::from_millis(100);
        f.manifest(&d, &urls)
    });
    assert!(got.is_ok());
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_stalled_fetch_can_be_cancelled() {
    let c = Case::new();
    let url = c.server.url("/stall");
    let store = c.store();
    let mut calls = 0;
    let mut report = |_| {
        calls += 1;
        calls < 2
    };
    let f = Fetcher::new(&store, true, &mut report);
    let e = f.get(&url, &hosts_for(&url), 10, &mut Vec::new());
    assert!(matches!(e, Err(Miss::Stop(w)) if w == "cancelled"));
}

#[test]
fn junk_does_not_count_towards_the_mods_size() {
    let c = Case::new();
    c.server
        .put("/junk/main.lua", "x".repeat(5000))
        .put("/m/mod.json", manifest())
        .put("/m/main.lua", SCRIPT)
        .put("/m/units/A%2BB%231.fbi", DATA);
    let junk = PartSources {
        base: base_url(c.server.url("/junk/").as_str()),
        ..PartSources::default()
    };
    let versions = vec![
        version(c.server.url("/m/mod.json"), junk),
        version(c.server.url("/m/mod.json"), c.base()),
    ];
    let first = versions[0].author;
    let d = versions[0].digest;
    let want = ModFetch::new(
        d,
        versions,
        Some(first),
        |_| false,
        &HashMap::new(),
        &[],
        true,
    );
    let received = c.run(|f| {
        f.fetch(&want).unwrap();
        f.shared.lock().unwrap().progress.received
    });
    assert_eq!(
        received as usize,
        manifest().len() + SCRIPT.len() + DATA.len()
    );
}

#[test]
fn the_picked_author_is_never_crowded_out() {
    let url = source_url("https://a.example/mod.json").unwrap();
    let mut versions: Vec<ModVersion> = (0..20)
        .map(|_| version(url.clone(), PartSources::default()))
        .collect();
    for v in &mut versions[1..] {
        v.created_at = 1;
    }
    let (picked, followed) = (versions[0].author, versions[1].author);
    let w = ModFetch::new(
        versions[0].digest,
        versions,
        Some(picked),
        |pk| *pk == followed,
        &HashMap::new(),
        &[],
        false,
    );
    assert_eq!(w.versions.len(), PUBLISHERS_MAX);
    assert_eq!(w.versions[0].author, picked);
    assert_eq!(w.versions[1].author, followed);
}

#[test]
fn github_urls_may_go_to_the_hosts_the_prompt_names() {
    let url = source_url("https://github.com/me/mods/releases/download/v1/mod.json").unwrap();
    let hosts = hosts_for(&url);
    let line = url_line(&url, "");
    for h in [
        RAW_HOST,
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
    ] {
        assert!(
            hosts.iter().any(|x| x == h) && line.detail.contains(h),
            "{h}"
        );
    }
    let other = source_url("https://a.example/mod.json").unwrap();
    assert_eq!(hosts_for(&other), ["a.example"]);
}

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn asset(url: &Url, body: &str) -> String {
    format!(
        r#"{{"browser_download_url": "{url}", "digest": "sha256:{}"}}"#,
        sha256(body.as_bytes())
    )
}

fn linked(c: &Case, link: &str) -> Result<LinkedMod, String> {
    let link = GithubLink::parse(link).unwrap();
    c.run(|f| f.read_link(&link))
}

#[test]
fn links_are_read_as_github_shows_them() {
    let file = |parts: &[&str]| {
        Some(GithubLink::File {
            repo: "o/r".into(),
            ref_and_path: parts.iter().map(|p| p.to_string()).collect(),
        })
    };
    let release = |tag: &str, file: Option<&str>| {
        Some(GithubLink::Release {
            release: GithubRelease::new("o/r", tag).unwrap(),
            file: file.map(str::to_string),
        })
    };
    for (link, want) in [
        (
            " https://github.com/o/r/blob/main/m/mod.json?plain=1#L3 ",
            file(&["main", "m", "mod.json"]),
        ),
        ("github.com/o/r/raw/v1/mod.json", file(&["v1", "mod.json"])),
        (
            "https://raw.githubusercontent.com/o/r/refs/heads/main/a%20b/mod.json",
            file(&["refs", "heads", "main", "a%20b", "mod.json"]),
        ),
        (
            "https://github.com/o/r/releases/download/m%2Fv1%2B2/mod.json",
            release("m/v1+2", Some("mod.json")),
        ),
        (
            "https://github.com/o/r/releases/tag/m/v1",
            release("m/v1", None),
        ),
        ("https://github.com/o/r", None),
        ("https://github.com/o/r/blob/main", None),
        ("https://github.com/o/r/releases/tag/", None),
        ("https://example.com/o/r/blob/main/mod.json", None),
        ("mod.json", None),
        ("", None),
    ] {
        assert_eq!(GithubLink::parse(link), want, "{link}");
    }
}

#[test]
fn a_link_to_a_branch_is_pinned_to_its_commit() {
    let c = Case::new();
    let raw = format!("/raw/o/r/{COMMIT}/m/mod.json");
    c.server
        .put(
            "/repos/o/r/commits?per_page=1&sha=feature/keys",
            format!(r#"[{{"sha": "{COMMIT}"}}]"#),
        )
        .put(&raw, manifest())
        .put("/repos/o/r/releases?per_page=30", "[]");
    let got = linked(&c, "https://github.com/o/r/blob/feature/keys/m/mod.json").unwrap();
    assert_eq!((got.name.as_str(), got.version.as_str()), ("Keys", "0.2"));
    assert_eq!(got.url, c.server.url(&raw));
    let base = c.server.url(&format!("/raw/o/r/{COMMIT}/m/"));
    assert_eq!(got.sources.base, Some(base));
    assert_eq!(got.sources.github, None);
    assert_eq!(got.description, "");
    let asked = c.server.asked();
    assert_eq!(asked[0], "/repos/o/r/commits?per_page=1&sha=feature");

    let pinned = format!("https://github.com/o/r/blob/{COMMIT}/m/mod.json");
    assert_eq!(linked(&c, &pinned).unwrap(), got);
    assert_eq!(c.server.asked()[0], raw, "a commit needs no asking");

    let e = linked(&c, "https://github.com/o/r/blob/gone/mod.json").unwrap_err();
    assert!(e.contains("is the repository public?"), "{e}");
}

#[test]
fn a_tag_named_like_the_start_of_a_branch_does_not_hide_it() {
    let c = Case::new();
    let tag = "f".repeat(40);
    c.server
        .put(
            "/repos/o/r/commits?per_page=1&sha=v2",
            format!(r#"[{{"sha": "{tag}"}}]"#),
        )
        .put(
            "/repos/o/r/commits?per_page=1&sha=v2/dev",
            format!(r#"[{{"sha": "{COMMIT}"}}]"#),
        )
        .put(&format!("/raw/o/r/{COMMIT}/mod.json"), manifest());
    let got = linked(&c, "https://github.com/o/r/blob/v2/dev/mod.json").unwrap();
    assert_eq!(
        got.url,
        c.server.url(&format!("/raw/o/r/{COMMIT}/mod.json"))
    );
    assert!(got.unsearched.unwrap().contains("404"), "no releases");
}

#[test]
fn a_manifest_in_a_repository_finds_the_release_with_its_parts() {
    let c = Case::new();
    let url = c.server.url("/x");
    let release = |tag: &str, assets: &[String]| {
        format!(
            r#"{{"tag_name": "{tag}", "assets": [{}]}}"#,
            assets.join(",")
        )
    };
    let both = [asset(&url, SCRIPT), asset(&url, DATA)];
    c.server
        .put(&format!("/raw/o/r/{COMMIT}/mod.json"), manifest())
        .put(
            "/repos/o/r/releases?per_page=30",
            format!(
                "[{},{},{},{}]",
                release("v4", &[asset(&url, "other")]),
                release("v3", &both[..1]),
                release("v2", &both),
                release("v1", &both)
            ),
        );
    let got = linked(&c, &format!("github.com/o/r/blob/{COMMIT}/mod.json")).unwrap();
    assert_eq!(got.sources.github, GithubRelease::new("o/r", "v2"));
    assert!(got.sources.base.is_some());
}

#[test]
fn a_release_is_searched_for_the_parts_by_digest() {
    let c = Case::new();
    let (m, a, b) = (
        c.server.url("/dl/mod.json"),
        c.server.url("/dl/renamed.lua"),
        c.server.url("/dl/unit.fbi"),
    );
    let put = |assets: &[String]| {
        c.server.put(
            "/repos/o/r/releases/tags/v1",
            format!(r#"{{"assets": [{}]}}"#, assets.join(",")),
        );
    };
    c.server
        .put("/dl/mod.json", manifest())
        .put("/dl/renamed.lua", SCRIPT)
        .put("/dl/unit.fbi", DATA);
    let link = "https://github.com/o/r/releases/download/v1/mod.json";

    put(&[asset(&m, &manifest()), asset(&a, SCRIPT)]);
    assert_eq!(linked(&c, link).unwrap().missing, ["units/A+B#1.fbi"]);

    put(&[
        asset(&m, &manifest()),
        asset(&a, SCRIPT),
        asset(&b, DATA),
        asset(&c.server.url("/dl/other.json"), "{}"),
    ]);
    let got = linked(&c, link).unwrap();
    assert_eq!(got.url, m);
    assert!(got.missing.is_empty());
    assert_eq!(got.sources.base, None);
    let page = "https://github.com/o/r/releases/tag/v1";
    assert_eq!(linked(&c, page).unwrap(), got);

    let request = PublishRequest {
        url: got.url,
        mod_id: "keys".into(),
        description: String::new(),
        sources: got.sources,
        topics: Vec::new(),
    };
    assert!(c.run(|f| f.check(&request)).is_ok());

    put(&[
        asset(&m, &manifest()),
        asset(&c.server.url("/dl/copy.json"), &manifest()),
        format!(r#"{{"browser_download_url": "{a}", "digest": null}}"#),
    ]);
    let got = linked(&c, link).unwrap();
    assert_eq!(got.url, m, "a copy doesn't hide it");
    assert_eq!(got.missing.len(), 2);

    put(&[asset(&a, SCRIPT)]);
    let e = linked(&c, link).unwrap_err();
    assert!(e.contains("has no file mod.json"), "{e}");
}

#[test]
fn a_manifests_description_is_published_unless_another_is_given() {
    let c = Case::new();
    let json = r#"{"format": 1, "name": "Keys", "version": "1", "description": "Better keys", "parts": []}"#;
    c.server
        .put(&format!("/raw/o/r/{COMMIT}/mod.json"), json)
        .put("/repos/o/r/releases?per_page=30", "[]");
    let got = linked(&c, &format!("github.com/o/r/blob/{COMMIT}/mod.json")).unwrap();
    assert_eq!(got.description, "Better keys");
    let mut request = PublishRequest {
        url: got.url,
        mod_id: "keys".into(),
        description: String::new(),
        sources: got.sources,
        topics: Vec::new(),
    };
    let draft = c.run(|f| f.check(&request)).unwrap();
    assert_eq!(draft.description, "Better keys");
    request.description = "Mine".into();
    let draft = c.run(|f| f.check(&request)).unwrap();
    assert_eq!(draft.description, "Mine");

    for bad in [String::new(), "a\\nb".into(), "x".repeat(501)] {
        let json = json.replace("Better keys", &bad);
        assert!(manifest::read_checked(json.as_bytes()).is_err(), "{bad}");
    }
}

/// The manifest, with a README at `path`.
fn with_readme(path: &str) -> String {
    manifest().replacen('{', &format!(r#"{{"readme": "{path}","#), 1)
}

#[test]
fn a_readme_comes_from_the_commit_of_the_manifest() {
    let c = Case::new();
    let folder = format!("/raw/o/r/{COMMIT}/m");
    c.server
        .put(
            "/repos/o/r/commits?per_page=1&sha=main",
            format!(r#"[{{"sha": "{COMMIT}"}}]"#),
        )
        .put(
            &format!("{folder}/mod.json"),
            with_readme("docs/READ ME.md"),
        )
        .put(&format!("{folder}/docs/READ%20ME.md"), "\u{FEFF}# Keys\n")
        .put(&format!("{folder}/main.lua"), SCRIPT)
        .put(&format!("{folder}/units/A%2BB%231.fbi"), DATA)
        .put("/repos/o/r/releases?per_page=30", "[]");
    let got = linked(&c, "https://github.com/o/r/blob/main/m/mod.json").unwrap();
    assert_eq!(got.readme.as_deref(), Some("# Keys\n"));
    let request = PublishRequest {
        url: got.url,
        mod_id: "keys".into(),
        description: String::new(),
        sources: got.sources,
        topics: Vec::new(),
    };
    let draft = c.run(|f| f.check(&request)).unwrap();
    assert_eq!(draft.readme, got.readme);
    let readme = sha256("\u{FEFF}# Keys\n".as_bytes());
    assert!(!c.store().has(&readme), "the store holds only parts");
}

#[test]
fn a_readme_of_a_release_is_its_file_of_that_name() {
    let c = Case::new();
    let files = [
        ("mod.json", with_readme("README.md")),
        ("main.lua", SCRIPT.into()),
        ("unit.fbi", DATA.into()),
    ];
    let mut assets = Vec::new();
    for (name, body) in &files {
        let path = format!("/dl/{name}");
        c.server.put(&path, body.clone());
        assets.push(asset(&c.server.url(&path), body));
    }
    c.server.put(
        "/repos/o/r/releases/tags/v1",
        format!(r#"{{"assets": [{}]}}"#, assets.join(",")),
    );
    let link = "https://github.com/o/r/releases/download/v1/mod.json";
    let e = linked(&c, link).unwrap_err();
    assert!(e.contains("README.md") && e.contains("404"), "{e}");
    c.server.put("/dl/README.md", "# Keys");
    let got = linked(&c, link).unwrap();
    assert_eq!(got.readme.as_deref(), Some("# Keys"));
    let request = PublishRequest {
        url: got.url,
        mod_id: "keys".into(),
        description: String::new(),
        sources: got.sources,
        topics: Vec::new(),
    };
    let draft = c.run(|f| f.check(&request)).unwrap();
    assert_eq!(draft.readme.as_deref(), Some("# Keys"));
}

#[test]
fn a_readmes_address_follows_the_manifests() {
    let url = |s: &str| source_url(s).unwrap();
    let at = |manifest: &str, base: Option<&str>| {
        let base = base.map(url);
        let at = readme_url(&url(manifest), base.as_ref(), "docs/a b.md");
        at.unwrap().to_string()
    };
    for (name, kept) in [
        ("docs/READ-ME_1.md", true),
        ("a b.md", false),
        ("ä.md", false),
        (".md", false),
        ("a b/README.md", true),
    ] {
        assert_eq!(is_release_name(name), kept, "{name}");
    }
    let release = "https://github.com/o/r/releases/download/m%2Fv1/mod.json";
    let asset = "https://github.com/o/r/releases/download/m%2Fv1/a%20b.md";
    assert_eq!(at(release, None), asset);
    assert_eq!(at(release, Some("https://b.example/m/")), asset);
    let hand = "https://a.example/m/mod.json";
    assert_eq!(at(hand, None), "https://a.example/m/docs/a%20b.md");
    assert_eq!(
        at(hand, Some("https://b.example/x/")),
        "https://b.example/x/docs/a%20b.md"
    );
}

#[test]
fn a_readme_that_cannot_be_published_stops_the_check_before_the_parts() {
    let c = Case::new();
    c.server.put("/m/mod.json", with_readme("README.md"));
    let request = PublishRequest {
        url: c.server.url("/m/mod.json"),
        mod_id: "keys".into(),
        description: String::new(),
        sources: PartSources::default(),
        topics: Vec::new(),
    };
    let refused = |why: &str| {
        let e = c.run(|f| f.check(&request)).unwrap_err();
        assert!(e.contains("README.md") && e.contains(why), "{e}");
        assert_eq!(c.server.asked()[0], "/m/mod.json");
    };
    refused("404");
    c.server.put("/m/README.md", "x".repeat(33_000));
    refused("33000 bytes");
    c.server.put("/m/README.md", "x".repeat((1 << 20) + 1));
    refused("larger than 1 MB");
    c.server.put("/m/README.md", " \n");
    refused("empty");

    let other = Server::new();
    other.put("/README.md", "# Elsewhere");
    c.server
        .redirect("/m/README.md", other.url("/README.md").to_string());
    refused("redirects");
    assert!(other.asked().is_empty());
}

#[test]
fn a_readme_that_is_not_utf_8_is_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mod.json", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(conn.try_clone().unwrap()).lines();
        while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nGr\xFC\xDF")
            .unwrap();
    });
    let m = manifest::read_checked(with_readme("README.md").as_bytes()).unwrap();
    let e = Case::new().run(|f| f.readme(&m, &source_url(&url).unwrap(), None));
    assert!(matches!(e, Err(Miss::Stop(w)) if w.contains("UTF-8")));
}

#[test]
fn parts_are_fetched_at_the_same_time_and_their_release_is_asked_for_once() {
    let c = Case::new();
    let asset = |name: &str, text: &str| {
        format!(
            r#"{{"browser_download_url": "{}", "digest": "sha256:{}"}}"#,
            c.server.url(&format!("/pair/{name}")),
            sha256(text.as_bytes())
        )
    };
    let list = format!(
        r#"{{"assets": [{}, {}]}}"#,
        asset("a", SCRIPT),
        asset("b", DATA)
    );
    c.server
        .put("/mod.json", manifest())
        .put("/repos/me/mods/releases/tags/v1", list)
        .put("/pair/a", SCRIPT)
        .put("/pair/b", DATA);
    let sources = PartSources {
        github: GithubRelease::new("me/mods", "v1"),
        ..PartSources::default()
    };
    let want = want(vec![version(c.server.url("/mod.json"), sources)], &[]);
    let progress = c.run(|f| {
        f.parts_at_once = PARTS_AT_ONCE;
        f.fetch(&want).unwrap();
        f.shared.lock().unwrap().progress
    });
    assert_eq!((progress.files, progress.files_total), (2, 3));
    let mut asked = c.server.asked();
    asked.sort();
    assert_eq!(
        asked,
        [
            "/mod.json",
            "/pair/a",
            "/pair/b",
            "/repos/me/mods/releases/tags/v1"
        ]
    );
}

#[test]
fn a_part_that_fails_stops_the_others_and_is_the_one_named() {
    let c = Case::new();
    c.server.put("/m/mod.json", manifest());
    let sources = PartSources {
        parts: vec![(sha256(SCRIPT.as_bytes()), c.server.url("/stall"))],
        ..c.base()
    };
    let want = want(vec![version(c.server.url("/m/mod.json"), sources)], &[]);
    let started = Instant::now();
    let e = c
        .run(|f| {
            f.parts_at_once = PARTS_AT_ONCE;
            f.fetch(&want)
        })
        .unwrap_err();
    assert!(e.contains(&sha256(DATA.as_bytes()).short()), "{e}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(c.store().scan().is_empty());
}

#[test]
fn work_is_shared_out_once_each_and_stops_when_told() {
    let done = Mutex::new(Vec::new());
    let items: Vec<usize> = (0..50).collect();
    each_at_once(4, &items, |i| {
        done.lock().unwrap().push(*i);
        true
    });
    let mut all = std::mem::take(&mut *done.lock().unwrap());
    all.sort();
    assert_eq!(all, items);
    each_at_once(1, &items, |i| {
        done.lock().unwrap().push(*i);
        *i < 2
    });
    assert_eq!(*done.lock().unwrap(), [0, 1, 2]);
}

fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in files {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// A mod whose release has the archive `zip`, and whose single files are under `/m/`.
fn archived(c: &Case, zip: Vec<u8>) -> ModFetch {
    let url = c.server.url("/dl/parts.zip");
    let list = format!(r#"{{"assets": [{{"browser_download_url": "{url}"}}]}}"#);
    c.server
        .put("/m/mod.json", manifest())
        .put("/m/main.lua", SCRIPT)
        .put("/m/units/A%2BB%231.fbi", DATA)
        .put("/repos/me/mods/releases/tags/v1", list)
        .put("/dl/parts.zip", zip);
    let sources = PartSources {
        github: GithubRelease::new("me/mods", "v1"),
        ..c.base()
    };
    want(vec![version(c.server.url("/m/mod.json"), sources)], &[])
}

const RELEASE_ASKED: &str = "/repos/me/mods/releases/tags/v1";

#[test]
fn an_archive_brings_all_parts_at_once() {
    for folder in ["", "./", "keys-1.0/"] {
        let c = Case::new();
        let names = ["main.lua", "units/A+B#1.fbi"].map(|n| format!("{folder}{n}"));
        let zip = zipped(&[
            ("../../escape", "x"),
            (&names[0], SCRIPT),
            (&names[1], DATA),
            ("README.md", "not a part"),
        ]);
        let want = archived(&c, zip);
        let progress = c.run(|f| {
            f.fetch(&want).unwrap();
            f.shared.lock().unwrap().progress
        });
        assert_eq!((progress.files, progress.files_total), (2, 3));
        assert_eq!(
            c.server.asked(),
            ["/m/mod.json", RELEASE_ASKED, "/dl/parts.zip"]
        );
        assert_eq!(c.store().scan().len(), 1);
        let left = std::fs::read_dir(c.dir.path().join("tmp")).unwrap().count();
        assert_eq!(left, 0, "nothing half-done stays");
    }
}

#[test]
fn what_an_archive_lacks_or_has_wrong_comes_one_by_one() {
    let data = "/m/units/A%2BB%231.fbi";
    for (zip, then) in [
        (zipped(&[("main.lua", SCRIPT)]), vec![data]),
        (
            zipped(&[("main.lua", SCRIPT), ("units/A+B#1.fbi", "other")]),
            vec![data],
        ),
        (b"no archive".to_vec(), vec!["/m/main.lua", data]),
    ] {
        let c = Case::new();
        let want = archived(&c, zip);
        c.fetch(&want).unwrap();
        assert_eq!(c.server.asked()[3..], then);
    }
}

#[test]
fn one_missing_file_does_not_bring_the_archive() {
    let c = Case::new();
    let want = archived(&c, zipped(&[("main.lua", SCRIPT)]));
    c.store().put(SCRIPT.as_bytes()).unwrap();
    c.fetch(&want).unwrap();
    assert!(!c.server.asked().contains(&"/dl/parts.zip".to_string()));
}

#[test]
fn the_release_with_the_manifest_and_an_archive_is_the_mods() {
    let c = Case::new();
    let release = |tag: &str, manifest: &str| {
        let d = sha256(manifest.as_bytes());
        format!(
            r#"{{"tag_name": "{tag}", "assets": [
                {{"browser_download_url": "https://x.example/{tag}/mod.json", "digest": "sha256:{d}"}},
                {{"browser_download_url": "https://x.example/{tag}/parts.zip"}}]}}"#
        )
    };
    let list = format!("[{}, {}]", release("v2", "{}"), release("v1", &manifest()));
    c.server.put("/repos/me/mods/releases?per_page=30", list);
    let m = checked(manifest().as_bytes()).ok().unwrap();
    let d = sha256(manifest().as_bytes());
    let found = c.run(|f| f.release_with("me/mods", &m, &d).ok().unwrap());
    assert_eq!(found, GithubRelease::new("me/mods", "v1"));
}

#[test]
fn parts_only_an_archive_has_come_from_it_however_few_are_missing() {
    let c = Case::new();
    let want = archived(
        &c,
        zipped(&[("main.lua", SCRIPT), ("units/A+B#1.fbi", DATA)]),
    );
    c.server.files.lock().unwrap().remove("/m/main.lua");
    c.store().put(DATA.as_bytes()).unwrap();
    let progress = c.run(|f| {
        f.fetch(&want).unwrap();
        f.shared.lock().unwrap().progress
    });
    assert_eq!((progress.files, progress.files_total), (2, 3));
    assert_eq!(c.server.asked().last().unwrap(), "/dl/parts.zip");

    let c = Case::new();
    let want = archived(&c, zipped(&[("units/A+B#1.fbi", DATA)]));
    c.server.files.lock().unwrap().remove("/m/main.lua");
    let e = c.fetch(&want).unwrap_err();
    assert!(e.contains("no source has the part"), "{e}");
    let archives = c
        .server
        .asked()
        .into_iter()
        .filter(|p| p == "/dl/parts.zip");
    assert_eq!(archives.count(), 1, "read once");
}

#[test]
fn an_archive_over_the_limit_leaves_the_mod_to_its_other_sources() {
    let c = Case::new();
    let want = archived(&c, zipped(&[("main.lua", SCRIPT)]));
    let m = checked(manifest().as_bytes()).ok().unwrap();
    let parts: Vec<&Part> = m.parts.iter().collect();
    let sources = [&want.versions[0].sources];
    c.run(|f| {
        f.shared.lock().unwrap().kept = MOD_MAX - 10;
        let got = f.archived(&parts, &sources, &mut BTreeSet::new());
        assert!(got.ok().unwrap().is_empty());
        let shared = f.shared.lock().unwrap();
        assert_eq!((shared.kept, shared.progress.received), (MOD_MAX - 10, 0));
    });
}

#[test]
fn an_archives_junk_is_read_only_so_far() {
    let read = |files: &[(&str, &str)], max: u64| {
        let c = Case::new();
        let want = archived(&c, zipped(files));
        c.run(|f| {
            f.unpacked_max = max;
            f.fetch(&want).unwrap();
            let kept = f.shared.lock().unwrap().kept;
            assert_eq!(kept as usize, manifest().len() + SCRIPT.len() + DATA.len());
        });
        // whether the script came from the archive
        !c.server.asked().contains(&"/m/main.lua".to_string())
    };
    let script = ("s/main.lua", SCRIPT);
    let junk = ["a/main.lua", "b/main.lua", "c/main.lua", "d/main.lua"].map(|n| (n, "junk"));
    assert!(read(&[junk[0], junk[1], junk[2], script], MOD_MAX));
    assert!(!read(
        &[junk[0], junk[1], junk[2], junk[3], script],
        MOD_MAX
    ));
    assert!(!read(&[junk[0], script], 4 + SCRIPT.len() as u64 - 1));
    // the same part again counts once
    assert!(read(&[script, ("t/main.lua", SCRIPT)], MOD_MAX));
}

#[test]
fn a_mods_maps_come_out_of_the_originals_in_its_release() {
    use crate::originals::tests::given_out;
    let part = |path: &str, bytes: &str| {
        let d = sha256(bytes.as_bytes());
        format!(r#"{{"kind": "data", "digest": "{d}", "path": "{path}"}}"#)
    };
    let maps = [
        ("maps/One.ota", "one"),
        ("maps/Two.ota", "two"),
        ("maps/Three.ota", "three"),
    ];
    let parts = maps.map(|(p, b)| part(p, b)).join(", ");
    let json = format!(r#"{{"format": 1, "name": "Keys", "version": "0.2", "parts": [{parts}]}}"#);
    let c = Case::new();
    let names = ["one.ufo", "two.exe", "three.EXE"];
    let mut assets = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let (path, bytes) = maps[i];
        // the maps' folder may be spelled in another way
        let file = given_out(&path.to_uppercase(), bytes.as_bytes())[i].clone();
        let at = format!("/dl/{name}");
        c.server.put(&at, file);
        assets.push(format!(
            r#"{{"browser_download_url": "{}"}}"#,
            c.server.url(&at)
        ));
    }
    let list = format!(r#"{{"assets": [{}]}}"#, assets.join(", "));
    c.server
        .put("/m/mod.json", json.clone())
        .put(RELEASE_ASKED, list);
    let sources = PartSources {
        github: GithubRelease::new("me/mods", "v1"),
        ..PartSources::default()
    };
    let mut v = version(c.server.url("/m/mod.json"), sources);
    v.digest = sha256(json.as_bytes());
    let want = ModFetch {
        digest: v.digest,
        versions: vec![v],
        blossom: Vec::new(),
    };
    let progress = c.run(|f| {
        f.fetch(&want).unwrap();
        f.shared.lock().unwrap().progress
    });
    assert_eq!((progress.files, progress.files_total), (3, 4));
    assert_eq!(
        c.server.asked(),
        [
            "/m/mod.json",
            RELEASE_ASKED,
            "/dl/one.ufo",
            "/dl/two.exe",
            "/dl/three.EXE"
        ]
    );
    assert_eq!(c.store().scan().len(), 1);
}

#[test]
fn originals_are_only_for_maps_nothing_else_has() {
    let c = Case::new();
    let want = archived(&c, b"no archive".to_vec());
    let exe = c.server.url("/dl/helper.exe");
    let list = format!(
        r#"{{"assets": [{{"browser_download_url": "{exe}"}}, {{"browser_download_url": "{exe}"}}]}}"#
    );
    c.server
        .put(RELEASE_ASKED, list)
        .put("/dl/helper.exe", "MZ");
    c.fetch(&want).unwrap();
    let asked = |c: &Case| {
        let all = c.server.asked().into_iter();
        all.filter(|p| p == "/dl/helper.exe").count()
    };
    assert_eq!(asked(&c), 0, "every file is there by itself");

    let c2 = Case::new();
    let want = archived(&c2, b"no archive".to_vec());
    let exe = c2.server.url("/dl/helper.exe");
    let asset = format!(r#"{{"browser_download_url": "{exe}"}}"#);
    c2.server
        .put(
            RELEASE_ASKED,
            format!(r#"{{"assets": [{asset}, {asset}]}}"#),
        )
        .put("/dl/helper.exe", "MZ");
    c2.server.files.lock().unwrap().remove("/m/main.lua");
    c2.fetch(&want).unwrap_err();
    assert_eq!(asked(&c2), 0, "a script is in no original");
    c2.server.put("/m/main.lua", SCRIPT);
    let data = "/m/units/A%2BB%231.fbi";
    c2.server.files.lock().unwrap().remove(data);
    c2.fetch(&want).unwrap_err();
    assert_eq!(asked(&c2), 1, "read once");
}
