//! The lobby state machine without a window or a network: two lobbies wired through an in-memory relay.

use std::collections::HashMap;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::Arc;

use btm_lobby::lobby::{
    BtmState, Connection, Effect, GuestPhase, HostPhase, JOIN_TRIES, JoinRule, Lobby, MapList, Msg,
    NetInfo, Page, Session, Sub, Tab, Trust, VersionCheck, WAIT_MAX, short_npub,
};
use btm_lobby::maps::MapInfo;
use lobby_core::protocol::{Incoming, Listing, ListingState, SeatKind, Side};
use lobby_core::room::DECLINES_MAX;
use lobby_core::{Identity, PublicKey, Settings};
use lobby_net::{BtmVersion, Ended, Outcome, Outside, Role};

const BTM: &str = "/opt/btm/btm-playtest";
const NOW: u64 = 1_800_000_000;

/// A btm whose commit is `commit` seven times.
fn version(commit: char) -> BtmVersion {
    BtmVersion {
        version: "0.1.0".into(),
        commit: commit.to_string().repeat(7),
        dirty: false,
    }
}

fn settings(name: &str) -> Settings {
    Settings {
        name: name.into(),
        btm: Some(BTM.into()),
        game_dir: Some("/games/ta".into()),
        relays: vec!["ws://127.0.0.1:7777".into()],
    }
}

fn net(port: u16) -> NetInfo {
    NetInfo {
        port,
        outside: Outside {
            addr: SocketAddrV4::new([127, 0, 0, 1].into(), port),
            symmetric: false,
            forwarded: false,
        },
        loopback: true,
    }
}

/// An endpoint on the internet, seen from outside at `addr`.
fn internet(addr: &str) -> NetInfo {
    let addr: SocketAddrV4 = addr.parse().unwrap();
    NetInfo {
        port: addr.port(),
        outside: Outside {
            addr,
            symmetric: false,
            forwarded: false,
        },
        loopback: false,
    }
}

/// A lobby that has checked its btm and is online.
fn ready(name: &str, commit: char) -> (Lobby, PublicKey) {
    let pk = Identity::generate().public_key();
    let (mut l, fx) = Lobby::new(PathBuf::from("/cfg").join(name), settings(name), pk, NOW);
    assert!(matches!(fx[0], Effect::CheckBtm(ref p) if p == &PathBuf::from(BTM)));
    l.update(Msg::VersionChecked {
        path: BTM.into(),
        result: Ok(version(commit)),
    });
    l.update(Msg::Connected(Ok(1)));
    assert_eq!(l.page(), Page::Games);
    (l, pk)
}

fn kinds(fx: &[Effect]) -> Vec<&'static str> {
    fx.iter()
        .map(|e| match e {
            Effect::SaveSettings(_) => "save",
            Effect::CheckBtm(_) => "check",
            Effect::Connect(_) => "connect",
            Effect::SetProfile(_) => "profile",
            Effect::FetchFollows => "follows",
            Effect::FetchFollowers => "followers",
            Effect::FetchProfiles(_) => "profiles",
            Effect::Follow(_) => "follow",
            Effect::Unfollow(_) => "unfollow",
            Effect::RelayStatus => "relays",
            Effect::OpenEndpoint { .. } => "open",
            Effect::QueryOutside { .. } => "outside",
            Effect::CloseEndpoint { .. } => "close",
            Effect::Send(_) => "send",
            Effect::HostListing { .. } => "host-listing",
            Effect::UpdateListing(_) => "update-listing",
            Effect::CloseListing => "close-listing",
            Effect::StartHost { .. } => "start-host",
            Effect::StartGuest { .. } => "start-guest",
            Effect::WaitBtm => "wait",
            Effect::KillBtm => "kill",
            Effect::Copy(_) => "copy",
            Effect::LoadMaps(_) => "maps",
        })
        .collect()
}

fn token_of(fx: &[Effect]) -> u64 {
    fx.iter()
        .find_map(|e| match e {
            Effect::OpenEndpoint { token, .. } => Some(*token),
            _ => None,
        })
        .expect("an OpenEndpoint")
}

/// Two lobbies and a relay that delivers every `Send` and listing at once.
struct World {
    lobbies: HashMap<PublicKey, Lobby>,
    /// Effects other than relay writes, per lobby, oldest first.
    effects: HashMap<PublicKey, Vec<Effect>>,
    listing: Option<(String, PublicKey, u64)>,
    clock: u64,
}

impl World {
    fn new(lobbies: Vec<(Lobby, PublicKey)>) -> Self {
        Self {
            effects: lobbies.iter().map(|(_, pk)| (*pk, Vec::new())).collect(),
            lobbies: lobbies.into_iter().map(|(l, pk)| (pk, l)).collect(),
            listing: None,
            clock: NOW,
        }
    }

    fn add(&mut self, lobby: Lobby, pk: PublicKey) {
        self.lobbies.insert(pk, lobby);
        self.effects.insert(pk, Vec::new());
    }

    fn get(&self, pk: &PublicKey) -> &Lobby {
        &self.lobbies[pk]
    }

    /// Gives one lobby a message and delivers everything that follows from it.
    fn send(&mut self, to: PublicKey, msg: Msg) {
        let mut queue = vec![(to, msg)];
        while let Some((pk, msg)) = queue.pop() {
            let fx = self.lobbies.get_mut(&pk).unwrap().update(msg);
            for e in fx {
                match e {
                    Effect::Send(out) => {
                        for o in out {
                            for r in o.to {
                                if self.lobbies.contains_key(&r) {
                                    queue.insert(
                                        0,
                                        (
                                            r,
                                            Msg::Incoming(Incoming {
                                                sender: pk,
                                                created_at: self.clock,
                                                message: o.message.clone(),
                                            }),
                                        ),
                                    );
                                }
                            }
                        }
                        self.effects
                            .get_mut(&pk)
                            .unwrap()
                            .push(Effect::Send(Vec::new()));
                    }
                    Effect::HostListing { game, content } => {
                        self.listing = Some((game.clone(), pk, 0));
                        self.publish(pk, game.clone(), content.clone(), &mut queue);
                        self.effects
                            .get_mut(&pk)
                            .unwrap()
                            .push(Effect::HostListing { game, content });
                    }
                    Effect::UpdateListing(content) => {
                        if let Some((game, host, _)) = self.listing.clone() {
                            self.publish(host, game, content.clone(), &mut queue);
                        }
                        self.effects
                            .get_mut(&pk)
                            .unwrap()
                            .push(Effect::UpdateListing(content));
                    }
                    other => self.effects.get_mut(&pk).unwrap().push(other),
                }
            }
        }
    }

