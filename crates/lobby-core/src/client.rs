//! Async API over nostr-sdk: relays, listings, private messages, profiles and follows.
//!
//! Everything returns owned `Send + 'static` values, and the streams subscribe lazily on
//! first poll, so they can run in UI tasks and back long-lived UI subscriptions.

use std::collections::{HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::stream::select_all;
use futures::{Stream, StreamExt};
use nostr::message::MachineReadablePrefix;
use nostr::prelude::{
    Event, EventBuilder, EventId, Filter, FinalizeEvent, Keys, Kind, Metadata, PublicKey,
    RelayMessage, RelayUrl, SingleLetterTag, SubscriptionId, Tag, Timestamp,
};
use nostr_sdk::authenticator::SignerAuthenticator;
use nostr_sdk::client::{Client, ClientNotification, ReqTarget};
use nostr_sdk::relay::{RelayNotification, RelayStatus};
use tokio::sync::watch;
use url::Url;

use crate::comments::{CommentDetails, CommentList, CommentVote, ModComment, removal, removes};
use crate::dm::Dm;
use crate::error::{Error, Result};
use crate::heard::Heard;
use crate::identity::Identity;
use crate::marks::{MarkChange, ModKey, ModMark, Subject, Vote, mod_mark_kind};
use crate::mods::{
    Digest, MOD_TAG, ModDraft, ModListing, ModVersion, mod_listing_kind, mod_version_kind,
    source_url,
};
use crate::packs::{PACK_TAG, PackContent, PackKey, PublishedPack, pack_kind, withdrawal};
use crate::protocol::{
    CLOCK_SKEW, Incoming, LISTING_REPUBLISH, LISTING_TAG, LISTING_TTL, Listing, ListingContent,
    ListingState, MESSAGE_TTL, Message, WRAP_BACKDATE_MAX, listing_kind,
};
use crate::room::Outgoing;
use crate::settings::check_relay_url;
use crate::text::clean_text;
use crate::users::{self, USER_TAG, is_user_note, user_kind};

const CONNECT_WAIT: Duration = Duration::from_secs(5);
/// How much longer the other relays are waited for once one has connected.
const CONNECT_GRACE: Duration = Duration::from_secs(1);
const CONNECT_POLL: Duration = Duration::from_millis(20);
const FETCH_TIMEOUT: Duration = Duration::from_secs(8);
/// How long a relay that is down, or has gone silent, is waited for once another has answered.
const SILENT_GRACE: Duration = Duration::from_millis(500);
/// What one relay may send in answer to a question, in bytes, repeats included.
const ANSWER_BYTES_MAX: usize = 32 << 20;
/// What an event weighs besides its text: id, author, signature and the like.
const EVENT_BYTES: usize = 300;
const SEEN_MAX: usize = 10_000;
const AUTH_RETRIES: u32 = 5;
const AUTH_RETRY_DELAY: Duration = Duration::from_millis(500);
/// How often the history of direct messages is asked for: a relay that wants NIP-42 AUTH can leave
/// the first question unanswered.
const HISTORY_TRIES: u32 = 3;
const COPY_TRIES: u32 = 3;
/// Relays limit how much is published at once.
const COPY_DELAY: Duration = Duration::from_secs(1);
const FOLLOWERS_MAX: usize = 500;
/// The most keys a [`KeyList`] holds.
pub const PEOPLE_MAX: usize = 100;
/// The longest profile name shown, in characters.
const PROFILE_NAME_MAX: usize = 32;
const MODS_FETCH_MAX: usize = 500;
/// What a relay may answer to one question about mods, in bytes: 500 listings with a README each could be 32 MB.
const MODS_BYTES_MAX: usize = 8 << 20;
const BLOSSOM_SERVERS_MAX: usize = 8;
/// The most marks asked for at once, of at most so many mods.
const MARKS_PAGE: usize = 500;
const MARKED_MODS: usize = 100;
/// The most questions about the marks of those mods.
const MARK_PAGES: usize = 10;
/// The most players whose marks are asked for by name, and the most questions at once: relays
/// allow few.
const MARKERS_ASKED: usize = 1000;
const MARK_QUESTIONS: usize = 3;
/// The most comments of one mod that are read.
pub const COMMENTS_MAX: usize = 300;
/// The most comments whose votes or deletion are asked about at once.
const COMMENTS_ASKED: usize = 100;
/// The most players asked about at once, whether they have opened the lobby.
const USERS_ASKED: usize = 100;
/// The most keys of one player's follow list that count as people a friend knows.
const CIRCLE_FOLLOWS_MAX: usize = 1000;

/// A kind 0 profile, the parts the lobby shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub pubkey: PublicKey,
    pub name: Option<String>,
    pub picture: Option<String>,
}

/// Keys of another player's follow list or followers, at most [`PEOPLE_MAX`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyList {
    pub keys: Vec<PublicKey>,
    /// Some were left out, or may have been.
    pub more: bool,
}

/// Who a key follows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FollowList {
    pub people: KeyList,
    /// The whole list names this player, whether or not `people` does.
    pub names_me: bool,
}

/// What the reads of the followers share.
#[derive(Debug, Default)]
struct Followed {
    /// Those reported as followers, to be asked about again: an unfollow takes the player out
    /// of a list, so asking for the lists that name them doesn't find it.
    keys: HashSet<PublicKey>,
    /// The number of the last read and what it gave, `None` when no relay answered it.
    last: Option<(u64, Option<Followers>)>,
}

/// Who follows this player.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Followers {
    /// Those whose newest follow list seen names the player, sorted.
    pub keys: Vec<PublicKey>,
    /// Those asked about whose newest follow list seen doesn't.
    pub gone: Vec<PublicKey>,
    /// Every relay gave all it has, so `keys` is all there are. Without that, one known before
    /// and not named either way may still follow.
    pub whole: bool,
}

/// Connection state of one relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayState {
    pub url: String,
    pub connected: bool,
}

/// The lobby's connection to its relays, signing as the player. Cheap to clone.
#[derive(Clone)]
pub struct LobbyClient {
    client: Client,
    /// When the relays that were slow to connect are no longer waited for.
    settle_by: Instant,
    /// Which relays have gone silent.
    heard: Heard,
    /// The date of the last listing of each game.
    listed: Arc<Mutex<HashMap<String, u64>>>,
    followed: Arc<tokio::sync::Mutex<Followed>>,
    /// How many reads of the followers have started.
    follower_reads: Arc<AtomicU64>,
    /// How many relays are still being sent something.
    sending: Arc<tokio::sync::watch::Sender<usize>>,
    keys: Keys,
    contacts: Arc<Mutex<Option<Event>>>,
    /// The player's own profile as last published, held through a change.
    profile: Arc<tokio::sync::Mutex<Option<Event>>>,
    /// How many changes of the profile were asked for.
    profile_asked: Arc<AtomicU64>,
    /// The player's own marks as last published. Held through a change, so that a vote and a
    /// download at once don't undo each other.
    marks: Arc<tokio::sync::Mutex<HashMap<Subject, ModMark>>>,
    /// When the player last voted on each comment, held through a vote.
    comment_votes: Arc<tokio::sync::Mutex<HashMap<EventId, u64>>>,
}

/// Until every relay is connected or `deadline` has passed, or, with a `grace`, that long after
/// the first one is.
async fn wait_for_relays(client: &Client, deadline: Instant, grace: Option<Duration>) {
    let mut first = None;
    while Instant::now() < deadline {
        let relays = client.relays().await;
        let connected = relays
            .values()
            .filter(|r| r.status().is_connected())
            .count();
        if connected == relays.len() {
            return;
        }
        let since = (connected > 0).then(|| *first.get_or_insert_with(Instant::now));
        if since
            .zip(grace)
            .is_some_and(|(at, grace)| at.elapsed() >= grace)
        {
            return;
        }
        tokio::time::sleep(CONNECT_POLL).await;
    }
}

impl std::fmt::Debug for LobbyClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LobbyClient")
            .field("public_key", &self.keys.public_key())
            .finish_non_exhaustive()
    }
}

impl LobbyClient {
    /// Adds the relays and connects. Waits for all of them, but once one has connected no more
    /// than a moment for the rest, so that a relay that is down doesn't hold the lobby up. Those
    /// keep connecting: subscriptions and what is published reach them when they do, and what
    /// is asked once waits until they have had their time (see `settled`).
    pub async fn connect(identity: &Identity, relays: &[String]) -> Result<Self> {
        if relays.is_empty() {
            return Err(Error::NoRelays);
        }
        for url in relays {
            check_relay_url(url)?;
        }
        // Relays like strfry only serve gift wraps (kind 1059) to their authenticated recipient.
        let client = Client::builder()
            .authenticator(SignerAuthenticator::new(identity.keys().clone()))
            .build();
        for url in relays {
            client.add_relay(url.as_str()).await?;
        }
        let heard = Heard::default();
        heard.listen(&client).await;
        let settle_by = Instant::now() + CONNECT_WAIT;
        client.connect().await;
        wait_for_relays(&client, settle_by, Some(CONNECT_GRACE)).await;
        Ok(Self {
            client,
            settle_by,
            heard,
            listed: Arc::default(),
            followed: Arc::default(),
            follower_reads: Arc::default(),
            sending: Arc::default(),
            keys: identity.keys().clone(),
            contacts: Arc::new(Mutex::new(None)),
            profile: Arc::default(),
            profile_asked: Arc::default(),
            marks: Arc::default(),
            comment_votes: Arc::default(),
        })
    }

    pub fn public_key(&self) -> PublicKey {
        self.keys.public_key()
    }

    /// Waits for the relays that `connect` didn't, for as long as it would have. What is asked
    /// once goes to the relays connected by then, and a list that replaces another must not miss
    /// the one that a relay has which connects within that time.
    async fn settled(&self) {
        wait_for_relays(&self.client, self.settle_by, None).await;
    }

    pub async fn relays(&self) -> Vec<RelayState> {
        let mut relays: Vec<RelayState> = self
            .client
            .relays()
            .await
            .into_iter()
            .map(|(url, relay)| RelayState {
                url: url.to_string(),
                connected: relay.status().is_connected(),
            })
            .collect();
        relays.sort_by(|a, b| a.url.cmp(&b.url));
        relays
    }

