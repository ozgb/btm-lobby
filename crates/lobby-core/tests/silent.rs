//! A relay that connects and never answers, beside one that does.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use lobby_core::protocol::{Body, Message as Said, new_game_id};
use lobby_core::{Identity, LobbyClient};
use nostr::prelude::{Event, EventBuilder, FinalizeEvent, Keys, Kind, PublicKey};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

const SECOND: Duration = Duration::from_secs(1);

/// How long a stand-in relay takes over each message; `None` for one that never answers.
type Pace = Arc<Mutex<Option<Duration>>>;

struct Relay {
    url: String,
    pace: Pace,
    /// Events published to it, answered or not.
    got: Arc<Mutex<Vec<Event>>>,
}

impl Relay {
    async fn start(pace: Option<Duration>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let pace: Pace = Arc::new(Mutex::new(pace));
        let got: Arc<Mutex<Vec<Event>>> = Arc::default();
        let (now, events) = (pace.clone(), got.clone());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (pace, got) = (now.clone(), events.clone());
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                    while let Some(Ok(message)) = ws.next().await {
                        let Ok(Value::Array(parts)) =
                            serde_json::from_str(message.to_text().unwrap_or_default())
                        else {
                            continue;
                        };
                        if parts[0] == "EVENT" {
                            let event = Event::from_json(parts[1].to_string()).unwrap();
                            got.lock().unwrap().push(event);
                        }
                        let Some(wait) = *pace.lock().unwrap() else {
                            continue;
                        };
                        tokio::time::sleep(wait).await;
                        let mut answers = Vec::new();
                        if parts[0] == "REQ" {
                            for e in got.lock().unwrap().iter() {
                                let e: Value = serde_json::from_str(&e.as_json()).unwrap();
                                answers.push(json!(["EVENT", parts[1], e]));
                            }
                            answers.push(json!(["EOSE", parts[1]]));
                        } else if parts[0] == "EVENT" {
                            answers.push(json!(["OK", parts[1]["id"], true, ""]));
                        }
                        for answer in answers {
                            let _ = ws.send(Message::text(answer.to_string())).await;
                        }
                    }
                });
            }
        });
        Self { url, pace, got }
    }
}

async fn client<const N: usize>(relays: [&Relay; N]) -> LobbyClient {
    let dir = tempfile::tempdir().unwrap();
    let me = Identity::load_or_create(dir.path()).unwrap();
    LobbyClient::connect(&me, &relays.map(|r| r.url.clone()))
        .await
        .unwrap()
}

async fn timed<T>(what: &str, work: impl Future<Output = T>) -> (T, Duration) {
    let started = Instant::now();
    let done = work.await;
    println!("{what}: {:?}", started.elapsed());
    (done, started.elapsed())
}

async fn publish(client: &LobbyClient) -> Duration {
    let text = "hi".into();
    let said = Said::new(new_game_id(), Body::Chat { text, from: None });
    let to = [Keys::generate().public_key()];
    let (sent, took) = timed("publish", client.send_to(&to, &said)).await;
    sent.unwrap();
    took
}

/// A profile only `relay` has, and how long it took to get it.
async fn profile(client: &LobbyClient, relay: &Relay) -> Duration {
    let keys = Keys::generate();
    let event = EventBuilder::new(Kind::Metadata, r#"{"name":"them"}"#)
        .finalize(&keys)
        .unwrap();
    relay.got.lock().unwrap().push(event);
    let who: [PublicKey; 1] = [keys.public_key()];
    let (found, took) = timed("profiles", client.profiles(&who)).await;
    assert!(found.unwrap().contains_key(&who[0]));
    took
}

#[tokio::test]
async fn a_silent_relay_is_waited_for_once_and_is_still_sent_everything() {
    let good = Relay::start(Some(Duration::ZERO)).await;
    let mute = Relay::start(None).await;
    let client = client([&good, &mute]).await;
    publish(&client).await;
    for _ in 0..2 {
        assert!(publish(&client).await < 2 * SECOND);
        assert!(profile(&client, &good).await < 2 * SECOND);
    }
    let asked = Instant::now();
    while mute.got.lock().unwrap().len() < 3 {
        assert!(asked.elapsed() < 2 * SECOND);
        tokio::time::sleep(SECOND / 20).await;
    }

    // once it answers again it is waited for like any other
    *mute.pace.lock().unwrap() = Some(SECOND);
    publish(&client).await;
    tokio::time::sleep(2 * SECOND).await;
    assert!(publish(&client).await >= SECOND);
}

#[tokio::test]
async fn a_question_learns_of_a_silent_relay_too() {
    let good = Relay::start(Some(Duration::ZERO)).await;
    let mute = Relay::start(None).await;
    let client = client([&good, &mute]).await;
    profile(&client, &good).await;
    assert!(profile(&client, &good).await < 2 * SECOND);
    assert!(publish(&client).await < 2 * SECOND);
}

#[tokio::test]
async fn one_silent_relay_doesnt_lose_what_another_sent_in_time() {
    let good = Relay::start(Some(Duration::ZERO)).await;
    let back = Relay::start(None).await;
    let mute = Relay::start(None).await;
    let client = client([&good, &back, &mute]).await;
    publish(&client).await;
    *back.pace.lock().unwrap() = Some(Duration::ZERO);
    // only the one that was silent has it
    assert!(profile(&client, &back).await < 2 * SECOND);
}

#[tokio::test]
async fn a_slow_relay_that_answers_is_waited_for_every_time() {
    let good = Relay::start(Some(Duration::ZERO)).await;
    let slow = Relay::start(Some(2 * SECOND)).await;
    let client = client([&good, &slow]).await;
    for _ in 0..2 {
        assert!(publish(&client).await >= 2 * SECOND);
        // only the slow one has it
        assert!(profile(&client, &slow).await >= 2 * SECOND);
    }
}
