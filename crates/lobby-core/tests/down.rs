//! Relays that are down, silent or slow, beside one that answers. Stand-ins in this process, so
//! these run everywhere.

mod standin;

use std::time::{Duration, Instant};

use lobby_core::dm::Dm;
use lobby_core::marks::{MarkChange, ModKey, ModMark, Subject, mod_mark_kind};
use lobby_core::mods::{ModDraft, PartSources, RoomMod, mod_listing_kind};
use lobby_core::packs::PackContent;
use lobby_core::protocol::{Body, ListingState, Message, new_game_id};
use lobby_core::room::{Admit, Room, RoomSetup};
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
async fn a_relay_that_drops_during_a_shown_question_isnt_waited_for() {
    let good = Relay::start(Kind::Good).await;
    let drops = Relay::start(Kind::Drops).await;
    let (client, _) = client(&[&good.url, &drops.url]).await;
    let started = Instant::now();
    let nobody = [Keys::generate().public_key()];
    client.profiles(&nobody).await.unwrap();
    assert!(started.elapsed() < 3 * SECOND, "{:?}", started.elapsed());
}

#[tokio::test]
async fn a_client_that_is_left_stops_reading_at_once_and_publishes_nothing_more() {
    let good = Relay::start(Kind::Good).await;
    let mute = Relay::start(Kind::Mute).await;
    let (client, _) = client(&[&good.url, &mute.url]).await;
    let asking = tokio::spawn({
        let client = client.clone();
        async move {
            let followed = client.follow(Keys::generate().public_key()).await;
            (
                followed,
                client.followers().await,
                client.opened_note(None).await,
            )
        }
    });
    tokio::time::sleep(SECOND / 2).await;
    let started = Instant::now();
    client.leave();
    let (followed, _, note) = asking.await.unwrap();
    assert!(started.elapsed() < SECOND, "{:?}", started.elapsed());
    assert!(followed.is_err(), "it rested on a read that was cut off");
    assert!(note.is_err(), "a new note would be kept");
    assert!(good.events().is_empty());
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
    let nobody = [Keys::generate().public_key()];
    client.profiles(&nobody).await.unwrap();
    // connecting's 5 s, and not the 8 s a question waits on top
    assert!(started.elapsed() < 8 * SECOND, "{:?}", started.elapsed());
}

/// How the second relay, the one that has what is about to be replaced, gets in the way.
const HINDRANCES: [Kind; 3] = [
    Kind::Lag(Duration::from_secs(2)),
    Kind::RefusesLogin,
    Kind::Drops,
];

/// Whether what only that relay has is missing from the answer however long it is waited for.
fn lost(hindrance: Kind) -> bool {
    hindrance == Kind::Drops
}

/// A client with a relay that has nothing and one that will be `hindrance`.
async fn hindered(hindrance: Kind) -> (Relay, Relay, LobbyClient, Identity) {
    let good = Relay::start(Kind::Good).await;
    let other = Relay::start(Kind::Good).await;
    let (client, me) = client(&[&good.url, &other.url]).await;
    other.now(hindrance);
    (good, other, client, me)
}

/// The newest event of this kind that either relay holds, once all is sent.
async fn newest(client: &LobbyClient, relays: [&Relay; 2], kind: EventKind) -> Event {
    client.flush().await;
    let events = relays.iter().flat_map(|r| r.events());
    events
        .filter(|e| e.kind == kind)
        .max_by_key(|e| e.created_at)
        .unwrap()
}

fn dated(kind: EventKind, content: &str, tags: Vec<Tag>, at: u64, me: &Identity) -> Event {
    EventBuilder::new(kind, content)
        .tags(tags)
        .custom_created_at(Timestamp::from(at))
        .finalize(me.keys())
        .unwrap()
}

fn before_now() -> u64 {
    Timestamp::now().as_secs() - 100
}

/// An answer that never comes is waited for as long as before.
fn waited(started: Instant, hindrance: Kind) {
    if lost(hindrance) {
        assert!(started.elapsed() >= 7 * SECOND, "{:?}", started.elapsed());
    }
}

#[tokio::test]
async fn a_hindered_relay_doesnt_shorten_the_follow_list() {
    for hindrance in HINDRANCES {
        for unfollows in [false, true] {
            let (good, other, client, me) = hindered(hindrance).await;
            let [first, second] = [(); 2].map(|()| Keys::generate().public_key());
            let tags = vec![Tag::public_key(first), Tag::public_key(second)];
            let list = dated(EventKind::ContactList, "", tags, before_now(), &me);
            other.add(list.clone());
            if lost(hindrance) {
                good.add(list);
            }
            let started = Instant::now();
            let third = Keys::generate().public_key();
            if unfollows {
                client.unfollow(second).await.unwrap();
            } else {
                client.follow(third).await.unwrap();
            }
            waited(started, hindrance);
            let left = newest(&client, [&good, &other], EventKind::ContactList).await;
            let left: Vec<_> = left.tags.public_keys().collect();
            let kept = if unfollows {
                vec![first]
            } else {
                vec![first, second, third]
            };
            assert_eq!(left, kept, "{hindrance:?}");
        }
    }
}

