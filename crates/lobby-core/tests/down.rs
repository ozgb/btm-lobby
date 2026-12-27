//! Relays that are down, silent or slow, beside one that answers. Stand-ins in this process, so
//! these run everywhere.

mod standin;

use std::time::{Duration, Instant};

use lobby_core::protocol::{Body, Message, new_game_id};
use lobby_core::{Identity, LobbyClient};
use nostr::prelude::{Event, EventBuilder, FinalizeEvent, Keys, Kind as EventKind, Tag, Timestamp};
use standin::{Kind, Relay};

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
