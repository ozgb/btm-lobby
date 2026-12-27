//! What is still being sent when the lobby turns to other relays, or closes.

#[allow(dead_code)]
#[path = "../../lobby-core/tests/standin/mod.rs"]
mod standin;

use std::time::Duration;

use btm_lobby::lobby::Effect;
use btm_lobby::services::{BtmFiles, Services};
use lobby_core::Identity;
use lobby_core::protocol::{Body, Message, new_game_id};
use lobby_core::room::Outgoing;
use lobby_net::Mode;
use nostr::prelude::Keys;
use standin::{Kind, Relay};

#[tokio::test(flavor = "multi_thread")]
async fn closing_waits_for_the_sends_of_a_client_that_was_replaced() {
    let good = Relay::start(Kind::Good).await;
    let late = Relay::start(Kind::Late(Duration::from_secs(3))).await;
    let dir = tempfile::tempdir().unwrap();
    let services = Services::new(
        Identity::load_or_create(dir.path()).unwrap(),
        dir.path().to_path_buf(),
        dir.path(),
        BtmFiles {
            config: None,
            store: None,
        },
        Mode::Loopback,
    );
    services
        .run(Effect::Connect(vec![good.url.clone(), late.url.clone()]))
        .await;
    let out = Outgoing {
        to: vec![Keys::generate().public_key()],
        message: Message::new(
            new_game_id(),
            Body::Chat {
                text: "bye".into(),
                from: None,
            },
        ),
    };
    assert!(services.run(Effect::Send(vec![out])).await.is_none());
    services.run(Effect::Connect(vec![good.url.clone()])).await;
    services.close().await;
    assert_eq!(late.events().len(), 1);
}
