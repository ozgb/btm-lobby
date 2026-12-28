//! The mod manifest (btm's `specs/mods.md`, section 2): reading and checking it. From btm's core/src/mods/manifest.rs at
//! v0.2.0, `description` and `readme` from after it, and `pictures` and `shader` parts from v0.5.0, so that the lobby takes and refuses the same
//! manifests as the btm that will load them.
mod json;

use std::collections::BTreeMap;

use json::{Json, JsonError};
use lobby_core::mods::{DESCRIPTION_MAX, Digest, is_computer_name};
use lobby_core::protocol::Rgb;

/// The hook points of the `hooks` group, version 1.3 (`specs/hooks.md`, sections 3.5 and 4.9): name, id, the range of the
/// subject, and whether the subject has custom keys.
const HOOKS: [(&str, u32, u32, bool); 19] = [
    ("CanTarget", 1, 256, true),
    ("CobGetValue", 2, 65536, false),
    ("CobSetValue", 3, 65536, false),
    ("UnitCreated", 4, 65536, true),
    ("AllowReclaim", 5, 65536, true),
    ("CanFire", 6, 256, true),
    ("CanReachOutOfWater", 7, 256, true),
    ("ProjectileLeavesWater", 8, 256, true),
    ("VeterancyLevel", 9, 65536, true),
    ("DeathWeapon", 10, 65536, true),
    ("GameFrame", 11, 32, false),
    ("UnitFinished", 12, 65536, true),
    ("UnitDestroyed", 13, 65536, true),
    ("UnitTransfer", 14, 65536, true),
    ("UnitDamaged", 15, 65536, true),
    ("DamageAmount", 16, 65536, true),
    ("WeaponFired", 17, 256, true),
    ("WeaponSlotsForOrder", 18, 65536, true),
    ("ResourceIncome", 19, 32, false),
];

/// The shader parts a mod may have, and the pictures one of them may read.
const MAX_SHADERS: usize = 64;
const READS: usize = 8;
/// The most corners of a shader's shapes, always a multiple of 3.
const MAX_CORNERS: i64 = 36;
/// The pictures a mod may have, the longest side of one with a size of its own, and the levels that this one has.
const MAX_PICTURES: usize = 48;
const MAX_SIDE: i64 = 4096;
const MAX_LEVELS: i64 = 13;
/// What the sides of the view are divided by in a size that goes by it.
const PARTS: [&str; 7] = ["", "/2", "/4", "/8", "/16", "/32", "/64"];

/// The AIs a mod may offer, and the hook that asks them for their turn.
const MAX_COMPUTERS: usize = 16;
const COMPUTER_TURN: &str = "ComputerTurn";

