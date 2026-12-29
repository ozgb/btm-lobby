//! Runs the lobby's effects against the relays, the network and btm, and turns its subscriptions into streams.
//!
//! Needs a tokio runtime (iced's, or a test's). Blocking lobby-net calls run on blocking threads.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::stream::{self, BoxStream, StreamExt};
use lobby_core::client::HostedListing;
use lobby_core::marks::ModKey;
use lobby_core::mods::{Digest, ModVersion, source_url};
use lobby_core::packs::{PackContent, PublishedPack};
use lobby_core::protocol::ListingContent;
use lobby_core::room::Outgoing;
use lobby_core::settings::{BtmConfig, LOGS_DIR, VERSIONS_DIR};
use lobby_core::{EventId, Identity, LobbyClient, PublicKey};
use lobby_net::{Endpoint, ModSet, Mode, PortMapping, Role, Running, SingleLaunch};

use crate::btm_config;
use crate::builds::{self, Release};
use crate::dm_read;
use crate::fetch::{Fetcher, MODS_AT_ONCE, ModFetch, each_at_once};
use crate::find_game::{self, Places};
use crate::install::{self, Layout};
use crate::interfaces::{self, Interfaces};
use crate::lobby::RejoinEffect;
use crate::lobby::backup::BackupMsg;
use crate::lobby::bans::BanMsg;
use crate::lobby::comments::CommentMsg;
use crate::lobby::dms::{DmEffect, DmMsg};
use crate::lobby::install::{InstallEffect, InstallMsg};
use crate::lobby::mods::{ModEffect, ModJob, ModMsg, ModScan};
use crate::lobby::packs::{PackEffect, PackMsg, PublishAnswer, ToPublish};
use crate::lobby::profile::{ProfileEffect, ProfileMsg};
use crate::lobby::{Effect, Msg, NetInfo, Sub};
use crate::opened;
use crate::packs::{self, Credit};
use crate::rejoin;
use crate::store::Store;

/// How long the host punches towards its guests before starting btm.
pub const PUNCH_TIME: Duration = Duration::from_millis(1000);
/// The longest the disks are searched for the game.
const SEARCH_TIME: Duration = Duration::from_secs(60);
/// How much longer a search is waited for, when a disk doesn't answer.
const SEARCH_GRACE: Duration = Duration::from_secs(5);
const WAIT_POLL: Duration = Duration::from_millis(100);
/// How long a restart waits for the relays to take what was still to be sent.
const LAST_WRITES: Duration = Duration::from_secs(5);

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

/// btm's own files the lobby shares.
#[derive(Debug, Clone)]
pub struct BtmFiles {
    /// `btm-config.toml`.
    pub config: Option<PathBuf>,
    /// The mod store.
    pub store: Option<Store>,
}

impl BtmFiles {
    /// Where btm looks for them by default.
    pub fn locate() -> Self {
        Self {
            config: BtmConfig::path(),
            store: Store::locate(),
        }
    }
}

struct Inner {
    identity: Identity,
    config_dir: PathBuf,
    versions: PathBuf,
    logs: PathBuf,
    /// Downloads started by `Effect::Download`, until `Sub::Download` takes them.
    downloads: Mutex<HashMap<u64, Release>>,
    /// Work on mods started by `ModEffect::Run`, until `Sub::Mods` takes it.
    mod_jobs: Mutex<HashMap<u64, ModJob>>,
    /// How many scans of the mods were started.
    scans: AtomicU64,
    /// How many effects about packs were started.
    recent_asked: AtomicU64,
    /// Which of them last wrote the mods of the last matches.
    recent_written: Mutex<u64>,
    /// How many saves of the settings were asked for.
    settings_asked: AtomicU64,
    /// Which of them last wrote the file.
    settings_written: Mutex<u64>,
    /// Where the lobby itself is installed, on systems where it can be.
    layout: Option<Layout>,
    /// Updates of the lobby started by `InstallEffect::Update`, until `Sub::Update` takes them.
    updates: Mutex<HashMap<u64, Release>>,
    btm_files: BtmFiles,
    /// Held while btm's settings are saved: a btm started meanwhile would read the old ones.
    saving_btm: tokio::sync::Mutex<()>,
    mode: Mode,
    client: Mutex<Newest<LobbyClient>>,
    endpoint: Mutex<Newest<Endpoint>>,
    hosted: Mutex<Option<HostedListing>>,
    outbox: Mutex<VecDeque<Write>>,
    writing: tokio::sync::Mutex<()>,
    btm: Mutex<Option<Arc<Mutex<Running>>>>,
    /// Ends the check of the mods a single-player btm is about to start with.
    single_check: Mutex<Arc<AtomicBool>>,
    mapping: Mutex<Option<PortMapping>>,
}

/// Holds one value, and only ever the one for the newest token asked for.
///
/// Endpoint discovery and relay connects take seconds, so an older request can finish after a
/// newer one; its value must not replace the newer one's.
struct Newest<T> {
    newest: u64,
    held: Option<(u64, T)>,
}

impl<T> Default for Newest<T> {
    fn default() -> Self {
        Self {
            newest: 0,
            held: None,
        }
    }
}

impl<T> Newest<T> {
    fn want(&mut self, token: u64) {
        self.newest = self.newest.max(token);
    }

    /// Asks for the token after the newest and returns it.
    fn next(&mut self) -> u64 {
        self.newest += 1;
        self.newest
    }

    fn is_newest(&self, token: u64) -> bool {
        token == self.newest
    }

    /// Keeps `value` if `token` is the newest asked for. Returns what the caller must drop.
    fn offer(&mut self, token: u64, value: T) -> Option<T> {
        if token < self.newest {
            return Some(value);
        }
        self.held.replace((token, value)).map(|(_, old)| old)
    }

