//! Two real lobbies, the real relay and a real btm match, driven through the state machine.
//!
//! Skipped unless BTM_LOBBY_E2E_BTM names btm-playtest, which both lobbies use as a local build. Also set BTM_LOBBY_E2E_GAME (the game directory),
//! BTM_LOBBY_RELAYS=ws://127.0.0.1:7777, BTM_LOBBY_NET=loopback, and BTM_LOBBY_EXTRA_ARGS so that the match
//! ends by itself (for example "--headless --realtime --frames 900").
//! With BTM_LOBBY_E2E_MOD, the path of a mod's manifest whose Lua files lie beside it, the host publishes
//! that mod from a local web server and the match is played with it; btm must be built with mods.
//! Several manifests are separated by commas.
//! With BTM_LOBBY_E2E_COMPUTERS, names from the host's list of AIs separated by commas (for example "Raider,Computer"),
//! a computer player plays with each. BTM_LOBBY_E2E_MAP names a map with enough start positions.
//! With BTM_LOBBY_E2E_BAN, a unit's id such as ARMSOLAR, the host bans that unit.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use btm_lobby::driver::Driver;
use btm_lobby::lobby::bans::BanMsg;
use btm_lobby::lobby::mods::{ModMsg, PromptStage};
use btm_lobby::lobby::{BtmChoice, Connection, GuestPhase, HostPhase, Lobby, Msg, Page, Session};
use btm_lobby::services::{BtmFiles, Services, now};
use btm_lobby::store::{Store, sha256};
use lobby_core::protocol::{Difficulty, MatchOptions, Rgb, SeatKind, Sight};
use lobby_core::{Identity, Settings};
use lobby_net::{Mode, Outcome};

const MATCH_WAIT: u64 = 600;
/// How btm's own AI is shown. A new computer player has it, and there is no list without an AI of a mod.
const OWN_AI: &str = "Computer";

fn player(dir: &Path) -> Driver {
    std::fs::create_dir_all(dir).unwrap();
    let identity = Identity::load_or_create(dir).unwrap();
    let services = Services::new(
        identity.clone(),
        dir.to_path_buf(),
        &dir.join("data"),
        BtmFiles {
            config: Some(dir.join("btm/btm-config.toml")),
            store: Some(Store::at(dir.join("btm/mods"))),
        },
        Mode::from_env(),
    );
    let (lobby, fx) = Lobby::new(
        dir.to_path_buf(),
        Settings::load(dir).unwrap(),
        identity.public_key(),
        now(),
    );
    assert_eq!(lobby.page(), Page::Setup);
    Driver::new(lobby, services, fx)
}

/// Serves the files of `dir` on 127.0.0.1; returns the server's address.
fn serve(dir: PathBuf) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            let mut lines = BufReader::new(conn.try_clone().unwrap()).lines();
            let first = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
            let name = first.split(' ').nth(1).unwrap().rsplit('/').next().unwrap();
            let (status, body) = match std::fs::read(dir.join(name)) {
                Ok(b) => ("200 OK", b),
                Err(_) => ("404 Not Found", Vec::new()),
            };
            let _ = write!(
                conn,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = conn.write_all(&body);
        }
    });
    addr
}

/// The host publishes the mod and puts it in the room, and the guest downloads it from there.
async fn play_with_mod(
    clock: &Clock,
    host: &mut Driver,
    guest: &mut Driver,
    manifest: &Path,
    id: String,
) {
    let addr = serve(manifest.parent().unwrap().to_path_buf());
    let name = manifest.file_name().unwrap().to_str().unwrap();
    let digest = sha256(&std::fs::read(manifest).unwrap());
    host.send(Msg::Mods(ModMsg::OpenPublish));
    host.send(Msg::Mods(ModMsg::PublishId(id)));
    host.send(Msg::Mods(ModMsg::PublishUrl(format!(
        "http://{addr}/1/{name}"
    ))));
    host.send(Msg::Mods(ModMsg::Publish));
    until(clock, host, guest, 30, "the mod is published", |h, _| {
        h.publish_form().is_none() && h.installed_mod(&digest).is_some()
    })
    .await;
    host.send(Msg::Mods(ModMsg::Add(digest)));
    until(
        clock,
        host,
        guest,
        30,
        "the guest misses the mod",
        |_, g| g.can_download_mods(),
    )
    .await;
    assert!(host.lobby().check_start().is_err());
    guest.send(Msg::Mods(ModMsg::Download));
    until(clock, host, guest, 30, "the guest is asked", |_, g| {
        g.mod_prompt()
            .is_some_and(|p| p.stage == PromptStage::Asking)
    })
    .await;
    for m in &guest.lobby().mod_prompt().unwrap().mods {
        eprintln!("prompt: {:?}", m.sources());
    }
    guest.send(Msg::Mods(ModMsg::Confirm));
    until(clock, host, guest, 30, "the guest has the mod", |_, g| {
        g.installed_mod(&digest).is_some() && g.mod_prompt().is_none()
    })
    .await;
}

