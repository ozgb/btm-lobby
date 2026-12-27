//! Against a real relay: set BTM_LOBBY_TEST_RELAY=ws://127.0.0.1:7777 (dev/relay.sh start).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures::{Stream, StreamExt};
use lobby_core::client::{COMMENTS_MAX, PEOPLE_MAX, Updates};
use lobby_core::comments::ModComment;
use lobby_core::dm::Dm;
use lobby_core::marks::{MarkChange, ModKey, ModMark, Subject, Vote, What};
use lobby_core::mods::{ModDraft, PartSources, README_MAX, RoomMod};
use lobby_core::packs::{PackBody, PackContent, PackKey};
use lobby_core::protocol::{
    Body, Incoming, ListingBoard, ListingState, Message, RefuseReason, new_game_id,
};
use lobby_core::room::{Admit, GuestEvent, GuestStatus, GuestView, Room, RoomSetup};
use lobby_core::{Identity, LobbyClient, PublicKey, Settings, settings};
use nostr::prelude::{Event, EventBuilder, Filter, FinalizeEvent, Kind, Tag, Timestamp};

const WAIT: Duration = Duration::from_secs(10);
static ENV: Mutex<()> = Mutex::new(());

fn relay() -> Option<String> {
    let relay = std::env::var("BTM_LOBBY_TEST_RELAY")
        .ok()
        .filter(|r| !r.is_empty());
    if relay.is_none() {
        eprintln!("skipped: set BTM_LOBBY_TEST_RELAY=ws://127.0.0.1:7777 to run relay tests");
    }
    relay
}

/// A player with its own config directory, found through BTM_LOBBY_CONFIG_DIR.
struct Player {
    _dir: tempfile::TempDir,
    identity: Identity,
    client: LobbyClient,
}

async fn player(relay: &str) -> Player {
    let dir = tempfile::tempdir().unwrap();
    let (identity, relays) = {
        let _env = ENV.lock().unwrap();
        // SAFETY: every env change in this test binary happens under ENV.
        unsafe {
            std::env::set_var(settings::CONFIG_DIR_ENV, dir.path());
            std::env::set_var(settings::RELAYS_ENV, relay);
        }
        let config = settings::config_dir().unwrap();
        assert_eq!(config, dir.path());
        let identity = Identity::load_or_create(&config).unwrap();
        let relays = Settings::load(&config).unwrap().effective_relays().unwrap();
        (identity, relays)
    };
    assert_eq!(relays, vec![relay.to_string()]);
    assert!(dir.path().join("identity.nsec").exists());
    let client = LobbyClient::connect(&identity, &relays).await.unwrap();
    Player {
        _dir: dir,
        identity,
        client,
    }
}

async fn next_where<T, S, F>(stream: &mut S, mut pred: F) -> T
where
    S: Stream<Item = T> + Unpin,
    F: FnMut(&T) -> bool,
{
    tokio::time::timeout(WAIT, async {
        loop {
            let item = stream.next().await.expect("stream ended");
            if pred(&item) {
                return item;
            }
        }
    })
    .await
    .expect("timed out waiting on the relay")
}

