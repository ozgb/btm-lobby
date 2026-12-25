use super::*;
use crate::builds::parse_list;

fn ids(list: &[Release]) -> Vec<&str> {
    list.iter().map(|r| r.id.as_str()).collect()
}

#[test]
fn only_final_release_tags_with_a_digest_are_updates() {
    let digest = format!("sha256:{}", "ab".repeat(32));
    let gh = |tag: &str, prerelease: bool, draft: bool, digest: &str| {
        format!(
            r#"{{"tag_name":"{tag}","draft":{draft},"prerelease":{prerelease},"published_at":"2026-12-23T20:00:00Z","assets":[{{"name":"btm-lobby-x-linux-x86_64.tar.gz","browser_download_url":"https://example.invalid/x","size":1,"digest":"{digest}"}}]}}"#
        )
    };
    let json = [
        gh("v0.3.0", false, false, &digest),
        gh("v0.10.0", false, false, &digest),
        gh("v0.11.0", false, false, "md5:00"),
        gh("v0.12.0", true, false, &digest),
        gh("v0.13.0", false, true, &digest),
        gh("v0.14.0-rc.1", true, false, &digest),
        gh("btm-lobby-abc1234", true, false, &digest),
        gh("v0.15.0/../x", false, false, &digest),
    ];
    let json = format!("[{}]", json.join(","));
    let list = parse_list(&json, Some("linux-x86_64"), |tag, _| is_offered(tag)).unwrap();
    let mut got = ids(&list);
    got.sort();
    assert_eq!(got, ["v0.10.0", "v0.11.0", "v0.12.0", "v0.3.0"]);
    let newest = |have: &str| newest(list.clone(), have).map(|r| r.id);
    assert_eq!(newest("0.2.1").as_deref(), Some("v0.10.0"));
    assert_eq!(newest("0.10.0"), None, "not the same again");
    assert_eq!(newest("1.0.0"), None, "no downgrade");
    assert_eq!(newest("0.2.1-dev"), None, "no update of a dev build");
}

#[test]
fn only_a_newer_release_keeps_a_copy_from_replacing_it() {
    assert!(is_older("0.2.1", "0.10.0"));
    assert!(!is_older("0.2.1", "0.2.1"));
    assert!(!is_older("0.2.1", "0.2.0"));
    assert!(!is_older("0.2.1-dev", "0.3.0"));
}