/// The host adds a computer player for each label, and picks the AI that its list shows so.
async fn play_with_computers(
    clock: &Clock,
    host: &mut Driver,
    guest: &mut Driver,
    labels: &[String],
) {
    until(clock, host, guest, 30, "the host can pick AIs", |h, _| {
        let choices = h.computer_choices();
        let mut of_mods = labels.iter().filter(|l| *l != OWN_AI);
        of_mods.all(|l| choices.iter().any(|c| c.label == *l))
    })
    .await;
    for (slot, label) in (2..).zip(labels) {
        host.send(Msg::AddComputer(slot));
        if label != OWN_AI {
            let mut choices = host.lobby().computer_choices().into_iter();
            let choice = choices.find(|c| c.label == *label).unwrap();
            host.send(Msg::SeatComputer(slot, choice.computer));
        }
    }
    until(clock, host, guest, 30, "both see the AIs", |h, g| {
        [h, g].iter().all(|l| {
            let rows = l.seat_rows();
            let shown = rows.iter().skip(2).map(|r| &r.label);
            shown.eq(labels)
        })
    })
    .await;
}

struct Clock(Instant);

impl Clock {
    fn say(&self, what: &str) {
        eprintln!("[{:7.2}s] {what}", self.0.elapsed().as_secs_f64());
    }
}

