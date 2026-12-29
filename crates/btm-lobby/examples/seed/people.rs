use btm_lobby::store::sha256;
use lobby_core::{Identity, PublicKey};
use nostr_sdk::prelude::Keys;

pub const MINUTE: u64 = 60;
pub const HOUR: u64 = 60 * MINUTE;
pub const DAY: u64 = 24 * HOUR;

pub struct Person {
    /// Its key is made from this.
    seed: &'static str,
    /// The name on its profile, if it has one.
    pub name: Option<&'static str>,
    /// By their places in [`PEOPLE`].
    pub follows: &'static [usize],
    /// To `--me`, and how long ago in seconds; only the first [`FRIENDS`] write.
    pub writes: &'static [(u64, &'static str)],
}

/// How many of [`PEOPLE`] follow `--me`.
pub const FRIENDS: usize = 4;

pub const PEOPLE: [Person; 10] = [
    Person {
        seed: "ann",
        name: Some("Ann"),
        follows: &[1, 2, 3, 4, 5],
        writes: &[
            (2 * DAY, "Good game last night!"),
            (2 * DAY - MINUTE, "Your second factory won it."),
            (
                3 * HOUR,
                "Again tonight? I made a pack of the mods we talked about.",
            ),
        ],
    },
    Person {
        seed: "bob",
        name: Some("Bob"),
        follows: &[0, 2],
        writes: &[(
            5 * HOUR,
            "Which map was that, with the metal on the ridges?\nI can't find it any more.",
        )],
    },
    Person {
        seed: "cleo",
        name: Some("Cleo"),
        follows: &[0, 1, 3],
        writes: &[(
            20 * MINUTE,
            "The mod guide is at https://github.com/ozgb/btm-lobby/blob/main/docs/MOD_AUTHORS.md",
        )],
    },
    Person {
        seed: "dmitri",
        name: Some("Dmitri"),
        follows: &[0, 2, 6],
        writes: &[],
    },
    Person {
        seed: "esra",
        name: Some("Esra"),
        follows: &[0, 7],
        writes: &[],
    },
    Person {
        seed: "farid",
        name: Some("Farid"),
        follows: &[0, 1],
        writes: &[],
    },
    Person {
        seed: "greta",
        name: Some("Greta"),
        follows: &[3],
        writes: &[],
    },
    Person {
        seed: "hiro",
        name: Some("ひろ"),
        follows: &[4],
        writes: &[],
    },
    Person {
        seed: "long",
        name: Some("The Exceptionally Long-Winded Commander of the Northern Reaches"),
        follows: &[0, 1, 2, 3, 4, 5, 6, 7, 9],
        writes: &[],
    },
    Person {
        seed: "nameless",
        name: None,
        follows: &[],
        writes: &[],
    },
];

impl Person {
    pub fn keys(&self) -> Keys {
        let secret = sha256(format!("btm-lobby made-up player: {}", self.seed).as_bytes());
        Keys::parse(&secret.to_string()).expect("a digest is a secret key")
    }

    pub fn identity(&self) -> Identity {
        self.keys().into()
    }

    pub fn key(&self) -> PublicKey {
        self.keys().public_key()
    }
}
