use std::collections::HashSet;
use std::net::TcpListener;
use std::time::Duration;

use btm_lobby::fetch::{Fetcher, ModFetch};
use btm_lobby::store::Store;
use futures::{Stream, StreamExt};
use lobby_core::Identity;
use lobby_core::mods::{ModListing, ModVersion};
use lobby_core::protocol::{RefuseReason, Suggestion};
use lobby_core::room::{GuestEvent, GuestView};
use nostr_sdk::prelude::EventId;

use super::*;
use crate::mods::MODS;

const FILLED: u64 = 1_800_000_000;

#[test]
fn only_relays_on_this_machine_are_filled() {
    for ok in [
        "ws://127.0.0.1:7777",
        "ws://localhost:1",
        "ws://[::1]:7777",
        "ws://127.9.9.9",
    ] {
        assert_eq!(check_local(ok), Ok(()));
    }
    for bad in [
        "wss://relay.damus.io",
        "ws://192.168.1.5:7777",
        "ws://0.0.0.0:7777",
        "ws://127.0.0.1.example.com",
        "ws://localhost.example.com",
        "ws://127.0.0.1@example.com",
        "nonsense",
    ] {
        assert!(check_local(bad).is_err(), "{bad}");
    }
}

#[test]
fn arguments() {
    let args = |s: &str| parse(s.split_whitespace().map(String::from));
    let me = Identity::generate();
    assert_eq!(args(""), Ok(Args::default()));
    let both = Args {
        me: Some(me.public_key()),
        once: true,
    };
    assert_eq!(args(&format!("--once --me {}", me.npub())), Ok(both));
    for bad in ["--me", "--me nobody", "--twice"] {
        assert!(args(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_second_run_makes_the_same_events() {
    let ids = || -> Vec<EventId> {
        let events = social::events(FILLED, "http://127.0.0.1:1").unwrap();
        events.iter().map(|e| e.id).collect()
    };
    let first = ids();
    assert_eq!(first, ids());
    assert_eq!(first.iter().collect::<HashSet<_>>().len(), first.len());
}

#[test]
fn every_mod_can_be_installed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    files::serve(listener);
    let events = social::events(FILLED, &server).unwrap();
    let versions: Vec<ModVersion> = events.iter().filter_map(ModVersion::from_event).collect();
    assert_eq!(
        versions.len(),
        MODS.iter().map(|m| m.versions.len()).sum::<usize>()
    );
    let listings = ModListing::newest(events.iter().filter_map(ModListing::from_event));
    assert_eq!(listings.len(), MODS.len());
    for l in listings.iter().filter_map(|l| l.latest) {
        assert!(
            versions
                .iter()
                .any(|v| (v.id, v.digest) == (l.version, l.digest))
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path());
    let mut report = |_| true;
    let fetcher = Fetcher::new(&store, true, &mut report);
    for v in &versions {
        let all = vec![v.clone()];
        let want = ModFetch::new(
            v.digest,
            all,
            None,
            |_| false,
            &Default::default(),
            &[],
            true,
        );
        let got = fetcher.fetch(&want).unwrap();
        assert_eq!((got.digest, &got.manifest.name), (v.digest, &v.name));
    }
}

async fn next<T>(stream: &mut (impl Stream<Item = T> + Unpin)) -> T {
    let next = tokio::time::timeout(Duration::from_secs(20), stream.next());
    next.await
        .expect("the relay is silent")
        .expect("the stream ended")
}

/// Waits for the host's answer that `is` picks.
async fn answer(
    view: &mut GuestView,
    messages: &mut (impl Stream<Item = lobby_core::protocol::Incoming> + Unpin),
    is: impl Fn(&GuestEvent) -> bool,
) {
    loop {
        let i = next(messages).await;
        if view.handle(i.sender, &i.message).is_some_and(|e| is(&e)) {
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_is_filled_once_and_its_rooms_answer() {
    let relay = std::env::var("BTM_LOBBY_TEST_RELAY").unwrap_or_default();
    if relay.is_empty() {
        eprintln!("skipped: set BTM_LOBBY_TEST_RELAY=ws://127.0.0.1:7777 to run relay tests");
        return;
    }
    let relays = [relay];
    let identity = Identity::generate();
    let me = identity.public_key();
    let client = LobbyClient::connect(&identity, &relays).await.unwrap();

    let mut first = None;
    for _ in 0..2 {
        fill(&relays, Some(me)).await.unwrap();
        let followers = client.followers().await.unwrap();
        assert_eq!(followers.len(), people::FRIENDS);
        let ann = lobby_core::marks::Subject::from(lobby_core::marks::ModKey {
            author: PEOPLE[0].key(),
            id: "thick-armour".into(),
        });
        let comments = client.mod_comments(&ann, &[]).await.unwrap().comments.len();
        let sent: usize = PEOPLE.iter().map(|p| p.writes.len()).sum();
        let (dms, _) = client.dm_history().await.unwrap();
        assert_eq!(dms.len(), sent);
        let packs = client
            .packs(Some(&PEOPLE.each_ref().map(Person::key)))
            .await;
        let there = (comments, packs.unwrap().len());
        assert_eq!(*first.get_or_insert(there), there);
    }

    let (stop, stopped) = watch::channel(false);
    let mut rooms = rooms::open(&relays, stopped).await.unwrap();
    let mut messages = client.messages();
    let mut listings = client.listings();
    let mut found = std::collections::HashMap::new();
    while found.len() < rooms.len() {
        let l = next(&mut listings).await;
        if PEOPLE.iter().any(|p| p.key() == l.host) {
            found.insert(l.content.title.clone(), l);
        }
    }

    for title in ["Everyone welcome", "Modded evening", "Ask first"] {
        let mut view = GuestView::from_listing(&found[title], me);
        client.send(&view.join("me", "v0.5.4")).await.unwrap();
        let seated = |e: &GuestEvent| matches!(e, GuestEvent::Accepted { .. });
        answer(&mut view, &mut messages, seated).await;
        let greeted = |e: &GuestEvent| matches!(e, GuestEvent::Chat(_));
        answer(&mut view, &mut messages, greeted).await;
        if title == "Everyone welcome" {
            client.send(&view.set_ready(true).unwrap()).await.unwrap();
            answer(&mut view, &mut messages, greeted).await;
            client.send(&view.ready_again().unwrap()).await.unwrap();
            let map = Suggestion::Map("Metal Heck".into());
            client.send(&view.suggest(map).unwrap()).await.unwrap();
            while view.map() != "Metal Heck" {
                answer(&mut view, &mut messages, |e| *e == GuestEvent::RoomChanged).await;
            }
            let ready_lines = view.chat().filter(|l| l.text.starts_with("Ready")).count();
            assert_eq!(ready_lines, 1);
        }
        client.send(&view.leave()).await.unwrap();
    }
    for (title, reason) in [
        ("Full house", RefuseReason::Full),
        ("Already playing", RefuseReason::Started),
    ] {
        let mut view = GuestView::from_listing(&found[title], me);
        client.send(&view.join("me", "v0.5.4")).await.unwrap();
        answer(&mut view, &mut messages, |e| {
            *e == GuestEvent::Refused(reason)
        })
        .await;
    }

    stop.send(true).unwrap();
    while let Some(ended) = rooms.join_next().await {
        ended.unwrap().unwrap();
    }
}
