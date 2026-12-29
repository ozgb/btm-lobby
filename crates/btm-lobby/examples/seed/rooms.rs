//! Rooms of made-up hosts, who answer like a lobby does. They have no btm, so no match starts.

use std::collections::HashSet;
use std::net::SocketAddrV4;
use std::time::Duration;

use futures::StreamExt;
use lobby_core::client::HostedListing;
use lobby_core::protocol::{Body, Message, Suggestion, new_game_id};
use lobby_core::room::{Admit, Outgoing, Room, RoomSetup};
use lobby_core::{LobbyClient, PublicKey};
use lobby_net::{Outside, Secret, invite_code};
use nostr_sdk::prelude::Timestamp;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::mods::named;
use crate::people::{PEOPLE, Person};
use crate::{Res, connect};

/// The btm release of the rooms: the lobby downloads it to join one.
const BTM: &str = "v0.5.4";
/// How long a host thinks about a request to join.
const THINKS: Duration = Duration::from_secs(3);

struct Plan {
    host: usize,
    title: &'static str,
    map: &'static str,
    seats: usize,
    /// Seated from the start, by their places in `PEOPLE`.
    guests: &'static [usize],
    computers: usize,
    mods: &'static [&'static str],
    asks: bool,
    started: bool,
}

const PLANS: [Plan; 5] = [
    Plan {
        host: 0,
        title: "Everyone welcome",
        map: "Painted Desert",
        seats: 4,
        guests: &[1],
        computers: 1,
        mods: &[],
        asks: false,
        started: false,
    },
    Plan {
        host: 2,
        title: "Modded evening",
        map: "Lava Run",
        seats: 4,
        guests: &[],
        computers: 0,
        mods: &["thick-armour", "large-armies"],
        asks: false,
        started: false,
    },
    Plan {
        host: 3,
        title: "Ask first",
        map: "Metal Heck",
        seats: 3,
        guests: &[],
        computers: 0,
        mods: &[],
        asks: true,
        started: false,
    },
    Plan {
        host: 4,
        title: "Full house",
        map: "Lava Run",
        seats: 2,
        guests: &[5],
        computers: 0,
        mods: &[],
        asks: false,
        started: false,
    },
    Plan {
        host: 6,
        title: "Already playing",
        map: "Painted Desert",
        seats: 3,
        guests: &[],
        computers: 2,
        mods: &["match-clock"],
        asks: false,
        started: true,
    },
];

/// The name a player has in a room.
fn name(person: &Person) -> &'static str {
    person.name.unwrap_or("Player")
}

fn room(plan: &Plan) -> Res<Room> {
    let host = &PEOPLE[plan.host];
    // nothing listens there: the code only has to be readable
    let nowhere = Outside {
        addr: SocketAddrV4::new([127, 0, 0, 1].into(), 9),
        symmetric: false,
        forwarded: false,
    };
    let setup = RoomSetup {
        game: new_game_id(),
        title: plan.title.into(),
        map: plan.map.into(),
        commander_death: true,
        mods: plan.mods.iter().map(|id| named(id).in_room()).collect(),
        btm: BTM.into(),
        seats: plan.seats,
        invite: invite_code(&nowhere, &Secret::random()),
        admit: Admit::Everyone,
    };
    let mut room = Room::new(host.key(), name(host), setup)?;
    for guest in plan.guests.iter().map(|i| &PEOPLE[*i]) {
        let join = Body::Join {
            name: name(guest).into(),
            btm: BTM.into(),
            can_ready: false,
        };
        let join = Message::new(room.game(), join);
        room.handle(guest.key(), &join, Timestamp::now().as_secs());
    }
    for n in 0..plan.computers {
        room.add_ai((plan.seats - 1 - n) as u8)?;
    }
    if plan.asks {
        room.set_admit(Admit::Keys(HashSet::new()));
    }
    if plan.started {
        // listed as one to watch, but there is no match to show, so every `watch` is refused
        room.set_watch(Some((Admit::Keys(HashSet::new()), 30)))?;
        room.start()?;
    }
    Ok(room)
}

