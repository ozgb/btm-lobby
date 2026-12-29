use nostr::prelude::Keys;

use super::*;
use crate::mods::Digest;

const GAME: &str = "0123456789abcdef";
const BTM: &str = "0.1.3 (a7e3c43)";

fn key() -> PublicKey {
    Keys::generate().public_key()
}

fn setup(seats: usize) -> RoomSetup {
    RoomSetup {
        game: GAME.into(),
        title: "test".into(),
        map: "Lava Run".into(),
        commander_death: true,
        mods: Vec::new(),
        btm: BTM.into(),
        seats,
        invite: "INVITE".into(),
        admit: Admit::Everyone,
    }
}

fn room(seats: usize) -> (Room, PublicKey) {
    let host = key();
    (Room::new(host, "host", setup(seats)).unwrap(), host)
}

fn msg(body: Body) -> Message {
    Message::new(GAME, body)
}

const ADDR: &str = "203.0.113.9:4000";

fn join_body(name: &str) -> Message {
    msg(Body::Join {
        name: name.into(),
        btm: BTM.into(),
        can_ready: false,
    })
}

fn send_addr(room: &mut Room, pk: PublicKey) {
    room.handle(
        pk,
        &msg(Body::Addr {
            addr: ADDR.into(),
            lan: None,
        }),
        0,
    );
}

/// The guest has an address and says it has the mods.
fn get_ready(room: &mut Room, pk: PublicKey) {
    send_addr(room, pk);
    let rev = room.mods_rev();
    room.handle(pk, &msg(Body::ModsReady { rev }), 0);
}

/// A new key's `join`, and once seated its `addr` and `mods_ready`; returns what the `join` brought.
fn join(room: &mut Room, name: &str) -> (PublicKey, Vec<Outgoing>) {
    let pk = key();
    let out = room.handle(pk, &join_body(name), 0);
    get_ready(room, pk);
    (pk, out)
}

fn bodies_to(out: &[Outgoing], pk: &PublicKey) -> Vec<Body> {
    out.iter()
        .filter(|o| o.to.contains(pk))
        .map(|o| o.message.body.clone())
        .collect()
}

fn taken(room: &Room) -> usize {
    room.seats()
        .iter()
        .filter(|s| s.kind != SeatKind::Open)
        .count()
}

#[test]
fn new_room_seats_the_host_in_slot_0() {
    let (r, host) = room(4);
    assert_eq!(r.seats().len(), 4);
    assert_eq!(r.seats()[0].kind, SeatKind::Human);
    assert_eq!(r.seats()[0].pubkey, Some(host));
    assert_eq!(r.seats()[0].name.as_deref(), Some("host"));
    assert!(r.seats()[1..].iter().all(|s| s.kind == SeatKind::Open));
    let colors: HashSet<u8> = r.seats().iter().map(|s| s.color).collect();
    assert_eq!(colors.len(), 4);
    assert_eq!(r.state(), RoomState::Open);
    assert_eq!(r.listing().state, ListingState::Open);
}

#[test]
fn seat_count_must_be_2_to_10() {
    let host = key();
    assert_eq!(
        Room::new(host, "h", setup(1)).unwrap_err(),
        RoomError::SeatCount
    );
    assert_eq!(
        Room::new(host, "h", setup(11)).unwrap_err(),
        RoomError::SeatCount
    );
    assert!(Room::new(host, "h", setup(2)).is_ok());
    assert!(Room::new(host, "h", setup(10)).is_ok());
}

#[test]
fn join_gives_a_seat_and_tells_everyone() {
    let (mut r, _) = room(3);
    let (a, out) = join(&mut r, "alice");
    let to_a = bodies_to(&out, &a);
    assert_eq!(
        to_a[0],
        Body::Accept {
            slot: 1,
            invite: "INVITE".into()
        }
    );
    assert!(matches!(to_a[1], Body::Room { .. }));
    assert_eq!(r.seats()[1].pubkey, Some(a));
    assert_eq!(r.seats()[1].name.as_deref(), Some("alice"));
    assert_eq!(r.guest(&a).unwrap().addr.as_deref(), Some(ADDR));

    let (b, out) = join(&mut r, "bob");
    assert!(matches!(
        bodies_to(&out, &b)[0],
        Body::Accept { slot: 2, .. }
    ));
    let to_a = bodies_to(&out, &a);
    assert_eq!(to_a.len(), 1);
    match &to_a[0] {
        Body::Room { seats, .. } => assert_eq!(seats[2].pubkey, Some(b)),
        other => panic!("{other:?}"),
    }
    assert_eq!(r.guests().len(), 2);
}

#[test]
fn full_room_refuses() {
    let (mut r, _) = room(2);
    join(&mut r, "alice");
    let (c, out) = join(&mut r, "carol");
    assert_eq!(
        out,
        vec![Outgoing {
            to: vec![c],
            message: msg(Body::Refuse {
                reason: RefuseReason::Full
            })
        }]
    );
    assert!(r.guest(&c).is_none());
}

#[test]
fn ai_seats_count_as_full() {
    let (mut r, _) = room(2);
    r.add_ai(1).unwrap();
    let (c, out) = join(&mut r, "carol");
    assert_eq!(
        bodies_to(&out, &c),
        vec![Body::Refuse {
            reason: RefuseReason::Full
        }]
    );
}

#[test]
fn join_again_is_idempotent_and_keeps_the_address() {
    let (mut r, _) = room(4);
    let (a, _) = join(&mut r, "alice");
    let out = r.handle(a, &join_body("alice2"), 0);
    assert!(matches!(
        bodies_to(&out, &a)[0],
        Body::Accept { slot: 1, .. }
    ));
    assert_eq!(taken(&r), 2);
    assert_eq!(r.guest(&a).unwrap().addr.as_deref(), Some(ADDR));
    assert_eq!(r.seats()[1].name.as_deref(), Some("alice2"));
}

#[test]
fn names_are_cleaned() {
    let (mut r, _) = room(4);
    let (a, _) = join(&mut r, "  a very long name indeed ");
    assert_eq!(r.guest(&a).unwrap().name, "a very long");
    let (b, _) = join(&mut r, "   ");
    assert_eq!(r.guest(&b).unwrap().name, "Player");
}

#[test]
fn started_room_refuses_joins() {
    let (mut r, _) = room(4);
    join(&mut r, "alice");
    r.start().unwrap();
    let (c, out) = join(&mut r, "carol");
    assert_eq!(
        bodies_to(&out, &c),
        vec![Body::Refuse {
            reason: RefuseReason::Started
        }]
    );
}

#[test]
fn closed_room_answers_closed() {
    let (mut r, _) = room(4);
    r.close();
    let (c, out) = join(&mut r, "carol");
    assert_eq!(bodies_to(&out, &c), vec![Body::Closed]);
}

#[test]
fn kick_frees_the_seat_and_refuses_rejoin() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let out = r.kick(&a, None).unwrap();
    assert_eq!(bodies_to(&out, &a), vec![Body::Kick]);
    assert!(matches!(bodies_to(&out, &b)[..], [Body::Room { .. }]));
    assert_eq!(r.seats()[1].kind, SeatKind::Open);
    assert!(r.is_kicked(&a));
    assert!(r.guest(&a).is_none());

    let out = r.handle(a, &join_body("alice"), 0);
    assert_eq!(
        bodies_to(&out, &a),
        vec![Body::Refuse {
            reason: RefuseReason::Kicked
        }]
    );
    assert_eq!(r.kick(&a, None).unwrap_err(), RoomError::NoSuchGuest);
}

#[test]
fn host_cannot_be_kicked_or_join() {
    let (mut r, host) = room(3);
    assert_eq!(r.kick(&host, None).unwrap_err(), RoomError::NoSuchGuest);
    assert!(r.handle(host, &join_body("me"), 0).is_empty());
    assert_eq!(taken(&r), 1);
}

#[test]
fn leave_frees_the_seat() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let out = r.handle(a, &msg(Body::Leave { why: None }), 0);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, vec![b]);
    assert_eq!(r.seats()[1].kind, SeatKind::Open);
    assert!(!r.is_kicked(&a));
    let (_, out) = join(&mut r, "carol");
    assert!(
        out.iter()
            .any(|o| matches!(o.message.body, Body::Accept { slot: 1, .. }))
    );
}

#[test]
fn strangers_and_other_games_are_dropped() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let stranger = key();
    for body in [
        Body::Leave { why: None },
        Body::Chat {
            text: "hi".into(),
            from: None,
        },
        Body::Seat {
            side: None,
            color: Some(5),
            rgb: None,
            team: None,
        },
        Body::Addr {
            addr: "x".into(),
            lan: None,
        },
    ] {
        assert!(r.handle(stranger, &msg(body), 0).is_empty());
    }
    let other = Message::new("ffffffffffffffff", Body::Leave { why: None });
    assert!(r.handle(a, &other, 0).is_empty());
    assert_eq!(r.seats()[1].pubkey, Some(a));
    let other_join = Message::new(
        "ffffffffffffffff",
        Body::Join {
            name: "x".into(),
            btm: BTM.into(),
            can_ready: false,
        },
    );
    assert!(r.handle(stranger, &other_join, 0).is_empty());
}

#[test]
fn host_only_messages_from_guests_are_dropped() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let before = r.seats().to_vec();
    for body in [
        Body::Kick,
        Body::Launch { lan: None },
        Body::Closed,
        Body::Accept {
            slot: 0,
            invite: "x".into(),
        },
        Body::Room {
            seats: vec![],
            map: "x".into(),
            commander_death: false,
            options: Default::default(),
            seq: 99,
            invite: None,
            mods: Some(Vec::new()),
            mods_rev: 0,
            started: false,
            own_colors: false,
            suggest: false,
            rejoin: None,
            watch: None,
        },
    ] {
        assert!(r.handle(a, &msg(body), 0).is_empty());
    }
    assert_eq!(r.seats(), &before[..]);
    assert_eq!(r.state(), RoomState::Open);
}

#[test]
fn guest_changes_its_own_seat() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let out = r.handle(
        a,
        &msg(Body::Seat {
            side: Some(Side::Core),
            color: Some(7),
            rgb: None,
            team: Some(2),
        }),
        0,
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, vec![a, b]);
    let s = &r.seats()[1];
    assert_eq!((s.side, s.color, s.team), (Side::Core, 7, 2));
}

#[test]
fn bad_seat_change_resyncs_only_the_sender() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let host_color = r.seats()[0].color;
    for change in [
        (None, Some(host_color), None),
        (None, Some(10), None),
        (None, None, Some(5)),
    ] {
        let out = r.handle(
            a,
            &msg(Body::Seat {
                side: change.0,
                color: change.1,
                rgb: None,
                team: change.2,
            }),
            0,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].to, vec![a]);
        assert!(matches!(out[0].message.body, Body::Room { .. }));
    }
    assert_ne!(r.seats()[1].color, host_color);
    assert_eq!(r.seats()[1].team, 0);
    let _ = b;
}

#[test]
fn a_color_change_that_fails_changes_nothing() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let host_color = r.seats()[0].color;
    r.handle(
        a,
        &msg(Body::Seat {
            side: Some(Side::Core),
            color: Some(host_color),
            rgb: None,
            team: Some(3),
        }),
        0,
    );
    let s = &r.seats()[1];
    assert_eq!((s.side, s.team), (Side::Core, 0));
}

#[test]
fn colors_stay_unique_among_taken_seats() {
    let (mut r, _) = room(4);
    assert_eq!(
        r.change_seat(
            2,
            SeatChange {
                color: Some(0),
                ..SeatChange::default()
            }
        )
        .unwrap_err(),
        RoomError::ColorTaken
    );
    // The host takes open seat 2's colour; whoever takes seat 2 gets another.
    r.change_seat(
        0,
        SeatChange {
            color: Some(2),
            ..SeatChange::default()
        },
    )
    .unwrap();
    r.add_ai(1).unwrap();
    r.add_ai(2).unwrap();
    let (_, _) = join(&mut r, "alice");
    let colors: Vec<u8> = r
        .seats()
        .iter()
        .filter(|s| s.kind != SeatKind::Open)
        .map(|s| s.color)
        .collect();
    let unique: HashSet<u8> = colors.iter().copied().collect();
    assert_eq!(colors.len(), unique.len());
    assert_eq!(colors.len(), 4);
}

