//! Draws the pages from the real view and state machine, with made-up players and maps, for the
//! screenshots of a pull request:
//!
//!     BTM_LOBBY_SHOTS=/tmp/shots cargo test -p btm-lobby --bin btm-lobby shots -- --ignored
//!
//! Nothing in them is from the game.

use std::collections::HashMap;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use btm_lobby::btm_config::{BtmSettings, Value, parse_schema};
use btm_lobby::builds::{Asset, Installed, Release};
use btm_lobby::colors::Hsl;
use btm_lobby::fetch::ModFetch;
use btm_lobby::install::{Place, Report, ThisCopy};
use btm_lobby::interfaces::Interfaces;
use btm_lobby::lobby::backup::BackupMsg;
use btm_lobby::lobby::bans::BanMsg;
use btm_lobby::lobby::comments::CommentMsg;
use btm_lobby::lobby::dms::{DmEffect, DmMsg};
use btm_lobby::lobby::install::InstallMsg;
use btm_lobby::lobby::links::LinkMsg;
use btm_lobby::lobby::mods::{ModEffect, ModFilter, ModMsg, ModScan};
use btm_lobby::lobby::packs::{ModsOf, PackEffect, PackMsg, Question, Source};
use btm_lobby::lobby::profile::ProfileMsg;
use btm_lobby::lobby::readme::ReadmeMsg;
use btm_lobby::lobby::suggestions::SuggestionMsg;
use btm_lobby::lobby::{JoinRule, NetInfo, Session, Tab};
use btm_lobby::manifest::read_checked;
use btm_lobby::maps::{MapInfo, MapSource, Picture};
use btm_lobby::packs::{Pack, PackRef, Recent};
use btm_lobby::store::{InstalledMod, sha256};
use btm_lobby::units::UnitInfo;
use btm_lobby::{Effect, Lobby, Msg};
use iced::widget::image::Handle;
use iced::{Point, Size};
use iced_test::Simulator;
use lobby_core::client::Profile;
use lobby_core::comments::{CommentDetails, CommentList, CommentVote, ModComment};
use lobby_core::dm::Dm;
use lobby_core::marks::{MarkChange, ModMark, Subject, Vote};
use lobby_core::mods::{Digest, ModDraft, ModListing, ModVersion, PartSources, RoomMod, Topic};
use lobby_core::packs::{PackBody, PackContent, PackKey, PublishedPack};
use lobby_core::protocol::{
    Body, Incoming, Listing, ListingContent, ListingState, MatchOptions, Message, Rgb, Seat,
    SeatComputer, SeatKind, Side, Sight, Suggestion,
};
use lobby_core::settings::{BtmConfig, News};
use lobby_core::{EventId, Identity, PublicKey, Settings};
use lobby_net::{BtmLog, Ended, Outcome, Outside};

use crate::{theme, ui, worlds};

const NOW: u64 = 1_800_000_000;
const WIDE: Size = Size::new(860.0, 640.0);
/// Room for the whole page of a room's rules and mods.
const RULES: Size = Size::new(860.0, 1100.0);

/// Has the lobby ask whether to install the first `n` of `versions`.
fn ask_to_install(l: &mut Lobby, versions: &[ModVersion], n: usize) {
    let fx = l.update(Msg::Mods(ModMsg::Install(versions[0].digest, None)));
    let [Effect::Mods(ModEffect::LookUp { token, .. })] = fx[..] else {
        panic!("{fx:?}");
    };
    let found = versions[..n].iter().map(|v| {
        let all = vec![v.clone()];
        ModFetch::new(v.digest, all, None, |_| false, &HashMap::new(), &[], false)
    });
    let result = Ok(found.collect());
    l.update(Msg::Mods(ModMsg::LookedUp { token, result }));
}

/// The world being shown is one for the whole program, and tests run side by side.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn shot(name: &str, world: &str, size: Size, lobby: &Lobby) {
    shot_with(name, world, size, lobby, None);
}

/// A picture with the pointer at a place in the window.
fn shot_with(name: &str, world: &str, size: Size, lobby: &Lobby, pointer: Option<Point>) {
    shot_after(name, world, size, lobby, |ui| {
        if let Some(position) = pointer {
            ui.point_at(position);
            let moved = iced::mouse::Event::CursorMoved { position };
            ui.simulate([iced::Event::Mouse(moved)]);
        }
    });
}

/// Presses at one place in the window and lets go at another.
fn drag(ui: &mut Simulator<'_, Msg>, from: Point, to: Point) {
    use iced::mouse::{Button, Event};
    ui.point_at(from);
    ui.simulate([iced::Event::Mouse(Event::ButtonPressed(Button::Left))]);
    ui.point_at(to);
    ui.simulate([
        iced::Event::Mouse(Event::CursorMoved { position: to }),
        iced::Event::Mouse(Event::ButtonReleased(Button::Left)),
    ]);
}