// Refusing would keep a new player from following anybody while one of the relays is down.
#[tokio::test]
async fn a_first_follow_waits_for_an_answer_that_never_comes_and_is_published() {
    for hindrance in HINDRANCES.into_iter().filter(|h| lost(*h)) {
        let (good, other, client, _) = hindered(hindrance).await;
        let first = Keys::generate().public_key();
        let started = Instant::now();
        client.follow(first).await.unwrap();
        waited(started, hindrance);
        let list = newest(&client, [&good, &other], EventKind::ContactList).await;
        assert_eq!(list.tags.public_keys().collect::<Vec<_>>(), [first]);
    }
}

#[tokio::test]
async fn a_hindered_relay_doesnt_lose_the_profile() {
    for hindrance in HINDRANCES {
        let (good, other, client, me) = hindered(hindrance).await;
        let had = r#"{"name":"old","about":"kept"}"#;
        other.add(dated(EventKind::Metadata, had, vec![], before_now(), &me));
        let set = client.set_profile("new", None).await;
        if lost(hindrance) {
            assert!(set.is_err(), "it may have one");
            continue;
        }
        set.unwrap();
        let now = newest(&client, [&good, &other], EventKind::Metadata).await;
        assert!(
            now.content.contains("kept"),
            "{hindrance:?} {}",
            now.content
        );
    }
}

#[tokio::test]
async fn a_hindered_relay_doesnt_replace_the_note_of_having_opened() {
    for hindrance in HINDRANCES {
        let (good, other, client, me) = hindered(hindrance).await;
        let at = Timestamp::from(before_now());
        let note = lobby_core::users::to_event(me.keys(), at).unwrap();
        other.add(note.clone());
        if lost(hindrance) {
            good.add(note.clone());
        }
        let started = Instant::now();
        let kept = client.opened_note(None).await.unwrap();
        waited(started, hindrance);
        assert_eq!(kept, note.as_json(), "{hindrance:?}");
    }
}

#[tokio::test]
async fn a_hindered_relay_doesnt_take_back_a_mark() {
    for hindrance in HINDRANCES {
        let (good, other, client, me) = hindered(hindrance).await;
        let of = Subject::from(ModKey {
            author: Keys::generate().public_key(),
            id: "keys".into(),
        });
        let mut had = ModMark::none(client.public_key(), of.clone());
        had.downloaded = true;
        had.created_at = before_now();
        other.add(had.to_event(me.keys()).unwrap());
        let change = MarkChange::Vote(Some(lobby_core::marks::Vote::Up));
        let marked = client.mark_mod(&of, change, None).await;
        if lost(hindrance) {
            assert!(marked.is_err(), "it may have one");
            continue;
        }
        assert!(marked.unwrap().downloaded, "{hindrance:?}");
        let now = newest(&client, [&good, &other], mod_mark_kind()).await;
        assert!(ModMark::from_event(&now).unwrap().downloaded);
    }
}

#[tokio::test]
async fn a_hindered_relay_doesnt_let_a_pack_be_published_over() {
    for hindrance in HINDRANCES {
        let (good, other, client, me) = hindered(hindrance).await;
        let content = PackContent {
            name: "Friday".into(),
            description: String::new(),
            topics: Vec::new(),
            mods: vec![RoomMod::new(me.public_key().to_hex().parse().unwrap())],
            versions: Vec::new(),
            forked_from: None,
        };
        let had = content
            .to_event("friday", me.keys(), Timestamp::from(before_now()))
            .unwrap();
        other.add(had.clone());
        if lost(hindrance) {
            good.add(had);
        }
        let started = Instant::now();
        let published = client.publish_pack("friday", &content, None).await;
        waited(started, hindrance);
        assert!(published.is_err(), "{hindrance:?}");
    }
}

#[tokio::test]
async fn a_hindered_relay_doesnt_set_a_mod_listing_back() {
    for hindrance in HINDRANCES {
        let (good, other, client, me) = hindered(hindrance).await;
        // later than now, as from a computer whose clock is ahead
        let at = Timestamp::now().as_secs() + 100;
        let tags = vec![Tag::identifier("keys")];
        let had = dated(mod_listing_kind(), "{}", tags, at, &me);
        other.add(had.clone());
        if lost(hindrance) {
            good.add(had);
        }
        let draft = ModDraft {
            mod_id: "keys".into(),
            digest: me.public_key().to_hex().parse().unwrap(),
            size: 10,
            name: "Keys".into(),
            version: "1".into(),
            url: "https://mods.example/mod.json".parse().unwrap(),
            sources: PartSources::default(),
            description: String::new(),
            readme: None,
            topics: Vec::new(),
        };
        client.publish_mod(&draft).await.unwrap();
        client.flush().await;
        let listed = [&good, &other].into_iter().flat_map(|r| r.events());
        let new = listed
            .filter(|e| e.kind == mod_listing_kind() && e.content != "{}")
            .map(|e| e.created_at.as_secs())
            .max();
        assert!(new.unwrap() > at, "{hindrance:?}");
    }
}

