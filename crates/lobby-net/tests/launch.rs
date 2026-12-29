//! The launch handles end to end, against a fake btm: this test binary, started with btm's arguments, records its argv and the
//! first line of its stdin in the `--net-out` directory and exits with the code in `<net-out>/fake-exit`.
use lobby_net::{
    EXTRA_ARGS_ENV, Error, GuestLaunch, HostLaunch, LOCKSTEP_FILE, LOGS_KEPT, ModArg, ModSet,
    Outcome, REJOIN_FILE, Seat, Secret, Side, btm_check_mods, btm_config_schema, btm_mods,
    btm_takes_match_options, btm_takes_own_colors, btm_takes_rejoin, btm_takes_watch, btm_version,
};
use std::io::BufRead;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--version"] {
        println!("btm-playtest 0.1.3 (a7e3c43+dirty)");
        return;
    }
    if args == ["--config-schema"] {
        // more than a pipe holds
        println!("{}", "x".repeat(100_000));
        return;
    }
    if args == ["--mod-interfaces"] {
        println!("{{}}");
        return;
    }
    if args.first().is_some_and(|a| a == "--player-colors") {
        eprintln!("btm-playtest: --teams, --colors, --ai and --player-colors are for --host --map");
        std::process::exit(1);
    }
    if args.first().is_some_and(|a| a == "--check-mods") {
        assert_eq!((&args[1][..], &args[3][..]), ("--mod-set", "--mod-store"));
        assert_eq!(args[5], "--json");
        if args[4] == "slow" {
            std::thread::sleep(Duration::from_secs(50));
        }
        if args[4] == "silent" {
            std::process::exit(1);
        }
        println!("{{\"ok\": false}}");
        std::process::exit(1);
    }
    if args.first().is_some_and(|a| a == "--rejoin-secs") {
        eprintln!("btm-playtest: --rejoin-secs is for --host");
        std::process::exit(1);
    }
    if args.first().is_some_and(|a| a == "--mapping") {
        eprintln!("btm-playtest: --mapping is for --host --map");
        std::process::exit(1);
    }
    if args.first().is_some_and(|a| a == "--watchers") {
        eprintln!("btm-playtest: unknown argument --watchers");
        std::process::exit(1);
    }
    if let Some(at) = args.iter().position(|a| a == "--net-out") {
        fake_btm(&args, Path::new(&args[at + 1]));
    }
    // the argv checks below compare against the contract alone
    // SAFETY: no other thread runs yet.
    unsafe { std::env::remove_var(EXTRA_ARGS_ENV) };
    let tests: [(&str, fn()); 11] = [
        (
            "a_host_gets_its_arguments_and_the_secret",
            a_host_gets_its_arguments_and_the_secret,
        ),
        (
            "the_host_keeps_btms_stdin_open_until_it_is_killed",
            the_host_keeps_btms_stdin_open_until_it_is_killed,
        ),
        (
            "a_guest_gets_the_code_and_then_the_end_of_stdin",
            a_guest_gets_the_code_and_then_the_end_of_stdin,
        ),
        ("a_running_host_is_told_lines", a_running_host_is_told_lines),
        (
            "only_a_return_keeps_rejoin_txt",
            only_a_return_keeps_rejoin_txt,
        ),
        (
            "an_old_lockstep_file_is_not_shown",
            an_old_lockstep_file_is_not_shown,
        ),
        (
            "the_log_has_all_a_crashed_btm_printed",
            the_log_has_all_a_crashed_btm_printed,
        ),
        (
            "the_log_of_a_stopped_btm_grows_while_it_runs",
            the_log_of_a_stopped_btm_grows_while_it_runs,
        ),
        (
            "old_logs_are_removed_and_a_match_starts_without_one",
            old_logs_are_removed_and_a_match_starts_without_one,
        ),
        ("the_version_is_read_from_btm", the_version_is_read_from_btm),
        (
            "the_development_knob_appends_arguments",
            the_development_knob_appends_arguments,
        ),
    ];
    let mut failed = 0;
    for (name, t) in tests {
        let ok = std::panic::catch_unwind(t).is_ok();
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        failed += !ok as u32;
    }
    let _ = std::fs::remove_dir_all(root());
    println!(
        "\ntest result: {}. {} passed; {failed} failed",
        if failed == 0 { "ok" } else { "FAILED" },
        tests.len() as u32 - failed
    );
    std::process::exit(failed.min(1) as i32);
}