    fn publish(
        &mut self,
        host: PublicKey,
        game: String,
        content: lobby_core::protocol::ListingContent,
        queue: &mut Vec<(PublicKey, Msg)>,
    ) {
        self.clock += 1;
        let listing = Listing {
            game,
            host,
            created_at: self.clock,
            expires_at: Some(self.clock + 120),
            content,
        };
        for pk in self.lobbies.keys() {
            queue.insert(0, (*pk, Msg::Listing(listing.clone())));
        }
    }

    fn take(&mut self, pk: &PublicKey) -> Vec<Effect> {
        std::mem::take(self.effects.get_mut(pk).unwrap())
    }
}

/// A host with an open room and a seated guest.
fn seated() -> (World, PublicKey, PublicKey) {
    seated_on(net(40000), net(50000))
}

fn seated_on(host_net: NetInfo, guest_net: NetInfo) -> (World, PublicKey, PublicKey) {
    let (host, hk) = ready("Hostess", 'a');
    let (guest, gk) = ready("Guest", 'a');
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    w.send(hk, Msg::OpenHostForm);
    w.send(hk, Msg::HostSeats(3));
    w.send(hk, Msg::CreateRoom);
    let fx = w.take(&hk);
    assert!(matches!(
        fx[..],
        [Effect::OpenEndpoint {
            role: Role::Host,
            ..
        }]
    ));
    let token = token_of(&fx);
    assert_eq!(w.get(&hk).page(), Page::Room);
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(host_net),
        },
    );
    assert_eq!(kinds(&w.take(&hk)), ["host-listing"]);

    let games = w.get(&gk).games();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].host, hk);
    assert!(w.get(&gk).can_join(&games[0]));
    assert!(!w.get(&hk).can_join(&games[0]), "not one's own game");
    w.send(
        gk,
        Msg::Join {
            game: games[0].game.clone(),
            host: hk,
        },
    );
    let fx = w.take(&gk);
    assert!(matches!(
        fx[..],
        [Effect::OpenEndpoint {
            role: Role::Guest,
            ..
        }]
    ));
    w.send(
        gk,
        Msg::Discovered {
            token: token_of(&fx),
            result: Ok(guest_net),
        },
    );
    match w.get(&gk).session() {
        Session::Guest(g) => assert_eq!(g.phase, GuestPhase::Waiting { since: NOW }),
        s => panic!("{s:?}"),
    }
    let requests = w.get(&hk).request_rows();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].pubkey, gk);
    w.send(hk, Msg::AcceptRequest(gk));
    match w.get(&gk).session() {
        Session::Guest(g) => assert_eq!(g.phase, GuestPhase::Seated),
        s => panic!("{s:?}"),
    }
    assert!(w.get(&hk).request_rows().is_empty());
    w.take(&hk);
    w.take(&gk);
    (w, hk, gk)
}

#[test]
fn first_run_needs_a_name_a_checked_btm_and_a_game_directory() {
    let pk = Identity::generate().public_key();
    let (mut l, fx) = Lobby::new("/cfg".into(), Settings::default(), pk, NOW);
    assert!(fx.is_empty());
    assert_eq!(l.page(), Page::Setup);
    assert!(l.npub().starts_with("npub1"));
    assert_eq!(kinds(&l.update(Msg::CopyNpub)), ["copy"]);

    l.update(Msg::FormName("  A very long name  ".into()));
    l.update(Msg::FormBtm(BTM.into()));
    assert!(l.update(Msg::FinishSetup).is_empty());
    assert_eq!(l.page(), Page::Setup);
    assert!(l.notice().is_some());

    l.update(Msg::FormGameDir("/games/ta".into()));
    assert!(l.update(Msg::FinishSetup).is_empty(), "btm not checked yet");
    assert_eq!(kinds(&l.update(Msg::CheckBtm)), ["check"]);
    assert!(matches!(l.version(), VersionCheck::Checking(_)));
    l.update(Msg::VersionChecked {
        path: BTM.into(),
        result: Err("cannot start".into()),
    });
    assert!(!l.form_btm_ok());
    l.update(Msg::VersionChecked {
        path: BTM.into(),
        result: Ok(version('a')),
    });
    assert!(l.form_btm_ok());

    let fx = l.update(Msg::FinishSetup);
    assert_eq!(kinds(&fx), ["save", "connect", "maps"]);
    match &fx[0] {
        Effect::SaveSettings(s) => {
            assert_eq!(s.name, "A very long");
            assert!(s.is_complete());
        }
        e => panic!("{e:?}"),
    }
    assert_eq!(l.page(), Page::Games);
    assert_eq!(l.connection(), &Connection::Connecting);
    assert_eq!(l.subscriptions(), [Sub::Tick]);

    assert_eq!(
        kinds(&l.update(Msg::Connected(Ok(7)))),
        ["profile", "follows", "followers", "relays"]
    );
    assert_eq!(
        l.subscriptions(),
        [Sub::Tick, Sub::Listings(7), Sub::Messages(7)]
    );
    assert_eq!(l.btm_label().as_deref(), Some("0.1.0 (aaaaaaa)"));
}

fn punch_list(host_net: NetInfo, guest_net: NetInfo) -> Vec<std::net::SocketAddr> {
    let (mut w, hk, _) = seated_on(host_net, guest_net);
    w.send(hk, Msg::Start);
    w.take(&hk)
        .into_iter()
        .find_map(|e| match e {
            Effect::StartHost { punch, .. } => Some(punch),
            _ => None,
        })
        .expect("a StartHost")
}

#[test]
fn on_the_internet_the_host_punches_only_to_public_addresses() {
    let host = || internet("93.184.216.34:40000");
    assert_eq!(
        punch_list(host(), internet("8.8.4.4:50000")),
        ["8.8.4.4:50000".parse().unwrap()]
    );
    for private in [
        "127.0.0.1:50000",
        "192.168.1.20:50000",
        "10.1.2.3:50000",
        "169.254.0.9:50000",
        "100.64.1.1:50000",
        "203.0.113.9:50000",
    ] {
        assert!(
            punch_list(host(), internet(private)).is_empty(),
            "{private}"
        );
    }
}

#[test]
fn a_guest_without_a_usable_address_does_not_ask() {
    let (host, hk) = ready("Hostess", 'a');
    let (guest, gk) = ready("Guest", 'a');
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    w.send(hk, Msg::OpenHostForm);
    w.send(hk, Msg::CreateRoom);
    let token = token_of(&w.take(&hk));
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(net(40000)),
        },
    );
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(0)),
        },
    );
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(w.get(&gk).notice().unwrap().contains("network address"));
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);
}