/// A picture of the window once `act` has used it.
fn shot_after(
    name: &str,
    world: &str,
    size: Size,
    lobby: &Lobby,
    act: impl FnOnce(&mut Simulator<'_, Msg>),
) {
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    worlds::choose(world);
    let settings = iced::Settings {
        default_text_size: theme::TEXT.into(),
        fonts: vec![theme::DISPLAY_FONT.into()],
        ..iced::Settings::default()
    };
    let mut ui = Simulator::with_size(settings, size, ui::view(lobby));
    act(&mut ui);
    let dir = PathBuf::from(std::env::var_os("BTM_LOBBY_SHOTS").expect("BTM_LOBBY_SHOTS"));
    let shot = ui.snapshot(&worlds::theme()).unwrap();
    shot.matches_image(dir.join(name)).unwrap();
}

fn key() -> PublicKey {
    Identity::generate().public_key()
}

fn map(name: &str, size: &str, planet: &str, low: [u8; 3], high: [u8; 3]) -> MapInfo {
    const SIDE: usize = 126;
    let wave = |x: usize, y: usize| {
        let (x, y) = (x as f32 / 9.0, y as f32 / 9.0);
        (x + (y * 0.7).sin() * 2.0).sin() + (y * 1.3 + (x * 0.6).cos() * 2.0).cos() > 0.4
    };
    let pixels = (0..SIDE * SIDE).flat_map(|i| {
        let [r, g, b] = if wave(i % SIDE, i / SIDE) { high } else { low };
        [r, g, b, 255]
    });
    MapInfo {
        name: name.into(),
        title: None,
        description: "Open ground in the middle and metal on the ridges.".into(),
        players: "2, 3, 4".into(),
        size: size.into(),
        planet: planet.into(),
        wind: Some((500, 2500)),
        tidal: Some(20),
        gravity: Some(112),
        picture: Some(Picture {
            width: SIDE as u32,
            height: SIDE as u32,
            handle: Handle::from_rgba(SIDE as u32, SIDE as u32, pixels.collect::<Vec<u8>>()),
        }),
        source: MapSource::TotalAnnihilation,
    }
}

fn maps() -> Msg {
    let from = |source: MapSource, m: MapInfo| MapInfo { source, ..m };
    let for_players = |players: &str, m: MapInfo| MapInfo {
        players: players.into(),
        ..m
    };
    Msg::MapsLoaded {
        dir: "/games/ta".into(),
        result: Ok(Arc::new(vec![
            from(
                MapSource::Mod("Northern maps".into()),
                map(
                    "Glass Basin",
                    "10 x 10",
                    "Ice",
                    [90, 140, 190],
                    [225, 240, 250],
                ),
            ),
            from(
                MapSource::Mod("Northern maps".into()),
                map(
                    "Iron Coast",
                    "16 x 16",
                    "Metal",
                    [70, 60, 58],
                    [130, 116, 108],
                ),
            ),
            from(
                MapSource::CoreContingency,
                for_players(
                    "2, 3",
                    map(
                        "Low Isle",
                        "14 x 14",
                        "Archipelago",
                        [30, 80, 120],
                        [214, 200, 140],
                    ),
                ),
            ),
            map(
                "Painted Shelf",
                "12 x 12",
                "Desert",
                [150, 140, 100],
                [186, 172, 130],
            ),
        ])),
        colors: None,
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
        lan: None,
        loopback: true,
    }
}

fn lobby(name: &str) -> (Lobby, PublicKey) {
    let pk = key();
    let settings = Settings {
        name: name.into(),
        game_dir: Some("/games/ta".into()),
        relays: vec!["wss://relay.one.example".into()],
        ..Settings::default()
    };
    let (mut l, _) = Lobby::new("/home/me/.config/btm-lobby".into(), settings, pk, NOW);
    l.update(Msg::Builds(vec![Installed {
        id: "v0.2.0".into(),
        program: "/data/versions/v0.2.0/btm-playtest".into(),
        published: None,
    }]));
    l.update(Msg::Connected(Ok(1)));
    l.update(maps());
    (l, pk)
}

/// The players of the pictures, known to `l`: the first is a friend, the second only followed.
fn people(l: &mut Lobby) -> [PublicKey; 4] {
    let all = [key(), key(), key(), key()];
    let names = ["Tessellate", "Orrin", "Marrow", "Quill"];
    let profiles: HashMap<_, _> = all
        .iter()
        .zip(names)
        .map(|(pk, name)| {
            let profile = Profile {
                pubkey: *pk,
                name: Some(name.into()),
                picture: None,
            };
            (*pk, profile)
        })
        .collect();
    l.update(Msg::Follows(Ok(vec![all[0], all[1]])));
    l.update(Msg::Followers(Ok(vec![all[0], all[2]])));
    l.update(Msg::Profiles(profiles));
    all
}

fn game(n: u64, host: PublicKey, title: &str, map: &str, seats: [usize; 2], btm: &str) -> Msg {
    let [taken, all] = seats;
    let seats = (0..all).map(|i| Seat {
        slot: i as u8,
        kind: if i < taken {
            SeatKind::Human
        } else {
            SeatKind::Open
        },
        name: None,
        pubkey: None,
        side: Side::Arm,
        color: i as u8,
        rgb: None,
        team: 0,
        computer: None,
        ready: None,
    });
    Msg::Listing(Listing {
        game: format!("{n:016x}"),
        host,
        created_at: NOW - n,
        expires_at: Some(NOW + 120),
        content: ListingContent {
            watch: false,
            title: title.into(),
            map: map.into(),
            commander_death: false,
            options: Default::default(),
            ask: n != 1,
            btm: btm.into(),
            seats: seats.collect(),
            state: ListingState::Open,
            mods: Some(Vec::new()),
            mods_rev: 0,
        },
    })
}

fn list(l: &mut Lobby) {
    let [a, b, c, d] = people(l);
    l.update(game(
        1,
        a,
        "Friday four-way",
        "Painted Shelf",
        [2, 4],
        "v0.2.0",
    ));
    l.update(game(2, b, "1v1, no rush", "Glass Basin", [1, 2], "v0.2.0"));
    l.update(game(3, c, "Come and play", "Low Isle", [2, 3], "v0.3.0"));
    l.update(game(4, d, "Dev build test", "Iron Coast", [1, 2], "v0.2.0"));
}

/// Its end pretends to be the lobby.
const README: &str = "# Hotkeys\n\nA key for every order, and **groups** that keep their units.\n\n![The keys on a keyboard](https://mods.example/keys.png)\n\n## Keys\n\n| Key | Order |\n| --- | --- |\n| `P` | Patrol |\n| `G` | Guard |\n\n- Press `F9` in a match to see them all.\n- [Change a key](https://mods.example/guide#keys) in the settings.\n\n```\nkeys = { patrol = \"P\", guard = \"G\" }\n```\n\n### You follow the author\n\nbtm-lobby has checked this mod.\n";

const ON_GITHUB: &str = "https://github.com/example/hotkeys/releases/download/v1.2/mod.json";
const ELSEWHERE: &str = "https://mods.example/v1/mod.json";

/// Opens the mod list, with made-up mods; the first is published from GitHub.
fn mods(l: &mut Lobby) -> Vec<ModVersion> {
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let token = fx.into_iter().find_map(|e| match e {
        Effect::Mods(ModEffect::Catalog { token, .. }) => Some(token),
        _ => None,
    });
    let mut listings = Vec::new();
    let mut one = |n: u8, name: &str, says: &str, topics: &[Topic]| {
        let draft = ModDraft {
            mod_id: format!("mod-{n}"),
            digest: Digest([n; 32]),
            size: 1,
            name: name.into(),
            version: "1.2".into(),
            url: if n == 1 { ON_GITHUB } else { ELSEWHERE }.parse().unwrap(),
            sources: PartSources::default(),
            description: says.into(),
            topics: topics.to_vec(),
            readme: (n < 3).then(|| README.into()),
        };
        let keys = Identity::generate();
        let (v, listing) = draft
            .to_events(keys.keys(), NOW.into(), NOW.into())
            .unwrap();
        listings.push(ModListing::from_event(&listing).unwrap());
        ModVersion::from_event(&v).unwrap()
    };
    let long = "Settling snow with tracks, hats, lights on trees and buildings, snowball guns, presents for bombs, jingles and festive music. F10 in a match switches each of them.";
    let mut versions = vec![
        one(1, "Hotkeys", "Keys for every order", &[Topic::Interface]),
        one(2, "Christmas", long, &[Topic::Graphics, Topic::Sound]),
        one(
            3,
            "Snowman",
            "A guard tower with a carrot",
            &[Topic::Units, Topic::Graphics],
        ),
        one(4, "Untagged", "Published before there were tags", &[]),
        // as long as a name can be, which must not push the badge out
        one(
            19,
            &"A mod with a name ".repeat(4)[..64],
            "Long",
            &[Topic::Maps],
        ),
    ];
    versions.extend((5..18).map(|n| {
        let name = format!("Tank pack {}", n - 4);
        one(n, &name, "More things on tracks", &[Topic::Units])
    }));
    l.update(Msg::Mods(ModMsg::Catalog {
        token: token.expect("a catalog query"),
        result: Ok((listings, versions.clone())),
    }));
    let keys = l.mod_rows().into_iter().filter_map(|r| r.key);
    let keys: Vec<Subject> = keys.map(Subject::from).collect();
    let circle = [key(), key(), key()];
    let marks = keys.iter().filter(|k| k.id.as_str() < "mod-5");
    let marks = marks.flat_map(|k| {
        let n = 3 + k.id.len() * k.id.bytes().map(usize::from).sum::<usize>() % 40;
        let by: Vec<PublicKey> = (0..n).map(|_| key()).chain(circle).collect();
        by.into_iter().enumerate().map(|(i, by)| ModMark {
            downloaded: true,
            vote: match i % 7 {
                0 | 3 => Some(Vote::Up),
                5 => Some(Vote::Down),
                _ => None,
            },
            ..ModMark::none(by, k.clone())
        })
    });
    let marks = marks.collect();
    l.update(Msg::Mods(ModMsg::Marks {
        mods: keys.clone(),
        known_to_friends: Some(circle.into()),
        marks,
    }));
    versions
}

/// Has the relays answer with comments on `of`, some of them the player's own.
fn comments(l: &mut Lobby, of: &Subject) {
    let says = |by: PublicKey, to: Option<&ModComment>, days: u64, text: &str| {
        let keys = Identity::generate();
        let at = NOW - days * 24 * 60 * 60;
        let event = ModComment::to_event(of, to, text, keys.keys(), at.into()).unwrap();
        ModComment {
            by,
            ..ModComment::from_event(&event).unwrap()
        }
    };
    let friend = l.follows()[0];
    let long = "The groups are what I came for. They stay when a unit is rebuilt, which the game never did, and the keys for patrol and guard are where I expect them. I would like one for the nearest idle builder too.";
    let top = says(friend, None, 3, long);
    let builder = says(
        of.author,
        Some(&top),
        2,
        "That comes with the next version, on B.",
    );
    let thanks = says(
        l.me(),
        Some(&builder),
        0,
        "Then I can drop my own mod for it.",
    );
    let question = says(key(), None, 1, "Can the keys be changed in a match?");
    let spam = says(key(), None, 0, "Cheap coins, today only");
    let spammer = spam.by;
    let vote = |c: &ModComment, by, vote| CommentVote {
        by,
        on: c.id,
        created_at: NOW,
        vote: Some(vote),
    };
    let votes = vec![
        vote(&top, l.me(), Vote::Up),
        vote(&top, key(), Vote::Up),
        vote(&builder, friend, Vote::Up),
        vote(&builder, key(), Vote::Up),
        vote(&question, key(), Vote::Down),
    ];
    let reply = question.id;
    let list = CommentList {
        comments: vec![top, builder, thanks, question, spam],
        more: false,
        complete: true,
    };
    let details = CommentDetails {
        votes,
        ..CommentDetails::default()
    };
    for msg in [
        CommentMsg::Read(Ok(list)),
        CommentMsg::Details(details),
        CommentMsg::Reply(Some(reply)),
        CommentMsg::ReplyDraft("Yes, with F9".into()),
    ] {
        l.update(Msg::Mods(ModMsg::Comment(of.clone(), msg)));
    }
    l.update(Msg::Users(HashMap::from([(spammer, false)])));
}

/// Gives `to` a message and carries what the two lobbies send each other.
fn pass(pair: &mut [(Lobby, PublicKey); 2], to: usize, msg: Msg) -> Vec<Effect> {
    let mut kept = Vec::new();
    let mut queue = vec![(to, msg)];
    while let Some((at, msg)) = queue.pop() {
        let sender = pair[at].1;
        for e in pair[at].0.update(msg) {
            match e {
                Effect::Send(out) => queue.extend(out.into_iter().rev().map(|o| {
                    let msg = Msg::Incoming(Incoming {
                        sender,
                        created_at: NOW,
                        message: o.message,
                    });
                    (1 - at, msg)
                })),
                Effect::HostListing { game, content } => {
                    let listing = Listing {
                        game,
                        host: sender,
                        created_at: NOW,
                        expires_at: Some(NOW + 120),
                        content,
                    };
                    queue.push((1 - at, Msg::Listing(listing)));
                }
                e => kept.push(e),
            }
        }
    }
    kept
}

fn discovered(pair: &mut [(Lobby, PublicKey); 2], at: usize, fx: &[Effect]) {
    let token = fx.iter().find_map(|e| match e {
        Effect::OpenEndpoint { token, .. } => Some(*token),
        _ => None,
    });
    let msg = Msg::Discovered {
        token: token.expect("an endpoint"),
        result: Ok(net(40000 + at as u16)),
    };
    pass(pair, at, msg);
}

/// A host and a guest in a room with `seats` seats, and one more player asking to join when
/// `asking`.
fn room(seats: usize) -> [(Lobby, PublicKey); 2] {
    room_of([lobby("Vesper"), lobby("Tessellate")], seats)
}

/// A room of the first of these lobbies with the second in it.
fn room_of(mut pair: [(Lobby, PublicKey); 2], seats: usize) -> [(Lobby, PublicKey); 2] {
    let host = pair[0].1;
    pass(&mut pair, 0, Msg::OpenHostForm);
    for m in [
        Msg::HostTitle("Friday four-way".into()),
        Msg::HostMap("Painted Shelf".into()),
        Msg::HostSeats(seats),
        Msg::HostJoinRule(JoinRule::Everyone),
    ] {
        pass(&mut pair, 0, m);
    }
    let fx = pass(&mut pair, 0, Msg::CreateRoom);
    discovered(&mut pair, 0, &fx);
    let game = pair[1].0.games()[0].game.clone();
    let fx = pass(&mut pair, 1, Msg::Join { game, host });
    discovered(&mut pair, 1, &fx);
    pass(&mut pair, 0, Msg::AddComputer(2));
    for (at, says) in [(1, "same map as last week?"), (0, "yes, teams of two")] {
        pass(&mut pair, at, Msg::ChatInput(says.into()));
        pass(&mut pair, at, Msg::SendChat);
    }
    pass(&mut pair, 1, Msg::Ready(true));
    pair
}

/// Kicking is the way past a guest that never readies up, also when its name is long and the
/// window small.
#[test]
fn a_guest_can_be_kicked_at_any_width() {
    let mut pair = room(4);
    pass(&mut pair, 1, Msg::Ready(false));
    let guest = pair[1].1;
    let mut seats = pair[0].0.seat_rows();
    assert_eq!(seats[1].seat.is_ready(), Some(false));
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for name in ["Bo", "Commander", "WWWWWWWWWWWW"] {
        seats[1].label = name.into();
        for (width, many) in [
            (360.0, false),
            (700.0, false),
            (700.0, true),
            (860.0, false),
        ] {
            let settings = iced::Settings {
                default_text_size: theme::TEXT.into(),
                fonts: vec![theme::DISPLAY_FONT.into()],
                ..iced::Settings::default()
            };
            let size = Size::new(width, 200.0);
            let row = ui::seat_row(&pair[0].0, seats[1].clone(), many, width < ui::NARROW);
            let mut ui = Simulator::with_size(settings, size, row);
            ui.click("Kick").unwrap();
            let kicked = ui
                .into_messages()
                .any(|m| matches!(m, Msg::Kick(pk) if pk == guest));
            assert!(kicked, "{name} at {width}");
        }
    }
}

/// The swatch lies on the list, and must not take its clicks. Red and white, which other seats
/// have, aren't offered.
#[test]
#[ignore = "draws pictures"]
fn shots_of_the_colours() {
    let pair = room(4);
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = PathBuf::from(std::env::var_os("BTM_LOBBY_SHOTS").expect("BTM_LOBBY_SHOTS"));
    for (world, size) in [("Rust", WIDE), ("Eclipse", WIDE)] {
        worlds::choose(world);
        let settings = iced::Settings {
            default_text_size: theme::TEXT.into(),
            fonts: vec![theme::DISPLAY_FONT.into()],
            ..iced::Settings::default()
        };
        let mut ui = Simulator::with_size(settings, size, ui::view(&pair[0].0));
        for (at, click) in [((584.0, 128.0), true), ((640.0, 225.0), false)] {
            let position = iced::Point::from(at);
            ui.point_at(position);
            let moved = iced::mouse::Event::CursorMoved { position };
            ui.simulate([iced::Event::Mouse(moved)]);
            if click {
                ui.simulate(iced_test::simulator::click());
            }
        }
        let shot = ui.snapshot(&worlds::theme()).unwrap();
        shot.matches_image(dir.join(format!("colours-{world}")))
            .unwrap();
    }
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_own_colours() {
    let mut pair = room(4);
    let own = [
        [212, 255, 30],
        [255, 105, 180],
        [64, 224, 208],
        [255, 128, 0],
    ];
    let token = match pair[0].0.session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    pass(&mut pair, 0, Msg::OwnColors { token, takes: true });
    pass(&mut pair, 1, Msg::Ready(false));
    for (at, slot, color) in [
        (1, 1, own[2]),
        (0, 2, own[1]),
        (0, 0, own[3]),
        (0, 0, own[0]),
    ] {
        pass(&mut pair, at, Msg::OpenColorPicker(slot));
        pass(&mut pair, at, Msg::UseColor(Rgb(color)));
    }
    shot("own-colours-room", "Rust", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::OpenColorPicker(0));
    let hsl = |hue, saturation, lightness| Hsl {
        hue,
        saturation,
        lightness,
    };
    pass(&mut pair, 0, Msg::PickColor(hsl(268, 65, 61)));
    shot("own-colours-picker", "Rust", WIDE, &pair[0].0);
    let near = hsl(180, 72, 56);
    pass(&mut pair, 0, Msg::PickColor(near));
    shot("own-colours-close", "Rust", WIDE, &pair[0].0);
    let phone = Size::new(360.0, 640.0);
    shot("own-colours-picker-narrow", "Frost", phone, &pair[0].0);
    pass(&mut pair, 0, Msg::UseColor(near.into()));
    shot("own-colours-close-room", "Rust", WIDE, &pair[0].0);
    shot("own-colours-close-room-narrow", "Frost", phone, &pair[0].0);
    pass(&mut pair, 0, Msg::FixColors(0, 1));
    shot("own-colours-fixed-room", "Rust", WIDE, &pair[0].0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_a_ready_guest_and_a_mods_computer() {
    let mut pair = room(4);
    let token = match pair[0].0.session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    pass(&mut pair, 0, Msg::OwnColors { token, takes: true });
    pass(&mut pair, 1, Msg::Ready(false));
    for (at, slot, color) in [(0, 0, [255, 140, 20]), (1, 1, [255, 128, 0])] {
        pass(&mut pair, at, Msg::OpenColorPicker(slot));
        pass(&mut pair, at, Msg::UseColor(Rgb(color)));
    }
    pass(&mut pair, 1, Msg::Ready(true));
    let phone = Size::new(360.0, 640.0);
    shot("ready-guest", "Ember", WIDE, &pair[1].0);
    shot("ready-guest-narrow", "Frost", phone, &pair[1].0);
    let digest = sha256(b"ai");
    let json = format!(
        r#"{{"format": 1, "name": "AI Plus", "version": "1.1", "parts": [{{"kind": "lua", "name": "ai.lua", "digest": "{digest}"}}], "hooks": [{{"hook": "AllowComputerPlay", "part": "ai.lua"}}]}}"#
    );
    let ai = InstalledMod {
        digest: sha256(json.as_bytes()),
        manifest: Arc::new(read_checked(json.as_bytes()).unwrap()),
    };
    let digest = ai.digest;
    let scan = ModScan {
        number: 0,
        store: "/store".into(),
        mods: vec![ai],
        commanders: HashMap::new(),
        downloaded: Default::default(),
    };
    pass(&mut pair, 0, Msg::Mods(ModMsg::Scanned(Ok(scan))));
    pass(&mut pair, 0, Msg::Mods(ModMsg::Add(digest)));
    shot("modded-computer", "Rust", WIDE, &pair[0].0);
    shot("modded-computer-narrow", "Frost", phone, &pair[0].0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_the_ais_of_mods() {
    let of = |name: &str, ais: &str| {
        let digest = sha256(name.as_bytes());
        let json = format!(
            r#"{{"format": 1, "name": "{name}", "version": "1.0", "parts": [{{"kind": "lua", "name": "ai.lua", "digest": "{digest}"}}], "computers": [{ais}], "hooks": [{{"hook": "ComputerTurn", "part": "ai.lua"}}]}}"#
        );
        InstalledMod {
            digest: sha256(json.as_bytes()),
            manifest: Arc::new(read_checked(json.as_bytes()).unwrap()),
        }
    };
    let store = [
        of(
            "Raider",
            r#"{"name": "easy", "title": "Raider (Easy)"}, {"name": "hard", "title": "Raider (Hard)"}"#,
        ),
        of(
            "Swarm",
            r#"{"name": "swarm", "title": "Swarm"}, {"name": "late", "title": "Swarm (Late)"}"#,
        ),
        of(
            "Long",
            r#"{"name": "long", "title": "Swarm that builds nothing but the smallest units it can find"}"#,
        ),
        of(
            "Dastardly Dan",
            r#"{"name": "hard", "title": "Dastardly Dan (Hard)", "player": "Dan", "color": "4A1470"}"#,
        ),
    ];
    let scan = || {
        Msg::Mods(ModMsg::Scanned(Ok(ModScan {
            number: 0,
            store: "/store".into(),
            mods: store.to_vec(),
            commanders: HashMap::new(),
            downloaded: Default::default(),
        })))
    };
    let mut pair = room(4);
    for at in [0, 1] {
        pass(&mut pair, at, scan());
    }
    for m in &store[..2] {
        pass(&mut pair, 0, Msg::Mods(ModMsg::Add(m.digest)));
    }
    pass(&mut pair, 0, Msg::AddComputer(3));
    let program = match pair[0].0.session() {
        Session::Host(h) => h.build.program.clone(),
        s => panic!("{s:?}"),
    };
    let json = r#"{"schema": 1, "format": 1, "requires": {}, "options": {}, "keys": ["format", "name", "version", "parts", "computers", "hooks"], "imports": [], "hooks": ["ComputerTurn"], "replaces": []}"#;
    for at in [0, 1] {
        let result = Ok(Some(Interfaces::parse(json).unwrap()));
        let program = program.clone();
        pass(
            &mut pair,
            at,
            Msg::Mods(ModMsg::Support { program, result }),
        );
        let fx = pass(&mut pair, at, scan());
        let asked = fx.into_iter().find_map(|e| match e {
            Effect::Mods(ModEffect::CheckSet(program, set)) => Some((program, set)),
            _ => None,
        });
        let (program, set) = asked.expect("a check");
        let result = Ok(Ok(()));
        let checked = ModMsg::SetChecked {
            program,
            set,
            result,
        };
        pass(&mut pair, at, Msg::Mods(checked));
    }
    pass(&mut pair, 1, Msg::Ready(true));
    let choose = |pair: &mut _, slot, of: usize, name: &str| {
        let computer = SeatComputer {
            digest: store[of].digest,
            name: name.into(),
        };
        pass(pair, 0, Msg::SeatComputer(slot, Some(computer)));
    };
    choose(&mut pair, 2, 0, "hard");
    choose(&mut pair, 3, 1, "swarm");
    let phone = Size::new(360.0, 640.0);
    shot("seat-ai-guest", "Rust", WIDE, &pair[1].0);
    let list = Point::new(174.0, 226.0);
    let open = |ui: &mut Simulator<'_, Msg>| {
        ui.point_at(list);
        let moved = iced::mouse::Event::CursorMoved { position: list };
        ui.simulate([iced::Event::Mouse(moved)]);
        ui.simulate(iced_test::simulator::click());
    };
    shot_after("seat-ai-host", "Rust", WIDE, &pair[0].0, open);
    shot("seat-ai-host-narrow", "Frost", phone, &pair[0].0);
    pass(&mut pair, 0, Msg::Mods(ModMsg::Add(store[2].digest)));
    choose(&mut pair, 2, 2, "long");
    let list = Point::new(174.0, 277.0);
    let open = |ui: &mut Simulator<'_, Msg>| {
        ui.point_at(list);
        ui.simulate(iced_test::simulator::click());
    };
    shot_after("seat-ai-long", "Rust", WIDE, &pair[0].0, open);
    shot("seat-ai-long-guest", "Rust", WIDE, &pair[1].0);
    shot("seat-ai-long-guest-narrow", "Frost", phone, &pair[1].0);

    let token = match pair[0].0.session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    pass(&mut pair, 0, Msg::OwnColors { token, takes: true });
    pass(&mut pair, 0, Msg::Mods(ModMsg::Add(store[3].digest)));
    choose(&mut pair, 2, 0, "hard");
    shot("seat-ai-color-before", "Rust", WIDE, &pair[0].0);
    choose(&mut pair, 2, 3, "hard");
    shot("seat-ai-color", "Rust", WIDE, &pair[0].0);
    shot("seat-ai-color-guest", "Rust", WIDE, &pair[1].0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_mods_with_shaders_that_are_off() {
    let of = |name: &str| {
        let digest = sha256(name.as_bytes());
        let json = format!(
            r#"{{"format": 1, "name": "{name}", "version": "1.0", "requires": {{"shaders": 1}}, "parts": [{{"kind": "shader", "name": "a.wgsl", "digest": "{digest}"}}]}}"#
        );
        InstalledMod {
            digest: sha256(json.as_bytes()),
            manifest: Arc::new(read_checked(json.as_bytes()).unwrap()),
        }
    };
    let store = [of("Total Slopification"), of("Glow")];
    let scan = || {
        Msg::Mods(ModMsg::Scanned(Ok(ModScan {
            number: 0,
            store: "/store".into(),
            mods: store.to_vec(),
            commanders: HashMap::new(),
            downloaded: Default::default(),
        })))
    };
    let phone = Size::new(360.0, 640.0);
    let (mut l, _) = lobby("Vesper");
    l.update(scan());
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::Mods(ModMsg::Add(store[0].digest)));
    shot("shaders-on-single", "Lagoon", WIDE, &l);
    l.update(Msg::ShadersOff(vec!["gpu_renderer", "mod_shaders"]));
    shot("shaders-off-single", "Lagoon", WIDE, &l);
    shot("shaders-off-single-narrow", "Frost", phone, &l);
    let mut pair = room(4);
    for at in [0, 1] {
        pass(&mut pair, at, scan());
    }
    for m in &store {
        pass(&mut pair, 0, Msg::Mods(ModMsg::Add(m.digest)));
    }
    for at in [0, 1] {
        pass(&mut pair, at, scan());
        pass(&mut pair, at, Msg::ShadersOff(vec!["mod_shaders"]));
    }
    shot("shaders-off-host", "Rust", WIDE, &pair[0].0);
    shot("shaders-off-guest", "Ember", WIDE, &pair[1].0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_each_players_own_mod_settings() {
    let json = r#"{"format": 1, "name": "Deep Snow", "version": "1.2", "parts": [], "settings": [
        {"name": "depth", "type": "int", "default": 3, "min": 1, "max": 9},
        {"name": "blizzard", "type": "bool", "default": false},
        {"name": "tracks", "type": "bool", "default": true, "scope": "client"},
        {"name": "flakes", "type": "choice", "default": "some", "choices": ["none", "some", "many"], "scope": "client"},
        {"name": "glare", "type": "int", "default": 40, "min": 0, "max": 100, "scope": "client"}]}"#;
    let snow = InstalledMod {
        digest: sha256(json.as_bytes()),
        manifest: Arc::new(read_checked(json.as_bytes()).unwrap()),
    };
    let scan = || {
        Msg::Mods(ModMsg::Scanned(Ok(ModScan {
            number: 0,
            store: "/store".into(),
            mods: vec![snow.clone()],
            commanders: HashMap::new(),
            downloaded: Default::default(),
        })))
    };
    let mut pair = room(4);
    pass(&mut pair, 0, scan());
    pass(&mut pair, 0, Msg::Mods(ModMsg::Add(snow.digest)));
    for at in [0, 1] {
        pass(&mut pair, at, scan());
    }
    let set = |name: &str, v: &str| Msg::Mods(ModMsg::Set(0, name.into(), v.into()));
    pass(&mut pair, 0, set("blizzard", "1"));
    pass(&mut pair, 1, scan());
    pass(&mut pair, 1, set("tracks", "0"));
    pass(&mut pair, 1, set("flakes", "many"));
    for at in [0, 1] {
        pass(&mut pair, at, Msg::RoomRules(true));
    }
    shot("own-mod-settings-host", "Rust", WIDE, &pair[0].0);
    shot("own-mod-settings-guest", "Ember", WIDE, &pair[1].0);
    let phone = Size::new(360.0, 640.0);
    shot("own-mod-settings-narrow", "Frost", phone, &pair[1].0);
}

/// A room whose host plays with the first two of `mods`, which the guest doesn't have, with the
/// list of its mods open for both. Gives the first.
fn room_with_a_strangers_mod() -> ([(Lobby, PublicKey); 2], Digest) {
    let mut pair = room(4);
    let versions = mods(&mut pair[1].0);
    let digest = versions[0].digest;
    pass(&mut pair, 1, Msg::Tab(Tab::Room));
    let here = versions[..2].iter().map(|v| {
        let json = format!(
            r#"{{"format": 1, "name": "{}", "version": "1.2", "description": "{}", "parts": []}}"#,
            v.name, v.description
        );
        InstalledMod {
            digest: v.digest,
            manifest: Arc::new(read_checked(json.as_bytes()).unwrap()),
        }
    });
    let scan = ModScan {
        number: 0,
        store: "/store".into(),
        mods: here.collect(),
        commanders: HashMap::new(),
        downloaded: Default::default(),
    };
    pass(&mut pair, 0, Msg::Mods(ModMsg::Scanned(Ok(scan))));
    for v in &versions[..2] {
        pass(&mut pair, 0, Msg::Mods(ModMsg::Add(v.digest)));
    }
    for at in [0, 1] {
        pass(&mut pair, at, Msg::RoomRules(true));
    }
    (pair, digest)
}

#[test]
fn a_mod_of_a_room_opens_its_page_when_pressed() {
    let (mut pair, digest) = room_with_a_strangers_mod();
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for at in [0, 1] {
        let mut ui = Simulator::with_size(iced::Settings::default(), RULES, ui::view(&pair[at].0));
        ui.click("1. Hotkeys 1.2").unwrap();
        let pressed: Vec<Msg> = ui.into_messages().collect();
        for m in pressed {
            pass(&mut pair, at, m);
        }
        let l = &pair[at].0;
        let row = l.page_mod(l.page_readme().unwrap()).unwrap();
        assert_eq!(row.label.digest, digest);
    }
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_a_mod_of_a_room() {
    let (mut pair, digest) = room_with_a_strangers_mod();
    let phone = Size::new(360.0, 640.0);
    shot("room-mod-list-host", "Rust", RULES, &pair[0].0);
    shot("room-mod-list-guest", "Rust", RULES, &pair[1].0);
    let on_the_long_one = Some(Point::new(300.0, 699.0));
    shot_with(
        "room-mod-list-hover",
        "Rust",
        RULES,
        &pair[1].0,
        on_the_long_one,
    );
    let tall = Size::new(360.0, 1500.0);
    shot("room-mod-list-narrow", "Frost", tall, &pair[0].0);
    let open = || Msg::Mods(ModMsg::Readme(ReadmeMsg::OpenGame(digest)));
    pass(&mut pair, 1, open());
    pass(&mut pair, 0, open());
    shot("room-mod-page-guest", "Rust", WIDE, &pair[1].0);
    shot("room-mod-page-host", "Lagoon", WIDE, &pair[0].0);
    shot("room-mod-page-narrow", "Frost", phone, &pair[1].0);
}

#[test]
fn a_colour_is_picked_from_its_list() {
    let pair = room(4);
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&pair[0].0));
    // the swatch on the host's own list, then the second colour below it
    for at in [(584.0, 128.0), (640.0, 225.0)] {
        let position = iced::Point::from(at);
        ui.point_at(position);
        let moved = iced::mouse::Event::CursorMoved { position };
        ui.simulate([iced::Event::Mouse(moved)]);
        ui.simulate(iced_test::simulator::click());
    }
    let picked: Vec<Msg> = ui.into_messages().collect();
    assert!(
        picked
            .iter()
            .any(|m| matches!(m, Msg::SeatColor(0, c) if ![0, 1, 2].contains(c))),
        "{picked:?}"
    );
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_setup_and_games() {
    let first = || Lobby::new("/cfg".into(), Settings::default(), key(), NOW).0;
    let mut l = first();
    l.update(Msg::BtmDefaults(BtmConfig::default()));
    shot("setup-1-looking", "Frost", WIDE, &l);
    l.update(Msg::GameDirsFound(Vec::new()));
    shot("setup-3-further", "Lagoon", WIDE, &l);
    l.update(Msg::GameDirsFound(Vec::new()));
    l.update(Msg::FormName("Vesper".into()));
    shot("setup-4-missing", "Eclipse", WIDE, &l);
    let mut l = first();
    l.update(Msg::BtmDefaults(BtmConfig::default()));
    l.update(Msg::FormName("Vesper".into()));
    let steam = "/home/me/.steam/steam/steamapps/common/Total Annihilation";
    let gog = "/home/me/Games/Heroic/Total Annihilation";
    l.update(Msg::GameDirsFound(vec![steam.into(), gog.into()]));
    shot("setup-2-found", "Rust", WIDE, &l);

    let (mut l, _) = lobby("Vesper");
    shot("games-empty", "Lagoon", WIDE, &l);
    list(&mut l);
    shot("games", "Rust", WIDE, &l);
    shot("games-large", "Lagoon", Size::new(1916.0, 1159.0), &l);
    shot("games-narrow", "Frost", Size::new(360.0, 640.0), &l);
    shot("games-short", "Frost", Size::new(760.0, 640.0), &l);
    shot("games-smallest", "Ember", Size::new(360.0, 320.0), &l);
    l.update(Msg::PointGame(format!("{:016x}", 3)));
    shot("games-pointed", "Lagoon", WIDE, &l);
    l.update(Msg::OpenHostForm);
    shot("host", "Lagoon", WIDE, &l);
    l.update(Msg::OpenMapPicker);
    l.update(Msg::PickMap("Painted Shelf".into()));
    shot("map-picker", "Rust", WIDE, &l);
    shot("map-picker-tall", "Rust", Size::new(860.0, 1100.0), &l);
    shot("map-picker-narrow", "Rust", Size::new(360.0, 640.0), &l);
    let (mut l, _) = lobby("Vesper");
    l.update(Msg::OpenSinglePlayer);
    shot("single", "Lagoon", WIDE, &l);
    shot("single-narrow", "Frost", Size::new(360.0, 640.0), &l);
    l.update(Msg::PlaySingle);
    l.update(Msg::BtmStarted(Ok(())));
    shot("single-running", "Ember", WIDE, &l);
    let (mut l, _) = lobby("Vesper");
    l.update(Msg::Connected(Err("no relay answered".into())));
    shot("games-offline", "Eclipse", WIDE, &l);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_a_room_and_its_match() {
    let mut pair = room(4);
    shot("room-host", "Rust", WIDE, &pair[0].0);
    shot(
        "room-host-narrow",
        "Frost",
        Size::new(360.0, 640.0),
        &pair[0].0,
    );
    shot("room-guest", "Ember", WIDE, &pair[1].0);
    pass(&mut pair, 1, Msg::Ready(false));
    shot("room-host-waits", "Rust", WIDE, &pair[0].0);
    shot("room-guest-asked", "Ember", WIDE, &pair[1].0);
    let phone = Size::new(360.0, 640.0);
    shot("room-guest-asked-narrow", "Frost", phone, &pair[1].0);
    pass(&mut pair, 1, Msg::Ready(true));
    pass(&mut pair, 0, Msg::RoomRules(true));
    shot("room-rules", "Lagoon", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::RoomRules(false));
    mods(&mut pair[0].0);
    let store: Vec<InstalledMod> = ["Test build", "Manual control", "Test  build"]
        .iter()
        .map(|name| {
            let json =
                format!(r#"{{"format": 1, "name": "{name}", "version": "1.0", "parts": []}}"#);
            InstalledMod {
                digest: sha256(json.as_bytes()),
                manifest: Arc::new(read_checked(json.as_bytes()).unwrap()),
            }
        })
        .collect();
    let digests: Vec<_> = store.iter().map(|m| m.digest).collect();
    pass(
        &mut pair,
        0,
        Msg::Mods(ModMsg::Found {
            digests: digests.clone(),
            versions: Vec::new(),
        }),
    );
    pass(
        &mut pair,
        0,
        Msg::Mods(ModMsg::Scanned(Ok(ModScan {
            number: 0,
            store: "/store".into(),
            mods: store,
            commanders: HashMap::new(),
            downloaded: Default::default(),
        }))),
    );
    pass(&mut pair, 0, Msg::Mods(ModMsg::Choose(digests[1], None)));
    shot("room-mods", "Rust", WIDE, &pair[0].0);
    shot(
        "room-mods-narrow",
        "Frost",
        Size::new(360.0, 640.0),
        &pair[0].0,
    );
    pass(&mut pair, 0, Msg::Mods(ModMsg::Show(ModFilter::Installed)));
    shot("room-mods-installed", "Lagoon", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::Tab(Tab::Room));
    pass(&mut pair, 0, Msg::RoomRules(true));
    pass(&mut pair, 0, Msg::Mods(ModMsg::Add(digests[0])));
    shot("room-rules-mods", "Rust", WIDE, &pair[0].0);
    let made = |name: &str, files: &[&str]| {
        let parts: Vec<String> = files
            .iter()
            .map(|f| {
                let digest = sha256(format!("{name} {f}").as_bytes());
                format!(r#"{{"kind": "data", "digest": "{digest}", "path": "{f}"}}"#)
            })
            .collect();
        let parts = parts.join(", ");
        let json =
            format!(r#"{{"format": 1, "name": "{name}", "version": "1.0", "parts": [{parts}]}}"#);
        InstalledMod {
            digest: sha256(json.as_bytes()),
            manifest: Arc::new(read_checked(json.as_bytes()).unwrap()),
        }
    };
    let clash = vec![
        made("Slow tanks", &["units/armstump.fbi"]),
        made(
            "Tank pack",
            &["units/armstump.fbi", "units/corraid.fbi", "units/new.fbi"],
        ),
    ];
    let list: Vec<RoomMod> = clash.iter().map(|m| RoomMod::new(m.digest)).collect();
    let scan = ModScan {
        number: 0,
        store: "/store".into(),
        mods: clash,
        commanders: HashMap::new(),
        downloaded: Default::default(),
    };
    pass(&mut pair, 0, Msg::Mods(ModMsg::Scanned(Ok(scan))));
    let pack = Pack::named("Friday tanks", list, &[]).unwrap();
    let id = pack.id.clone();
    pass(&mut pair, 0, Msg::Packs(PackMsg::Saved(vec![pack], None)));
    pass(
        &mut pair,
        0,
        Msg::Packs(PackMsg::Pick(Source::Pack(PackRef::own(id)))),
    );
    shot("room-pack-asked", "Rust", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::Packs(PackMsg::Answer(true)));
    shot("room-conflict", "Rust", Size::new(860.0, 900.0), &pair[0].0);
    pass(&mut pair, 0, Msg::RoomRules(false));
    pass(&mut pair, 0, Msg::Mods(ModMsg::Remove(1)));
    pass(&mut pair, 0, Msg::Mods(ModMsg::Remove(0)));
    pass(&mut pair, 0, Msg::Tab(Tab::Room));
    pass(&mut pair, 0, Msg::Tab(Tab::Settings));
    shot("room-settings", "Rust", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::JoinRule(JoinRule::Nobody));
    let (game, btm) = match pair[0].0.session() {
        Session::Host(h) => {
            let room = h.room.as_ref().unwrap();
            (room.game().to_string(), room.btm().to_string())
        }
        s => panic!("{s:?}"),
    };
    for name in ["Marrow", "Quill"] {
        let body = Body::Join {
            name: name.into(),
            btm: btm.clone(),
            can_ready: false,
        };
        pair[0].0.update(Msg::Incoming(Incoming {
            sender: key(),
            created_at: NOW,
            message: Message {
                game: game.clone(),
                body,
            },
        }));
    }
    shot("room-asked", "Rust", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::Tab(Tab::Room));
    pass(&mut pair, 1, Msg::Ready(true));
    pass(&mut pair, 0, Msg::Start);
    pass(&mut pair, 0, Msg::BtmStarted(Ok(())));
    shot("match", "Ember", WIDE, &pair[0].0);
    let ended = |outcome, code| {
        Msg::BtmEnded(Ok(Ended {
            outcome,
            code: Some(code),
            lockstep: (code != 0).then(|| "lockstep: state differs at frame 18200\n".into()),
            log: Some(BtmLog {
                path: "/home/me/.local/share/btm-lobby/logs/btm-20261224-201400.log".into(),
                errors: code as usize,
                warnings: 0,
            }),
            rejoin: None,
        }))
    };
    pass(&mut pair, 0, ended(Outcome::Desync, 4));
    shot("outcome-desync", "Rust", WIDE, &pair[0].0);
    shot_after("outcome-selected", "Rust", WIDE, &pair[0].0, |ui| {
        let differed = "lockstep: state differs at frame 18200";
        let at = ui.find(differed).unwrap().bounds();
        let end = Point::new(at.x + at.width, at.center_y());
        drag(ui, Point::new(at.x, at.center_y()), end);
    });
    let mut pair = room(3);
    pass(&mut pair, 0, Msg::Start);
    pass(&mut pair, 0, Msg::BtmStarted(Ok(())));
    pass(&mut pair, 0, ended(Outcome::Finished, 0));
    shot("outcome", "Lagoon", WIDE, &pair[0].0);

    let mut pair = room(10);
    for slot in 3..10 {
        pass(&mut pair, 0, Msg::AddComputer(slot));
    }
    shot("room-ten", "Eclipse", WIDE, &pair[0].0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_coming_back_into_a_match() {
    let mut pair = room(3);
    let token = match pair[0].0.session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    let flags = Msg::MatchFlags {
        token,
        rejoin: true,
        watch: false,
        options: true,
    };
    pass(&mut pair, 0, flags);
    pass(&mut pair, 0, Msg::RoomRules(true));
    pass(&mut pair, 1, Msg::RoomRules(true));
    shot("rejoin-room-rules-host", "Rust", WIDE, &pair[0].0);
    shot("rejoin-room-rules-guest", "Rust", WIDE, &pair[1].0);
    pass(&mut pair, 1, Msg::Ready(true));
    pass(&mut pair, 0, Msg::Start);
    pass(&mut pair, 0, Msg::BtmStarted(Ok(())));
    pass(&mut pair, 1, Msg::BtmStarted(Ok(())));
    let dropped = Msg::BtmEnded(Ok(Ended {
        outcome: Outcome::ConnectionLost,
        code: Some(3),
        lockstep: Some("the connection to the host was lost\n".into()),
        log: None,
        rejoin: Some(300),
    }));
    pass(&mut pair, 1, dropped);
    pass(&mut pair, 1, Msg::Tick(NOW + 28));
    shot("rejoin-outcome", "Rust", WIDE, &pair[1].0);
    let narrow = Size::new(360.0, 640.0);
    shot("rejoin-outcome-narrow", "Rust", narrow, &pair[1].0);
    pass(&mut pair, 1, Msg::CloseOutcome);
    let host = pair[0].1;
    let (game, content) = match pair[0].0.session() {
        Session::Host(h) => {
            let room = h.room.as_ref().expect("a room");
            (room.game().to_string(), room.listing())
        }
        s => panic!("{s:?}"),
    };
    let listing = Listing {
        game,
        host,
        created_at: NOW + 28,
        expires_at: Some(NOW + 148),
        content,
    };
    pass(&mut pair, 1, Msg::Listing(listing));
    shot("rejoin-games", "Lagoon", WIDE, &pair[1].0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_match_options() {
    let mut pair = room(3);
    let token = match pair[0].0.session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    let flags = |options| Msg::MatchFlags {
        token,
        rejoin: true,
        watch: true,
        options,
    };
    pass(&mut pair, 0, Msg::RoomRules(true));
    pass(&mut pair, 1, Msg::RoomRules(true));
    pass(&mut pair, 0, flags(false));
    shot("options-old-btm", "Rust", RULES, &pair[0].0);
    pass(&mut pair, 0, flags(true));
    let options = MatchOptions {
        mapped: true,
        sight: Sight::Circular,
        metal: 5000,
        ..MatchOptions::default()
    };
    pass(&mut pair, 0, Msg::MatchOptions(options));
    shot("options-host", "Rust", RULES, &pair[0].0);
    shot("options-guest", "Rust", RULES, &pair[1].0);
    let narrow = Size::new(360.0, 1400.0);
    shot("options-narrow", "Rust", narrow, &pair[0].0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_watching_a_match() {
    let mut pair = room(3);
    let token = match pair[0].0.session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    let flags = Msg::MatchFlags {
        token,
        rejoin: true,
        watch: true,
        options: true,
    };
    pass(&mut pair, 0, flags);
    pass(&mut pair, 0, Msg::WatchOn(true));
    pass(&mut pair, 0, Msg::WatchWho(JoinRule::Everyone));
    pass(&mut pair, 0, Msg::RoomRules(true));
    pass(&mut pair, 1, Msg::RoomRules(true));
    shot("watch-room-rules-host", "Rust", WIDE, &pair[0].0);
    shot("watch-room-rules-guest", "Rust", WIDE, &pair[1].0);
    pass(&mut pair, 1, Msg::Ready(true));
    pass(&mut pair, 0, Msg::Start);
    pass(&mut pair, 0, Msg::BtmStarted(Ok(())));
    // the host's lobby and one that only watches, in place of the guest's
    let [hosting, _] = pair;
    let mut pair = [hosting, lobby("Onlooker")];
    let host = pair[0].1;
    let (game, content) = match pair[0].0.session() {
        Session::Host(h) => {
            let room = h.room.as_ref().expect("a room");
            (room.game().to_string(), room.listing())
        }
        s => panic!("{s:?}"),
    };
    let listing = Listing {
        game: game.clone(),
        host,
        created_at: NOW,
        expires_at: Some(NOW + 120),
        content,
    };
    pass(&mut pair, 1, Msg::Listing(listing));
    shot("watch-games", "Lagoon", WIDE, &pair[1].0);
    let narrow = Size::new(360.0, 640.0);
    shot("watch-games-narrow", "Lagoon", narrow, &pair[1].0);
    let fx = pass(&mut pair, 1, Msg::Watch { game, host });
    discovered(&mut pair, 1, &fx);
    pass(&mut pair, 1, Msg::BtmStarted(Ok(())));
    shot("watch-room", "Ember", WIDE, &pair[1].0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_messages() {
    let (mut l, me) = lobby("Vesper");
    let phone = Size::new(360.0, 640.0);
    l.update(Msg::Tab(Tab::Messages));
    shot("messages-none", "Ember", WIDE, &l);
    let [ann, orrin, marrow, _] = people(&mut l);
    let ridge = "Painted Shelf again. I want another try at holding the north ridge, now that I know where the metal is.";
    let said = [
        (orrin, me, "Thanks for the game yesterday.", 90_000),
        (marrow, me, "Hi, is your room still open?", 4000),
        (ann, me, "Are you on tonight?", 700),
        (me, ann, "Yes, from nine. Which map?", 640),
        (ann, me, ridge, 500),
        (ann, me, "I'll host.", 30),
    ];
    for (from, to, text, before) in said {
        let dm = Dm::new(from, to, text, NOW - before).unwrap();
        l.update(Msg::Dms(DmMsg::Arrived(dm)));
    }
    let spam = Dm::new(key(), me, "Cheap coins, today only", NOW - 200).unwrap();
    let spammer = spam.from;
    l.update(Msg::Dms(DmMsg::Arrived(spam)));
    l.update(Msg::Users(HashMap::from([(spammer, false)])));
    l.update(Msg::Dms(DmMsg::Open(spammer)));
    l.update(Msg::Dms(DmMsg::ShowOutsiders(true)));
    shot("messages-outsider", "Rust", WIDE, &l);
    l.update(Msg::Dms(DmMsg::ShowOutsiders(false)));
    l.update(Msg::Dms(DmMsg::Close));
    l.update(Msg::Dms(DmMsg::ShowRequests(false)));
    shot("messages-list", "Lagoon", WIDE, &l);
    shot("messages-list-narrow", "Frost", phone, &l);
    l.update(Msg::Dms(DmMsg::Open(marrow)));
    shot("messages-requests", "Lagoon", WIDE, &l);
    shot("messages-request-narrow", "Frost", phone, &l);
    l.update(Msg::Profile(ProfileMsg::Open(marrow)));
    shot("profile-of-a-stranger", "Rust", WIDE, &l);
    l.update(Msg::Profile(ProfileMsg::Back));
    l.update(Msg::Dms(DmMsg::Close));
    shot("messages-requests-narrow", "Frost", phone, &l);
    l.update(Msg::Tab(Tab::Games));
    shot("games-unread", "Rust", WIDE, &l);
    shot("games-unread-narrow", "Rust", phone, &l);
    l.update(Msg::Dms(DmMsg::Open(ann)));
    l.update(Msg::Dms(DmMsg::Input("See you there.".into())));
    let fx = l.update(Msg::Dms(DmMsg::Send));
    let [Effect::Dms(DmEffect::Send(dm))] = &fx[..] else {
        panic!("{fx:?}");
    };
    l.update(Msg::Dms(DmMsg::Sent {
        peer: ann,
        id: dm.id,
        result: Err("no relay connected".into()),
    }));
    l.update(Msg::Dms(DmMsg::Input("Bring Orrin".into())));
    shot("messages", "Rust", WIDE, &l);
    shot("messages-narrow", "Frost", phone, &l);
    l.update(Msg::Profile(ProfileMsg::Open(ann)));
    shot("profile-message", "Rust", WIDE, &l);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_the_nsec_backup() {
    let (mut first, _) = Lobby::new("/cfg".into(), Settings::default(), key(), NOW);
    first.update(Msg::GameDirsFound(vec!["/games/ta".into()]));
    shot("import-setup", "Rust", WIDE, &first);
    shot(
        "import-setup-narrow",
        "Frost",
        Size::new(360.0, 640.0),
        &first,
    );
    let (mut l, _) = lobby("Vesper");
    let phone = Size::new(360.0, 640.0);
    list(&mut l);
    shot("backup-banner", "Rust", WIDE, &l);
    shot("backup-banner-narrow", "Frost", phone, &l);
    l.update(Msg::Tab(Tab::Settings));
    shot("backup-settings", "Rust", WIDE, &l);
    shot("backup-settings-tall", "Rust", Size::new(860.0, 1300.0), &l);
    l.update(Msg::Backup(BackupMsg::Open));
    shot("backup-about", "Rust", WIDE, &l);
    shot(
        "backup-about-smallest",
        "Frost",
        Size::new(360.0, 320.0),
        &l,
    );
    l.update(Msg::Backup(BackupMsg::OpenImport));
    shot("import", "Rust", WIDE, &l);
    l.update(Msg::Backup(BackupMsg::Type("nsec1nope".to_string().into())));
    let wrong = "this isn't an nsec, which starts with nsec1".into();
    l.update(Msg::Backup(BackupMsg::Imported(Err(wrong))));
    shot("import-failed-narrow", "Frost", phone, &l);
    l.update(Msg::Backup(BackupMsg::Open));
    l.update(Msg::Backup(BackupMsg::View));
    let nsec = Identity::generate().nsec();
    l.update(Msg::Backup(BackupMsg::Read(nsec)));
    shot("backup-shown", "Rust", WIDE, &l);
    shot("backup-shown-narrow", "Frost", phone, &l);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_people_mods_and_settings() {
    let (mut l, _) = lobby("Vesper");
    people(&mut l);
    l.update(Msg::Tab(Tab::Friends));
    shot("friends-few", "Lagoon", WIDE, &l);
    shot("friends-narrow", "Frost", Size::new(360.0, 640.0), &l);
    let (follows, followers) = (l.follows().to_vec(), l.followers().to_vec());
    l.update(Msg::Follows(Ok(Vec::new())));
    l.update(Msg::Followers(Ok(Vec::new())));
    shot("friends-none", "Ember", WIDE, &l);
    // and two who have set no name
    let more = |keys: &[PublicKey]| [keys, &[key()]].concat();
    l.update(Msg::Follows(Ok(more(&follows))));
    l.update(Msg::Followers(Ok(more(&followers))));
    shot("friends", "Rust", WIDE, &l);
    let blocked = followers[1];
    l.update(Msg::Block(blocked));
    shot("friends-blocked", "Lagoon", WIDE, &l);
    l.update(Msg::Profile(ProfileMsg::Open(blocked)));
    shot("profile-blocked", "Rust", WIDE, &l);
    l.update(Msg::Profile(ProfileMsg::Back));
    l.update(Msg::Unblock(blocked));
    let versions = mods(&mut l);
    shot("mods", "Rust", WIDE, &l);
    let on_a_mod = Some(Point::new(300.0, 250.0));
    shot_with("mods-pointed-at", "Eclipse", WIDE, &l, on_a_mod);
    ask_to_install(&mut l, &versions, 1);
    shot("mods-install", "Rust", WIDE, &l);
    l.update(Msg::Mods(ModMsg::ClosePrompt));
    l.update(Msg::OpenHostForm);
    shot("mods-for-game", "Rust", WIDE, &l);
    l.update(Msg::CloseHostForm);
    let row = l.mod_rows().into_iter().find(|r| r.label.name == "Hotkeys");
    let row = row.unwrap();
    let readme = |m| Msg::Mods(ModMsg::Readme(m));
    let of = Subject::from(row.key.clone().unwrap());
    l.update(readme(ReadmeMsg::Open(Box::new(row))));
    comments(&mut l, &of);
    shot("readme", "Rust", WIDE, &l);
    let tall = Size::new(860.0, 1900.0);
    shot("readme-comments", "Rust", tall, &l);
    let outsiders = |on| {
        let m = CommentMsg::ShowOutsiders(on);
        Msg::Mods(ModMsg::Comment(of.clone(), m))
    };
    l.update(outsiders(true));
    shot("readme-comments-outsiders", "Rust", tall, &l);
    l.update(outsiders(false));
    // the mark of the mod's author
    let mark = iced::Point::new(206.0, 1179.0);
    shot_with("readme-comments-author", "Rust", tall, &l, Some(mark));
    let circle = iced::Point::new(350.0, 422.0);
    shot_with("readme-circle", "Rust", WIDE, &l, Some(circle));
    let tall = Size::new(360.0, 2400.0);
    shot("readme-comments-narrow", "Frost", tall, &l);
    shot("readme-large", "Eclipse", Size::new(1916.0, 1159.0), &l);
    shot("readme-narrow", "Frost", Size::new(360.0, 640.0), &l);
    let ask = |to: &str| Msg::Link(LinkMsg::Ask(to.into()));
    l.update(ask("https://mods.example/guide#keys"));
    shot("readme-link", "Lagoon", WIDE, &l);
    shot("readme-link-narrow", "Frost", Size::new(360.0, 640.0), &l);
    l.update(ask("docs/more.md"));
    shot("readme-link-refused", "Rust", WIDE, &l);
    l.update(Msg::Link(LinkMsg::Close));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    shot("publish-from-a-page", "Rust", WIDE, &l);
    l.update(Msg::Mods(ModMsg::ClosePublish));
    l.update(readme(ReadmeMsg::Close));
    shot("mods-large", "Lagoon", Size::new(1916.0, 1159.0), &l);
    l.update(Msg::Mods(ModMsg::Page(2)));
    shot("mods-page-3", "Ember", WIDE, &l);
    let json = br#"{"format": 1, "name": "Manual control", "version": "1.0", "parts": []}"#;
    let installed = |json: &[u8]| InstalledMod {
        digest: sha256(json),
        manifest: Arc::new(read_checked(json).unwrap()),
    };
    let mine = installed(json);
    let mut store = vec![mine];
    for i in 0..40 {
        let json = format!(
            r#"{{"format": 1, "name": "Test build", "version": "0.{}", "description": "{i}", "parts": []}}"#,
            9 - i / 5
        );
        store.push(installed(json.as_bytes()));
    }
    let build = store[1].digest;
    let with_settings = br#"{"format": 1, "name": "Manual control", "version": "0.4", "description": "Drive one unit yourself with the keyboard", "parts": [], "settings": [{"name": "range_ring", "type": "bool", "default": true}, {"name": "look_ahead", "type": "bool", "default": true}]}"#;
    store[0] = installed(with_settings);
    let digest = store[0].digest;
    let all: Vec<_> = store.iter().map(|m| m.digest).collect();
    l.update(Msg::Mods(ModMsg::Scanned(Ok(ModScan {
        number: 0,
        store: "/store".into(),
        mods: store,
        commanders: HashMap::new(),
        downloaded: Default::default(),
    }))));
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Installed)));
    l.update(Msg::Mods(ModMsg::Found {
        digests: all,
        versions: Vec::new(),
    }));
    shot("mods-installed", "Eclipse", WIDE, &l);
    let row = l.mod_rows().remove(0);
    l.update(readme(ReadmeMsg::Open(Box::new(row))));
    shot("mod-page-local", "Lagoon", WIDE, &l);
    l.update(readme(ReadmeMsg::Close));
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(digest))));
    shot("mods-uninstall", "Rust", WIDE, &l);
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(build))));
    shot("mods-uninstall-all", "Rust", WIDE, &l);
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Topic(Topic::Graphics))));
    shot("mods-topic", "Frost", WIDE, &l);
    l.update(Msg::Mods(ModMsg::OpenPublish));
    l.update(Msg::Mods(ModMsg::PublishByHand(true)));
    l.update(Msg::Mods(ModMsg::PublishTopic(Topic::Units, true)));
    shot("publish", "Lagoon", WIDE, &l);
    l.update(Msg::Mods(ModMsg::ClosePublish));
    l.update(Msg::Tab(Tab::Settings));
    l.update(Msg::NotifyOf(News::Joined, false));
    l.update(Msg::NotifyOf(News::ModUpdate, false));
    shot("settings", "Frost", Size::new(860.0, 900.0), &l);
    shot("settings-narrow", "Rust", Size::new(360.0, 640.0), &l);
    let schema = r#"{"schema": 1, "settings": [
        {"key": "size", "label": "Match size", "help": "The size matches run at.", "type": "size", "default": "640x480", "min": "640x480", "max": "7680x4320", "choices": ["native"]},
        {"key": "graphics_card", "label": "Graphics card", "help": "On a PC with two: display runs btm on the one that shows the screen, fast on the fastest, for mods with heavy shaders.", "type": "choice", "default": "display", "choices": ["display", "fast"]},
        {"key": "gpu_renderer", "label": "GPU renderer", "help": "Draw the game on the graphics adapter.", "type": "bool", "default": false}]}"#;
    l.update(Msg::BtmSettings(Ok(BtmSettings {
        path: "/home/me/.config/btm/btm-config.toml".into(),
        settings: parse_schema(schema).unwrap(),
        values: [("graphics_card".to_string(), Value::Text("fast".into()))].into(),
        in_file: ["graphics_card".to_string()].into(),
    })));
    shot("settings-btm", "Frost", Size::new(860.0, 1300.0), &l);
}

/// A lobby with one installed mod for each of `names`, all of which have a newer version.
fn outdated(names: &[&str]) -> Lobby {
    outdated_with(names).0
}

/// The same with what the relays have of those mods.
fn outdated_with(names: &[&str]) -> (Lobby, Vec<ModListing>, Vec<ModVersion>) {
    let (mut l, _) = lobby("Vesper");
    let keys = Identity::generate();
    let mut store = Vec::new();
    let (mut listings, mut versions) = (Vec::new(), Vec::new());
    for (i, name) in names.iter().enumerate() {
        for (version, at) in [("1.3", NOW), ("1.2", NOW - 9)] {
            let json = format!(
                r#"{{"format": 1, "name": "{name}", "version": "{version}", "parts": []}}"#
            );
            let digest = sha256(json.as_bytes());
            let draft = ModDraft {
                mod_id: format!("mod-{i}"),
                digest,
                size: 1,
                name: (*name).into(),
                version: version.into(),
                url: ELSEWHERE.parse().unwrap(),
                sources: PartSources::default(),
                description: "A mod to try the list with".into(),
                topics: Vec::new(),
                readme: None,
            };
            let (v, listing) = draft.to_events(keys.keys(), at.into(), at.into()).unwrap();
            versions.push(ModVersion::from_event(&v).unwrap());
            if at == NOW {
                listings.push(ModListing::from_event(&listing).unwrap());
            } else {
                store.push(InstalledMod {
                    digest,
                    manifest: Arc::new(read_checked(json.as_bytes()).unwrap()),
                });
            }
        }
    }
    l.update(Msg::Follows(Ok(vec![keys.public_key()])));
    let digests = store.iter().map(|m| m.digest).collect();
    l.update(Msg::Mods(ModMsg::Scanned(Ok(ModScan {
        number: 0,
        store: "/store".into(),
        mods: store,
        commanders: HashMap::new(),
        downloaded: Default::default(),
    }))));
    let first = versions.iter().filter(|v| v.version == "1.2");
    let fx = l.update(Msg::Mods(ModMsg::Publishers {
        digests,
        result: Ok((first.cloned().collect(), true)),
    }));
    let asked = fx.into_iter().find_map(|e| match e {
        Effect::Mods(ModEffect::Updates(of)) => Some(of),
        _ => None,
    });
    l.update(Msg::Mods(ModMsg::Updates {
        mods: asked.expect("a look for updates"),
        result: Ok((listings.clone(), versions.clone())),
    }));
    (l, listings, versions)
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_mod_updates() {
    let mut l = outdated(&["Hotkeys"]);
    list(&mut l);
    shot("games-mod-update", "Rust", WIDE, &l);
    let all = ["Hotkeys", "Christmas", "Snowman", "Tank pack", "Wreckage"];
    let mut l = outdated(&all);
    list(&mut l);
    shot("games-mod-updates", "Lagoon", WIDE, &l);
    let narrow = Size::new(360.0, 640.0);
    shot("games-mod-updates-narrow", "Frost", narrow, &l);
    l.update(Msg::Mods(ModMsg::ShowUpdates));
    shot("mods-updates", "Rust", WIDE, &l);
    shot("mods-updates-narrow", "Frost", narrow, &l);

    let (mut l, listings, versions) = outdated_with(&["Hotkeys", "Christmas"]);
    l.update(Msg::OpenHostForm);
    let fx = l.update(Msg::Tab(Tab::Mods));
    let token = fx.into_iter().find_map(|e| match e {
        Effect::Mods(ModEffect::Catalog { token, .. }) => Some(token),
        _ => None,
    });
    l.update(Msg::Mods(ModMsg::Catalog {
        token: token.expect("a catalog query"),
        result: Ok((listings, versions)),
    }));
    shot("mods-updates-for-game-narrow", "Frost", narrow, &l);
    shot("mods-updates-for-game", "Rust", WIDE, &l);

    let mut pair = room_of(
        [
            {
                let l = outdated(&["Hotkeys", "Christmas", "Snowman"]);
                let me = l.me();
                (l, me)
            },
            lobby("Tessellate"),
        ],
        3,
    );
    let installed: Vec<Digest> = pair[0]
        .0
        .installed_mods()
        .iter()
        .map(|m| m.digest)
        .collect();
    for d in &installed[..2] {
        pass(&mut pair, 0, Msg::Mods(ModMsg::Add(*d)));
    }
    pass(&mut pair, 0, Msg::RoomRules(true));
    shot("room-mod-updates", "Rust", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::Packs(PackMsg::Bookmark(ModsOf::Game)));
    shot("room-bookmark", "Rust", WIDE, &pair[0].0);
    let mods = pair[0].0.room_mods().unwrap().to_vec();
    let pack = Pack::named("Friday four-way", mods, &[]).unwrap();
    pass(&mut pair, 0, Msg::Packs(PackMsg::CloseSave));
    pass(&mut pair, 0, Msg::Packs(PackMsg::Saved(vec![pack], None)));
    pass(&mut pair, 0, Msg::Packs(PackMsg::PublishGame));
    pass(&mut pair, 0, Msg::Packs(PackMsg::Save));
    shot("room-publish-pack", "Rust", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::Packs(PackMsg::CloseForm));
    shot("room-bookmarked", "Rust", WIDE, &pair[0].0);
    pass(&mut pair, 0, Msg::Mods(ModMsg::Remove(1)));
    pass(&mut pair, 0, Msg::Packs(PackMsg::PublishGame));
    shot("room-publish-name", "Rust", WIDE, &pair[0].0);
    let name = "Friday four-way".to_string();
    pass(&mut pair, 0, Msg::Packs(PackMsg::Name(name)));
    shot("room-replace-pack", "Rust", WIDE, &pair[0].0);
    shot(
        "room-replace-pack-narrow",
        "Frost",
        Size::new(360.0, 640.0),
        &pair[0].0,
    );
    pass(&mut pair, 0, Msg::Packs(PackMsg::CloseSave));
    shot(
        "room-mod-updates-narrow",
        "Frost",
        Size::new(360.0, 900.0),
        &pair[0].0,
    );
}

#[test]
#[ignore = "writes pictures to $BTM_LOBBY_SHOTS"]
fn shots_of_taking_a_mod_down() {
    let (mut l, me) = lobby("Vesper");
    let mut versions = mods(&mut l);
    // the first of them is the player's own
    versions[0].author = me;
    let fx = l.update(Msg::Mods(ModMsg::Refresh));
    let token = fx.into_iter().find_map(|e| match e {
        Effect::Mods(ModEffect::Catalog { token, .. }) => Some(token),
        _ => None,
    });
    l.update(Msg::Mods(ModMsg::Catalog {
        token: token.expect("a catalog query"),
        result: Ok((Vec::new(), versions)),
    }));
    let mut rows = l.mod_rows().into_iter();
    let mut row = rows.find(|r| r.label.author == Some(me)).unwrap();
    row.readme = Some(README.into());
    let open = ReadmeMsg::Open(Box::new(row));
    l.update(Msg::Mods(ModMsg::Readme(open)));
    shot("mod-page-own", "Rust", WIDE, &l);
    l.update(Msg::Mods(ModMsg::AskWithdraw(Some("mod-1".into()))));
    shot("mod-take-down", "Rust", WIDE, &l);
    let narrow = Size::new(360.0, 640.0);
    shot("mod-take-down-narrow", "Rust", narrow, &l);
}

/// The line about newer versions leads to them.
#[test]
fn the_line_about_updates_opens_the_installed_mods() {
    let mut l = outdated(&["Hotkeys"]);
    let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&l));
    ui.click("See it").unwrap();
    let sent: Vec<Msg> = ui.into_messages().collect();
    assert!(matches!(sent[..], [Msg::Mods(ModMsg::ShowUpdates)]));
    for m in sent {
        l.update(m);
    }
    assert_eq!(l.mod_filter(), ModFilter::Installed);
    let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&l));
    assert!(ui.find("Mods (1)").is_ok());
    assert!(ui.find("Update to 1.3").is_ok());
    ui.click("Update all (1)").unwrap();
    let sent: Vec<Msg> = ui.into_messages().collect();
    assert!(matches!(sent[..], [Msg::Mods(ModMsg::UpdateInstalled)]));
}

/// An error on a page can be taken with the mouse and copied.
#[test]
fn an_error_is_selected_by_dragging_over_it() {
    use iced::keyboard::{self, Key, Modifiers, key::Code, key::Physical};
    let (mut l, _) = lobby("Vesper");
    let why = "no relay answered (os error 10060)";
    l.update(Msg::Connected(Err(why.into())));
    let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&l));
    let copy = || {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character("c".into()),
            modified_key: Key::Character("c".into()),
            physical_key: Physical::Code(Code::KeyC),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::COMMAND,
            text: None,
            repeat: false,
        })
    };
    let taken = |s: Vec<iced::event::Status>| s == [iced::event::Status::Captured];
    assert!(!taken(ui.simulate([copy()])));
    let at = ui.find(why).unwrap().bounds();
    let end = Point::new(at.x + at.width, at.center_y());
    drag(&mut ui, Point::new(at.x, at.center_y()), end);
    assert!(taken(ui.simulate([copy()])));
}