#[tokio::test]
async fn listing_published_by_one_is_seen_by_the_other() {
    let Some(relay) = relay() else { return };
    let host = player(&relay).await;
    let guest = player(&relay).await;
    let game = new_game_id();
    let room = Room::new(
        host.identity.public_key(),
        "host",
        RoomSetup {
            game: game.clone(),
            title: "integration".into(),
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

    let mut listings = guest.client.listings();
    let hosted = host
        .client
        .host_listing(&game, room.listing())
        .await
        .unwrap();
    let seen = next_where(&mut listings, |l| l.game == game).await;
    assert_eq!(seen.host, host.identity.public_key());
    assert_eq!(seen.content, room.listing());
    assert_eq!(seen.open_seats(), 3);

    let mut changed = room.listing();
    changed.title = "renamed".into();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    hosted.update(changed).await.unwrap();
    let seen = next_where(&mut listings, |l| {
        l.game == game && l.content.title == "renamed"
    })
    .await;
    let mut board = ListingBoard::new();
    board.apply(seen);

    // A second, later stream still gets the stored listing.
    let mut again = guest.client.listings();
    let stored = next_where(&mut again, |l| l.game == game).await;
    assert_eq!(stored.content.title, "renamed");

    tokio::time::sleep(Duration::from_millis(1100)).await;
    hosted.close().await.unwrap();
    let closed = next_where(&mut listings, |l| {
        l.game == game && l.content.state == ListingState::Closed
    })
    .await;
    board.apply(closed);
    assert!(board.games(0, |_| 0).is_empty());
}

#[tokio::test]
async fn join_accept_and_chat_as_gift_wraps_unreadable_by_a_third_key() {
    let Some(relay) = relay() else { return };
    let host = player(&relay).await;
    let guest = player(&relay).await;
    let eve = player(&relay).await;
    let hk = host.identity.public_key();
    let gk = guest.identity.public_key();
    let game = new_game_id();
    let mut room = Room::new(
        hk,
        "host",
        RoomSetup {
            game: game.clone(),
            title: "t".into(),
            map: "Lava Run".into(),
            commander_death: false,
            mods: Vec::new(),
            btm: "b".into(),
            seats: 2,
            invite: "INVITE-CODE".into(),
            admit: Admit::Everyone,
        },
    )
    .unwrap();
    let mut view = GuestView::new(game.clone(), hk, gk);

    let mut host_in: Updates<Incoming> = host.client.messages();
    let mut guest_in = guest.client.messages();
    let mut eve_in = eve.client.messages();

    guest.client.send(&view.join("guest", "b")).await.unwrap();
    let join = next_where(&mut host_in, |m| m.message.game == game).await;
    assert_eq!(join.sender, gk);
    assert!(matches!(join.message.body, Body::Join { .. }));
    let replies = room.handle(join.sender, &join.message, 0);
    host.client.send_all(replies).await.unwrap();

    let mut events = Vec::new();
    while view.status() == GuestStatus::Joining || view.seats().is_empty() {
        let m = next_where(&mut guest_in, |m| m.message.game == game).await;
        assert_eq!(m.sender, hk);
        events.extend(view.handle(m.sender, &m.message));
    }
    assert!(events.contains(&GuestEvent::Accepted { slot: 1 }));
    assert_eq!(view.invite(), Some("INVITE-CODE"));
    guest
        .client
        .send(&view.set_addr("203.0.113.7:4000", None).unwrap())
        .await
        .unwrap();
    let addr = next_where(&mut host_in, |m| {
        matches!(&m.message.body, Body::Addr { .. })
    })
    .await;
    room.handle(addr.sender, &addr.message, 0);
    assert_eq!(
        room.guest(&gk).unwrap().addr.as_deref(),
        Some("203.0.113.7:4000")
    );

    guest
        .client
        .send(&view.say("hello host").unwrap())
        .await
        .unwrap();
    let line = next_where(&mut host_in, |m| {
        matches!(&m.message.body, Body::Chat { .. })
    })
    .await;
    assert_eq!(line.sender, gk);
    room.handle(line.sender, &line.message, 0);
    assert_eq!(room.chat().last().unwrap().text, "hello host");

    host.client.send_all(room.say("hello guest")).await.unwrap();
    let line = next_where(&mut guest_in, |m| {
        matches!(&m.message.body, Body::Chat { .. })
    })
    .await;
    let event = view.handle(line.sender, &line.message);
    assert!(
        matches!(event, Some(GuestEvent::Chat(ref l)) if l.text == "hello guest" && l.from == hk)
    );

    // A late joiner is refused, end to end.
    let late = Message::new(
        game.clone(),
        Body::Join {
            name: "eve".into(),
            btm: "b".into(),
            can_ready: false,
        },
    );
    eve.client.send_to(&[hk], &late).await.unwrap();
    let ask = next_where(&mut host_in, |m| m.sender == eve.identity.public_key()).await;
    host.client
        .send_all(room.handle(ask.sender, &ask.message, 0))
        .await
        .unwrap();
    let answer = next_where(&mut eve_in, |m| m.message.game == game).await;
    assert_eq!(
        answer.message.body,
        Body::Refuse {
            reason: RefuseReason::Full
        }
    );

    // Eve sees only what was sent to her, and can't open the wraps sent to the others.
    let quiet = tokio::time::timeout(Duration::from_secs(2), eve_in.next()).await;
    assert!(quiet.is_err(), "eve got {quiet:?}");
    let mut wraps = fetch_wraps(&relay, host.identity.keys()).await;
    wraps.extend(fetch_wraps(&relay, guest.identity.keys()).await);
    assert!(wraps.len() >= 4, "only {} wraps", wraps.len());
    for wrap in &wraps {
        assert!(Incoming::unwrap(eve.identity.keys(), wrap).is_err());
        assert!(!wrap.content.contains("hello"));
    }
}

/// The wraps a recipient can fetch, authenticated as that recipient.
async fn fetch_wraps(
    relay: &str,
    recipient: &nostr_sdk::prelude::Keys,
) -> Vec<nostr_sdk::prelude::Event> {
    use nostr_sdk::prelude::*;
    let client = Client::builder()
        .authenticator(SignerAuthenticator::new(recipient.clone()))
        .build();
    client.add_relay(relay).await.unwrap();
    client.connect().and_wait(Duration::from_secs(5)).await;
    let filter = Filter::new()
        .kind(Kind::GiftWrap)
        .pubkey(recipient.public_key());
    // The first REQ may only trigger NIP-42 AUTH and be closed.
    let _ = client
        .fetch_events(filter.clone())
        .timeout(Duration::from_secs(2))
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let events = client
        .fetch_events(filter)
        .timeout(Duration::from_secs(5))
        .await
        .unwrap();
    client.shutdown().await;
    events.into_iter().collect()
}

#[tokio::test]
async fn dms_arrive_and_both_sides_are_kept() {
    let Some(relay) = relay() else { return };
    let ann = player(&relay).await;
    let bob = player(&relay).await;
    let (ak, bk) = (ann.identity.public_key(), bob.identity.public_key());
    let mut ann_in = ann.client.dms();
    let mut bob_in = bob.client.dms();

    let now = Timestamp::now().as_secs();
    let ask = Dm::new(ak, bk, "a game tonight?", now - 1).unwrap();
    // a stream subscribes when it is first polled
    let (sent, got, own) = tokio::join!(
        ann.client.send_dm(&ask),
        next_where(&mut bob_in, |_| true),
        next_where(&mut ann_in, |_| true),
    );
    assert!(sent.unwrap(), "the copy was kept");
    assert_eq!((&got, &own), (&ask, &ask));
    let answer = Dm::new(bk, ak, "yes", now).unwrap();
    bob.client.send_dm(&answer).await.unwrap();
    assert_eq!(next_where(&mut ann_in, |_| true).await, answer);
    // sent twice, as after a failure
    ann.client.send_dm(&ask).await.unwrap();
    assert_eq!(next_where(&mut bob_in, |m| m.from == ak).await.id, ask.id);

    let ahead = Dm::new(ak, bk, "from tomorrow", now + 86_400).unwrap();
    ann.client.send_dm(&ahead).await.unwrap();
    let got = next_where(&mut bob_in, |m| m.id == ahead.id).await;
    assert!(got.at <= Timestamp::now().as_secs());

    // A fresh start on the same key, which the relay hasn't asked to log in yet.
    for p in [&ann, &bob] {
        let again = LobbyClient::connect(&p.identity, std::slice::from_ref(&relay))
            .await
            .unwrap();
        let (mut kept, complete) = again.dm_history().await.unwrap();
        assert!(complete);
        kept.sort_by_key(|m| m.at);
        kept.dedup();
        let ids: Vec<_> = kept.iter().map(|m| m.id).collect();
        assert_eq!(ids, [ask.id, answer.id, ahead.id]);
    }
}

#[tokio::test]
async fn profiles_and_follows() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    let b = player(&relay).await;
    let bk = b.identity.public_key();

    b.client
        .set_profile("bobby", Some("https://example.com/b.png"))
        .await
        .unwrap();
    let profiles = a.client.profiles(&[bk]).await.unwrap();
    let p = &profiles[&bk];
    assert_eq!(p.name.as_deref(), Some("bobby"));
    assert_eq!(p.picture.as_deref(), Some("https://example.com/b.png"));

    assert!(a.client.follows().await.unwrap().is_empty());
    let npub = b.identity.npub();
    a.client
        .follow(lobby_core::identity::parse_public_key(&npub).unwrap())
        .await
        .unwrap();
    assert_eq!(a.client.follows().await.unwrap(), vec![bk]);
    a.client.follow(bk).await.unwrap();
    assert_eq!(a.client.follows().await.unwrap(), vec![bk]);

    // A fresh client on the same key reads the list back from the relay.
    let again = LobbyClient::connect(&a.identity, std::slice::from_ref(&relay))
        .await
        .unwrap();
    assert_eq!(again.follows().await.unwrap(), vec![bk]);

    tokio::time::sleep(Duration::from_millis(1100)).await;
    a.client.unfollow(bk).await.unwrap();
    assert!(a.client.follows().await.unwrap().is_empty());
    let relays = a.client.relays().await;
    assert_eq!(relays.len(), 1);
    assert!(relays[0].connected);
}

#[tokio::test]
async fn a_name_leaves_the_rest_of_a_profile_as_it_was() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    let content = r#"{"name":"old","display_name":"Old Name","about":"hello","picture":"https://example.com/a.png","nip05":"a@example.com","own":[1]}"#;
    let old = EventBuilder::new(Kind::Metadata, content)
        .tag(Tag::parse(["i", "github:a", "proof"]).unwrap())
        .finalize(a.identity.keys())
        .unwrap();
    let raw = nostr_sdk::client::Client::default();
    raw.add_relay(&relay).await.unwrap();
    raw.connect().await;
    raw.send_event(&old).await.unwrap();
    let newest = async || {
        let f = Filter::new()
            .kind(Kind::Metadata)
            .author(a.identity.public_key());
        let events = raw.fetch_events(f).timeout(WAIT).await.unwrap();
        events.into_iter().max_by_key(|e| e.created_at).unwrap()
    };

    a.client.set_profile("new", None).await.unwrap();
    let new = newest().await;
    let was: serde_json::Value = serde_json::from_str(content).unwrap();
    let mut now: serde_json::Value = serde_json::from_str(&new.content).unwrap();
    assert_eq!(now["name"], "new");
    now["name"] = "old".into();
    assert_eq!(now, was);
    assert_eq!(new.tags, old.tags);

    a.client.set_profile("new", None).await.unwrap();
    assert_eq!(newest().await.id, new.id, "nothing changed");
    let me = a.identity.public_key();
    let shown = a.client.profiles(&[me]).await.unwrap()[&me].name.clone();
    assert_eq!(shown.as_deref(), Some("new"), "not the display name");
}

