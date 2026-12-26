//! The mod manifest (btm's `specs/mods.md`, section 2): reading and checking it. From btm's core/src/mods/manifest.rs at
//! v0.2.0, and `description` and `readme` from after it, so that the lobby takes and refuses the same manifests as the btm that will load them.
mod json;

use std::collections::BTreeMap;

use json::{Json, JsonError};
use lobby_core::mods::{DESCRIPTION_MAX, Digest};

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
            PartKind::Data { synced: false, .. } | PartKind::Lua { synced: false, .. }
        )
    }

    /// The name of a `lua` or `module` part.
    pub fn name(&self) -> Option<&str> {
        match &self.kind {
            PartKind::Lua { name, .. } | PartKind::Module { name, .. } => Some(name),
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
    for (i, p) in o
        .arr_of("parts", o.need("parts")?, 4096)?
        .iter()
        .enumerate()
    {
        m.parts.push(part(&format!("parts[{i}]"), p)?);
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
    if let Some(s) = o.get("sends") {
        for n in o.arr_of("sends", s, 1024)? {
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

fn part(at: &str, v: &Json) -> Result<Part, String> {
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
        ("module", true) => &["kind", "digest", "name", "replaces"],
        ("module", false) => &["kind", "digest", "name", "fuel_budget", "imports"],
        _ => return Err(format!("key {at}.kind is not data, lua or module")),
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
        None => true,
        Some(Json::Bool(b)) => *b,
        Some(_) => return Err(format!("key {at}.synced is not true or false")),
    };
    let when = match o.get("when") {
        None => None,
        Some(_) if synced => return Err(format!("key {at}.when is on a synced part")),
        Some(w) => Some(o.str_of("when", w)?.to_string()),
    };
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
    Ok(Part { kind, digest, when })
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
    /// Whether computer players play otherwise with the mod: it plays for them or steers what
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
                PartKind::Lua { .. } => false,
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
