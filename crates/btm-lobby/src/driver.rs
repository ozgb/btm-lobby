//! Runs a [`Lobby`] without a window: effects through [`Services`], subscriptions as tasks.
//! What the iced app does, for tests and tools.

use std::collections::HashMap;

use futures::StreamExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::lobby::{Effect, Lobby, Msg, Sub};
use crate::services::Services;

/// A lobby and its effects, on the current tokio runtime.
pub struct Driver {
    lobby: Lobby,
    services: Services,
    tx: mpsc::UnboundedSender<Msg>,
    rx: mpsc::UnboundedReceiver<Msg>,
    subs: HashMap<Sub, JoinHandle<()>>,
    /// Every message the lobby has taken, oldest first.
    pub log: Vec<String>,
}

impl Driver {
    /// Starts the lobby's first effects and subscriptions.
    pub fn new(lobby: Lobby, services: Services, effects: Vec<Effect>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut d = Self {
            lobby,
            services,
            tx,
            rx,
            subs: HashMap::new(),
            log: Vec::new(),
        };
        d.run(effects);
        d.sync_subscriptions();
        d
    }

    pub fn lobby(&self) -> &Lobby {
        &self.lobby
    }

    /// Gives the lobby a message, as the window would.
    pub fn send(&mut self, msg: Msg) {
        self.log.push(format!("{msg:?}"));
        let effects = self.lobby.update(msg);
        self.run(effects);
        self.sync_subscriptions();
    }

    /// Takes in every message that has arrived; returns how many.
    pub fn pump(&mut self) -> usize {
        let mut n = 0;
        while let Ok(msg) = self.rx.try_recv() {
            self.send(msg);
            n += 1;
        }
        n
    }

    fn run(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            let pending = self.services.run(effect);
            let tx = self.tx.clone();
            tokio::spawn(async move {
                if let Some(msg) = pending.await {
                    let _ = tx.send(msg);
                }
            });
        }
    }

    fn sync_subscriptions(&mut self) {
        let wanted = self.lobby.subscriptions();
        self.subs.retain(|sub, task| {
            let keep = wanted.contains(sub);
            if !keep {
                task.abort();
            }
            keep
        });
        for sub in wanted {
            if self.subs.contains_key(&sub) {
                continue;
            }
            let mut stream = self.services.stream(sub);
            let tx = self.tx.clone();
            let task = tokio::spawn(async move {
                while let Some(msg) = stream.next().await {
                    if tx.send(msg).is_err() {
                        break;
                    }
                }
            });
            self.subs.insert(sub, task);
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        for (_, task) in self.subs.drain() {
            task.abort();
        }
    }
}
