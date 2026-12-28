//! Newer versions of the installed mods, which the player is told of (docs/DESIGN.md 7.5).

use std::collections::{HashMap, HashSet};

use lobby_core::PublicKey;
use lobby_core::marks::ModKey;
use lobby_core::mods::{Digest, ModListing, ModVersion};
use lobby_core::text::clean_text;

use super::mods::{ModEffect, ModLabel, ModRow, Offer};
use super::{Connection, Effect, Lobby};
use crate::packs::{Credit, credit};

/// Seconds between two rounds of asking about every installed mod.
const AGAIN_EVERY: u64 = 60 * 60;
/// The same after no relay answered.
const RETRY_AFTER: u64 = 5 * 60;

/// An installed mod whose publisher has a newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModUpdate {
    /// What the installed version calls itself, as the player knows it by that.
    pub name: String,
    /// The newer version, as a list shows it.
    pub row: ModRow,
    /// The versions of it that are installed.
    installed: Vec<Digest>,
}

/// When to try again what failed, each time after twice as long.
#[derive(Debug, Default)]
struct Retry {
    at: Option<u64>,
    tries: u32,
}

impl Retry {
    /// Things that fail together count as one, at the time the first of them gave.
    fn fail(&mut self, now: u64) {
        if self.at.is_none() {
            let wait = RETRY_AFTER << self.tries.min(4);
            self.at = Some(now + wait.min(AGAIN_EVERY));
            self.tries += 1;
        }
    }

    /// Whether it is time to, which this says once.
    fn is_due(&mut self, now: u64) -> bool {
        self.at.take_if(|at| now >= *at).is_some()
    }
}

/// What the lobby knows about newer versions.
#[derive(Debug, Default)]
pub(super) struct Updates {
    /// The mods asked about in this round.
    asked: HashSet<ModKey>,
    /// Those whose publisher was asked for in this round.
    asked_who: HashSet<Digest>,
    /// Those of both that got no answer, or not a whole one, to ask about at `retry`.
    failed: HashSet<ModKey>,
    failed_who: HashSet<Digest>,
    retry: Retry,
    /// For the follow list, which goes before the rest.
    retry_follows: Retry,
    /// When the next round starts.
    again_at: u64,
    /// The mods whose publishers every connected relay has told in this round.
    told_who: HashSet<Digest>,
    /// The key that alone published a mod, when they last did.
    sole: HashMap<Digest, PublicKey>,
    pub(super) listings: Vec<ModListing>,
    pub(super) versions: Vec<ModVersion>,
    found: Vec<ModUpdate>,
    /// The newest version of each installed one that is older, also when that is here too.
    newer: HashMap<Digest, ModLabel>,
    /// The update each mod had at the last answer about it, so that the desktop is told only of
    /// those that came out since. The window shows the others from its start.
    told: HashMap<ModKey, Option<Digest>>,
}

impl Updates {
    /// Whether an answer about who publishes this mod is still to come.
    pub(super) fn is_asking(&self, d: &Digest) -> bool {
        self.asked_who.contains(d) && !self.failed_who.contains(d)
    }

    fn learn(&mut self, versions: Vec<ModVersion>) {
        let known: HashSet<_> = self.versions.iter().map(|v| v.id).collect();
        let new = versions.into_iter().filter(|v| !known.contains(&v.id));
        self.versions.extend(new);
    }
}

fn key_of(v: &ModVersion) -> Option<ModKey> {
    Some(ModKey {
        author: v.author,
        id: v.mod_id.clone()?,
    })
}

impl Lobby {
    /// The installed mods that have a newer version, by name.
    pub fn mod_updates(&self) -> &[ModUpdate] {
        &self.updates.found
    }

    /// The newest version of an installed mod, when that came out after it.
    pub(super) fn newer_version(&self, d: &Digest) -> Option<&ModLabel> {
        self.updates.newer.get(d)
    }

    /// The version an installed mod is, by the key that publishes it. Anyone can publish the mod
    /// of another, and then an "update" of it, so this is `None` when several strangers do, or
    /// may do.
    fn installed_as(&self, d: &Digest) -> Option<&ModVersion> {
        let same = self.known_versions().filter(|v| v.digest == *d);
        let mut same: Vec<ModVersion> = same.cloned().collect();
        // files that their author published under two ids, and took down under one of them
        let listed = same.iter().filter(|v| !self.is_of_withdrawn(v));
        let listed: HashSet<PublicKey> = listed.map(|v| v.author).collect();
        same.retain(|v| !listed.contains(&v.author) || !self.is_of_withdrawn(v));
        let Credit::One(id) = credit(d, None, &same, &self.me, |pk| self.is_following(pk)) else {
            return None;
        };
        let v = self.known_versions().find(|v| v.id == id)?;
        let is_sole = self.updates.sole.get(d) == Some(&v.author);
        (self.follows_author(&v.author) || is_sole).then_some(v)
    }

