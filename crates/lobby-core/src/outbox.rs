//! What is still to be sent to each relay, in order: an event goes only once the one before it is
//! done with. Publishing returns once one relay has taken an event, so the next one could
//! otherwise overtake it on a slower relay, one that holds it back for a login for instance.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nostr::prelude::{Event, RelayUrl};
use nostr_sdk::relay::Relay;
use tokio::sync::{mpsc, watch};

/// How long an event that nothing replaces waits behind others before it isn't worth sending.
const WAIT_MAX: Duration = Duration::from_secs(15);

/// Told whether a relay took the event, and if not why.
pub(crate) type Tell = mpsc::UnboundedSender<Result<(), String>>;

struct Queued {
    event: Event,
    tell: Vec<Tell>,
    since: Instant,
}

impl Queued {
    fn is_stale(&self) -> bool {
        !is_replaced_by_newer(&self.event) && self.since.elapsed() > WAIT_MAX
    }
}

fn is_replaced_by_newer(e: &Event) -> bool {
    e.kind.is_replaceable() || e.kind.is_addressable()
}

/// Whether a relay keeps only one of the two.
fn same_place(a: &Event, b: &Event) -> bool {
    is_replaced_by_newer(a)
        && a.kind == b.kind
        && a.pubkey == b.pubkey
        && (!a.kind.is_addressable() || a.tags.identifier() == b.tags.identifier())
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Queued>,
    /// A task is sending what waits.
    busy: bool,
}

impl Queue {
    /// `false` when the event took the place of one that was waiting, or lost to it: whoever
    /// waited for that one hears of the newer of the two, which goes to the back.
    fn push(&mut self, event: Event, tell: Tell) -> bool {
        let same = self
            .waiting
            .iter()
            .position(|q| same_place(&q.event, &event));
        match same.and_then(|i| self.waiting.remove(i)) {
            Some(mut queued) => {
                if event.created_at >= queued.event.created_at {
                    queued.event = event;
                }
                queued.tell.push(tell);
                self.waiting.push_back(queued);
                false
            }
            None => {
                self.waiting.push_back(Queued {
                    event,
                    tell: vec![tell],
                    since: Instant::now(),
                });
                true
            }
        }
    }
}

/// The queues of one client's relays. Cheap to clone; clones share them.
#[derive(Clone, Default)]
pub(crate) struct Outbox {
    queues: Arc<Mutex<HashMap<RelayUrl, Queue>>>,
    /// How many events are waiting or being sent, over all relays.
    left: Arc<watch::Sender<usize>>,
}

impl Outbox {
    pub fn is_sending(&self) -> bool {
        *self.left.borrow() > 0
    }

    pub async fn flush(&self) {
        let _ = self.left.subscribe().wait_for(|left| *left == 0).await;
    }

    pub fn send(&self, url: RelayUrl, relay: Relay, event: Event, tell: Tell) {
        let mut queues = self.queues.lock().expect("outbox lock");
        let queue = queues.entry(url.clone()).or_default();
        if queue.push(event, tell) {
            self.left.send_modify(|left| *left += 1);
        }
        if !std::mem::replace(&mut queue.busy, true) {
            tokio::spawn(self.clone().drain(url, relay));
        }
    }

    async fn drain(self, url: RelayUrl, relay: Relay) {
        loop {
            let next = {
                let mut queues = self.queues.lock().expect("outbox lock");
                let queue = queues.entry(url.clone()).or_default();
                let next = queue.waiting.pop_front();
                queue.busy = next.is_some();
                next
            };
            let Some(queued) = next else {
                return;
            };
            let sent = if queued.is_stale() {
                Err("too far behind".to_string())
            } else {
                let sent = relay.send_event(&queued.event).await;
                sent.map(drop).map_err(|why| why.to_string())
            };
            self.left.send_modify(|left| *left -= 1);
            for tell in queued.tell {
                let _ = tell.send(sent.clone().map_err(|why| format!("{url}: {why}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use nostr::prelude::{EventBuilder, FinalizeEvent, Keys, Kind, Tag, Timestamp};

    use super::*;

    fn event(kind: Kind, content: &str, at: u64, keys: &Keys) -> Event {
        EventBuilder::new(kind, content)
            .tag(Tag::identifier("game"))
            .custom_created_at(Timestamp::from(at))
            .finalize(keys)
            .unwrap()
    }

    // what a silent relay is sent one of every 10 s
    #[test]
    fn what_waits_is_bounded_and_the_newest_listing_goes_last() {
        let keys = Keys::generate();
        let (tell, _told) = mpsc::unbounded_channel();
        let mut queue = Queue::default();
        let listing = |content, at| event(Kind::from_u16(30_311), content, at, &keys);
        let chat = event(Kind::TextNote, "chat", 1, &keys);
        assert!(queue.push(listing("open", 1), tell.clone()));
        assert!(queue.push(chat.clone(), tell.clone()));
        assert!(!queue.push(listing("closed", 3), tell.clone()));
        // one signed before the close, and published after it
        assert!(!queue.push(listing("still open", 2), tell.clone()));
        let contents: Vec<_> = queue.waiting.iter().map(|q| &q.event.content).collect();
        assert_eq!(contents, ["chat", "closed"]);
        assert_eq!(queue.waiting[1].tell.len(), 3);
        let long_ago = Instant::now().checked_sub(WAIT_MAX + Duration::from_secs(1));
        for queued in &mut queue.waiting {
            queued.since = long_ago.unwrap();
        }
        let stale: Vec<_> = queue.waiting.iter().map(Queued::is_stale).collect();
        assert_eq!(stale, [true, false]);
    }
}