    /// Whether a relay is still being sent something.
    pub fn is_sending(&self) -> bool {
        *self.sending.borrow() > 0
    }

    /// Until no relay is still being sent something: publishing returns once one has taken it.
    pub async fn flush(&self) {
        let _ = self.sending.subscribe().wait_for(|left| *left == 0).await;
    }

    /// Disconnects from every relay, once they have had what is on its way to them, or 5 s;
    /// streams end.
    pub async fn shutdown(&self) {
        let _ = tokio::time::timeout(CONNECT_WAIT, self.flush()).await;
        self.disconnect().await;
    }

    /// [`Self::shutdown`] without the wait, for a caller that has had it.
    pub async fn disconnect(&self) {
        self.client.shutdown().await;
    }

    /// Publishes one version of a listing.
    pub async fn publish_listing(&self, game: &str, content: &ListingContent) -> Result<()> {
        let event = self.date_listing(game, content)?;
        self.publish(&event).await
    }

    /// Signs a listing with the next date of its game. Relays keep the listing with the later
    /// second, and of two with the same one the lower id: a close must not lose to the update
    /// just before it.
    fn date_listing(&self, game: &str, content: &ListingContent) -> Result<Event> {
        let at = {
            let mut listed = self.listed.lock().expect("listed lock");
            let last = listed.get(game).map_or(0, |t| t + 1);
            let at = Timestamp::now().as_secs().max(last);
            listed.insert(game.to_string(), at);
            Timestamp::from(at)
        };
        content.to_event(&self.keys, game, at)
    }

    /// Changes what a hosted game's listing says, and signs it if `change` says to. What it says
    /// stays locked until it has its date, so that a later date never says something older.
    fn change_listing(
        &self,
        game: &str,
        content: &Mutex<ListingContent>,
        change: impl FnOnce(&mut ListingContent) -> bool,
    ) -> Result<Option<Event>> {
        let mut content = content.lock().expect("listing lock");
        change(&mut content)
            .then(|| self.date_listing(game, &content))
            .transpose()
    }

    /// Publishes a listing and keeps republishing it every 30 s while it is open.
    pub async fn host_listing(&self, game: &str, content: ListingContent) -> Result<HostedListing> {
        self.publish_listing(game, &content).await?;
        let shared = Arc::new(Mutex::new(content));
        let task = tokio::spawn(republish(self.clone(), game.to_string(), shared.clone()));
        Ok(HostedListing {
            inner: Arc::new(HostedInner {
                client: self.clone(),
                game: game.to_string(),
                content: shared,
                task,
            }),
        })
    }

    /// Listings on the relays, now and as they change, including closed ones. Feed them
    /// to a [`ListingBoard`](crate::protocol::ListingBoard).
    pub fn listings(&self) -> Updates<Listing> {
        let since = Timestamp::now() - LISTING_TTL;
        let filter = Filter::new()
            .kind(listing_kind())
            .hashtag(LISTING_TAG)
            .since(since);
        self.updates(filter, |event| {
            let now = Timestamp::now().as_secs();
            let listing = Listing::from_event(&event, now).ok()??;
            (!listing.is_expired(now)).then_some(listing)
        })
    }

    /// Messages sent to this player, each with its verified sender.
    pub fn messages(&self) -> Updates<Incoming> {
        // Wraps are backdated up to two days, so only that much plus their lifetime is
        // safe to cut; replays are caught by the age check on the rumor instead.
        let since = Timestamp::now() - (WRAP_BACKDATE_MAX + MESSAGE_TTL);
        let filter = Filter::new()
            .kind(Kind::GiftWrap)
            .pubkey(self.public_key())
            .since(since);
        let keys = self.keys.clone();
        self.updates(filter, move |event| {
            let incoming = Incoming::unwrap(&keys, &event).ok()??;
            let now = Timestamp::now().as_secs();
            let fresh = incoming.created_at + MESSAGE_TTL.as_secs() >= now
                && incoming.created_at <= now + CLOCK_SKEW;
            fresh.then_some(incoming)
        })
    }

    /// Sends what a [`Room`](crate::room::Room) or [`GuestView`](crate::room::GuestView) produced.
    pub async fn send(&self, outgoing: &Outgoing) -> Result<()> {
        self.send_to(&outgoing.to, &outgoing.message).await
    }

