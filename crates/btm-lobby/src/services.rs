//! Runs the lobby's effects against the relays, the network and btm, and turns its subscriptions into streams.
//!
//! Needs a tokio runtime (iced's, or a test's). Blocking lobby-net calls run on blocking threads.

use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::stream::{self, BoxStream, StreamExt};
use lobby_core::client::HostedListing;
use lobby_core::protocol::ListingContent;
use lobby_core::room::Outgoing;
use lobby_core::{Identity, LobbyClient};
use lobby_net::{Endpoint, Mode, PortMapping, Running};

use crate::lobby::{Effect, Msg, NetInfo, Sub};

/// How long the host punches towards its guests before starting btm.
pub const PUNCH_TIME: Duration = Duration::from_millis(1000);
const WAIT_POLL: Duration = Duration::from_millis(100);

/// The result of an effect, when it has one.
pub type Pending = Pin<Box<dyn Future<Output = Option<Msg>> + Send>>;

enum Write {
    Send(Outgoing),
    Host {
        game: String,
        content: ListingContent,
    },
    Update(ListingContent),
    Close,
}

struct Inner {
    identity: Identity,
    config_dir: PathBuf,
    mode: Mode,
    generation: AtomicU64,
    client: Mutex<Option<(u64, LobbyClient)>>,
    endpoint: Mutex<EndpointSlot<Endpoint>>,
    hosted: Mutex<Option<HostedListing>>,
    outbox: Mutex<VecDeque<Write>>,
    writing: tokio::sync::Mutex<()>,
    btm: Mutex<Option<Arc<Mutex<Running>>>>,
    mapping: Mutex<Option<PortMapping>>,
}

/// The one endpoint the lobby holds, for the newest session that asked for one.
///
/// Discovery takes from about one to several seconds, so a session's endpoint can arrive after a
/// newer session's; only the newest is kept.
struct EndpointSlot<T> {
    newest: u64,
    held: Option<(u64, T)>,
}

impl<T> Default for EndpointSlot<T> {
    fn default() -> Self {
        Self {
            newest: 0,
            held: None,
        }
    }
}

impl<T> EndpointSlot<T> {
    fn want(&mut self, token: u64) {
        self.newest = self.newest.max(token);
    }

    /// Keeps `value` if `token` is the newest asked for. Returns what the caller must drop.
    fn offer(&mut self, token: u64, value: T) -> Option<T> {
        if token < self.newest {
            return Some(value);
        }
        self.held.replace((token, value)).map(|(_, old)| old)
    }

    fn get(&self, token: u64) -> Option<&T> {
        self.held
            .as_ref()
            .filter(|(t, _)| *t == token)
            .map(|(_, v)| v)
    }

    fn take(&mut self, token: u64) -> Option<T> {
        if self.held.as_ref().is_some_and(|(t, _)| *t == token) {
            self.held.take().map(|(_, v)| v)
        } else {
            None
        }
    }
}

/// The lobby's connection to the world. Cheap to clone.
#[derive(Clone)]
pub struct Services {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Services").finish_non_exhaustive()
    }
}

/// The time now, in Unix seconds.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn done(msg: Msg) -> Pending {
    Box::pin(async move { Some(msg) })
}

fn nothing() -> Pending {
    Box::pin(async { None })
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(format!("worker thread failed: {e}")))
}

impl Services {
    /// `mode` is how endpoints learn their outside address (`Mode::from_env` in the app).
    pub fn new(identity: Identity, config_dir: PathBuf, mode: Mode) -> Self {
        Self {
            inner: Arc::new(Inner {
                identity,
                config_dir,
                mode,
                generation: AtomicU64::new(0),
                client: Mutex::new(None),
                endpoint: Mutex::new(EndpointSlot::default()),
                hosted: Mutex::new(None),
                outbox: Mutex::new(VecDeque::new()),
                writing: tokio::sync::Mutex::new(()),
                btm: Mutex::new(None),
                mapping: Mutex::new(None),
            }),
        }
    }