#[tokio::test]
async fn a_relay_that_says_nothing_holds_connecting_up_only_briefly() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    // takes connections and never answers them
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}", silent.local_addr().unwrap());
    let started = Instant::now();
    let client = LobbyClient::connect(&a.identity, &[relay, url])
        .await
        .unwrap();
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(1) && took < Duration::from_secs(4),
        "{took:?}"
    );
    assert_eq!(
        client.relays().await.iter().filter(|r| r.connected).count(),
        1
    );
    // a list that may replace another waits for the slow one as long as connecting used to
    client.follows().await.unwrap();
    let waited = started.elapsed();
    assert!(waited >= Duration::from_secs(5), "{waited:?}");
}

#[tokio::test]
async fn a_profile_isnt_replaced_while_a_relay_is_missing() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    let relays = [relay.clone(), "ws://127.0.0.1:1".to_string()];
    let partly = LobbyClient::connect(&a.identity, &relays).await.unwrap();
    let unknown = partly.set_profile("me", None).await;
    assert!(matches!(unknown, Err(lobby_core::Error::ProfileUnknown)));
    a.client.set_profile("me", None).await.unwrap();
    partly.set_profile("again", None).await.unwrap();
}

#[tokio::test]
async fn the_last_name_asked_for_is_the_one_kept() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    let me = a.identity.public_key();
    let names = ["one", "two", "three"];
    let all = futures::future::join_all(names.map(|n| a.client.set_profile(n, None))).await;
    assert!(all.iter().all(Result::is_ok), "{all:?}");
    let name = async || a.client.profiles(&[me]).await.unwrap()[&me].name.clone();
    assert_eq!(name().await.as_deref(), Some("three"));
    a.client.set_profile("four", None).await.unwrap();
    assert_eq!(name().await.as_deref(), Some("four"), "in the same second");
}

