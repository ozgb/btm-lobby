//! Which relays have gone silent: asked something long ago, on the connection they still have,
//! and not heard from since. One listener, for as long as the client lives, takes everything
//! they say, so nothing else has to mark a relay or take the mark off again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use nostr::prelude::RelayUrl;
use nostr_sdk::client::{Client, ClientNotification};
use tokio::time::Instant;

#[derive(Debug, Default)]
struct Relay {
    /// The oldest question it has said nothing since, and which of its connections that was.
    unanswered: Option<(Instant, usize)>,
    /// Until when a question that was given up on is still kept open for it.
    open_until: Option<Instant>,
}

/// Cheap to clone; clones share what was heard.
#[derive(Debug, Clone, Default)]
pub(crate) struct Heard(Arc<Mutex<HashMap<RelayUrl, Relay>>>);

impl Heard {
    /// Takes note of everything the relays of `client` say, until it shuts down.
    pub fn listen(&self, client: &Client) {
        let mut notifications = client.notifications();
        let heard = self.clone();
        tokio::spawn(async move {
            while let Some(n) = notifications.next().await {
                match n {
                    ClientNotification::Message { relay_url, .. } => heard.from(&relay_url),
                    ClientNotification::Shutdown => break,
                    ClientNotification::Event { .. } => {}
                }
            }
        });
    }

    fn with<T>(&self, url: &RelayUrl, f: impl FnOnce(&mut Relay) -> T) -> T {
        let mut relays = self.0.lock().expect("heard lock");
        f(relays.entry(url.clone()).or_default())
    }

    /// A question goes to a relay that is connected, for the `connection`th time.
    pub fn asked(&self, url: &RelayUrl, connection: usize) {
        self.with(url, |r| {
            if r.unanswered.is_none_or(|(_, c)| c != connection) {
                r.unanswered = Some((Instant::now(), connection));
            }
        });
    }

    /// The relay said something, whatever it was about.
    pub fn from(&self, url: &RelayUrl) {
        self.with(url, |r| r.unanswered = None);
    }

    /// Whether it has said nothing for `long` since it was asked. One that has connected anew
    /// since starts over.
    pub fn is_silent(&self, url: &RelayUrl, connection: usize, long: Duration) -> bool {
        self.with(url, |r| {
            r.unanswered
                .is_some_and(|(at, c)| c == connection && at.elapsed() >= long)
        })
    }

    /// Whether a question given up on should be left open `until` then, for one of `urls` to
    /// answer late. One at a time does for each relay, as they allow only so many.
    pub fn keep_open<'a>(
        &self,
        urls: impl IntoIterator<Item = &'a RelayUrl>,
        until: Instant,
    ) -> bool {
        let mut keep = false;
        for url in urls {
            keep |= self.with(url, |r| {
                let free = r.open_until.is_none_or(|t| t <= Instant::now());
                if free {
                    r.open_until = Some(until);
                }
                free
            });
        }
        keep
    }
}
