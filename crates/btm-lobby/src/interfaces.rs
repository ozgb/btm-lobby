//! What a mod may ask of a build of btm: what `btm-playtest --mod-interfaces` prints and each release
//! publishes (docs/DESIGN.md 3.6).

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::manifest::{HOOKS, IMPORTS, Manifest, PartKind, TOP};

const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Interfaces {
    schema: u32,
    format: i64,
    requires: BTreeMap<String, i64>,
    options: BTreeMap<String, Limits>,
    keys: Vec<String>,
    hooks: Vec<String>,
    imports: Vec<String>,
    replaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Limits {
    min: i64,
    max: i64,
}

impl Interfaces {
    pub fn parse(json: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Head {
            schema: u32,
        }
        let bad = |e| format!("btm's list of what mods may ask can't be read: {e}");
        let head: Head = serde_json::from_str(json).map_err(bad)?;
        if head.schema != SCHEMA {
            return Err("this lobby is too old to read which mods btm plays".into());
        }
        serde_json::from_str(json).map_err(bad)
    }

    /// Those of btm-playtest-dc86f11 built with mods, for builds that don't say.
    pub fn unlisted() -> Self {
        let one = |k: &str| (k.to_string(), 1);
        Self {
            schema: SCHEMA,
            format: 1,
            requires: ["layout", "hooks", "lua", "options"].map(one).into(),
            options: [("cob_value_sets".to_string(), Limits { min: 1, max: 2 })].into(),
            keys: TOP.map(String::from).into(),
            hooks: HOOKS.iter().map(|h| h.0.to_string()).collect(),
            imports: IMPORTS.map(String::from).into(),
            replaces: Vec::new(),
        }
    }

    /// Why this btm would refuse a mod, going by its manifest alone.
    pub fn refusal(&self, m: &Manifest) -> Option<String> {
        if self.format != 1 {
            return Some("it is in a format this btm doesn't read".into());
        }
        if let Some(k) = m.keys.iter().find(|k| !self.keys.contains(k)) {
            return Some(format!("this btm doesn't know its key {k}"));
        }
        for (k, n) in &m.requires {
            match self.requires.get(k) {
                Some(have) if have == n => {}
                Some(have) => {
                    return Some(format!(
                        "it needs {k} version {n}, and this btm has {k} version {have}"
                    ));
                }
                None => return Some(format!("it needs {k} version {n}, and this btm has no {k}")),
            }
        }
        for (name, values) in &m.options {
            // an empty object names no option inside it
            if values.is_none()
                && self
                    .options
                    .keys()
                    .any(|o| o.split('.').next() == Some(name))
            {
                return Some(format!("option {name} isn't one this btm takes as it is"));
            }
            let Some(l) = self.options.get(name) else {
                return Some(format!("this btm has no option {name}"));
            };
            if let Some(v) = values
                .iter()
                .flatten()
                .find(|v| !(l.min..=l.max).contains(v))
            {
                return Some(format!(
                    "option {name} is {v}, and this btm takes {} to {}",
                    l.min, l.max
                ));
            }
        }
        if let Some(h) = m.hooks.iter().find(|h| !self.hooks.contains(&h.hook)) {
            return Some(format!("this btm has no hook {}", h.hook));
        }
        m.parts.iter().find_map(|p| match &p.kind {
            PartKind::Module {
                replaces: Some(r), ..
            } if !self.replaces.contains(r) => Some(format!(
                "it replaces btm's module {r}, which this btm can't do"
            )),
            PartKind::Module { imports, .. } => imports
                .iter()
                .find(|i| !self.imports.contains(i))
                .map(|i| format!("this btm has no import {i}")),
            _ => None,
        })
    }
}

/// btm's reason not to play a set, from what `--check-mods --json` prints.
pub fn set_refusal(json: &str) -> Result<Result<(), String>, String> {
    #[derive(Deserialize)]
    struct Report {
        schema: u32,
        ok: bool,
        #[serde(default)]
        error: String,
        #[serde(default)]
        warnings: Vec<Warning>,
    }
    #[derive(Deserialize)]
    struct Warning {
        kind: String,
    }
    let r: Report =
        serde_json::from_str(json).map_err(|e| format!("btm's answer can't be read: {e}"))?;
    if r.schema != SCHEMA {
        return Err("this lobby is too old to read btm's answer".into());
    }
    if !r.ok {
        let e = r.error.strip_prefix("mods: ").unwrap_or(&r.error);
        return Ok(Err(e.to_string()));
    }
    if r.warnings.iter().any(|w| w.kind == "match_text") {
        return Ok(Err(
            "they are too many, or have too many settings, for a match between people".into(),
        ));
    }
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::read_checked;

    const MAIN: &str = r#"{"schema": 1, "version": "btm-playtest 0.1.4 (6338c1b)", "format": 1,
        "requires": {"layout": 1, "hooks": 1, "lua": 1, "options": 1, "client_lua": 1},
        "options": {"cob_value_sets": {"min": 1, "max": 2}, "sizes.max_units": {"min": 250, "max": 3200}, "search_steps": {"min": 1333, "max": 100000}},
        "keys": ["format", "name", "version", "parts", "requires", "options", "hooks"], "imports": ["Self"],
        "hooks": ["CanTarget", "ResourceIncome"], "replaces": [], "later": true}"#;

    fn a_mod(more: &str) -> Manifest {
        let d = "0".repeat(64);
        let part = format!(r#"{{"kind": "lua", "digest": "{d}", "name": "m"}}"#);
        read_checked(
            format!(r#"{{"format": 1, "name": "x", "version": "1", "parts": [{part}], {more}}}"#)
                .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn each_build_is_asked_about_what_it_has() {
        let (new, old) = (Interfaces::parse(MAIN).unwrap(), Interfaces::unlisted());
        for more in [
            r#""requires": {"client_lua": 1}"#,
            r#""options": {"sizes": {"max_units": 3200}}"#,
            r#""options": {"search_steps": 5000}"#,
            r#""hooks": [{"hook": "ResourceIncome", "part": "m"}]"#,
        ] {
            let m = a_mod(more);
            assert_eq!(new.refusal(&m), None, "{more}");
            assert!(old.refusal(&m).is_some(), "{more}");
        }
        let both = a_mod(r#""requires": {"hooks": 1}, "options": {"cob_value_sets": [1, 2]}"#);
        assert_eq!((new.refusal(&both), old.refusal(&both)), (None, None));
    }

    #[test]
    fn a_refusal_says_what_is_missing() {
        let new = Interfaces::parse(MAIN).unwrap();
        for (more, why) in [
            (r#""store": 8"#, "its key store"),
            (r#""colour": 8"#, "its key colour"),
            (r#""options": {"sizes": {}}"#, "option sizes"),
            (r#""options": {"search_steps": "a"}"#, "option search_steps"),
            (
                r#""options": {"cob_value_sets": ["a"]}"#,
                "option cob_value_sets",
            ),
            (r#""requires": {"hooks": 2}"#, "needs hooks version 2"),
            (r#""requires": {"sizes": 1}"#, "no sizes"),
            (
                r#""options": {"sizes": {"max_units": 9999}}"#,
                "250 to 3200",
            ),
            (r#""options": {"sizes": {"shots": 9}}"#, "sizes.shots"),
            (
                r#""hooks": [{"hook": "Later", "part": "m"}]"#,
                "no hook Later",
            ),
        ] {
            let e = new.refusal(&a_mod(more)).unwrap();
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn btms_answer_about_a_set_is_read() {
        let read = |more: &str| set_refusal(&format!(r#"{{"schema": 1, {more}}}"#));
        let overlap =
            r#""ok": true, "warnings": [{"kind": "data_overlap", "path": "A", "mods": [1, 2]}]"#;
        assert_eq!(read(overlap), Ok(Ok(())));
        let long =
            r#""ok": true, "warnings": [{"kind": "match_text", "bytes": 5000, "max": 4096}]"#;
        assert!(read(long).unwrap().unwrap_err().contains("too many"));
        let no = r#""ok": false, "error": "mods: A 1 (abc) is wrong""#;
        assert_eq!(read(no), Ok(Err("A 1 (abc) is wrong".into())));
        assert!(set_refusal(r#"{"schema": 2, "ok": true}"#).is_err());
        assert!(set_refusal("").is_err());
    }

    #[test]
    fn a_later_schema_is_not_guessed_at() {
        let e = Interfaces::parse(r#"{"schema": 2}"#).unwrap_err();
        assert!(e.contains("too old"), "{e}");
        assert!(Interfaces::parse("[]").is_err());
    }
}