#[tokio::test]
async fn followers_see_follows_and_unfollows() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    let b = player(&relay).await;
    let ak = a.identity.public_key();
    let bk = b.identity.public_key();

    assert!(a.client.followers().await.unwrap().keys.is_empty());
    b.client.follow(ak).await.unwrap();
    assert_eq!(a.client.followers().await.unwrap().keys, vec![bk]);
    assert!(b.client.followers().await.unwrap().keys.is_empty());

    tokio::time::sleep(Duration::from_millis(1100)).await;
    b.client.unfollow(ak).await.unwrap();
    assert!(a.client.followers().await.unwrap().keys.is_empty());
}

#[tokio::test]
async fn another_players_follows_and_followers_are_read() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    let b = player(&relay).await;
    let c = player(&relay).await;
    let [ak, bk, ck] = [&a, &b, &c].map(|p| p.identity.public_key());

    let none = a.client.follows_of(bk).await.unwrap();
    assert!(none.people.keys.is_empty() && !none.names_me);
    b.client.follow(ck).await.unwrap();
    c.client.follow(bk).await.unwrap();
    let list = a.client.follows_of(bk).await.unwrap();
    assert_eq!(list.people.keys, [ck]);
    assert!(!list.people.more && !list.names_me);
    let followers = a.client.followers_of(bk).await.unwrap();
    assert_eq!((followers.keys, followers.more), (vec![ck], false));

    tokio::time::sleep(Duration::from_millis(1100)).await;
    b.client.follow(ak).await.unwrap();
    c.client.unfollow(bk).await.unwrap();
    assert!(a.client.follows_of(bk).await.unwrap().names_me);
    assert!(a.client.followers_of(bk).await.unwrap().keys.is_empty());
}

#[tokio::test]
async fn a_long_list_of_followers_is_cut() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    let star = Identity::generate().public_key();
    let raw = nostr_sdk::client::Client::default();
    raw.add_relay(relay.as_str()).await.unwrap();
    raw.connect().and_wait(WAIT).await;
    for _ in 0..PEOPLE_MAX + 5 {
        let list = EventBuilder::new(Kind::ContactList, "")
            .tag(Tag::public_key(star))
            .finalize(Identity::generate().keys())
            .unwrap();
        raw.send_event(&list).await.unwrap();
    }
    let followers = a.client.followers_of(star).await.unwrap();
    assert_eq!(followers.keys.len(), PEOPLE_MAX);
    assert!(followers.more);
}

#[tokio::test]
async fn a_profile_is_not_empty_when_no_relay_answers() {
    let offline = vec!["ws://127.0.0.1:1".to_string()];
    let client = LobbyClient::connect(&Identity::generate(), &offline)
        .await
        .unwrap();
    let someone = Identity::generate().public_key();
    assert!(client.follows_of(someone).await.is_err());
    assert!(client.followers_of(someone).await.is_err());
}

async fn newest_contact_list(client: &nostr_sdk::client::Client, author: PublicKey) -> Event {
    client
        .fetch_events(Filter::new().kind(Kind::ContactList).author(author))
        .timeout(WAIT)
        .await
        .unwrap()
        .into_iter()
        .max_by_key(|e| e.created_at)
        .expect("a contact list")
}