#[test]
fn host_changes_its_own_ai_and_open_seats_but_not_guests() {
    let (mut r, _) = room(4);
    let (a, _) = join(&mut r, "alice");
    r.add_ai(2).unwrap();
    let change = SeatChange {
        side: Some(Side::Core),
        color: Some(9),
        rgb: None,
        team: Some(1),
    };
    r.change_seat(0, change).unwrap();
    assert_eq!(r.seats()[0].color, 9);
    let change = SeatChange {
        team: Some(2),
        ..SeatChange::default()
    };
    r.change_seat(2, change).unwrap();
    r.change_seat(3, change).unwrap();
    assert_eq!(r.seats()[2].team, 2);
    assert_eq!(r.change_seat(1, change).unwrap_err(), RoomError::SeatTaken);
    assert_eq!(r.change_seat(4, change).unwrap_err(), RoomError::NoSuchSeat);
    assert_eq!(
        r.change_seat(
            2,
            SeatChange {
                color: Some(9),
                ..SeatChange::default()
            }
        )
        .unwrap_err(),
        RoomError::ColorTaken
    );
    let out = r.change_seat(3, SeatChange::default()).unwrap();
    assert_eq!(out[0].to, vec![a]);
}

#[test]
fn ai_seats_come_and_go() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    assert_eq!(r.add_ai(1).unwrap_err(), RoomError::SeatNotOpen);
    assert_eq!(r.add_ai(0).unwrap_err(), RoomError::SeatNotOpen);
    let out = r.add_ai(2).unwrap();
    assert_eq!(out[0].to, vec![a]);
    assert_eq!(r.seats()[2].kind, SeatKind::Ai);
    assert_eq!(r.add_ai(2).unwrap_err(), RoomError::SeatNotOpen);
    assert_eq!(r.remove_ai(1).unwrap_err(), RoomError::NotComputer);
    r.remove_ai(2).unwrap();
    assert_eq!(r.seats()[2].kind, SeatKind::Open);
}

#[test]
fn seat_count_changes() {
    let (mut r, _) = room(4);
    r.add_ai(3).unwrap();
    r.set_seat_count(3).unwrap();
    assert_eq!(r.seats().len(), 3);
    r.set_seat_count(6).unwrap();
    assert_eq!(r.seats().len(), 6);
    assert_eq!(r.seats()[5].slot, 5);
    let (_, _) = join(&mut r, "alice");
    assert_eq!(r.set_seat_count(1).unwrap_err(), RoomError::SeatCount);
    assert_eq!(r.set_seat_count(11).unwrap_err(), RoomError::SeatCount);
    r.set_seat_count(2).unwrap();
    assert_eq!(taken(&r), 2);
    let (mut r, _) = room(4);
    for _ in 0..3 {
        join(&mut r, "x");
    }
    assert_eq!(r.set_seat_count(3).unwrap_err(), RoomError::SeatTaken);
}

#[test]
fn chat_is_relayed_to_the_other_guests() {
    let (mut r, host) = room(4);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let (c, _) = join(&mut r, "carol");
    let out = r.handle(
        a,
        &msg(Body::Chat {
            text: "  hi all ".into(),
            from: Some(c),
        }),
        0,
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, vec![b, c]);
    assert_eq!(
        out[0].message.body,
        Body::Chat {
            text: "hi all".into(),
            from: Some(a)
        }
    );
    let out = r.say("welcome");
    assert_eq!(out[0].to, vec![a, b, c]);
    assert_eq!(
        out[0].message.body,
        Body::Chat {
            text: "welcome".into(),
            from: None
        }
    );
    let log: Vec<(PublicKey, &str)> = r.chat().map(|l| (l.from, l.text.as_str())).collect();
    assert_eq!(log, vec![(a, "hi all"), (host, "welcome")]);
    assert!(r.say("   ").is_empty());
    assert!(
        r.handle(
            a,
            &msg(Body::Chat {
                text: " ".into(),
                from: None
            }),
            0
        )
        .is_empty()
    );
}

#[test]
fn chat_log_is_bounded_and_lines_are_cut() {
    let (mut r, _) = room(2);
    for i in 0..CHAT_LOG_MAX + 5 {
        r.say(&format!("line {i}"));
    }
    assert_eq!(r.chat().count(), CHAT_LOG_MAX);
    assert_eq!(r.chat().next().unwrap().text, "line 5");
    r.say(&"x".repeat(CHAT_MAX + 50));
    assert_eq!(r.chat().last().unwrap().text.chars().count(), CHAT_MAX);
}

#[test]
fn addr_updates_the_guest() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let out = r.handle(
        a,
        &msg(Body::Addr {
            addr: "192.0.2.1:9".into(),
            lan: None,
        }),
        0,
    );
    assert!(out.is_empty());
    assert_eq!(r.guest(&a).unwrap().addr.as_deref(), Some("192.0.2.1:9"));
}

#[test]
fn a_guest_has_no_address_until_it_sends_a_usable_addr() {
    let (mut r, _) = room(3);
    let a = key();
    r.handle(a, &join_body("alice"), 0);
    assert_eq!(r.guest(&a).unwrap().addr, None);
    for bad in [
        "",
        "x",
        "203.0.113.9",
        "203.0.113.9:0",
        "203.0.113.9:70000",
        "[::1]:4000",
        "[2001:db8::1]:4000",
        "localhost:4000",
        "203.0.113.9:4000 ",
    ] {
        r.handle(
            a,
            &msg(Body::Addr {
                addr: bad.into(),
                lan: None,
            }),
            100,
        );
        assert_eq!(r.guest(&a).unwrap().addr, None, "{bad:?}");
    }
    assert_eq!(r.guests_without_addr(), vec![a]);
    send_addr(&mut r, a);
    assert!(r.guests_without_addr().is_empty());
}

#[test]
fn an_addr_without_an_ipv4_address_and_port_is_ignored() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    for bad in ["x", "203.0.113.9:0", "[::1]:4000", "203.0.113.9"] {
        let out = r.handle(
            a,
            &msg(Body::Addr {
                addr: bad.into(),
                lan: None,
            }),
            0,
        );
        assert!(out.is_empty());
        assert_eq!(r.guest(&a).unwrap().addr.as_deref(), Some(ADDR), "{bad:?}");
    }
}

#[test]
fn btm_mismatches_are_reported() {
    let (mut r, _) = room(3);
    let (_, _) = join(&mut r, "alice");
    let b = key();
    r.handle(
        b,
        &msg(Body::Join {
            name: "bob".into(),
            btm: "0.1.3 (a7e3c43+dirty)".into(),
            can_ready: false,
        }),
        0,
    );
    assert_eq!(r.btm_mismatches(), vec![b]);
}

#[test]
fn start_needs_two_players() {
    let (r, _) = room(4);
    assert_eq!(r.check_start().unwrap_err(), RoomError::TooFewPlayers);
    let (mut r, _) = room(4);
    r.add_ai(1).unwrap();
    assert!(r.check_start().is_ok());
}

#[test]
fn start_refuses_one_team() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let team = |t| SeatChange {
        team: Some(t),
        ..SeatChange::default()
    };
    r.change_seat(0, team(1)).unwrap();
    r.handle(
        a,
        &msg(Body::Seat {
            side: None,
            color: None,
            rgb: None,
            team: Some(1),
        }),
        0,
    );
    assert_eq!(r.check_start().unwrap_err(), RoomError::OneTeam);
    // An open seat on another team doesn't count.
    r.change_seat(2, team(2)).unwrap();
    assert_eq!(r.check_start().unwrap_err(), RoomError::OneTeam);
    r.add_ai(2).unwrap();
    assert!(r.check_start().is_ok());
    r.change_seat(2, team(0)).unwrap();
    assert!(r.check_start().is_ok());
}

#[test]
fn everyone_without_a_team_is_free_for_all() {
    let (mut r, _) = room(3);
    join(&mut r, "alice");
    join(&mut r, "bob");
    assert!(r.seats().iter().all(|s| s.team == 0));
    assert!(r.check_start().is_ok());
}

#[test]
fn start_compacts_seats_and_builds_the_plan() {
    let (mut r, host) = room(6);
    let (a, _) = join(&mut r, "alice");
    r.add_ai(3).unwrap();
    let (b, _) = join(&mut r, "bob");
    r.change_seat(
        3,
        SeatChange {
            side: Some(Side::Core),
            team: Some(2),
            ..SeatChange::default()
        },
    )
    .unwrap();
    // seats: 0 host, 1 alice, 2 bob, 3 AI, 4 and 5 open; free slot 1 to leave a gap.
    r.handle(a, &msg(Body::Leave { why: None }), 0);
    let (c, _) = join(&mut r, "carol");
    r.handle(a, &join_body("alice"), 0);
    get_ready(&mut r, a);
    assert_eq!(r.seats()[4].pubkey, Some(a));
    r.handle(c, &msg(Body::Leave { why: None }), 0);

    let (plan, out) = r.start().unwrap();
    assert_eq!(r.state(), RoomState::Started);
    assert_eq!(plan.game, GAME);
    assert_eq!(plan.map, "Lava Run");
    assert!(plan.commander_death);
    let kinds: Vec<PlayerKind> = plan.players.iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        [
            PlayerKind::Host,
            PlayerKind::Guest,
            PlayerKind::Ai,
            PlayerKind::Guest
        ]
    );
    let slots: Vec<u8> = plan.players.iter().map(|p| p.slot).collect();
    assert_eq!(slots, [0, 1, 2, 3]);
    assert_eq!(plan.players[0].pubkey, Some(host));
    assert_eq!(plan.players[0].addr, None);
    assert_eq!(plan.players[1].pubkey, Some(b));
    assert_eq!(plan.players[1].name, "bob");
    assert_eq!(plan.players[1].addr.as_deref(), Some(ADDR));
    assert_eq!(plan.players[2].side, Side::Core);
    assert_eq!(plan.players[2].team, 2);
    assert_eq!(plan.players[2].name, "AI");
    assert_eq!(plan.players[3].pubkey, Some(a));
    assert_eq!(plan.ai_slots(), vec![2]);
    assert_eq!(plan.guest_addrs().len(), 2);
    let colors: HashSet<u8> = plan.players.iter().map(|p| p.color).collect();
    assert_eq!(colors.len(), 4);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, vec![b, a]);
    match &out[0].message.body {
        Body::Room { seats, .. } => {
            assert_eq!(seats.len(), 4);
            assert_eq!(seats[3].pubkey, Some(a));
            assert_eq!(seats[3].slot, 3);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(r.listing().state, ListingState::Started);
    assert_eq!(r.listing().seats.len(), 4);

    let launch = r.launch(None).unwrap();
    assert_eq!(launch[0].message.body, Body::Launch { lan: None });
    assert_eq!(launch[0].to, vec![b, a]);
}

#[test]
fn only_guests_at_the_hosts_outside_address_get_its_lan_address() {
    let (mut r, _) = room(4);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    for (pk, addr) in [(a, "203.0.113.5:50000"), (b, "198.51.100.7:50000")] {
        r.handle(
            pk,
            &msg(Body::Addr {
                addr: addr.into(),
                lan: None,
            }),
            0,
        );
    }
    r.start().unwrap();
    let near = Near {
        outside: "203.0.113.5".parse().unwrap(),
        lan: "192.168.1.5:40000".parse().unwrap(),
    };
    let got: Vec<_> = r
        .launch(Some(near))
        .unwrap()
        .into_iter()
        .map(|o| (o.to, o.message.body))
        .collect();
    let lan = Some("192.168.1.5:40000".to_string());
    assert_eq!(
        got,
        [
            (vec![a], Body::Launch { lan }),
            (vec![b], Body::Launch { lan: None }),
        ]
    );
}

#[test]
fn started_room_is_frozen() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    assert_eq!(r.launch(None).unwrap_err(), RoomError::NotStarted);
    r.start().unwrap();
    assert_eq!(r.start().unwrap_err(), RoomError::NotOpen);
    assert_eq!(r.add_ai(1).unwrap_err(), RoomError::NotOpen);
    assert_eq!(r.set_map("x").unwrap_err(), RoomError::NotOpen);
    assert_eq!(r.set_seat_count(5).unwrap_err(), RoomError::NotOpen);
    let before = r.seats().to_vec();
    assert!(
        r.handle(
            a,
            &msg(Body::Seat {
                side: Some(Side::Core),
                color: None,
                rgb: None,
                team: None
            }),
            0
        )
        .is_empty()
    );
    assert_eq!(r.seats(), &before[..]);
    // A guest whose btm failed still says so.
    r.handle(a, &msg(Body::Leave { why: None }), 0);
    assert!(r.guest(&a).is_none());
}