#[test]
fn the_host_drops_a_guest_past_its_burst_until_time_passes() {
    let (mut w, hk, gk) = seated();
    let say = |w: &mut World, n: u32| {
        w.send(gk, Msg::ChatInput(format!("spam {n}")));
        w.send(gk, Msg::SendChat);
    };
    for n in 0..20 {
        say(&mut w, n);
    }
    let heard = |w: &World| w.get(&hk).chat().len() as u32;
    assert_eq!(
        heard(&w),
        lobby_core::room::SENDER_BURST - 2,
        "the join and the addr took one each"
    );
    say(&mut w, 20);
    assert_eq!(heard(&w), lobby_core::room::SENDER_BURST - 2);
    w.send(hk, Msg::Tick(NOW + 3));
    for n in 21..30 {
        say(&mut w, n);
    }
    assert_eq!(heard(&w), lobby_core::room::SENDER_BURST + 1);
}

fn invite_of(w: &World, pk: &PublicKey) -> Option<String> {
    match w.get(pk).session() {
        Session::Guest(g) => g.view.invite().map(str::to_string),
        _ => None,
    }
}

#[test]
fn a_kick_gives_the_guests_left_a_new_invite() {
    let (mut w, hk, gk) = seated();
    let (other, ok) = ready("Other", 'a');
    w.add(other, ok);
    let listing = w.get(&gk).games()[0].clone();
    w.send(ok, Msg::Listing(listing.clone()));
    w.send(
        ok,
        Msg::Join {
            game: listing.game.clone(),
            host: hk,
        },
    );
    let token = token_of(&w.take(&ok));
    w.send(
        ok,
        Msg::Discovered {
            token,
            result: Ok(net(50001)),
        },
    );
    w.send(hk, Msg::AcceptRequest(ok));
    let old = invite_of(&w, &ok).expect("seated");
    assert_eq!(invite_of(&w, &gk).as_deref(), Some(old.as_str()));

    w.send(hk, Msg::Kick(gk));
    assert!(matches!(w.get(&gk).session(), Session::None));
    let new = invite_of(&w, &ok).unwrap();
    assert_ne!(new, old);
    w.take(&hk);
    w.take(&ok);

    w.send(hk, Msg::Start);
    let launch = w
        .take(&hk)
        .into_iter()
        .find_map(|e| match e {
            Effect::StartHost { launch, .. } => Some(launch),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        lobby_net::invite_code(&net(40000).outside, &launch.secret),
        new,
        "the host's btm gets the new secret"
    );
    w.send(hk, Msg::BtmStarted(Ok(())));
    match &w.take(&ok)[..] {
        [Effect::StartGuest { launch, .. }] => assert_eq!(launch.invite, new),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_seated_guest_gets_the_invite_for_the_hosts_new_address() {
    let (mut w, hk, gk) = seated();
    let old = invite_of(&w, &gk).unwrap();
    let token = match w.get(&hk).session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    let moved = Outside {
        addr: SocketAddrV4::new([127, 0, 0, 1].into(), 40001),
        symmetric: false,
        forwarded: false,
    };
    w.send(
        hk,
        Msg::Outside {
            token,
            outside: Some(moved),
        },
    );
    assert_ne!(invite_of(&w, &gk).unwrap(), old);
    assert_eq!(kinds(&w.take(&hk)), ["send"]);
    w.send(
        hk,
        Msg::Outside {
            token,
            outside: Some(moved),
        },
    );
    assert!(w.take(&hk).is_empty(), "the same address sends nothing");
}

#[test]
fn a_complete_install_checks_btm_and_connects_at_once() {
    let pk = Identity::generate().public_key();
    let (l, fx) = Lobby::new("/cfg".into(), settings("x"), pk, NOW);
    assert_eq!(l.page(), Page::Games);
    assert_eq!(kinds(&fx), ["check", "connect", "maps"]);
    assert!(matches!(&fx[2], Effect::LoadMaps(d) if d == &PathBuf::from("/games/ta")));
}

fn map(name: &str) -> MapInfo {
    MapInfo {
        name: name.into(),
        title: None,
        description: String::new(),
        players: "2, 4".into(),
        size: "8 x 8".into(),
        planet: String::new(),
        wind: None,
        tidal: None,
        gravity: None,
        picture: None,
    }
}

fn maps_loaded(names: &[&str]) -> Msg {
    Msg::MapsLoaded {
        dir: "/games/ta".into(),
        result: Ok(Arc::new(names.iter().map(|n| map(n)).collect())),
    }
}

#[test]
fn the_map_picker_sets_the_host_forms_map() {
    let (mut l, _) = ready("Hostess", 'a');
    l.update(Msg::MapsLoaded {
        dir: "/games/other".into(),
        result: Ok(Arc::new(vec![map("Elsewhere")])),
    });
    assert!(
        matches!(l.maps(), MapList::Loading(_)),
        "not this game directory's"
    );
    l.update(maps_loaded(&["Acid Pools", "Lava Run"]));
    assert_eq!(l.map_list().len(), 2);

    l.update(Msg::OpenHostForm);
    assert_eq!(
        l.host_form().unwrap().map,
        "Acid Pools",
        "the first map when the default isn't there"
    );
    l.update(Msg::OpenMapPicker);
    assert_eq!(
        l.map_picker().unwrap().picked.as_deref(),
        Some("Acid Pools")
    );
    l.update(Msg::MapFilter("lava".into()));
    l.update(Msg::PickMap("Lava Run".into()));
    assert!(l.update(Msg::UseMap).is_empty());
    assert!(l.map_picker().is_none());
    assert_eq!(l.host_form().unwrap().map, "Lava Run");

    l.update(Msg::OpenMapPicker);
    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenHostForm);
    assert!(
        l.map_picker().is_none(),
        "closing the form closes the picker"
    );
}

#[test]
fn the_map_picker_changes_the_rooms_map() {
    let (mut w, hk, gk) = seated();
    w.send(hk, maps_loaded(&["Lava Run", "Painted Desert"]));
    w.send(gk, Msg::OpenMapPicker);
    assert!(
        w.get(&gk).map_picker().is_none(),
        "a guest doesn't set the map"
    );

    w.send(hk, Msg::OpenMapPicker);
    assert_eq!(
        w.get(&hk).map_picker().unwrap().picked.as_deref(),
        Some("Painted Desert")
    );
    w.send(hk, Msg::PickMap("Lava Run".into()));
    w.send(hk, Msg::UseMap);
    assert!(w.get(&hk).map_picker().is_none());
    assert_eq!(w.get(&gk).room_map(), "Lava Run");
    assert_eq!(w.get(&gk).games()[0].content.map, "Lava Run");
}

#[test]
fn a_new_game_directory_reads_its_maps() {
    let (mut l, _) = ready("x", 'a');
    l.update(maps_loaded(&["Lava Run"]));
    l.update(Msg::Tab(Tab::Settings));
    l.update(Msg::FormName("y".into()));
    assert!(!kinds(&l.update(Msg::SaveSettings)).contains(&"maps"));
    l.update(Msg::FormGameDir("/games/new".into()));
    let fx = l.update(Msg::SaveSettings);
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::LoadMaps(d) if d == &PathBuf::from("/games/new")))
    );
    assert!(l.map_list().is_empty());
    assert!(l.update(Msg::ReloadMaps).is_empty(), "already reading them");
}

