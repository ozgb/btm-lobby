//! Relays that are down, silent or slow, beside one that answers. Stand-ins in this process, so
//! these run everywhere.

mod standin;

use std::time::{Duration, Instant};

use lobby_core::dm::Dm;
use lobby_core::protocol::{Body, ListingState, Message, new_game_id};
use lobby_core::room::{Admit, Room, RoomSetup};
use lobby_core::{Identity, LobbyClient};
use nostr::prelude::{Event, EventBuilder, FinalizeEvent, Keys, Kind as EventKind, Tag, Timestamp};
use standin::{Kind, Login, Relay};

const SECOND: Duration = Duration::from_secs(1);

async fn client(urls: &[&str]) -> (LobbyClient, Identity) {
    let dir = tempfile::tempdir().unwrap();
    let me = Identity::load_or_create(dir.path()).unwrap();
    let urls: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
    (LobbyClient::connect(&me, &urls).await.unwrap(), me)
}

async fn say(client: &LobbyClient) -> lobby_core::Result<()> {
    let message = Message::new(
        new_game_id(),
        Body::Chat {
            text: "hi".into(),
            from: None,
        },
    );
    client
        .send_to(&[Keys::generate().public_key()], &message)
        .await
}

async fn arrives(relay: &Relay) {
    let asked = Instant::now();
    while relay.events().is_empty() {
        assert!(asked.elapsed() < 10 * SECOND, "never reached {}", relay.url);
        tokio::time::sleep(SECOND / 20).await;
    }
}