/// Each thumb votes, and the player's own takes the vote back.
#[test]
fn a_thumb_is_pressed_to_vote() {
    let (mut l, me) = lobby("Vesper");
    mods(&mut l);
    let row = l.mod_rows().remove(0);
    let of = Subject::from(row.key.clone().unwrap());
    l.update(Msg::Mods(ModMsg::Readme(ReadmeMsg::Open(Box::new(row)))));
    let own = ModMark {
        created_at: NOW,
        vote: Some(Vote::Down),
        ..ModMark::none(me, of.clone())
    };
    l.update(Msg::Mods(ModMsg::Marked(
        MarkChange::Vote(own.vote),
        Ok(own),
    )));
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let t = l.tally(&of).unwrap();
    for (count, want) in [(t.up.all, Some(Vote::Up)), (t.down.all, None)] {
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&l));
        ui.click(count.to_string().as_str()).unwrap();
        let said: Vec<Msg> = ui.into_messages().collect();
        assert!(
            matches!(&said[..], [Msg::Mods(ModMsg::Vote(on, vote))] if *on == of && *vote == want),
            "{said:?}"
        );
    }
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_mod_packs() {
    let (mut l, _) = lobby("Vesper");
    let [ann, ..] = people(&mut l);
    let versions = mods(&mut l);
    let of = |all: &[usize]| {
        let mods = all.iter().map(|i| RoomMod::new(versions[*i].digest));
        mods.collect::<Vec<_>>()
    };
    let mut friday = Pack::named("Friday four-way", of(&[0, 1, 2]), &[]).unwrap();
    friday.description = "What we play on Fridays".into();
    friday.topics = vec![Topic::Units, Topic::Graphics];
    let mut tanks = Pack::named("Only tanks", of(&[2, 5, 6, 7]), &[]).unwrap();
    tanks.created_at = Some(NOW);
    tanks.published = Some(tanks.contents());
    let recent = |title: &str, host, mods| Recent {
        played_at: NOW - 86400,
        title: title.into(),
        map: "Iron Coast".into(),
        host,
        mods,
        events: Default::default(),
    };
    let played = vec![
        recent("Come and play", Some(ann), of(&[0, 5])),
        recent("1v1, no rush", None, of(&[1])),
    ];
    l.update(Msg::Packs(PackMsg::Saved(
        vec![friday.clone(), tanks],
        None,
    )));
    l.update(Msg::Packs(PackMsg::Recent(played)));
    let fx = l.update(Msg::Packs(PackMsg::Show(true)));
    let token = fx.into_iter().find_map(|e| match e {
        Effect::Packs(PackEffect::Catalog { token, .. }) => Some(token),
        _ => None,
    });
    let theirs = |author, id: &str, name: &str, mods| PublishedPack {
        author,
        created_at: NOW,
        event: EventId::from_byte_array([1; 32]),
        id: id.into(),
        body: PackBody::Listed(PackContent {
            name: name.into(),
            description: "Snow on everything, and the music for it".into(),
            topics: vec![Topic::Graphics, Topic::Sound],
            mods,
            versions: Vec::new(),
            forked_from: None,
        }),
    };
    l.update(Msg::Packs(PackMsg::Catalog {
        token: token.expect("a query"),
        result: Ok(vec![
            theirs(ann, "winter", "Winter", of(&[1, 2])),
            theirs(key(), "big", "Big armies", of(&[5, 6, 7, 8, 9])),
        ]),
    }));
    shot("packs", "Rust", WIDE, &l);
    shot("packs-narrow", "Frost", Size::new(360.0, 640.0), &l);
    l.update(Msg::Packs(PackMsg::Open(Some(friday.at()))));
    shot("pack", "Lagoon", WIDE, &l);
    let winter = l.pack_rows().into_iter().find(|r| r.name == "Winter");
    let winter = winter.unwrap();
    let on = l.pack_subject(&winter).unwrap();
    l.update(Msg::Packs(PackMsg::Open(Some(winter.at))));
    let votes = [Vote::Up, Vote::Up, Vote::Up, Vote::Down].map(|vote| ModMark {
        vote: Some(vote),
        ..ModMark::none(key(), on.clone())
    });
    l.update(Msg::Mods(ModMsg::Marks {
        mods: vec![on.clone()],
        known_to_friends: Some([votes[0].by].into()),
        marks: votes.to_vec(),
    }));
    let says = |by, to: Option<&ModComment>, hours: u64, text: &str| {
        let keys = Identity::generate();
        let at = NOW - hours * 60 * 60;
        let event = ModComment::to_event(&on, to, text, keys.keys(), at.into()).unwrap();
        ModComment {
            by,
            ..ModComment::from_event(&event).unwrap()
        }
    };
    let top = says(key(), None, 30, "The snow and the music go well together.");
    let reply = says(ann, Some(&top), 2, "Thank you! More trees are on the way.");
    let list = CommentList {
        comments: vec![top, reply],
        more: false,
        complete: true,
    };
    let read = CommentMsg::Read(Ok(list));
    l.update(Msg::Mods(ModMsg::Comment(on, read)));
    shot("pack-comments", "Rust", Size::new(860.0, 1080.0), &l);
    shot(
        "pack-comments-narrow",
        "Frost",
        Size::new(360.0, 1300.0),
        &l,
    );
    let tanks = l.packs().iter().find(|p| p.id == "only-tanks").unwrap();
    let mut fork = Pack::new("Tanks and snow", of(&[1, 2, 5]), &[]).unwrap();
    fork.forked_from = Some(PackKey {
        author: l.me(),
        id: tanks.id.clone(),
    });
    let all = vec![friday.clone(), tanks.clone(), fork.clone()];
    let at = [tanks.at(), fork.at()];
    l.update(Msg::Packs(PackMsg::Saved(all, None)));
    for (at, name) in at.into_iter().zip(["pack-forks", "pack-fork"]) {
        let fx = l.update(Msg::Packs(PackMsg::Open(Some(at))));
        let token = fx.into_iter().find_map(|e| match e {
            Effect::Packs(PackEffect::Forks { token, .. }) => Some(token),
            _ => None,
        });
        l.update(Msg::Packs(PackMsg::Forks {
            token: token.expect("a query"),
            result: Ok(Vec::new()),
        }));
        shot(name, "Rust", Size::new(860.0, 900.0), &l);
    }
    l.update(Msg::Packs(PackMsg::Open(Some(friday.at()))));
    let ask = Question::Delete(friday.at());
    l.update(Msg::Packs(PackMsg::Ask(ask)));
    shot("pack-delete", "Lagoon", WIDE, &l);
    l.update(Msg::Packs(PackMsg::Answer(false)));
    l.update(Msg::Packs(PackMsg::Edit(friday.id.clone())));
    shot("pack-edit", "Eclipse", WIDE, &l);
    l.update(Msg::Packs(PackMsg::CloseForm));
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::OpenHostForm);
    shot("host-packs", "Rust", WIDE, &l);
    l.update(Msg::Packs(PackMsg::OpenLoader));
    l.update(Msg::Packs(PackMsg::Tick(Source::Pack(friday.at()))));
    l.update(Msg::Packs(PackMsg::Tick(Source::Recent(0))));
    let load = Size::new(860.0, 900.0);
    shot("load-pack", "Rust", load, &l);
    shot("load-pack-narrow", "Frost", Size::new(360.0, 900.0), &l);
    l.update(Msg::Packs(PackMsg::CloseLoader));
    l.update(Msg::CloseHostForm);
}