#[test]
fn a_map_the_room_cant_carry_is_not_used() {
    let (mut l, _) = ready("Hostess", 'a');
    let long = "L".repeat(lobby_core::protocol::MAP_MAX + 1);
    l.update(maps_loaded(&[&long, "Lava Run"]));
    l.update(Msg::OpenHostForm);
    assert_eq!(
        l.host_form().unwrap().map,
        "Lava Run",
        "the first usable map"
    );
    l.update(Msg::OpenMapPicker);
    l.update(Msg::PickMap(long.clone()));
    assert!(l.update(Msg::UseMap).is_empty());
    assert_eq!(l.host_form().unwrap().map, "Lava Run");
    assert!(l.map_picker().is_some(), "the picker stays open");
    assert!(l.notice().is_some());
}

#[test]
fn failed_maps_can_be_read_again() {
    let (mut l, _) = ready("x", 'a');
    l.update(Msg::MapsLoaded {
        dir: "/games/ta".into(),
        result: Err("not mounted".into()),
    });
    assert!(matches!(l.maps(), MapList::Failed(..)));
    assert_eq!(kinds(&l.update(Msg::ReloadMaps)), ["maps"]);
    l.update(Msg::MapsLoaded {
        dir: "/games/ta".into(),
        result: Err("not mounted".into()),
    });
    l.update(Msg::Tab(Tab::Settings));
    assert!(
        kinds(&l.update(Msg::SaveSettings)).contains(&"maps"),
        "the same directory, read again"
    );
}

#[test]
fn host_and_guest_chat_change_seats_and_launch_in_order() {
    let (mut w, hk, gk) = seated();
    let room_seats = |w: &World| w.get(&hk).seats().to_vec();
    assert_eq!(room_seats(&w)[1].pubkey, Some(gk));
    assert_eq!(w.get(&gk).seats(), room_seats(&w).as_slice());
    assert!(w.get(&hk).btm_warnings().is_empty());

    w.send(gk, Msg::ChatInput("hello host".into()));
    w.send(gk, Msg::SendChat);
    w.send(hk, Msg::ChatInput("hi guest".into()));
    w.send(hk, Msg::SendChat);
    let lines = |l: &Lobby| {
        l.chat()
            .into_iter()
            .map(|c| format!("{}: {}", l.name_of(&c.from), c.text))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        lines(w.get(&hk)),
        ["Guest: hello host", "Hostess: hi guest"]
    );
    assert_eq!(lines(w.get(&gk)), lines(w.get(&hk)));

    w.send(gk, Msg::SeatColor(1, 7));
    w.send(gk, Msg::SeatTeam(1, 2));
    w.send(gk, Msg::SeatSide(1, Side::Arm));
    let s = &room_seats(&w)[1];
    assert_eq!((s.color, s.team, s.side), (7, 2, Side::Arm));
    w.send(gk, Msg::SeatColor(0, 5));
    assert_eq!(
        room_seats(&w)[0].color,
        0,
        "a guest changes only its own seat"
    );

    w.send(hk, Msg::AddComputer(2));
    assert_eq!(room_seats(&w)[2].kind, SeatKind::Ai);
    assert_eq!(w.get(&gk).seats()[2].kind, SeatKind::Ai);
    w.send(hk, Msg::RemoveComputer(2));
    w.send(hk, Msg::MapDraft("Lava Run".into()));
    w.send(hk, Msg::ApplyMap);
    w.send(hk, Msg::CommanderDeath(false));
    assert_eq!(w.get(&gk).room_map(), "Lava Run");
    assert!(!w.get(&gk).room_commander_death());
    let latest = w.get(&gk).games();
    assert_eq!(latest[0].content.map, "Lava Run");
    w.take(&hk);
    w.take(&gk);

    assert_eq!(w.get(&hk).check_start(), Ok(()));
    w.send(hk, Msg::Start);
    let fx = w.take(&hk);
    assert_eq!(kinds(&fx), ["send", "update-listing", "start-host"]);
    match &fx[1] {
        Effect::UpdateListing(c) => assert_eq!(c.state, ListingState::Started),
        e => panic!("{e:?}"),
    }
    let (launch, punch) = match &fx[2] {
        Effect::StartHost { launch, punch, .. } => (launch.clone(), punch.clone()),
        e => panic!("{e:?}"),
    };
    assert_eq!(punch, ["127.0.0.1:50000".parse().unwrap()]);
    assert_eq!(launch.port, 40000);
    assert_eq!(launch.advertise.to_string(), "127.0.0.1");
    assert_eq!(launch.seats.len(), 2, "open seats are dropped");
    assert_eq!(launch.seats[1].color, 7);
    assert_eq!(launch.map, "Lava Run");
    assert!(!launch.commander_death);
    assert_eq!(launch.name, "Hostess");
    assert_eq!(
        launch.net_out,
        PathBuf::from("/cfg/Hostess/runs").join(w.get(&gk).games()[0].game.clone())
    );
    assert!(launch.args().is_ok());
    assert_eq!(w.get(&hk).page(), Page::Match);
    assert_eq!(w.get(&hk).btm(), BtmState::Starting);
    assert!(
        w.take(&gk).is_empty(),
        "no launch before the host's btm runs"
    );

    w.send(hk, Msg::BtmStarted(Ok(())));
    assert_eq!(kinds(&w.take(&hk)), ["send", "wait"]);
    let fx = w.take(&gk);
    let guest_launch = match &fx[..] {
        [Effect::StartGuest { launch, .. }] => launch.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(guest_launch.slot, 1);
    assert_eq!(guest_launch.port, 50000);
    assert!(guest_launch.invite.starts_with("BTM-"));
    assert_eq!(w.get(&gk).page(), Page::Match);

    w.send(gk, Msg::BtmStarted(Ok(())));
    assert_eq!(kinds(&w.take(&gk)), ["wait"]);

    let ended = |outcome, code| Ended {
        outcome,
        code,
        lockstep: Some("lockstep: decided at tick 900\n".into()),
    };
    w.send(gk, Msg::BtmEnded(Ok(ended(Outcome::Finished, Some(0)))));
    assert!(
        !kinds(&w.take(&gk)).contains(&"send"),
        "a guest that played tells nobody"
    );
    assert!(w.take(&hk).is_empty());
    let f = w.get(&gk).outcome().unwrap();
    assert_eq!(f.outcome, Some(Outcome::Finished));
    assert_eq!(
        f.lockstep.as_deref(),
        Some("lockstep: decided at tick 900\n")
    );
    assert_eq!(w.get(&gk).page(), Page::Outcome);

    w.send(hk, Msg::BtmEnded(Ok(ended(Outcome::Finished, Some(0)))));
    assert_eq!(kinds(&w.take(&hk)), ["send", "close-listing", "close"]);
    assert_eq!(w.get(&hk).page(), Page::Outcome);
    assert!(matches!(w.get(&hk).session(), Session::None));
    w.send(hk, Msg::CloseOutcome);
    assert_eq!(w.get(&hk).page(), Page::Games);
}

#[test]
fn a_guest_whose_btm_never_joined_makes_the_host_stop_its_btm() {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&hk);
    w.take(&gk);
    w.send(
        gk,
        Msg::BtmEnded(Ok(Ended {
            outcome: Outcome::NeverStarted,
            code: Some(2),
            lockstep: None,
        })),
    );
    assert!(kinds(&w.take(&gk)).contains(&"send"));
    // the only guest gone, no `room` is sent; the listing still shows the empty seat
    assert_eq!(kinds(&w.take(&hk)), ["update-listing", "kill"]);
    w.send(
        hk,
        Msg::BtmEnded(Ok(Ended {
            outcome: Outcome::Stopped,
            code: None,
            lockstep: None,
        })),
    );
    assert_eq!(
        w.get(&hk).outcome().unwrap().outcome,
        Some(Outcome::Stopped)
    );
}