    /// Sends every outgoing message, in order; the first error is returned after trying all.
    pub async fn send_all(&self, outgoing: Vec<Outgoing>) -> Result<()> {
        let mut first_error = None;
        for out in &outgoing {
            if let Err(e) = self.send(out).await {
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Gift-wraps `message` to each receiver and publishes the wraps.
    pub async fn send_to(&self, to: &[PublicKey], message: &Message) -> Result<()> {
        let wraps = message.wrap(&self.keys, to, Timestamp::now())?;
        let mut first_error = None;
        for wrap in &wraps {
            if let Err(e) = self.publish(wrap).await {
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Direct messages to and from this player as they arrive, with those of the last days; the
    /// rest are in [`Self::dm_history`].
    pub fn dms(&self) -> Updates<Dm> {
        let filter = self.wraps().since(Timestamp::now() - WRAP_BACKDATE_MAX);
        let keys = self.keys.clone();
        self.updates(filter, move |event| readable_dm(&keys, &event))
    }

    /// The direct messages the relays still have, and whether every relay gave all of its own. An
    /// error when no relay answered.
    pub async fn dm_history(&self) -> Result<(Vec<Dm>, bool)> {
        self.settled().await;
        let relays = self.client.relays().await;
        let (answered, _) = watch::channel(false);
        let answered = &answered;
        let answers = futures::future::join_all(relays.into_iter().map(|(url, r)| async move {
            for _ in 0..HISTORY_TRIES {
                if !r.status().is_connected() {
                    return None;
                }
                let wraps = self.pages_of(url.clone(), self.wraps(), answered).await;
                if wraps.is_some() {
                    return wraps;
                }
                tokio::time::sleep(AUTH_RETRY_DELAY).await;
            }
            None
        }))
        .await;
        if answers.iter().all(Option::is_none) {
            return Err(Error::NoAnswer);
        }
        let complete = answers
            .iter()
            .all(|a| a.as_ref().is_some_and(|p| p.complete));
        let mut seen = HashSet::new();
        let wraps: Vec<Event> = answers
            .into_iter()
            .flatten()
            .flat_map(|p| p.events)
            .filter(|e| seen.insert(e.id))
            .collect();
        let keys = self.keys.clone();
        // thousands of them take a while to decrypt
        let dms = tokio::task::spawn_blocking(move || {
            wraps.iter().filter_map(|e| readable_dm(&keys, e)).collect()
        });
        let dms = dms.await.map_err(|e| Error::Nostr(e.to_string()))?;
        Ok((dms, complete))
    }

    /// Sends a message of this player, then a copy to itself so that the relays keep both sides.
    /// `Ok(false)`: the message was sent, but no relay took the copy.
    pub async fn send_dm(&self, dm: &Dm) -> Result<bool> {
        let now = Timestamp::now();
        // the copy comes back as proof that the message was sent, so it can't go first
        self.publish(&dm.wrap(&self.keys, dm.to, now)?).await?;
        let copy = dm.wrap(&self.keys, self.public_key(), now)?;
        for n in 1..=COPY_TRIES {
            if self.publish(&copy).await.is_ok() {
                return Ok(true);
            }
            if n < COPY_TRIES {
                tokio::time::sleep(COPY_DELAY * n).await;
            }
        }
        Ok(false)
    }

    fn wraps(&self) -> Filter {
        Filter::new().kind(Kind::GiftWrap).pubkey(self.public_key())
    }

    /// The newest kind 0 profile of each key that has one.
    pub async fn profiles(&self, pubkeys: &[PublicKey]) -> Result<HashMap<PublicKey, Profile>> {
        if pubkeys.is_empty() {
            return Ok(HashMap::new());
        }
        let filter = Filter::new()
            .kind(Kind::Metadata)
            .authors(pubkeys.iter().copied());
        Ok(newest_by_author(self.fetch(filter).await?)
            .into_iter()
            .filter_map(|(pubkey, event)| {
                let meta = Metadata::from_json(&event.content).ok()?;
                let clean =
                    |n: String| Some(clean_text(&n, PROFILE_NAME_MAX)).filter(|n| !n.is_empty());
                // `name` is the one the lobby sets, and other apps' `display_name` stays beside it
                let name = meta
                    .name
                    .and_then(clean)
                    .or_else(|| meta.display_name.and_then(clean));
                Some((
                    pubkey,
                    Profile {
                        pubkey,
                        name,
                        picture: meta.picture.filter(|p| !p.trim().is_empty()),
                    },
                ))
            })
            .collect())
    }

    /// Changes the name, and the picture when there is one, in this player's kind 0 profile; the
    /// rest of it stays. Of several calls at once the last one counts.
    pub async fn set_profile(&self, name: &str, picture: Option<&str>) -> Result<()> {
        let turn = self.profile_asked.fetch_add(1, Ordering::Relaxed) + 1;
        let mut last = self.profile.lock().await;
        if self.profile_asked.load(Ordering::Relaxed) != turn {
            return Ok(());
        }
        let me = self.public_key();
        let filter = Filter::new().kind(Kind::Metadata).author(me);
        let answer = self.query_to_replace(filter, ANSWER_BYTES_MAX).await;
        let old = answer
            .events
            .into_iter()
            .filter(|e| e.kind == Kind::Metadata && e.pubkey == me && e.verify().is_ok())
            .chain(last.clone())
            .max_by_key(rank);
        // a relay that is missing may have one, which a new one would replace everywhere
        if old.is_none() && !(answer.complete && self.relays().await.iter().all(|r| r.connected)) {
            return Err(Error::ProfileUnknown);
        }
        let had: serde_json::Map<String, serde_json::Value> = old
            .as_ref()
            .and_then(|e| serde_json::from_str(&e.content).ok())
            .unwrap_or_default();
        let mut meta = had.clone();
        meta.insert("name".into(), name.into());
        if let Some(url) = picture {
            meta.insert("picture".into(), url.into());
        }
        let event = match old {
            // relays that don't have it yet get it
            Some(e) if meta == had => e,
            old => {
                let content = serde_json::Value::Object(meta).to_string();
                let mut new = EventBuilder::new(Kind::Metadata, content);
                if let Some(e) = old {
                    let after = Timestamp::from(e.created_at.as_secs() + 1);
                    new = new
                        .tags(e.tags.to_vec())
                        .custom_created_at(after.max(Timestamp::now()));
                }
                new.finalize(&self.keys)?
            }
        };
        self.publish(&event).await?;
        *last = Some(event);
        Ok(())
    }

    /// The note that this player has opened the lobby, as JSON: `kept` if it is one, else what the
    /// relays have, else a new one. A new one replaces theirs and tells when it was made, so the
    /// caller keeps what this gives.
    pub async fn opened_note(&self, kept: Option<&str>) -> Result<String> {
        let me = self.public_key();
        if let Some(note) = kept.and_then(|json| users::read_note(json, &me)) {
            return Ok(note.as_json());
        }
        let answer = self
            .query_to_replace(Self::user_notes(&[me]), MODS_BYTES_MAX)
            .await;
        let theirs = answer
            .events
            .into_iter()
            .filter(|e| e.pubkey == me && is_user_note(e) && e.verify().is_ok())
            .max_by_key(rank);
        let note = match theirs {
            Some(note) => note,
            None => users::to_event(&self.keys, Timestamp::now())?,
        };
        Ok(note.as_json())
    }

    /// Sends the note from [`Self::opened_note`] to every relay, also those that have it.
    pub async fn publish_note(&self, note: &str) -> Result<()> {
        let note = users::read_note(note, &self.public_key())
            .ok_or_else(|| Error::Protocol("not this player's note".into()))?;
        self.publish(&note).await
    }

    /// Whether each of these players has ever opened the lobby. Those the relays have no note of
    /// are left out unless every relay of the player's is connected and gave its whole answer.
    pub async fn lobby_users(&self, players: &[PublicKey]) -> HashMap<PublicKey, bool> {
        self.settled().await;
        let all_up = self.relays().await.iter().all(|r| r.connected);
        let chunks: Vec<Vec<PublicKey>> = players.chunks(USERS_ASKED).map(<[_]>::to_vec).collect();
        let asked = futures::stream::iter(chunks)
            .map(|some| async move {
                let answer = self.query(Self::user_notes(&some), MODS_BYTES_MAX).await;
                let have: HashSet<PublicKey> = answer
                    .events
                    .iter()
                    .filter(|e| is_user_note(e) && e.verify().is_ok())
                    .map(|e| e.pubkey)
                    .collect();
                let known = some.iter().map(|pk| (*pk, have.contains(pk)));
                known
                    .filter(|(_, has)| *has || (all_up && answer.complete && !answer.refused))
                    .collect::<Vec<_>>()
            })
            .buffer_unordered(MARK_QUESTIONS);
        let all: Vec<Vec<(PublicKey, bool)>> = asked.collect().await;
        all.into_iter().flatten().collect()
    }

    fn user_notes(players: &[PublicKey]) -> Filter {
        Filter::new()
            .kind(user_kind())
            .authors(players.iter().copied())
            .identifier(USER_TAG)
    }

    /// The keys this player follows (kind 3). An error when no relay answered: an empty list
    /// would then be a guess.
    pub async fn follows(&self) -> Result<Vec<PublicKey>> {
        let (list, _) = self.contact_list().await?;
        let mut seen = HashSet::new();
        Ok(list
            .map(|e| e.tags.public_keys().filter(|pk| seen.insert(*pk)).collect())
            .unwrap_or_default())
    }

    /// The keys whose newest follow list (kind 3) names this player. It takes the place of the
    /// list the caller had, so every relay gets its time, and [`Followers::whole`] says whether
    /// they all answered. An error when none did. Calls made while another reads share one read
    /// that starts after them: a relay may have answered the one under way before they were made.
    pub async fn followers(&self) -> Result<Followers> {
        let started = self.follower_reads.load(Ordering::Acquire);
        let mut followed = self.followed.lock().await;
        if let Some((read, last)) = &followed.last
            && *read > started
        {
            return last.clone().ok_or(Error::NoAnswer);
        }
        let number = self.follower_reads.fetch_add(1, Ordering::AcqRel) + 1;
        let read = self.read_followers(&mut followed.keys).await;
        followed.last = Some((number, read.as_ref().ok().cloned()));
        read
    }

    async fn read_followers(&self, followed: &mut HashSet<PublicKey>) -> Result<Followers> {
        let me = self.public_key();
        let tagged = Filter::new()
            .kind(Kind::ContactList)
            .pubkey(me)
            .limit(FOLLOWERS_MAX);
        let tagged = self.query_all(tagged, ANSWER_BYTES_MAX).await;
        let mut whole = tagged.complete && !tagged.refused && tagged.most < FOLLOWERS_MAX;
        let (mut events, _) = some_of(tagged)?;
        let mut authors: HashSet<PublicKey> = events.iter().map(|e| e.pubkey).collect();
        authors.extend(followed.iter().copied());
        authors.remove(&me);
        if authors.is_empty() {
            return Ok(Followers {
                whole,
                ..Followers::default()
            });
        }
        // A relay can keep a stale list that still names a key after an unfollow, so each
        // author's newest list on any relay decides.
        let lists = Filter::new()
            .kind(Kind::ContactList)
            .authors(authors.iter().copied());
        let lists = self.query_all(lists, ANSWER_BYTES_MAX).await;
        whole &= lists.complete && !lists.refused;
        events.extend(some_of(lists)?.0);
        let seen: HashSet<PublicKey> = events.iter().map(|e| e.pubkey).collect();
        let keys = followers_in(me, events);
        let mut gone: Vec<PublicKey> = authors
            .into_iter()
            .filter(|pk| (whole || seen.contains(pk)) && !keys.contains(pk))
            .collect();
        gone.sort();
        followed.extend(keys.iter().copied());
        followed.retain(|pk| !gone.contains(pk));
        Ok(Followers { keys, gone, whole })
    }

    /// Who `pubkey` follows, by its newest follow list (kind 3). An error when no relay answered.
    pub async fn follows_of(&self, pubkey: PublicKey) -> Result<FollowList> {
        let filter = Filter::new().kind(Kind::ContactList).author(pubkey);
        let (events, _) = self.ask_some(filter, ANSWER_BYTES_MAX).await?;
        Ok(follow_list(pubkey, self.public_key(), events))
    }

    /// The followers of `pubkey` the relays know, those with the newest lists when there are more
    /// than [`PEOPLE_MAX`]. An error when no relay answered.
    pub async fn followers_of(&self, pubkey: PublicKey) -> Result<KeyList> {
        let tagged = Filter::new()
            .kind(Kind::ContactList)
            .pubkey(pubkey)
            .limit(PEOPLE_MAX);
        let (mut events, all) = self.ask_some(tagged, ANSWER_BYTES_MAX).await?;
        let more = !all || events.len() >= PEOPLE_MAX;
        events.sort_by_key(|e| std::cmp::Reverse(e.created_at));
        events.truncate(PEOPLE_MAX);
        let mut keys = self.still_following(pubkey, events).await?;
        keys.truncate(PEOPLE_MAX);
        Ok(KeyList { keys, more })
    }

    /// The authors of `events` whose newest follow list names `whom`, sorted.
    async fn still_following(
        &self,
        whom: PublicKey,
        mut events: Vec<Event>,
    ) -> Result<Vec<PublicKey>> {
        let authors: HashSet<PublicKey> = events
            .iter()
            .map(|e| e.pubkey)
            .filter(|pk| *pk != whom)
            .collect();
        if authors.is_empty() {
            return Ok(Vec::new());
        }
        // A relay can keep a stale list that still names a key after an unfollow, so each
        // author's newest list on any relay decides.
        let lists = Filter::new().kind(Kind::ContactList).authors(authors);
        events.extend(self.fetch(lists).await?);
        Ok(followers_in(whom, events))
    }

    /// Adds `pubkey` to the follow list, keeping everything else in it (other clients' tags
    /// and content). Refused when no relay answered, since the list could not be read.
    pub async fn follow(&self, pubkey: PublicKey) -> Result<()> {
        let (list, complete) = self.contact_list().await?;
        // the one whose answer is missing may have one, which this key alone would replace
        if list.is_none() && !complete {
            return Err(Error::ContactsUnavailable);
        }
        if list
            .as_ref()
            .is_some_and(|e| e.tags.public_keys().any(|pk| pk == pubkey))
        {
            return Ok(());
        }
        let (content, mut tags) = match &list {
            Some(e) => (e.content.clone(), e.tags.iter().cloned().collect()),
            None => (String::new(), Vec::new()),
        };
        tags.push(Tag::public_key(pubkey));
        self.publish_contacts(list.as_ref(), content, tags).await
    }

    /// Removes `pubkey` from the follow list, keeping everything else in it. Refused when no
    /// relay answered.
    pub async fn unfollow(&self, pubkey: PublicKey) -> Result<()> {
        let (Some(list), _) = self.contact_list().await? else {
            return Ok(());
        };
        let target = pubkey.to_hex();
        let tags: Vec<Tag> = list
            .tags
            .iter()
            .filter(|t| !(t.kind() == "p" && t.content() == Some(target.as_str())))
            .cloned()
            .collect();
        if tags.len() == list.tags.len() {
            return Ok(());
        }
        self.publish_contacts(Some(&list), list.content.clone(), tags)
            .await
    }

    async fn publish_contacts(
        &self,
        previous: Option<&Event>,
        content: String,
        tags: Vec<Tag>,
    ) -> Result<()> {
        // Relays keep the replaceable event with the later created_at, so two changes within
        // one second (or a list from a clock ahead of ours) would otherwise lose the new one.
        let now = Timestamp::now();
        let at = match previous {
            Some(p) if p.created_at >= now => p.created_at + 1,
            _ => now,
        };
        let event = EventBuilder::new(Kind::ContactList, content)
            .tags(tags)
            .custom_created_at(at)
            .finalize(&self.keys)?;
        self.publish(&event).await?;
        *self.contacts.lock().expect("contacts lock") = Some(event);
        Ok(())
    }

    /// The relays' newest list, unless the one we last published or saw is newer (relays can
    /// lag or miss it, and publishing from a stale list would drop follows). With no relay
    /// answering, "no list" can't be told from "couldn't ask", so that is an error. The bool is
    /// whether every relay that was asked gave all it has.
    async fn contact_list(&self) -> Result<(Option<Event>, bool)> {
        let me = self.public_key();
        let filter = Filter::new().kind(Kind::ContactList).author(me);
        // also when only shown: imported blocks are settled by it, and that is kept
        let answer = self.query_to_replace(filter, ANSWER_BYTES_MAX).await;
        let fetched = answer
            .events
            .into_iter()
            .filter(|e| e.kind == Kind::ContactList && e.pubkey == me && e.verify().is_ok())
            .max_by_key(rank);
        if !answer.answered && fetched.is_none() {
            return Err(Error::ContactsUnavailable);
        }
        let mut cached = self.contacts.lock().expect("contacts lock");
        let newest = match (cached.take(), fetched) {
            (Some(a), Some(b)) => Some(if rank(&a) >= rank(&b) { a } else { b }),
            (a, b) => a.or(b),
        };
        cached.clone_from(&newest);
        Ok((newest, answer.complete))
    }

    /// The mods published by `authors`, or by anyone when it is `None`: the newest listing of
    /// each, and the versions.
    pub async fn mod_catalog(
        &self,
        authors: Option<&[PublicKey]>,
    ) -> Result<(Vec<ModListing>, Vec<ModVersion>)> {
        if authors.is_some_and(<[_]>::is_empty) {
            return Ok((Vec::new(), Vec::new()));
        }
        let of = |kind| {
            let f = Filter::new()
                .kind(kind)
                .hashtag(MOD_TAG)
                .limit(MODS_FETCH_MAX);
            match authors {
                Some(a) => f.authors(a.iter().copied()),
                None => f,
            }
        };
        let ask = async |kind| match self.ask_some(of(kind), MODS_BYTES_MAX).await? {
            // of everyone's mods, those that came in time are better than none
            (events, answered) if answered || authors.is_none() => Ok(events),
            _ => Err(Error::NoAnswer),
        };
        let (listings, versions) =
            futures::try_join!(ask(mod_listing_kind()), ask(mod_version_kind()))?;
        let wanted = |pk: &PublicKey| authors.is_none_or(|a| a.contains(pk));
        let listings = ModListing::newest(
            listings
                .iter()
                .filter_map(ModListing::from_event)
                .filter(|l| wanted(&l.author)),
        );
        let mut versions: Vec<ModVersion> = versions
            .iter()
            .filter_map(ModVersion::from_event)
            .filter(|v| wanted(&v.author))
            .collect();
        let have: HashSet<EventId> = versions.iter().map(|v| v.id).collect();
        let missing: Vec<EventId> = listings
            .iter()
            .map(|l| l.version)
            .filter(|id| !have.contains(id))
            .collect();
        if !missing.is_empty() {
            let more = self
                .fetch(Filter::new().kind(mod_version_kind()).ids(missing))
                .await?;
            versions.extend(
                more.iter()
                    .filter_map(ModVersion::from_event)
                    .filter(|v| wanted(&v.author)),
            );
        }
        Ok((listings, versions))
    }

    /// Every version event with one of `digests`. Those by `first` are asked for on their own,
    /// so that a flood of events by others can't crowd them out.
    /// The bool is whether every connected relay said all it knows, so that a digest without a
    /// version is one they don't have.
    pub async fn mod_versions(
        &self,
        digests: &[Digest],
        first: &[PublicKey],
    ) -> Result<(Vec<ModVersion>, bool)> {
        if digests.is_empty() {
            return Ok((Vec::new(), true));
        }
        let any = Filter::new()
            .kind(mod_version_kind())
            .hashtag(MOD_TAG)
            .custom_tags(
                SingleLetterTag::LOWERCASE_X,
                digests.iter().map(Digest::to_string),
            )
            .limit(MODS_FETCH_MAX);
        let mut answer = self.query(any.clone(), MODS_BYTES_MAX).await;
        let mut complete = answer.complete && answer.events.len() < MODS_FETCH_MAX;
        if !first.is_empty() {
            let theirs = any.authors(first.iter().copied());
            let theirs = self.query(theirs, MODS_BYTES_MAX).await;
            complete &= theirs.complete;
            answer.answered |= theirs.answered;
            answer.events.extend(theirs.events);
        }
        if !answer.answered && answer.events.is_empty() {
            return Err(Error::NoAnswer);
        }
        let mut seen = HashSet::new();
        let versions = answer
            .events
            .iter()
            .filter(|e| seen.insert(e.id) && e.verify().is_ok())
            .filter_map(ModVersion::from_event)
            .filter(|v| digests.contains(&v.digest))
            .collect();
        Ok((versions, complete))
    }

    /// The Blossom servers (kind 10063, BUD-03) of each key that lists some.
    pub async fn blossom_servers(
        &self,
        authors: &[PublicKey],
    ) -> Result<HashMap<PublicKey, Vec<Url>>> {
        if authors.is_empty() {
            return Ok(HashMap::new());
        }
        let filter = Filter::new()
            .kind(Kind::BlossomServerList)
            .authors(authors.iter().copied());
        Ok(newest_by_author(self.fetch(filter).await?)
            .into_iter()
            .map(|(pubkey, event)| {
                let servers = event
                    .tags
                    .iter()
                    .filter(|t| t.kind() == "server")
                    .filter_map(|t| source_url(t.content()?))
                    .take(BLOSSOM_SERVERS_MAX)
                    .collect();
                (pubkey, servers)
            })
            .collect())
    }

    /// Publishes a version of a mod, then the listing that points at it.
    pub async fn publish_mod(&self, draft: &ModDraft) -> Result<()> {
        let filter = Filter::new()
            .kind(mod_listing_kind())
            .author(self.public_key())
            .identifier(draft.mod_id.as_str());
        let now = Timestamp::now();
        // relays keep the listing with the later created_at, as with the follow list
        let listed = self.query_to_replace(filter, ANSWER_BYTES_MAX).await;
        let listing_at = listed
            .events
            .iter()
            .filter(|e| e.verify().is_ok())
            .map(|e| e.created_at + 1)
            .fold(now, Ord::max);
        let (version, listing) = draft.to_events(&self.keys, now, listing_at)?;
        self.publish(&version).await?;
        self.publish(&listing).await
    }

    /// The version events with these ids.
    pub async fn versions_by_id(&self, ids: &[EventId]) -> Result<Vec<ModVersion>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let filter = Filter::new()
            .kind(mod_version_kind())
            .ids(ids.iter().copied());
        let (events, _) = self.ask_some(filter, MODS_BYTES_MAX).await?;
        let versions = events.iter().filter_map(ModVersion::from_event);
        Ok(versions.filter(|v| ids.contains(&v.id)).collect())
    }

    /// The listings of these mods, and every version their authors published of them.
    pub async fn mod_history(&self, mods: &[ModKey]) -> Result<(Vec<ModListing>, Vec<ModVersion>)> {
        if mods.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let of = |kind| {
            let authors: HashSet<PublicKey> = mods.iter().map(|m| m.author).collect();
            Filter::new()
                .kind(kind)
                .authors(authors)
                .limit(MODS_FETCH_MAX)
        };
        let listings = of(mod_listing_kind()).identifiers(mods.iter().map(|m| m.id.clone()));
        let versions = of(mod_version_kind()).custom_tags(
            SingleLetterTag::LOWERCASE_A,
            mods.iter().map(ModKey::address),
        );
        let ((listings, _), (versions, _)) = futures::try_join!(
            self.ask_some(listings, MODS_BYTES_MAX),
            self.ask_some(versions, MODS_BYTES_MAX)
        )?;
        let listings = listings.iter().filter_map(ModListing::from_event);
        let versions = versions.iter().filter_map(ModVersion::from_event);
        let asked = |author, id: &Option<String>| {
            mods.iter()
                .any(|m| m.author == author && Some(&m.id) == id.as_ref())
        };
        Ok((
            ModListing::newest(listings.filter(|l| mods.contains(&ModKey::from(l)))),
            versions.filter(|v| asked(v.author, &v.mod_id)).collect(),
        ))
    }

    /// The newest event of each mod pack by `authors`, or by anyone when it is `None`, those
    /// withdrawn included.
    pub async fn packs(&self, authors: Option<&[PublicKey]>) -> Result<Vec<PublishedPack>> {
        if authors.is_some_and(<[_]>::is_empty) {
            return Ok(Vec::new());
        }
        let any = Filter::new()
            .kind(pack_kind())
            .hashtag(PACK_TAG)
            .limit(MODS_FETCH_MAX);
        let filter = match authors {
            Some(a) => any.authors(a.iter().copied()),
            None => any,
        };
        let (events, answered) = self.ask_some(filter, MODS_BYTES_MAX).await?;
        if !answered && authors.is_some() {
            return Err(Error::NoAnswer);
        }
        let packs = events.iter().filter_map(PublishedPack::from_event);
        Ok(PublishedPack::newest(
            packs.filter(|p| authors.is_none_or(|a| a.contains(&p.author))),
        ))
    }

    /// The packs by `authors`, or by anyone when it is `None`, that say they are forks of `of`:
    /// the newest event of each, which may say so no more.
    pub async fn forks(
        &self,
        of: &PackKey,
        authors: Option<&[PublicKey]>,
    ) -> Result<Vec<PublishedPack>> {
        let any = Filter::new()
            .kind(pack_kind())
            .custom_tag(SingleLetterTag::LOWERCASE_A, of.to_string())
            .limit(MODS_FETCH_MAX);
        let filter = match authors {
            Some(a) => any.authors(a.iter().copied()),
            None => any,
        };
        let (events, _) = self.ask_some(filter, MODS_BYTES_MAX).await?;
        let mut keys: Vec<PackKey> = Vec::new();
        for p in events.iter().filter_map(PublishedPack::from_event) {
            if authors.is_none_or(|a| a.contains(&p.author)) && !keys.contains(&p.key()) {
                keys.push(p.key());
            }
        }
        // a withdrawal has no such tag, so a relay without it would bring the fork back
        self.packs_by_key(&keys).await
    }

    /// The newest event of each of these packs.
    pub async fn packs_by_key(&self, keys: &[PackKey]) -> Result<Vec<PublishedPack>> {
        let mut found = Vec::new();
        for some in keys.chunks(PACKS_ASKED_AT_ONCE) {
            let authors: HashSet<PublicKey> = some.iter().map(|k| k.author).collect();
            let filter = Filter::new()
                .kind(pack_kind())
                .authors(authors)
                .identifiers(some.iter().map(|k| k.id.clone()));
            let (events, _) = self.ask_some(filter, MODS_BYTES_MAX).await?;
            let packs = events.iter().filter_map(PublishedPack::from_event);
            found.extend(packs.filter(|p| some.contains(&p.key())));
        }
        Ok(PublishedPack::newest(found))
    }

    /// Publishes a pack over the one the player last published at `last`; as a new one, it fails
    /// when the relays have another by its id. Gives its `created_at`.
    pub async fn publish_pack(
        &self,
        id: &str,
        content: &PackContent,
        last: Option<u64>,
    ) -> Result<u64> {
        let there = self.own_pack(id).await?;
        if last.is_none() && there.as_ref().is_some_and(|p| p.content().is_some()) {
            return Err(Error::Protocol(format!(
                "you published another mod pack with the id {id}"
            )));
        }
        if there
            .as_ref()
            .is_some_and(|p| p.content().is_some() && Some(p.created_at) > last)
        {
            return Err(Error::Protocol(
                "you published a newer version from another computer. Update your copy first"
                    .into(),
            ));
        }
        let at = after(there, last);
        self.publish(&content.to_event(id, &self.keys, at)?).await?;
        Ok(at.as_secs())
    }

    /// Takes a published pack of the player's back.
    pub async fn withdraw_pack(&self, id: &str, last: Option<u64>) -> Result<()> {
        let at = after(self.own_pack(id).await?, last);
        self.publish(&withdrawal(id, &self.keys, at)?).await
    }

    async fn own_pack(&self, id: &str) -> Result<Option<PublishedPack>> {
        let me = self.public_key();
        let filter = Filter::new().kind(pack_kind()).author(me).identifier(id);
        let (events, _) = some_of(self.query_to_replace(filter, MODS_BYTES_MAX).await)?;
        let packs = events.iter().filter_map(PublishedPack::from_event);
        Ok(PublishedPack::newest(packs.filter(|p| p.author == me && p.id == id)).pop())
    }

    /// Everyone these players follow.
    pub async fn followed_by(&self, players: &[PublicKey]) -> Result<HashSet<PublicKey>> {
        if players.is_empty() {
            return Ok(HashSet::new());
        }
        let filter = Filter::new()
            .kind(Kind::ContactList)
            .authors(players.iter().copied());
        let (events, _) = self.ask_some(filter, ANSWER_BYTES_MAX).await?;
        let lists = newest_by_author(events.into_iter().filter(|e| players.contains(&e.pubkey)));
        Ok(lists
            .values()
            .flat_map(|e| e.tags.public_keys().take(CIRCLE_FOLLOWS_MAX))
            .collect())
    }

    /// What players say of these mods and mod packs. The marks by `first` are asked for on their own, so that a
    /// flood by strangers can't crowd them out.
    pub async fn mod_marks(&self, mods: &[Subject], first: &[PublicKey]) -> Result<Vec<ModMark>> {
        let first = &first[..first.len().min(MARKERS_ASKED)];
        let mut filters = Vec::new();
        for some in mods.chunks(MARKED_MODS) {
            let of = Filter::new().kind(mod_mark_kind()).custom_tags(
                SingleLetterTag::LOWERCASE_A,
                some.iter().map(Subject::address),
            );
            filters.push(of.clone());
            for authors in first.chunks(MARKS_PAGE) {
                filters.push(of.clone().authors(authors.iter().copied()));
            }
        }
        let answers = self.all_pages(filters).await;
        // some of the counts are better than none
        if !answers.is_empty() && answers.iter().all(Option::is_none) {
            return Err(Error::NoAnswer);
        }
        let events = answers.into_iter().flatten().flatten();
        let marks = events.filter_map(|e| ModMark::from_event(&e));
        Ok(ModMark::newest(marks.filter(|m| mods.contains(&m.of))))
    }

    async fn all_pages(&self, filters: Vec<Filter>) -> Vec<Option<Vec<Event>>> {
        futures::stream::iter(filters)
            .map(|f| self.pages(f))
            .buffer_unordered(MARK_QUESTIONS)
            .collect()
            .await
    }

    /// The events of `filter`, asking each relay for older ones until it has no more: how many it
    /// sends at once is up to the relay. `None` when no relay answered.
    async fn pages(&self, filter: Filter) -> Option<Vec<Event>> {
        self.settled().await;
        let relays = self.client.relays().await;
        let connected = relays
            .into_iter()
            .filter(|(_, r)| r.status().is_connected());
        let (answered, _) = watch::channel(false);
        let each = connected.map(|(url, _)| self.pages_of(url, filter.clone(), &answered));
        let answers: Vec<_> = futures::future::join_all(each).await;
        let answered = answers.iter().any(Option::is_some);
        answered.then(|| {
            answers
                .into_iter()
                .flatten()
                .flat_map(|p| p.events)
                .collect()
        })
    }

    async fn pages_of(
        &self,
        relay: RelayUrl,
        filter: Filter,
        answered: &watch::Sender<bool>,
    ) -> Option<Pages> {
        let mut complete = false;
        let mut out: HashMap<EventId, Event> = HashMap::new();
        let mut until = None;
        for page in 0..MARK_PAGES {
            let mut ask = filter.clone().limit(MARKS_PAGE);
            if let Some(t) = until {
                ask = ask.until(t);
            }
            let answer = self
                .query_at(Some(relay.clone()), ask, MODS_BYTES_MAX, false, answered)
                .await;
            if page == 0 && !answer.answered && answer.events.is_empty() {
                return None;
            }
            until = answer.events.iter().map(|e| e.created_at).min();
            let before = out.len();
            let good = answer.events.into_iter().filter(|e| e.verify().is_ok());
            out.extend(good.map(|e| (e.id, e)));
            if out.len() == before || !answer.answered {
                complete = answer.answered;
                break;
            }
        }
        Some(Pages {
            events: out.into_values().collect(),
            complete,
        })
    }

    /// Changes what the player says of a mod or a mod pack, and gives how it stands then. `known` is what the
    /// caller last heard. The new mark replaces the old one everywhere, so this fails when a relay
    /// that didn't answer could have one that nobody here knows of.
    pub async fn mark_mod(
        &self,
        of: &Subject,
        change: MarkChange,
        known: Option<ModMark>,
    ) -> Result<ModMark> {
        let me = self.public_key();
        let mut own = self.marks.lock().await;
        let filter = Filter::new()
            .kind(mod_mark_kind())
            .author(me)
            .identifier(of.address());
        let answer = self.query_to_replace(filter, ANSWER_BYTES_MAX).await;
        let theirs = answer.events.iter().filter(|e| e.verify().is_ok());
        let all: Vec<ModMark> = theirs
            .filter_map(ModMark::from_event)
            .chain(own.get(of).cloned())
            .chain(known)
            .filter(|m| m.by == me && m.of == *of)
            .collect();
        if all.is_empty() && !answer.complete {
            return Err(Error::NoAnswer);
        }
        // a download is never taken back, so it holds whichever relay has it
        let downloaded = all.iter().any(|m| m.downloaded);
        let old = ModMark::newest(all).pop();
        let old = old.unwrap_or_else(|| ModMark::none(me, of.clone()));
        let mut new = old.clone();
        new.downloaded = downloaded;
        new = new.with(change);
        if new != old {
            // relays keep the one with the later created_at, as with the follow list
            new.created_at = Timestamp::now().as_secs().max(old.created_at + 1);
            self.publish(&new.to_event(&self.keys)?).await?;
        }
        own.insert(of.clone(), new.clone());
        Ok(new)
    }

    /// The comments on a mod and the replies to them, at most [`COMMENTS_MAX`] and what those
    /// reply to: those by `first`, then the rest, the newest
    /// first in each. Those by `first` are asked for on their own, so that a flood by strangers
    /// can't crowd them out. An error when no relay answered.
    pub async fn mod_comments(&self, of: &Subject, first: &[PublicKey]) -> Result<CommentList> {
        let first = &first[..first.len().min(MARKERS_ASKED)];
        let any = Filter::new()
            .kind(Kind::Comment)
            .custom_tag(SingleLetterTag::UPPERCASE_A, of.address())
            .limit(COMMENTS_MAX);
        let theirs = first
            .chunks(MARKS_PAGE)
            .map(|some| any.clone().authors(some.iter().copied()));
        let asked = std::iter::once(any.clone())
            .chain(theirs)
            .map(|f| self.query(f, MODS_BYTES_MAX));
        let answers = futures::future::join_all(asked).await;
        if answers.iter().all(|a| !a.answered && a.events.is_empty()) {
            return Err(Error::NoAnswer);
        }
        let complete = answers.iter().all(|a| a.complete);
        let full = answers.iter().any(|a| a.most >= COMMENTS_MAX);
        let events = answers.iter().flat_map(|a| &a.events);
        let mut comments = comments_among(events, of);
        let known: HashSet<&PublicKey> = first.iter().collect();
        comments.sort_by_key(|c| {
            let newest = std::cmp::Reverse(c.created_at);
            (!known.contains(&c.by), newest, c.id)
        });
        let more = !complete || full || comments.len() > COMMENTS_MAX;
        let cut = comments.split_off(comments.len().min(COMMENTS_MAX));
        // someone in the circle may have replied to a stranger who was left out
        let missing = missing_parents(&comments);
        comments.extend(cut.into_iter().filter(|c| missing.contains(&c.id)));
        Ok(CommentList {
            comments,
            more,
            complete,
        })
    }

    /// What goes with these comments on a mod: the ones they reply to that aren't among them,
    /// those taken back, and the votes. Only what the relays answer with is there.
    pub async fn comment_details(
        &self,
        of: &Subject,
        comments: &[ModComment],
        first: &[PublicKey],
    ) -> CommentDetails {
        let first = &first[..first.len().min(MARKERS_ASKED)];
        let mut missing = missing_parents(comments);
        missing.truncate(COMMENTS_ASKED);
        let parents = if missing.is_empty() {
            Vec::new()
        } else {
            let asked = Filter::new()
                .kind(Kind::Comment)
                .ids(missing.iter().copied());
            let answer = self.query(asked, MODS_BYTES_MAX).await;
            let mut found = comments_among(&answer.events, of);
            found.retain(|c| missing.contains(&c.id));
            found
        };
        let all: Vec<&ModComment> = comments.iter().chain(&parents).collect();
        let (removed, votes) =
            futures::join!(self.removed_among(&all), self.comment_votes(&all, first));
        CommentDetails {
            parents,
            removed,
            votes,
        }
    }

    /// Those of these comments that their own author took back: a relay that missed the deletion
    /// still has the comment.
    async fn removed_among(&self, comments: &[&ModComment]) -> Vec<EventId> {
        let asked = comments.chunks(COMMENTS_ASKED).map(|some| {
            let f = Filter::new()
                .kind(Kind::EventDeletion)
                .authors(some.iter().map(|c| c.by))
                .events(some.iter().map(|c| c.id));
            self.query(f, MODS_BYTES_MAX)
        });
        let answers = futures::future::join_all(asked).await;
        let removals: Vec<&Event> = answers
            .iter()
            .flat_map(|a| &a.events)
            .filter(|e| e.verify().is_ok())
            .collect();
        let gone = comments
            .iter()
            .filter(|c| removals.iter().any(|e| removes(e, c)));
        gone.map(|c| c.id).collect()
    }

    async fn comment_votes(
        &self,
        comments: &[&ModComment],
        first: &[PublicKey],
    ) -> Vec<CommentVote> {
        let mut filters = Vec::new();
        for some in comments.chunks(COMMENTS_ASKED) {
            let on = Filter::new()
                .kind(mod_mark_kind())
                .identifiers(some.iter().map(|c| c.id.to_hex()));
            filters.push(on.clone());
            for authors in first.chunks(MARKS_PAGE) {
                filters.push(on.clone().authors(authors.iter().copied()));
            }
        }
        let ids: HashSet<EventId> = comments.iter().map(|c| c.id).collect();
        let answers = self.all_pages(filters).await;
        let events = answers.into_iter().flatten().flatten();
        let votes = events.filter_map(|e| CommentVote::from_event(&e));
        CommentVote::newest(votes.filter(|v| ids.contains(&v.on)))
    }

    /// Votes on a comment, or takes the vote back. `known` is the vote the caller last heard of.
    pub async fn vote_on_comment(
        &self,
        on: EventId,
        vote: Option<Vote>,
        known: Option<CommentVote>,
    ) -> Result<CommentVote> {
        let mut own = self.comment_votes.lock().await;
        let last = own.get(&on).copied().max(known.map(|v| v.created_at));
        // relays keep the one with the later created_at, as with the follow list
        let now = Timestamp::now().as_secs();
        let vote = CommentVote {
            by: self.public_key(),
            on,
            created_at: last.map_or(now, |t| now.max(t + 1)),
            vote,
        };
        self.publish(&vote.to_event(&self.keys)?).await?;
        own.insert(on, vote.created_at);
        Ok(vote)
    }

    /// Publishes a comment on a mod, or a reply to `parent`.
    pub async fn comment_on_mod(
        &self,
        of: &Subject,
        parent: Option<&ModComment>,
        text: &str,
    ) -> Result<ModComment> {
        let event = ModComment::to_event(of, parent, text, &self.keys, Timestamp::now())?;
        self.publish(&event).await?;
        ModComment::from_event(&event).ok_or_else(|| Error::Protocol("not a comment".into()))
    }

    /// Asks the relays to delete a comment of the player's.
    pub async fn remove_comment(&self, id: EventId) -> Result<()> {
        self.publish(&removal(id, &self.keys)?).await
    }

    /// For what is read to replace something: the profile, the follows, the note of having opened
    /// the lobby, a mark, a published pack or mod listing. A relay that ends early is one whose answer is missing
    /// from what is written back, so this is left simple: it asks every relay and waits for each
    /// one's EOSE up to [`FETCH_TIMEOUT`], giving it up only when it closes the question for
    /// something other than a login. Not for a silent one, a dropped one or a failed login. Of
    /// one that sends over `max` bytes no more is kept, and each event is kept once.
    async fn query_to_replace(&self, filter: Filter, max: usize) -> Answer {
        self.settled().await;
        let id = SubscriptionId::generate();
        // Listen before subscribing so nothing sent in between is missed.
        let mut notifications = self.client.notifications();
        // not the sdk's auto-close: `unsubscribe` leaves such a subscription running
        let _guard = Unsubscribe {
            client: self.client.clone(),
            id: id.clone(),
        };
        for (url, r) in self.client.relays().await {
            if r.status().is_connected() {
                self.heard.asked(&url, r.stats().success());
            }
        }
        let (mut waiting, refused): (HashSet<RelayUrl>, bool) =
            match self.client.subscribe(filter).with_id(id.clone()).await {
                Ok(output) => (
                    output.success.into_keys().collect(),
                    !output.failed.is_empty(),
                ),
                Err(_) => (HashSet::new(), true),
            };
        let mut answer = Answer {
            events: Vec::new(),
            answered: false,
            complete: !waiting.is_empty(),
            refused,
            most: 0,
        };
        let mut received = Received::default();
        // those that have sent over `max`, of which no more is kept
        let mut over: HashSet<RelayUrl> = HashSet::new();
        let _ = tokio::time::timeout(FETCH_TIMEOUT, async {
            while !waiting.is_empty() {
                let Some(n) = notifications.next().await else {
                    break;
                };
                let ClientNotification::Message { relay_url, message } = n else {
                    continue;
                };
                match *message {
                    RelayMessage::Event {
                        subscription_id,
                        event,
                    } if *subscription_id == id && waiting.contains(&relay_url) => {
                        // still waited for: only its EOSE says that it has had its say
                        if !over.contains(&relay_url)
                            && !received.take(&relay_url, event.into_owned(), max)
                        {
                            answer.answered = true;
                            answer.complete = false;
                            over.insert(relay_url);
                        }
                    }
                    RelayMessage::EndOfStoredEvents(subscription_id) if *subscription_id == id => {
                        answer.answered = true;
                        waiting.remove(&relay_url);
                    }
                    // the sdk subscribes again once it has authenticated
                    RelayMessage::Closed {
                        subscription_id,
                        message,
                    } if *subscription_id == id && !message.contains("auth-required") => {
                        answer.complete = false;
                        waiting.remove(&relay_url);
                    }
                    _ => {}
                }
            }
        })
        .await;
        answer.complete &= waiting.is_empty();
        answer.most = received.most();
        answer.events = received.events;
        answer
    }

    /// For what is only shown. Asks every connected relay once, waiting for each one's EOSE up to [`FETCH_TIMEOUT`], or
    /// until it drops or has sent over `max` bytes. Relays send the newest events first.
    ///
    /// Once one has answered, those that are down or silent are waited for only
    /// [`SILENT_GRACE`] more.
    async fn query(&self, filter: Filter, max: usize) -> Answer {
        let (answered, _) = watch::channel(false);
        self.query_at(None, filter, max, false, &answered).await
    }

    /// [`Self::query`] that gives no silent relay up early, for the followers, whose list takes
    /// the place of the one on screen.
    async fn query_all(&self, filter: Filter, max: usize) -> Answer {
        let (answered, _) = watch::channel(false);
        self.query_at(None, filter, max, true, &answered).await
    }

    /// Asks `only` that relay, or all of them. `answered` is shared by the questions that are
    /// asked beside one another, and says whether any relay has answered one of them.
    async fn query_at(
        &self,
        only: Option<RelayUrl>,
        filter: Filter,
        max: usize,
        all: bool,
        answered: &watch::Sender<bool>,
    ) -> Answer {
        self.settled().await;
        let id = SubscriptionId::generate();
        // not the sdk's auto-close: `unsubscribe` leaves such a subscription running
        let guard = Unsubscribe {
            client: self.client.clone(),
            id: id.clone(),
        };
        let relays = self.client.relays().await;
        // Listen before subscribing so nothing sent in between is missed. Each relay's own
        // stream has what it said, its status and how its login went, in the order they came.
        let mut notifications = select_all(
            relays
                .iter()
                .filter(|(url, _)| only.as_ref().is_none_or(|o| o == *url))
                .map(|(url, r)| {
                    let url = url.clone();
                    r.notifications().map(move |n| (url.clone(), n))
                }),
        );
        // before the question goes, so that a quick answer can't come first
        for (url, r) in &relays {
            if only.as_ref().is_none_or(|o| o == url) && r.status().is_connected() {
                self.heard.asked(url, r.stats().success());
            }
        }
        let target: ReqTarget = match only {
            Some(url) => ReqTarget::single(url, [filter]),
            None => filter.into(),
        };
        let (mut waiting, refused): (HashSet<RelayUrl>, bool) =
            match self.client.subscribe(target).with_id(id.clone()).await {
                Ok(output) => (
                    output.success.into_keys().collect(),
                    !output.failed.is_empty(),
                ),
                Err(_) => (HashSet::new(), true),
            };
        let down_or_silent = |url: &RelayUrl| {
            relays.get(url).is_some_and(|r| {
                r.status() == RelayStatus::Disconnected
                    || self
                        .heard
                        .is_silent(url, r.stats().success(), FETCH_TIMEOUT)
            })
        };
        let mut another = answered.subscribe();
        let deadline = tokio::time::Instant::now() + FETCH_TIMEOUT;
        let mut give_up = None;
        let mut answer = Answer {
            events: Vec::new(),
            answered: false,
            complete: !waiting.is_empty(),
            refused,
            most: 0,
        };
        let mut received = Received::default();
        // those that closed the question until the player has logged in
        let mut wants_login: HashSet<RelayUrl> = HashSet::new();
        while !waiting.is_empty() {
            // decided anew each time round: a relay that has said something isn't silent
            let quiet = !all && *another.borrow_and_update() && waiting.iter().all(down_or_silent);
            give_up = quiet
                .then(|| give_up.unwrap_or_else(|| tokio::time::Instant::now() + SILENT_GRACE));
            let until = give_up.map_or(deadline, |t| t.min(deadline));
            let next = tokio::select! {
                next = tokio::time::timeout_at(until, notifications.next()) => next,
                Ok(()) = another.changed() => continue,
            };
            let Ok(Some((relay_url, n))) = next else {
                break;
            };
            // the cases in which the sdk's own fetch stops waiting for a relay, besides what
            // it sends about the question
            let message = match n {
                RelayNotification::Message { message } => message,
                RelayNotification::RelayStatus { status } => {
                    if matches!(
                        status,
                        RelayStatus::Disconnected
                            | RelayStatus::Terminated
                            | RelayStatus::Banned
                            | RelayStatus::Sleeping
                            | RelayStatus::Shutdown
                    ) {
                        answer.complete &= !waiting.remove(&relay_url);
                    }
                    continue;
                }
                // many answer without one: only a question it closed for the login is lost
                RelayNotification::AuthenticationFailed => {
                    self.heard.login(&relay_url, false);
                    if wants_login.contains(&relay_url) {
                        answer.complete &= !waiting.remove(&relay_url);
                    }
                    continue;
                }
                _ => continue,
            };
            // the listener that lives with the client may not have got to it yet
            self.heard.from(&relay_url);
            if !about(&message, &id) || !waiting.contains(&relay_url) {
                continue;
            }
            match *message {
                RelayMessage::Event { event, .. } => {
                    if !received.take(&relay_url, event.into_owned(), max) {
                        answer.complete = false;
                        waiting.remove(&relay_url);
                        answered.send_replace(true);
                        answer.answered = true;
                        if let Ok(Some(relay)) = self.client.relay(&relay_url).await {
                            let _ = relay.unsubscribe(&id).await;
                        }
                    }
                }
                RelayMessage::EndOfStoredEvents(_) => {
                    answered.send_replace(true);
                    answer.answered = true;
                    waiting.remove(&relay_url);
                }
                // the sdk subscribes again once it has logged in, unless it couldn't
                RelayMessage::Closed { message, .. } => {
                    let for_login = MachineReadablePrefix::parse(&message)
                        == Some(MachineReadablePrefix::AuthRequired);
                    if for_login && !self.heard.refused_login(&relay_url) {
                        wants_login.insert(relay_url);
                    } else {
                        answer.complete = false;
                        waiting.remove(&relay_url);
                    }
                }
                _ => {}
            }
        }
        answer.complete &= waiting.is_empty();
        answer.most = received.most();
        answer.events = received.events;
        // one that answers late is heard only while the question is open
        if give_up.is_some() && self.heard.keep_open(&waiting, deadline) {
            tokio::spawn(async move {
                tokio::time::sleep_until(deadline).await;
                drop(guard);
            });
        }
        answer
    }

    /// `fetch`, but an error when no relay answered, so that an empty list means there are none.
    /// The bool is whether a relay finished its answer. For `max` see [`Self::query`].
    async fn ask_some(&self, filter: Filter, max: usize) -> Result<(Vec<Event>, bool)> {
        some_of(self.query(filter, max).await)
    }

    /// What the relays have, which may be nothing when none answered.
    async fn fetch(&self, filter: Filter) -> Result<Vec<Event>> {
        let answer = self.query(filter, ANSWER_BYTES_MAX).await;
        Ok(valid(answer.events))
    }

    /// Returns as soon as one relay has taken the event. The others are still being sent it,
    /// also those that are slow to connect or to answer.
    async fn publish(&self, event: &Event) -> Result<()> {
        // with none connected yet, the time a relay has to take it shouldn't start
        if !self.relays().await.iter().any(|r| r.connected) {
            self.settled().await;
        }
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        for (url, relay) in self.client.relays().await {
            let (tell, event) = (tell.clone(), event.clone());
            let sending = self.sending.clone();
            sending.send_modify(|left| *left += 1);
            tokio::spawn(async move {
                let sent = relay.send_event(&event).await.map(drop);
                sending.send_modify(|left| *left -= 1);
                let _ = tell.send(sent.map_err(|why| format!("{url}: {why}")));
            });
        }
        drop(tell);
        let mut reasons = Vec::new();
        while let Some(sent) = told.recv().await {
            match sent {
                Ok(()) => return Ok(()),
                Err(why) => reasons.push(why),
            }
        }
        Err(Error::NotPublished(if reasons.is_empty() {
            "no relay connected".into()
        } else {
            reasons.sort();
            reasons.join("; ")
        }))
    }

    fn updates<T, F>(&self, filter: Filter, mut parse: F) -> Updates<T>
    where
        T: Send + 'static,
        F: FnMut(Event) -> Option<T> + Send + 'static,
    {
        let id = SubscriptionId::generate();
        let client = self.client.clone();
        let sub_id = id.clone();
        let first_filter = filter.clone();
        let notifications = futures::stream::once(async move {
            // Listen before subscribing so nothing sent in between is missed.
            let notifications = client.notifications();
            match client.subscribe(first_filter).with_id(sub_id).await {
                Ok(_) => notifications,
                Err(_) => Box::pin(futures::stream::empty()),
            }
        })
        .flatten();
        let mut seen = Seen::default();
        let mut auth_retries: HashMap<RelayUrl, u32> = HashMap::new();
        let wanted = id.clone();
        let client = self.client.clone();
        // `Message` notifications, not `Event`: the sdk sends `Event` only the first time
        // the client sees an event, so a second stream would miss stored listings.
        let stream = notifications.filter_map(move |n| {
            let item = match n {
                ClientNotification::Message { relay_url, message } => match *message {
                    RelayMessage::Event {
                        subscription_id,
                        event,
                    } if *subscription_id == wanted && seen.insert(event.id) => {
                        parse(event.into_owned())
                    }
                    RelayMessage::Closed {
                        subscription_id,
                        message,
                    } if *subscription_id == wanted && message.contains("auth-required") => {
                        let tries = auth_retries.entry(relay_url.clone()).or_default();
                        if *tries < AUTH_RETRIES {
                            *tries += 1;
                            let delay = AUTH_RETRY_DELAY * *tries;
                            tokio::spawn(resubscribe(
                                client.clone(),
                                relay_url,
                                filter.clone(),
                                wanted.clone(),
                                delay,
                            ));
                        }
                        None
                    }
                    _ => None,
                },
                _ => None,
            };
            futures::future::ready(item)
        });
        Updates {
            inner: Box::pin(stream),
            _guard: Unsubscribe {
                client: self.client.clone(),
                id,
            },
        }
    }
}

/// The direct message in a wrap. One from a clock ahead of ours counts as written now, since it
/// would else stay the newest of its conversation.
fn readable_dm(keys: &Keys, event: &Event) -> Option<Dm> {
    let mut dm = Dm::unwrap(keys, event).ok()??;
    dm.at = dm.at.min(Timestamp::now().as_secs());
    Some(dm)
}

/// The events a question brought in, each once.
#[derive(Default)]
struct Received {
    events: Vec<Event>,
    ids: HashSet<EventId>,
    /// What each relay has sent: bytes and events, repeats included.
    sent: HashMap<RelayUrl, (usize, usize)>,
}

impl Received {
    /// `false` once the relay has sent more than `max` bytes, so that one that goes on can't
    /// fill the memory. The sdk has checked the id and signature of each event.
    fn take(&mut self, from: &RelayUrl, event: Event, max: usize) -> bool {
        let sent = self.sent.entry(from.clone()).or_default();
        sent.0 += EVENT_BYTES + text_size(&event);
        sent.1 += 1;
        let more = sent.0 <= max;
        if self.ids.insert(event.id) {
            self.events.push(event);
        }
        more
    }

    /// The most events one relay sent.
    fn most(&self) -> usize {
        self.sent.values().map(|s| s.1).max().unwrap_or(0)
    }
}

/// What [`LobbyClient::pages_of`] got from one relay.
struct Pages {
    events: Vec<Event>,
    /// The relay had no more.
    complete: bool,
}

/// What one [`LobbyClient::query`] got back.
struct Answer {
    events: Vec<Event>,
    /// At least one relay sent EOSE, so an empty `events` means there was nothing to find.
    answered: bool,
    /// Every relay that was asked sent all it has.
    complete: bool,
    /// The question didn't get to some relay.
    refused: bool,
    /// The most events one relay sent.
    most: usize,
}

/// Whether a relay's message is about the subscription `id`.
fn about(message: &RelayMessage, id: &SubscriptionId) -> bool {
    match message {
        RelayMessage::Event {
            subscription_id, ..
        }
        | RelayMessage::Closed {
            subscription_id, ..
        }
        | RelayMessage::EndOfStoredEvents(subscription_id) => **subscription_id == *id,
        _ => false,
    }
}

/// The events that are signed as they say, each once.
fn valid(mut events: Vec<Event>) -> Vec<Event> {
    let mut seen = HashSet::new();
    events.retain(|e| seen.insert(e.id) && e.verify().is_ok());
    events
}

/// The events of an answer, or an error when there is none to tell that there are none.
fn some_of(answer: Answer) -> Result<(Vec<Event>, bool)> {
    let events = valid(answer.events);
    if !answer.answered && events.is_empty() {
        return Err(Error::NoAnswer);
    }
    Ok((events, answer.answered))
}

/// The comments on `of` among `events`, each once.
fn comments_among<'a>(
    events: impl IntoIterator<Item = &'a Event>,
    of: &Subject,
) -> Vec<ModComment> {
    let latest = Timestamp::now().as_secs() + CLOCK_SKEW;
    let mut seen = HashSet::new();
    events
        .into_iter()
        .filter(|e| seen.insert(e.id) && e.verify().is_ok())
        .filter_map(ModComment::from_event)
        .filter(|c| c.of == *of && c.created_at <= latest)
        .collect()
}

/// What these comments reply to that isn't among them.
fn missing_parents(comments: &[ModComment]) -> Vec<EventId> {
    let mut seen: HashSet<EventId> = comments.iter().map(|c| c.id).collect();
    let parents = comments.iter().filter_map(|c| c.parent);
    parents.filter(|id| seen.insert(*id)).collect()
}

/// About how many bytes an event takes to send.
const PACKS_ASKED_AT_ONCE: usize = 100;

/// When to date the next event of a pack: relays keep the one with the later `created_at`.
fn after(there: Option<PublishedPack>, last: Option<u64>) -> Timestamp {
    let newest = there.map(|p| p.created_at).max(last);
    let next = newest.map_or(0, |t| t + 1);
    Timestamp::now().max(Timestamp::from(next))
}

fn text_size(event: &Event) -> usize {
    let tags = event.tags.iter().flat_map(|t| t.as_slice());
    event.content.len() + tags.map(String::len).sum::<usize>()
}

/// Which of two events that replace one another counts, whichever came first: the later, and of
/// two from the same second the one with the lower id (NIP-01).
fn rank(e: &Event) -> (Timestamp, std::cmp::Reverse<EventId>) {
    (e.created_at, std::cmp::Reverse(e.id))
}

fn newest_by_author(events: impl IntoIterator<Item = Event>) -> HashMap<PublicKey, Event> {
    let mut newest: HashMap<PublicKey, Event> = HashMap::new();
    for event in events {
        match newest.get(&event.pubkey) {
            Some(old) if rank(old) >= rank(&event) => {}
            _ => {
                newest.insert(event.pubkey, event);
            }
        }
    }
    newest
}

/// What the newest kind 3 of `author` among `events` says, without `author` itself.
fn follow_list(
    author: PublicKey,
    me: PublicKey,
    events: impl IntoIterator<Item = Event>,
) -> FollowList {
    let of_author = |e: &Event| e.kind == Kind::ContactList && e.pubkey == author;
    let newest = newest_by_author(events.into_iter().filter(of_author)).remove(&author);
    let mut seen = HashSet::from([author]);
    let mut keys: Vec<PublicKey> = newest
        .iter()
        .flat_map(|e| e.tags.public_keys())
        .filter(|pk| seen.insert(*pk))
        .collect();
    let more = keys.len() > PEOPLE_MAX;
    let names_me = keys.contains(&me);
    keys.truncate(PEOPLE_MAX);
    FollowList {
        people: KeyList { keys, more },
        names_me,
    }
}

/// The authors, other than `me`, whose newest kind 3 among `events` names `me`, sorted.
fn followers_in(me: PublicKey, events: impl IntoIterator<Item = Event>) -> Vec<PublicKey> {
    let mut followers: Vec<PublicKey> = newest_by_author(
        events
            .into_iter()
            .filter(|e| e.kind == Kind::ContactList && e.pubkey != me),
    )
    .into_values()
    .filter(|e| e.tags.public_keys().any(|pk| pk == me))
    .map(|e| e.pubkey)
    .collect();
    followers.sort();
    followers
}

// strfry closes with "ERROR: auth-required: …", which nostr-sdk reads as a final error and
// drops the subscription instead of resubscribing once it has authenticated.
async fn resubscribe(
    client: Client,
    relay: RelayUrl,
    filter: Filter,
    id: SubscriptionId,
    delay: Duration,
) {
    tokio::time::sleep(delay).await;
    let _ = client
        .subscribe(ReqTarget::single(relay, [filter]))
        .with_id(id)
        .await;
}

/// A stream of updates from a relay subscription. Ends when the client shuts down;
/// dropping it closes the subscription. `next()` is cancel-safe.
pub struct Updates<T> {
    inner: Pin<Box<dyn Stream<Item = T> + Send>>,
    _guard: Unsubscribe,
}

impl<T> Stream for Updates<T> {
    type Item = T;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl<T> std::fmt::Debug for Updates<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updates").finish_non_exhaustive()
    }
}

struct Unsubscribe {
    client: Client,
    id: SubscriptionId,
}

impl Drop for Unsubscribe {
    fn drop(&mut self) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let client = self.client.clone();
            let id = self.id.clone();
            handle.spawn(async move {
                let _ = client.unsubscribe(&id).await;
            });
        }
    }
}

#[derive(Default)]
struct Seen {
    set: HashSet<EventId>,
    order: VecDeque<EventId>,
}

impl Seen {
    fn insert(&mut self, id: EventId) -> bool {
        if !self.set.insert(id) {
            return false;
        }
        self.order.push_back(id);
        if self.order.len() > SEEN_MAX
            && let Some(old) = self.order.pop_front()
        {
            self.set.remove(&old);
        }
        true
    }
}

/// A listing being kept alive. Cheap to clone; when the last clone drops, republishing
/// stops (the listing then expires on its own).
#[derive(Clone, Debug)]
pub struct HostedListing {
    inner: Arc<HostedInner>,
}

#[derive(Debug)]
struct HostedInner {
    client: LobbyClient,
    game: String,
    content: Arc<Mutex<ListingContent>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for HostedInner {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HostedListing {
    pub fn game(&self) -> &str {
        &self.inner.game
    }

    pub fn content(&self) -> ListingContent {
        self.inner.content.lock().expect("listing lock").clone()
    }

    /// Replaces the listing and publishes it now.
    pub async fn update(&self, content: ListingContent) -> Result<()> {
        self.publish_changed(|c| *c = content).await
    }

    /// Stops republishing and publishes the listing as closed.
    pub async fn close(&self) -> Result<()> {
        self.inner.task.abort();
        self.publish_changed(|c| c.state = ListingState::Closed)
            .await
    }

    async fn publish_changed(&self, change: impl FnOnce(&mut ListingContent)) -> Result<()> {
        let inner = &self.inner;
        let event = inner
            .client
            .change_listing(&inner.game, &inner.content, |c| {
                change(c);
                true
            })?;
        match event {
            Some(event) => inner.client.publish(&event).await,
            None => Ok(()),
        }
    }
}

async fn republish(client: LobbyClient, game: String, content: Arc<Mutex<ListingContent>>) {
    let mut ticks = tokio::time::interval(LISTING_REPUBLISH);
    ticks.tick().await;
    loop {
        ticks.tick().await;
        let open = client.change_listing(&game, &content, |c| c.state == ListingState::Open);
        if let Ok(Some(event)) = open {
            let _ = client.publish(&event).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::{Admit, Room, RoomSetup};

    fn contacts(author: &Keys, follows: &[PublicKey], at: u64) -> Event {
        EventBuilder::new(Kind::ContactList, "")
            .tags(follows.iter().map(|pk| Tag::public_key(*pk)))
            .custom_created_at(Timestamp::from(at))
            .finalize(author)
            .unwrap()
    }

    #[tokio::test]
    async fn what_a_listing_says_stays_locked_until_it_has_its_date() {
        let dir = tempfile::tempdir().unwrap();
        let me = Identity::load_or_create(dir.path()).unwrap();
        let client = LobbyClient::connect(&me, &["ws://127.0.0.1:1".to_string()])
            .await
            .unwrap();
        let room = Room::new(
            me.public_key(),
            "h",
            RoomSetup {
                game: "0123456789abcdef".into(),
                title: "t".into(),
                map: "m".into(),
                commander_death: true,
                mods: Vec::new(),
                btm: "b".into(),
                seats: 2,
                invite: "i".into(),
                admit: Admit::Everyone,
            },
        )
        .unwrap();
        let shared = Arc::new(Mutex::new(room.listing()));
        // while the date can't be taken, a close must not get in between
        let dates = client.listed.lock().unwrap();
        let republish = std::thread::spawn({
            let (client, shared) = (client.clone(), shared.clone());
            move || client.change_listing("0123456789abcdef", &shared, |_| true)
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(shared.try_lock().is_err());
        drop(dates);
        assert!(republish.join().unwrap().unwrap().is_some());
    }

    #[test]
    fn of_two_from_the_same_second_the_lower_id_counts_in_either_order() {
        let keys = Keys::generate();
        let [a, b] = ["a", "b"].map(|text| {
            EventBuilder::new(Kind::Metadata, text)
                .custom_created_at(Timestamp::from(7))
                .finalize(&keys)
                .unwrap()
        });
        let lower = if a.id < b.id { a.id } else { b.id };
        for events in [[a.clone(), b.clone()], [b, a]] {
            assert_eq!(events.iter().cloned().max_by_key(rank).unwrap().id, lower);
            assert_eq!(newest_by_author(events)[&keys.public_key()].id, lower);
        }
    }

    #[test]
    fn a_repeated_event_is_kept_once_and_counts_toward_what_a_relay_may_send() {
        let note = EventBuilder::new(Kind::TextNote, "n")
            .finalize(&Keys::generate())
            .unwrap();
        let [a, b] = ["ws://127.0.0.1:1", "ws://127.0.0.1:2"].map(|u| RelayUrl::parse(u).unwrap());
        let mut received = Received::default();
        let max = 3 * (EVENT_BYTES + 1);
        for _ in 0..3 {
            assert!(received.take(&a, note.clone(), max));
        }
        assert!(!received.take(&a, note.clone(), max), "too much");
        assert!(
            received.take(&b, note.clone(), max),
            "another relay's own share"
        );
        assert_eq!(received.events, [note]);
        assert_eq!(received.most(), 4);
    }

    #[test]
    fn a_follow_list_is_the_newest_deduplicated_and_cut() {
        let author = Keys::generate();
        let ak = author.public_key();
        let me = Keys::generate().public_key();
        let other = Keys::generate().public_key();
        let events = vec![
            contacts(&author, &[me], 100),
            contacts(&author, &[other, ak, other], 200),
            contacts(&Keys::generate(), &[me], 300),
        ];
        let list = follow_list(ak, me, events);
        assert_eq!(list.people.keys, [other]);
        assert!(!list.people.more && !list.names_me);

        let mut many: Vec<PublicKey> = (0..PEOPLE_MAX)
            .map(|_| Keys::generate().public_key())
            .collect();
        let full = follow_list(ak, me, [contacts(&author, &many, 1)]);
        assert_eq!(full.people.keys, many);
        assert!(!full.people.more);
        many.push(me);
        let cut = follow_list(ak, me, [contacts(&author, &many, 1)]);
        assert_eq!(cut.people.keys, many[..PEOPLE_MAX]);
        assert!(cut.people.more);
        assert!(cut.names_me, "also past the cut");

        assert_eq!(follow_list(ak, me, []), FollowList::default());
    }

    #[test]
    fn only_the_newest_list_of_each_author_counts() {
        let me = Keys::generate();
        let mk = me.public_key();
        let other = Keys::generate().public_key();
        let stays = Keys::generate();
        let left = Keys::generate();
        let events = vec![
            contacts(&stays, &[other, mk], 100),
            contacts(&left, &[mk], 100),
            contacts(&left, &[other], 200),
            contacts(&stays, &[mk], 50),
            contacts(&me, &[mk], 100),
        ];
        assert_eq!(followers_in(mk, events), vec![stays.public_key()]);

        let a = Keys::generate();
        let b = Keys::generate();
        let mut want = vec![a.public_key(), b.public_key()];
        want.sort();
        let events = vec![contacts(&b, &[mk], 1), contacts(&a, &[mk], 1)];
        assert_eq!(followers_in(mk, events), want);
    }
}