// Whatever a read gives the lobby, it gives it before the relays that replace these are asked.
#[tokio::test]
async fn every_read_of_a_client_that_is_left_ends_at_once() {
    let mute = Relay::start(Kind::Mute).await;
    let (c, me) = client(&[&mute.url]).await;
    let pk = [me.public_key()];
    let mod_key = ModKey {
        author: pk[0],
        id: "keys".into(),
    };
    let of = Subject::from(mod_key.clone());
    let pack = lobby_core::packs::PackKey {
        author: pk[0],
        id: "friday".into(),
    };
    let digest = [pk[0].to_hex().parse().unwrap()];
    let event = [profile(me.keys(), "me").id];
    let reads = async {
        tokio::join!(
            c.follows(),
            c.followers(),
            c.follows_of(pk[0]),
            c.followers_of(pk[0]),
            c.followed_by(&pk),
            c.profiles(&pk),
            c.lobby_users(&pk),
            c.mod_catalog(None),
            c.mod_versions(&digest, &pk),
            c.versions_by_id(&event),
            c.mod_history(std::slice::from_ref(&mod_key)),
            c.blossom_servers(&pk),
            c.packs(None),
            c.forks(&pack, None),
            c.packs_by_key(std::slice::from_ref(&pack)),
            c.mod_marks(std::slice::from_ref(&of), &pk),
            c.mod_comments(&of, &pk),
            c.dm_history(),
        )
    };
    let leave = async {
        tokio::time::sleep(SECOND / 2).await;
        c.leave();
        Instant::now()
    };
    let (_, left) = tokio::join!(reads, leave);
    assert!(left.elapsed() < SECOND, "{:?}", left.elapsed());
}

#[tokio::test]
async fn a_relay_that_goes_on_and_on_is_cut_off() {
    let good = Relay::start(Kind::Good).await;
    let loud = Relay::start(Kind::Repeats).await;
    let (client, me) = client(&[&good.url, &loud.url]).await;
    loud.add(profile(me.keys(), "me"));
    let listing = vec![Tag::identifier("keys")];
    loud.add(dated(mod_listing_kind(), "{}", listing, before_now(), &me));
    let started = Instant::now();
    let found = client.profiles(&[me.public_key()]).await.unwrap();
    assert_eq!(found.len(), 1);
    assert!(started.elapsed() < 7 * SECOND, "{:?}", started.elapsed());
    // the date of a mod listing is read with the same limit
    let started = Instant::now();
    client
        .publish_mod(&ModDraft {
            mod_id: "keys".into(),
            digest: me.public_key().to_hex().parse().unwrap(),
            size: 10,
            name: "Keys".into(),
            version: "1".into(),
            url: "https://mods.example/mod.json".parse().unwrap(),
            sources: PartSources::default(),
            description: String::new(),
            readme: None,
            topics: Vec::new(),
        })
        .await
        .unwrap();
    assert!(started.elapsed() < 7 * SECOND, "{:?}", started.elapsed());
}

#[tokio::test]
async fn a_shown_question_doesnt_wait_for_a_relay_that_refuses_the_login_it_wants() {
    let good = Relay::start(Kind::Good).await;
    let shut = Relay::start(Kind::WantsLogin).await;
    let (client, _) = client(&[&good.url, &shut.url]).await;
    let nobody = [Keys::generate().public_key()];
    for call in 0..2 {
        let started = Instant::now();
        client.profiles(&nobody).await.unwrap();
        assert!(started.elapsed() < 3 * SECOND, "{call}");
    }
}

#[tokio::test]
async fn an_event_held_back_for_a_login_isnt_overtaken_by_the_next() {
    let good = Relay::start(Kind::Good).await;
    let holds = Relay::start(Kind::HoldsBack).await;
    let (client, _) = client(&[&good.url, &holds.url]).await;
    let to = [(); 2].map(|()| Keys::generate().public_key());
    for player in to {
        let message = Message::new(
            new_game_id(),
            Body::Chat {
                text: "hi".into(),
                from: None,
            },
        );
        client.send_to(&[player], &message).await.unwrap();
    }
    let asked = Instant::now();
    while holds.events().len() < 2 {
        assert!(asked.elapsed() < 5 * SECOND, "{:?}", holds.events());
        tokio::time::sleep(SECOND / 20).await;
    }
    let arrived: Vec<_> = holds
        .events()
        .iter()
        .flat_map(|e| e.tags.public_keys())
        .collect();
    assert_eq!(arrived, to);
}
