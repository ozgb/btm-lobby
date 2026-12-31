//! Small mods that btm really loads, made here so that nobody else's are needed.

use btm_lobby::store::sha256;
use lobby_core::mods::{Digest, ModDraft, PartSources, RoomMod, Topic, base_url, source_url};
use serde_json::{Value, json};

use crate::Res;

pub struct Mod {
    /// Its place in `PEOPLE`.
    pub author: usize,
    pub id: &'static str,
    name: &'static str,
    description: &'static str,
    topics: &'static [Topic],
    /// Oldest first.
    pub versions: &'static [&'static str],
    what: What,
    readme: Option<&'static str>,
    /// Its author hasn't taken it down.
    pub listed: bool,
}

enum What {
    /// The answer of btm's hook VeterancyLevel for the use `of`.
    Level {
        of: u8,
        level: u16,
    },
    /// In percent.
    Income(u16),
    MaxUnits(u16),
    Clock,
    Ducks,
}

const README: &str = "# Thick armour

Every unit takes **less damage**, whatever its type.

## Settings

| Setting | What it does |
| --- | --- |
| `level` | 0 is the game's own armour, 25 is no damage at all |

- Works with every map
- Works with [other mods](https://github.com/ozgb/btm) that leave the armour alone

> Commanders are units too.
";

pub const MODS: &[Mod] = &[
    Mod {
        author: 0,
        id: "thick-armour",
        name: "Thick armour",
        description: "Every unit takes less damage, so battles last longer.",
        topics: &[Topic::Units, Topic::Gameplay],
        versions: &["1.0", "1.1", "2.0"],
        what: What::Level { of: 1, level: 10 },
        readme: Some(README),
        listed: true,
    },
    Mod {
        author: 0,
        id: "large-armies",
        name: "Large armies",
        description: "Up to 1500 units for each player.",
        topics: &[Topic::Gameplay],
        versions: &["1.0"],
        what: What::MaxUnits(1500),
        readme: None,
        listed: true,
    },
    Mod {
        author: 1,
        id: "quick-reload",
        name: "Quick reload",
        description: "Every unit reloads faster.",
        topics: &[Topic::Units],
        versions: &["0.9", "1.0"],
        what: What::Level { of: 2, level: 8 },
        readme: None,
        listed: true,
    },
    Mod {
        author: 1,
        id: "heavy-shells",
        name: "Heavy shells",
        description: "Every unit deals more damage.",
        topics: &[Topic::Units],
        versions: &["1.0"],
        what: What::Level { of: 0, level: 8 },
        readme: None,
        listed: true,
    },
    Mod {
        author: 2,
        id: "match-clock",
        name: "Match clock",
        description: "Shows how long the match has run, in the corner you choose.",
        topics: &[Topic::Interface],
        versions: &["1.0", "1.1"],
        what: What::Clock,
        readme: Some("# Match clock\n\nPick the corner in the mod's settings. Only you see it."),
        listed: true,
    },
    Mod {
        author: 2,
        id: "rich-seams",
        name: "Rich seams",
        description: "Every player earns one and a half times the usual.",
        topics: &[Topic::Gameplay, Topic::Maps],
        versions: &["1.0"],
        what: What::Income(150),
        readme: None,
        listed: true,
    },
    Mod {
        author: 3,
        id: "poor-seams",
        name: "Poor seams",
        description: "Every player earns half the usual, for slow games.",
        topics: &[Topic::Gameplay, Topic::Maps],
        versions: &["1.0"],
        what: What::Income(50),
        readme: None,
        listed: true,
    },
    Mod {
        author: 3,
        id: "sitting-ducks",
        name: "Sitting ducks",
        description: "Two AIs that never give an order, to practise against.",
        topics: &[Topic::Gameplay],
        versions: &["1.0"],
        what: What::Ducks,
        readme: None,
        listed: true,
    },
    Mod {
        author: 4,
        id: "true-aim",
        name: "True aim",
        description: "Shots land closer to what they were aimed at.",
        topics: &[Topic::Units],
        versions: &["1.0"],
        what: What::Level { of: 3, level: 4 },
        readme: None,
        listed: true,
    },
    Mod {
        author: 4,
        id: "sharp-eyes",
        name: "Sharp eyes",
        description: "Every unit aims ahead of a moving target.",
        topics: &[Topic::Units],
        versions: &["1.0"],
        what: What::Level { of: 4, level: 1 },
        readme: None,
        listed: true,
    },
    Mod {
        author: 5,
        id: "slow-capture",
        name: "Slow capture",
        description: "Capturing a unit takes three times as long.",
        topics: &[Topic::Gameplay],
        versions: &["1.0"],
        what: What::Level { of: 5, level: 20 },
        readme: None,
        listed: true,
    },
    Mod {
        author: 5,
        id: "quick-reclaim",
        name: "Quick reclaim",
        description: "Wrecks are gone in no time.",
        topics: &[Topic::Gameplay],
        versions: &["1.0"],
        what: What::Level { of: 6, level: 4 },
        readme: None,
        listed: true,
    },
    Mod {
        author: 6,
        id: "huge-armies",
        name: "Huge armies",
        description: "Up to 5000 units for each player. Bring a fast computer and a lot of patience, and tell the others before you start. Bring a fast computer and a lot of patience, and tell the others before you start. Bring a fast computer and a lot of patience, and tell the others before you start. Bring a fast computer and a lot of patience, and tell the others before you start. Bring a fast computer and a lot of patience, and tell the others before you start.",
        topics: &[Topic::Gameplay, Topic::Conversion],
        versions: &["0.1-rc.1"],
        what: What::MaxUnits(5000),
        readme: None,
        listed: true,
    },
    Mod {
        author: 7,
        id: "small-armies",
        name: "Small armies",
        description: "",
        topics: &[],
        versions: &["1.0"],
        what: What::MaxUnits(250),
        readme: None,
        listed: true,
    },
    Mod {
        author: 9,
        id: "no-armour",
        name: "No armour",
        description: "By a player without a profile.",
        topics: &[Topic::Units],
        versions: &["1.0"],
        what: What::Level { of: 1, level: 0 },
        readme: None,
        listed: true,
    },
    Mod {
        author: 6,
        id: "old-armour",
        name: "Old armour",
        description: "Taken down by its author.",
        topics: &[Topic::Units],
        versions: &["1.0"],
        what: What::Level { of: 1, level: 5 },
        readme: None,
        listed: false,
    },
];

pub fn named(id: &str) -> &'static Mod {
    MODS.iter()
        .find(|m| m.id == id)
        .expect("a mod with this id")
}