#[test]
fn close_tells_every_guest_once() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let out = r.close();
    assert_eq!(bodies_to(&out, &a), vec![Body::Closed]);
    assert_eq!(r.state(), RoomState::Closed);
    assert_eq!(r.listing().state, ListingState::Closed);
    assert!(r.close().is_empty());
}

#[test]
fn map_and_options_are_broadcast() {
    let (mut r, _) = room(3);
    assert!(r.set_map("Two Rivers").unwrap().is_empty());
    let (a, _) = join(&mut r, "alice");
    let out = r.set_commander_death(false).unwrap();
    match &out[0].message.body {
        Body::Room {
            map,
            commander_death,
            ..
        } => {
            assert_eq!(map, "Two Rivers");
            assert!(!commander_death);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(out[0].to, vec![a]);
    r.set_title("New title").unwrap();
    assert_eq!(r.listing().title, "New title");
}

fn mapped() -> MatchOptions {
    MatchOptions {
        mapped: true,
        ..Default::default()
    }
}

#[test]
fn match_options_reach_the_guests_the_listing_and_the_plan() {
    let (mut r, _) = room(3);
    let mut a = seat_view(&mut r, "alice");
    assert!(a.options().is_default());
    assert!(r.set_options(MatchOptions::default()).unwrap().is_empty());
    let much = MatchOptions {
        metal: 50_000,
        energy: 0,
        ..mapped()
    };
    let out = r.set_options(much).unwrap();
    a.handle(r.host(), &out[0].message);
    let kept = MatchOptions {
        metal: 10_000,
        energy: 200,
        ..mapped()
    };
    assert_eq!((a.options(), r.listing().options), (kept, kept));
    says(&mut r, &mut a, true);
    let (plan, _) = r.start().unwrap();
    assert_eq!(plan.options, kept);
    assert!(r.set_options(mapped()).is_err(), "once started");
}

#[test]
fn room_seq_counts_up() {
    let (mut r, _) = room(3);
    let (_, out1) = join(&mut r, "alice");
    let out2 = r.set_map("m").unwrap();
    let seq = |out: &[Outgoing]| {
        out.iter()
            .find_map(|o| match o.message.body {
                Body::Room { seq, .. } => Some(seq),
                _ => None,
            })
            .unwrap()
    };
    assert!(seq(&out2) > seq(&out1));
}

/// Runs messages between a host room and guest views like the network would; a guest sends
/// its address and that it has the mods once accepted, as the lobby does.
fn deliver(r: &mut Room, from: PublicKey, guests: &mut [&mut GuestView], out: Vec<Outgoing>) {
    let host = r.host();
    let mut queue: VecDeque<(PublicKey, Outgoing)> = out.into_iter().map(|o| (from, o)).collect();
    while let Some((from, o)) = queue.pop_front() {
        for to in &o.to {
            if *to == host {
                for reply in r.handle(from, &o.message, 0) {
                    queue.push_back((host, reply));
                }
            } else if let Some(g) = guests.iter_mut().find(|g| g.me == *to)
                && let Some(GuestEvent::Accepted { .. }) = g.handle(from, &o.message)
                && let Some(addr) = g.set_addr(ADDR, None)
            {
                queue.push_back((g.me, addr));
                queue.extend(g.set_mods_ready().map(|m| (g.me, m)));
            }
        }
    }
}

#[test]
fn guest_view_follows_the_host() {
    let (mut r, host) = room(4);
    let a = key();
    let b = key();
    let mut ga = GuestView::from_listing(
        &crate::protocol::Listing {
            game: GAME.into(),
            host,
            created_at: 0,
            expires_at: None,
            content: r.listing(),
        },
        a,
    );
    assert_eq!(ga.seats().len(), 4);
    let mut gb = GuestView::new(GAME, host, b);

    let join_a = ga.join("alice", BTM);
    let join_b = gb.join("bob", BTM);
    deliver(&mut r, a, &mut [&mut ga, &mut gb], vec![join_a]);
    deliver(&mut r, b, &mut [&mut ga, &mut gb], vec![join_b]);
    assert_eq!(ga.status(), GuestStatus::Seated);
    assert_eq!(gb.status(), GuestStatus::Seated);
    assert_eq!(ga.my_slot(), Some(1));
    assert_eq!(gb.my_slot(), Some(2));
    assert_eq!(ga.invite(), Some("INVITE"));
    assert_eq!(ga.seats(), r.seats());
    assert_eq!(gb.seats(), r.seats());

    let change = ga
        .change_seat(SeatChange {
            team: Some(3),
            ..SeatChange::default()
        })
        .unwrap();
    deliver(&mut r, a, &mut [&mut ga, &mut gb], vec![change]);
    assert_eq!(r.seats()[1].team, 3);
    assert_eq!(gb.seats()[1].team, 3);
    assert_eq!(ga.my_seat().unwrap().team, 3);

    let line = ga.say("hello").unwrap();
    deliver(&mut r, a, &mut [&mut ga, &mut gb], vec![line]);
    let blog: Vec<(PublicKey, String)> = gb.chat().map(|l| (l.from, l.text.clone())).collect();
    assert_eq!(blog, vec![(a, "hello".to_string())]);
    assert_eq!(ga.chat().count(), 1);
    let hostline = r.say("go");
    deliver(&mut r, host, &mut [&mut ga, &mut gb], hostline);
    assert_eq!(ga.chat().last().unwrap().from, host);

    let leave = gb.leave();
    deliver(&mut r, b, &mut [&mut ga, &mut gb], vec![leave]);
    assert_eq!(gb.status(), GuestStatus::Left);
    r.add_ai(3).unwrap();
    says(&mut r, &mut ga, true);

    let (plan, out) = r.start().unwrap();
    deliver(&mut r, host, &mut [&mut ga, &mut gb], out);
    assert_eq!(ga.seats().len(), 3);
    let launch = r.launch(None).unwrap();
    let mut got = None;
    for o in launch {
        got = ga.handle(host, &o.message);
    }
    assert_eq!(
        got,
        Some(GuestEvent::Launch {
            slot: 1,
            invite: "INVITE".into(),
            lan: None,
        })
    );
    assert_eq!(ga.status(), GuestStatus::Launched);
    assert_eq!(plan.players[1].pubkey, Some(a));
}

#[test]
fn guest_slot_follows_compaction() {
    let (mut r, host) = room(5);
    let a = key();
    let mut ga = GuestView::new(GAME, host, a);
    r.add_ai(1).unwrap();
    r.add_ai(2).unwrap();
    let j = ga.join("alice", BTM);
    deliver(&mut r, a, &mut [&mut ga], vec![j]);
    assert_eq!(ga.my_slot(), Some(3));
    r.remove_ai(1).unwrap();
    says(&mut r, &mut ga, true);
    let (_, out) = r.start().unwrap();
    deliver(&mut r, host, &mut [&mut ga], out);
    assert_eq!(ga.my_slot(), Some(2));
    let launch = r.launch(None).unwrap();
    assert_eq!(
        ga.handle(host, &launch[0].message),
        Some(GuestEvent::Launch {
            slot: 2,
            invite: "INVITE".into(),
            lan: None,
        })
    );
}

#[test]
fn guest_ignores_strangers_and_stale_rooms() {
    let host = key();
    let me = key();
    let mut g = GuestView::new(GAME, host, me);
    let stranger = key();
    let accept = msg(Body::Accept {
        slot: 1,
        invite: "evil".into(),
    });
    assert_eq!(g.handle(stranger, &accept), None);
    assert_eq!(g.status(), GuestStatus::Joining);
    assert_eq!(g.handle(host, &Message::new("other", Body::Kick)), None);
    let room = |seq, map: &str| {
        msg(Body::Room {
            seats: vec![],
            map: map.into(),
            commander_death: false,
            options: Default::default(),
            seq,
            invite: None,
            mods: Some(Vec::new()),
            mods_rev: 0,
            started: false,
            own_colors: false,
            suggest: false,
            rejoin: None,
            watch: None,
        })
    };
    assert_eq!(
        g.handle(host, &room(5, "new")),
        Some(GuestEvent::RoomChanged)
    );
    assert_eq!(g.handle(host, &room(4, "old")), None);
    assert_eq!(g.map(), "new");
    assert_eq!(
        g.handle(host, &room(6, "newer")),
        Some(GuestEvent::RoomChanged)
    );
    assert_eq!(g.map(), "newer");
}

#[test]
fn guest_refused_kicked_and_closed() {
    let host = key();
    let me = key();
    let mut g = GuestView::new(GAME, host, me);
    g.join("me", BTM);
    let refuse = msg(Body::Refuse {
        reason: RefuseReason::Full,
    });
    assert_eq!(
        g.handle(host, &refuse),
        Some(GuestEvent::Refused(RefuseReason::Full))
    );
    assert_eq!(g.status(), GuestStatus::Refused(RefuseReason::Full));
    assert!(g.change_seat(SeatChange::default()).is_none());
    assert!(g.say("hi").is_none());

    let mut g = GuestView::new(GAME, host, me);
    g.handle(
        host,
        &msg(Body::Accept {
            slot: 1,
            invite: "i".into(),
        }),
    );
    assert_eq!(g.handle(host, &refuse), None);
    assert_eq!(g.handle(host, &msg(Body::Kick)), Some(GuestEvent::Kicked));
    assert_eq!(g.handle(host, &msg(Body::Launch { lan: None })), None);
    assert_eq!(g.status(), GuestStatus::Kicked);

    let mut g = GuestView::new(GAME, host, me);
    assert_eq!(g.handle(host, &msg(Body::Launch { lan: None })), None);
    assert_eq!(g.handle(host, &msg(Body::Closed)), Some(GuestEvent::Closed));
    assert_eq!(g.status(), GuestStatus::Closed);
}

#[test]
fn guest_messages_are_addressed_to_the_host() {
    let host = key();
    let me = key();
    let mut g = GuestView::new(GAME, host, me);
    let j = g.join("a name that is too long", "b");
    assert_eq!(j.to, vec![host]);
    assert_eq!(
        j.message,
        msg(Body::Join {
            name: "a name that".into(),
            btm: "b".into(),
            can_ready: true,
        })
    );
    assert!(
        g.set_addr("1.2.3.4:6", None).is_none(),
        "not before the accept"
    );
    g.handle(host, &msg(Body::Waiting));
    assert!(g.set_addr("1.2.3.4:6", None).is_none(), "not while waiting");
    g.handle(
        host,
        &msg(Body::Accept {
            slot: 1,
            invite: "i".into(),
        }),
    );
    assert!(g.set_addr("1.2.3.4:6", None).is_some());
    let l = g.leave();
    assert_eq!(l.message.body, Body::Leave { why: None });
    assert!(g.set_addr("1.2.3.4:7", None).is_none());
}

#[test]
fn guest_does_not_echo_its_own_relayed_chat() {
    let host = key();
    let me = key();
    let mut g = GuestView::new(GAME, host, me);
    g.handle(
        host,
        &msg(Body::Accept {
            slot: 1,
            invite: "i".into(),
        }),
    );
    g.say("mine");
    let echoed = msg(Body::Chat {
        text: "mine".into(),
        from: Some(me),
    });
    assert_eq!(g.handle(host, &echoed), None);
    assert_eq!(g.chat().count(), 1);
}

#[test]
fn a_guest_past_its_burst_is_dropped_until_its_bucket_refills() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let chat = |n: u32| {
        msg(Body::Chat {
            text: format!("line {n}"),
            from: None,
        })
    };
    let relayed =
        |r: &mut Room, n: u32, now: u64| !bodies_to(&r.handle(a, &chat(n), now), &b).is_empty();
    // the join and the addr took one token each
    for n in 2..SENDER_BURST {
        assert!(relayed(&mut r, n, 0), "{n}");
    }
    assert!(!relayed(&mut r, 99, 0));
    let seat = msg(Body::Seat {
        side: None,
        color: Some(8),
        rgb: None,
        team: None,
    });
    assert!(
        r.handle(a, &seat, 0).is_empty(),
        "seat changes share the bucket"
    );
    assert_ne!(r.seats()[1].color, 8);
    assert!(relayed(&mut r, 100, 1));
    assert!(!relayed(&mut r, 101, 1));
    for n in 0..3 {
        assert!(relayed(&mut r, 200 + n, 4), "{n}");
    }
    assert!(!relayed(&mut r, 300, 4));
    assert!(relayed(&mut r, 400, 1000));
    assert!(
        !r.handle(b, &chat(1), 4).is_empty(),
        "each key has its own bucket"
    );

    let left = r.handle(a, &msg(Body::Leave { why: None }), 4);
    assert!(!left.is_empty(), "leave is never dropped");
    assert!(r.guest(&a).is_none());
}

#[test]
fn joins_past_the_burst_get_no_answer() {
    let (mut r, _) = room(2);
    join(&mut r, "alice");
    let eve = key();
    for _ in 0..SENDER_BURST {
        assert!(!r.handle(eve, &join_body("eve"), 7).is_empty());
    }
    assert!(r.handle(eve, &join_body("eve"), 7).is_empty());
    assert!(!r.handle(eve, &join_body("eve"), 8).is_empty());
}

#[test]
fn the_room_forgets_keys_whose_buckets_are_full() {
    let (mut r, _) = room(2);
    join(&mut r, "alice");
    for _ in 0..SENDERS_MAX {
        r.handle(key(), &join_body("x"), 0);
    }
    assert_eq!(r.buckets.len(), SENDERS_MAX + 1);
    r.handle(key(), &join_body("x"), 0);
    assert_eq!(r.buckets.len(), SENDERS_MAX + 2, "none full yet");
    r.handle(key(), &join_body("x"), 60);
    assert_eq!(r.buckets.len(), 1);
}

#[test]
fn one_message_makes_at_most_one_room_per_guest() {
    let (mut r, _) = room(4);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let rooms = |out: &[Outgoing], pk: &PublicKey| {
        bodies_to(out, pk)
            .iter()
            .filter(|m| matches!(m, Body::Room { .. }))
            .count()
    };
    let c = key();
    let out = r.handle(c, &join_body("carol"), 0);
    for pk in [a, b, c] {
        assert_eq!(rooms(&out, &pk), 1);
    }
    let out = r.handle(a, &join_body("alice"), 0);
    for pk in [a, b, c] {
        assert_eq!(rooms(&out, &pk), 1);
    }
    let seat = msg(Body::Seat {
        side: Some(Side::Core),
        color: Some(9),
        rgb: None,
        team: Some(3),
    });
    let out = r.handle(b, &seat, 0);
    for pk in [a, b, c] {
        assert_eq!(rooms(&out, &pk), 1);
    }
    let out = r.handle(c, &msg(Body::Leave { why: None }), 0);
    for pk in [a, b] {
        assert_eq!(rooms(&out, &pk), 1);
    }
}

fn invite_in(body: &Body) -> Option<&str> {
    match body {
        Body::Room { invite, .. } => invite.as_deref(),
        _ => None,
    }
}

#[test]
fn a_kick_gives_only_the_guests_left_the_new_invite() {
    let (mut r, host) = room(4);
    let a = key();
    let b = key();
    let mut ga = GuestView::new(GAME, host, a);
    let mut gb = GuestView::new(GAME, host, b);
    let ja = ga.join("alice", BTM);
    deliver(&mut r, a, &mut [&mut ga, &mut gb], vec![ja]);
    let jb = gb.join("bob", BTM);
    deliver(&mut r, b, &mut [&mut ga, &mut gb], vec![jb]);
    assert_eq!(ga.invite(), Some("INVITE"));
    assert_eq!(gb.invite(), Some("INVITE"));

    let out = r.kick(&b, Some("NEW".into())).unwrap();
    assert_eq!(bodies_to(&out, &b), [Body::Kick]);
    let to_a = bodies_to(&out, &a);
    assert_eq!(to_a.len(), 1, "one room for the guests left");
    assert_eq!(invite_in(&to_a[0]), Some("NEW"));
    deliver(&mut r, host, &mut [&mut ga, &mut gb], out);
    assert_eq!(ga.invite(), Some("NEW"));
    assert_eq!(gb.invite(), Some("INVITE"));

    let (c, out) = join(&mut r, "carol");
    assert!(matches!(&bodies_to(&out, &c)[0], Body::Accept { invite, .. } if invite == "NEW"));

    says(&mut r, &mut ga, true);
    let (_, out) = r.start().unwrap();
    deliver(&mut r, host, &mut [&mut ga, &mut gb], out);
    let launch = r.launch(None).unwrap();
    let got = launch.iter().find_map(|o| ga.handle(host, &o.message));
    assert!(matches!(got, Some(GuestEvent::Launch { invite, .. }) if invite == "NEW"));
}

#[test]
fn a_new_invite_reaches_every_seated_guest() {
    let (mut r, host) = room(3);
    assert!(r.set_invite("SECOND".into()).is_empty(), "nobody to tell");
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    assert!(r.set_invite("SECOND".into()).is_empty(), "unchanged");
    let out = r.set_invite("THIRD".into());
    for pk in [a, b] {
        let to = bodies_to(&out, &pk);
        assert_eq!(to.len(), 1);
        assert_eq!(invite_in(&to[0]), Some("THIRD"));
    }
    let mut g = GuestView::new(GAME, host, a);
    g.join("alice", BTM);
    g.handle(
        host,
        &msg(Body::Accept {
            slot: 1,
            invite: "SECOND".into(),
        }),
    );
    g.handle(host, &out[0].message);
    assert_eq!(g.invite(), Some("THIRD"));
    r.add_ai(2).ok();
    r.start().unwrap();
    assert!(
        r.set_invite("FOURTH".into()).is_empty(),
        "too late once started"
    );
}

#[test]
fn an_accept_that_a_room_overtook_keeps_the_newer_invite() {
    let host = key();
    let me = key();
    let mut g = GuestView::new(GAME, host, me);
    g.join("me", BTM);
    let room = msg(Body::Room {
        seats: vec![],
        map: "m".into(),
        commander_death: false,
        options: Default::default(),
        seq: 3,
        invite: Some("NEWER".into()),
        mods: Some(Vec::new()),
        mods_rev: 0,
        started: false,
        own_colors: false,
        suggest: false,
        rejoin: None,
        watch: None,
    });
    assert_eq!(g.handle(host, &room), Some(GuestEvent::RoomChanged));
    let accept = msg(Body::Accept {
        slot: 1,
        invite: "OLDER".into(),
    });
    assert_eq!(
        g.handle(host, &accept),
        Some(GuestEvent::Accepted { slot: 1 })
    );
    assert_eq!(g.invite(), Some("NEWER"));
}

fn asking_room(seats: usize) -> (Room, PublicKey) {
    let (mut r, host) = room(seats);
    r.set_admit(Admit::Keys(HashSet::new()));
    (r, host)
}

fn ask(r: &mut Room, name: &str) -> (PublicKey, Vec<Outgoing>) {
    let pk = key();
    let out = r.handle(pk, &join_body(name), 0);
    (pk, out)
}

fn requesters(r: &Room) -> Vec<PublicKey> {
    r.requests().map(|q| q.pubkey).collect()
}

#[test]
fn a_key_the_room_does_not_let_in_waits_on_the_request_list() {
    let (mut r, _) = room(3);
    let friend = key();
    r.set_admit(Admit::Keys(HashSet::from([friend])));
    assert!(r.listing().ask);
    let (s, out) = ask(&mut r, "  stranger ");
    assert_eq!(
        out,
        vec![Outgoing {
            to: vec![s],
            message: msg(Body::Waiting)
        }]
    );
    assert_eq!(r.guest(&s), None);
    assert_eq!(taken(&r), 1);
    let q = r.requests().next().unwrap();
    assert_eq!(
        (q.pubkey, q.name.as_str(), q.btm.as_str()),
        (s, "stranger", BTM)
    );
    assert!(r.is_requesting(&s));

    let again = r.handle(s, &join_body("renamed"), 1);
    assert_eq!(bodies_to(&again, &s), vec![Body::Waiting]);
    assert_eq!(requesters(&r), vec![s], "asking again keeps one request");
    assert_eq!(r.requests().next().unwrap().name, "renamed");

    let out = r.handle(friend, &join_body("friend"), 0);
    assert!(matches!(
        bodies_to(&out, &friend)[0],
        Body::Accept { slot: 1, .. }
    ));
    for body in [
        Body::Chat {
            text: "let me in".into(),
            from: None,
        },
        Body::Seat {
            side: None,
            color: Some(5),
            rgb: None,
            team: None,
        },
        Body::Addr {
            addr: ADDR.into(),
            lan: None,
        },
    ] {
        assert!(r.handle(s, &msg(body), 2).is_empty());
    }
    assert!(r.chat().next().is_none());
    assert_eq!(r.guest(&s), None);
}

#[test]
fn everyone_is_let_in_and_the_listing_says_so() {
    let (mut r, _) = asking_room(3);
    r.set_admit(Admit::Everyone);
    assert!(!r.listing().ask);
    let (a, out) = ask(&mut r, "alice");
    assert!(matches!(bodies_to(&out, &a)[0], Body::Accept { .. }));
    assert_eq!(r.requests().count(), 0);
}

#[test]
fn accept_seats_a_requester_as_a_join_would() {
    let (mut r, _) = asking_room(3);
    let (a, _) = join_with(&mut r, Admit::Everyone, "alice");
    r.set_admit(Admit::Keys(HashSet::new()));
    let (s, _) = ask(&mut r, "sam");
    assert_eq!(
        r.accept_request(&key()).unwrap_err(),
        RoomError::NoSuchRequest
    );
    let out = r.accept_request(&s).unwrap();
    assert_eq!(
        bodies_to(&out, &s)[0],
        Body::Accept {
            slot: 2,
            invite: "INVITE".into()
        }
    );
    assert!(matches!(bodies_to(&out, &a)[..], [Body::Room { .. }]));
    assert!(matches!(bodies_to(&out, &s)[1], Body::Room { .. }));
    assert_eq!(r.seats()[2].pubkey, Some(s));
    assert_eq!(r.seats()[2].name.as_deref(), Some("sam"));
    let g = r.guest(&s).unwrap();
    assert_eq!(
        (g.name.as_str(), g.btm.as_str(), g.addr.as_deref()),
        ("sam", BTM, None)
    );
    assert_eq!(r.requests().count(), 0);
    assert_eq!(r.accept_request(&s).unwrap_err(), RoomError::NoSuchRequest);

    let out = r.handle(s, &join_body("sam"), 0);
    assert!(
        matches!(bodies_to(&out, &s)[0], Body::Accept { slot: 2, .. }),
        "a seated key asking again is accepted again"
    );
}

fn join_with(r: &mut Room, admit: Admit, name: &str) -> (PublicKey, Vec<Outgoing>) {
    let before = r.admit().clone();
    r.set_admit(admit);
    let out = join(r, name);
    r.set_admit(before);
    out
}

#[test]
fn accept_needs_an_open_seat_and_an_open_room() {
    let (mut r, _) = asking_room(2);
    let (s, _) = ask(&mut r, "sam");
    r.add_ai(1).unwrap();
    assert_eq!(r.accept_request(&s).unwrap_err(), RoomError::Full);
    assert!(
        r.is_requesting(&s),
        "the host can free a seat and accept then"
    );
    r.remove_ai(1).unwrap();
    assert!(r.accept_request(&s).is_ok());

    let (mut r, _) = asking_room(3);
    let (s, _) = ask(&mut r, "sam");
    r.close();
    assert_eq!(r.accept_request(&s).unwrap_err(), RoomError::NotOpen);
}

#[test]
fn a_full_room_refuses_rather_than_lists() {
    let (mut r, _) = asking_room(2);
    r.add_ai(1).unwrap();
    let (s, out) = ask(&mut r, "sam");
    assert_eq!(
        bodies_to(&out, &s),
        vec![Body::Refuse {
            reason: RefuseReason::Full
        }]
    );
    assert_eq!(r.requests().count(), 0);
}

#[test]
fn a_declined_key_may_ask_again_until_the_last_decline() {
    let (mut r, _) = asking_room(3);
    let (s, _) = ask(&mut r, "sam");
    let declined = vec![Body::Refuse {
        reason: RefuseReason::Declined,
    }];
    let out = r.decline_request(&s).unwrap();
    assert_eq!(
        out,
        vec![Outgoing {
            to: vec![s],
            message: msg(declined[0].clone())
        }]
    );
    assert_eq!(r.requests().count(), 0);
    assert!(!r.is_kicked(&s));
    assert_eq!(r.decline_request(&s).unwrap_err(), RoomError::NoSuchRequest);
    r.set_admit(Admit::Everyone);
    for n in 1..DECLINES_MAX {
        let out = r.handle(s, &join_body("sam"), u64::from(n));
        assert_eq!(
            bodies_to(&out, &s),
            vec![Body::Waiting],
            "asks, rule or not"
        );
        assert_eq!(r.requests().next().unwrap().declined, n);
        assert_eq!(bodies_to(&r.decline_request(&s).unwrap(), &s), declined);
    }
    assert!(r.is_kicked(&s));
    let out = r.handle(s, &join_body("sam"), 10);
    assert_eq!(bodies_to(&out, &s), declined);
    assert_eq!(r.requests().count(), 0);
    assert_eq!(taken(&r), 1);
}

#[test]
fn a_barred_key_is_declined_at_once() {
    let (mut r, _) = asking_room(3);
    let (s, _) = ask(&mut r, "sam");
    let declined = vec![Body::Refuse {
        reason: RefuseReason::Declined,
    }];
    assert_eq!(bodies_to(&r.bar(&s), &s), declined);
    assert_eq!(r.requests().count(), 0);
    assert!(r.bar(&s).is_empty(), "told once");
    r.set_admit(Admit::Everyone);
    let out = r.handle(s, &join_body("sam"), 1);
    assert_eq!(bodies_to(&out, &s), declined);
    assert_eq!(taken(&r), 1);
}

#[test]
fn a_key_declined_before_can_still_be_accepted() {
    let (mut r, _) = asking_room(3);
    let (s, _) = ask(&mut r, "sam");
    r.decline_request(&s).unwrap();
    r.handle(s, &join_body("sam"), 1);
    let out = r.accept_request(&s).unwrap();
    assert!(matches!(bodies_to(&out, &s)[..], [Body::Accept { .. }, ..]));
    assert_eq!(r.seats()[1].pubkey, Some(s));
}

#[test]
fn the_request_list_keeps_the_newest_few() {
    let (mut r, _) = asking_room(3);
    let keys: Vec<PublicKey> = (0..REQUESTS_MAX + 3)
        .map(|i| ask(&mut r, &format!("p{i}")).0)
        .collect();
    assert_eq!(requesters(&r), keys[3..].to_vec());
}

#[test]
fn a_requester_that_leaves_takes_its_request_with_it() {
    let (mut r, _) = asking_room(3);
    let (a, _) = join_with(&mut r, Admit::Everyone, "alice");
    let (s, _) = ask(&mut r, "sam");
    let (t, _) = ask(&mut r, "tia");
    let out = r.handle(s, &msg(Body::Leave { why: None }), 0);
    assert!(out.is_empty(), "nothing changed for the seated guests");
    assert_eq!(requesters(&r), vec![t]);
    assert_eq!(r.seats()[1].pubkey, Some(a));
    assert!(!r.is_kicked(&s));
    assert!(matches!(
        bodies_to(&r.handle(s, &join_body("sam"), 0), &s)[..],
        [Body::Waiting]
    ));
}

#[test]
fn asking_is_rate_limited_like_joining() {
    let (mut r, _) = asking_room(3);
    let eve = key();
    for _ in 0..SENDER_BURST {
        assert_eq!(
            bodies_to(&r.handle(eve, &join_body("eve"), 7), &eve),
            vec![Body::Waiting]
        );
    }
    assert!(r.handle(eve, &join_body("eve"), 7).is_empty());
    assert!(!r.handle(eve, &join_body("eve"), 8).is_empty());
    assert_eq!(requesters(&r), vec![eve]);
    assert!(
        r.handle(eve, &msg(Body::Leave { why: None }), 8).is_empty() && r.requests().count() == 0,
        "leave is never dropped"
    );
}

#[test]
fn start_and_close_clear_the_requests_and_tell_the_requesters() {
    let (mut r, _) = asking_room(3);
    let (a, _) = join_with(&mut r, Admit::Everyone, "alice");
    let (s, _) = ask(&mut r, "sam");
    let (_, out) = r.start().unwrap();
    assert_eq!(
        bodies_to(&out, &s),
        vec![Body::Refuse {
            reason: RefuseReason::Started
        }]
    );
    assert!(matches!(bodies_to(&out, &a)[..], [Body::Room { .. }]));
    assert_eq!(r.requests().count(), 0);

    let (mut r, _) = asking_room(3);
    let (a, _) = join_with(&mut r, Admit::Everyone, "alice");
    let (s, _) = ask(&mut r, "sam");
    let out = r.close();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, vec![a, s]);
    assert_eq!(out[0].message.body, Body::Closed);
    assert_eq!(r.requests().count(), 0);
}