    fn client(&self) -> Option<LobbyClient> {
        self.inner
            .client
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, c)| c.clone())
    }

    fn client_of(&self, generation: u64) -> Option<LobbyClient> {
        self.inner
            .client
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(g, _)| *g == generation)
            .map(|(_, c)| c.clone())
    }

    /// The stream behind a subscription.
    pub fn stream(&self, sub: Sub) -> BoxStream<'static, Msg> {
        match sub {
            Sub::Listings(g) => match self.client_of(g) {
                Some(c) => c.listings().map(Msg::Listing).boxed(),
                None => stream::pending().boxed(),
            },
            Sub::Messages(g) => match self.client_of(g) {
                Some(c) => c.messages().map(Msg::Incoming).boxed(),
                None => stream::pending().boxed(),
            },
            Sub::Tick => stream::unfold((), |()| async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Some((Msg::Tick(now()), ()))
            })
            .boxed(),
        }
    }

    /// Starts an effect. The synchronous part (queueing relay writes in order) happens now; the
    /// returned future does the rest. `Effect::Copy` is the UI's and does nothing here.
    pub fn run(&self, effect: Effect) -> Pending {
        let s = self.clone();
        match effect {
            Effect::SaveSettings(settings) => {
                let dir = self.inner.config_dir.clone();
                Box::pin(async move {
                    blocking(move || settings.save(&dir).map_err(|e| e.to_string()))
                        .await
                        .err()
                        .map(|e| Msg::Failed(format!("Could not save the settings: {e}")))
                })
            }
            Effect::CheckBtm(path) => Box::pin(async move {
                let p = path.clone();
                let result =
                    blocking(move || lobby_net::btm_version(&p).map_err(|e| e.to_string())).await;
                Some(Msg::VersionChecked { path, result })
            }),
            Effect::Connect(relays) => Box::pin(async move { Some(s.connect(relays).await) }),
            Effect::SetProfile(name) => Box::pin(async move {
                let c = s.client()?;
                c.set_profile(&name, None)
                    .await
                    .err()
                    .map(|e| Msg::Failed(format!("Could not publish your profile: {e}")))
            }),
            Effect::FetchFollows => Box::pin(async move {
                let c = s.client()?;
                Some(Msg::Follows(c.follows().await.map_err(|e| e.to_string())))
            }),
            Effect::FetchFollowers => Box::pin(async move {
                let c = s.client()?;
                Some(Msg::Followers(
                    c.followers().await.map_err(|e| e.to_string()),
                ))
            }),
            Effect::FetchProfiles(keys) => Box::pin(async move {
                let c = s.client()?;
                Some(match c.profiles(&keys).await {
                    Ok(p) => Msg::Profiles(p),
                    Err(e) => Msg::Failed(format!("Could not read profiles: {e}")),
                })
            }),
            Effect::Follow(pk) => Box::pin(async move {
                let c = s.client()?;
                Some(Msg::Followed(c.follow(pk).await.map_err(|e| e.to_string())))
            }),
            Effect::Unfollow(pk) => Box::pin(async move {
                let c = s.client()?;
                Some(Msg::Followed(
                    c.unfollow(pk).await.map_err(|e| e.to_string()),
                ))
            }),
            Effect::RelayStatus => Box::pin(async move {
                let c = s.client()?;
                Some(Msg::Relays(c.relays().await))
            }),
            Effect::OpenEndpoint { token, role } => {
                self.inner.endpoint.lock().unwrap().want(token);
                Box::pin(async move {
                    let mode = s.inner.mode.clone();
                    let result = blocking(move || {
                        let mut ep = Endpoint::bind(None, mode).map_err(|e| e.to_string())?;
                        let outside = ep.discover(role).map_err(|e| e.to_string())?;
                        Ok((ep, outside))
                    })
                    .await;
                    let result = match result {
                        Ok((ep, outside)) => {
                            let net = NetInfo {
                                port: ep.port(),
                                outside,
                            };
                            let unwanted = s.inner.endpoint.lock().unwrap().offer(token, ep);
                            if let Some(ep) = unwanted {
                                let _ = tokio::task::spawn_blocking(move || drop(ep)).await;
                            }
                            Ok(net)
                        }
                        Err(e) => Err(e),
                    };
                    Some(Msg::Discovered { token, result })
                })
            }
            Effect::QueryOutside { token } => {
                let outside = self
                    .inner
                    .endpoint
                    .lock()
                    .unwrap()
                    .get(token)
                    .and_then(Endpoint::outside);
                done(Msg::Outside { token, outside })
            }
            Effect::CloseEndpoint { token } => {
                let taken = self.inner.endpoint.lock().unwrap().take(token);
                match taken {
                    // dropping stops the keepalive thread, which can take a moment
                    Some(ep) => Box::pin(async move {
                        let _ = tokio::task::spawn_blocking(move || drop(ep)).await;
                        None
                    }),
                    None => nothing(),
                }
            }
            Effect::Send(out) => self.write(out.into_iter().map(Write::Send).collect()),
            Effect::HostListing { game, content } => {
                self.write(vec![Write::Host { game, content }])
            }
            Effect::UpdateListing(content) => self.write(vec![Write::Update(content)]),
            Effect::CloseListing => self.write(vec![Write::Close]),
            Effect::StartHost {
                token,
                launch,
                punch,
            } => Box::pin(async move {
                let ep = s.take_endpoint(token);
                let s2 = s.clone();
                let result = blocking(move || {
                    let ep = ep.ok_or("the network port is gone")?;
                    ep.punch(&punch, PUNCH_TIME);
                    let released = ep.release();
                    *s2.inner.mapping.lock().unwrap() = released.mapping;
                    let running = launch.spawn().map_err(|e| e.to_string())?;
                    *s2.inner.btm.lock().unwrap() = Some(Arc::new(Mutex::new(running)));
                    Ok(())
                })
                .await;
                if result.is_err() {
                    s.inner.mapping.lock().unwrap().take();
                }
                Some(Msg::BtmStarted(result))
            }),
            Effect::StartGuest { token, launch } => Box::pin(async move {
                let ep = s.take_endpoint(token);
                let s2 = s.clone();
                let result = blocking(move || {
                    let ep = ep.ok_or("the network port is gone")?;
                    let released = ep.release();
                    *s2.inner.mapping.lock().unwrap() = released.mapping;
                    let running = launch.spawn().map_err(|e| e.to_string())?;
                    *s2.inner.btm.lock().unwrap() = Some(Arc::new(Mutex::new(running)));
                    Ok(())
                })
                .await;
                Some(Msg::BtmStarted(result))
            }),
            Effect::WaitBtm => Box::pin(async move {
                let running = s.inner.btm.lock().unwrap().clone();
                let Some(running) = running else {
                    return Some(Msg::BtmEnded(Err("btm isn't running".into())));
                };
                let result = blocking(move || {
                    loop {
                        if let Some(ended) = running
                            .lock()
                            .unwrap()
                            .try_wait()
                            .map_err(|e| e.to_string())?
                        {
                            return Ok(ended);
                        }
                        std::thread::sleep(WAIT_POLL);
                    }
                })
                .await;
                s.inner.btm.lock().unwrap().take();
                let mapping = s.inner.mapping.lock().unwrap().take();
                let _ = tokio::task::spawn_blocking(move || drop(mapping)).await;
                Some(Msg::BtmEnded(result))
            }),
            Effect::KillBtm => Box::pin(async move {
                let running = s.inner.btm.lock().unwrap().clone()?;
                blocking(move || {
                    running
                        .lock()
                        .unwrap()
                        .kill()
                        .map(drop)
                        .map_err(|e| e.to_string())
                })
                .await
                .err()
                .map(|e| Msg::Failed(format!("Could not stop btm: {e}")))
            }),
            Effect::Copy(_) => nothing(),
        }
    }

    async fn connect(&self, relays: Vec<String>) -> Msg {
        let old = self.inner.client.lock().unwrap().take();
        if let Some((_, c)) = old {
            c.shutdown().await;
        }
        self.inner.hosted.lock().unwrap().take();
        match LobbyClient::connect(&self.inner.identity, &relays).await {
            Ok(c) => {
                let g = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
                *self.inner.client.lock().unwrap() = Some((g, c));
                Msg::Connected(Ok(g))
            }
            Err(e) => Msg::Connected(Err(e.to_string())),
        }
    }

    fn take_endpoint(&self, token: u64) -> Option<Endpoint> {
        self.inner.endpoint.lock().unwrap().take(token)
    }

    // Writes are queued now, in the order the lobby made them, and drained by one future at a time.
    fn write(&self, writes: Vec<Write>) -> Pending {
        self.inner.outbox.lock().unwrap().extend(writes);
        let s = self.clone();
        Box::pin(async move {
            let _turn = s.inner.writing.lock().await;
            let mut first_error = None;
            loop {
                let next = s.inner.outbox.lock().unwrap().pop_front();
                let Some(w) = next else { break };
                if let Err(e) = s.write_one(w).await {
                    first_error.get_or_insert(e);
                }
            }
            first_error.map(|e| Msg::Failed(format!("Relay: {e}")))
        })
    }

    async fn write_one(&self, w: Write) -> Result<(), String> {
        let client = self.client().ok_or("not connected to a relay")?;
        match w {
            Write::Send(out) => client.send(&out).await.map_err(|e| e.to_string()),
            Write::Host { game, content } => {
                let hosted = client
                    .host_listing(&game, content)
                    .await
                    .map_err(|e| e.to_string())?;
                *self.inner.hosted.lock().unwrap() = Some(hosted);
                Ok(())
            }
            Write::Update(content) => {
                let hosted = self.inner.hosted.lock().unwrap().clone();
                match hosted {
                    Some(h) => h.update(content).await.map_err(|e| e.to_string()),
                    None => Ok(()),
                }
            }
            Write::Close => {
                let hosted = self.inner.hosted.lock().unwrap().take();
                match hosted {
                    Some(h) => h.close().await.map_err(|e| e.to_string()),
                    None => Ok(()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EndpointSlot;

    #[test]
    fn a_late_endpoint_of_an_older_session_is_dropped() {
        let mut slot = EndpointSlot::default();
        slot.want(1);
        // the room closed before its discovery ended; a join follows
        assert_eq!(slot.take(1), None);
        slot.want(2);
        assert_eq!(slot.offer(2, "guest"), None);
        assert_eq!(slot.offer(1, "host"), Some("host"));
        assert_eq!(
            slot.take(1),
            None,
            "closing the old session leaves the new one"
        );
        assert_eq!(slot.get(2), Some(&"guest"));
        assert_eq!(slot.take(2), Some("guest"));
        assert_eq!(slot.get(2), None);
    }

    #[test]
    fn a_newer_endpoint_replaces_an_older_one() {
        let mut slot = EndpointSlot::default();
        slot.want(1);
        assert_eq!(slot.offer(1, "first"), None);
        slot.want(2);
        assert_eq!(slot.get(1), Some(&"first"));
        assert_eq!(slot.offer(2, "second"), Some("first"));
        assert_eq!(slot.get(1), None);
        assert_eq!(slot.get(2), Some(&"second"));
    }
}