#[test]
fn a_guest_whose_btm_fails_to_start_leaves() {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.take(&hk);
    w.take(&gk);
    w.send(gk, Msg::BtmStarted(Err("cannot start btm".into())));
    assert!(
        w.get(&gk)
            .outcome()
            .unwrap()
            .text
            .contains("cannot start btm")
    );
    assert_eq!(kinds(&w.take(&hk)), ["update-listing", "kill"]);
}

#[test]
fn the_host_cancels_and_a_kill_during_start_is_kept() {
    let (mut w, hk, _gk) = seated();
    w.send(hk, Msg::Start);
    w.take(&hk);
    w.send(hk, Msg::StopBtm);
    assert_eq!(kinds(&w.take(&hk)), ["kill"]);
    w.send(hk, Msg::BtmStarted(Ok(())));
    assert_eq!(
        kinds(&w.take(&hk)),
        ["wait", "kill"],
        "no launch after a cancel"
    );
}

#[test]
fn leaving_and_closing_a_room() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::Leave);
    assert_eq!(kinds(&w.take(&gk)), ["send", "close"]);
    assert_eq!(w.get(&gk).page(), Page::Games);
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);

    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Leave);
    assert_eq!(kinds(&w.take(&hk)), ["send", "close-listing", "close"]);
    assert_eq!(w.get(&gk).page(), Page::Games);
    assert_eq!(w.get(&gk).notice(), Some("The host closed the room."));
    assert_eq!(kinds(&w.take(&gk)), ["close"]);
}

#[test]
fn a_kicked_guest_is_sent_back_and_refused_after() {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Kick(gk));
    assert_eq!(w.get(&gk).page(), Page::Games);
    assert!(w.get(&gk).notice().unwrap().contains("removed"));
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);
    let game = w.get(&gk).games()[0].game.clone();
    w.take(&gk);
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50001)),
        },
    );
    assert!(w.get(&gk).notice().unwrap().contains("refused"));
    assert!(matches!(w.get(&gk).session(), Session::None));
}

#[test]
fn btm_versions_that_differ_are_warned_about_on_both_sides() {
    let (host, hk) = ready("Hostess", 'a');
    let (guest, gk) = ready("Guest", 'b');
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    w.send(hk, Msg::OpenHostForm);
    w.send(hk, Msg::CreateRoom);
    let token = token_of(&w.take(&hk));
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(net(40000)),
        },
    );
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50000)),
        },
    );
    assert_eq!(
        w.get(&gk).btm_warnings(),
        ["The host has btm 0.1.0 (aaaaaaa), not 0.1.0 (bbbbbbb): the match may not start."]
    );
    assert!(
        matches!(w.get(&gk).session(), Session::Guest(_)),
        "a warning, not a refusal"
    );
    w.send(hk, Msg::AcceptRequest(gk));
    assert_eq!(
        w.get(&hk).btm_warnings(),
        ["Guest has btm 0.1.0 (bbbbbbb), not 0.1.0 (aaaaaaa): the match may not start."]
    );
}

#[test]
fn a_late_discovery_after_leaving_closes_its_endpoint() {
    let (mut host, _) = ready("Hostess", 'a');
    host.update(Msg::OpenHostForm);
    let token = token_of(&host.update(Msg::CreateRoom));
    assert_eq!(
        host.room_status().as_deref(),
        Some("Setting up the network…")
    );
    assert!(matches!(
        host.update(Msg::Leave)[..],
        [Effect::CloseEndpoint { token: t }] if t == token
    ));
    let fx = host.update(Msg::Discovered {
        token,
        result: Ok(net(40000)),
    });
    assert!(matches!(fx[..], [Effect::CloseEndpoint { token: t }] if t == token));
    assert!(matches!(host.session(), Session::None));
}

#[test]
fn a_failed_discovery_goes_back_with_a_notice() {
    let (mut host, _) = ready("Hostess", 'a');
    host.update(Msg::OpenHostForm);
    let token = token_of(&host.update(Msg::CreateRoom));
    let fx = host.update(Msg::Discovered {
        token,
        result: Err("no STUN server answered".into()),
    });
    assert_eq!(kinds(&fx), ["close"]);
    assert_eq!(host.page(), Page::Games);
    assert!(host.notice().unwrap().contains("no STUN server answered"));
}

#[test]
fn a_silent_host_gets_the_join_again_then_is_given_up() {
    let (host, hk) = ready("Hostess", 'a');
    let (mut guest, _) = ready("Guest", 'a');
    let mut w = World::new(vec![(host, hk)]);
    w.send(hk, Msg::OpenHostForm);
    let token = token_of(&{
        w.send(hk, Msg::CreateRoom);
        w.take(&hk)
    });
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(net(40000)),
        },
    );
    let (game, content) = match &w.take(&hk)[..] {
        [Effect::HostListing { game, content }] => (game.clone(), content.clone()),
        other => panic!("{other:?}"),
    };
    guest.update(Msg::Listing(Listing {
        game: game.clone(),
        host: hk,
        created_at: NOW,
        expires_at: Some(NOW + 120),
        content,
    }));
    let token = token_of(&guest.update(Msg::Join { game, host: hk }));
    assert_eq!(
        kinds(&guest.update(Msg::Discovered {
            token,
            result: Ok(net(50000)),
        })),
        ["send"]
    );
    let mut joins = 1;
    let mut t = NOW;
    while matches!(guest.session(), Session::Guest(_)) {
        t += 1;
        let fx = guest.update(Msg::Tick(t));
        joins += fx
            .iter()
            .filter(|e| matches!(e, Effect::Send(o) if matches!(o[0].message.body, lobby_core::protocol::Body::Join { .. })))
            .count();
        assert!(t < NOW + 100);
    }
    assert_eq!(joins, JOIN_TRIES as usize);
    assert_eq!(guest.notice(), Some("The host didn't answer."));
}