/// Opens every room; each closes when `stopped` says so.
pub async fn open(relays: &[String], stopped: watch::Receiver<bool>) -> Res<JoinSet<Res<()>>> {
    let mut tasks = JoinSet::new();
    for plan in &PLANS {
        let client = connect(&PEOPLE[plan.host], relays).await?;
        let room = room(plan)?;
        let listing = client.host_listing(room.game(), room.listing()).await?;
        tasks.spawn(host(client, room, listing, stopped.clone()));
    }
    Ok(tasks)
}

/// Sends what isn't for made-up guests: nobody reads theirs.
async fn send(client: &LobbyClient, mut out: Vec<Outgoing>) {
    for o in &mut out {
        o.to.retain(|pk| PEOPLE.iter().all(|p| p.key() != *pk));
    }
    if let Err(e) = client.send_all(out).await {
        eprintln!("a host's answer didn't arrive: {e}");
    }
}

fn hears(room: &mut Room, from: PublicKey, message: &Message) -> Vec<Outgoing> {
    let was_here = room.guest(&from).is_some();
    let was_ready = is_ready(room, from);
    let mut out = room.handle(from, message, Timestamp::now().as_secs());
    if !was_here && room.guest(&from).is_some() {
        out.extend(greet(room));
    }
    match &message.body {
        // a lobby says it again and again
        Body::Ready { .. } if !was_ready && is_ready(room, from) => {
            out.extend(room.say("Ready noted! I have no btm though, so this match never starts."));
        }
        Body::Suggest { .. } => {
            for suggested in room.suggestions().to_vec() {
                out.extend(match &suggested.what {
                    Suggestion::Map(map) => room.set_map(map).unwrap_or_default(),
                    Suggestion::Mod(_) => room.dismiss_suggestion(&suggested.what),
                });
            }
        }
        _ => {}
    }
    out
}

/// Of two listings within one second the relay may keep the older, so what it refuses is published
/// again with a later date.
async fn insist<F: Future<Output = lobby_core::Result<()>>>(
    publish: impl Fn() -> F,
) -> lobby_core::Result<()> {
    if publish().await.is_ok() {
        return Ok(());
    }
    tokio::time::sleep(Duration::from_millis(1100)).await;
    publish().await
}

fn is_ready(room: &Room, guest: PublicKey) -> bool {
    let mut seats = room.seats().iter();
    seats.any(|s| s.pubkey == Some(guest) && s.is_ready() == Some(true))
}

fn greet(room: &mut Room) -> Vec<Outgoing> {
    room.say("Hi! I'm made up. Suggest a map and I'll take it, suggest a mod and I won't.")
}

async fn host(
    client: LobbyClient,
    mut room: Room,
    listing: HostedListing,
    mut stopped: watch::Receiver<bool>,
) -> Res<()> {
    let mut messages = client.messages();
    let mut thinks_until = None;
    loop {
        let thought = async {
            match thinks_until {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let before = room.listing();
        let out = tokio::select! {
            _ = stopped.wait_for(|s| *s) => break,
            incoming = messages.next() => match incoming {
                Some(i) => hears(&mut room, i.sender, &i.message),
                None => return Err(format!("{} lost its relay", before.title).into()),
            },
            () = thought => {
                thinks_until = None;
                let asking: Vec<PublicKey> = room.requests().map(|r| r.pubkey).collect();
                let mut out = Vec::new();
                for pk in asking {
                    // it stays on the list when no seat is open
                    if let Ok(seated) = room.accept_request(&pk) {
                        out.extend(seated);
                        out.extend(greet(&mut room));
                    }
                }
                out
            }
        };
        send(&client, out).await;
        let asked = room.requests().next().is_some();
        let has_seat = room.listing().seats.iter().any(|s| s.pubkey.is_none());
        let soon = || tokio::time::Instant::now() + THINKS;
        thinks_until = (asked && has_seat).then(|| thinks_until.unwrap_or_else(soon));
        if room.listing() != before
            && let Err(e) = insist(|| listing.update(room.listing())).await
        {
            eprintln!("the listing of {} is out of date: {e}", before.title);
        }
    }
    send(&client, room.close()).await;
    insist(|| listing.close()).await?;
    client.shutdown().await;
    Ok(())
}