#[test]
fn start_waits_for_every_guests_address() {
    let (mut r, _) = room(4);
    let a = key();
    let b = key();
    r.handle(a, &join_body("alice"), 0);
    r.handle(b, &join_body("bob"), 0);
    assert_eq!(r.guests_without_addr(), vec![a, b]);
    assert_eq!(r.check_start().unwrap_err(), RoomError::NoAddress);
    assert_eq!(r.start().unwrap_err(), RoomError::NoAddress);
    assert_eq!(r.state(), RoomState::Open);
    get_ready(&mut r, a);
    mods_ready(&mut r, b, 0);
    assert_eq!(r.guests_without_addr(), vec![b]);
    assert_eq!(r.check_start().unwrap_err(), RoomError::NoAddress);
    r.handle(
        b,
        &msg(Body::Addr {
            addr: "198.51.100.7:5000".into(),
            lan: None,
        }),
        0,
    );
    let (plan, _) = r.start().unwrap();
    let addrs: Vec<String> = plan.guest_addrs().into_iter().map(|(_, a)| a).collect();
    assert_eq!(addrs, [ADDR, "198.51.100.7:5000"]);
}

#[test]
fn a_waiting_guest_is_accepted_or_refused_and_can_cancel() {
    let (mut r, host) = asking_room(3);
    let me = key();
    let mut g = GuestView::new(GAME, host, me);
    let j = g.join("me", BTM);
    assert!(!format!("{:?}", j.message).contains("203.0.113"));
    let out = r.handle(me, &j.message, 0);
    assert_eq!(g.handle(host, &out[0].message), Some(GuestEvent::Waiting));
    assert_eq!(g.status(), GuestStatus::Waiting);
    assert_eq!(g.handle(host, &out[0].message), None, "already waiting");
    assert!(g.say("hi").is_none());
    assert!(g.change_seat(SeatChange::default()).is_none());

    let out = r.accept_request(&me).unwrap();
    for o in &out {
        g.handle(host, &o.message);
    }
    assert_eq!(g.status(), GuestStatus::Seated);
    assert_eq!(g.my_slot(), Some(1));
    let addr = g.set_addr(ADDR, None).unwrap();
    r.handle(me, &addr.message, 0);
    assert_eq!(r.guest(&me).unwrap().addr.as_deref(), Some(ADDR));

    let other = key();
    let mut g = GuestView::new(GAME, host, other);
    let out = r.handle(other, &g.join("x", BTM).message, 0);
    g.handle(host, &out[0].message);
    let out = r.decline_request(&other).unwrap();
    assert_eq!(
        g.handle(host, &out[0].message),
        Some(GuestEvent::Refused(RefuseReason::Declined))
    );

    let third = key();
    let mut g = GuestView::new(GAME, host, third);
    let out = r.handle(third, &g.join("y", BTM).message, 0);
    g.handle(host, &out[0].message);
    let leave = g.leave();
    assert_eq!(g.status(), GuestStatus::Left);
    r.handle(third, &leave.message, 0);
    assert!(!r.is_requesting(&third));
}