fn fake_btm(args: &[String], out: &Path) -> ! {
    std::fs::write(out.join("argv.txt"), args.join("\n")).unwrap();
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    let mut first = String::new();
    lock.read_line(&mut first).unwrap();
    std::fs::write(out.join("stdin.txt"), &first).unwrap();
    if let Ok(t) = std::fs::read_to_string(out.join("fake-print")) {
        println!("on stdout");
        eprint!("{}", t.replace("{first}", first.trim_end()));
    }
    if out.join("fake-crash").exists() {
        std::process::abort();
    }
    if out.join("fake-wait-stdin").exists() {
        let mut line = String::new();
        while lock.read_line(&mut line).is_ok_and(|n| n > 0) {
            std::fs::write(out.join("rest.txt"), &line).unwrap();
        }
    }
    if let Ok(t) = std::fs::read_to_string(out.join("fake-lockstep")) {
        std::fs::write(out.join(LOCKSTEP_FILE), t).unwrap();
    }
    let code = std::fs::read_to_string(out.join("fake-exit"))
        .ok()
        .and_then(|c| c.trim().parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}

fn me() -> PathBuf {
    std::env::current_exe().unwrap()
}

fn root() -> PathBuf {
    std::env::temp_dir().join(format!("lobby-net-launch-{}", std::process::id()))
}

fn logs() -> PathBuf {
    root().join("logs")
}

fn scratch(name: &str) -> PathBuf {
    let d = root().join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn host(net_out: PathBuf) -> HostLaunch {
    HostLaunch {
        btm: me(),
        game_dir: "/games/ta".into(),
        port: 40000,
        advertise: Ipv4Addr::LOCALHOST,
        secret: Secret::from_bytes([0xde, 0xad, 0xbe, 0xef, 0x01]),
        map: "Lava Run".into(),
        seats: vec![
            Seat {
                side: Side::Arm,
                team: 1,
                color: 0,
                rgb: None,
                ai: false,
                computer: None,
            },
            Seat {
                side: Side::Core,
                team: 2,
                color: 1,
                rgb: None,
                ai: true,
                computer: None,
            },
        ],
        commander_death: false,
        options: None,
        mods: Default::default(),
        name: "host".into(),
        net_out,
        rejoin_secs: None,
        watch: None,
    }
}

fn guest(net_out: PathBuf) -> GuestLaunch {
    GuestLaunch {
        btm: me(),
        game_dir: "/games/ta".into(),
        port: 41000,
        slot: 1,
        mods: Default::default(),
        name: "guest".into(),
        net_out,
        invite: " BTM-AAAA-BBBB \n".into(),
        rejoin: false,
        watch: false,
    }
}

fn argv(out: &Path) -> Vec<String> {
    std::fs::read_to_string(out.join("argv.txt"))
        .unwrap()
        .split('\n')
        .map(str::to_string)
        .collect()
}

fn a_host_gets_its_arguments_and_the_secret() {
    let out = scratch("host").join("run");
    let h = host(out.clone());
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("fake-exit"), "3").unwrap();
    std::fs::write(
        out.join("fake-lockstep"),
        "the connection to the host was lost at tick 812\n",
    )
    .unwrap();
    let mut r = h.spawn(&logs()).unwrap();
    let e = r.wait().unwrap();
    assert_eq!(e.outcome, Outcome::ConnectionLost);
    assert_eq!(e.code, Some(3));
    assert_eq!(
        e.lockstep.as_deref(),
        Some("the connection to the host was lost at tick 812\n")
    );
    let want: Vec<String> = h
        .args()
        .unwrap()
        .into_iter()
        .map(|a| a.into_string().unwrap())
        .collect();
    assert_eq!(argv(&out), want);
    assert_eq!(
        std::fs::read_to_string(out.join("stdin.txt")).unwrap(),
        "deadbeef01\n"
    );
    // asked again, the same answer
    assert_eq!(r.try_wait().unwrap(), Some(e.clone()));
    assert_eq!(r.kill().unwrap(), e);
}

fn the_host_keeps_btms_stdin_open_until_it_is_killed() {
    let out = scratch("host-open");
    std::fs::write(out.join("fake-wait-stdin"), "").unwrap();
    let mut r = host(out.clone()).spawn(&logs()).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(r.try_wait().unwrap(), None);
    assert_eq!(
        std::fs::read_to_string(out.join("stdin.txt")).unwrap(),
        "deadbeef01\n"
    );
    let e = r.kill().unwrap();
    assert_eq!(e.outcome, Outcome::Stopped);
    assert_eq!(e.lockstep, None);
}

fn a_running_host_is_told_lines() {
    let out = scratch("host-told");
    std::fs::write(out.join("fake-wait-stdin"), "").unwrap();
    let mut r = host(out.clone()).spawn(&logs()).unwrap();
    r.tell("BTM-1111");
    r.tell("two\nlines");
    r.tell("BTM-2222");
    let began = std::time::Instant::now();
    while std::fs::read_to_string(out.join("rest.txt")).unwrap_or_default()
        != "BTM-1111\nBTM-2222\n"
    {
        assert!(began.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    r.kill().unwrap();
}

fn only_a_return_keeps_rejoin_txt() {
    let out = scratch("rejoin");
    let file = out.join(REJOIN_FILE);
    let text = "btm-rejoin 1\nslot 1\nsecs 300\nticket 00ff\n";
    std::fs::write(&file, text).unwrap();
    let mut back = guest(out.clone());
    back.rejoin = true;
    std::fs::write(out.join("fake-exit"), "3").unwrap();
    let e = back.spawn(&logs()).unwrap().wait().unwrap();
    assert_eq!(e.rejoin, Some(300));
    assert!(file.exists());
    // a join of its own starts without the ticket of an earlier match
    let e = guest(out.clone()).spawn(&logs()).unwrap().wait().unwrap();
    assert_eq!(e.rejoin, None);
    assert!(!file.exists());
}

fn a_guest_gets_the_code_and_then_the_end_of_stdin() {
    let out = scratch("guest");
    std::fs::write(out.join("fake-wait-stdin"), "").unwrap();
    std::fs::write(out.join("fake-exit"), "2").unwrap();
    let g = guest(out.clone());
    let mut r = g.spawn(&logs()).unwrap();
    let e = r.wait().unwrap();
    assert_eq!((e.outcome, e.code), (Outcome::NeverStarted, Some(2)));
    assert_eq!(
        std::fs::read_to_string(out.join("stdin.txt")).unwrap(),
        "BTM-AAAA-BBBB\n"
    );
    let want: Vec<String> = g
        .args()
        .unwrap()
        .into_iter()
        .map(|a| a.into_string().unwrap())
        .collect();
    assert_eq!(argv(&out), want);
    for (code, o) in [
        (0, Outcome::Finished),
        (1, Outcome::Error),
        (4, Outcome::Desync),
        (7, Outcome::Other(7)),
    ] {
        std::fs::write(out.join("fake-exit"), code.to_string()).unwrap();
        assert_eq!(g.spawn(&logs()).unwrap().wait().unwrap().outcome, o);
    }
}

fn an_old_lockstep_file_is_not_shown() {
    let out = scratch("stale");
    std::fs::write(out.join(LOCKSTEP_FILE), "an earlier match\n").unwrap();
    let e = guest(out).spawn(&logs()).unwrap().wait().unwrap();
    assert_eq!((e.outcome, e.lockstep), (Outcome::Finished, None));
}

fn the_log_has_all_a_crashed_btm_printed() {
    let out = scratch("log-crash");
    std::fs::write(out.join("fake-crash"), "").unwrap();
    // more than a pipe holds
    let filler = "netplay: a line\n".repeat(100_000);
    std::fs::write(
        out.join("fake-print"),
        format!(
            "    BTM-25ZG-0001-XT3P-MHTP-ZXSX\n{{first}}\n{filler}\
             netplay: warning: slot 1 runs another build\nmods: a: dropped: no\nthe last"
        ),
    )
    .unwrap();
    for (secret, e) in [
        (
            "deadbeef01",
            host(out.clone()).spawn(&logs()).unwrap().wait(),
        ),
        (
            "BTM-AAAA",
            guest(out.clone()).spawn(&logs()).unwrap().wait(),
        ),
    ] {
        let e = e.unwrap();
        assert!(matches!(e.outcome, Outcome::Stopped | Outcome::Other(_)));
        let log = e.log.unwrap();
        assert_eq!((log.errors, log.warnings), (1, 1));
        let text = std::fs::read_to_string(&log.path).unwrap();
        assert!(text.starts_with("on stdout\n    BTM-[hidden]\n[hidden]\nnetplay: a line\n"));
        assert!(text.contains(&filler) && text.ends_with("\nthe last"));
        assert!(!text.contains(secret) && !text.contains("25ZG"));
    }
    let names: Vec<_> = std::fs::read_dir(logs())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.iter().all(|n| n.ends_with(".log")), "{names:?}");
}

fn the_log_of_a_stopped_btm_grows_while_it_runs() {
    let out = scratch("log-stopped");
    std::fs::write(out.join("fake-wait-stdin"), "").unwrap();
    std::fs::write(out.join("fake-print"), "12 sounds\nBTM-25ZG-0001-").unwrap();
    let dir = scratch("log-stopped-logs");
    let mut r = host(out).spawn(&dir).unwrap();
    let path = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "log"))
        .unwrap();
    let began = std::time::Instant::now();
    let text = loop {
        assert_eq!(r.try_wait().unwrap(), None);
        let t = std::fs::read_to_string(&path).unwrap();
        if t.contains("sounds") {
            break t;
        }
        assert!(began.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    };
    // a line isn't written before its end is known, since half a code can't be told
    assert_eq!(text, "on stdout\n12 sounds\n");
    let e = r.kill().unwrap();
    assert_eq!(e.outcome, Outcome::Stopped);
    assert_eq!(e.log.unwrap().path, path);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "on stdout\n12 sounds\nBTM-25ZG-0001-"
    );
}

