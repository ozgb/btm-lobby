//! What is still being sent when the lobby turns to other relays, or closes.

#[allow(dead_code)]
#[path = "../../lobby-core/tests/standin/mod.rs"]
mod standin;

use std::path::Path;
use std::time::{Duration, Instant};

use btm_lobby::lobby::Effect;
use btm_lobby::services::{BtmFiles, Services};
use lobby_core::Identity;
use lobby_core::protocol::{Body, Message, new_game_id};
use lobby_core::room::Outgoing;
use lobby_net::Mode;
use nostr::prelude::Keys;
use standin::{Kind, Relay};

fn services(dir: &Path) -> Services {
    Services::new(
        Identity::load_or_create(dir).unwrap(),
        dir.to_path_buf(),
        dir,
        BtmFiles {
            config: None,
            store: None,
        },
        Mode::Loopback,
    )
}

fn farewell() -> Effect {
    let message = Message::new(
        new_game_id(),
        Body::Chat {
            text: "bye".into(),
            from: None,
        },
    );
    Effect::Send(vec![Outgoing {
        to: vec![Keys::generate().public_key()],
        message,
    }])
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_waits_for_the_sends_of_a_client_that_was_replaced() {
    let good = Relay::start(Kind::Good).await;
    let late = Relay::start(Kind::Late(Duration::from_secs(3))).await;
    let dir = tempfile::tempdir().unwrap();
    let services = services(dir.path());
    services
        .run(Effect::Connect(vec![good.url.clone(), late.url.clone()]))
        .await;
    assert!(services.run(farewell()).await.is_none());
    services.run(Effect::Connect(vec![good.url.clone()])).await;
    services.close().await;
    assert_eq!(late.events().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_waits_only_once_for_a_relay_that_says_nothing() {
    let good = Relay::start(Kind::Good).await;
    let mute = Relay::start(Kind::Mute).await;
    let dir = tempfile::tempdir().unwrap();
    let services = services(dir.path());
    services
        .run(Effect::Connect(vec![good.url.clone(), mute.url.clone()]))
        .await;
    assert!(services.run(farewell()).await.is_none());
    let started = Instant::now();
    services.close().await;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(8), "{took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn follows_read_from_relays_that_were_replaced_are_not_reported() {
    let good = Relay::start(Kind::Good).await;
    let mute = Relay::start(Kind::Mute).await;
    let dir = tempfile::tempdir().unwrap();
    let services = services(dir.path());
    for read in [Effect::FetchFollows, Effect::FetchFollowers] {
        services
            .run(Effect::Connect(vec![good.url.clone(), mute.url.clone()]))
            .await;
        let reading = tokio::spawn(services.run(read));
        tokio::time::sleep(Duration::from_millis(500)).await;
        let started = Instant::now();
        services.run(Effect::Connect(vec![good.url.clone()])).await;
        assert!(reading.await.unwrap().is_none());
        let took = started.elapsed();
        assert!(took < Duration::from_secs(3), "{took:?}");
    }
}
