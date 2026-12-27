//! Which relays have gone silent: asked something long ago, on the connection they still have,
//! and not heard from since. And which refused the player's login. A listener for each, for as
//! long as the client lives, takes everything it says, so nothing else has to mark a relay or
//! take the mark off again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use nostr::prelude::RelayUrl;
use nostr_sdk::client::Client;
use nostr_sdk::relay::RelayNotification;
use tokio::time::Instant;

#[derive(Debug, Default)]
struct Relay {
    /// The oldest question it has said nothing since, and which of its connections that was.
    unanswered: Option<(Instant, usize)>,
    /// Until when a question that was given up on is still kept open for it.
    open_until: Option<Instant>,
    /// It refused the login of the connection it has now.
    refused_login: bool,
}

/// Cheap to clone; clones share what was heard.
#[derive(Debug, Clone, Default)]
pub(crate) struct Heard(Arc<Mutex<HashMap<RelayUrl, Relay>>>);

impl Heard {
    /// Takes note of everything the relays of `client` say, until it shuts down. Each has to have
    /// been added by now. The client's own notifications leave out how a login went.
    pub async fn listen(&self, client: &Client) {
        for (url, relay) in client.relays().await {
            let mut notifications = relay.notifications();
            let heard = self.clone();
            tokio::spawn(async move {
                while let Some(n) = notifications.next().await {
                    match n {
                        RelayNotification::Message { .. } => heard.from(&url),
                        RelayNotification::AuthenticationFailed => heard.login(&url, false),
                        // a new connection logs in anew
                        RelayNotification::Authenticated
                        | RelayNotification::RelayStatus { .. } => heard.login(&url, true),
                        RelayNotification::Event { .. } => {}
                    }
                }
            });
        }
    }

    /// How the relay's login stands: `false` once it has refused it.
    pub fn login(&self, url: &RelayUrl, stands: bool) {
        self.with(url, |r| r.refused_login = !stands);
    }

    pub fn refused_login(&self, url: &RelayUrl) -> bool {
        self.with(url, |r| r.refused_login)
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