fn old_logs_are_removed_and_a_match_starts_without_one() {
    let dir = scratch("log-many");
    for i in 10..50 {
        std::fs::write(dir.join(format!("btm-200001{i}-000000Z.log")), "").unwrap();
    }
    std::fs::write(dir.join("notes.txt"), "").unwrap();
    let g = guest(scratch("log-many-out"));
    let log = g.spawn(&dir).unwrap().wait().unwrap().log.unwrap();
    assert!(log.path.exists());
    assert!(dir.join("notes.txt").exists());
    assert!(!dir.join("btm-20000130-000000Z.log").exists());
    assert!(dir.join("btm-20000131-000000Z.log").exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), LOGS_KEPT + 1);

    // a btm that can't start leaves no log
    let mut h = host(scratch("log-none"));
    h.btm = "/nonexistent/btm-playtest".into();
    let none = scratch("log-none-logs");
    assert!(h.spawn(&none).is_err());
    assert_eq!(std::fs::read_dir(&none).unwrap().count(), 0);

    let e = g.spawn(&dir.join("notes.txt")).unwrap().wait().unwrap();
    assert_eq!((e.outcome, e.log), (Outcome::Finished, None));
}

fn the_development_knob_appends_arguments() {
    let out = scratch("extra");
    let g = guest(out.clone());
    // SAFETY: the tests run one after another on this thread.
    unsafe { std::env::set_var(EXTRA_ARGS_ENV, " --headless --frames 9 ") };
    let e = g.spawn(&logs()).map(|mut r| r.wait());
    unsafe { std::env::remove_var(EXTRA_ARGS_ENV) };
    assert_eq!(e.unwrap().unwrap().outcome, Outcome::Finished);
    let mut want: Vec<String> = g
        .args()
        .unwrap()
        .into_iter()
        .map(|a| a.into_string().unwrap())
        .collect();
    want.extend(["--headless", "--frames", "9"].map(String::from));
    assert_eq!(argv(&out), want);
}