async fn until(
    clock: &Clock,
    host: &mut Driver,
    guest: &mut Driver,
    secs: u64,
    what: &str,
    done: impl Fn(&Lobby, &Lobby) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        host.pump();
        guest.pump();
        if done(host.lobby(), guest.lobby()) {
            clock.say(what);
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "timed out waiting for: {what}\nhost: page {:?}, notice {:?}\nguest: page {:?}, notice {:?}\nhost log tail: {:#?}\nguest log tail: {:#?}",
                host.lobby().page(),
                host.lobby().notice(),
                guest.lobby().page(),
                guest.lobby().notice(),
                &host.log[host.log.len().saturating_sub(15)..],
                &guest.log[guest.log.len().saturating_sub(15)..],
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn first_run(d: &mut Driver, name: &str, game: &str) {
    d.send(Msg::FormName(name.into()));
    d.send(Msg::FormGameDir(game.into()));
    d.send(Msg::FinishSetup);
}

fn online(l: &Lobby) -> bool {
    matches!(l.connection(), Connection::Online(_))
}

#[test]
fn two_lobbies_host_join_chat_and_play_a_match() {
    let Ok(btm) = std::env::var("BTM_LOBBY_E2E_BTM") else {
        eprintln!("skipped: set BTM_LOBBY_E2E_BTM to run the end-to-end match");
        return;
    };
    let game = std::env::var("BTM_LOBBY_E2E_GAME").expect("BTM_LOBBY_E2E_GAME: the game directory");
    assert!(
        std::env::var("BTM_LOBBY_RELAYS").is_ok_and(|r| !r.is_empty()),
        "set BTM_LOBBY_RELAYS to the local relay"
    );
    assert_eq!(
        Mode::from_env(),
        Mode::Loopback,
        "set BTM_LOBBY_NET=loopback"
    );
    eprintln!(
        "BTM_LOBBY_EXTRA_ARGS={:?}",
        std::env::var("BTM_LOBBY_EXTRA_ARGS").unwrap_or_default()
    );
    let root: PathBuf = std::env::temp_dir().join(format!("btm-lobby-e2e-{}", std::process::id()));
    eprintln!("config directories under {}", root.display());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let clock = Clock(Instant::now());
        let mut host = player(&root.join("host"));
        let mut guest = player(&root.join("guest"));
        let (hk, gk) = (host.lobby().me(), guest.lobby().me());

        first_run(&mut host, "Hostess", &game);
        first_run(&mut guest, "Guest", &game);
        until(&clock, &mut host, &mut guest, 30, "both online", |h, g| {
            online(h) && online(g)
        })
        .await;
        assert!(root.join("host/settings.toml").exists());
        assert!(root.join("guest/identity.nsec").exists());

        host.send(Msg::OpenHostForm);
        host.send(Msg::HostTitle("e2e match".into()));
        let computers: Vec<String> = std::env::var("BTM_LOBBY_E2E_COMPUTERS")
            .map(|v| v.split(',').map(str::to_string).collect())
            .unwrap_or_default();
        host.send(Msg::HostSeats(2 + computers.len()));
        if let Ok(map) = std::env::var("BTM_LOBBY_E2E_MAP") {
            host.send(Msg::HostMap(map));
        }
        host.send(Msg::HostBtm(BtmChoice::Local));
        host.send(Msg::LocalPath(btm.clone()));
        host.send(Msg::CheckBtm);
        until(
            &clock,
            &mut host,
            &mut guest,
            30,
            "the host checked its local build",
            |h, _| h.local_label().is_some(),
        )
        .await;
        eprintln!("btm {}", host.lobby().local_label().unwrap_or_default());
        host.send(Msg::CreateRoom);
        until(
            &clock,
            &mut host,
            &mut guest,
            30,
            "the host's room is open",
            |h, _| matches!(h.session(), Session::Host(s) if s.phase == HostPhase::Open),
        )
        .await;
        until(
            &clock,
            &mut host,
            &mut guest,
            30,
            "the guest sees the game",
            |_, g| {
                g.games()
                    .iter()
                    .any(|l| l.host == hk && l.content.title == "e2e match")
            },
        )
        .await;
        let listing = guest
            .lobby()
            .games()
            .into_iter()
            .find(|l| l.host == hk)
            .unwrap();
        assert!(listing.content.ask, "the default rule asks strangers");
        guest.send(Msg::Join {
            game: listing.game.clone(),
            host: hk,
        });
        assert!(guest.lobby().join_prompt().is_some(), "a local build is asked for");
        guest.send(Msg::LocalPath(btm.clone()));
        guest.send(Msg::CheckBtm);
        until(
            &clock,
            &mut host,
            &mut guest,
            30,
            "the guest checked its local build",
            |_, g| g.local_label().is_some(),
        )
        .await;
        guest.send(Msg::JoinLocal);
        // two fresh keys aren't friends, so the guest goes on the host's request list
        until(
            &clock,
            &mut host,
            &mut guest,
            60,
            "the guest waits for the host",
            |h, g| {
                matches!(g.session(), Session::Guest(s) if matches!(s.phase, GuestPhase::Waiting { .. }))
                    && h.request_rows().iter().any(|r| r.pubkey == gk)
            },
        )
        .await;
        assert!(
            !host.lobby().seats().iter().any(|s| s.pubkey == Some(gk)),
            "not seated before the host accepts"
        );
        host.send(Msg::AcceptRequest(gk));
        until(
            &clock,
            &mut host,
            &mut guest,
            60,
            "the guest is seated",
            |h, g| {
                matches!(g.session(), Session::Guest(s) if s.phase == GuestPhase::Seated)
                    && h.seats()
                        .iter()
                        .any(|s| s.kind == SeatKind::Human && s.pubkey == Some(gk))
            },
        )
        .await;

        guest.send(Msg::ChatInput("hello from the guest".into()));
        guest.send(Msg::SendChat);
        host.send(Msg::ChatInput("welcome, guest".into()));
        host.send(Msg::SendChat);
        until(
            &clock,
            &mut host,
            &mut guest,
            30,
            "chat both ways",
            |h, g| {
                let has = |l: &Lobby, t: &str| l.chat().iter().any(|c| c.text == t);
                has(h, "hello from the guest") && has(g, "welcome, guest")
            },
        )
        .await;

        guest.send(Msg::SeatColor(1, 4));
        until(
            &clock,
            &mut host,
            &mut guest,
            30,
            "the guest's colour change",
            |h, g| {
                h.seats().get(1).is_some_and(|s| s.color == 4)
                    && g.seats().get(1).is_some_and(|s| s.color == 4)
            },
        )
        .await;
        // the host's btm has answered by now, as it was asked before the room opened
        if host.lobby().takes_own_colors() {
            let green = Rgb([212, 255, 30]);
            guest.send(Msg::OpenColorPicker(1));
            guest.send(Msg::UseColor(green));
            until(&clock, &mut host, &mut guest, 30, "the guest's own colour", |h, g| {
                [h, g].iter().all(|l| l.seats().get(1).is_some_and(|s| s.rgb == Some(green)))
            })
            .await;
            eprintln!("the guest plays in {green}");
        }
        if host.lobby().can_set_options() {
            let options = MatchOptions {
                random_starts: true,
                mapped: true,
                sight: Sight::Circular,
                difficulty: Difficulty::Hard,
                metal: 5000,
                energy: 10_000,
            };
            host.send(Msg::MatchOptions(options));
            until(&clock, &mut host, &mut guest, 30, "the match options", |h, g| {
                [h, g].iter().all(|l| l.room_options() == options)
            })
            .await;
            eprintln!("the match plays with {options:?}");
        }
        if let Ok(m) = std::env::var("BTM_LOBBY_E2E_MOD") {
            for (i, m) in m.split(',').enumerate() {
                let id = format!("e2e-{i}");
                play_with_mod(&clock, &mut host, &mut guest, Path::new(m), id).await;
            }
        }
        if !computers.is_empty() {
            play_with_computers(&clock, &mut host, &mut guest, &computers).await;
        }
        if let Ok(unit) = std::env::var("BTM_LOBBY_E2E_BAN") {
            host.send(Msg::Bans(BanMsg::Open));
            until(&clock, &mut host, &mut guest, 30, "the host reads its units", |h, _| {
                h.unit_list().iter().any(|u| u.id == unit)
            })
            .await;
            host.send(Msg::Bans(BanMsg::Ban(unit.clone(), true)));
            host.send(Msg::Bans(BanMsg::Use));
            until(&clock, &mut host, &mut guest, 30, "the guest can play without it", |_, g| {
                g.banned_units() == [unit.clone()] && g.room_mods_problem().is_none()
            })
            .await;
        }
        until(&clock, &mut host, &mut guest, 30, "the guest can ready up", |_, g| {
            matches!(g.session(), Session::Guest(g) if g.view.is_ready_asked() && g.view.is_mods_ready())
        })
        .await;
        guest.send(Msg::Ready(true));
        until(
            &clock,
            &mut host,
            &mut guest,
            30,
            "the host has the guest's address and that it is ready",
            |h, _| h.check_start().is_ok(),
        )
        .await;
        assert!(host.lobby().btm_warnings().is_empty());
        assert!(guest.lobby().btm_warnings().is_empty());

        host.send(Msg::Start);
        until(
            &clock,
            &mut host,
            &mut guest,
            60,
            "both btms running",
            |h, g| {
                h.btm() == btm_lobby::lobby::BtmState::Running
                    && g.btm() == btm_lobby::lobby::BtmState::Running
            },
        )
        .await;
        until(
            &clock,
            &mut host,
            &mut guest,
            MATCH_WAIT,
            "both btms exited",
            |h, g| h.outcome().is_some() && g.outcome().is_some(),
        )
        .await;

        for (who, d) in [("host", &host), ("guest", &guest)] {
            let f = d.lobby().outcome().unwrap();
            eprintln!(
                "{who}: outcome {:?}, exit code {:?}, \"{}\"\n{who}: lockstep.txt: {:?}",
                f.outcome, f.code, f.text, f.lockstep
            );
            let log = f.log.as_ref().unwrap();
            let text = std::fs::read_to_string(&log.path).unwrap();
            eprintln!(
                "{who}: {} errors, {} warnings, log:\n{text}",
                log.errors, log.warnings
            );
            assert!(text.contains("netplay: "));
            assert_eq!(text.contains("BTM-[hidden]"), who == "host");
        }
        for d in [&host, &guest] {
            let f = d.lobby().outcome().unwrap();
            assert_eq!(f.outcome, Some(Outcome::Finished));
            assert_eq!(f.code, Some(0));
            assert!(f.lockstep.is_some());
        }
        host.send(Msg::CloseOutcome);
        guest.send(Msg::CloseOutcome);
        assert_eq!(host.lobby().page(), Page::Games);
        until(
            &clock,
            &mut host,
            &mut guest,
            30,
            "the closed game leaves the list",
            |_, g| !g.games().iter().any(|l| l.host == hk),
        )
        .await;
    });
}