    /// Starts a round, in which every mod can be asked about again.
    pub(super) fn restart_updates(&mut self) {
        let u = &mut self.updates;
        u.asked.clear();
        u.asked_who.clear();
        u.failed.clear();
        u.failed_who.clear();
        u.told_who.clear();
        u.retry = Retry::default();
        u.again_at = self.now + AGAIN_EVERY;
    }

    /// A relay is there that wasn't: it may know another publisher of a stranger's mod.
    pub(super) fn relay_is_back(&mut self) -> Vec<Effect> {
        self.updates.sole.clear();
        self.updates.told_who.clear();
        self.updates.asked_who.clear();
        self.updates.failed_who.clear();
        self.settle_updates();
        self.ask_updates()
    }

    /// Asks for the newest version of the installed mods, and first for who publishes those it
    /// isn't known of. Each is asked about once in a round.
    pub(super) fn ask_updates(&mut self) -> Vec<Effect> {
        let online = matches!(self.connection, Connection::Online(_));
        // whose mod it is depends on whom the player follows
        if !online || !self.dms.follows_known || !self.has_scanned_mods() {
            return Vec::new();
        }
        let (mut mods, mut unknown) = (Vec::new(), Vec::new());
        for d in self.installed_mods().into_iter().map(|l| l.digest) {
            let v = self.installed_as(&d);
            // that a stranger is the only one is asked in each round
            if v.is_some_and(|v| self.follows_author(&v.author))
                || self.updates.told_who.contains(&d)
            {
                mods.extend(v.and_then(key_of));
            } else {
                unknown.push(d);
            }
        }
        mods.retain(|k| self.updates.asked.insert(k.clone()));
        unknown.retain(|d| self.updates.asked_who.insert(*d));
        let mut fx = Vec::new();
        if !unknown.is_empty() {
            fx.push(Effect::Mods(ModEffect::Publishers {
                digests: unknown,
                followed: self.followed_authors(),
            }));
        }
        if !mods.is_empty() {
            fx.push(Effect::Mods(ModEffect::Updates(mods)));
        }
        fx
    }

    pub(super) fn tick_updates(&mut self) -> Vec<Effect> {
        let u = &mut self.updates;
        if !matches!(self.connection, Connection::Online(_)) {
            return Vec::new();
        }
        if !self.dms.follows_known {
            let is_due = u.retry_follows.is_due(self.now);
            return is_due.then_some(Effect::FetchFollows).into_iter().collect();
        }
        if self.now >= u.again_at {
            self.restart_updates();
        } else if u.retry.is_due(self.now) {
            for k in u.failed.drain() {
                u.asked.remove(&k);
            }
            for d in u.failed_who.drain() {
                u.asked_who.remove(&d);
            }
        } else {
            return Vec::new();
        }
        self.ask_updates()
    }

    /// The follow list, which all of this waits for, couldn't be read. The player is told the
    /// first time only.
    pub(super) fn follows_failed(&mut self, why: &str) -> Vec<Effect> {
        let says = format!("Could not read your follows: {why}");
        if self.dms.follows_known {
            // those read before will do
            let mut fx = self.fail(&says);
            fx.extend(self.ask_updates());
            return fx;
        }
        let is_first = self.updates.retry_follows.tries == 0;
        self.updates.retry_follows.fail(self.now);
        if is_first {
            self.fail(&says)
        } else {
            Vec::new()
        }
    }

    /// Who publishes these installed mods, and whether the relays told all they know.
    pub(super) fn got_publishers(
        &mut self,
        digests: Vec<Digest>,
        result: Result<(Vec<ModVersion>, bool), String>,
    ) -> Vec<Effect> {
        let Ok((versions, is_whole)) = result else {
            self.updates.failed_who.extend(digests);
            self.updates.retry.fail(self.now);
            return Vec::new();
        };
        self.updates.learn(versions.clone());
        for d in &digests {
            let of = versions.iter().filter(|v| v.digest == *d);
            let by: HashSet<PublicKey> = of.map(|v| v.author).collect();
            match by.iter().next() {
                Some(one) if is_whole && by.len() == 1 => self.updates.sole.insert(*d, *one),
                _ => self.updates.sole.remove(d),
            };
        }
        if is_whole {
            self.updates.told_who.extend(&digests);
        } else {
            self.updates.failed_who.extend(&digests);
            self.updates.retry.fail(self.now);
        }
        // of the others a relay that didn't answer may know more
        let known = |d: &Digest| versions.iter().any(|v| v.digest == *d);
        let told = digests.into_iter().filter(|d| is_whole || known(d));
        let told = told.collect();
        self.found_versions(told, versions)
    }