#[test]
fn a_menu_entry_quotes_the_path() {
    let entry = menu_entry(Path::new("/home/a b/$x\x60\"\\50%/btm-lobby")).unwrap();
    let exec = entry.lines().find(|l| l.starts_with("Exec=")).unwrap();
    assert_eq!(exec, r#"Exec="/home/a b/\\$x\\`\\"\\\\50%%/btm-lobby""#);
    assert!(menu_entry(Path::new("/home/a\nExec=evil")).is_err());
}

#[test]
fn the_path_line_is_only_for_a_folder_not_on_path() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let path = std::env::join_paths([dir.path(), &bin]).unwrap();
    assert_eq!(path_line_for(&bin, Some(&path)), None);
    let line = path_line_for(Path::new("/a$b"), Some(&path)).unwrap();
    assert_eq!(line, r#"export PATH="/a\$b:$PATH""#);
    assert!(path_line_for(&bin, None).is_some());
}

#[cfg(any(unix, windows))]
mod on_disk {
    use super::*;
    use crate::builds::Asset;

    /// A program that says it is btm-lobby `version`, and otherwise runs until its input ends.
    #[cfg(unix)]
    fn program_bytes(version: &str) -> Vec<u8> {
        format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo btm-lobby {version}; else read -r _; fi\n")
            .into_bytes()
    }

    /// Windows starts no scripts as programs: one is compiled, once, that prints its own last line.
    #[cfg(windows)]
    fn program_bytes(version: &str) -> Vec<u8> {
        use std::process::Command;
        use std::sync::OnceLock;

        const SOURCE: &str = r#"
            fn main() {
                if std::env::args().nth(1).as_deref() == Some("--version") {
                    let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
                    let last = me.iter().rposition(|b| *b == b'\n').unwrap() + 1;
                    println!("{}", String::from_utf8_lossy(&me[last..]));
                } else {
                    let _ = std::io::stdin().read_line(&mut String::new());
                }
            }
        "#;
        static COMPILED: OnceLock<Vec<u8>> = OnceLock::new();
        let program = COMPILED.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let (source, program) = (dir.path().join("fake.rs"), dir.path().join("fake.exe"));
            fs::write(&source, SOURCE).unwrap();
            let status = Command::new("rustc")
                .arg("-o")
                .args([&program, &source])
                .status()
                .unwrap();
            assert!(status.success());
            fs::read(program).unwrap()
        });
        let line = format!("\nbtm-lobby {version}");
        [program, line.as_bytes()].concat()
    }

    fn release(id: &str) -> Release {
        Release {
            id: id.into(),
            prerelease: false,
            published: "2026-12-23T20:00:00Z".into(),
            asset: Some(Asset {
                name: format!("btm-lobby-{id}-linux-x86_64.tar.gz"),
                // refused before any network: only https is asked
                url: "http://127.0.0.1:9/btm-lobby.tar.gz".into(),
                size: 10,
                sha256: [0; 32],
            }),
            mods: None,
        }
    }

    struct Home {
        dir: tempfile::TempDir,
        layout: Layout,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let layout = if cfg!(windows) {
                Layout::windows(&dir.path().join("Local"), &dir.path().join("Menu"))
            } else {
                Layout::linux(&dir.path().join("share"), &dir.path().join("bin"))
            };
            Self { dir, layout }
        }

        /// A program that says it is btm-lobby `version`.
        fn program(&self, version: &str) -> PathBuf {
            let exe = std::env::consts::EXE_SUFFIX;
            let path = self.dir.path().join(format!("lobby-{version}{exe}"));
            fs::write(&path, program_bytes(version)).unwrap();
            builds::make_runnable(&path).unwrap();
            path
        }

        fn install(&self, version: &str) -> Result<Report, String> {
            install(&self.layout, &self.program(version), version, None)
        }

        fn installed(&self) -> String {
            version_of(&self.layout.program).unwrap()
        }

        #[cfg(unix)]
        fn command(&self) -> &Path {
            self.layout.command.as_deref().unwrap()
        }

        #[cfg(unix)]
        fn icon(&self) -> &Path {
            self.layout.icon.as_deref().unwrap()
        }

        /// What is in the program's folder: nothing but the program, when nothing was left behind.
        fn files(&self) -> Vec<String> {
            fs::read_dir(self.layout.program.parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_is_installed_with_its_command_entry_and_icon() {
        let h = Home::new();
        let copy = h.program("0.2.1");
        assert_eq!(look(&h.layout, &copy, "0.2.1").place, Place::NotInstalled);
        let report = h.install("0.2.1").unwrap();
        assert!(report.in_menu && report.kept.is_empty() && report.failed.is_empty());
        assert!(report.path_line.unwrap().contains("/bin:$PATH"));
        assert_eq!(version_of(h.command()).unwrap(), "0.2.1");
        assert_eq!(fs::read_to_string(h.icon()).unwrap(), ICON);
        assert!(h.layout.entry.is_file());
        assert_eq!(h.files(), [PROGRAM]);

        let this = look(&h.layout, &copy, "0.2.1");
        assert_eq!(this.place, Place::Other(Some("0.2.1".into())));
        assert!(!this.updates, "only the installed copy is updated");
        let this = look(&h.layout, h.command(), "0.2.1");
        assert_eq!(this.place, Place::Installed);
        assert_eq!(this.updates, builds::PLATFORM.is_some());
        assert!(!look(&h.layout, h.command(), "0.2.1-dev").updates);

        h.install("0.2.2").unwrap();
        assert_eq!(h.installed(), "0.2.2");
        assert!(h.install("0.2.1").unwrap_err().contains("newer"));
        assert_eq!(h.installed(), "0.2.2");
    }

    #[cfg(windows)]
    #[test]
    fn a_copy_is_installed_with_its_shortcut() {
        let h = Home::new();
        let copy = h.program("0.2.1");
        assert_eq!(look(&h.layout, &copy, "0.2.1").place, Place::NotInstalled);
        let in_menu = Report {
            in_menu: true,
            ..Report::default()
        };
        assert_eq!(h.install("0.2.1").unwrap(), in_menu);
        let target = windows_shortcut::target(&h.layout.entry).unwrap();
        assert!(windows_shortcut::is_same(&target, &h.layout.program));
        assert_eq!(h.files(), [PROGRAM]);

        let this = look(&h.layout, &copy, "0.2.1");
        assert_eq!(this.place, Place::Other(Some("0.2.1".into())));
        assert!(!this.updates, "only the installed copy is updated");
        let this = look(&h.layout, &h.layout.program, "0.2.1");
        assert_eq!(this.place, Place::Installed);
        assert_eq!(this.updates, builds::PLATFORM.is_some());

        // however its path is written
        let program = h.layout.program.to_str().unwrap().to_uppercase();
        assert_eq!(shortcut(&h.layout.entry, Path::new(&program)), Ok(true));
        assert_eq!(h.install("0.2.2").unwrap(), in_menu, "its own is replaced");
        assert_eq!(h.installed(), "0.2.2");
        assert!(h.install("0.2.1").unwrap_err().contains("newer"));
    }

    #[cfg(windows)]
    #[test]
    fn a_shortcut_to_something_else_is_left_alone() {
        let h = Home::new();
        let other = h.program("0.1.0");
        let entry = &h.layout.entry;
        assert_eq!(shortcut(entry, &other), Ok(true));
        let report = h.install("0.2.1").unwrap();
        assert_eq!(
            (report.in_menu, &report.kept),
            (false, &vec![entry.clone()])
        );
        let target = windows_shortcut::target(entry).unwrap();
        assert!(windows_shortcut::is_same(&target, &other));

        fs::write(entry, "mine").unwrap();
        assert_eq!(
            &h.install("0.2.1").unwrap().kept,
            std::slice::from_ref(entry)
        );
        assert_eq!(fs::read_to_string(entry).unwrap(), "mine");
        assert_eq!(h.installed(), "0.2.1");
    }

    #[test]
    fn an_update_replaces_a_program_that_is_running() {
        let h = Home::new();
        h.install("0.2.1").unwrap();
        let mut running = std::process::Command::new(&h.layout.program)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let new = h.program("0.3.0");
        let got = replace(&h.layout, &release("v0.3.0"), &new, || true);
        assert_eq!(got.as_deref(), Ok("0.3.0"));
        assert_eq!(h.installed(), "0.3.0");
        assert!(running.try_wait().unwrap().is_none(), "it runs on");
        clear_old(&h.layout);
        assert_eq!(h.files().len(), if cfg!(windows) { 2 } else { 1 });

        drop(running.stdin.take());
        running.wait().unwrap();
        clear_old(&h.layout);
        assert_eq!(h.files(), [PROGRAM]);
        assert_eq!(h.installed(), "0.3.0");
    }

    #[test]
    fn an_old_program_never_replaces_the_one_in_place() {
        let h = Home::new();
        let (old, there) = (h.program("0.1.0"), h.program("0.2.0"));
        assert!(move_to_free(&old, &there).is_err());
        assert_eq!(version_of(&old).unwrap(), "0.1.0");
        assert_eq!(version_of(&there).unwrap(), "0.2.0");
        let free = there.with_file_name("free.exe");
        move_to_free(&old, &free).unwrap();
        assert_eq!(version_of(&free).unwrap(), "0.1.0");
        assert!(!old.exists());
    }

    #[cfg(windows)]
    #[test]
    fn the_start_menu_is_a_folder_of_the_player() {
        assert!(start_menu().unwrap().is_absolute());
    }

    #[test]
    fn an_update_that_was_cut_off_gives_the_old_program_its_place_back() {
        let h = Home::new();
        h.install("0.2.1").unwrap();
        let old = |n: u32| h.layout.program.with_file_name(format!("{OLD}1-{n}.exe"));
        fs::rename(&h.layout.program, old(1)).unwrap();
        fs::copy(h.program("0.1.0"), old(0)).unwrap();
        let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1 << 30);
        let older = OpenOptions::new().write(true).open(old(0)).unwrap();
        older.set_modified(long_ago).unwrap();
        drop(older);
        clear_old(&h.layout);
        assert_eq!(h.installed(), "0.2.1");
        assert_eq!(h.files(), [PROGRAM]);
    }

    #[cfg(windows)]
    #[test]
    fn the_old_program_comes_back_when_the_new_one_cannot_be_moved() {
        use std::os::windows::fs::OpenOptionsExt;

        let h = Home::new();
        h.install("0.2.1").unwrap();
        let new = h.program("0.3.0");
        // open for others to read and write (1 | 2), but not to move
        let held = OpenOptions::new().read(true).share_mode(3).open(&new);
        assert!(put_in_place(&new, &h.layout.program).is_err());
        assert_eq!(h.installed(), "0.2.1");
        assert_eq!(h.files(), [PROGRAM]);
        drop(held);
        put_in_place(&new, &h.layout.program).unwrap();
        assert_eq!(h.installed(), "0.3.0");
    }

    #[cfg(unix)]
    #[test]
    fn files_of_others_are_left_alone_and_named() {
        let h = Home::new();
        for p in [h.command(), &h.layout.entry, h.icon()] {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "mine").unwrap();
        }
        let report = h.install("0.2.1").unwrap();
        assert_eq!(report.kept, [h.icon(), &h.layout.entry, h.command()]);
        for p in &report.kept {
            assert_eq!(fs::read_to_string(p).unwrap(), "mine");
        }
        assert_eq!(h.installed(), "0.2.1");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_stops_only_its_own_file() {
        let h = Home::new();
        fs::create_dir_all(h.dir.path().join("share")).unwrap();
        fs::write(h.dir.path().join("share/icons"), "not a folder").unwrap();
        let report = h.install("0.2.1").unwrap();
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(report.in_menu && report.kept.is_empty());
        assert_eq!(version_of(h.command()).unwrap(), "0.2.1");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_something_else_is_left_alone() {
        let h = Home::new();
        let other = h.program("0.1.0");
        for p in [h.command(), &h.layout.entry] {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            symlink(&other, p).unwrap();
        }
        let report = h.install("0.2.1").unwrap();
        assert_eq!(report.kept.len(), 2);
        assert_eq!(version_of(&other).unwrap(), "0.1.0");
    }

    #[test]
    fn an_update_replaces_the_program_once_it_has_started() {
        let h = Home::new();
        h.install("0.2.1").unwrap();
        let new = h.program("0.3.0");
        let got = replace(&h.layout, &release("v0.3.0"), &new, || true);
        assert_eq!(got.as_deref(), Ok("0.3.0"));
        assert_eq!(h.installed(), "0.3.0");
        #[cfg(unix)]
        assert_eq!(version_of(h.command()).unwrap(), "0.3.0");
    }

    #[test]
    fn an_update_that_fails_leaves_the_old_version() {
        let h = Home::new();
        h.install("0.2.1").unwrap();
        let r = release("v0.3.0");
        let refused = |new: &Path, go_on: bool| {
            let e = replace(&h.layout, &r, new, || go_on).unwrap_err();
            assert_eq!(h.installed(), "0.2.1");
            e
        };
        let broken = h.dir.path().join("broken.exe");
        fs::write(&broken, "not a program").unwrap();
        builds::make_runnable(&broken).unwrap();
        assert!(refused(&broken, true).contains("doesn't start"));
        assert!(refused(&h.program("0.2.9"), true).contains("0.2.9"));
        assert_eq!(refused(&h.program("0.3.0"), false), "cancelled");

        let e = update(&h.layout, &r, |_, _| true).unwrap_err();
        assert!(e.contains("download"), "{e}");
        assert_eq!(
            (h.installed().as_str(), h.files()),
            ("0.2.1", vec![PROGRAM.to_string()])
        );
    }

    #[test]
    fn an_update_never_goes_back() {
        let h = Home::new();
        h.install("0.4.0").unwrap();
        // another running lobby updated it meanwhile
        let got = update(&h.layout, &release("v0.3.0"), |_, _| true);
        assert_eq!(got.as_deref(), Ok("0.4.0"));
        let got = replace(&h.layout, &release("v0.3.0"), &h.program("0.3.0"), || true);
        assert_eq!(got.as_deref(), Ok("0.4.0"));
        assert_eq!(h.installed(), "0.4.0");
    }

    #[test]
    fn a_development_build_or_a_missing_copy_is_not_updated() {
        let h = Home::new();
        let r = release("v0.3.0");
        assert!(update(&h.layout, &r, |_, _| true).is_err());
        assert!(!h.layout.program.exists());
        h.install("0.2.1-dev").unwrap();
        let e = update(&h.layout, &r, |_, _| true).unwrap_err();
        assert!(e.contains("not a release"), "{e}");
        assert!(update(&h.layout, &release("v0.3.0-rc.1"), |_, _| true).is_err());
        assert_eq!(h.installed(), "0.2.1-dev");
    }

    /// Talks to GitHub: `cargo test -p btm-lobby --lib -- --ignored`.
    #[test]
    #[ignore]
    fn a_real_release_replaces_an_older_one() {
        let h = Home::new();
        h.install("0.0.1").unwrap();
        let r = find_update("0.0.1").unwrap().unwrap();
        let version = update(&h.layout, &r, |_, _| true).unwrap();
        assert_eq!(format!("v{version}"), r.id);
        assert_eq!(h.installed(), version);
        assert_eq!(h.files(), [PROGRAM]);
    }
}
