//! Relays that answer, stay silent or are slow, inside the test process.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use nostr::prelude::{Event, Filter};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Good,
    /// Connects and never answers.
    Mute,
    /// Answers each message after this long.
    Lag(Duration),
    /// Completes the connection after this long.
    Late(Duration),
    /// On a question, says something else after a fifth of a second and answers after this long.
    Stirs(Duration),
    /// Answers a question with its first event over and over, and never ends.
    Repeats,
    /// Closes the connection when asked something.
    Drops,
    /// Closes every question, saying this.
    Closes(&'static str),
    /// Wants a login before it answers a question.
    Login(Login),
    /// Sends what it has with this long between one event and the next.
    Trickle(Duration),
    /// Refuses what is published.
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Login {
    Accepts,
    /// Asks for one again at every question.
    Refuses,
    /// Asks at the first question only.
    RefusesOnce,
    /// Never closes the question it asked a login for.
    RefusesUnclosed,
    /// Asks for one, refuses it, and answers the question all the same, a moment later.
    RefusesButServes,
}

pub struct Relay {
    pub url: String,
    kind: Arc<Mutex<Kind>>,
    stored: Arc<Mutex<Vec<Event>>>,
    /// Said to every client that is connected.
    notice: broadcast::Sender<()>,
}

impl Relay {
    pub async fn start(kind: Kind) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let stored: Arc<Mutex<Vec<Event>>> = Arc::default();
        let events = stored.clone();
        let kind = Arc::new(Mutex::new(kind));
        let now = kind.clone();
        let (notice, _) = broadcast::channel(8);
        let notices = notice.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                tokio::spawn(serve(tcp, now.clone(), events.clone(), notices.subscribe()));
            }
        });
        Self {
            url,
            kind,
            stored,
            notice,
        }
    }

    /// An address nothing listens on.
    pub async fn refusing() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("ws://{}", listener.local_addr().unwrap())
    }

    /// From the next message on.
    pub fn now(&self, kind: Kind) {
        *self.kind.lock().unwrap() = kind;
    }

    /// Says something that no question asked for.
    pub fn notice(&self) {
        let _ = self.notice.send(());
    }

    pub fn events(&self) -> Vec<Event> {
        self.stored.lock().unwrap().clone()
    }

    pub fn add(&self, event: Event) {
        self.stored.lock().unwrap().push(event);
    }
}

async fn serve(
    tcp: TcpStream,
    now: Arc<Mutex<Kind>>,
    stored: Arc<Mutex<Vec<Event>>>,
    mut notices: broadcast::Receiver<()>,
) {
    let first = *now.lock().unwrap();
    if let Kind::Late(wait) = first {
        tokio::time::sleep(wait).await;
    }
    let Ok(ws) = tokio_tungstenite::accept_async(tcp).await else {
        return;
    };
    let (mut write, mut read) = ws.split();
    let (answer, mut answers) = mpsc::unbounded_channel::<Value>();
    let unasked = answer.clone();
    tokio::spawn(async move {
        while notices.recv().await.is_ok() {
            if unasked.send(json!(["NOTICE", "still here"])).is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(value) = answers.recv().await {
            if value.is_null() {
                let _ = write.close().await;
                break;
            }
            if write.send(Message::text(value.to_string())).await.is_err() {
                break;
            }
        }
    });
    let (mut challenged, mut logged_in) = (false, false);
    while let Some(Ok(message)) = read.next().await {
        let Ok(text) = message.to_text() else {
            continue;
        };
        let Ok(Value::Array(parts)) = serde_json::from_str(text) else {
            continue;
        };
        let kind = *now.lock().unwrap();
        if kind == Kind::Mute {
            continue;
        }
        let mut late = false;
        if let Kind::Login(login) = kind {
            if parts[0] == "AUTH" {
                logged_in = login == Login::Accepts;
                let why = if logged_in { "" } else { "restricted: not you" };
                let _ = answer.send(json!(["OK", parts[1]["id"], logged_in, why]));
                continue;
            }
            if parts[0] == "REQ" && !logged_in {
                if !(challenged && login == Login::RefusesOnce) {
                    let _ = answer.send(json!(["AUTH", "who is it"]));
                    challenged = true;
                }
                // after the refusal has got there
                late = login == Login::RefusesButServes;
                if !late {
                    if login != Login::RefusesUnclosed {
                        let _ = answer.send(json!(["CLOSED", parts[1], "auth-required: log in"]));
                    }
                    continue;
                }
            }
        }
        let (answer, stored) = (answer.clone(), stored.clone());
        tokio::spawn(async move {
            if let Kind::Lag(wait) = kind {
                tokio::time::sleep(wait).await;
            }
            if late {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            match parts[0].as_str() {
                Some("REQ") if kind == Kind::Drops => {
                    let _ = answer.send(Value::Null);
                }
                Some("REQ") if matches!(kind, Kind::Closes(_)) => {
                    let Kind::Closes(why) = kind else {
                        return;
                    };
                    let _ = answer.send(json!(["CLOSED", parts[1], why]));
                }
                Some("REQ") => {
                    let filters: Vec<Filter> = parts[2..]
                        .iter()
                        .filter_map(|f| serde_json::from_value(f.clone()).ok())
                        .collect();
                    let found: Vec<Value> = stored
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|e| filters.iter().any(|f| f.match_event(e, Default::default())))
                        .map(|e| serde_json::from_str(&e.as_json()).unwrap())
                        .collect();
                    if let Kind::Stirs(wait) = kind {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        let _ = answer.send(json!(["NOTICE", "working"]));
                        tokio::time::sleep(wait - Duration::from_millis(200)).await;
                    }
                    if kind == Kind::Repeats {
                        // a few at a time, so that the channel doesn't fill the memory
                        while let Some(e) = found.first() {
                            for _ in 0..8 {
                                let _ = answer.send(json!(["EVENT", parts[1], e]));
                            }
                            tokio::time::sleep(Duration::from_millis(1)).await;
                            if answer.is_closed() {
                                break;
                            }
                        }
                        return;
                    }
                    for (n, e) in found.into_iter().enumerate() {
                        if let Kind::Trickle(wait) = kind
                            && n > 0
                        {
                            tokio::time::sleep(wait).await;
                        }
                        let _ = answer.send(json!(["EVENT", parts[1], e]));
                    }
                    let _ = answer.send(json!(["EOSE", parts[1]]));
                }
                Some("EVENT") => {
                    let Ok(event) = Event::from_json(parts[1].to_string()) else {
                        return;
                    };
                    let id = event.id.to_hex();
                    let ok = kind != Kind::Deny;
                    if ok {
                        stored.lock().unwrap().push(event);
                    }
                    let why = if ok { "" } else { "blocked: no" };
                    let _ = answer.send(json!(["OK", id, ok, why]));
                }
                _ => {}
            }
        });
    }
}