#[test]
fn outside_address_changes_reach_the_host() {
    let (mut w, hk, gk) = seated();
    let token = match w.get(&gk).session() {
        Session::Guest(g) => g.token,
        _ => unreachable!(),
    };
    let moved = net(50999).outside;
    w.send(
        gk,
        Msg::Outside {
            token,
            outside: Some(moved),
        },
    );
    match w.get(&hk).session() {
        Session::Host(h) => {
            let room = h.room.as_ref().unwrap();
            assert_eq!(
                room.guest(&gk).unwrap().addr.as_deref(),
                Some("127.0.0.1:50999")
            );
            assert_eq!(h.phase, HostPhase::Open);
        }
        _ => unreachable!(),
    }
    let mut t = NOW;
    let mut asked = false;
    for _ in 0..10 {
        t += 1;
        let fx = w.lobbies.get_mut(&gk).unwrap().update(Msg::Tick(t));
        asked |= kinds(&fx).contains(&"outside");
    }
    assert!(
        asked,
        "the guest asks its endpoint for its address now and then"
    );
}

#[test]
fn friends_following_and_followers() {
    let (mut l, me) = ready("Me", 'a');
    assert_eq!(kinds(&l.update(Msg::Tab(Tab::Friends))), ["followers"]);
    assert_eq!(l.page(), Page::Friends);
    l.update(Msg::FriendInput("npub1nope".into()));
    assert!(l.update(Msg::Follow).is_empty());
    assert!(l.notice().is_some());
    l.update(Msg::FriendInput(lobby_core::identity::npub(&me)));
    assert!(l.update(Msg::Follow).is_empty(), "not oneself");

    let friend = Identity::generate().public_key();
    let followed = Identity::generate().public_key();
    let follower = Identity::generate().public_key();
    let stranger = Identity::generate().public_key();
    l.update(Msg::FriendInput(format!(
        " {} ",
        lobby_core::identity::npub(&friend)
    )));
    assert!(matches!(l.update(Msg::Follow)[..], [Effect::Follow(pk)] if pk == friend));
    assert_eq!(l.friend_input(), "");
    assert_eq!(kinds(&l.update(Msg::Followed(Ok(())))), ["follows"]);
    assert_eq!(
        kinds(&l.update(Msg::Follows(Ok(vec![friend, followed])))),
        ["profiles"]
    );
    l.update(Msg::Profiles(HashMap::from([(
        friend,
        lobby_core::client::Profile {
            pubkey: friend,
            name: Some("Buddy".into()),
            picture: None,
        },
    )])));
    assert_eq!(l.profile_name(&friend), Some("Buddy"));

    let fx = l.update(Msg::Followers(Ok(vec![me, friend, follower])));
    assert!(
        matches!(&fx[..], [Effect::FetchProfiles(keys)] if keys == &[follower]),
        "only names not known yet: {fx:?}"
    );
    assert_eq!(l.followers(), [friend, follower], "never oneself");
    assert!(l.follows_me(&follower));
    assert!(!l.follows_me(&followed));
    assert!(l.is_friend(&friend));
    assert!(!l.is_friend(&followed) && l.is_following(&followed));
    assert!(!l.is_friend(&follower) && !l.is_following(&follower));
    assert_eq!(l.friends(), [friend]);
    assert_eq!(l.following_only(), [followed]);
    assert_eq!(l.followers_only(), [follower]);

    assert!(
        matches!(l.update(Msg::FollowBack(follower))[..], [Effect::Follow(pk)] if pk == follower)
    );
    assert!(matches!(l.update(Msg::Unfollow(friend))[..], [Effect::Unfollow(pk)] if pk == friend));
    assert!(
        l.update(Msg::Followers(Ok(vec![friend]))).is_empty(),
        "names already known"
    );
    assert!(
        l.followers_only().is_empty(),
        "unfollows show up on a refetch"
    );

    l.update(Msg::Tab(Tab::Games));
    assert_eq!(kinds(&l.update(Msg::Tab(Tab::Friends))), ["followers"]);
    l.update(Msg::Connected(Err("down".into())));
    assert!(l.update(Msg::Tab(Tab::Friends)).is_empty(), "offline");

    let listing = |host, created_at| Listing {
        game: format!("{created_at:016x}"),
        host,
        created_at,
        expires_at: Some(NOW + 120),
        content: lobby_core::protocol::ListingContent {
            title: "t".into(),
            map: "m".into(),
            commander_death: true,
            ask: false,
            btm: "0.1.0 (aaaaaaa)".into(),
            seats: vec![],
            state: ListingState::Open,
        },
    };
    l.update(Msg::Listing(listing(stranger, NOW + 5)));
    l.update(Msg::Listing(listing(followed, NOW + 3)));
    l.update(Msg::Listing(listing(follower, NOW + 4)));
    l.update(Msg::Listing(listing(friend, NOW)));
    let hosts: Vec<_> = l.games().iter().map(|g| g.host).collect();
    assert_eq!(hosts, [friend, followed, stranger, follower]);

    assert_eq!(l.trust(&friend), Some(Trust::Friend));
    assert_eq!(l.trust(&followed), Some(Trust::Following));
    assert_eq!(l.trust(&stranger), None);
    assert_eq!(l.trust(&follower), None);
    let mut posing = listing(stranger, NOW + 6);
    posing.content.seats = vec![lobby_core::protocol::Seat {
        slot: 0,
        kind: SeatKind::Human,
        name: Some("Buddy".into()),
        pubkey: Some(stranger),
        side: Side::Arm,
        color: 0,
        team: 0,
    }];
    assert_eq!(l.host_label(&posing), short_npub(&stranger));
    assert_eq!(l.host_label(&listing(friend, NOW)), "Buddy");
    assert_eq!(l.host_label(&listing(followed, NOW)), short_npub(&followed));

    l.update(Msg::Tick(NOW + 121));
    assert!(l.games().is_empty(), "expired listings go");
}

#[test]
fn a_listing_whose_game_id_is_not_16_hex_digits_is_dropped() {
    let (mut l, _) = ready("Me", 'a');
    let host = Identity::generate().public_key();
    for game in [
        "/tmp/evil",
        "../../../../tmp",
        "0123456789ABCDEF",
        "0123456789abcdef",
    ] {
        l.update(Msg::Listing(Listing {
            game: game.into(),
            host,
            created_at: NOW,
            expires_at: Some(NOW + 120),
            content: lobby_core::protocol::ListingContent {
                title: "t".into(),
                map: "m".into(),
                commander_death: true,
                ask: false,
                btm: "0.1.0 (aaaaaaa)".into(),
                seats: vec![],
                state: ListingState::Open,
            },
        }));
    }
    let games: Vec<_> = l.games().iter().map(|g| g.game.clone()).collect();
    assert_eq!(games, ["0123456789abcdef"]);
}