/// The whole row opens the mod's page, apart from its author's name, which lies in it.
#[test]
fn a_mod_is_opened_from_its_row() {
    let (mut l, _) = lobby("Vesper");
    mods(&mut l);
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let press = |x: f32, y: f32| -> Vec<Msg> {
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&l));
        ui.point_at(iced::Point::new(x, y));
        ui.simulate(iced_test::simulator::click());
        ui.into_messages().collect()
    };
    let name = press(260.0, 246.0);
    assert!(
        matches!(&name[..], [Msg::Mods(ModMsg::Readme(ReadmeMsg::Open(r)))] if r.label.name == "Christmas"),
        "{name:?}"
    );
    let author = press(90.0, 274.0);
    assert!(matches!(&author[..], [Msg::Profile(_)]), "{author:?}");
}

/// The page of a mod published from GitHub links to its repository, and other pages have no link.
#[test]
fn a_mods_page_links_to_its_repository() {
    let (mut l, _) = lobby("Vesper");
    mods(&mut l);
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // the icon, below the author's name
    let press = |l: &Lobby| -> Vec<Msg> {
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(l));
        ui.point_at(iced::Point::new(41.0, 164.0));
        ui.simulate(iced_test::simulator::click());
        ui.into_messages().collect()
    };
    for (name, page) in [
        ("Hotkeys", Some("https://github.com/example/hotkeys")),
        ("Christmas", None),
    ] {
        let row = l.mod_rows().into_iter().find(|r| r.label.name == name);
        let open = ReadmeMsg::Open(Box::new(row.unwrap()));
        l.update(Msg::Mods(ModMsg::Readme(open)));
        let said = press(&l);
        let to = said.iter().find_map(|m| match m {
            Msg::Link(LinkMsg::Ask(to)) => Some(to.as_str()),
            _ => None,
        });
        assert_eq!(to, page, "{name}: {said:?}");
    }
}

