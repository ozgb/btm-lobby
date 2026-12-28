//! Direct messages (docs/DESIGN.md 2.6).

use std::collections::{HashMap, HashSet};

use lobby_core::dm::{DM_MAX, Dm};
use lobby_core::{EventId, PublicKey};

use super::{BtmState, Connection, Effect, Lobby, Page, RelayState};
use crate::dm_read::ReadIds;
use lobby_core::settings::News;

/// The most messages kept of one conversation, the newest.
pub const TALK_MAX: usize = 200;
/// The most conversations kept.
pub const TALKS_MAX: usize = 100;
/// The same until it is known whom the player follows.
const UNSORTED_MAX: usize = 1000;
/// While the relays still send what they kept, only a message at most this old, in seconds, asks for
/// attention.
const FRESH: u64 = 120;

/// Work for the outside world about direct messages.
#[derive(Debug)]
pub enum DmEffect {
    /// Reads which messages are read; answered by `DmMsg::Read`.
    LoadRead,
    MarkRead(PublicKey, Vec<EventId>),
    /// Asks the relay connection of this generation for older messages; answered by `DmMsg::History`.
    History(u64),
    /// Answered by `DmMsg::Sent`.
    Send(Dm),
}

#[derive(Debug, Clone)]
pub enum DmMsg {
    /// Opens the conversation with a player, from any page that shows one.
    Open(PublicKey),
    /// Back to the list of conversations.
    Close,
    /// Lists the requests, or the other conversations.
    ShowRequests(bool),
    Input(String),
    Send,
    /// Sends a message of the open conversation again.
    Retry(EventId),
    /// Asks the relays for older messages again.
    Reload,
    /// Lists the conversations begun by those who never opened the lobby, or folds them away.
    ShowOutsiders(bool),

    Read(ReadIds),
    Arrived(Dm),
    History {
        generation: u64,
        /// With whether every relay gave all it has.
        result: Result<(Vec<Dm>, bool), String>,
    },
    Sent {
        peer: PublicKey,
        id: EventId,
        /// Whether a relay keeps the player's own copy.
        result: Result<bool, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// On a relay.
    Done,
    Sending,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmLine {
    pub dm: Dm,
    pub delivery: Delivery,
}

/// A conversation as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TalkRow {
    pub peer: PublicKey,
    pub label: String,
    pub last: Dm,
    pub unread: usize,
}

#[derive(Debug, Default)]
pub(super) struct Dms {
    /// Each with at least one message, oldest first.
    talks: HashMap<PublicKey, Vec<DmLine>>,
    open: Option<PublicKey>,
    /// The requests are listed, not the other conversations.
    requests: bool,
    drafts: HashMap<PublicKey, String>,
    read: HashMap<PublicKey, HashSet<EventId>>,
    /// Those the player has written to, also when that message is no longer kept.
    written: HashSet<PublicKey>,
    /// Those whose profile this connection was asked for.
    named: HashSet<PublicKey>,
    pub(super) follows_known: bool,
    pub(super) followers_known: bool,
    /// Those whose fresh message asked for no attention, but who may turn out to be friends.
    unsure: HashSet<PublicKey>,
    /// The relays are being asked for older messages.
    asking: bool,
    /// A relay came back meanwhile.
    ask_again: bool,
    /// The answer they are working on may lack what was dropped.
    outdated: bool,
    /// They have answered, so what comes now is new.
    caught_up: bool,
    /// Why older messages may be missing.
    history_failed: Option<String>,
    show_outsiders: bool,
}

impl Dms {
    /// Whether the message is new here.
    fn insert(&mut self, peer: PublicKey, dm: Dm, delivery: Delivery) -> bool {
        if dm.to == peer {
            self.written.insert(peer);
        }
        let talk = self.talks.entry(peer).or_default();
        if let Some(line) = talk.iter_mut().find(|l| l.dm.id == dm.id) {
            // the own copy is only sent once a relay has the message
            line.delivery = Delivery::Done;
            return false;
        }
        let at = talk.partition_point(|l| (l.dm.at, l.dm.id) < (dm.at, dm.id));
        talk.insert(at, DmLine { dm, delivery });
        if talk.len() > TALK_MAX {
            talk.remove(0);
            return at > 0;
        }
        true
    }

    fn line(&mut self, peer: &PublicKey, id: EventId) -> Option<&mut DmLine> {
        let talk = self.talks.get_mut(peer)?;
        talk.iter_mut().find(|l| l.dm.id == id)
    }