#[test]
fn saving_settings_checks_btm_again_and_reconnects_when_needed() {
    let (mut l, _) = ready("Me", 'a');
    l.update(Msg::Tab(Tab::Settings));
    assert_eq!(l.form().relays, "ws://127.0.0.1:7777");
    l.update(Msg::FormRelays("http://nope".into()));
    assert!(l.update(Msg::SaveSettings).is_empty());
    l.update(Msg::FormRelays(
        "ws://127.0.0.1:7777, wss://relay.example".into(),
    ));
    l.update(Msg::FormBtm("/elsewhere/btm-playtest".into()));
    l.update(Msg::FormName("Renamed".into()));
    let fx = l.update(Msg::SaveSettings);
    assert_eq!(kinds(&fx), ["save", "check", "connect"]);
    assert_eq!(
        l.settings().relays,
        ["ws://127.0.0.1:7777", "wss://relay.example"]
    );
    assert_eq!(l.btm_label(), None, "the new btm isn't checked yet");

    l.update(Msg::FormName("Again".into()));
    assert_eq!(kinds(&l.update(Msg::SaveSettings)), ["save"]);
    l.update(Msg::Connected(Ok(2)));
    l.update(Msg::FormName("Third".into()));
    assert_eq!(kinds(&l.update(Msg::SaveSettings)), ["save", "profile"]);
}

/// A host whose follow lists are as given, with a room open under `rule`, and a guest that
/// has asked to join it.
fn ask_under(
    rule: JoinRule,
    host_follows: bool,
    follows_host: bool,
) -> (World, PublicKey, PublicKey) {
    let (host, hk) = ready("Hostess", 'a');
    let (guest, gk) = ready("Guest", 'a');
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    if host_follows {
        w.send(hk, Msg::Follows(Ok(vec![gk])));
    }
    if follows_host {
        w.send(hk, Msg::Followers(Ok(vec![gk])));
    }
    w.send(hk, Msg::OpenHostForm);
    assert_eq!(
        w.get(&hk).join_rule(),
        Some(JoinRule::Friends),
        "the default"
    );
    w.send(hk, Msg::HostJoinRule(rule));
    w.send(hk, Msg::CreateRoom);
    let token = token_of(&w.take(&hk));
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(net(40000)),
        },
    );
    assert_eq!(w.get(&hk).join_rule(), Some(rule));
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50000)),
        },
    );
    (w, hk, gk)
}

fn guest_phase(w: &World, gk: &PublicKey) -> Option<GuestPhase> {
    match w.get(gk).session() {
        Session::Guest(g) => Some(g.phase),
        _ => None,
    }
}

const WAITING: Option<GuestPhase> = Some(GuestPhase::Waiting { since: NOW });

#[test]
fn the_join_rule_decides_who_asks() {
    use JoinRule::*;
    for (rule, host_follows, follows_host, asks) in [
        (Friends, true, true, false),
        (Friends, true, false, true),
        (Friends, false, true, true),
        (Friends, false, false, true),
        (Following, true, false, false),
        (Following, true, true, false),
        (Following, false, true, true),
        (Everyone, false, false, false),
        (Nobody, true, true, true),
    ] {
        let case = format!("{rule:?} {host_follows} {follows_host}");
        let (w, hk, gk) = ask_under(rule, host_follows, follows_host);
        assert_eq!(
            w.get(&gk).games()[0].content.ask,
            rule != Everyone,
            "{case}"
        );
        if asks {
            assert_eq!(guest_phase(&w, &gk), WAITING, "{case}");
            assert_eq!(w.get(&hk).request_rows().len(), 1, "{case}");
        } else {
            assert_eq!(guest_phase(&w, &gk), Some(GuestPhase::Seated), "{case}");
            assert!(w.get(&hk).request_rows().is_empty(), "{case}");
        }
    }
}

#[test]
fn the_host_changes_the_rule_in_the_room() {
    let (mut w, hk, gk) = ask_under(JoinRule::Nobody, false, false);
    assert_eq!(guest_phase(&w, &gk), WAITING);
    w.take(&hk);
    w.send(hk, Msg::JoinRule(JoinRule::Everyone));
    assert_eq!(kinds(&w.take(&hk)), ["update-listing"]);
    assert!(!w.get(&gk).games()[0].content.ask);
    assert_eq!(
        guest_phase(&w, &gk),
        WAITING,
        "a request already made still waits for the host"
    );
    w.send(gk, Msg::Leave);
    let (other, ok) = ready("Other", 'a');
    w.add(other, ok);
    let listing = w.get(&gk).games()[0].clone();
    w.send(ok, Msg::Listing(listing.clone()));
    w.send(
        ok,
        Msg::Join {
            game: listing.game,
            host: hk,
        },
    );
    let token = token_of(&w.take(&ok));
    w.send(
        ok,
        Msg::Discovered {
            token,
            result: Ok(net(50001)),
        },
    );
    assert_eq!(guest_phase(&w, &ok), Some(GuestPhase::Seated));
    w.send(hk, Msg::JoinRule(JoinRule::Friends));
    assert!(w.get(&gk).games()[0].content.ask);
}

#[test]
fn new_follows_reach_an_open_room() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    assert_eq!(guest_phase(&w, &gk), WAITING);
    w.send(gk, Msg::Leave);
    w.send(hk, Msg::Follows(Ok(vec![gk])));
    w.send(hk, Msg::Followers(Ok(vec![gk])));
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50000)),
        },
    );
    assert_eq!(guest_phase(&w, &gk), Some(GuestPhase::Seated));
}

#[test]
fn the_host_sees_who_asks_and_the_guest_waits_and_can_cancel() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    assert!(
        kinds(&w.take(&hk)).contains(&"profiles"),
        "the host looks up a new requester's profile"
    );
    let rows = w.get(&hk).request_rows();
    assert_eq!(rows[0].label, short_npub(&gk));
    assert_eq!(rows[0].name, "Guest");
    assert!(!rows[0].follows_me);
    assert_eq!(
        w.get(&gk).room_status().as_deref(),
        Some("Waiting for the host to accept you…")
    );
    w.send(hk, Msg::Followers(Ok(vec![gk])));
    w.send(
        hk,
        Msg::Profiles(HashMap::from([(
            gk,
            lobby_core::client::Profile {
                pubkey: gk,
                name: Some("Gina".into()),
                picture: None,
            },
        )])),
    );
    let rows = w.get(&hk).request_rows();
    assert_eq!(rows[0].label, "Gina");
    assert!(rows[0].follows_me);

    w.take(&gk);
    let mut t = NOW;
    for _ in 0..(JOIN_RESEND_SECS * u64::from(JOIN_TRIES) * 3) {
        t += 1;
        w.send(gk, Msg::Tick(t));
    }
    assert!(
        !kinds(&w.take(&gk)).contains(&"send"),
        "no join again, and the join timeout doesn't fire"
    );
    assert_eq!(guest_phase(&w, &gk), WAITING);

    w.send(gk, Msg::Leave);
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(
        w.get(&hk).request_rows().is_empty(),
        "the leave took the request"
    );
}