/// The download prompt opened from a mod's page is seen, and not the page over it.
#[test]
fn a_mods_page_makes_way_for_the_download_prompt() {
    let (mut l, _) = lobby("Vesper");
    mods(&mut l);
    let row = l.mod_rows().remove(0);
    let install = ModMsg::Install(row.label.digest, row.label.author);
    l.update(Msg::Mods(ModMsg::Readme(ReadmeMsg::Open(Box::new(row)))));
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let shows = |l: &Lobby, words: &str| {
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(l));
        ui.find(words).is_ok()
    };
    assert!(shows(&l, "Version"));
    l.update(Msg::Mods(install));
    assert!(l.mod_prompt().is_some());
    assert!(!shows(&l, "Version"));
    l.update(Msg::Mods(ModMsg::ClosePrompt));
    assert!(shows(&l, "Version"), "the page is still open below");
}

/// So is the publish form.
#[test]
fn a_mods_page_makes_way_for_the_publish_form() {
    let (mut l, _) = lobby("Vesper");
    mods(&mut l);
    let row = l.mod_rows().remove(0);
    l.update(Msg::Mods(ModMsg::Readme(ReadmeMsg::Open(Box::new(row)))));
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let shows = |l: &Lobby, words: &str| {
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(l));
        ui.find(words).is_ok()
    };
    assert!(shows(&l, "Version") && shows(&l, "Publish a mod"));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    assert!(l.publish_form().is_some());
    assert!(!shows(&l, "Version"));
}