#[tokio::test]
async fn a_follow_keeps_what_other_clients_put_in_the_list() {
    let Some(relay) = relay() else { return };
    let a = player(&relay).await;
    let ak = a.identity.public_key();
    let x = Identity::generate().public_key();
    let y = Identity::generate().public_key();

    let other = nostr_sdk::client::Client::default();
    other.add_relay(relay.as_str()).await.unwrap();
    other.connect().and_wait(WAIT).await;
    let content = r#"{"wss://relay.example":{"read":true,"write":true}}"#;
    let petname = Tag::parse(["p", &x.to_hex(), "wss://relay.example", "xavier"]).unwrap();
    let topic = Tag::parse(["t", "nostr"]).unwrap();
    let list = EventBuilder::new(Kind::ContactList, content)
        .tags([petname.clone(), topic.clone()])
        .finalize(a.identity.keys())
        .unwrap();
    other.send_event(&list).await.unwrap();

    a.client.follow(y).await.unwrap();
    let newest = newest_contact_list(&other, ak).await;
    assert_eq!(newest.content, content);
    assert_eq!(
        newest.tags.iter().cloned().collect::<Vec<_>>(),
        [petname.clone(), topic.clone(), Tag::public_key(y)]
    );

    a.client.unfollow(y).await.unwrap();
    let newest = newest_contact_list(&other, ak).await;
    assert_eq!(
        newest.tags.iter().cloned().collect::<Vec<_>>(),
        [petname, topic.clone()]
    );
    a.client.unfollow(x).await.unwrap();
    let newest = newest_contact_list(&other, ak).await;
    assert_eq!(newest.tags.iter().cloned().collect::<Vec<_>>(), [topic]);
    assert_eq!(newest.content, content);
}

#[tokio::test]
async fn follows_are_refused_when_no_relay_answers() {
    // nothing listens on port 1
    let offline = vec!["ws://127.0.0.1:1".to_string()];
    let client = LobbyClient::connect(&Identity::generate(), &offline)
        .await
        .unwrap();
    let someone = Identity::generate().public_key();
    let unavailable =
        |r: lobby_core::Result<_>| matches!(r, Err(lobby_core::Error::ContactsUnavailable));
    assert!(unavailable(client.follow(someone).await));
    assert!(unavailable(client.unfollow(someone).await));
    assert!(unavailable(client.follows().await.map(drop)));
}

#[allow(dead_code)]
fn futures_and_streams_are_send_and_static(client: LobbyClient, identity: Identity) {
    fn check<T: Send + 'static>(_: T) {}
    fn check_stream<T: Stream + Send + Unpin + 'static>(_: T) {}
    let c = client.clone();
    check(async move { LobbyClient::connect(&identity, &[]).await });
    check(async move { c.follows().await });
    let c = client.clone();
    check(async move { c.followers().await });
    let c = client.clone();
    check(async move { c.profiles(&[]).await });
    let c = client.clone();
    check(async move {
        let hosted = c
            .host_listing(
                "g",
                Room::new(
                    c.public_key(),
                    "h",
                    RoomSetup {
                        game: "g".into(),
                        title: String::new(),
                        map: String::new(),
                        commander_death: false,
                        mods: Vec::new(),
                        btm: String::new(),
                        seats: 2,
                        invite: String::new(),
                        admit: Admit::Everyone,
                    },
                )
                .unwrap()
                .listing(),
            )
            .await?;
        hosted.close().await
    });
    let c = client.clone();
    check(async move { c.send_all(Vec::new()).await });
    check_stream(client.listings());
    check_stream(client.messages());
}

#[tokio::test]
async fn a_published_mod_is_listed_and_found_by_digest() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let other = player(&relay).await;
    let me = author.identity.public_key();
    let draft = |n: u8, version: &str| ModDraft {
        mod_id: "keys".into(),
        // the relay keeps what earlier runs published
        digest: format!("{n:02x}{}", &me.to_hex()[2..]).parse().unwrap(),
        size: 10,
        name: "Keys".into(),
        version: version.into(),
        url: format!("https://mods.example/{version}/mod.json")
            .parse()
            .unwrap(),
        sources: PartSources::default(),
        description: "Keys for all".into(),
        readme: None,
        topics: Vec::new(),
    };
    let (one, two) = (draft(1, "1"), draft(2, "2"));
    author.client.publish_mod(&one).await.unwrap();
    author.client.publish_mod(&two).await.unwrap();

    let (listings, versions) = other.client.mod_catalog(Some(&[me])).await.unwrap();
    assert_eq!(listings.len(), 1);
    assert_eq!(listings[0].digest, two.digest, "the later one replaces");
    assert_eq!(versions.len(), 2);
    let (all, _) = other.client.mod_catalog(None).await.unwrap();
    assert!(all.iter().any(|l| l.author == me));

    let (found, complete) = other
        .client
        .mod_versions(&[one.digest], &[me])
        .await
        .unwrap();
    assert!(complete);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].author, me);
    assert_eq!(found[0].urls, [one.url]);
}

#[tokio::test]
async fn a_pack_is_published_updated_and_withdrawn() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let other = player(&relay).await;
    let me = author.identity.public_key();
    let digest = me.to_hex().parse().unwrap();
    let mut content = PackContent {
        name: "Friday".into(),
        description: String::new(),
        topics: Vec::new(),
        mods: vec![RoomMod::new(digest)],
        versions: Vec::new(),
        forked_from: None,
    };
    let packs = async || other.client.packs(Some(&[me])).await.unwrap();
    let first = author.client.publish_pack("friday", &content, None);
    let first = first.await.unwrap();
    assert_eq!(packs().await[0].content(), Some(&content));
    let again = author.client.publish_pack("friday", &content, None);
    assert!(again.await.is_err(), "it would replace another pack");
    content.name = "Saturday".into();
    let update = author.client.publish_pack("friday", &content, Some(first));
    assert!(update.await.unwrap() > first);
    assert_eq!(packs().await[0].content(), Some(&content));
    let behind = author.client.publish_pack("friday", &content, Some(first));
    assert!(behind.await.is_err(), "another computer published since");
    author.client.withdraw_pack("friday", None).await.unwrap();
    let left = packs().await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].body, PackBody::Withdrawn);
}

