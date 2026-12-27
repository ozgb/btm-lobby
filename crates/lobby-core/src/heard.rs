//! Which relays are silent: a publish, or a question for what is only shown, ran out of time. Such a relay is still
//! sent and asked everything, but not waited for once another has done its part.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use nostr::prelude::RelayUrl;

/// Cheap to clone; clones share what is known.
#[derive(Clone, Default)]
pub(crate) struct Heard(Arc<Mutex<HashSet<RelayUrl>>>);

impl Heard {
    pub fn is_silent(&self, url: &RelayUrl) -> bool {
        self.0.lock().expect("heard lock").contains(url)
    }

    pub fn note(&self, url: &RelayUrl, silent: bool) {
        let mut relays = self.0.lock().expect("heard lock");
        if silent {
            relays.insert(url.clone());
        } else {
            relays.remove(url);
        }
    }

    /// Takes in how each relay dealt with an event.
    pub fn sent<T>(&self, took: &HashMap<RelayUrl, T>, failed: &HashMap<RelayUrl, String>) {
        for url in took.keys() {
            self.note(url, false);
        }
        for (url, why) in failed {
            // the sdk's words for a relay that never said whether it took the event. Any other
            // failure may come without a word from the relay, so it changes nothing.
            if why == "timeout" {
                self.note(url, true);
            }
        }
    }
}