    fn current(&self) -> Option<&T> {
        self.held.as_ref().map(|(_, v)| v)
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

    fn take_any(&mut self) -> Option<T> {
        self.held.take().map(|(_, v)| v)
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

/// Set when the effect that holds it is dropped, as at quitting: the runtime then waits for its
/// blocking threads.
#[derive(Default)]
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(format!("worker thread failed: {e}")))
}

impl Services {
    /// `mode` is how endpoints learn their outside address (`Mode::from_env` in the app);
    /// releases and btm's logs are kept under `data_dir`.
    pub fn new(
        identity: Identity,
        config_dir: PathBuf,
        data_dir: &Path,
        btm_files: BtmFiles,
        mode: Mode,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                identity,
                config_dir,
                versions: data_dir.join(VERSIONS_DIR),
                logs: data_dir.join(LOGS_DIR),
                downloads: Mutex::new(HashMap::new()),
                mod_jobs: Mutex::new(HashMap::new()),
                scans: AtomicU64::new(0),
                recent_asked: AtomicU64::new(0),
                recent_written: Mutex::new(0),
                settings_asked: AtomicU64::new(0),
                settings_written: Mutex::new(0),
                layout: Layout::locate(),
                updates: Mutex::new(HashMap::new()),
                btm_files,
                mode,
                client: Mutex::new(Newest::default()),
                endpoint: Mutex::new(Newest::default()),
                hosted: Mutex::new(None),
                outbox: Mutex::new(VecDeque::new()),
                writing: tokio::sync::Mutex::new(()),
                saving_btm: tokio::sync::Mutex::new(()),
                btm: Mutex::new(None),
                single_check: Mutex::default(),
                mapping: Mutex::new(None),
            }),
        }
    }

    fn client(&self) -> Option<LobbyClient> {
        self.inner.client.lock().unwrap().current().cloned()
    }

    fn client_of(&self, generation: u64) -> Option<LobbyClient> {
        self.inner.client.lock().unwrap().get(generation).cloned()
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
            Sub::Dms(g) => match self.client_of(g) {
                Some(c) => c.dms().map(|dm| Msg::Dms(DmMsg::Arrived(dm))).boxed(),
                None => stream::pending().boxed(),
            },
            Sub::Tick => stream::unfold((), |()| async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Some((Msg::Tick(now()), ()))
            })
            .boxed(),
            Sub::Download(token) => self.download(token),
            Sub::Mods(token) => self.work_on_mods(token),
            Sub::Update(token) => self.update_lobby(token),
        }
    }

    /// Runs the download `Effect::Download` registered under `token`. Dropping the stream (the
    /// lobby no longer wants it) stops the download at its next progress report.
    fn download(&self, token: u64) -> BoxStream<'static, Msg> {
        let Some(release) = self.inner.downloads.lock().unwrap().remove(&token) else {
            return stream::empty().boxed();
        };
        let versions = self.inner.versions.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::task::spawn_blocking(move || {
            let result = builds::install(&versions, &release, |received, total| {
                tx.send(Msg::DownloadProgress {
                    token,
                    received,
                    total,
                })
                .is_ok()
            });
            let _ = tx.send(Msg::Downloaded { token, result });
        });
        stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|m| (m, rx)) }).boxed()
    }

    /// Runs the update `InstallEffect::Update` registered under `token`; dropping the stream stops it,
    /// as in `download`.
    fn update_lobby(&self, token: u64) -> BoxStream<'static, Msg> {
        let release = self.inner.updates.lock().unwrap().remove(&token);
        let (Some(release), Some(layout)) = (release, self.inner.layout.clone()) else {
            return stream::empty().boxed();
        };
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::task::spawn_blocking(move || {
            let result = install::update(&layout, &release, |received, total| {
                tx.send(Msg::Install(InstallMsg::Progress {
                    token,
                    received,
                    total,
                }))
                .is_ok()
            });
            let _ = tx.send(Msg::Install(InstallMsg::Updated { token, result }));
        });
        stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|m| (m, rx)) }).boxed()
    }

    fn run_install(&self, effect: InstallEffect) -> Pending {
        let layout = self.inner.layout.clone();
        let msg = |m| Some(Msg::Install(m));
        match effect {
            InstallEffect::Look => Box::pin(async move {
                let copy = blocking(move || {
                    if let Some(l) = &layout {
                        install::clear_old(l);
                    }
                    let running = std::env::current_exe().map_err(|e| e.to_string())?;
                    Ok(layout.map(|l| install::look(&l, &running, install::VERSION)))
                });
                msg(InstallMsg::Looked(copy.await.ok().flatten()))
            }),
            InstallEffect::Install => Box::pin(async move {
                let result = blocking(move || {
                    let layout = layout.ok_or("the lobby can't install itself on this system")?;
                    let source = if cfg!(target_os = "linux") {
                        // the running program itself, even when its file was replaced or deleted since
                        PathBuf::from("/proc/self/exe")
                    } else {
                        std::env::current_exe().map_err(|e| e.to_string())?
                    };
                    let path = std::env::var_os("PATH");
                    install::install(&layout, &source, install::VERSION, path.as_deref())
                });
                msg(InstallMsg::Installed(result.await))
            }),
            InstallEffect::Check => Box::pin(async move {
                let found = blocking(|| install::find_update(install::VERSION));
                msg(InstallMsg::Checked(found.await))
            }),
            InstallEffect::Update { token, release } => {
                self.inner.updates.lock().unwrap().insert(token, *release);
                nothing()
            }
            InstallEffect::Restart(program) => {
                let s = self.clone();
                Box::pin(async move {
                    // a room just left still has to be closed for the others
                    let _ = tokio::time::timeout(LAST_WRITES, s.write(Vec::new())).await;
                    let e = become_program(&program);
                    Some(Msg::Failed(format!("Could not restart the lobby: {e}")))
                })
            }
        }
    }

    fn store(&self) -> Result<Store, String> {
        let store = self.inner.btm_files.store.clone();
        store.ok_or_else(|| "There is no folder for btm's mods on this computer.".into())
    }

    fn is_loopback(&self) -> bool {
        matches!(self.inner.mode, Mode::Loopback)
    }

    /// Runs what `ModEffect::Run` registered under `token`. Dropping the stream stops it at its
    /// next progress report.
    fn work_on_mods(&self, token: u64) -> BoxStream<'static, Msg> {
        let Some(job) = self.inner.mod_jobs.lock().unwrap().remove(&token) else {
            return stream::empty().boxed();
        };
        let store = self.store();
        let loopback = self.is_loopback();
        let config = self.inner.config_dir.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::task::spawn_blocking(move || {
            let report = |digest| {
                let tx = tx.clone();
                move |progress| {
                    tx.send(Msg::Mods(ModMsg::Progress {
                        token,
                        digest,
                        progress,
                    }))
                    .is_ok()
                }
            };
            match job {
                ModJob::Fetch(list) => each_at_once(MODS_AT_ONCE, &list, |want| {
                    let digest = want.digest;
                    let result = store.clone().and_then(|s| {
                        Fetcher::new(&s, loopback, &mut report(Some(digest))).fetch(want)
                    });
                    if result.is_ok() {
                        crate::downloaded::add(&config, digest);
                    }
                    let fetched = ModMsg::Fetched {
                        token,
                        digest,
                        result,
                    };
                    tx.send(Msg::Mods(fetched)).is_ok()
                }),
                ModJob::ReadLink(link) => {
                    let result = store.and_then(|s| {
                        Fetcher::new(&s, loopback, &mut report(None)).read_link(&link)
                    });
                    let _ = tx.send(Msg::Mods(ModMsg::LinkRead {
                        token,
                        result: result.map(Box::new),
                    }));
                }
                ModJob::Check(request) => {
                    let result = store.and_then(|s| {
                        Fetcher::new(&s, loopback, &mut report(None)).check(&request)
                    });
                    let _ = tx.send(Msg::Mods(ModMsg::Checked {
                        token,
                        result: result.map(Box::new),
                    }));
                }
            }
        });
        stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|m| (m, rx)) }).boxed()
    }

    /// `number` counts up in the order the effects were made.
    async fn run_packs(&self, effect: PackEffect, number: u64) -> Option<Msg> {
        let config = self.inner.config_dir.clone();
        let me = self.inner.identity.public_key();
        let client = self
            .client()
            .ok_or_else(|| "not connected to a relay".to_string());
        let says = |e: lobby_core::Error| e.to_string();
        Some(Msg::Packs(match effect {
            PackEffect::Files(changes) => {
                let done = blocking(move || Ok(packs::change(&config, &me, &changes))).await;
                let (all, problem) = done.unwrap_or_else(|e| (Vec::new(), Some(e)));
                PackMsg::Saved(all, problem)
            }
            PackEffect::ReadRecent => {
                let read = blocking(move || Ok(packs::read_recent(&config))).await;
                PackMsg::Recent(read.unwrap_or_default())
            }
            PackEffect::WriteRecent(all) => {
                let inner = self.inner.clone();
                let write = blocking(move || {
                    let mut last = inner.recent_written.lock().unwrap();
                    // a list made after this one is in the file already
                    if number < *last {
                        return Ok(());
                    }
                    *last = number;
                    packs::write_recent(&config, &all)
                });
                let failed = write.await;
                return failed
                    .err()
                    .map(|e| Msg::Failed(format!("Could not keep the mods you played: {e}")));
            }
            PackEffect::Catalog {
                token,
                authors,
                everyone,
            } => {
                let list = async {
                    let c = client?;
                    let mut packs = c.packs(Some(&authors)).await.map_err(says)?;
                    if everyone {
                        packs.extend(c.packs(None).await.map_err(says)?);
                    }
                    Ok(PublishedPack::newest(packs))
                };
                PackMsg::Catalog {
                    token,
                    result: list.await,
                }
            }
            PackEffect::Versions { token, events } => {
                let look = async {
                    let c = client?;
                    let named = c.versions_by_id(&events).await.map_err(says)?;
                    let mods: Vec<ModKey> = named
                        .iter()
                        .filter_map(|v| {
                            let id = v.mod_id.clone()?;
                            Some(ModKey {
                                author: v.author,
                                id,
                            })
                        })
                        .collect();
                    let (listings, mut versions) = c.mod_history(&mods).await.map_err(says)?;
                    versions.extend(named);
                    Ok((listings, versions))
                };
                PackMsg::Versions {
                    token,
                    result: look.await,
                }
            }
            PackEffect::Forks {
                token,
                of,
                also,
                authors,
                everyone,
            } => {
                let look = async {
                    let c = client?;
                    let mut packs = c.packs_by_key(&also).await.map_err(says)?;
                    if let Some(of) = of {
                        packs.extend(c.forks(&of, Some(&authors)).await.map_err(says)?);
                        if everyone {
                            packs.extend(c.forks(&of, None).await.map_err(says)?);
                        }
                    }
                    Ok(PublishedPack::newest(packs))
                };
                PackMsg::Forks {
                    token,
                    result: look.await,
                }
            }
            PackEffect::Install { mut pack, versions } => {
                // the pack is as good without: its mods are then found by digest alone
                let found = match client {
                    Ok(c) => c.versions_by_id(&versions).await.unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                let has = |v: &ModVersion| pack.listed().any(|m| m.digest == v.digest);
                pack.events = found
                    .iter()
                    .filter(|v| has(v))
                    .map(|v| (v.digest, v.id))
                    .collect();
                PackMsg::Installed(pack)
            }
            PackEffect::Publish(what) => {
                let publish = async { publish_pack(&client?, self.store()?, &me, *what).await };
                PackMsg::Published(publish.await)
            }
            PackEffect::Withdraw { id, last, delete } => {
                let result = match client {
                    Ok(c) => c.withdraw_pack(&id, last).await.map_err(says),
                    Err(e) => Err(e),
                };
                PackMsg::Withdrawn { id, delete, result }
            }
        }))
    }

    fn run_mods(&self, effect: ModEffect) -> Pending {
        let s = self.clone();
        let mods = |m| Some(Msg::Mods(m));
        match effect {
            ModEffect::Scan(bans) => {
                let number = s.inner.scans.fetch_add(1, Ordering::Relaxed) + 1;
                Box::pin(async move {
                    let scan = async {
                        let store = s.store()?;
                        let config = s.inner.config_dir.clone();
                        blocking(move || {
                            crate::units::keep_ban_mod(&store, &bans)?;
                            let mut mods = store.scan();
                            crate::units::drop_old_ban_mods(&store, &mut mods, &bans);
                            let commanders = mods
                                .iter()
                                .map(|m| (m.digest, crate::units::mod_commanders(&store, m)))
                                .filter(|(_, c)| !c.is_empty())
                                .collect();
                            Ok(ModScan {
                                number,
                                mods,
                                commanders,
                                downloaded: crate::downloaded::read(&config),
                                store: store.root().to_path_buf(),
                            })
                        })
                        .await
                    };
                    mods(ModMsg::Scanned(scan.await))
                })
            }
            ModEffect::Catalog {
                token,
                authors,
                everyone,
            } => Box::pin(async move {
                let list = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    let (mut listings, mut versions) = c
                        .mod_catalog(Some(&authors))
                        .await
                        .map_err(|e| e.to_string())?;
                    if everyone {
                        // asked for on top, so that others' mods can't crowd out the followed ones
                        let (l, v) = c.mod_catalog(None).await.map_err(|e| e.to_string())?;
                        listings.extend(l.into_iter().filter(|l| !authors.contains(&l.author)));
                        versions.extend(v.into_iter().filter(|v| !authors.contains(&v.author)));
                    }
                    Ok((listings, versions))
                };
                let result = list.await;
                mods(ModMsg::Catalog { token, result })
            }),
            ModEffect::Marks {
                mods: of,
                friends,
                follows,
            } => Box::pin(async move {
                let c = s.client()?;
                let known_to_friends = c.followed_by(&friends).await.ok();
                // only so many are asked about by name: the player's own follows first
                let others = known_to_friends.iter().flatten();
                let others = others.filter(|pk| !follows.contains(pk)).copied();
                let first: Vec<_> = follows.iter().copied().chain(others).collect();
                let marks = c.mod_marks(&of, &first).await.ok()?;
                mods(ModMsg::Marks {
                    mods: of,
                    known_to_friends,
                    marks,
                })
            }),
            ModEffect::Mark { of, change, known } => Box::pin(async move {
                let mark = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    c.mark_mod(&of, change, known)
                        .await
                        .map_err(|e| e.to_string())
                };
                mods(ModMsg::Marked(change, mark.await))
            }),
            ModEffect::Comments { of, first } => Box::pin(async move {
                let read = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    let list = c.mod_comments(&of, &first).await;
                    list.map_err(|e| e.to_string())
                };
                let msg = CommentMsg::Read(read.await);
                mods(ModMsg::Comment(of, msg))
            }),
            ModEffect::CommentDetails {
                of,
                comments,
                first,
            } => Box::pin(async move {
                let c = s.client()?;
                let details = c.comment_details(&of, &comments, &first).await;
                mods(ModMsg::Comment(of, CommentMsg::Details(details)))
            }),
            ModEffect::Comment { of, parent, text } => Box::pin(async move {
                let post = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    let comment = c.comment_on_mod(&of, parent.as_ref(), &text).await;
                    comment.map_err(|e| e.to_string())
                };
                let msg = CommentMsg::Posted(post.await);
                mods(ModMsg::Comment(of, msg))
            }),
            ModEffect::VoteComment {
                of,
                on,
                vote,
                known,
            } => Box::pin(async move {
                let save = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    let vote = c.vote_on_comment(on, vote, known).await;
                    vote.map_err(|e| e.to_string())
                };
                let msg = CommentMsg::Voted(save.await);
                mods(ModMsg::Comment(of, msg))
            }),
            ModEffect::RemoveComment { of, id } => Box::pin(async move {
                let remove = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    c.remove_comment(id).await.map_err(|e| e.to_string())
                };
                let msg = CommentMsg::Removed(id, remove.await);
                mods(ModMsg::Comment(of, msg))
            }),
            ModEffect::Publishers { digests, followed } => Box::pin(async move {
                let look = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    let answer = c.mod_versions(&digests, &followed).await;
                    answer.map_err(|e| e.to_string())
                };
                let result = look.await;
                mods(ModMsg::Publishers { digests, result })
            }),
            ModEffect::Updates(of) => Box::pin(async move {
                let look = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    c.mod_history(&of).await.map_err(|e| e.to_string())
                };
                let result = look.await;
                mods(ModMsg::Updates { mods: of, result })
            }),
            ModEffect::Listing(of) => Box::pin(async move {
                let look = async {
                    let c = s.client().ok_or("not connected to a relay")?;
                    let answer = c.mod_history(std::slice::from_ref(&of)).await;
                    answer.map_err(|e| e.to_string())
                };
                let result = look.await;
                mods(ModMsg::Listing { of, result })
            }),
            ModEffect::Find { digests, followed } => Box::pin(async move {
                let c = s.client()?;
                let (versions, complete) = c.mod_versions(&digests, &followed).await.ok()?;
                // of the others a relay that didn't answer may know more
                let known = |d: &Digest| versions.iter().any(|v| v.digest == *d);
                let digests = digests
                    .into_iter()
                    .filter(|d| complete || known(d))
                    .collect();
                mods(ModMsg::Found { digests, versions })
            }),
            ModEffect::LookUp {
                token,
                digests,
                first,
                followed,
                blossom,
            } => Box::pin(async move {
                let result = s.look_up(digests, first, followed, blossom).await;
                mods(ModMsg::LookedUp { token, result })
            }),
            ModEffect::Run { token, job } => {
                self.inner.mod_jobs.lock().unwrap().insert(token, job);
                nothing()
            }
            ModEffect::Uninstall(digests) => Box::pin(async move {
                let result = async {
                    let store = s.store()?;
                    blocking(move || store.uninstall(&digests)).await
                };
                mods(ModMsg::Uninstalled(result.await))
            }),
            ModEffect::Publish(draft) => Box::pin(async move {
                let result = match s.client() {
                    Some(c) => c.publish_mod(&draft).await.map_err(|e| e.to_string()),
                    None => Err("not connected to a relay".into()),
                };
                mods(ModMsg::Published(result))
            }),
            ModEffect::Withdraw { id, last } => Box::pin(async move {
                let result = match s.client() {
                    Some(c) => c.withdraw_mod(&id, last).await.map_err(|e| e.to_string()),
                    None => Err("not connected to a relay".into()),
                };
                mods(ModMsg::Withdrawn(result))
            }),
            ModEffect::Support(program) => Box::pin(async move {
                let p = program.clone();
                let result = blocking(move || mod_support(&p)).await;
                mods(ModMsg::Support { program, result })
            }),
            ModEffect::CheckSet(program, set) => Box::pin(async move {
                let (p, m) = (program.clone(), set.clone());
                let quit = CancelOnDrop::default();
                let cancel = quit.0.clone();
                let store = s.store().ok();
                let check = move || check_set(store.as_ref(), &p, &m, false, &cancel);
                let result = blocking(check).await;
                mods(ModMsg::SetChecked {
                    program,
                    set,
                    result,
                })
            }),
            ModEffect::ReleaseMods(release) => Box::pin(async move {
                let id = release.id.clone();
                let result = blocking(move || builds::fetch_mods(&release)).await;
                mods(ModMsg::ReleaseMods { id, result })
            }),
            ModEffect::OpenLink(url) => Box::pin(async move {
                let failed = crate::browser::open(&url).err()?;
                Some(Msg::Failed(format!(
                    "Could not open your browser: {failed}"
                )))
            }),
        }
    }

    async fn note_opened(&self) -> Result<(), String> {
        // two at once could each sign one
        static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one = ONE.lock().await;
        let Some(c) = self.client() else {
            return Ok(());
        };
        let config = self.inner.config_dir.clone();
        let kept = blocking({
            let config = config.clone();
            move || Ok(opened::read(&config))
        });
        let kept = kept.await?;
        let note = c.opened_note(kept.as_deref()).await;
        let note = note.map_err(|e| e.to_string())?;
        if kept.as_ref() != Some(&note) {
            let note = note.clone();
            blocking(move || opened::keep(&config, &note).map_err(|e| e.to_string())).await?;
        }
        c.publish_note(&note).await.map_err(|e| e.to_string())
    }

    async fn run_dms(&self, effect: DmEffect) -> Option<Msg> {
        let config = self.inner.config_dir.clone();
        Some(match effect {
            DmEffect::LoadRead => {
                let read = blocking(move || Ok(dm_read::read(&config))).await;
                Msg::Dms(DmMsg::Read(read.unwrap_or_default()))
            }
            DmEffect::MarkRead(pk, ids) => {
                let marked =
                    blocking(move || dm_read::mark(&config, pk, &ids).map_err(|e| e.to_string()));
                let e = marked.await.err()?;
                Msg::Failed(format!("Could not note which messages are read: {e}"))
            }
            DmEffect::History(generation) => {
                let result = match self.client_of(generation) {
                    Some(c) => c.dm_history().await.map_err(|e| e.to_string()),
                    None => Err("not connected to a relay".into()),
                };
                Msg::Dms(DmMsg::History { generation, result })
            }
            DmEffect::Send(dm) => {
                let result = match self.client() {
                    Some(c) => c.send_dm(&dm).await.map_err(|e| e.to_string()),
                    None => Err("not connected to a relay".into()),
                };
                Msg::Dms(DmMsg::Sent {
                    peer: dm.to,
                    id: dm.id,
                    result,
                })
            }
        })
    }

    async fn read_profile(&self, effect: ProfileEffect) -> Msg {
        let client = self.client().ok_or("not connected to a relay".to_string());
        Msg::Profile(match effect {
            ProfileEffect::Follows { token, pubkey } => {
                let result = match client {
                    Ok(c) => c.follows_of(pubkey).await.map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                ProfileMsg::Follows { token, result }
            }
            ProfileEffect::Followers { token, pubkey } => {
                let result = match client {
                    Ok(c) => c.followers_of(pubkey).await.map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                ProfileMsg::Followers { token, result }
            }
            ProfileEffect::Mods { token, pubkey } => {
                let result = match client {
                    Ok(c) => c
                        .mod_catalog(Some(&[pubkey]))
                        .await
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                ProfileMsg::Mods { token, result }
            }
        })
    }

    /// Every source of these mods the relays and the player's settings know.
    async fn look_up(
        &self,
        digests: Vec<Digest>,
        first: HashMap<Digest, PublicKey>,
        followed: Vec<PublicKey>,
        blossom: Vec<String>,
    ) -> Result<Vec<ModFetch>, String> {
        let c = self.client().ok_or("not connected to a relay")?;
        let asked: Vec<PublicKey> = followed.iter().chain(first.values()).copied().collect();
        let (versions, _) = c
            .mod_versions(&digests, &asked)
            .await
            .map_err(|e| e.to_string())?;
        let own: Vec<_> = blossom.iter().filter_map(|u| source_url(u)).collect();
        let fetch = |servers: &HashMap<_, _>| -> Vec<ModFetch> {
            digests
                .iter()
                .map(|d| {
                    ModFetch::new(
                        *d,
                        versions.clone(),
                        first.get(d).copied(),
                        |pk| followed.contains(pk),
                        servers,
                        &own,
                        self.is_loopback(),
                    )
                })
                .collect()
        };
        // only the keys a fetch would use are asked for their servers
        let mut authors: Vec<PublicKey> = fetch(&HashMap::new())
            .iter()
            .flat_map(|f| f.versions.iter().map(|v| v.author))
            .collect();
        authors.sort();
        authors.dedup();
        let servers = c
            .blossom_servers(&authors)
            .await
            .map_err(|e| e.to_string())?;
        Ok(fetch(&servers))
    }

    /// Starts an effect. The synchronous part (queueing relay writes in order) happens now; the
    /// returned future does the rest. `Effect::Copy`,
    /// `Effect::CopyNsec`, `Effect::Reload`,
    /// `Effect::AskAttention` and `Effect::Notify` are the UI's and do nothing here.
    pub fn run(&self, effect: Effect) -> Pending {
        let s = self.clone();
        match effect {
            Effect::SaveSettings(settings) => {
                let dir = self.inner.config_dir.clone();
                // numbered now, in the order the changes were made: the writes can end in any
                let number = self.inner.settings_asked.fetch_add(1, Ordering::Relaxed) + 1;
                Box::pin(async move {
                    blocking(move || {
                        let mut last = s.inner.settings_written.lock().unwrap();
                        // what was saved after this one is in the file already
                        if number < *last {
                            return Ok(());
                        }
                        settings.save(&dir).map_err(|e| e.to_string())?;
                        // only once it is there: after a failed write an older one still counts
                        *last = number;
                        Ok(())
                    })
                    .await
                    .err()
                    .map(|e| Msg::Failed(format!("Could not save the settings: {e}")))
                })
            }
            Effect::ReadBtmConfig => Box::pin(async move {
                let path = s.inner.btm_files.config.clone();
                let config = blocking(move || Ok(path.map(|p| BtmConfig::load(&p))))
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                Some(Msg::BtmDefaults(config))
            }),
            Effect::FindGameDir => Box::pin(async move {
                let found = blocking(|| Ok(find_game::find(&Places::of_this_computer()))).await;
                Some(Msg::GameDirsFound(found.unwrap_or_default()))
            }),
            Effect::SearchDisks => Box::pin(async move {
                // A thread of its own, not tokio's: closing the lobby waits for those, and a disk
                // that has gone away can hold one for good.
                let (found, answer) = tokio::sync::oneshot::channel();
                std::thread::spawn(move || {
                    let _ = found.send(find_game::search(&find_game::disks(), SEARCH_TIME));
                });
                let answer = tokio::time::timeout(SEARCH_TIME + SEARCH_GRACE, answer).await;
                let found = answer.ok().and_then(Result::ok);
                Some(Msg::GameDirsFound(found.unwrap_or_default()))
            }),
            Effect::ReadBtmSettings(program) => Box::pin(async move {
                let path = s.inner.btm_files.config.clone();
                let result = blocking(move || {
                    let path = path.ok_or("there is no config directory")?;
                    let schema =
                        lobby_net::btm_config_schema(&program).map_err(|e| e.to_string())?;
                    btm_config::read(&path, btm_config::parse_schema(&schema)?)
                })
                .await;
                Some(Msg::BtmSettings(result))
            }),
            Effect::ReadShadersOff => Box::pin(async move {
                let path = s.inner.btm_files.config.clone();
                let off = blocking(move || Ok(btm_config::shaders_off(path.as_deref()))).await;
                Some(Msg::ShadersOff(off.ok()?))
            }),
            Effect::SaveBtmSettings(changes) => Box::pin(async move {
                let _saving = s.inner.saving_btm.lock().await;
                let path = s.inner.btm_files.config.clone();
                let result = blocking(move || {
                    btm_config::save(&path.ok_or("there is no config directory")?, &changes)
                })
                .await;
                Some(Msg::BtmSettingsSaved(result))
            }),
            Effect::Mods(e) => self.run_mods(e),
            Effect::Packs(e) => {
                let number = s.inner.recent_asked.fetch_add(1, Ordering::Relaxed) + 1;
                Box::pin(async move { s.run_packs(e, number).await })
            }
            Effect::Install(e) => self.run_install(e),
            Effect::FetchReleases => Box::pin(async move {
                let result = blocking(builds::fetch_releases).await.map(Arc::new);
                Some(Msg::Releases(result))
            }),
            Effect::LookForBtm => Box::pin(async move {
                let result = blocking(builds::fetch_releases).await.map(Arc::new);
                Some(Msg::LookedForBtm(result))
            }),
            Effect::ScanBuilds => {
                let versions = self.inner.versions.clone();
                Box::pin(async move {
                    let list = blocking(move || Ok(builds::installed(&versions)))
                        .await
                        .unwrap_or_default();
                    Some(Msg::Builds(list))
                })
            }
            Effect::Download { token, release } => {
                self.inner.downloads.lock().unwrap().insert(token, release);
                nothing()
            }
            Effect::RemoveBuild(id) => {
                let versions = self.inner.versions.clone();
                Box::pin(async move {
                    let v = versions.clone();
                    let removed = blocking(move || builds::remove(&v, &id)).await;
                    let list = blocking(move || Ok(builds::installed(&versions)))
                        .await
                        .unwrap_or_default();
                    match removed {
                        Ok(()) => Some(Msg::Builds(list)),
                        Err(e) => Some(Msg::Failed(format!("Could not remove that btm: {e}"))),
                    }
                })
            }
            Effect::CheckBtm(path) => Box::pin(async move {
                let p = path.clone();
                let result =
                    blocking(move || lobby_net::btm_version(&p).map_err(|e| e.to_string())).await;
                Some(Msg::VersionChecked { path, result })
            }),
            Effect::Connect(relays) => {
                let (generation, old) = {
                    let mut slot = self.inner.client.lock().unwrap();
                    (slot.next(), slot.take_any())
                };
                self.inner.hosted.lock().unwrap().take();
                Box::pin(async move {
                    if let Some(c) = old {
                        c.shutdown().await;
                    }
                    s.connect(generation, relays).await
                })
            }
            Effect::SetProfile(name) => Box::pin(async move {
                let c = s.client()?;
                c.set_profile(&name, None)
                    .await
                    .err()
                    .map(|e| Msg::Failed(format!("Could not publish your profile: {e}")))
            }),
            Effect::Profile(effect) => Box::pin(async move { Some(s.read_profile(effect).await) }),
            Effect::Dms(effect) => Box::pin(async move { s.run_dms(effect).await }),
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
            Effect::NoteOpened => Box::pin(async move {
                let e = s.note_opened().await.err()?;
                Some(Msg::Failed(format!(
                    "Could not tell the relays that you use the lobby: {e}"
                )))
            }),
            Effect::CheckUsers(keys) => Box::pin(async move {
                let found = match s.client() {
                    Some(c) => c.lobby_users(&keys).await,
                    None => HashMap::new(),
                };
                Some(Msg::Users(found))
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
            Effect::OpenEndpoint { token, role } => self.open_endpoint(token, role, None),
            Effect::ReopenEndpoint { token, port } => {
                self.open_endpoint(token, Role::Guest, Some(port))
            }
            Effect::AskMatchFlags { token, program } => Box::pin(async move {
                let (rejoin, watch, options) = blocking(move || {
                    let rejoin = lobby_net::btm_takes_rejoin(&program).unwrap_or(false);
                    let watch = lobby_net::btm_takes_watch(&program).unwrap_or(false);
                    let options = lobby_net::btm_takes_match_options(&program).unwrap_or(false);
                    Ok((rejoin, watch, options))
                })
                .await
                .unwrap_or((false, false, false));
                Some(Msg::MatchFlags {
                    token,
                    rejoin,
                    watch,
                    options,
                })
            }),
            Effect::TellBtm(lines) => {
                let running = self.inner.btm.lock().unwrap().clone();
                if let Some(running) = running {
                    let running = running.lock().unwrap();
                    for line in &lines {
                        running.tell(line);
                    }
                }
                nothing()
            }
            // here and now, so that a later one can't overtake it
            Effect::Rejoin(effect) => match effect {
                RejoinEffect::Load { config_dir, now } => done(Msg::RejoinLoaded(
                    rejoin::load(&config_dir, now).map(Box::new),
                )),
                RejoinEffect::Save(saved) => match rejoin::save(&saved) {
                    Ok(()) => nothing(),
                    Err(e) => done(Msg::Failed(format!(
                        "Could not keep the way back into the match: {e}"
                    ))),
                },
                RejoinEffect::Remove(dir) => match rejoin::remove(&dir) {
                    Ok(()) => nothing(),
                    Err(e) => done(Msg::Failed(format!(
                        "Could not remove what is kept of the match: {e}"
                    ))),
                },
            },
            Effect::AskOwnColors { token, program } => Box::pin(async move {
                let takes = blocking(move || {
                    lobby_net::btm_takes_own_colors(&program).map_err(|e| e.to_string())
                })
                .await
                // one that can't answer gets no flag it may not know
                .unwrap_or(false);
                Some(Msg::OwnColors { token, takes })
            }),
            Effect::QueryOutside { token } => {
                let outside = self
                    .inner
                    .endpoint
                    .lock()
                    .unwrap()
                    .get(token)
                    .and_then(Endpoint::outside);
                done(Msg::Outside {
                    token,
                    outside,
                    lan: lobby_net::lan_address(),
                })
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
                drop(s.inner.saving_btm.lock().await);
                let ep = s.take_endpoint(token);
                let s2 = s.clone();
                let result = blocking(move || {
                    let ep = ep.ok_or("the network port is gone")?;
                    ep.punch(&punch, PUNCH_TIME);
                    let released = ep.release();
                    *s2.inner.mapping.lock().unwrap() = released.mapping;
                    let running = launch.spawn(&s2.inner.logs).map_err(|e| e.to_string())?;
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
                drop(s.inner.saving_btm.lock().await);
                let ep = s.take_endpoint(token);
                let s2 = s.clone();
                let result = blocking(move || {
                    let ep = ep.ok_or("the network port is gone")?;
                    let released = ep.release();
                    *s2.inner.mapping.lock().unwrap() = released.mapping;
                    let running = launch.spawn(&s2.inner.logs).map_err(|e| e.to_string())?;
                    *s2.inner.btm.lock().unwrap() = Some(Arc::new(Mutex::new(running)));
                    Ok(())
                })
                .await;
                Some(Msg::BtmStarted(result))
            }),
            Effect::RestartGuest(launch) => Box::pin(async move {
                drop(s.inner.saving_btm.lock().await);
                let s2 = s.clone();
                let result = blocking(move || {
                    let running = launch.spawn(&s2.inner.logs).map_err(|e| e.to_string())?;
                    *s2.inner.btm.lock().unwrap() = Some(Arc::new(Mutex::new(running)));
                    Ok(())
                })
                .await;
                Some(Msg::BtmStarted(result))
            }),
            Effect::StartSingle(launch) => {
                let quit = CancelOnDrop::default();
                let cancel = quit.0.clone();
                *self.inner.single_check.lock().unwrap() = cancel.clone();
                Box::pin(async move {
                    let _quit = quit;
                    drop(s.inner.saving_btm.lock().await);
                    let s2 = s.clone();
                    let result = blocking(move || {
                        check_single(s2.store().ok().as_ref(), &launch, &cancel)?;
                        let running = launch.spawn(&s2.inner.logs).map_err(|e| e.to_string())?;
                        *s2.inner.btm.lock().unwrap() = Some(Arc::new(Mutex::new(running)));
                        Ok(())
                    })
                    .await;
                    Some(Msg::BtmStarted(result))
                })
            }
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
                let check = s.inner.single_check.lock().unwrap().clone();
                check.store(true, Ordering::Relaxed);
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
            Effect::Copy(_)
            | Effect::CopyNsec(_)
            | Effect::Reload(_)
            | Effect::AskAttention
            | Effect::Notify(_) => nothing(),
            Effect::ImportNsec(nsec) => Box::pin(async move {
                let result = blocking(move || {
                    let Inner {
                        identity,
                        config_dir,
                        ..
                    } = &*s.inner;
                    let new = identity.replace(config_dir, &nsec);
                    new.map(|i| i.public_key()).map_err(|e| e.to_string())
                })
                .await;
                Some(Msg::Backup(BackupMsg::Imported(result)))
            }),
            Effect::ReadNsec => {
                let nsec = self.inner.identity.nsec();
                Box::pin(async move { Some(Msg::Backup(BackupMsg::Read(nsec))) })
            }
            Effect::LoadMaps(dir) => Box::pin(async move {
                let d = dir.clone();
                let data = blocking(move || crate::maps::scan(&d)).await;
                let colors = data.as_ref().ok().and_then(|d| d.colors);
                let result = data.map(|d| Arc::new(d.maps));
                Some(Msg::MapsLoaded {
                    dir,
                    result,
                    colors,
                })
            }),
            Effect::LoadModMaps { dir, mods } => {
                let store = s.store();
                Box::pin(async move {
                    let (d, m) = (dir.clone(), mods.clone());
                    let result = async {
                        let store = store?;
                        blocking(move || crate::maps::scan_with(&d, &store, &m)).await
                    };
                    let result = result.await.map(Arc::new);
                    let mods = mods.iter().map(|m| m.digest).collect();
                    Some(Msg::ModMapsLoaded { dir, mods, result })
                })
            }
            Effect::LoadUnits(dir) => Box::pin(async move {
                let d = dir.clone();
                let result = blocking(move || crate::units::scan(&d)).await.map(Arc::new);
                Some(Msg::Bans(BanMsg::Loaded { dir, result }))
            }),
        }
    }

    /// `None` when a newer connect was asked for meanwhile: its result is the one that counts.
    /// Sends what is still to be sent and leaves the relays, also those still being connected to.
    pub async fn close(self) {
        let _ = tokio::time::timeout(LAST_WRITES, self.write(Vec::new())).await;
        let old = {
            let mut slot = self.inner.client.lock().unwrap();
            slot.next();
            slot.take_any()
        };
        if let Some(c) = old {
            c.shutdown().await;
        }
    }

    async fn connect(&self, generation: u64, relays: Vec<String>) -> Option<Msg> {
        let result = LobbyClient::connect(&self.inner.identity, &relays).await;
        let (msg, unwanted) = {
            let mut slot = self.inner.client.lock().unwrap();
            let newest = slot.is_newest(generation);
            match result {
                Ok(c) => {
                    let unwanted = slot.offer(generation, c);
                    (newest.then_some(Msg::Connected(Ok(generation))), unwanted)
                }
                Err(e) => (newest.then(|| Msg::Connected(Err(e.to_string()))), None),
            }
        };
        if let Some(c) = unwanted {
            c.shutdown().await;
        }
        msg
    }

    /// Binds `port`, any free one with `None`, and learns its address from outside.
    fn open_endpoint(&self, token: u64, role: Role, port: Option<u16>) -> Pending {
        let s = self.clone();
        self.inner.endpoint.lock().unwrap().want(token);
        Box::pin(async move {
            let mode = s.inner.mode.clone();
            let result = blocking(move || {
                let mut ep = Endpoint::bind(port, mode).map_err(|e| e.to_string())?;
                let outside = ep.discover(role).map_err(|e| e.to_string())?;
                Ok((ep, outside))
            })
            .await;
            let result = match result {
                Ok((ep, outside)) => {
                    let net = NetInfo {
                        port: ep.port(),
                        outside,
                        lan: lobby_net::lan_address(),
                        loopback: ep.is_loopback(),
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

/// Replaces this process with `program`; returns only if that fails. Leaving by the window instead
/// would wait for every blocking thread, a stalled download's too.
#[cfg(unix)]
fn become_program(program: &Path) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(program).exec()
}

/// The variables that name the lobby's folders.
#[cfg(windows)]
const FOLDERS_ENV: [&str; 4] = [
    lobby_core::settings::CONFIG_DIR_ENV,
    lobby_core::settings::DATA_DIR_ENV,
    install::INSTALL_DIR_ENV,
    crate::store::STORE_ENV,
];

/// Windows can't replace a process: this starts `program` and ends this one.
#[cfg(windows)]
fn become_program(program: &Path) -> std::io::Error {
    use std::process::Stdio;

    let mut command = std::process::Command::new(program);
    // nothing of this copy's streams, which end with it
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Windows keeps a folder that a program runs in from being deleted, such as the one this copy
    // was unpacked to
    if let Some(dir) = program.parent() {
        command.current_dir(dir);
        // what was given from this copy's folder has to stay the same place
        for name in FOLDERS_ENV {
            let given = std::env::var_os(name).filter(|d| !d.is_empty());
            if let Some(Ok(dir)) = given.map(std::path::absolute) {
                command.env(name, dir);
            }
        }
    }
    match command.spawn() {
        Ok(_) => std::process::exit(0),
        Err(e) => e,
    }
}

#[cfg(not(any(unix, windows)))]
fn become_program(_: &Path) -> std::io::Error {
    std::io::ErrorKind::Unsupported.into()
}

/// Which mods a btm plays, as it says itself; `None` from one built without them.
fn mod_support(program: &Path) -> Result<Option<Interfaces>, String> {
    lobby_net::btm_mods(program)
        .map_err(|e| e.to_string())?
        .map(|json| Interfaces::parse(&json))
        .transpose()
}

/// Finds whose version of each mod the pack names, has btm check the mods, and publishes.
async fn publish_pack(
    client: &LobbyClient,
    store: Store,
    me: &PublicKey,
    what: ToPublish,
) -> Result<PublishAnswer, String> {
    let ToPublish { mut pack, .. } = what;
    let digests: Vec<Digest> = pack.listed().map(|m| m.digest).collect();
    let (mut versions, _) = client
        .mod_versions(&digests, &what.followed)
        .await
        .map_err(|e| e.to_string())?;
    let named: Vec<EventId> = pack.events.values().copied().collect();
    let named = client.versions_by_id(&named).await;
    versions.extend(named.map_err(|e| e.to_string())?);
    let (mut events, mut picks, mut unpublished) = (packs::Events::new(), Vec::new(), Vec::new());
    for d in digests {
        let known = what.picks.get(&d).or_else(|| pack.events.get(&d));
        let follows = |pk: &PublicKey| what.followed.contains(pk);
        match packs::credit(&d, known, &versions, me, follows) {
            Credit::One(id) => {
                events.insert(d, id);
            }
            Credit::Several(all) => picks.push((d, all)),
            Credit::Nobody => unpublished.push(what.names[&d].clone()),
        }
    }
    if !unpublished.is_empty() {
        return Err(format!(
            "nobody has published {}. Publish your own mods first.",
            unpublished.join(", ")
        ));
    }
    let quit = CancelOnDrop::default();
    let cancel = quit.0.clone();
    let bans: Vec<String> = pack.mods.iter().flat_map(|m| m.bans.clone()).collect();
    let check = blocking(move || {
        crate::units::keep_ban_mod(&store, &bans)?;
        check_set(Some(&store), &what.program, &what.set, false, &cancel)
    });
    let checked = check.await?;
    checked.map_err(|e| format!("btm refuses these mods: {e}"))?;
    if !picks.is_empty() {
        return Ok(PublishAnswer::Pick(picks));
    }
    let content = PackContent {
        name: pack.name.clone(),
        description: pack.description.clone(),
        topics: pack.topics.clone(),
        mods: what.mods,
        versions: events.values().copied().collect(),
        forked_from: pack.forked_from.clone(),
    };
    let at = client.publish_pack(&pack.id, &content, pack.created_at);
    pack.created_at = Some(at.await.map_err(|e| e.to_string())?);
    pack.published = Some(pack.contents());
    pack.events = events;
    Ok(PublishAnswer::Done(Box::new(pack)))
}

/// What btm says of a set of mods. When it refuses them, `store` hashes their files again the
/// next time, as a file may have changed without looking it (docs/DESIGN.md 7.1).
fn check_set(
    store: Option<&Store>,
    program: &Path,
    set: &ModSet,
    alone: bool,
    cancel: &AtomicBool,
) -> Result<Result<(), String>, String> {
    let answer = lobby_net::btm_check_mods(program, set, cancel)
        .map_err(|e| e.to_string())
        .and_then(|j| interfaces::set_refusal(&j, alone));
    if let (Some(store), Ok(Err(_))) = (store, &answer) {
        let mods = set.mods.iter().filter_map(|m| m.digest.parse().ok());
        store.check_again(&mods.collect::<Vec<_>>());
    }
    answer
}

/// Why btm would refuse the mods of a single-player game: started with them, it would only say so
/// in its log.
fn check_single(
    store: Option<&Store>,
    launch: &SingleLaunch,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if launch.mods.mods.is_empty() {
        return Ok(());
    }
    if mod_support(&launch.btm)?.is_none() {
        return Err("this build can't play mods.".into());
    }
    check_set(store, &launch.btm, &launch.mods, true, cancel)?
        .map_err(|e| format!("it refuses these mods: {e}"))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn btm_starts_only_once_its_settings_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let files = BtmFiles {
            config: Some(dir.path().join("btm-config.toml")),
            store: None,
        };
        let me = Identity::generate();
        let s = Services::new(me, dir.path().into(), dir.path(), files, Mode::from_env());
        let start = Effect::StartSingle(lobby_net::SingleLaunch {
            btm: dir.path().join("no-btm"),
            game_dir: dir.path().into(),
            mods: lobby_net::ModSet::default(),
            net_out: dir.path().join("run"),
        });
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let saving = s.inner.saving_btm.lock().await;
            let mut started = s.run(start);
            let early = tokio::time::timeout(Duration::from_millis(200), &mut started).await;
            assert!(early.is_err(), "not during a save");
            drop(saving);
            let failed = started.await;
            assert!(
                matches!(failed, Some(Msg::BtmStarted(Err(_)))),
                "there is no btm"
            );
        });
    }

    #[test]
    fn a_late_endpoint_of_an_older_session_is_dropped() {
        let mut slot = Newest::default();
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
    fn a_slow_older_connect_never_becomes_the_current_one() {
        let mut slot = Newest::default();
        let first = slot.next();
        assert_eq!(slot.offer(first, "first"), None);
        let (second, old) = (slot.next(), slot.take_any());
        assert_eq!(
            old,
            Some("first"),
            "a new connect shuts the current client down"
        );
        let third = slot.next();
        assert!(!slot.is_newest(second));
        assert_eq!(slot.offer(third, "third"), None);
        assert_eq!(
            slot.offer(second, "second"),
            Some("second"),
            "rejected, to shut down"
        );
        assert_eq!(slot.get(third), Some(&"third"));
        assert_eq!(slot.current(), Some(&"third"));
        assert!(slot.is_newest(third));
    }

    #[test]
    fn a_newer_endpoint_replaces_an_older_one() {
        let mut slot = Newest::default();
        slot.want(1);
        assert_eq!(slot.offer(1, "first"), None);
        slot.want(2);
        assert_eq!(slot.get(1), Some(&"first"));
        assert_eq!(slot.offer(2, "second"), Some("first"));
        assert_eq!(slot.get(1), None);
        assert_eq!(slot.get(2), Some(&"second"));
    }
}

#[cfg(test)]
mod save_tests {
    use lobby_core::{Identity, Settings};
    use lobby_net::Mode;

    use super::{BtmFiles, Effect, Services};

    #[tokio::test]
    async fn an_older_save_of_the_settings_counts_when_a_newer_one_fails() {
        let dir = tempfile::tempdir().unwrap();
        let services = Services::new(
            Identity::load_or_create(dir.path()).unwrap(),
            dir.path().to_path_buf(),
            &dir.path().join("data"),
            BtmFiles {
                config: None,
                store: None,
            },
            Mode::Loopback,
        );
        let save = |name: &str| {
            services.run(Effect::SaveSettings(Settings {
                name: name.into(),
                ..Settings::default()
            }))
        };
        let (older, newer) = (save("before"), save("after"));
        // a folder where the new file is written first
        let in_the_way = dir.path().join("settings.toml.tmp");
        std::fs::create_dir(&in_the_way).unwrap();
        assert!(newer.await.is_some());
        std::fs::remove_dir(&in_the_way).unwrap();
        assert!(older.await.is_none());
        assert_eq!(Settings::load(dir.path()).unwrap().name, "before");
    }

    #[tokio::test]
    async fn an_older_save_of_the_settings_never_lands_last() {
        let dir = tempfile::tempdir().unwrap();
        let services = Services::new(
            Identity::load_or_create(dir.path()).unwrap(),
            dir.path().to_path_buf(),
            &dir.path().join("data"),
            BtmFiles {
                config: None,
                store: None,
            },
            Mode::Loopback,
        );
        let save = |name: &str| {
            services.run(Effect::SaveSettings(Settings {
                name: name.into(),
                ..Settings::default()
            }))
        };
        let (older, newer) = (save("before"), save("after"));
        assert!(newer.await.is_none());
        assert!(older.await.is_none());
        assert_eq!(Settings::load(dir.path()).unwrap().name, "after");
    }
}