#[tokio::test]
async fn the_forks_of_a_pack_are_found_until_they_are_withdrawn() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let forker = player(&relay).await;
    let of = PackKey {
        author: author.identity.public_key(),
        id: "friday".into(),
    };
    let mut content = PackContent {
        name: "Friday".into(),
        description: String::new(),
        topics: Vec::new(),
        mods: vec![RoomMod::new(of.author.to_hex().parse().unwrap())],
        versions: Vec::new(),
        forked_from: None,
    };
    let first = author.client.publish_pack("friday", &content, None);
    first.await.unwrap();
    content.forked_from = Some(of.clone());
    let fork = forker.client.publish_pack("mine", &content, None);
    fork.await.unwrap();
    let by = [forker.identity.public_key()];
    for authors in [None, Some(&by[..])] {
        let forks = author.client.forks(&of, authors).await.unwrap();
        assert_eq!(forks.len(), 1);
        assert_eq!(forks[0].content(), Some(&content));
    }
    let others = author.client.forks(&of, Some(&[of.author])).await;
    assert!(others.unwrap().is_empty());
    forker.client.withdraw_pack("mine", None).await.unwrap();
    let left = author.client.forks(&of, None).await.unwrap();
    assert!(left.iter().all(|p| p.content().is_none()));
}

#[tokio::test]
async fn a_long_readme_goes_through_and_can_be_corrected() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let other = player(&relay).await;
    let me = author.identity.public_key();
    // about 60 KB as JSON
    let first = "\"\n".repeat(14_000) + &"x".repeat(README_MAX - 28_000);
    let draft = |readme: Option<&str>| ModDraft {
        mod_id: "keys".into(),
        digest: me.to_hex().parse().unwrap(),
        size: 10,
        name: "Keys".into(),
        version: "1".into(),
        url: "https://mods.example/mod.json".parse().unwrap(),
        sources: PartSources::default(),
        description: "\u{1F980}".repeat(500),
        readme: readme.map(Into::into),
        topics: Vec::new(),
    };
    for readme in [Some(first.as_str()), Some("# Corrected"), None] {
        author.client.publish_mod(&draft(readme)).await.unwrap();
        let (listings, _) = other.client.mod_catalog(Some(&[me])).await.unwrap();
        assert_eq!(listings.len(), 1);
        assert_eq!(listings[0].readme.as_deref(), readme);
        assert_eq!(listings[0].digest, draft(None).digest);
    }
    let too_long = "x".repeat(README_MAX + 1);
    let e = author.client.publish_mod(&draft(Some(&too_long))).await;
    assert!(e.unwrap_err().to_string().contains("Shorten it"));
}

#[tokio::test]
async fn a_flood_of_readmes_is_cut_off() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let other = player(&relay).await;
    let me = author.identity.public_key();
    let raw = nostr_sdk::client::Client::default();
    raw.add_relay(&relay).await.unwrap();
    raw.connect().and_wait(WAIT).await;
    let readme = "x".repeat(README_MAX);
    // 300 of 32 KiB are 9.4 MiB
    let publish = (0..300).map(|n| {
        let draft = ModDraft {
            mod_id: format!("mod-{n}"),
            digest: me.to_hex().parse().unwrap(),
            size: 10,
            name: "Flood".into(),
            version: "1".into(),
            url: "https://mods.example/mod.json".parse().unwrap(),
            sources: PartSources::default(),
            description: String::new(),
            readme: Some(readme.as_str().into()),
            topics: Vec::new(),
        };
        // old, so that they don't stand before what other tests publish
        let at = Timestamp::now() - (86_400 - n);
        let (_, listing) = draft.to_events(author.identity.keys(), at, at).unwrap();
        let raw = raw.clone();
        async move { raw.send_event(&listing).await.unwrap() }
    });
    futures::stream::iter(publish)
        .buffer_unordered(20)
        .collect::<Vec<_>>()
        .await;
    let (listings, _) = other.client.mod_catalog(Some(&[me])).await.unwrap();
    assert!((250..300).contains(&listings.len()), "{}", listings.len());
    assert!(listings.iter().any(|l| l.mod_id == "mod-299"), "the newest");
}

#[tokio::test]
async fn a_keys_blossom_servers_are_read() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let other = player(&relay).await;
    let me = author.identity.public_key();
    let raw = nostr_sdk::client::Client::default();
    raw.add_relay(&relay).await.unwrap();
    raw.connect().await;
    let list = EventBuilder::new(Kind::BlossomServerList, "")
        .tag(Tag::parse(["server", "https://blossom.example/"]).unwrap())
        .tag(Tag::parse(["server", "ftp://no.example/"]).unwrap())
        .finalize(author.identity.keys())
        .unwrap();
    raw.send_event(&list).await.unwrap();
    let servers = other.client.blossom_servers(&[me]).await.unwrap();
    assert_eq!(servers[&me].len(), 1);
    assert_eq!(servers[&me][0].as_str(), "https://blossom.example/");
}