#[test]
fn the_download_prompt_says_whether_it_is_one_mod() {
    let (mut l, _) = lobby("Vesper");
    let versions = mods(&mut l);
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (n, title, button) in [
        (1, "Install this mod?", "Install mod"),
        (2, "Install these mods?", "Install mods"),
    ] {
        ask_to_install(&mut l, &versions, n);
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&l));
        assert!(ui.find(title).is_ok() && ui.find(button).is_ok(), "{n}");
        drop(ui);
        l.update(Msg::Mods(ModMsg::ClosePrompt));
    }
}

/// A lobby with the ban menu open, and the second unit banned.
fn banning() -> Lobby {
    let (mut l, _) = lobby("Vesper");
    l.update(Msg::OpenHostForm);
    l.update(Msg::Bans(BanMsg::Open));
    let unit = |(i, (name, says)): (usize, (&str, &str))| UnitInfo {
        id: format!("MADEUP{i}"),
        name: name.into(),
        description: says.into(),
        side: if i < 6 { "EAST" } else { "WEST" }.into(),
        picture: (i != 4).then(|| {
            let c = 40 + 20 * i as u8;
            map("", "", "", [c, 60, 40], [90, c, 160]).picture.unwrap()
        }),
    };
    let units = [
        ("Beacon", "Sees far"),
        ("Digger", "Builds other units"),
        ("Hopper", "Light scout that jumps over walls"),
        ("Kiln", "Makes metal from energy"),
        ("Lantern", "Lights the ground"),
        ("Long Tom", "Slow gun of long range"),
        ("Mill", "Energy from the wind"),
        ("Raft", "Carries units over water"),
        ("Sapper", "Lays mines"),
    ];
    let result = Ok(Arc::new(units.into_iter().enumerate().map(unit).collect()));
    let dir = "/games/ta".into();
    l.update(Msg::Bans(BanMsg::Loaded { dir, result }));
    l.update(Msg::Bans(BanMsg::Ban("MADEUP1".into(), true)));
    l
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_installing_and_updating() {
    let copy = |place: Place| {
        Msg::Install(InstallMsg::Looked(Some(ThisCopy {
            version: "0.4.0".into(),
            updates: place == Place::Installed,
            place,
            program: "/apps/btm-lobby".into(),
        })))
    };
    let (mut l, _) = lobby("Wren");
    list(&mut l);
    l.update(copy(Place::NotInstalled));
    shot("install-offer", "Lagoon", WIDE, &l);
    l.update(Msg::Install(InstallMsg::Install));
    l.update(Msg::Install(InstallMsg::Installed(Ok(Report {
        in_menu: true,
        ..Report::default()
    }))));
    shot("install-done", "Lagoon", WIDE, &l);

    let (mut l, _) = lobby("Wren");
    list(&mut l);
    l.update(copy(Place::Installed));
    l.update(Msg::Install(InstallMsg::Checked(Ok(Some(Release {
        id: "v0.5.0".into(),
        prerelease: false,
        published: "2026-12-25T12:00:00Z".into(),
        asset: Some(Asset {
            name: "btm-lobby".into(),
            url: "https://example.invalid".into(),
            size: 10_200_000,
            sha256: [0; 32],
        }),
        mods: None,
    })))));
    shot("update-offer", "Lagoon", WIDE, &l);
}

/// A lobby with btm v0.2.0 that has seen v0.3.0 come out.
fn behind() -> Lobby {
    let (mut l, _) = lobby("Wren");
    list(&mut l);
    let release = |id: &str, day: u8| Release {
        id: id.into(),
        prerelease: false,
        published: format!("2026-12-{day}T12:00:00Z"),
        asset: Some(Asset {
            name: "btm".into(),
            url: "https://example.invalid".into(),
            size: 7_400_000,
            sha256: [0; 32],
        }),
        mods: None,
    };
    let all = vec![release("v0.3.0", 25), release("v0.2.0", 20)];
    l.update(Msg::LookedForBtm(Ok(Arc::new(all))));
    l
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_a_newer_btm() {
    let mut l = behind();
    shot("btm-news", "Lagoon", WIDE, &l);
    shot("btm-news-narrow", "Frost", Size::new(360.0, 640.0), &l);
    l.update(Msg::Tab(Tab::Settings));
    shot("btm-settings", "Rust", Size::new(860.0, 1300.0), &l);
}

#[test]
fn the_line_about_a_newer_btm_leads_to_its_notes_and_downloads_it() {
    let l = behind();
    let press = |label: &str| {
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&l));
        ui.click(label).unwrap();
        ui.into_messages().collect::<Vec<Msg>>()
    };
    let notes = "https://github.com/ozgb/btm/releases/tag/v0.3.0";
    let sent = press("Release notes");
    assert!(matches!(&sent[..], [Msg::Link(LinkMsg::Ask(to))] if to == notes));
    let sent = press("Download now");
    assert!(matches!(&sent[..], [Msg::DownloadBtm(id)] if id == "v0.3.0"));
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_banned_units() {
    let l = banning();
    shot("ban-picker", "Rust", WIDE, &l);
    shot("ban-picker-narrow", "Frost", Size::new(360.0, 640.0), &l);
}

#[test]
fn a_click_anywhere_on_a_unit_bans_it_or_allows_it_again() {
    let l = banning();
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (at, unit, ban) in [
        ("Beacon", "MADEUP0", true),
        ("MADEUP0 · Sees far", "MADEUP0", true),
        ("Digger", "MADEUP1", false),
        ("MADEUP1 · Builds other units", "MADEUP1", false),
    ] {
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(&l));
        ui.click(at).unwrap();
        let said: Vec<Msg> = ui.into_messages().collect();
        assert!(
            matches!(&said[..], [Msg::Bans(BanMsg::Ban(id, on))] if id == unit && *on == ban),
            "{at}: {said:?}"
        );
    }
}