/// A name folded for the data namespace (section 4.4): `\\` becomes `/` and ASCII letters upper case.
pub(crate) fn fold(name: &[u8]) -> Vec<u8> {
    name.iter()
        .map(|&b| {
            if b == b'\\' {
                b'/'
            } else {
                b.to_ascii_uppercase()
            }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub enum PartKind {
    Data {
        path: String,
        synced: bool,
    },
    Lua {
        name: String,
        synced: bool,
    },
    Module {
        name: String,
        replaces: Option<String>,
        fuel_budget: u32,
        imports: Vec<String>,
    },
    /// A WGSL file for btm's renderer, which only the player's own machine uses.
    Shader {
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub kind: PartKind,
    pub digest: Digest,
    /// The boolean client setting an unsynced part is used with: always when None.
    pub when: Option<String>,
}

impl Part {
    pub fn synced(&self) -> bool {
        !matches!(
            self.kind,
            PartKind::Data { synced: false, .. }
                | PartKind::Lua { synced: false, .. }
                | PartKind::Shader { .. }
        )
    }

    /// The name of a `lua`, `shader` or `module` part.
    pub fn name(&self) -> Option<&str> {
        match &self.kind {
            PartKind::Lua { name, .. }
            | PartKind::Shader { name }
            | PartKind::Module { name, .. } => Some(name),
            PartKind::Data { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    Subjects(Vec<i64>),
    Key(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Handler {
    pub hook: String,
    pub part: String,
    pub export: Option<String>,
    pub filter: Option<Filter>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SettingKind {
    Bool { default: bool },
    Int { default: i32, min: i32, max: i32 },
    Choice { default: u32, choices: Vec<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    pub name: String,
    pub kind: SettingKind,
}

/// An AI the mod offers for a computer player.
#[derive(Clone, Debug, PartialEq)]
pub struct Computer {
    pub name: String,
    /// What players see; it can be all spaces.
    pub title: String,
    /// The colour its seat starts with.
    pub color: Option<Rgb>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    /// Empty when the manifest has none.
    pub description: String,
    /// The path of the mod's README in its folder: not a part, so the store never has it.
    pub readme: Option<String>,
    pub parts: Vec<Part>,
    pub requires: Vec<(String, i64)>,
    /// Each option with its integers, `None` when it isn't made of them, and one inside another as
    /// `sizes.max_units`. Which there are
    /// depends on the build of btm.
    pub options: Vec<(String, Option<Vec<i64>>)>,
    pub data_keys: Option<(Vec<String>, Vec<String>)>,
    /// The files and directories of the game's own data that the set doesn't see.
    pub hides: Vec<String>,
    pub hooks: Vec<Handler>,
    /// The settings of scope `synced`: the only ones the set's encoding, the match text and the region hold.
    pub settings: Vec<Setting>,
    /// The settings of scope `client`, which each player picks for itself.
    pub client_settings: Vec<Setting>,
    pub computers: Vec<Computer>,
    /// Those given by number; the ones given by name aren't kept.
    pub sends: Vec<i32>,
    pub store: u32,
    pub lua_memory: Option<i64>,
    /// The top-level keys the manifest has.
    pub keys: Vec<String>,
}

/// Why a manifest is refused: the mod's name and version when they could be read, and what is wrong.
#[derive(Debug, PartialEq)]
pub struct Bad {
    pub who: Option<(String, String)>,
    pub what: String,
}

fn people_text(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.len()) && s.bytes().all(|b| b >= 0x20 && b != 0x7f)
}

fn ident(s: &str, extra: &[u8]) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || extra.contains(&b))
}

/// Whether the path is a file the simulation and the presentation must read alike (`specs/mods.md`, section 2). Each numbers the unit
/// types, sounds, features and model pieces from its own files and they pass each other the numbers, and the simulation takes what
/// the menus and side panels send it without checking that its own files offer it.
fn read_by_both(path: &str) -> bool {
    let p = fold(path.as_bytes());
    let panel = |s: &[u8]| {
        !s.contains(&b'/')
            && (s.ends_with(b"GEN")
                || s.ends_with(b"DL")
                || s.last().is_some_and(u8::is_ascii_digit))
    };
    [&b".TDF"[..], b".FBI", b".COB", b".OTA", b".TNT"]
        .iter()
        .any(|e| p.ends_with(e))
        || p.strip_prefix(b"GUIS/")
            .and_then(|f| f.strip_suffix(b".GUI"))
            .is_some_and(panel)
}

fn data_path(s: &str) -> bool {
    (1..=255).contains(&s.len())
        && s.bytes()
            .all(|b| (0x20..=0x7e).contains(&b) && !matches!(b, b'\\' | b':' | b'*' | b'?'))
        && s.split('/')
            .all(|c| !c.is_empty() && c != "." && c != ".." && c.trim_matches(' ') == c)
}

/// The fields of an object, checked against the keys it may have.
struct Obj<'a> {
    at: String,
    fields: &'a [(String, Json)],
}

impl<'a> Obj<'a> {
    fn new(at: &str, v: &'a Json, allowed: &[&str]) -> Result<Obj<'a>, String> {
        let Json::Obj(fields) = v else {
            return Err(format!("{at} is not an object"));
        };
        if let Some((k, _)) = fields.iter().find(|(k, _)| !allowed.contains(&k.as_str())) {
            return Err(format!(
                "key {} is not a key of {}",
                join(at, k),
                if at.is_empty() { "the manifest" } else { at }
            ));
        }
        Ok(Obj {
            at: at.to_string(),
            fields,
        })
    }
    fn key(&self, k: &str) -> String {
        join(&self.at, k)
    }
    fn get(&self, k: &str) -> Option<&'a Json> {
        self.fields.iter().find(|(n, _)| n == k).map(|(_, v)| v)
    }
    fn need(&self, k: &str) -> Result<&'a Json, String> {
        self.get(k)
            .ok_or_else(|| format!("key {} is missing", self.key(k)))
    }
    fn str_of(&self, k: &str, v: &'a Json) -> Result<&'a str, String> {
        match v {
            Json::Str(s) => Ok(s),
            _ => Err(format!("key {} is not a string", self.key(k))),
        }
    }
    fn int_of(&self, k: &str, v: &Json, lo: i64, hi: i64) -> Result<i64, String> {
        match v.int() {
            Some(n) if (lo..=hi).contains(&n) => Ok(n),
            _ => Err(format!(
                "key {} is not an integer from {lo} to {hi}",
                self.key(k)
            )),
        }
    }
    fn arr_of(&self, k: &str, v: &'a Json, max: usize) -> Result<&'a [Json], String> {
        match v {
            Json::Arr(a) if a.len() <= max => Ok(a),
            Json::Arr(_) => Err(format!("key {} has more than {max} entries", self.key(k))),
            _ => Err(format!("key {} is not an array", self.key(k))),
        }
    }
}

fn join(at: &str, k: &str) -> String {
    if at.is_empty() {
        k.to_string()
    } else {
        format!("{at}.{k}")
    }
}

/// Reads and checks a manifest's text: the JSON, every key and its limits (section 2).
pub fn read(bytes: &[u8]) -> Result<Manifest, Bad> {
    let v = match json::parse(bytes) {
        Ok(v) => v,
        Err(JsonError::Syntax) => {
            return Err(Bad {
                who: None,
                what: "the manifest is not a JSON text".to_string(),
            });
        }
        Err(JsonError::Duplicate(k)) => {
            return Err(Bad {
                who: None,
                what: format!("key {k} is given twice"),
            });
        }
    };
    let Json::Obj(_) = &v else {
        return Err(Bad {
            who: None,
            what: "the manifest is not a JSON object".to_string(),
        });
    };
    let who = who_of(&v);
    check(&v).map_err(|what| Bad { who, what })
}

fn who_of(v: &Json) -> Option<(String, String)> {
    let Json::Obj(f) = v else { return None };
    let get = |k: &str| {
        f.iter().find(|(n, _)| n == k).and_then(|(_, v)| {
            if let Json::Str(s) = v {
                Some(s.clone())
            } else {
                None
            }
        })
    };
    let (n, ver) = (get("name")?, get("version")?);
    (people_text(&n, 64) && people_text(&ver, 32)).then_some((n, ver))
}

fn integers(v: &Json) -> Option<Vec<i64>> {
    match v {
        Json::Arr(a) => a.iter().map(Json::int).collect(),
        _ => v.int().map(|n| vec![n]),
    }
}

fn check(v: &Json) -> Result<Manifest, String> {
    let Json::Obj(fields) = v else {
        return Err("the manifest is not a JSON object".to_string());
    };
    // a key of a later btm is left to `Interfaces::refusal`
    let o = Obj {
        at: String::new(),
        fields,
    };
    let mut m = Manifest {
        keys: o.fields.iter().map(|(k, _)| k.clone()).collect(),
        ..Default::default()
    };
    if o.need("format")?.int() != Some(1) {
        return Err("key format is not 1".to_string());
    }
    m.name = o.str_of("name", o.need("name")?)?.to_string();
    if !people_text(&m.name, 64) {
        return Err("key name is not 1 to 64 bytes of text".to_string());
    }
    m.version = o.str_of("version", o.need("version")?)?.to_string();
    if !people_text(&m.version, 32) {
        return Err("key version is not 1 to 32 bytes of text".to_string());
    }
    if let Some(d) = o.get("description") {
        m.description = o.str_of("description", d)?.to_string();
        if m.description.chars().count() > DESCRIPTION_MAX || !people_text(&m.description, 2000) {
            return Err(format!(
                "key description is not 1 to {DESCRIPTION_MAX} characters of text"
            ));
        }
    }
    if let Some(r) = o.get("readme") {
        let path = o.str_of("readme", r)?;
        if !data_path(path) {
            return Err("key readme is not a path in the mod's folder, such as README.md".into());
        }
        m.readme = Some(path.to_string());
    }
    let mut pictures: Vec<Picture> = Vec::new();
    if let Some(p) = o.get("pictures") {
        for (i, x) in o.arr_of("pictures", p, MAX_PICTURES)?.iter().enumerate() {
            let p = picture(&format!("pictures[{i}]"), x)?;
            if pictures.iter().any(|e| e.name == p.name) {
                return Err(format!(
                    "key pictures[{i}].name repeats the name {}",
                    p.name
                ));
            }
            pictures.push(p);
        }
    }
    let mut shaders: Vec<(usize, Shader)> = Vec::new();
    for (i, p) in o
        .arr_of("parts", o.need("parts")?, 4096)?
        .iter()
        .enumerate()
    {
        let (part, shader) = part(&format!("parts[{i}]"), p, &pictures)?;
        m.parts.push(part);
        shaders.extend(shader.map(|s| (i, s)));
    }
    let mut names: Vec<&str> = Vec::new();
    for (i, p) in m.parts.iter().enumerate() {
        if let Some(n) = p.name() {
            if names.contains(&n) {
                return Err(format!("key parts[{i}].name repeats the name {n}"));
            }
            names.push(n);
        }
    }
    if shaders.len() > MAX_SHADERS {
        return Err(format!(
            "key parts has more than {MAX_SHADERS} shader parts"
        ));
    }
    under_the_fog(&pictures, &shaders)?;
    if let Some(r) = o.get("requires") {
        let Json::Obj(fields) = r else {
            return Err("key requires is not an object".to_string());
        };
        for (k, n) in fields {
            m.requires.push((
                k.clone(),
                o.int_of(&format!("requires.{k}"), n, 1, i64::MAX)?,
            ));
        }
    }
    if let Some(op) = o.get("options") {
        let Json::Obj(fields) = op else {
            return Err("key options is not an object".to_string());
        };
        for (k, val) in fields {
            if k == "cob_value_sets" {
                o.arr_of("options.cob_value_sets", val, 2)?;
            }
            match val {
                Json::Obj(inner) if !inner.is_empty() => {
                    let of = |(n, v): &(String, Json)| (format!("{k}.{n}"), integers(v));
                    m.options.extend(inner.iter().map(of));
                }
                _ => m.options.push((k.clone(), integers(val))),
            }
        }
    }
    if let Some(dk) = o.get("data_keys") {
        let d = Obj::new("data_keys", dk, &["unit", "weapon"])?;
        let mut lists = (Vec::new(), Vec::new());
        for (k, list) in [("unit", &mut lists.0), ("weapon", &mut lists.1)] {
            if let Some(a) = d.get(k) {
                for n in d.arr_of(k, a, usize::MAX)? {
                    let s = d.str_of(k, n)?;
                    if !ident(s, &[]) {
                        return Err(format!(
                            "key data_keys.{k} has a key name that is not 1 to 64 letters, digits and _"
                        ));
                    }
                    list.push(s.to_string());
                }
            }
        }
        m.data_keys = Some(lists);
    }
    if let Some(h) = o.get("hides") {
        for (i, x) in o.arr_of("hides", h, 256)?.iter().enumerate() {
            let p = o.str_of("hides", x)?;
            if !data_path(p) {
                return Err(format!(
                    "key hides[{i}] is not a path of the game's namespace"
                ));
            }
            m.hides.push(p.to_string());
        }
    }
    if let Some(h) = o.get("hooks") {
        for (i, x) in o.arr_of("hooks", h, usize::MAX)?.iter().enumerate() {
            m.hooks.push(handler(&format!("hooks[{i}]"), x)?);
        }
    }
    if let Some(s) = o.get("settings") {
        for (i, x) in o.arr_of("settings", s, 64)?.iter().enumerate() {
            let (s, client) = setting(&format!("settings[{i}]"), x)?;
            if m.settings
                .iter()
                .chain(&m.client_settings)
                .any(|e| e.name == s.name)
            {
                return Err(format!(
                    "key settings[{i}].name repeats the name {}",
                    s.name
                ));
            }
            if client {
                m.client_settings.push(s);
            } else {
                m.settings.push(s);
            }
        }
    }
    for (i, p) in m.parts.iter().enumerate() {
        if let Some(w) = &p.when
            && !m
                .client_settings
                .iter()
                .any(|s| s.name == *w && matches!(s.kind, SettingKind::Bool { .. }))
        {
            return Err(format!(
                "key parts[{i}].when names {w:?}, which is not a bool setting of scope client"
            ));
        }
    }
    if let Some(c) = o.get("computers") {
        let list = o.arr_of("computers", c, MAX_COMPUTERS)?;
        if list.is_empty() {
            return Err("key computers is empty".to_string());
        }
        for (i, x) in list.iter().enumerate() {
            let c = computer(&format!("computers[{i}]"), x)?;
            // a btm that knows `computers` need not know these, and then refuses the mod
            for (key, whole) in [("player", "computers.player"), ("color", "computers.color")] {
                if has_key(x, key) && !m.keys.iter().any(|k| k == whole) {
                    m.keys.push(whole.to_string());
                }
            }
            if m.computers.iter().any(|e| e.name == c.name) {
                return Err(format!(
                    "key computers[{i}].name repeats the name {}",
                    c.name
                ));
            }
            m.computers.push(c);
        }
    }
    if let Some(s) = o.get("sends") {
        let mut names = Vec::new();
        for n in o.arr_of("sends", s, 1024)? {
            // which names there are depends on the build, so its --check-mods says
            if let Json::Str(name) = n {
                if !is_change_name(name) {
                    return Err(format!("key sends names {name:?}, which is no change"));
                }
                if names.contains(&name) {
                    return Err(format!("key sends repeats the kind {name}"));
                }
                names.push(name);
                continue;
            }
            let k = o.int_of("sends", n, 0, i32::MAX as i64)? as i32;
            if m.sends.contains(&k) {
                return Err(format!("key sends repeats the kind {k}"));
            }
            m.sends.push(k);
        }
    }
    if let Some(s) = o.get("store") {
        m.store = o.int_of("store", s, 0, 1048576)? as u32;
    }
    if let Some(s) = o.get("lua_memory") {
        m.lua_memory = Some(s.int().ok_or("key lua_memory is not an integer")?);
    }
    Ok(m)
}

/// A picture of the mod's own for its shaders: what the checks of the shaders need of it.
struct Picture {
    name: String,
    keep: bool,
}

/// What the checks across a mod's shaders need of one: whether it runs at "world", and the pictures it draws into and reads.
struct Shader {
    world: bool,
    into: Option<usize>,
    reads: Vec<usize>,
}

fn flag(o: &Obj, k: &str) -> Result<bool, String> {
    match o.get(k) {
        None => Ok(false),
        Some(Json::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("key {} is not true or false", o.key(k))),
    }
}

fn one_of<'a>(o: &Obj<'a>, k: &str, names: &[&str]) -> Result<Option<&'a str>, String> {
    let Some(v) = o.get(k) else { return Ok(None) };
    let s = o.str_of(k, v)?;
    if names.contains(&s) {
        Ok(Some(s))
    } else {
        Err(format!(
            "key {} is not one of {}",
            o.key(k),
            names.join(", ")
        ))
    }
}

fn picture(at: &str, v: &Json) -> Result<Picture, String> {
    let o = Obj::new(
        at,
        v,
        &["name", "size", "format", "keep", "repeat", "levels"],
    )?;
    let name = o.str_of("name", o.need("name")?)?;
    if !ident(name, b"-.") {
        return Err(format!(
            "key {at}.name is not 1 to 64 letters, digits, _, - and ."
        ));
    }
    let sized = match o.need("size")? {
        Json::Str(s) => ["view", "world"]
            .iter()
            .any(|of| s.strip_prefix(of).is_some_and(|part| PARTS.contains(&part))),
        Json::Arr(sides) => {
            sides.len() == 2
                && sides
                    .iter()
                    .all(|n| n.int().is_some_and(|n| (1..=MAX_SIDE).contains(&n)))
        }
        _ => false,
    };
    if !sized {
        return Err(format!(
            "key {at}.size is not \"view\" or \"world\", one of these with {} after it, or a width and a height from 1 to {MAX_SIDE}",
            PARTS[1..].join(", ")
        ));
    }
    one_of(&o, "format", &["colour", "wide"])?;
    let keep = flag(&o, "keep")?;
    flag(&o, "repeat")?;
    if let Some(n) = o.get("levels") {
        o.int_of("levels", n, 1, MAX_LEVELS)?;
    }
    Ok(Picture {
        name: name.to_string(),
        keep,
    })
}

/// The keys of a shader part that say where it runs, what it draws and which of the mod's pictures it draws into and reads.
fn shader(o: &Obj, pictures: &[Picture]) -> Result<Shader, String> {
    let named = |k: &str, v| -> Result<usize, String> {
        let s = o.str_of(k, v)?;
        pictures.iter().position(|p| p.name == s).ok_or_else(|| {
            format!(
                "key {} names {s:?}, which is not one of the mod's pictures",
                o.key(k)
            )
        })
    };
    let into = o.get("into").map(|v| named("into", v)).transpose()?;
    let mut reads = Vec::new();
    if let Some(v) = o.get("reads") {
        for v in o.arr_of("reads", v, READS)? {
            let p = named("reads", v)?;
            if reads.contains(&p) {
                return Err(format!(
                    "key {} repeats the name {}",
                    o.key("reads"),
                    pictures[p].name
                ));
            }
            reads.push(p);
        }
    }
    let world = one_of(o, "at", &["ground", "world", "end"])? == Some("world");
    let blend = one_of(o, "blend", &["over", "add", "max", "add-max", "set"])?;
    if into.is_none() && matches!(blend, Some("add-max" | "set")) {
        return Err(format!(
            "key {} is one for shapes that are drawn into a picture of the mod's, and the part has no into",
            o.key("blend")
        ));
    }
    if let Some(v) = o.get("corners")
        && o.int_of("corners", v, 3, MAX_CORNERS)? % 3 != 0
    {
        return Err(format!("key {} is not a multiple of 3", o.key("corners")));
    }
    if flag(o, "solid")? {
        if blend.is_some_and(|b| b != "over") {
            return Err(format!(
                "key {} is on shapes that are not blended over",
                o.key("solid")
            ));
        }
        if into.is_some() {
            return Err(format!(
                "key {} is on a shader that draws into a picture, which has no heights",
                o.key("solid")
            ));
        }
    }
    Ok(Shader { world, into, reads })
}

/// At "world" what the fog's black will cover is still there to be read. So a picture that is drawn there stays there: a shader after the
/// fog, or of a later frame, could show it (btm's `specs/client-lua.md`, section 4.16).
fn under_the_fog(pictures: &[Picture], shaders: &[(usize, Shader)]) -> Result<(), String> {
    for (k, p) in pictures.iter().enumerate() {
        if !shaders.iter().any(|(_, s)| s.world && s.into == Some(k)) {
            continue;
        }
        if p.keep {
            return Err(format!(
                "key pictures[{k}].keep is on a picture that a shader at \"world\" draws into, before the fog"
            ));
        }
        if let Some((i, _)) = shaders
            .iter()
            .find(|(_, s)| !s.world && s.reads.contains(&k))
        {
            return Err(format!(
                "key parts[{i}].reads names {:?}, which a shader at \"world\" draws into, before the fog: only shaders at \"world\" can read it",
                p.name
            ));
        }
    }
    Ok(())
}

/// A part, and what the checks across the mod's shaders need of one that is a shader.
fn part(at: &str, v: &Json, pictures: &[Picture]) -> Result<(Part, Option<Shader>), String> {
    let Json::Obj(fields) = v else {
        return Err(format!("key {at} is not an object"));
    };
    let kind = match fields.iter().find(|(k, _)| k == "kind").map(|(_, v)| v) {
        Some(Json::Str(k)) => k.as_str(),
        Some(_) => return Err(format!("key {at}.kind is not a string")),
        None => return Err(format!("key {at}.kind is missing")),
    };
    let replaces = fields.iter().any(|(k, _)| k == "replaces");
    let allowed: &[&str] = match (kind, replaces) {
        ("data", _) => &["kind", "digest", "path", "synced", "when"],
        ("lua", _) => &["kind", "digest", "name", "synced", "when"],
        ("shader", _) => &[
            "kind", "digest", "name", "when", "at", "corners", "blend", "solid", "into", "reads",
        ],
        ("module", true) => &["kind", "digest", "name", "replaces"],
        ("module", false) => &["kind", "digest", "name", "fuel_budget", "imports"],
        _ => return Err(format!("key {at}.kind is not data, lua, shader or module")),
    };
    let o = Obj::new(at, v, allowed)?;
    let digest: Digest = o
        .str_of("digest", o.need("digest")?)?
        .parse()
        .map_err(|_| format!("key {at}.digest is not 64 lower-case hexadecimal digits"))?;
    let name = |o: &Obj| -> Result<String, String> {
        let n = o.str_of("name", o.need("name")?)?;
        if ident(n, b"-.") {
            Ok(n.to_string())
        } else {
            Err(format!(
                "key {at}.name is not 1 to 64 letters, digits, _, - and ."
            ))
        }
    };
    let synced = match o.get("synced") {
        None => kind != "shader",
        Some(Json::Bool(b)) => *b,
        Some(_) => return Err(format!("key {at}.synced is not true or false")),
    };
    let when = match o.get("when") {
        None => None,
        Some(_) if synced => return Err(format!("key {at}.when is on a synced part")),
        Some(w) => Some(o.str_of("when", w)?.to_string()),
    };
    let mut drawn = None;
    let kind = match kind {
        "data" => {
            let p = o.str_of("path", o.need("path")?)?;
            if !data_path(p) {
                return Err(format!(
                    "key {at}.path is not a path of the game's namespace"
                ));
            }
            if !synced && read_by_both(p) {
                return Err(format!(
                    "key {at}.path is a file that the simulation and the presentation must read alike, which can't be unsynced"
                ));
            }
            PartKind::Data {
                path: p.to_string(),
                synced,
            }
        }
        "lua" => PartKind::Lua {
            name: name(&o)?,
            synced,
        },
        "shader" => {
            drawn = Some(shader(&o, pictures)?);
            PartKind::Shader { name: name(&o)? }
        }
        _ if replaces => {
            let r = o.str_of("replaces", o.need("replaces")?)?;
            PartKind::Module {
                name: name(&o)?,
                replaces: Some(r.to_string()),
                fuel_budget: 0,
                imports: Vec::new(),
            }
        }
        _ => {
            let fuel = o.int_of("fuel_budget", o.need("fuel_budget")?, 1, 2147483647)? as u32;
            let mut imports: Vec<String> = Vec::new();
            for n in o.arr_of("imports", o.need("imports")?, usize::MAX)? {
                let s = o.str_of("imports", n)?;
                if !ident(s, &[]) || imports.iter().any(|e| e == s) {
                    return Err(format!(
                        "key {at}.imports names {s:?}, which is not a hooks import a handler module may have once"
                    ));
                }
                imports.push(s.to_string());
            }
            PartKind::Module {
                name: name(&o)?,
                replaces: None,
                fuel_budget: fuel,
                imports,
            }
        }
    };
    Ok((Part { kind, digest, when }, drawn))
}

fn handler(at: &str, v: &Json) -> Result<Handler, String> {
    let o = Obj::new(at, v, &["hook", "part", "export", "filter"])?;
    let hook = o.str_of("hook", o.need("hook")?)?.to_string();
    let part = o.str_of("part", o.need("part")?)?.to_string();
    let export = match o.get("export") {
        None => None,
        Some(e) => {
            let s = o.str_of("export", e)?;
            if !ident(s, &[]) {
                return Err(format!(
                    "key {at}.export is not 1 to 64 letters, digits and _"
                ));
            }
            Some(s.to_string())
        }
    };
    let filter = match o.get("filter") {
        None => None,
        Some(f) => {
            let fo = Obj::new(&format!("{at}.filter"), f, &["subjects", "key"])?;
            match (fo.get("subjects"), fo.get("key")) {
                (Some(s), None) => {
                    let mut v = Vec::new();
                    for n in fo.arr_of("subjects", s, 4096)? {
                        v.push(n.int().ok_or_else(|| {
                            format!("key {at}.filter.subjects holds a value that is not an integer")
                        })?);
                    }
                    Some(Filter::Subjects(v))
                }
                (None, Some(k)) => {
                    let s = fo.str_of("key", k)?;
                    if !ident(s, &[]) {
                        return Err(format!(
                            "key {at}.filter.key is not 1 to 64 letters, digits and _"
                        ));
                    }
                    Some(Filter::Key(s.to_string()))
                }
                _ => {
                    return Err(format!(
                        "key {at}.filter has not exactly one of subjects and key"
                    ));
                }
            }
        }
    };
    Ok(Handler {
        hook,
        part,
        export,
        filter,
    })
}

fn is_change_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn has_key(v: &Json, key: &str) -> bool {
    matches!(v, Json::Obj(fields) if fields.iter().any(|(k, _)| k == key))
}

fn computer(at: &str, v: &Json) -> Result<Computer, String> {
    let o = Obj::new(at, v, &["name", "title", "player", "color"])?;
    let name = o.str_of("name", o.need("name")?)?;
    if !is_computer_name(name) {
        return Err(format!(
            "key {at}.name is not 1 to 32 of a to z, 0 to 9, _ and -"
        ));
    }
    let title = o.str_of("title", o.need("title")?)?;
    if !(1..=64).contains(&title.len()) || !title.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err(format!(
            "key {at}.title is not 1 to 64 bytes from 0x20 to 0x7e"
        ));
    }
    if let Some(p) = o.get("player") {
        let player = o.str_of("player", p)?;
        if !(1..=20).contains(&player.len())
            || !player.bytes().all(|b| (0x20..=0x7e).contains(&b))
            || player.trim() != player
        {
            return Err(format!(
                "key {at}.player is not 1 to 20 bytes from 0x20 to 0x7e with no space at its ends"
            ));
        }
    }
    let color = match o.get("color") {
        Some(c) => {
            let hex = o.str_of("color", c)?;
            let rgb = hex.parse().ok().filter(|_| hex.len() == 6);
            Some(rgb.ok_or_else(|| format!("key {at}.color is not six hex digits"))?)
        }
        None => None,
    };
    Ok(Computer {
        name: name.to_string(),
        title: title.to_string(),
        color,
    })
}

/// A setting, and whether its scope is `client`.
fn setting(at: &str, v: &Json) -> Result<(Setting, bool), String> {
    let Json::Obj(fields) = v else {
        return Err(format!("key {at} is not an object"));
    };
    let ty = match fields.iter().find(|(k, _)| k == "type").map(|(_, v)| v) {
        Some(Json::Str(t)) => t.clone(),
        Some(_) => return Err(format!("key {at}.type is not a string")),
        None => return Err(format!("key {at}.type is missing")),
    };
    let allowed: &[&str] = match ty.as_str() {
        "bool" => &["name", "type", "default", "scope"],
        "int" => &["name", "type", "default", "scope", "min", "max"],
        "choice" => &["name", "type", "default", "scope", "choices"],
        _ => return Err(format!("key {at}.type is not bool, int or choice")),
    };
    let o = Obj::new(at, v, allowed)?;
    let name = o.str_of("name", o.need("name")?)?;
    if !ident(name, &[]) {
        return Err(format!(
            "key {at}.name is not 1 to 64 letters, digits and _"
        ));
    }
    let client = match o.get("scope") {
        None => false,
        Some(Json::Str(s)) if s == "synced" => false,
        Some(Json::Str(s)) if s == "client" => true,
        Some(_) => return Err(format!("key {at}.scope is not synced or client")),
    };
    let d = o.need("default")?;
    let kind = match ty.as_str() {
        "bool" => match d {
            Json::Bool(b) => SettingKind::Bool { default: *b },
            _ => return Err(format!("key {at}.default is not true or false")),
        },
        "int" => {
            let (lo, hi) = (i32::MIN as i64, i32::MAX as i64);
            let min = o.int_of("min", o.need("min")?, lo, hi)?;
            let max = o.int_of("max", o.need("max")?, lo, hi)?;
            if min > max {
                return Err(format!("key {at}.min is above max"));
            }
            let default = o.int_of("default", d, min, max)?;
            SettingKind::Int {
                default: default as i32,
                min: min as i32,
                max: max as i32,
            }
        }
        _ => {
            let mut choices: Vec<String> = Vec::new();
            let list = o.arr_of("choices", o.need("choices")?, 64)?;
            if list.is_empty() {
                return Err(format!("key {at}.choices is empty"));
            }
            for c in list {
                let s = o.str_of("choices", c)?;
                if !(1..=64).contains(&s.len())
                    || !s.bytes().all(|b| (0x20..=0x7e).contains(&b))
                    || s.ends_with(' ')
                    || choices.iter().any(|e| e == s)
                {
                    return Err(format!(
                        "key {at}.choices holds {s:?}, which is not a distinct text of 1 to 64 bytes from 0x20 to 0x7e that doesn't end with a space"
                    ));
                }
                choices.push(s.to_string());
            }
            let ds = o.str_of("default", d)?;
            let default = choices
                .iter()
                .position(|c| c == ds)
                .ok_or_else(|| format!("key {at}.default is not one of choices"))?
                as u32;
            SettingKind::Choice { default, choices }
        }
    };
    Ok((
        Setting {
            name: name.to_string(),
            kind,
        },
        client,
    ))
}

impl SettingKind {
    /// The default, as `--mod-setting` writes a value.
    pub fn default_text(&self) -> String {
        match self {
            SettingKind::Bool { default } => (*default as u8).to_string(),
            SettingKind::Int { default, .. } => default.to_string(),
            SettingKind::Choice { default, choices } => choices[*default as usize].clone(),
        }
    }

    /// Whether a value's text is one btm takes (section 4.7).
    pub fn accepts(&self, text: &str) -> bool {
        match self {
            SettingKind::Bool { .. } => matches!(text, "0" | "1"),
            SettingKind::Int { min, max, .. } => {
                let digits = text.strip_prefix('-').unwrap_or(text);
                !digits.is_empty()
                    && digits.bytes().all(|b| b.is_ascii_digit())
                    && text
                        .parse::<i32>()
                        .is_ok_and(|n| (*min..=*max).contains(&n))
            }
            SettingKind::Choice { choices, .. } => choices.iter().any(|c| c == text),
        }
    }
}

/// Reads a manifest and makes the checks every btm makes without the parts' files. What depends on
/// the build is `Interfaces::refusal`'s.
pub fn read_checked(bytes: &[u8]) -> Result<Manifest, String> {
    let m = read(bytes).map_err(|b| b.what)?;
    m.check_rest()?;
    Ok(m)
}

impl Manifest {
    /// Whether every computer player plays otherwise with the mod: it plays for them or steers what
    /// they build (`AllowComputerPlay` and the hooks named `AI…` of btm's `specs/hooks.md`), or
    /// has a module or a default profile in place of the game's own.
    pub fn changes_computers(&self) -> bool {
        let hooks = self.hooks.iter().map(|h| h.hook.as_str());
        let mut hooks = hooks.filter(|h| *h == "AllowComputerPlay" || h.starts_with("AI"));
        hooks.next().is_some()
            || self.parts.iter().any(|p| match &p.kind {
                PartKind::Module { replaces, .. } => replaces.as_deref() == Some("ai"),
                PartKind::Data { path, synced } => {
                    *synced && path.eq_ignore_ascii_case("ai/default.txt")
                }
                PartKind::Lua { .. } | PartKind::Shader { .. } => false,
            })
    }

    /// Whether btm would take these settings from a room; the text says which one it would refuse.
    pub fn check_settings(&self, given: &BTreeMap<String, String>) -> Result<(), String> {
        for (name, text) in given {
            if self.client_settings.iter().any(|s| s.name == *name) {
                return Err(format!("setting {name} is each player's own"));
            }
            let Some(s) = self.settings.iter().find(|s| s.name == *name) else {
                return Err(format!("setting {name} is not one of the mod's"));
            };
            if !s.kind.accepts(text) {
                return Err(format!("setting {name} can't be {text:?}"));
            }
        }
        Ok(())
    }

    pub fn has_synced_lua(&self) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p.kind, PartKind::Lua { synced: true, .. }))
    }

    /// The checks of section 4.3, step 1, after the parts' files: options, hooks, settings, sends, store and `lua_memory`.
    pub fn check_rest(&self) -> Result<(), String> {
        let shader = |p: &Part| matches!(p.kind, PartKind::Shader { .. });
        if self.parts.iter().any(shader) && !self.requires.iter().any(|(k, _)| k == "shaders") {
            return Err(
                "has a shader part, and its requires doesn't name the shaders version".to_string(),
            );
        }
        let mut folded = std::collections::HashSet::new();
        for p in &self.parts {
            if let PartKind::Data { path, synced } = &p.kind
                && !folded.insert((fold(path.as_bytes()), *synced))
            {
                return Err(format!("has two data parts at the path {path}"));
            }
        }
        // a player without the unsynced part would have neither the game's file nor the mod's
        for (path, _) in folded
            .iter()
            .filter(|(p, synced)| !synced && !folded.contains(&(p.clone(), true)))
        {
            let hides = |h: &&String| {
                path.strip_prefix(&fold(h.as_bytes())[..])
                    .is_some_and(|rest| rest.first().is_none_or(|b| *b == b'/'))
            };
            if let Some(h) = self.hides.iter().find(hides) {
                return Err(format!("hides {h}, where it has an unsynced part"));
            }
        }
        for h in &self.hooks {
            // a hook of a later btm: its subjects aren't known here
            let known = HOOKS.iter().find(|(n, ..)| *n == h.hook);
            let (range, keyed) = known.map_or((u32::MAX, true), |h| (h.2, h.3));
            let part = self
                .parts
                .iter()
                .find(|p| p.name() == Some(h.part.as_str()));
            match part.map(|p| &p.kind) {
                Some(PartKind::Lua { synced: true, .. }) => {
                    if h.export.is_some() {
                        return Err(format!("hook {}: a Lua handler has an export", h.hook));
                    }
                    if h.filter.is_some() {
                        return Err(format!("hook {}: a Lua handler has a filter", h.hook));
                    }
                }
                Some(PartKind::Lua { synced: false, .. }) => {
                    return Err(format!("hook {}: part {} is unsynced", h.hook, h.part));
                }
                Some(PartKind::Module { replaces: None, .. }) => {
                    if h.export.is_none() {
                        return Err(format!("hook {}: a module handler has no export", h.hook));
                    }
                    match &h.filter {
                        Some(Filter::Subjects(s))
                            if s.iter().any(|x| *x < 0 || *x >= range as i64) =>
                        {
                            return Err(format!(
                                "hook {}: the filter lists a subject outside 0 to {}",
                                h.hook,
                                range - 1
                            ));
                        }
                        Some(Filter::Key(_)) if !keyed => {
                            return Err(format!(
                                "hook {}: the filter gives a key, and the hook's subject has no custom keys",
                                h.hook
                            ));
                        }
                        _ => {}
                    }
                }
                _ => {
                    return Err(format!(
                        "hook {}: the mod has no handler part {}",
                        h.hook, h.part
                    ));
                }
            }
        }
        let has_turn = self.hooks.iter().any(|h| h.hook == COMPUTER_TURN);
        if has_turn && self.computers.is_empty() {
            return Err(format!(
                "hook {COMPUTER_TURN}: the mod has no key computers"
            ));
        }
        if !has_turn && !self.computers.is_empty() {
            return Err(format!(
                "key computers is given and the mod has no handler of {COMPUTER_TURN}"
            ));
        }
        if let Some(n) = self.lua_memory {
            if !self.has_synced_lua() {
                return Err(
                    "key lua_memory is given and the mod has no synced lua part".to_string()
                );
            }
            if !(1048576..=67108864).contains(&n) || n % 65536 != 0 {
                return Err(
                    "key lua_memory is not a multiple of 65536 from 1048576 to 67108864"
                        .to_string(),
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn ok(t: &str) -> Manifest {
        read(t.as_bytes()).unwrap_or_else(|b| panic!("{t}: {}", b.what))
    }

    fn bad(t: &str) -> String {
        read(t.as_bytes())
            .err()
            .unwrap_or_else(|| panic!("{t} was read"))
            .what
    }

    #[test]
    fn a_readme_is_a_path_in_the_mods_folder() {
        let with = |v: &str| {
            format!(r#"{{"format": 1, "name": "a", "version": "1", "parts": [], "readme": {v}}}"#)
        };
        let m = ok(&with(r#""docs/README.md""#));
        assert_eq!(m.readme.as_deref(), Some("docs/README.md"));
        for v in [
            r#""""#,
            r#""/README.md""#,
            r#""../README.md""#,
            r#""a//b""#,
            r#""a\\b""#,
            r#""https://a.example/b""#,
            "1",
        ] {
            assert!(bad(&with(v)).contains("key readme"), "{v}");
        }
    }

    #[test]
    fn a_whole_manifest_reads() {
        let t = format!(
            r#"{{"format": 1, "name": "TADR keys", "version": "0.1",
            "parts": [{{"kind": "data", "digest": "{D}", "path": "units/ARMX.FBI"}},
                      {{"kind": "lua", "digest": "{D}", "name": "main.lua"}},
                      {{"kind": "lua", "digest": "{D}", "name": "ui.lua", "synced": false}},
                      {{"kind": "module", "digest": "{D}", "name": "guard", "fuel_budget": 100000, "imports": ["Random", "Send"]}},
                      {{"kind": "module", "digest": "{D}", "name": "t2", "replaces": "targeting"}}],
            "requires": {{"hooks": 1, "lua": 1}},
            "options": {{"cob_value_sets": [1, 2]}},
            "data_keys": {{"unit": ["mod_armor"], "weapon": []}},
            "hooks": [{{"hook": "CanTarget", "part": "guard", "export": "can_target", "filter": {{"subjects": [16]}}}},
                      {{"hook": "UnitCreated", "part": "main.lua"}}],
            "settings": [{{"name": "range_bonus", "type": "int", "default": 0, "min": 0, "max": 100}},
                         {{"name": "on", "type": "bool", "default": true}},
                         {{"name": "mode", "type": "choice", "default": "b c", "choices": ["a", "b c"]}}],
            "sends": [3, 7], "store": 1000, "lua_memory": 2097152}}"#
        );
        let m = ok(&t);
        assert_eq!(m.parts.len(), 5);
        assert_eq!(
            m.settings[2].kind,
            SettingKind::Choice {
                default: 1,
                choices: vec!["a".into(), "b c".into()]
            }
        );
        assert!(m.check_rest().is_ok());
    }

    #[test]
    fn unknown_duplicate_and_missing_keys_are_refused() {
        let base = |extra: &str| {
            format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": []{extra}}}"#)
        };
        assert_eq!(
            ok(&base(r#", "colour": 1"#)).keys.last().unwrap(),
            "colour",
            "left to the build of btm"
        );
        assert!(bad(&base(r#", "options": {"cob_value_sets": 1}"#)).contains("not an array"));
        assert_eq!(
            bad(r#"{"format": 1, "format": 1}"#),
            "key format is given twice"
        );
        assert_eq!(
            bad(r#"{"format": 1, "name": "x", "version": "1"}"#),
            "key parts is missing"
        );
        assert_eq!(
            bad(&base(r#", "store": 1.0"#)),
            "key store is not an integer from 0 to 1048576"
        );
        assert_eq!(
            bad(&base(r#", "store": 1e3"#)),
            "key store is not an integer from 0 to 1048576"
        );
        assert_eq!(
            bad(&base(r#", "store": 1048577"#)),
            "key store is not an integer from 0 to 1048576"
        );
        assert_eq!(
            bad(r#"{"format": 2, "name": "x", "version": "1", "parts": []}"#),
            "key format is not 1"
        );
        assert_eq!(bad("[]"), "the manifest is not a JSON object");
        let many: Vec<String> = (0..1025).map(|i| i.to_string()).collect();
        assert_eq!(
            bad(&base(&format!(r#", "sends": [{}]"#, many.join(",")))),
            "key sends has more than 1024 entries"
        );
        assert_eq!(
            ok(&base(&format!(
                r#", "sends": [{}]"#,
                many[..1024].join(",")
            )))
            .sends
            .len(),
            1024
        );
        assert!(bad(&base(r#", "sends": [-1]"#)).contains("sends"));
        let named = ok(&base(
            r#", "sends": ["ORDERS_COMMAND", 356, "UNITS_CREATE"]"#,
        ));
        assert_eq!(named.sends, [356]);
        assert_eq!(
            bad(&base(r#", "sends": ["UNITS_CREATE", 3, "UNITS_CREATE"]"#)),
            "key sends repeats the kind UNITS_CREATE"
        );
        for name in ["", "orders_command", "A B", &"A".repeat(65)] {
            let e = bad(&base(&format!(r#", "sends": ["{name}"]"#)));
            assert!(e.contains("which is no change"), "{e}");
        }
        assert!(ok(&base("")).sends.is_empty());
        assert!(bad(&base(r#", "settings": [{"name": "m", "type": "choice", "default": "a", "choices": ["a", "b "]}]"#)).contains("doesn't end with a space"));
        assert!(
            bad(&base(
                r#", "settings": [{"name": "a", "type": "bool", "default": true, "min": 0}]"#
            ))
            .contains("settings[0].min")
        );
        assert!(bad(&format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "module", "digest": "{D}", "name": "m", "replaces": "units", "fuel_budget": 5}}]}}"#)).contains("parts[0].fuel_budget"));
        assert!(bad(&format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "module", "digest": "{D}", "name": "m", "fuel_budget": 5, "imports": ["Self", "Self"]}}]}}"#)).contains("imports"));
        assert!(bad(&format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "data", "digest": "{D}", "path": "units\\a.fbi"}}]}}"#)).contains("path"));
        let unsynced = |path: &str| {
            format!(
                r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "data", "digest": "{D}", "path": "{path}", "synced": false}}]}}"#
            )
        };
        for p in [
            "Units/a.fbi",
            "guis/ARMCOM1.GUI",
            "guis/armgen.gui",
            "guis/CORDL.GUI",
            "download/a.tdf",
            "camps/xmas.tdf",
            "camps/useonly/a.TDF",
            "gamedata/sidedata.tdf",
            "gamedata/ALLSOUND.TDF",
            "features/a/b.tdf",
            "scripts/armcom.cob",
            "maps/x.ota",
            "maps/x.tnt",
        ] {
            assert!(
                bad(&unsynced(p)).contains("parts[0].path is a file that the simulation"),
                "{p}"
            );
        }
        for p in [
            "guis/MAINMENU.GUI",
            "guis/ARMMAIN.GUI",
            "camps/briefs/a.txt",
            "objects3d/armcom.3do",
            "anims/fx.gaf",
            "sounds/a1.wav",
            "bitmaps/a.pcx",
        ] {
            ok(&unsynced(p));
        }
        assert!(bad(&format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "data", "digest": "{}", "path": "a"}}]}}"#, D.to_uppercase())).contains("digest"));
    }

    #[test]
    fn a_mod_offers_ais_for_computer_players() {
        let hook = r#", "hooks": [{"hook": "ComputerTurn", "part": "m"}]"#;
        let with = |computers: &str, hook: &str| {
            let t = format!(
                r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "lua", "digest": "{D}", "name": "m"}}]{computers}{hook}}}"#
            );
            read_checked(t.as_bytes())
        };
        let of = |list: &str| with(&format!(r#", "computers": {list}"#), hook);
        let m =
            of(r#"[{"name": "easy", "title": "Raider (Easy)"}, {"title": " ", "name": "2_b-c"}]"#)
                .unwrap();
        let shown: Vec<_> = m.computers.iter().map(|c| (&*c.name, &*c.title)).collect();
        assert_eq!(shown, [("easy", "Raider (Easy)"), ("2_b-c", " ")]);
        assert!(!m.changes_computers());
        assert!(!m.keys.iter().any(|k| k.contains('.')), "{:?}", m.keys);
        let m = of(
            r#"[{"name": "a", "title": "A", "player": "Dan", "color": "4a1470"},
            {"name": "b", "title": "B", "player": "Dan"}]"#,
        )
        .unwrap();
        let colors: Vec<_> = m.computers.iter().map(|c| c.color).collect();
        assert_eq!(colors, [Some(Rgb([0x4a, 0x14, 0x70])), None]);
        let later: Vec<_> = m.keys.iter().filter(|k| k.contains('.')).collect();
        assert_eq!(later, ["computers.player", "computers.color"]);

        let many = |n: usize| {
            let all: Vec<String> = (0..n)
                .map(|i| format!(r#"{{"name": "a{i}", "title": "A"}}"#))
                .collect();
            format!("[{}]", all.join(","))
        };
        assert_eq!(of(&many(16)).unwrap().computers.len(), 16);
        let one =
            |name: &str, title: &str| format!(r#"[{{"name": "{name}", "title": "{title}"}}]"#);
        let more = |more: &str| format!(r#"[{{"name": "a", "title": "A", {more}}}]"#);
        let (long_name, long_title) = ("a".repeat(33), "a".repeat(65));
        of(&one(&long_name[1..], &long_title[1..])).unwrap();
        for (list, why) in [
            (many(17), "more than 16 entries"),
            ("[]".into(), "computers is empty"),
            ("{}".into(), "computers is not an array"),
            ("[1]".into(), "computers[0] is not an object"),
            (one("", "A"), "computers[0].name"),
            (one("Easy", "A"), "computers[0].name"),
            (one("a b", "A"), "computers[0].name"),
            (one(&long_name, "A"), "computers[0].name"),
            (one("a", ""), "computers[0].title"),
            (one("a", "é"), "computers[0].title"),
            (one("a", "\\n"), "computers[0].title"),
            (one("a", &long_title), "computers[0].title"),
            (r#"[{"name": "a"}]"#.into(), "computers[0].title is missing"),
            (r#"[{"title": "a"}]"#.into(), "computers[0].name is missing"),
            (r#"[{"name": 1, "title": "a"}]"#.into(), "not a string"),
            (more(r#""player": """#), "computers[0].player"),
            (more(r#""player": " Dan""#), "computers[0].player"),
            (more(r#""player": "Dän""#), "computers[0].player"),
            (
                more(r#""player": "123456789012345678901""#),
                "computers[0].player",
            ),
            (more(r##""color": "#4a1470""##), "computers[0].color"),
            (more(r#""color": "+4a147""#), "computers[0].color"),
            (more(r#""color": 5"#), "computers[0].color"),
            (
                r#"[{"name": "a", "title": "a", "level": 1}]"#.into(),
                "computers[0].level is not a key",
            ),
            (
                r#"[{"name": "a", "title": "a"}, {"name": "a", "title": "b"}]"#.into(),
                "computers[1].name repeats the name a",
            ),
        ] {
            let e = of(&list).unwrap_err();
            assert!(e.contains(why), "{list}: {e}");
        }
        let e = with(&format!(r#", "computers": {}"#, one("a", "A")), "").unwrap_err();
        assert!(e.contains("no handler of ComputerTurn"), "{e}");
        let e = with("", hook).unwrap_err();
        assert!(e.contains("no key computers"), "{e}");
    }

    #[test]
    fn the_label_is_known_once_the_name_and_version_are() {
        let b = read(br#"{"format": 1, "name": "TADR keys", "version": "0.1", "parts": 3}"#)
            .unwrap_err();
        assert_eq!(b.who, Some(("TADR keys".into(), "0.1".into())));
        let b = read(br#"{"format": 1, "name": "", "version": "0.1", "parts": []}"#).unwrap_err();
        assert_eq!(b.who, None);
    }

    #[test]
    fn the_later_checks() {
        let m = ok(&format!(
            r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "data", "digest": "{D}", "path": "a/B"}}, {{"kind": "data", "digest": "{D}", "path": "A/b"}}]}}"#
        ));
        assert_eq!(
            m.check_rest().unwrap_err(),
            "has two data parts at the path A/b"
        );
        let m = ok(
            r#"{"format": 1, "name": "x", "version": "1", "parts": [], "hooks": [{"hook": "Later", "part": "p"}]}"#,
        );
        assert_eq!(
            m.check_rest().unwrap_err(),
            "hook Later: the mod has no handler part p"
        );
        let m = ok(&format!(
            r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "module", "digest": "{D}", "name": "g", "fuel_budget": 1, "imports": []}}], "hooks": [{{"hook": "CobGetValue", "part": "g", "export": "e", "filter": {{"key": "k"}}}}]}}"#
        ));
        assert!(m.check_rest().unwrap_err().contains("no custom keys"));
        let m = ok(&format!(
            r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "module", "digest": "{D}", "name": "g", "fuel_budget": 1, "imports": []}}], "hooks": [{{"hook": "CanTarget", "part": "g", "export": "e", "filter": {{"subjects": [256]}}}}]}}"#
        ));
        assert!(m.check_rest().unwrap_err().contains("outside 0 to 255"));
        let m =
            ok(r#"{"format": 1, "name": "x", "version": "1", "parts": [], "lua_memory": 1048576}"#);
        assert!(m.check_rest().unwrap_err().contains("no synced lua part"));
    }

    #[test]
    fn hidden_paths() {
        let hides = |list: &str| {
            format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": [], "hides": {list}}}"#)
        };
        assert_eq!(
            ok(&hides(r#"["download", "weapons/a b.tdf"]"#)).hides,
            ["download", "weapons/a b.tdf"]
        );
        assert_eq!(
            bad(&hides(r#"["download", "../x"]"#)),
            "key hides[1] is not a path of the game's namespace"
        );
        assert_eq!(bad(&hides(r#""download""#)), "key hides is not an array");

        let unsynced = |path: &str, more: &str| {
            ok(&format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": [{{"kind": "data", "digest": "{D}", "path": "{path}", "synced": false}}{more}], "hides": ["Music"]}}"#)).check_rest()
        };
        assert_eq!(
            unsynced("music/1.mp3", "").unwrap_err(),
            "hides Music, where it has an unsynced part"
        );
        assert_eq!(unsynced("musical/1.mp3", ""), Ok(()));
        let synced = format!(r#", {{"kind": "data", "digest": "{D}", "path": "music/1.mp3"}}"#);
        assert_eq!(unsynced("music/1.mp3", &synced), Ok(()));
    }

    /// A mod whose parts are shaders with these keys.
    fn shaders(pictures: &str, parts: &[&str]) -> Result<Manifest, String> {
        let parts: Vec<_> = parts
            .iter()
            .enumerate()
            .map(|(i, more)| {
                format!(r#"{{"kind": "shader", "digest": "{D}", "name": "{i}.wgsl"{more}}}"#)
            })
            .collect();
        read(format!(r#"{{"format": 1, "name": "Glow", "version": "1", "pictures": {pictures}, "parts": [{}], "requires": {{"shaders": 1}}, "settings": [{{"name": "haze", "type": "bool", "default": true, "scope": "client"}}]}}"#, parts.join(",")).as_bytes())
            .map_err(|b| b.what)
    }

    #[test]
    fn a_shader_part_is_unsynced_and_names_its_version() {
        let m = shaders("[]", &[r#", "when": "haze""#]).unwrap();
        assert_eq!(m.check_rest(), Ok(()));
        assert!(!m.parts[0].synced() && m.parts[0].name() == Some("0.wgsl"));
        assert_eq!(
            shaders("[]", &[r#", "synced": false"#]).unwrap_err(),
            "key parts[0].synced is not a key of parts[0]"
        );
        assert!(shaders("[]", &[""; 64]).is_ok());
        assert_eq!(
            shaders("[]", &[""; 65]).unwrap_err(),
            "key parts has more than 64 shader parts"
        );
        let part = format!(r#"{{"kind": "shader", "digest": "{D}", "name": "a"}}"#);
        let of = |parts: &str| {
            format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": [{parts}]}}"#)
        };
        assert!(bad(&of(&format!("{part}, {part}"))).contains("repeats the name a"));
        assert_eq!(
            ok(&of(&part)).check_rest().unwrap_err(),
            "has a shader part, and its requires doesn't name the shaders version"
        );
    }

    #[test]
    fn a_shader_part_says_where_it_runs_and_how_its_shapes_are_drawn() {
        for more in [
            "",
            r#", "at": "end", "solid": false"#,
            r#", "at": "ground""#,
            r#", "at": "world", "blend": "over", "solid": true"#,
            r#", "corners": 36, "blend": "max""#,
            r#", "corners": 3, "blend": "add", "solid": false"#,
        ] {
            assert!(shaders("[]", &[more]).is_ok(), "{more}");
        }
        for (more, why) in [
            (r#", "at": "sky""#, "at is not one of ground, world, end"),
            (r#", "at": 1"#, "at is not a string"),
            (
                r#", "blend": "under""#,
                "blend is not one of over, add, max, add-max, set",
            ),
            (
                r#", "corners": 0"#,
                "corners is not an integer from 3 to 36",
            ),
            (
                r#", "corners": 39"#,
                "corners is not an integer from 3 to 36",
            ),
            (r#", "corners": 4"#, "corners is not a multiple of 3"),
            (r#", "solid": 1"#, "solid is not true or false"),
            (
                r#", "solid": true, "blend": "add""#,
                "solid is on shapes that are not blended over",
            ),
            (r#", "shapes": 1"#, "shapes is not a key of parts[0]"),
        ] {
            assert_eq!(
                shaders("[]", &[more]).unwrap_err(),
                format!("key parts[0].{why}")
            );
        }
    }

    #[test]
    fn a_mod_has_pictures_that_its_shaders_draw_into_and_read() {
        let all = r#"[{"name": "a", "size": "view"}, {"name": "b-1.x", "size": "world/64", "format": "wide", "keep": true},
            {"name": "c", "size": [1, 4096], "format": "colour", "keep": false, "repeat": true, "levels": 13}]"#;
        let parts = [
            r#", "into": "b-1.x", "reads": ["c", "b-1.x"]"#,
            r#", "reads": []"#,
            r#", "at": "world", "into": "a", "blend": "add-max""#,
            r#", "at": "world", "reads": ["a", "c"]"#,
        ];
        assert_eq!(shaders(all, &parts).unwrap().check_rest(), Ok(()));
        let list = |n: usize, one: &dyn Fn(usize) -> String| {
            format!("[{}]", (0..n).map(one).collect::<Vec<_>>().join(","))
        };
        let many = |n| list(n, &|i| format!(r#"{{"name": "p{i}", "size": "view/2"}}"#));
        let reads = |n| format!(r#", "reads": {}"#, list(n, &|i| format!(r#""p{i}""#)));
        assert!(shaders(&many(48), &[&reads(8)]).is_ok());
        assert_eq!(
            shaders(&many(48), &[&reads(9)]).unwrap_err(),
            "key parts[0].reads has more than 8 entries"
        );
        let size = r#"key pictures[0].size is not "view" or "world", one of these with /2, /4, /8, /16, /32, /64 after it, or a width and a height from 1 to 4096"#;
        let one = |more: &str| format!(r#"[{{"name": "a"{more}}}]"#);
        for (pictures, why) in [
            ("{}".into(), "key pictures is not an array"),
            (many(49), "key pictures has more than 48 entries"),
            ("[1]".into(), "pictures[0] is not an object"),
            (
                r#"[{"size": "view"}]"#.into(),
                "key pictures[0].name is missing",
            ),
            (
                r#"[{"name": "a b", "size": "view"}]"#.into(),
                "key pictures[0].name is not 1 to 64 letters, digits, _, - and .",
            ),
            (
                r#"[{"name": "a", "size": "view"}, {"name": "a", "size": "view/2"}]"#.into(),
                "key pictures[1].name repeats the name a",
            ),
            (one(""), "key pictures[0].size is missing"),
            (one(r#", "size": "view/3""#), size),
            (one(r#", "size": "1/2""#), size),
            (one(r#", "size": 2"#), size),
            (one(r#", "size": [4097, 1]"#), size),
            (one(r#", "size": [0, 1]"#), size),
            (one(r#", "size": [1, 1, 1]"#), size),
            (one(r#", "size": [1, "1"]"#), size),
            (
                one(r#", "size": "view", "format": "float""#),
                "key pictures[0].format is not one of colour, wide",
            ),
            (
                one(r#", "size": "view", "keep": 1"#),
                "key pictures[0].keep is not true or false",
            ),
            (
                one(r#", "size": "view", "repeat": "x""#),
                "key pictures[0].repeat is not true or false",
            ),
            (
                one(r#", "size": "view", "levels": 14"#),
                "key pictures[0].levels is not an integer from 1 to 13",
            ),
            (
                one(r#", "size": "view", "wide": true"#),
                "key pictures[0].wide is not a key of pictures[0]",
            ),
        ] {
            assert_eq!(shaders(&pictures, &[]).unwrap_err(), why);
        }
        let no_into = "blend is one for shapes that are drawn into a picture of the mod's, and the part has no into";
        for (part, why) in [
            (
                r#", "into": "d""#,
                r#"into names "d", which is not one of the mod's pictures"#,
            ),
            (r#", "into": ["a"]"#, "into is not a string"),
            (r#", "reads": "a""#, "reads is not an array"),
            (
                r#", "reads": ["a", "A"]"#,
                r#"reads names "A", which is not one of the mod's pictures"#,
            ),
            (r#", "reads": ["a", "c", "a"]"#, "reads repeats the name a"),
            (r#", "blend": "add-max""#, no_into),
            (r#", "blend": "set""#, no_into),
            (
                r#", "into": "a", "solid": true"#,
                "solid is on a shader that draws into a picture, which has no heights",
            ),
        ] {
            assert_eq!(
                shaders(all, &[part]).unwrap_err(),
                format!("key parts[0].{why}")
            );
        }
    }

    #[test]
    fn what_is_drawn_before_the_fog_stays_before_it() {
        let of = |keep: bool, parts: &[&str]| {
            let p = format!(
                r#"[{{"name": "other", "size": "view", "keep": true}}, {{"name": "p", "size": "view", "keep": {keep}}}]"#
            );
            shaders(&p, parts).map(|_| ())
        };
        let world = r#", "at": "world", "into": "p""#;
        let read = r#", "reads": ["other", "p"]"#;
        let read_there = r#", "at": "world", "reads": ["p"]"#;
        assert_eq!(
            of(false, &[world, read_there, r#", "reads": ["other"]"#]),
            Ok(())
        );
        let ground = r#", "at": "ground", "into": "p""#;
        assert_eq!(of(true, &[ground, read, read_there]), Ok(()));
        assert_eq!(
            of(true, &[world]).unwrap_err(),
            r#"key pictures[1].keep is on a picture that a shader at "world" draws into, before the fog"#
        );
        for (i, parts) in [(0, [read, world]), (1, [world, read])] {
            assert_eq!(
                of(false, &parts).unwrap_err(),
                format!(
                    r#"key parts[{i}].reads names "p", which a shader at "world" draws into, before the fog: only shaders at "world" can read it"#
                )
            );
        }
    }

    #[test]
    fn unsynced_parts_and_client_settings() {
        let m = |part: &str, setting: &str| {
            read(format!(r#"{{"format": 1, "name": "Snow", "version": "1", "parts": [{{"kind": "data", "digest": "{D}", "path": "a.gaf"{part}}}], "settings": [{{"name": "snow", "type": "bool", "default": true{setting}}}]}}"#).as_bytes())
                .map_err(|b| b.what)
        };
        let client = r#", "scope": "client""#;
        let on = m(r#", "synced": false, "when": "snow""#, client).unwrap();
        assert!(on.settings.is_empty() && on.client_settings.len() == 1);
        assert_eq!(
            m(r#", "when": "snow""#, client).unwrap_err(),
            "key parts[0].when is on a synced part"
        );
        assert!(
            m(r#", "synced": false, "when": "snow""#, "")
                .unwrap_err()
                .contains("not a bool setting of scope client")
        );
        assert_eq!(
            m("", r#", "scope": "mine""#).unwrap_err(),
            "key settings[0].scope is not synced or client"
        );
    }

    #[test]
    fn settings_are_checked_as_btm_does() {
        let m = ok(
            r#"{"format": 1, "name": "x", "version": "1", "parts": [], "settings": [
                {"name": "on", "type": "bool", "default": true},
                {"name": "n", "type": "int", "default": 3, "min": -5, "max": 10},
                {"name": "mode", "type": "choice", "default": "b c", "choices": ["a", "b c"]},
                {"name": "own", "type": "bool", "default": true, "scope": "client"}]}"#,
        );
        let with = |n: &str, v: &str| m.check_settings(&[(n.to_string(), v.to_string())].into());
        for (n, v) in [
            ("on", "0"),
            ("on", "1"),
            ("n", "-5"),
            ("n", "010"),
            ("mode", "b c"),
        ] {
            assert_eq!(with(n, v), Ok(()), "{n}={v}");
        }
        for (n, v) in [
            ("on", "true"),
            ("n", "11"),
            ("n", "+1"),
            ("n", ""),
            ("n", "-"),
            ("mode", "B"),
        ] {
            assert!(with(n, v).unwrap_err().contains("can't be"), "{n}={v}");
        }
        assert!(with("own", "1").unwrap_err().contains("each player's own"));
        assert!(
            with("other", "1")
                .unwrap_err()
                .contains("not one of the mod's")
        );
        let defaults: Vec<String> = m.settings.iter().map(|s| s.kind.default_text()).collect();
        assert_eq!(defaults, ["1", "3", "b c"]);
    }
}