impl Mod {
    fn script(&self) -> Option<String> {
        Some(match self.what {
            What::Level { of, .. } => {
                format!("local USE = {of}\n{}", include_str!("mods/level.lua"))
            }
            What::Income(_) => include_str!("mods/income.lua").into(),
            What::Clock => include_str!("mods/clock.lua").into(),
            What::Ducks => include_str!("mods/ducks.lua").into(),
            What::MaxUnits(_) => return None,
        })
    }

    fn manifest(&self, version: &str) -> Vec<u8> {
        let mut m = json!({
            "format": 1,
            "name": self.name,
            "version": version,
            "parts": [],
        });
        if let Some(script) = self.script() {
            let digest = sha256(script.as_bytes()).to_string();
            m["parts"] = json!([{"kind": "lua", "name": "main.lua", "digest": digest}]);
        }
        let hook = |m: &mut Value, name: &str| {
            m["requires"] = json!({"hooks": 1, "lua": 1});
            m["hooks"] = json!([{"hook": name, "part": "main.lua"}]);
            m["lua_memory"] = json!(1 << 20);
        };
        let number = |name: &str, default: u16, max: u16| json!([{"name": name, "type": "int", "default": default, "min": 0, "max": max}]);
        match self.what {
            What::Level { level, .. } => {
                hook(&mut m, "VeterancyLevel");
                m["settings"] = number("level", level, 25);
            }
            What::Income(percent) => {
                hook(&mut m, "ResourceIncome");
                m["settings"] = number("percent", percent, 1000);
            }
            What::Ducks => {
                hook(&mut m, "ComputerTurn");
                m["computers"] = json!([
                    {"name": "duck", "title": "Duck"},
                    {"name": "goose", "title": "Goose"},
                ]);
            }
            What::MaxUnits(n) => {
                m["requires"] = json!({"options": 1});
                m["options"] = json!({"sizes": {"max_units": n}});
            }
            What::Clock => {
                m["requires"] = json!({"client_lua": 1});
                m["parts"][0]["synced"] = json!(false);
                m["settings"] = json!([{
                    "name": "corner",
                    "type": "choice",
                    "scope": "client",
                    "choices": ["top left", "top right", "bottom left", "bottom right"],
                    "default": "top right",
                }]);
            }
        }
        m.to_string().into_bytes()
    }

    fn folder(&self, version: &str) -> String {
        format!("/{}/{version}/", self.id)
    }

    /// The files of a version by their paths on the server.
    pub fn files(&self, version: &str) -> Vec<(String, Vec<u8>)> {
        let folder = self.folder(version);
        let script = self.script();
        let script = script.map(|s| (format!("{folder}main.lua"), s.into_bytes()));
        let manifest = (format!("{folder}mod.json"), self.manifest(version));
        script.into_iter().chain([manifest]).collect()
    }

    /// `server` is where [`Self::files`] are.
    pub fn draft(&self, version: &str, server: &str) -> Res<ModDraft> {
        let manifest = self.manifest(version);
        let folder = format!("{server}{}", self.folder(version));
        Ok(ModDraft {
            mod_id: self.id.into(),
            digest: sha256(&manifest),
            size: manifest.len() as u64,
            name: self.name.into(),
            version: version.into(),
            url: source_url(&format!("{folder}mod.json")).ok_or("a bad URL")?,
            sources: PartSources {
                base: base_url(&folder),
                ..PartSources::default()
            },
            description: self.description.into(),
            readme: self.readme.map(Into::into),
            topics: self.topics.to_vec(),
        })
    }

    /// Its latest version, as a room or a pack has it.
    pub fn in_room(&self) -> RoomMod {
        RoomMod::new(self.latest())
    }

    pub fn latest(&self) -> Digest {
        sha256(&self.manifest(self.versions[self.versions.len() - 1]))
    }
}