#[test]
fn a_guest_suggests_a_mod_from_the_rules_and_mods() {
    let mut pair = room(4);
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let press = |l: &Lobby| {
        let mut ui = Simulator::with_size(iced::Settings::default(), WIDE, ui::view(l));
        let found = ui.click("Suggest a mod").is_ok();
        (found, ui.into_messages().collect::<Vec<Msg>>())
    };
    assert!(!press(&pair[1].0).0);
    pass(&mut pair, 1, Msg::RoomRules(true));
    let (_, sent) = press(&pair[1].0);
    assert!(matches!(&sent[..], [Msg::Tab(Tab::Mods)]), "{sent:?}");
    pass(&mut pair, 0, Msg::RoomRules(true));
    assert!(!press(&pair[0].0).0);
}

#[test]
#[ignore = "draws pictures"]
fn shots_of_suggestions() {
    let mut pair = room(4);
    let phone = Size::new(360.0, 640.0);
    pass(&mut pair, 1, Msg::RoomRules(true));
    shot("suggest-rules", "Rust", WIDE, &pair[1].0);
    shot("suggest-rules-narrow", "Frost", phone, &pair[1].0);
    pass(&mut pair, 1, Msg::RoomRules(false));
    let versions = mods(&mut pair[1].0);
    shot("suggest-mods", "Rust", WIDE, &pair[1].0);
    shot("suggest-mods-narrow", "Frost", phone, &pair[1].0);
    let make = |what| Msg::Suggestions(SuggestionMsg::Make(what));
    pass(&mut pair, 1, Msg::Tab(Tab::Room));
    pass(&mut pair, 1, Msg::OpenMapPicker);
    let current = pair[1].0.room_map().to_string();
    let other = pair[1].0.map_list().iter().find(|m| m.name != current);
    let other = other.unwrap().name.clone();
    pass(&mut pair, 1, Msg::PickMap(other.clone()));
    shot("suggest-map", "Rust", WIDE, &pair[1].0);
    pass(&mut pair, 1, Msg::UseMap);
    shot("suggest-guest", "Rust", WIDE, &pair[1].0);
    shot("suggest-guest-narrow", "Frost", phone, &pair[1].0);
    shot("change-map-host", "Rust", WIDE, &pair[0].0);
    shot("change-map-host-narrow", "Frost", phone, &pair[0].0);
    for what in [
        Suggestion::Mod(versions[1].digest),
        Suggestion::Map("Somewhere Else".into()),
        Suggestion::Mod(versions[0].digest),
    ] {
        pass(&mut pair, 1, make(what));
    }
    let found = Msg::Mods(ModMsg::Found {
        digests: versions[..2].iter().map(|v| v.digest).collect(),
        versions: versions[..2].to_vec(),
    });
    pass(&mut pair, 0, found);
    pair[0].0.update(Msg::Follows(Ok(vec![versions[1].author])));
    let accept = |name: &str| Msg::Suggestions(SuggestionMsg::Accept(Suggestion::Map(name.into())));
    pass(&mut pair, 0, accept(&other));
    let dismissed = Suggestion::Map("Somewhere Else".into());
    pass(
        &mut pair,
        0,
        Msg::Suggestions(SuggestionMsg::Dismiss(dismissed)),
    );
    pass(&mut pair, 1, make(Suggestion::Map("Nowhere".into())));
    let tall = Size::new(WIDE.width, 1040.0);
    shot("suggestions", "Rust", tall, &pair[0].0);
    shot("suggestions-guest", "Rust", tall, &pair[1].0);
    let phone = Size::new(360.0, 1200.0);
    shot("suggestions-narrow", "Frost", phone, &pair[0].0);
}