fn profile(keys: &Keys, name: &str) -> Event {
    EventBuilder::new(EventKind::Metadata, format!(r#"{{"name":"{name}"}}"#))
        .finalize(keys)
        .unwrap()
}

#[tokio::test]
async fn publishing_doesnt_wait_for_slow_and_silent_relays_which_are_still_sent_it() {
    let good = Relay::start(Kind::Good).await;
    let mute = Relay::start(Kind::Mute).await;
    let slow = Relay::start(Kind::Lag(3 * SECOND)).await;
    let late = Relay::start(Kind::Late(3 * SECOND)).await;
    let (client, _) = client(&[&good.url, &mute.url, &slow.url, &late.url]).await;
    let started = Instant::now();
    say(&client).await.unwrap();
    assert!(started.elapsed() < 2 * SECOND, "{:?}", started.elapsed());
    assert_eq!(good.events().len(), 1);
    arrives(&slow).await;
    arrives(&late).await;
}

#[tokio::test]
async fn leaving_waits_for_what_is_still_being_sent() {
    let good = Relay::start(Kind::Good).await;
    let late = Relay::start(Kind::Late(3 * SECOND)).await;
    let (client, _) = client(&[&good.url, &late.url]).await;
    say(&client).await.unwrap();
    client.shutdown().await;
    assert_eq!(late.events().len(), 1);
}

#[tokio::test]
async fn nothing_counts_as_sent_that_no_relay_took() {
    let deny = Relay::start(Kind::Deny).await;
    let mute = Relay::start(Kind::Mute).await;
    let refused = Relay::refusing().await;
    let (client_of_them, _) = client(&[&deny.url, &mute.url, &refused]).await;
    assert!(say(&client_of_them).await.is_err());

    // one that takes it after another has refused it counts
    let slow = Relay::start(Kind::Lag(2 * SECOND)).await;
    let (client, _) = client(&[&deny.url, &slow.url]).await;
    say(&client).await.unwrap();
    assert_eq!(slow.events().len(), 1);
}

#[tokio::test]
async fn a_slow_relays_answers_are_used_every_time() {
    let good = Relay::start(Kind::Good).await;
    let slow = Relay::start(Kind::Lag(2 * SECOND)).await;
    let other = Keys::generate();
    slow.add(profile(&other, "there"));
    let (client, _) = client(&[&good.url, &slow.url]).await;
    for _ in 0..2 {
        let found = client.profiles(&[other.public_key()]).await.unwrap();
        assert_eq!(found[&other.public_key()].name.as_deref(), Some("there"));
    }
}

#[tokio::test]
async fn a_silent_relay_is_waited_for_once_and_heard_when_it_answers_again() {
    let good = Relay::start(Kind::Good).await;
    let other = Keys::generate();
    let wanted = [other.public_key()];
    let quiet = Relay::start(Kind::Mute).await;
    quiet.add(profile(&other, "there"));
    let (client, _) = client(&[&good.url, &quiet.url]).await;

    let started = Instant::now();
    assert!(client.profiles(&wanted).await.unwrap().is_empty());
    assert!(started.elapsed() >= 7 * SECOND, "it may have been slow");
    let started = Instant::now();
    assert!(client.profiles(&wanted).await.unwrap().is_empty());
    assert!(started.elapsed() < 2 * SECOND, "{:?}", started.elapsed());

    // it answers again, and slowly: the question it is late for tells, the next one waits
    quiet.now(Kind::Lag(2 * SECOND));
    client.profiles(&wanted).await.unwrap();
    tokio::time::sleep(3 * SECOND).await;
    let found = client.profiles(&wanted).await.unwrap();
    assert_eq!(found.len(), 1);
}

#[tokio::test]
async fn a_relay_thought_silent_that_has_begun_to_answer_gets_its_whole_time() {
    let good = Relay::start(Kind::Good).await;
    let quiet = Relay::start(Kind::Mute).await;
    let others = [Keys::generate(), Keys::generate()];
    let wanted = [others[0].public_key(), others[1].public_key()];
    for other in &others {
        quiet.add(profile(other, "there"));
    }
    let (client, _) = client(&[&good.url, &quiet.url]).await;
    assert!(client.profiles(&wanted).await.unwrap().is_empty());
    quiet.now(Kind::Trickle(2 * SECOND));
    assert_eq!(client.profiles(&wanted).await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_list_that_replaces_another_waits_for_a_relay_that_was_silent() {
    let good = Relay::start(Kind::Good).await;
    let quiet = Relay::start(Kind::Mute).await;
    let (client, me) = client(&[&good.url, &quiet.url]).await;
    assert!(client.follows().await.unwrap().is_empty());

    // only the quiet one has the list, as after following from another computer
    let [first, second] = [(); 2].map(|()| Keys::generate().public_key());
    let list = EventBuilder::new(EventKind::ContactList, "")
        .tags([Tag::public_key(first)])
        .custom_created_at(Timestamp::now())
        .finalize(me.keys())
        .unwrap();
    quiet.add(list);
    quiet.now(Kind::Lag(2 * SECOND));
    client.follow(second).await.unwrap();
    assert_eq!(client.follows().await.unwrap(), [first, second]);
}

/// A client whose second relay has gone silent, with a profile asked for in vain.
async fn with_silent(good: &Relay, quiet: &Relay) -> (LobbyClient, Identity) {
    let (client, me) = client(&[&good.url, &quiet.url]).await;
    let nobody = [Keys::generate().public_key()];
    assert!(client.profiles(&nobody).await.unwrap().is_empty());
    (client, me)
}

async fn found_at(client: &LobbyClient, quiet: &Relay) -> usize {
    let other = Keys::generate();
    quiet.add(profile(&other, "there"));
    client.profiles(&[other.public_key()]).await.unwrap().len()
}

#[tokio::test]
async fn a_relay_that_stirs_while_being_waited_for_gets_its_whole_time() {
    let good = Relay::start(Kind::Good).await;
    let quiet = Relay::start(Kind::Mute).await;
    let (client, _) = with_silent(&good, &quiet).await;
    quiet.now(Kind::Stirs(2 * SECOND));
    assert_eq!(found_at(&client, &quiet).await, 1);
}

#[tokio::test]
async fn a_relay_that_has_said_anything_since_is_silent_no_more() {
    let good = Relay::start(Kind::Good).await;
    let quiet = Relay::start(Kind::Mute).await;
    let (client, _) = with_silent(&good, &quiet).await;
    quiet.notice();
    tokio::time::sleep(SECOND / 2).await;
    quiet.now(Kind::Lag(2 * SECOND));
    assert_eq!(found_at(&client, &quiet).await, 1);
}

#[tokio::test]
async fn a_relay_that_only_wasnt_connected_is_not_silent() {
    let good = Relay::start(Kind::Good).await;
    let late = Relay::start(Kind::Late(14 * SECOND)).await;
    let (client, _) = client(&[&good.url, &late.url]).await;
    assert_eq!(found_at(&client, &late).await, 0);
    let asked = Instant::now();
    while client.relays().await.iter().any(|r| !r.connected) {
        assert!(asked.elapsed() < 10 * SECOND);
        tokio::time::sleep(SECOND / 10).await;
    }
    tokio::time::sleep(SECOND).await;
    late.now(Kind::Lag(2 * SECOND));
    assert_eq!(found_at(&client, &late).await, 1);
}

#[tokio::test]
async fn a_relay_asked_on_its_own_isnt_given_up_before_another_has_answered() {
    let good = Relay::start(Kind::Good).await;
    let quiet = Relay::start(Kind::Good).await;
    let (other, _) = client(&[&quiet.url]).await;
    let (client, me) = client(&[&good.url, &quiet.url]).await;
    // only the quiet one has the message
    other
        .send_dm(
            &Dm::new(
                other.public_key(),
                me.public_key(),
                "hi",
                Timestamp::now().as_secs(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    quiet.now(Kind::Mute);
    let nobody = [Keys::generate().public_key()];
    client.profiles(&nobody).await.unwrap();
    // after the other, and after the old 500 ms and both tries that would follow it
    good.now(Kind::Lag(3 * SECOND));
    quiet.now(Kind::Lag(3 * SECOND + SECOND / 5));
    let (messages, _) = client.dm_history().await.unwrap();
    assert_eq!(messages.len(), 1);
}

#[tokio::test]
async fn the_list_of_followers_waits_for_every_relay() {
    let good = Relay::start(Kind::Good).await;
    let quiet = Relay::start(Kind::Mute).await;
    let (client, me) = with_silent(&good, &quiet).await;
    let follower = Keys::generate();
    let list = EventBuilder::new(EventKind::ContactList, "")
        .tags([Tag::public_key(me.public_key())])
        .finalize(&follower)
        .unwrap();
    quiet.add(list);
    quiet.now(Kind::Lag(2 * SECOND));
    let found = client.followers().await.unwrap();
    assert_eq!(found.keys, [follower.public_key()]);
    assert!(found.whole);
}

fn contacts(of: &Keys, names: &[&LobbyClient], at: u64) -> Event {
    EventBuilder::new(EventKind::ContactList, "")
        .tags(names.iter().map(|c| Tag::public_key(c.public_key())))
        .custom_created_at(Timestamp::from(at))
        .finalize(of)
        .unwrap()
}

#[tokio::test]
async fn followers_say_when_a_relay_didnt_answer_and_who_is_gone() {
    let good = Relay::start(Kind::Good).await;
    let other = Relay::start(Kind::Good).await;
    let (client, _) = client(&[&good.url, &other.url]).await;
    let [stays, leaves, elsewhere] = [(); 3].map(|()| Keys::generate());
    let now = Timestamp::now().as_secs();
    good.add(contacts(&stays, &[&client], now - 10));
    good.add(contacts(&leaves, &[&client], now - 10));
    other.add(contacts(&elsewhere, &[&client], now - 10));
    let found = client.followers().await.unwrap();
    assert!(found.whole && found.keys.len() == 3 && found.gone.is_empty());

    good.add(contacts(&leaves, &[], now));
    other.now(Kind::Mute);
    let found = client.followers().await.unwrap();
    assert!(!found.whole);
    assert_eq!(found.keys, [stays.public_key()]);
    // the one only the mute relay knows of is neither there nor gone
    assert_eq!(found.gone, [leaves.public_key()]);
}

#[tokio::test]
async fn a_cut_answer_about_followers_is_not_the_whole_list() {
    let good = Relay::start(Kind::Good).await;
    let loud = Relay::start(Kind::Repeats).await;
    let (client, _) = client(&[&good.url, &loud.url]).await;
    let follower = Keys::generate();
    let list = EventBuilder::new(EventKind::ContactList, "n".repeat(60_000))
        .tags([Tag::public_key(client.public_key())])
        .finalize(&follower)
        .unwrap();
    loud.add(list);
    let found = client.followers().await.unwrap();
    assert!(!found.whole);
}

#[tokio::test]
async fn a_relay_that_drops_during_a_question_isnt_waited_for() {
    let good = Relay::start(Kind::Good).await;
    for followers in [false, true] {
        let drops = Relay::start(Kind::Drops).await;
        let (client, _) = client(&[&good.url, &drops.url]).await;
        let started = Instant::now();
        if followers {
            assert!(!client.followers().await.unwrap().whole);
        } else {
            let nobody = [Keys::generate().public_key()];
            client.profiles(&nobody).await.unwrap();
        }
        assert!(started.elapsed() < 3 * SECOND, "{:?}", started.elapsed());
    }
}

#[tokio::test]
async fn a_relay_that_closes_the_question_isnt_waited_for() {
    let good = Relay::start(Kind::Good).await;
    for why in [
        "",
        "blocked: no",
        "rate-limited: slow down",
        "restricted: not for auth-required players",
    ] {
        let closes = Relay::start(Kind::Closes(why)).await;
        let (client, _) = client(&[&good.url, &closes.url]).await;
        let started = Instant::now();
        assert!(!client.followers().await.unwrap().whole, "{why}");
        assert!(started.elapsed() < 3 * SECOND, "{why}");
    }
}

#[tokio::test]
async fn a_relay_that_refuses_the_login_isnt_waited_for() {
    let good = Relay::start(Kind::Good).await;
    for login in [Login::Refuses, Login::RefusesOnce, Login::RefusesUnclosed] {
        let relay = Relay::start(Kind::Login(login)).await;
        let (client, _) = client(&[&good.url, &relay.url]).await;
        for call in 0..2 {
            // one that never closes is silent about later questions, not refusing them
            if login == Login::RefusesUnclosed && call == 1 {
                break;
            }
            let started = Instant::now();
            assert!(!client.followers().await.unwrap().whole, "{login:?} {call}");
            assert!(started.elapsed() < 3 * SECOND, "{login:?} {call}");
        }
    }
}

#[tokio::test]
async fn a_relay_that_takes_the_login_is_waited_for() {
    let relay = Relay::start(Kind::Login(Login::Accepts)).await;
    let (client, _) = client(&[&relay.url]).await;
    let follower = Keys::generate();
    relay.add(contacts(&follower, &[&client], Timestamp::now().as_secs()));
    let found = client.followers().await.unwrap();
    assert!(found.whole);
    assert_eq!(found.keys, [follower.public_key()]);
}

#[tokio::test]
async fn closing_the_connection_ends_a_waiting_question() {
    let mute = Relay::start(Kind::Mute).await;
    let (client, _) = client(&[&mute.url]).await;
    let asking = tokio::spawn({
        let client = client.clone();
        async move { client.followers().await }
    });
    tokio::time::sleep(SECOND / 2).await;
    let started = Instant::now();
    client.disconnect().await;
    assert!(asking.await.unwrap().is_err());
    assert!(started.elapsed() < 3 * SECOND);
}

#[tokio::test]
async fn followers_asked_for_during_a_read_share_it() {
    let good = Relay::start(Kind::Good).await;
    for relays in [vec![Kind::Good, Kind::Mute], vec![Kind::Mute]] {
        let mut started_relays = Vec::new();
        for kind in &relays {
            started_relays.push(match kind {
                Kind::Good => None,
                kind => Some(Relay::start(*kind).await),
            });
        }
        let urls: Vec<&str> = started_relays
            .iter()
            .map(|r| r.as_ref().map_or(good.url.as_str(), |r| r.url.as_str()))
            .collect();
        let (client, _) = client(&urls).await;
        let started = Instant::now();
        let all = futures::future::join_all((0..4).map(|_| client.followers())).await;
        assert!(started.elapsed() < 20 * SECOND, "{:?}", started.elapsed());
        for found in &all {
            assert_eq!(found.is_ok(), urls.len() == 2);
            assert!(found.as_ref().map_or(true, |f| !f.whole));
        }
    }
}

#[tokio::test]
async fn with_no_relay_answering_the_followers_are_unknown_rather_than_none() {
    let quiet = Relay::start(Kind::Mute).await;
    let (client, _) = client(&[&quiet.url]).await;
    assert!(client.followers().await.is_err());
}

#[tokio::test]
async fn a_relay_that_repeats_itself_is_cut_off() {
    let good = Relay::start(Kind::Good).await;
    let loud = Relay::start(Kind::Repeats).await;
    let other = Keys::generate();
    let big = "n".repeat(60_000);
    loud.add(profile(&other, &big));
    let (client, _) = client(&[&good.url, &loud.url]).await;
    let started = Instant::now();
    let found = client.profiles(&[other.public_key()]).await.unwrap();
    assert_eq!(found.len(), 1);
    assert!(started.elapsed() < 7 * SECOND, "{:?}", started.elapsed());
}

#[tokio::test]
async fn each_listing_of_a_game_is_later_than_the_one_before() {
    let relay = Relay::start(Kind::Good).await;
    let (client, me) = client(&[&relay.url]).await;
    let game = new_game_id();
    let room = Room::new(
        me.public_key(),
        "host",
        RoomSetup {
            game: game.clone(),
            title: "t".into(),
            map: "Lava Run".into(),
            commander_death: true,
            mods: Vec::new(),
            btm: "b".into(),
            seats: 4,
            invite: "INVITE".into(),
            admit: Admit::Everyone,
        },
    )
    .unwrap();
    let mut content = room.listing();
    for _ in 0..3 {
        client.publish_listing(&game, &content).await.unwrap();
    }
    content.state = ListingState::Closed;
    client.publish_listing(&game, &content).await.unwrap();
    let dates: Vec<u64> = relay
        .events()
        .iter()
        .map(|e| e.created_at.as_secs())
        .collect();
    assert!(dates.windows(2).all(|w| w[1] > w[0]), "{dates:?}");
}

#[tokio::test]
async fn a_relay_that_is_down_doesnt_hold_up_the_first_question() {
    let good = Relay::start(Kind::Good).await;
    let refused = Relay::refusing().await;
    let started = Instant::now();
    let (client, _) = client(&[&good.url, &refused]).await;
    client.follows().await.unwrap();
    // connecting's 5 s, and not the 8 s a question waits on top
    assert!(started.elapsed() < 8 * SECOND, "{:?}", started.elapsed());
}