const JOIN_RESEND_SECS: u64 = btm_lobby::lobby::JOIN_RESEND;

#[test]
fn a_guest_gives_up_after_waiting_too_long() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    w.send(gk, Msg::Tick(NOW + WAIT_MAX - 1));
    assert_eq!(guest_phase(&w, &gk), WAITING);
    w.send(gk, Msg::Tick(NOW + WAIT_MAX));
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert_eq!(
        w.get(&gk).notice(),
        Some("The host didn't accept you in time.")
    );
    assert!(w.get(&hk).request_rows().is_empty());
}

fn ask_again(w: &mut World, hk: PublicKey, gk: PublicKey) {
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50000)),
        },
    );
}

#[test]
fn a_declined_guest_may_ask_again_until_the_last_decline() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    w.send(hk, Msg::DeclineRequest(gk));
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(w.get(&gk).notice().unwrap().contains("declined"));
    assert!(w.get(&hk).request_rows().is_empty());
    w.send(hk, Msg::JoinRule(JoinRule::Everyone));
    for n in 1..DECLINES_MAX {
        ask_again(&mut w, hk, gk);
        assert_eq!(guest_phase(&w, &gk), WAITING, "asks, rule or not");
        assert_eq!(w.get(&hk).request_rows()[0].declined, n);
        w.send(hk, Msg::DeclineRequest(gk));
        assert!(matches!(w.get(&gk).session(), Session::None));
    }
    ask_again(&mut w, hk, gk);
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(w.get(&gk).notice().unwrap().contains("declined"));
    assert!(w.get(&hk).request_rows().is_empty());
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);
}

#[test]
fn the_start_waits_for_the_guests_address() {
    let (mut host, hk) = ready("Hostess", 'a');
    host.update(Msg::OpenHostForm);
    let token = token_of(&host.update(Msg::CreateRoom));
    let fx = host.update(Msg::Discovered {
        token,
        result: Ok(net(40000)),
    });
    let game = match &fx[..] {
        [Effect::HostListing { game, .. }] => game.clone(),
        other => panic!("{other:?}"),
    };
    let gk = Identity::generate().public_key();
    let from_guest = |body| {
        Msg::Incoming(Incoming {
            sender: gk,
            created_at: NOW,
            message: lobby_core::protocol::Message::new(game.clone(), body),
        })
    };
    let sent = |fx: &[Effect]| -> Vec<lobby_core::protocol::Body> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Send(out) => Some(out.iter().map(|o| o.message.body.clone())),
                _ => None,
            })
            .flatten()
            .collect()
    };
    let fx = host.update(from_guest(lobby_core::protocol::Body::Join {
        name: "Guest".into(),
        btm: "0.1.0 (aaaaaaa)".into(),
    }));
    assert_eq!(sent(&fx), [lobby_core::protocol::Body::Waiting]);
    let fx = host.update(Msg::AcceptRequest(gk));
    assert!(matches!(
        sent(&fx)[0],
        lobby_core::protocol::Body::Accept { slot: 1, .. }
    ));
    assert_eq!(
        host.check_start(),
        Err("Waiting for the network address of Guest.".into())
    );
    let fx = host.update(Msg::Start);
    assert!(!kinds(&fx).contains(&"start-host"));
    assert_eq!(
        host.notice(),
        Some("Waiting for the network address of Guest.")
    );
    host.update(from_guest(lobby_core::protocol::Body::Addr {
        addr: "127.0.0.1:0".into(),
    }));
    assert!(
        host.check_start().is_err(),
        "an unusable address doesn't count"
    );
    host.update(from_guest(lobby_core::protocol::Body::Addr {
        addr: "127.0.0.1:50000".into(),
    }));
    assert_eq!(host.check_start(), Ok(()));
    assert!(kinds(&host.update(Msg::Start)).contains(&"start-host"));
    let _ = hk;
}

fn launch_from_host_at(host_net: NetInfo, guest_net: NetInfo) -> (World, PublicKey, PublicKey) {
    let (mut w, hk, gk) = seated_on(host_net, guest_net);
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    (w, hk, gk)
}

#[test]
fn a_guest_starts_btm_only_for_a_public_host_address() {
    let (mut w, _, gk) =
        launch_from_host_at(internet("93.184.216.34:40000"), internet("8.8.4.4:50000"));
    assert_eq!(kinds(&w.take(&gk)), ["start-guest"]);

    for private in ["192.168.1.5:40000", "127.0.0.1:40000", "10.0.0.1:40000"] {
        let (mut w, hk, gk) = launch_from_host_at(internet(private), internet("8.8.4.4:50000"));
        assert!(!kinds(&w.take(&gk)).contains(&"start-guest"), "{private}");
        assert!(matches!(w.get(&gk).session(), Session::None));
        let notice = w.get(&gk).notice().unwrap();
        assert!(notice.contains("isn't a public one"), "{notice}");
        assert!(
            kinds(&w.take(&hk)).contains(&"kill"),
            "the guest's leave stops the host's btm"
        );
    }

    let (mut w, _, gk) = launch_from_host_at(net(40000), net(50000));
    assert_eq!(
        kinds(&w.take(&gk)),
        ["start-guest"],
        "in loopback mode the host is on this machine"
    );
}

#[test]
fn a_guest_does_not_start_btm_with_an_invite_it_cannot_read() {
    let (mut w, hk, gk) = seated();
    let (game, seats) = match w.get(&gk).session() {
        Session::Guest(g) => (g.view.game().to_string(), g.view.seats().to_vec()),
        s => panic!("{s:?}"),
    };
    let from_host = |body| {
        Msg::Incoming(Incoming {
            sender: hk,
            created_at: NOW,
            message: lobby_core::protocol::Message::new(game.clone(), body),
        })
    };
    w.send(
        gk,
        from_host(lobby_core::protocol::Body::Room {
            seats,
            map: "m".into(),
            commander_death: false,
            seq: 1000,
            invite: Some("not an invite".into()),
        }),
    );
    w.take(&gk);
    w.send(gk, from_host(lobby_core::protocol::Body::Launch));
    assert!(!kinds(&w.take(&gk)).contains(&"start-guest"));
    assert!(w.get(&gk).notice().unwrap().contains("can't be read"));
}