fn mods_ready(room: &mut Room, pk: PublicKey, rev: u64) {
    assert!(room.handle(pk, &msg(Body::ModsReady { rev }), 0).is_empty());
}

fn a_mod(n: u8) -> RoomMod {
    RoomMod::new(Digest([n; 32]))
}

#[test]
fn the_start_waits_for_every_guests_mods() {
    let (mut r, _) = room(3);
    let a = key();
    r.handle(a, &join_body("alice"), 0);
    send_addr(&mut r, a);
    assert!(r.check_start().is_ok(), "no mods, nothing to have");

    let out = r.set_mods(vec![a_mod(1), a_mod(2)]).unwrap();
    assert!(matches!(
        &bodies_to(&out, &a)[..],
        [Body::Room { mods: Some(m), mods_rev: 1, .. }] if m.len() == 2
    ));
    assert_eq!(r.listing().mods_rev, 1);
    assert_eq!(r.guests_without_mods(), vec![a]);
    for old in [0, 2] {
        mods_ready(&mut r, a, old);
        assert_eq!(r.check_start().unwrap_err(), RoomError::ModsNotReady);
    }
    mods_ready(&mut r, a, 1);
    assert!(r.check_start().is_ok());
    r.handle(a, &join_body("alice"), 0);
    assert_eq!(
        r.check_start().unwrap_err(),
        RoomError::ModsNotReady,
        "a guest that joins again starts over"
    );
    mods_ready(&mut r, a, 1);
    // the same mods again change nothing
    assert!(r.set_mods(vec![a_mod(1), a_mod(2)]).unwrap().is_empty());
    let (plan, _) = r.start().unwrap();
    assert_eq!(plan.mods, vec![a_mod(1), a_mod(2)]);
    assert_eq!(r.set_mods(vec![]).unwrap_err(), RoomError::NotOpen);
}

#[test]
fn mods_a_room_cannot_send_are_refused() {
    let (mut r, _) = room(2);
    assert_eq!(
        r.set_mods(vec![a_mod(1), a_mod(1)]).unwrap_err(),
        RoomError::BadMods
    );
    assert_eq!((r.mods().len(), r.mods_rev()), (0, 0));
}

#[test]
fn a_guest_says_once_per_change_that_it_has_the_mods() {
    let (mut r, host) = room(2);
    let a = key();
    let mut view = GuestView::new(GAME, host, a);
    assert_eq!(view.set_mods_ready(), None);
    for m in r.handle(a, &join_body("alice"), 0) {
        view.handle(host, &m.message);
    }
    assert_eq!(view.set_mods_ready(), None, "no mods");
    assert_eq!(view.mods_ready_again(), None);
    for m in r.set_mods(vec![a_mod(3)]).unwrap() {
        view.handle(host, &m.message);
    }
    assert_eq!(view.mods(), Some(&[a_mod(3)][..]));
    assert!(!view.is_mods_ready());
    assert_eq!(view.mods_ready_again(), None, "not said yet");
    let ready = view.set_mods_ready().unwrap();
    assert_eq!(view.set_mods_ready(), None);
    assert_eq!(view.mods_ready_again(), Some(ready.clone()));
    r.handle(a, &ready.message, 0);
    assert!(r.guests_without_mods().is_empty());
}

/// A seated guest whose lobby can say it is ready, with its view.
fn seat_view(r: &mut Room, name: &str) -> GuestView {
    let host = r.host();
    let mut view = GuestView::new(GAME, host, key());
    let join = view.join(name, BTM);
    deliver(r, view.me, &mut [&mut view], vec![join]);
    assert_eq!(view.status(), GuestStatus::Seated);
    view
}

fn says(r: &mut Room, view: &mut GuestView, on: bool) {
    let out = view.set_ready(on).unwrap();
    deliver(r, view.me, &mut [view], vec![out]);
}

#[test]
fn the_start_waits_until_every_guest_is_ready() {
    let (mut r, _) = room(4);
    let mut a = seat_view(&mut r, "alice");
    let mut b = seat_view(&mut r, "bob");
    r.add_ai(3).unwrap();
    assert_eq!(r.check_start().unwrap_err(), RoomError::NotReady);
    assert_eq!(r.guests_not_ready(), [a.me, b.me]);
    says(&mut r, &mut a, true);
    assert_eq!(r.guests_not_ready(), [b.me]);
    assert_eq!(r.start().unwrap_err(), RoomError::NotReady);
    says(&mut r, &mut b, true);
    assert_eq!(r.check_start(), Ok(()));
    says(&mut r, &mut a, false);
    assert_eq!(r.guests_not_ready(), [a.me]);
    says(&mut r, &mut a, true);
    let (plan, _) = r.start().unwrap();
    assert_eq!(plan.players.len(), 4);
}