#[tokio::test]
async fn downloads_and_votes_are_counted_and_taken_back() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let (ann, bob) = (player(&relay).await, player(&relay).await);
    let key = |id: &str| {
        Subject::from(ModKey {
            author: author.identity.public_key(),
            id: id.into(),
        })
    };
    let (keys, other) = (key("keys"), key("other"));
    // at once, as a vote pressed while a download ends
    let (one, two) = tokio::join!(
        ann.client.mark_mod(&keys, MarkChange::Downloaded, None),
        ann.client
            .mark_mod(&keys, MarkChange::Vote(Some(Vote::Up)), None),
    );
    one.unwrap();
    assert!(two.unwrap().vote.is_some());
    bob.client
        .mark_mod(&keys, MarkChange::Downloaded, None)
        .await
        .unwrap();
    let marks = async |first: &[PublicKey]| {
        let all = [keys.clone(), other.clone()];
        author.client.mod_marks(&all, first).await.unwrap()
    };
    let got = marks(&[]).await;
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().all(|m| m.downloaded && m.of == keys));
    assert_eq!(got.iter().filter(|m| m.vote == Some(Vote::Up)).count(), 1);

    let down = MarkChange::Vote(Some(Vote::Down));
    ann.client.mark_mod(&keys, down, None).await.unwrap();
    let got = marks(&[]).await;
    let votes: Vec<Vote> = got.iter().filter_map(|m| m.vote).collect();
    assert_eq!(votes, [Vote::Down], "in place of the other");

    let off = MarkChange::Vote(None);
    let m = ann.client.mark_mod(&keys, off, None).await.unwrap();
    assert!(m.downloaded && m.vote.is_none());
    let got = marks(&[ann.identity.public_key()]).await;
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|m| m.vote.is_none()));
}

#[tokio::test]
async fn the_people_a_friend_follows_are_found() {
    let Some(relay) = relay() else { return };
    let (me, ann, bob) = (
        player(&relay).await,
        player(&relay).await,
        player(&relay).await,
    );
    let pk = |p: &Player| p.identity.public_key();
    ann.client.follow(pk(&bob)).await.unwrap();
    let got = me.client.followed_by(&[pk(&ann)]).await.unwrap();
    assert_eq!(got, [pk(&bob)].into());
    assert!(me.client.followed_by(&[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn marks_older_than_a_relay_sends_at_once_are_found() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let of = Subject::from(ModKey {
        author: author.identity.public_key(),
        id: "popular".into(),
    });
    let ann = player(&relay).await;
    let raw = nostr_sdk::client::Client::default();
    raw.add_relay(relay.as_str()).await.unwrap();
    raw.connect().and_wait(WAIT).await;
    let now = Timestamp::now().as_secs();
    let events: Vec<Event> = (0..620)
        .map(|i| {
            let keys = nostr::prelude::Keys::generate();
            let mark = ModMark {
                created_at: now - i / 3,
                downloaded: true,
                ..ModMark::none(keys.public_key(), of.clone())
            };
            mark.to_event(&keys).unwrap()
        })
        .collect();
    futures::stream::iter(&events)
        .for_each_concurrent(20, async |e| {
            raw.send_event(e).await.unwrap();
        })
        .await;
    let got = ann.client.mod_marks(std::slice::from_ref(&of), &[]).await;
    assert_eq!(got.unwrap().len(), 620);
}

#[tokio::test]
async fn comments_are_read_and_taken_back() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let (ann, bob) = (player(&relay).await, player(&relay).await);
    let of = Subject::from(ModKey {
        author: author.identity.public_key(),
        id: "keys".into(),
    });
    let first = ann.client.comment_on_mod(&of, None, "Good").await.unwrap();
    let second = bob
        .client
        .comment_on_mod(&of, None, "Too\nloud")
        .await
        .unwrap();
    assert_eq!(second.text, "Too loud");
    let other = Subject {
        id: "other".into(),
        ..of.clone()
    };
    bob.client
        .comment_on_mod(&other, None, "Elsewhere")
        .await
        .unwrap();

    let read = async |first: &[PublicKey]| {
        let list = author.client.mod_comments(&of, first).await.unwrap();
        assert!(!list.more && list.complete);
        let gone = author.client.comment_details(&of, &list.comments, first);
        let gone = gone.await.removed;
        let mut comments = list.comments;
        comments.retain(|c| !gone.contains(&c.id));
        comments
    };
    assert_eq!(read(&[]).await.len(), 2);
    let ann_first = read(&[ann.identity.public_key()]).await;
    assert_eq!(ann_first, [first.clone(), second.clone()]);
    let bob_first = read(&[bob.identity.public_key()]).await;
    assert_eq!(bob_first, [second.clone(), first.clone()]);

    // nobody else can
    bob.client.remove_comment(first.id).await.unwrap();
    assert_eq!(read(&[]).await.len(), 2);
    ann.client.remove_comment(first.id).await.unwrap();
    assert_eq!(read(&[]).await, [second]);
}

#[tokio::test]
async fn replies_and_votes_on_comments_are_read() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let ann = player(&relay).await;
    let of = Subject::from(ModKey {
        author: author.identity.public_key(),
        id: "keys".into(),
    });
    let top = ann
        .client
        .comment_on_mod(&of, None, "Why P?")
        .await
        .unwrap();
    let reply = author.client.comment_on_mod(&of, Some(&top), "Patrol");
    let reply = reply.await.unwrap();
    assert_eq!(reply.parent, Some(top.id));
    let read = async || {
        let list = ann.client.mod_comments(&of, &[of.author]).await.unwrap();
        let details = ann.client.comment_details(&of, &list.comments, &[]);
        let votes = details.await.votes;
        let votes: Vec<_> = votes.iter().map(|v| (v.on, v.by, v.vote)).collect();
        (list.comments, votes)
    };
    assert_eq!(read().await, (vec![reply.clone(), top.clone()], vec![]));

    // at once, so within one second
    let me = ann.identity.public_key();
    let mut known = None;
    for vote in [Some(Vote::Up), Some(Vote::Down), None, Some(Vote::Down)] {
        let v = ann.client.vote_on_comment(reply.id, vote, known).await;
        known = Some(v.unwrap());
        assert_eq!(read().await.1, [(reply.id, me, vote)]);
    }

    ann.client.remove_comment(top.id).await.unwrap();
    let (comments, votes) = read().await;
    assert_eq!(comments, [reply], "stays without what it replies to");
    assert_eq!(votes.len(), 1);
}

#[tokio::test]
async fn a_reply_by_someone_known_brings_what_it_is_to() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let friend = player(&relay).await;
    let of = Subject::from(ModKey {
        author: author.identity.public_key(),
        id: "busy".into(),
    });
    let raw = nostr_sdk::client::Client::default();
    raw.add_relay(relay.as_str()).await.unwrap();
    raw.connect().and_wait(WAIT).await;
    let stranger = nostr::prelude::Keys::generate();
    let now = Timestamp::now();
    let says = |text: &str, at| ModComment::to_event(&of, None, text, &stranger, at).unwrap();
    let old = says("old", now - 100);
    let mut events: Vec<Event> = (0..COMMENTS_MAX)
        .map(|i| says(&format!("{i}"), now))
        .collect();
    events.push(old.clone());
    futures::stream::iter(&events)
        .for_each_concurrent(20, async |e| {
            raw.send_event(e).await.unwrap();
        })
        .await;
    let old = ModComment::from_event(&old).unwrap();
    let reply = friend.client.comment_on_mod(&of, Some(&old), "reply");
    let reply = reply.await.unwrap();

    let first = [friend.identity.public_key()];
    let list = author.client.mod_comments(&of, &first).await.unwrap();
    assert!(list.more);
    assert_eq!(list.comments[0], reply);
    let details = author.client.comment_details(&of, &list.comments, &first);
    let parents = details.await.parents;
    assert!(list.comments.iter().chain(&parents).any(|c| *c == old));
}