fn the_version_is_read_from_btm() {
    let v = btm_version(&me()).unwrap();
    assert_eq!(
        (v.version.as_str(), v.commit.as_str(), v.dirty),
        ("0.1.3", "a7e3c43", true)
    );
    assert_eq!(v.label(), "0.1.3 (a7e3c43+dirty)");
    assert_eq!(btm_config_schema(&me()).unwrap().len(), 100_001);
    assert_eq!(btm_mods(&me()).unwrap(), Some("{}\n".into()));
    assert!(btm_mods(Path::new("/nonexistent/btm-playtest")).is_err());
    assert!(btm_takes_own_colors(&me()).unwrap());
    assert!(btm_takes_rejoin(&me()).unwrap());
    assert!(btm_takes_match_options(&me()).unwrap());
    assert!(!btm_takes_watch(&me()).unwrap());
    assert!(btm_takes_own_colors(Path::new("/nonexistent/btm-playtest")).is_err());
    let check = |store: &str| {
        let mods = vec![ModArg {
            digest: "a".repeat(64),
            settings: Vec::new(),
            client_settings: Vec::new(),
        }];
        let store = store.into();
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            c.store(true, Ordering::Relaxed);
        });
        btm_check_mods(&me(), &ModSet { store, mods }, &cancel)
    };
    let began = std::time::Instant::now();
    assert!(check("slow").is_err());
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "killed when cancelled"
    );
    assert_eq!(check("store").unwrap(), "{\"ok\": false}\n");
    assert!(check("silent").is_err());
    assert!(matches!(
        btm_version(Path::new("/nonexistent/btm-playtest")),
        Err(Error::Io(_))
    ));
    let mut h = host(scratch("missing"));
    h.btm = "/nonexistent/btm-playtest".into();
    assert!(matches!(h.spawn(&logs()), Err(Error::Io(_))));
}