#[test]
fn everyone_sees_who_is_ready_but_the_listing_does_not() {
    let (mut r, _) = room(4);
    let mut a = seat_view(&mut r, "alice");
    let b = seat_view(&mut r, "bob");
    let before = r.listing();
    let ready = a.set_ready(true).unwrap();
    let out = r.handle(a.me, &ready.message, 0);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, [a.me, b.me]);
    match &out[0].message.body {
        Body::Room { seats, .. } => {
            let ready: Vec<_> = seats.iter().map(Seat::is_ready).collect();
            assert_eq!(ready, [None, Some(true), Some(false), None]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(r.listing(), before);
    assert!(before.seats.iter().all(|s| s.ready.is_none()));
}

#[test]
fn a_changed_match_asks_everyone_to_be_ready_again() {
    type Change = fn(&mut Room) -> Vec<Outgoing>;
    let changes: [(&str, Change); 4] = [
        ("map", |r| r.set_map("Two Rivers").unwrap()),
        ("rules", |r| r.set_commander_death(false).unwrap()),
        ("options", |r| r.set_options(mapped()).unwrap()),
        ("mods", |r| r.set_mods(vec![a_mod(1)]).unwrap()),
    ];
    for (what, change) in changes {
        let (mut r, host) = room(3);
        let mut a = seat_view(&mut r, "alice");
        says(&mut r, &mut a, true);
        assert!(!a.is_ready_undone());
        // said about the room as it was, and still on its way when the host changes it
        says(&mut r, &mut a, false);
        let late = a.clone().set_ready(true).unwrap().message;
        says(&mut r, &mut a, true);
        let out = change(&mut r);
        assert_eq!(r.guests_not_ready(), [a.me], "{what}");
        for o in r.handle(a.me, &late, 0) {
            assert_eq!(o.to, [a.me], "{what}: only the one that asked");
        }
        assert_eq!(r.guests_not_ready(), [a.me], "{what}");
        for o in out {
            a.handle(host, &o.message);
        }
        assert!(!a.is_ready() && a.is_ready_undone(), "{what}");
        if let Some(mods) = a.set_mods_ready() {
            r.handle(a.me, &mods.message, 0);
        }
        says(&mut r, &mut a, true);
        assert!(!a.is_ready_undone());
        assert_eq!(r.check_start(), Ok(()), "{what}");
        assert!(change(&mut r).len() <= 1);
        assert_eq!(r.check_start(), Ok(()), "{what}: the same again");
    }
}

#[test]
fn seats_can_change_without_asking_again() {
    let (mut r, _) = room(4);
    let mut a = seat_view(&mut r, "alice");
    says(&mut r, &mut a, true);
    let b = seat_view(&mut r, "bob");
    r.add_ai(3).unwrap();
    let change = SeatChange {
        team: Some(2),
        ..SeatChange::default()
    };
    r.handle(a.me, &a.change_seat(change).unwrap().message, 0);
    assert_eq!(r.guests_not_ready(), [b.me]);
    r.handle(b.me, &msg(Body::Leave { why: None }), 0);
    assert_eq!(r.seats()[2].ready, None);
    assert_eq!(r.check_start(), Ok(()));
}

#[test]
fn a_guest_whose_lobby_cannot_say_it_is_ready_is_not_waited_for() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "old");
    assert_eq!(r.seats()[1].ready, None);
    assert_eq!(r.check_start(), Ok(()));
    r.kick(&a, None).unwrap();
    // and one that asked first keeps what its `join` said
    let (mut r, _) = asking_room(3);
    let mut view = GuestView::new(GAME, r.host(), key());
    r.handle(view.me, &view.join("new", BTM).message, 0);
    r.accept_request(&view.me).unwrap();
    assert_eq!(r.seats()[1].is_ready(), Some(false));
}

#[test]
fn a_guest_is_not_asked_by_an_older_host() {
    let host = key();
    let mut view = GuestView::new(GAME, host, key());
    view.join("me", BTM);
    let accept = Body::Accept {
        slot: 1,
        invite: "INVITE".into(),
    };
    view.handle(host, &msg(accept));
    let mut seats = vec![open_seat(0), open_seat(1)];
    seats[1].kind = SeatKind::Human;
    seats[1].pubkey = Some(view.me);
    let room = msg(Body::Room {
        seats,
        map: "m".into(),
        commander_death: false,
        options: Default::default(),
        seq: 1,
        invite: None,
        mods: Some(Vec::new()),
        mods_rev: 0,
        started: false,
        own_colors: false,
        suggest: false,
        rejoin: None,
        watch: None,
    });
    view.handle(host, &room);
    assert!(!view.is_ready_asked());
    assert_eq!(view.set_ready(true), None);
    assert_eq!(view.ready_again(), None);
}

#[test]
fn a_guest_is_ready_only_with_the_mods() {
    let (mut r, _) = room(2);
    r.set_mods(vec![a_mod(1)]).unwrap();
    let host = r.host();
    let mut a = GuestView::new(GAME, host, key());
    let join = a.join("alice", BTM);
    for o in r.handle(a.me, &join.message, 0) {
        a.handle(host, &o.message);
    }
    assert!(a.is_ready_asked());
    assert_eq!(a.set_ready(true), None);
    a.set_mods_ready().unwrap();
    assert!(a.set_ready(true).is_some());
    assert_eq!(a.set_ready(true), None, "said already");
}

#[test]
fn a_ready_taken_back_during_the_start_does_not_count() {
    let (mut r, host) = room(3);
    let mut a = seat_view(&mut r, "alice");
    says(&mut r, &mut a, true);
    let (_, out) = r.start().unwrap();
    // clicked before the last `room` is here
    let off = a.set_ready(false).unwrap();
    let answer = r.handle(a.me, &off.message, 0);
    assert_eq!(answer.len(), 1, "it is told how things stand");
    assert_eq!(r.seats()[1].is_ready(), Some(true));
    for o in &out {
        a.handle(host, &o.message);
    }
    assert!(a.is_starting() && a.is_ready() && !a.is_ready_asked());
    assert_eq!(a.set_ready(false), None);
    assert_eq!(a.ready_again(), None);
    for o in &answer {
        a.handle(host, &o.message);
    }
    assert!(a.is_starting() && a.is_ready());
    for o in r.launch(None).unwrap() {
        assert!(matches!(
            a.handle(host, &o.message),
            Some(GuestEvent::Launch { .. })
        ));
    }
    assert!(!a.is_starting());
}

#[test]
fn a_lost_or_overtaken_ready_is_sent_again() {
    let (mut r, _) = room(3);
    let mut a = seat_view(&mut r, "alice");
    let me = a.me;
    assert_eq!(a.ready_again(), None, "nothing said");
    let on = a.set_ready(true).unwrap();
    assert_eq!(a.ready_again(), Some(on.clone()), "lost");
    let off = a.set_ready(false).unwrap();
    // the relays pass them on in the wrong order
    for late in [off, on] {
        deliver(&mut r, me, &mut [&mut a], vec![late]);
        assert_eq!(r.guests_not_ready(), [me]);
    }
    assert_eq!(a.ready_again(), None);

    // a `join` sent twice arrives late, and the host asks this guest anew
    says(&mut r, &mut a, true);
    let join = a.clone().join("alice", BTM);
    deliver(&mut r, me, &mut [&mut a], vec![join]);
    assert_eq!(r.guests_not_ready(), [me]);
    assert!(!a.is_ready() && a.is_ready_undone());
}

#[test]
fn a_ready_is_sent_until_the_host_shows_that_very_one() {
    let (mut r, _) = room(3);
    let mut a = seat_view(&mut r, "alice");
    let me = a.me;
    // the host has the first, but its answer is lost, and so is the second
    let on = a.set_ready(true).unwrap();
    r.handle(me, &on.message, 0);
    a.set_ready(false).unwrap();
    assert_eq!(a.my_seat().unwrap().is_ready(), Some(false), "looks right");
    assert_eq!(r.check_start(), Ok(()));
    let again = a.ready_again().unwrap();
    deliver(&mut r, me, &mut [&mut a], vec![again]);
    assert_eq!(r.guests_not_ready(), [me]);
    assert_eq!(a.ready_again(), None);
}

#[test]
fn a_ready_from_an_earlier_stay_does_not_count() {
    let (mut r, host) = room(3);
    let mut old = seat_view(&mut r, "alice");
    let me = old.me;
    says(&mut r, &mut old, true);
    says(&mut r, &mut old, false);
    let late = old.set_ready(true).unwrap();
    let leave = old.leave();
    r.handle(me, &leave.message, 0);
    let mut new = GuestView::new(GAME, host, me);
    let join = new.join("alice", BTM);
    deliver(&mut r, me, &mut [&mut new], vec![join]);
    r.handle(me, &late.message, 100);
    assert_eq!(r.guests_not_ready(), [me]);
    says(&mut r, &mut new, true);
    assert_eq!(r.check_start(), Ok(()));
}

#[test]
fn a_ready_guest_that_missed_a_change_finds_out() {
    let (mut r, _) = room(3);
    let mut a = seat_view(&mut r, "alice");
    let me = a.me;
    says(&mut r, &mut a, true);
    r.set_map("Two Rivers").unwrap();
    assert!(a.is_ready());
    let again = a.ready_again().unwrap();
    deliver(&mut r, me, &mut [&mut a], vec![again]);
    assert_eq!(a.map(), "Two Rivers");
    assert!(!a.is_ready() && a.is_ready_undone());
    assert_eq!(r.guests_not_ready(), [me]);
}

#[test]
fn a_guest_that_missed_its_first_room_asks_for_it() {
    let (mut r, host) = room(3);
    let mut a = GuestView::from_listing(
        &crate::protocol::Listing {
            game: GAME.into(),
            host,
            created_at: 0,
            expires_at: None,
            content: r.listing(),
        },
        key(),
    );
    let me = a.me;
    let join = a.join("alice", BTM);
    assert_eq!(a.ready_again(), None, "not seated");
    let out = r.handle(me, &join.message, 0);
    assert!(matches!(out[0].message.body, Body::Accept { .. }));
    a.handle(host, &out[0].message);
    assert!(!a.is_ready_asked());
    let ask = a.ready_again().unwrap();
    deliver(&mut r, me, &mut [&mut a], vec![ask]);
    assert_eq!(r.guests_not_ready(), [me], "that was no answer");
    assert!(a.is_ready_asked());
    assert_eq!(a.ready_again(), None);
    says(&mut r, &mut a, true);
    assert!(r.guests_not_ready().is_empty());
}

/// Relays lose, repeat and reorder messages, and a guest may leave and join again meanwhile. The
/// host never has a guest as ready that didn't say so about this match in this stay, and once
/// messages arrive again both sides agree.
#[test]
fn host_and_guest_agree_on_ready_after_any_loss() {
    let mut was_ready = 0;
    for seed in 1..=2000u64 {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut pick = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let (mut r, host) = room(3);
        let mut view = seat_view(&mut r, "alice");
        let me = view.me;
        let (mut to_host, mut to_guest) = (Vec::<Message>::new(), Vec::<Message>::new());
        // whether the guest has said it is ready since the host last asked anew
        let mut said = false;
        // far enough apart for the rate limit
        let mut now = 0;
        for _ in 0..80 {
            now += 10;
            match pick(15) {
                0..=2 => {
                    let on = pick(2) == 0;
                    let current = view.my_seat().and_then(|s| s.ready).map(|s| s.rev);
                    let asked = r.seats()[1].ready.map(|s| s.rev);
                    if let Some(o) = view.set_ready(on) {
                        said |= on && current == asked;
                        to_host.push(o.message);
                    }
                }
                3 => {
                    let out = r.set_commander_death(!r.commander_death()).unwrap();
                    said = false;
                    to_guest.extend(out.into_iter().map(|o| o.message));
                }
                4 => {
                    r.handle(me, &view.leave().message, now);
                    said = false;
                    view = GuestView::new(GAME, host, me);
                    let join = view.join("alice", BTM);
                    for o in r.handle(me, &join.message, now) {
                        // without an `accept` the lobby sends its `join` again
                        if matches!(o.message.body, Body::Accept { .. }) {
                            view.handle(host, &o.message);
                        } else {
                            to_guest.push(o.message);
                        }
                    }
                }
                5..=8 if !to_host.is_empty() => {
                    let m = to_host.swap_remove(pick(to_host.len()));
                    to_guest.extend(r.handle(me, &m, now).into_iter().map(|o| o.message));
                }
                9..=11 if !to_guest.is_empty() => {
                    let m = to_guest.swap_remove(pick(to_guest.len()));
                    view.handle(host, &m);
                }
                12 if !to_host.is_empty() => {
                    to_host.swap_remove(pick(to_host.len()));
                }
                13 if !to_guest.is_empty() => {
                    to_guest.swap_remove(pick(to_guest.len()));
                }
                14 if !to_host.is_empty() => to_host.push(to_host[pick(to_host.len())].clone()),
                _ => to_host.extend(view.ready_again().map(|o| o.message)),
            }
            let theirs = r.seats()[1].is_ready() == Some(true);
            assert!(said || !theirs, "seed {seed}: ready without having said so");
            was_ready += usize::from(theirs);
        }
        // what is still on its way arrives late and unanswered, then messages get through
        for m in std::mem::take(&mut to_host) {
            now += 10;
            r.handle(me, &m, now);
        }
        for _ in 0..2 {
            now += 10;
            if let Some(o) = view.ready_again() {
                for o in r.handle(me, &o.message, now) {
                    view.handle(host, &o.message);
                }
            }
        }
        let theirs = r.seats()[1].is_ready();
        assert_eq!(theirs, Some(view.is_ready()), "seed {seed}");
        assert!(view.is_ready_asked(), "seed {seed}: no way to say it");
    }
    assert!(was_ready > 10_000, "the test reaches it: {was_ready}");
}