#[tokio::test]
async fn a_pack_has_its_own_votes_and_comments() {
    let Some(relay) = relay() else { return };
    let author = player(&relay).await;
    let ann = player(&relay).await;
    let pack = Subject {
        what: What::Pack,
        author: author.identity.public_key(),
        id: "same".into(),
    };
    let a_mod = Subject {
        what: What::Mod,
        ..pack.clone()
    };
    for (of, vote, text) in [(&pack, Vote::Up, "pack"), (&a_mod, Vote::Down, "mod")] {
        let vote = MarkChange::Vote(Some(vote));
        ann.client.mark_mod(of, vote, None).await.unwrap();
        ann.client.comment_on_mod(of, None, text).await.unwrap();
    }
    for (of, vote, text) in [(&pack, Vote::Up, "pack"), (&a_mod, Vote::Down, "mod")] {
        let marks = author.client.mod_marks(std::slice::from_ref(of), &[]);
        let votes: Vec<_> = marks.await.unwrap().iter().map(|m| m.vote).collect();
        assert_eq!(votes, [Some(vote)]);
        let list = author.client.mod_comments(of, &[]).await.unwrap();
        let texts: Vec<&str> = list.comments.iter().map(|c| &c.text[..]).collect();
        assert_eq!(texts, [text]);
    }
}

#[tokio::test]
async fn a_player_who_opened_the_lobby_is_known() {
    let Some(relay) = relay() else { return };
    let (ann, bob) = (player(&relay).await, player(&relay).await);
    let (a, b) = (ann.identity.public_key(), bob.identity.public_key());
    let first = ann.client.opened_note(None).await.unwrap();
    ann.client.publish_note(&first).await.unwrap();
    assert!(bob.client.publish_note(&first).await.is_err(), "not Bob's");
    let found = bob.client.lobby_users(&[a, b]).await;
    assert_eq!(found, [(a, true), (b, false)].into());

    // it doesn't tell of the second time, on this computer or another
    tokio::time::sleep(Duration::from_millis(1100)).await;
    for kept in [None, Some("{"), Some(&first[..])] {
        assert_eq!(ann.client.opened_note(kept).await.unwrap(), first);
    }

    // one that is away may have Bob's
    let relays = [relay, "ws://127.0.0.1:1".to_string()];
    let client = LobbyClient::connect(&ann.identity, &relays).await.unwrap();
    assert_eq!(client.lobby_users(&[a, b]).await, [(a, true)].into());
}