    /// By id and not by time: one that was sent again, or comes from a clock behind, sorts before
    /// what the player has read.
    fn unread(&self, peer: &PublicKey) -> impl Iterator<Item = EventId> {
        let read = self.read.get(peer);
        let talk = self.talks.get(peer).map_or(&[][..], Vec::as_slice);
        let theirs = talk.iter().filter(|l| l.dm.from == *peer).map(|l| l.dm.id);
        theirs.filter(move |id| !read.is_some_and(|r| r.contains(id)))
    }
}

impl Lobby {
    pub(super) fn is_sending_dms(&self) -> bool {
        let mut lines = self.dms.talks.values().flatten();
        lines.any(|l| l.delivery == Delivery::Sending)
    }

    /// The player whose conversation is open on the messages page.
    pub fn open_talk(&self) -> Option<PublicKey> {
        self.dms.open
    }

    /// The messages of a conversation, oldest first.
    pub fn talk(&self, peer: &PublicKey) -> &[DmLine] {
        self.dms.talks.get(peer).map_or(&[], Vec::as_slice)
    }

    pub fn dm_input(&self) -> &str {
        let draft = self.dms.open.and_then(|pk| self.dms.drafts.get(&pk));
        draft.map_or("", String::as_str)
    }

    pub fn can_send_dm(&self) -> bool {
        matches!(self.connection, Connection::Online(_))
    }

    pub fn shows_outsider_dms(&self) -> bool {
        self.dms.show_outsiders
    }

    pub fn dm_history_failed(&self) -> Option<&str> {
        self.dms.history_failed.as_deref()
    }