#[test]
fn own_colours_need_a_btm_that_shows_them() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let own = |c| SeatChange {
        rgb: Some(Rgb([c, 0, 0])),
        ..SeatChange::default()
    };
    assert_eq!(r.change_seat(0, own(1)), Err(RoomError::NoOwnColors));
    let out = r.set_own_colors(true).unwrap();
    assert!(matches!(
        bodies_to(&out, &a)[..],
        [Body::Room {
            own_colors: true,
            suggest: true,
            ..
        }]
    ));
    let game_color = r.seats()[0].color;
    r.change_seat(0, own(1)).unwrap();
    assert_eq!(r.seats()[0].rgb, Some(Rgb([1, 0, 0])));
    assert_eq!(r.seats()[0].color, game_color, "the seat keeps it");
    assert_eq!(r.change_seat(2, own(1)), Err(RoomError::ColorTaken));

    let seat = |color, rgb| {
        msg(Body::Seat {
            side: None,
            color,
            rgb,
            team: None,
        })
    };
    r.handle(a, &seat(None, Some(Rgb([1, 0, 0]))), 0);
    assert_eq!(r.seats()[1].rgb, None, "the host has it");
    r.handle(a, &seat(None, Some(Rgb([2, 0, 0]))), 0);
    assert_eq!(r.seats()[1].rgb, Some(Rgb([2, 0, 0])));
    r.handle(a, &seat(Some(7), None), 0);
    assert_eq!((r.seats()[1].color, r.seats()[1].rgb), (7, None));

    r.set_own_colors(false).unwrap();
    assert_eq!(r.seats()[0].rgb, None);
}

#[test]
fn a_colour_hidden_by_an_own_one_can_be_taken() {
    let (mut r, _) = room(3);
    r.set_own_colors(true).unwrap();
    r.add_ai(1).unwrap();
    r.add_ai(2).unwrap();
    let own = SeatChange {
        rgb: Some(Rgb([1, 2, 3])),
        ..SeatChange::default()
    };
    r.change_seat(1, own).unwrap();
    let color = |c| SeatChange {
        color: Some(c),
        ..SeatChange::default()
    };
    assert_eq!(r.change_seat(0, color(2)), Err(RoomError::ColorTaken));
    r.change_seat(0, color(1)).unwrap();
    let colors: Vec<_> = r.seats().iter().map(|s| (s.color, s.rgb)).collect();
    assert_eq!(colors, [(1, None), (0, own.rgb), (2, None)]);
}

#[test]
fn seats_changed_together_can_take_each_others_colours() {
    let (mut r, _) = room(3);
    r.set_own_colors(true).unwrap();
    r.add_ai(1).unwrap();
    r.add_ai(2).unwrap();
    let color = |c| SeatChange {
        color: Some(c),
        ..SeatChange::default()
    };
    let own = SeatChange {
        rgb: Some(Rgb([1, 2, 3])),
        ..SeatChange::default()
    };
    let seen = |r: &Room| -> Vec<_> { r.seats().iter().map(|s| (s.color, s.rgb)).collect() };
    r.change_seats(&[(0, color(1)), (1, own)]).unwrap();
    assert_eq!(seen(&r), [(1, None), (0, own.rgb), (2, None)]);
    r.change_seats(&[(0, color(2)), (2, color(1))]).unwrap();
    assert_eq!(seen(&r), [(2, None), (0, own.rgb), (1, None)]);
    let before = r.seats().to_vec();
    let taken = r.change_seats(&[(1, color(5)), (0, color(1))]);
    assert_eq!(taken, Err(RoomError::ColorTaken));
    assert_eq!(r.seats(), before, "all or none");
}

#[test]
fn an_open_seats_own_colour_goes_when_another_has_it_and_with_its_player() {
    let (mut r, _) = room(3);
    r.set_own_colors(true).unwrap();
    let own = SeatChange {
        rgb: Some(Rgb([1, 2, 3])),
        ..SeatChange::default()
    };
    r.change_seat(1, own).unwrap();
    r.change_seat(0, own).unwrap();
    r.add_ai(1).unwrap();
    assert_eq!(r.seats()[1].rgb, None);
    let other = SeatChange {
        rgb: Some(Rgb([4, 5, 6])),
        ..SeatChange::default()
    };
    r.change_seat(1, other).unwrap();
    let (plan, _) = r.clone().start().unwrap();
    let shown: Vec<_> = plan.players.iter().map(|p| p.rgb).collect();
    assert_eq!(shown, [own.rgb, other.rgb]);
    r.remove_ai(1).unwrap();
    assert_eq!(r.seats()[1].rgb, None);
}

fn ai_of(n: u8, name: &str) -> Option<SeatComputer> {
    Some(SeatComputer {
        digest: Digest([n; 32]),
        name: name.into(),
    })
}

fn ais(r: &Room) -> Vec<Option<SeatComputer>> {
    r.seats().iter().map(|s| s.computer.clone()).collect()
}

#[test]
fn a_computers_ai_is_one_of_a_mod_of_the_room() {
    let (mut r, _) = room(4);
    let (a, _) = join(&mut r, "alice");
    r.set_mods(vec![a_mod(1), a_mod(2)]).unwrap();
    r.add_ai(2).unwrap();
    for (slot, ai, why) in [
        (0, ai_of(1, "hard"), RoomError::NotComputer),
        (1, ai_of(1, "hard"), RoomError::NotComputer),
        (3, None, RoomError::NotComputer),
        (4, None, RoomError::NoSuchSeat),
        (2, ai_of(3, "hard"), RoomError::NoSuchAi),
        (2, ai_of(1, "a,b"), RoomError::NoSuchAi),
    ] {
        assert_eq!(r.set_computer(slot, ai).unwrap_err(), why, "{slot}");
    }
    let out = r.set_computer(2, ai_of(2, "hard")).unwrap();
    assert!(matches!(
        &bodies_to(&out, &a)[..],
        [Body::Room { seats, .. }] if seats[2].computer == ai_of(2, "hard")
    ));
    assert_eq!(r.listing().seats[2].computer, ai_of(2, "hard"));
    r.set_computer(2, None).unwrap();
    assert_eq!(ais(&r), [None, None, None, None]);

    r.set_computer(2, ai_of(2, "hard")).unwrap();
    r.remove_ai(2).unwrap();
    r.add_ai(2).unwrap();
    assert_eq!(
        r.seats()[2].computer,
        None,
        "a new computer starts as btm's"
    );
}

#[test]
fn a_computers_ai_follows_its_mod() {
    let (mut r, _) = room(4);
    r.set_mods(vec![a_mod(1), a_mod(2)]).unwrap();
    for (slot, ai) in [(1, ai_of(1, "easy")), (2, ai_of(2, "hard")), (3, None)] {
        r.add_ai(slot).unwrap();
        r.set_computer(slot, ai).unwrap();
    }
    let all = [None, ai_of(1, "easy"), ai_of(2, "hard"), None];
    r.set_mods(vec![a_mod(2), a_mod(3), a_mod(1)]).unwrap();
    assert_eq!(ais(&r), all, "another order");
    let mut set = a_mod(2);
    set.settings.insert("speed".into(), "3".into());
    r.set_mods(vec![set, a_mod(1)]).unwrap();
    assert_eq!(ais(&r), all, "another setting");

    let newer = |c: &SeatComputer| (c.name == "easy").then_some(Digest([4; 32]));
    r.replace_mods(vec![a_mod(4)], newer).unwrap();
    assert_eq!(ais(&r), [None, ai_of(4, "easy"), None, None]);
    r.replace_mods(vec![a_mod(5)], newer).unwrap();
    assert_eq!(ais(&r), [None, None, None, None], "a mod that isn't there");
}

#[test]
fn the_plan_has_each_computers_ai() {
    let (mut r, _) = room(4);
    r.set_mods(vec![a_mod(1)]).unwrap();
    r.add_ai(1).unwrap();
    r.add_ai(3).unwrap();
    r.set_computer(3, ai_of(1, "hard")).unwrap();
    let (plan, _) = r.start().unwrap();
    let of: Vec<_> = plan.players.iter().map(|p| p.computer.clone()).collect();
    assert_eq!(of, [None, None, ai_of(1, "hard")], "open seats are dropped");
    assert_eq!(r.set_computer(1, None).unwrap_err(), RoomError::NotOpen);
}

fn suggest_map(name: &str) -> Message {
    let what = Suggestion::Map(name.into());
    msg(Body::Suggest { what, from: None })
}

#[test]
fn a_suggestion_made_again_has_one_line_and_any_spelling_dismisses_it() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    r.handle(a, &suggest_map("Acid Pools"), 0);
    r.set_map("Acid Pools").unwrap();
    r.set_map("Lava Run").unwrap();
    assert!(!r.is_waiting(r.chat().next().unwrap()), "it was played");
    r.say("again?");
    r.handle(a, &suggest_map("Acid Pools"), 0);
    let from: Vec<PublicKey> = r.chat().map(|l| l.from).collect();
    assert_eq!(from, [r.host(), a]);

    r.handle(b, &suggest_map("acid pools"), 0);
    assert_eq!(r.chat().filter(|l| r.is_waiting(l)).count(), 2);
    r.dismiss_suggestion(&Suggestion::Map("acid pools".into()));
    assert!(r.chat().all(|l| !r.is_waiting(l)));
}

#[test]
fn everyone_sees_what_became_of_a_suggestion() {
    let (mut r, host) = room(3);
    let (a, _) = join(&mut r, "alice");
    let me = key();
    let mut view = GuestView::new(GAME, host, me);
    for o in r.handle(me, &join_body("me"), 0) {
        view.handle(host, &o.message);
    }
    fn tell(view: &mut GuestView, host: PublicKey, out: &[Outgoing]) {
        for o in out {
            view.handle(host, &o.message);
        }
    }
    let map = |name: &str| Suggestion::Map(name.into());
    for name in ["Acid Pools", "Elsewhere"] {
        let out = r.handle(a, &suggest_map(name), 0);
        tell(&mut view, host, &out);
        let mine = view.suggest(map(name)).unwrap();
        r.handle(me, &mine.message, 0);
    }
    let answers =
        |lines: Vec<&ChatLine>| -> Vec<Option<bool>> { lines.iter().map(|l| l.accepted).collect() };
    assert_eq!(answers(view.chat().collect()), [None; 4]);

    let out = r.set_map("Acid Pools").unwrap();
    tell(&mut view, host, &out);
    let out = r.dismiss_suggestion(&map("elsewhere"));
    assert_eq!(out[0].to, [a, me]);
    tell(&mut view, host, &out);
    let told = [Some(true), Some(true), Some(false), Some(false)];
    assert_eq!(answers(view.chat().collect()), told);
    assert_eq!(answers(r.chat().collect()), told);

    assert!(view.is_dismissed(&map("Elsewhere")));
    assert_eq!(view.suggest(map("Elsewhere")), None);
    let out = r.set_map("Lava Run").unwrap();
    tell(&mut view, host, &out);
    assert!(view.suggest(map("Acid Pools")).is_some());
    assert_eq!(view.chat().last().unwrap().accepted, None, "asked anew");
}