    pub(super) fn got_updates(
        &mut self,
        mods: Vec<ModKey>,
        result: Result<(Vec<ModListing>, Vec<ModVersion>), String>,
    ) -> Vec<Effect> {
        let u = &mut self.updates;
        let Ok((listings, versions)) = result else {
            u.failed.extend(mods);
            u.retry.fail(self.now);
            return Vec::new();
        };
        self.learn_history(listings, versions);

        let mut came = Vec::new();
        for k in mods {
            let mut found = self.updates.found.iter();
            let update = found.find(|u| u.row.key.as_ref() == Some(&k));
            let now = update.map(|u| u.row.label.digest);
            let name = update.map(|u| u.name.clone());
            let before = self.updates.told.insert(k, now);
            if now.is_some() && before.is_some_and(|b| b != now) {
                came.extend(name);
            }
        }
        self.notify_updates(&came).into_iter().collect()
    }

    /// Adds what the relays said of some mods to what is known.
    pub(super) fn learn_history(&mut self, listings: Vec<ModListing>, versions: Vec<ModVersion>) {
        let u = &mut self.updates;
        // a relay that was behind doesn't take back what another said before
        let before = std::mem::take(&mut u.listings);
        u.listings = ModListing::newest(before.into_iter().chain(listings));
        u.learn(versions);
        self.settle_updates();
    }

    /// The mod list came, which can be newer than the last answer about the installed mods.
    pub(super) fn learn_listed(&mut self) {
        let installed = self.mods.installed.iter();
        let keys: HashSet<ModKey> = installed
            .filter_map(|m| key_of(self.installed_as(&m.digest)?))
            .collect();
        let listings = self.mods.listings.iter();
        let listings: Vec<ModListing> = listings
            .filter(|l| keys.contains(&ModKey::from(*l)))
            .cloned()
            .collect();
        let versions = self.mods.listed.iter();
        let versions: Vec<ModVersion> = versions
            .filter(|v| key_of(v).is_some_and(|k| keys.contains(&k)))
            .cloned()
            .collect();
        self.learn_history(listings, versions);
    }

    /// When a mod's author first published a version. The same files can be published again
    /// later, to correct the listing or to go back to them.
    pub(super) fn first_published(&self, key: &ModKey, d: &Digest) -> Option<u64> {
        let of = |v: &&ModVersion| v.digest == *d && key_of(v).as_ref() == Some(key);
        self.known_versions().filter(of).map(|v| v.created_at).min()
    }

    /// Works out again which installed mods have a newer version.
    pub(super) fn settle_updates(&mut self) {
        // by mod, when the newest version here came out, its name and when each version here did
        type Here = (u64, String, Vec<(Digest, u64)>);
        let mut installed: HashMap<ModKey, Here> = HashMap::new();
        for m in &self.mods.installed {
            let Some(key) = self.installed_as(&m.digest).and_then(key_of) else {
                continue;
            };
            let at = self.first_published(&key, &m.digest).unwrap_or_default();
            let (newest, name, all) = installed.entry(key).or_default();
            all.push((m.digest, at));
            if name.is_empty() || at > *newest {
                (*newest, *name) = (at, clean_text(&m.manifest.name, 64));
            }
        }
        let u = &self.updates;
        let rows = self.rows_of(&u.listings, &u.versions, |_| true).into_iter();
        let mut newer = HashMap::new();
        let found = rows.filter_map(|mut row| {
            let key = row.key.as_ref()?;
            let (at, name, all) = installed.get(key)?;
            let out = self.first_published(key, &row.label.digest)?;
            let older = all.iter().filter(|(_, came)| out > *came);
            newer.extend(older.map(|(d, _)| (*d, row.label.clone())));
            // the author may have gone back to an older one, or the relays be behind
            let is_newer = out > *at;
            let is_here = self.installed_mod(&row.label.digest).is_some();
            (is_newer && !is_here).then(|| {
                row.offer = Offer::Update;
                ModUpdate {
                    name: name.clone(),
                    row,
                    installed: all.iter().map(|(d, _)| *d).collect(),
                }
            })
        });
        let mut found: Vec<ModUpdate> = found.collect();
        found.sort_by_key(|u| u.name.to_lowercase());
        self.updates.found = found;
        self.updates.newer = newer;
    }

    /// Adds the installed mods that aren't in `rows`, the list's, and puts the newer version of
    /// each that has one in its place, to update to, and those first.
    pub(super) fn with_updates(&self, mut rows: Vec<ModRow>) -> Vec<ModRow> {
        let found = &self.updates.found;
        let updated = found.iter().flat_map(|u| u.installed.iter().copied());
        rows.extend(self.unlisted_mods_but(&updated.collect()));
        for u in found {
            match rows.iter().position(|r| r.key == u.row.key) {
                Some(at) => rows[at] = u.row.clone(),
                None => rows.push(u.row.clone()),
            }
        }
        rows.sort_by_key(|r| r.offer != Offer::Update);
        rows
    }
}