    /// The conversations, the newest first: those with friends and players this one has written to,
    /// and the requests, which others began.
    pub fn dm_talks(&self) -> (Vec<TalkRow>, Vec<TalkRow>) {
        let mut rows: Vec<TalkRow> = self
            .dms
            .talks
            .iter()
            .filter_map(|(peer, talk)| {
                Some(TalkRow {
                    peer: *peer,
                    label: self.person_label(peer),
                    last: talk.last()?.dm.clone(),
                    unread: self.dms.unread(peer).count(),
                })
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse((r.last.at, r.last.id)));
        rows.into_iter().partition(|r| self.is_dm_contact(&r.peer))
    }

    /// Whether the messages page lists the requests.
    pub fn shows_dm_requests(&self) -> bool {
        self.dms.requests
    }

    /// Whether the conversation with `pk` is one they began and this player hasn't answered.
    pub fn is_dm_request(&self, pk: &PublicKey) -> bool {
        self.dms.talks.contains_key(pk) && !self.is_dm_contact(pk)
    }

    /// Unread messages, without those of requests.
    pub fn unread_dms(&self) -> usize {
        let contacts = self.dms.talks.keys().filter(|pk| self.is_dm_contact(pk));
        contacts.map(|pk| self.dms.unread(pk).count()).sum()
    }

    fn is_dm_contact(&self, pk: &PublicKey) -> bool {
        let is_friend = if self.dms.followers_known {
            self.is_friend(pk)
        } else {
            self.is_following(pk)
        };
        is_friend || self.dms.written.contains(pk)
    }

    pub(super) fn update_dms(&mut self, msg: DmMsg) -> Vec<Effect> {
        match msg {
            DmMsg::Open(pk) => return self.open_dms(pk),
            DmMsg::Close => self.dms.open = None,
            DmMsg::ShowRequests(on) => self.dms.requests = on,
            DmMsg::Input(v) => {
                if let Some(pk) = self.dms.open {
                    let v = v.chars().take(DM_MAX).collect();
                    self.dms.drafts.insert(pk, v);
                }
            }
            DmMsg::Send => return self.send_dm(),
            DmMsg::Retry(id) => {
                if self.can_send_dm()
                    && let Some(peer) = self.dms.open
                    && let Some(line) = self.dms.line(&peer, id)
                    && matches!(line.delivery, Delivery::Failed(_))
                {
                    line.delivery = Delivery::Sending;
                    return vec![Effect::Dms(DmEffect::Send(line.dm.clone()))];
                }
            }
            DmMsg::Reload => {
                if let Connection::Online(generation) = self.connection
                    && !self.dms.asking
                {
                    return vec![self.ask_dm_history(generation)];
                }
            }
            DmMsg::ShowOutsiders(on) => self.dms.show_outsiders = on,
            DmMsg::Read(marks) => {
                for (pk, ids) in marks {
                    self.dms.read.entry(pk).or_default().extend(ids);
                }
            }
            DmMsg::Arrived(dm) => {
                let (peer, theirs) = (dm.peer(&self.me), dm.from != self.me);
                if self.is_blocked(&peer) {
                    return Vec::new();
                }
                let is_new = self.dms.caught_up || dm.at + FRESH >= self.now;
                if !self.dms.insert(peer, dm, Delivery::Done) {
                    return Vec::new();
                }
                self.drop_talks();
                let mut fx = self.read_open_talk();
                if self.dms.caught_up {
                    // else they are all asked for at once after the history
                    fx.extend(self.name_dm_peers());
                }
                if theirs && is_new {
                    if self.is_dm_contact(&peer) {
                        fx.extend(self.point_at_dms(vec![peer]));
                    } else if self.is_following(&peer) {
                        // they may have followed back since the followers were asked for
                        if self.dms.unsure.is_empty() {
                            fx.push(Effect::FetchFollowers);
                        }
                        self.dms.unsure.insert(peer);
                    } else if !self.dms.follows_known {
                        self.dms.unsure.insert(peer);
                    }
                }
                return fx;
            }
            DmMsg::History { generation, result } => {
                if self.connection != Connection::Online(generation) {
                    return Vec::new();
                }
                self.dms.asking = false;
                self.dms.caught_up = true;
                let (all, failed) = match result {
                    Ok((all, true)) => (all, None),
                    Ok((all, false)) => (all, Some("not every relay sent all it has".into())),
                    Err(e) => (Vec::new(), Some(e)),
                };
                self.dms.history_failed = failed;
                for dm in all {
                    let peer = dm.peer(&self.me);
                    if !self.is_blocked(&peer) {
                        self.dms.insert(peer, dm, Delivery::Done);
                    }
                }
                self.drop_talks();
                let mut fx = self.read_open_talk();
                fx.extend(self.name_dm_peers());
                let again = std::mem::take(&mut self.dms.ask_again);
                let outdated = std::mem::take(&mut self.dms.outdated);
                if outdated || again && self.dms.history_failed.is_some() {
                    fx.push(self.ask_dm_history(generation));
                }
                return fx;
            }
            DmMsg::Sent { peer, id, result } => {
                if result == Ok(false) {
                    self.notice = Some(
                        "Your message was sent, but no relay kept your own copy. It will be missing here after a restart.".into(),
                    );
                }
                if let Some(line) = self.dms.line(&peer, id)
                    && line.delivery == Delivery::Sending
                {
                    line.delivery = match result {
                        Ok(_) => Delivery::Done,
                        Err(e) => Delivery::Failed(e),
                    };
                }
            }
        }
        Vec::new()
    }

    fn open_dms(&mut self, pk: PublicKey) -> Vec<Effect> {
        if pk == self.me {
            return self.fail("That is your own key.");
        }
        if self.is_blocked(&pk) {
            return self.fail("You blocked this player. Unblock them first.");
        }
        if self.tabs().is_empty() {
            return Vec::new();
        }
        self.page = Page::Messages;
        self.dms.open = Some(pk);
        self.dms.requests = self.is_dm_request(&pk);
        let mut fx = self.read_open_talk();
        fx.extend(self.name_dm_peers());
        if self.never_opened(&pk) {
            fx.extend(self.check_users([pk]));
        }
        fx
    }

    /// Asks for attention if one of these has written something unread.
    fn point_at_dms(&mut self, mut peers: Vec<PublicKey>) -> Vec<Effect> {
        peers.retain(|pk| self.dms.unread(pk).next().is_some());
        if peers.is_empty() || self.btm != BtmState::Idle {
            return Vec::new();
        }
        let mut fx = vec![Effect::AskAttention];
        for pk in peers {
            fx.extend(self.notify(pk, News::Message));
        }
        fx
    }

    /// Sorts the conversations by the follows and followers that just came.
    pub(super) fn sort_talks(&mut self) -> Vec<Effect> {
        self.drop_talks();
        let unsure = std::mem::take(&mut self.dms.unsure);
        let mut friends: Vec<PublicKey> = unsure.into_iter().collect();
        friends.retain(|pk| self.is_dm_contact(pk));
        self.point_at_dms(friends)
    }

    /// The followers couldn't be read, so the next message asks for them again.
    pub(super) fn followers_failed(&mut self) {
        self.dms.unsure.clear();
    }

    /// Asks for older messages again after some were dropped.
    pub(super) fn restore_dms(&mut self) -> Vec<Effect> {
        self.dms.outdated = self.dms.asking;
        self.update_dms(DmMsg::Reload)
    }

    /// Drops the conversation with a player who was blocked.
    pub(super) fn forget_talk(&mut self, pk: &PublicKey) {
        self.dms.talks.remove(pk);
        self.dms.drafts.remove(pk);
        self.dms.open.take_if(|open| open == pk);
    }

    /// The new connection's questions about direct messages.
    pub(super) fn connect_dms(&mut self, generation: u64) -> Effect {
        self.dms.named.clear();
        self.dms.caught_up = false;
        self.dms.ask_again = false;
        self.dms.outdated = false;
        self.ask_dm_history(generation)
    }

    fn ask_dm_history(&mut self, generation: u64) -> Effect {
        self.dms.asking = true;
        self.dms.history_failed = None;
        Effect::Dms(DmEffect::History(generation))
    }

    /// Sends the note of 2.8 again when a relay is back, which may lack it, and asks again what it
    /// may not have answered.
    pub(super) fn relays_changed(&mut self, now: Vec<RelayState>) -> Vec<Effect> {
        let was_off = |url: &str| self.relays.iter().any(|r| r.url == url && !r.connected);
        let back = now.iter().any(|r| r.connected && was_off(&r.url));
        self.relays = now;
        if !back {
            return Vec::new();
        }
        let mut fx = vec![Effect::NoteOpened];
        fx.extend(self.check_dm_peers());
        if self.dms.asking {
            self.dms.ask_again = true;
        } else if self.dms.history_failed.is_some() {
            fx.extend(self.update_dms(DmMsg::Reload));
        }
        fx.extend(self.relay_is_back());
        fx
    }

    /// Asks for the names of the players in the conversations, once each for a connection as some
    /// have none, and whether the strangers among them use the lobby, until that is known.
    fn name_dm_peers(&mut self) -> Vec<Effect> {
        let peers = self.dms.talks.keys().chain(&self.dms.open);
        let new: Vec<PublicKey> = peers
            .filter(|pk| !self.dms.named.contains(pk))
            .copied()
            .collect();
        self.dms.named.extend(&new);
        let names = self.fetch_unknown_profiles(new);
        names.into_iter().chain(self.check_dm_peers()).collect()
    }

    fn check_dm_peers(&mut self) -> Option<Effect> {
        let peers = self.dms.talks.keys().chain(&self.dms.open).copied();
        let strangers: Vec<PublicKey> = peers
            .filter(|pk| {
                self.is_user_unknown(pk) && !self.is_dm_contact(pk) && !self.is_in_circle(pk)
            })
            .collect();
        self.check_users(strangers)
    }

    /// Notes that the conversation on the screen is read, while the player looks at the window.
    pub(super) fn read_open_talk(&mut self) -> Vec<Effect> {
        let on_screen = self.page == Page::Messages && self.focused != Some(false);
        let Some(peer) = self.dms.open.filter(|_| on_screen) else {
            return Vec::new();
        };
        let ids: Vec<EventId> = self.dms.unread(&peer).collect();
        if ids.is_empty() {
            return Vec::new();
        }
        self.dms.read.entry(peer).or_default().extend(&ids);
        vec![Effect::Dms(DmEffect::MarkRead(peer, ids))]
    }

    fn send_dm(&mut self) -> Vec<Effect> {
        let Some(peer) = self.dms.open.filter(|_| self.can_send_dm()) else {
            return Vec::new();
        };
        let text = self.dms.drafts.remove(&peer).unwrap_or_default();
        // Two with the same words in the same second would have the same id.
        let last = self.talk(&peer).last().map_or(0, |l| l.dm.at + 1);
        let Some(dm) = Dm::new(self.me, peer, &text, self.now.max(last)) else {
            return Vec::new();
        };
        self.dms.insert(peer, dm.clone(), Delivery::Sending);
        // an answered request is listed with the others
        self.dms.requests = false;
        self.drop_talks();
        vec![Effect::Dms(DmEffect::Send(dm))]
    }

    /// Forgets the conversations past [`TALKS_MAX`]: strangers' first, then those of players only
    /// followed, then the oldest. Before the follows and followers have come, everyone could be a
    /// stranger.
    fn drop_talks(&mut self) {
        let max = if self.dms.follows_known && self.dms.followers_known {
            TALKS_MAX
        } else {
            UNSORTED_MAX
        };
        if self.dms.talks.len() <= max {
            return;
        }
        let (contacts, mut requests) = self.dm_talks();
        requests.sort_by_key(|r| !self.is_following(&r.peer));
        let ranked = contacts.into_iter().chain(requests).map(|r| r.peer);
        let open = self.dms.open;
        let dropped: Vec<PublicKey> = ranked.skip(max).filter(|pk| Some(*pk) != open).collect();
        for pk in dropped {
            self.dms.talks.remove(&pk);
        }
    }
}