#[test]
fn an_answer_is_only_for_those_who_had_asked_and_a_late_one_gets_its_own() {
    let (mut r, host) = room(3);
    let (a, _) = join(&mut r, "alice");
    let me = key();
    let joined = |r: &mut Room| {
        let mut view = GuestView::new(GAME, host, me);
        for o in r.handle(me, &join_body("me"), 0) {
            view.handle(host, &o.message);
        }
        view
    };
    let mut view = joined(&mut r);
    let map = |name: &str| Suggestion::Map(name.into());
    r.handle(a, &suggest_map("Acid Pools"), 0);
    let crossing = view.suggest(map("Acid Pools")).unwrap();
    for o in r.dismiss_suggestion(&map("Acid Pools")) {
        view.handle(host, &o.message);
    }
    assert_eq!(view.chat().last().unwrap().accepted, None);
    r.handle(me, &crossing.message, 0);
    assert_eq!(suggested(&r), [(me, map("Acid Pools"))]);
    r.dismiss_suggestion(&map("Acid Pools"));

    r.handle(me, &msg(Body::Leave { why: None }), 0);
    let mut view = joined(&mut r);
    for (name, accepted) in [("Acid Pools", false), ("Lava Run", true)] {
        let again = view.suggest(map(name)).unwrap();
        let out = r.handle(me, &again.message, 0);
        assert_eq!((out.len(), &out[0].to[..]), (1, &[me][..]));
        view.handle(host, &out[0].message);
        assert_eq!(view.chat().last().unwrap().accepted, Some(accepted));
    }
    assert!(r.suggestions().is_empty());
}

#[test]
fn a_suggestion_is_a_line_of_everyones_chat() {
    let (mut r, host) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let what = Suggestion::Map("Acid Pools".into());
    let out = r.handle(a, &suggest_map("Acid Pools"), 0);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, [b]);
    let mut view = GuestView::new(GAME, host, b);
    let Some(GuestEvent::Chat(heard)) = view.handle(host, &out[0].message) else {
        panic!("not in the chat");
    };
    assert_eq!((heard.from, heard.suggests.as_ref()), (a, Some(&what)));
    assert_eq!(view.chat().collect::<Vec<_>>(), [&heard]);
    assert_eq!(r.chat().collect::<Vec<_>>(), [&heard]);
    assert!(r.handle(a, &suggest_map("Acid Pools"), 0).is_empty());
    assert_eq!(r.chat().count(), 1, "said once");

    for i in 0..CHAT_LOG_MAX {
        r.say(&format!("line {i}"));
    }
    assert_eq!(r.chat().count(), CHAT_LOG_MAX);
    assert!(r.is_waiting(r.chat().next().unwrap()), "still to answer");
    r.dismiss_suggestion(&what);
    assert!(!r.is_waiting(&heard));
    r.say("more");
    assert!(r.chat().all(|l| l.suggests.is_none()));
}

/// What is suggested, with the first who did.
fn suggested(room: &Room) -> Vec<(PublicKey, Suggestion)> {
    let all = room.suggestions().iter();
    all.map(|s| (s.by[0], s.what.clone())).collect()
}

#[test]
fn a_suggestion_stays_while_one_of_its_guests_does() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    for from in [a, b, b] {
        r.handle(from, &suggest_map("Acid Pools"), 0);
    }
    assert_eq!(r.suggestions().len(), 1);
    assert_eq!(r.suggestions()[0].by, [a, b]);
    r.handle(a, &msg(Body::Leave { why: None }), 0);
    assert_eq!(r.suggestions()[0].by, [b]);
    r.dismiss_suggestion(&Suggestion::Map("Acid Pools".into()));
    r.handle(b, &suggest_map("Acid Pools"), 0);
    assert!(r.suggestions().is_empty());
}

#[test]
fn suggestions_wait_for_the_host_until_they_are_played_or_dismissed() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    let map = |name: &str| Suggestion::Map(name.into());
    let the_mod = Suggestion::Mod(a_mod(1).digest);
    let seats = r.seats().to_vec();
    r.handle(a, &suggest_map("Acid Pools"), 0);
    r.handle(b, &suggest_map("acid pools"), 0);
    r.handle(
        b,
        &msg(Body::Suggest {
            what: the_mod.clone(),
            from: None,
        }),
        0,
    );
    r.handle(a, &suggest_map("Lava Run"), 0);
    r.handle(a, &suggest_map(""), 0);
    r.handle(key(), &suggest_map("Elsewhere"), 0);
    assert_eq!(
        suggested(&r),
        [(a, map("Acid Pools")), (b, the_mod.clone())],
        "each once, and not what is played already or a stranger's"
    );
    assert_eq!((r.map(), r.seats()), ("Lava Run", &seats[..]));

    r.set_mods(vec![a_mod(1)]).unwrap();
    assert_eq!(suggested(&r), [(a, map("Acid Pools"))]);
    r.set_map("Acid Pools").unwrap();
    assert!(suggested(&r).is_empty());

    r.handle(a, &suggest_map("Elsewhere"), 60);
    r.dismiss_suggestion(&map("Elsewhere"));
    r.handle(a, &suggest_map("elsewhere"), 60);
    assert!(suggested(&r).is_empty(), "the host said no to alice");
    r.handle(b, &suggest_map("Elsewhere"), 60);
    assert_eq!(suggested(&r), [(b, map("Elsewhere"))]);
}

#[test]
fn a_guest_keeps_only_its_newest_suggestions_and_takes_them_along() {
    let (mut r, _) = room(3);
    let (a, _) = join(&mut r, "alice");
    let (b, _) = join(&mut r, "bob");
    r.handle(b, &suggest_map("Bob's"), 0);
    for i in 0..=SUGGESTIONS_MAX {
        r.handle(a, &suggest_map(&format!("Map {i}")), 60 + i as u64);
    }
    assert_eq!(r.suggestions().len(), SUGGESTIONS_MAX + 1);
    assert_eq!(r.suggestions()[1].what, Suggestion::Map("Map 1".into()));
    r.handle(a, &msg(Body::Leave { why: None }), 90);
    assert_eq!(r.suggestions().len(), 1);
    r.kick(&b, None).unwrap();
    assert!(r.suggestions().is_empty());
}

#[test]
fn a_guest_suggests_only_to_a_host_that_takes_it_and_before_the_start() {
    let (mut r, host) = room(2);
    let me = key();
    let mut view = GuestView::new(GAME, host, me);
    let what = Suggestion::Map("Acid Pools".into());
    assert_eq!(view.suggest(what.clone()), None);
    for o in r.handle(me, &join_body("me"), 0) {
        view.handle(host, &o.message);
    }
    let out = view.suggest(what.clone()).unwrap();
    assert_eq!(out.to, [host]);
    r.handle(me, &out.message, 0);
    assert_eq!(suggested(&r), [(me, what.clone())]);
    get_ready(&mut r, me);
    let (_, out) = r.start().unwrap();
    assert!(r.suggestions().is_empty());
    for o in out {
        view.handle(host, &o.message);
    }
    assert_eq!(view.suggest(what), None);
}

#[test]
fn the_room_says_how_long_a_seat_is_kept() {
    let (mut room, host) = room(2);
    let (guest, _) = join(&mut room, "a");
    let out = room.set_rejoin_secs(Some(120)).unwrap();
    assert!(matches!(
        bodies_to(&out, &guest)[..],
        [Body::Room {
            rejoin: Some(120),
            ..
        }]
    ));
    assert!(room.set_rejoin_secs(Some(120)).unwrap().is_empty());
    let mut view = GuestView::new(room.game(), host, guest);
    assert_eq!(view.rejoin_secs(), None);
    view.handle(host, &out[0].message);
    assert_eq!(view.rejoin_secs(), Some(120));
    room.set_rejoin_secs(Some(u32::MAX)).unwrap();
    assert_eq!(room.rejoin_secs(), Some(3600));
}

#[test]
fn only_a_seated_guests_address_is_heard_after_the_start() {
    let (mut room, _) = room(2);
    let (guest, _) = join(&mut room, "a");
    send_addr(&mut room, guest);
    assert_eq!(room.take_heard(), None, "not before the start");
    get_ready(&mut room, guest);
    room.start().unwrap();
    send_addr(&mut room, key());
    assert_eq!(room.take_heard(), None, "a stranger");
    send_addr(&mut room, guest);
    assert_eq!(room.take_heard().map(|h| h.from), Some(guest));
    assert_eq!(room.take_heard(), None);
    // the sender limit holds here too
    let heard = (0..SENDER_BURST * 2)
        .filter(|_| {
            send_addr(&mut room, guest);
            room.take_heard().is_some()
        })
        .count();
    assert!(heard < SENDER_BURST as usize);
}

fn watch() -> Message {
    msg(Body::Watch {
        name: "w".into(),
        btm: BTM.into(),
    })
}

#[test]
fn only_the_hosts_rule_lets_a_watcher_have_the_invite() {
    let (mut room, _) = room(2);
    let friend = key();
    let admit = Admit::Keys([friend].into_iter().collect());
    let (guest, _) = join(&mut room, "a");
    let refused = |out: &[Outgoing], to| match bodies_to(out, &to)[..] {
        [Body::Refuse { reason }] => reason,
        ref b => panic!("{b:?}"),
    };
    room.set_watch(Some((admit, 120))).unwrap();
    let out = room.handle(friend, &watch(), 0);
    assert_eq!(refused(&out, friend), RefuseReason::Other, "not started");
    assert!(!room.listing().watch);
    get_ready(&mut room, guest);
    room.start().unwrap();
    assert!(room.listing().watch);
    let stranger = key();
    let out = room.handle(stranger, &watch(), 0);
    assert_eq!(refused(&out, stranger), RefuseReason::Declined);
    assert!(!room.is_watching(&stranger));
    send_addr(&mut room, stranger);
    assert_eq!(room.take_heard(), None);
    let out = room.handle(friend, &watch(), 0);
    assert!(matches!(
        bodies_to(&out, &friend)[..],
        [Body::Watching { delay: 120, .. }]
    ));
    send_addr(&mut room, friend);
    assert_eq!(room.take_heard().map(|h| h.from), Some(friend));
    // its going takes no seat, and it isn't told of the end after it
    assert!(
        room.handle(friend, &msg(Body::Leave { why: None }), 0)
            .is_empty()
    );
    assert!(!room.is_watching(&friend));
    room.handle(friend, &watch(), 0);
    let told = room.close();
    assert_eq!(bodies_to(&told, &friend), [Body::Closed]);
}

#[test]
fn a_watcher_asks_and_is_told_when_to_start() {
    let (mut room, host) = room(2);
    let me = key();
    let (guest, _) = join(&mut room, "a");
    room.set_watch(Some((Admit::Everyone, 0))).unwrap();
    get_ready(&mut room, guest);
    room.start().unwrap();
    let mut view = GuestView::new(GAME, host, me);
    let asked = view.watch("Wren", BTM);
    let out = room.handle(me, &asked.message, 0);
    assert_eq!(out[0].to, [me]);
    assert_eq!(
        view.handle(host, &out[0].message),
        Some(GuestEvent::Watching)
    );
    assert!(view.set_watch_mods_ready());
    assert!(!view.set_watch_mods_ready());
    assert!(view.set_addr(ADDR, None).is_some());
    let launch = room.watcher_launch(me, None);
    assert!(matches!(
        view.handle(host, &launch.message),
        Some(GuestEvent::Launch { slot: 0, .. })
    ));
}

#[test]
fn a_dropped_player_who_asks_to_watch_leaves_no_seat_by_leaving() {
    let (mut room, _) = room(2);
    let (guest, _) = join(&mut room, "a");
    get_ready(&mut room, guest);
    room.start().unwrap();
    let out = room.handle(guest, &watch(), 0);
    assert!(matches!(bodies_to(&out, &guest)[..], [Body::Refuse { .. }]));
    assert!(room.leaves_as_watcher(&guest));
    let out = room.handle(guest, &msg(Body::Leave { why: None }), 0);
    assert!(out.is_empty());
    assert!(room.guest(&guest).is_some());
}

#[test]
fn a_watcher_without_the_mods_sends_no_address() {
    let host = key();
    let mut view = GuestView::new(GAME, host, key());
    view.watch("Wren", BTM);
    let watching = msg(Body::Watching {
        invite: "BTM-0000".into(),
        map: "Lava Run".into(),
        commander_death: false,
        mods: Some(vec![RoomMod::new(Digest([7; 32]))]),
        mods_rev: 1,
        delay: 0,
    });
    assert_eq!(view.handle(host, &watching), Some(GuestEvent::Watching));
    // an address that moves while the mods download must not have the host send `launch`
    assert!(view.set_addr("198.51.100.4:5000", None).is_none());
    assert!(view.set_watch_mods_ready());
    assert!(view.set_addr("198.51.100.4:5000", None).is_some());
}
