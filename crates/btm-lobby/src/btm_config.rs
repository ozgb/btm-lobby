//! btm's own settings (docs/DESIGN.md 1): what `btm-playtest --config-schema` says there is, and the values in
//! `btm-config.toml`. The file is btm's and the player's: keys and comments the lobby doesn't know stay as they are.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml_edit::{Document, DocumentMut, Item, TomlError};

/// A setting the lobby knows how to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub key: String,
    pub label: String,
    pub help: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Bool {
        default: bool,
    },
    /// `WIDTHxHEIGHT` from `min` to `max`, or one of `choices`.
    Size {
        default: String,
        min: (u32, u32),
        max: (u32, u32),
        choices: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    Text(String),
}

/// The settings a btm has and what the file gives them; a setting the file leaves out, or gives a
/// value btm would warn about, has its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtmSettings {
    pub path: PathBuf,
    pub settings: Vec<Setting>,
    pub values: BTreeMap<String, Value>,
    /// The settings the file has a value for, good or not.
    pub in_file: BTreeSet<String>,
}

impl BtmSettings {
    /// Takes in a change the file has now.
    pub fn saved(&mut self, key: String, value: Option<Value>) {
        match value {
            Some(v) => {
                self.in_file.insert(key.clone());
                self.values.insert(key, v);
            }
            None => {
                self.in_file.remove(&key);
                self.values.remove(&key);
            }
        }
    }
}

/// A new value for a setting, or `None` to take it out of the file.
pub type Change = (String, Option<Value>);

fn size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    Some((number(w)?, number(h)?))
}

impl Kind {
    pub fn default_value(&self) -> Value {
        match self {
            Kind::Bool { default } => Value::Bool(*default),
            Kind::Size { default, .. } => Value::Text(default.clone()),
        }
    }

    /// Why btm wouldn't take `value`, if it wouldn't.
    pub fn check(&self, value: &Value) -> Result<(), String> {
        match (self, value) {
            (Kind::Bool { .. }, Value::Bool(_)) => Ok(()),
            (
                Kind::Size {
                    min, max, choices, ..
                },
                Value::Text(t),
            ) => {
                let fits = size(t).is_some_and(|(w, h)| {
                    (min.0..=max.0).contains(&w) && (min.1..=max.1).contains(&h)
                });
                if fits || choices.contains(t) {
                    return Ok(());
                }
                let mut why = format!("{}x{} to {}x{}", min.0, min.1, max.0, max.1);
                for c in choices {
                    why.push_str(", or ");
                    why.push_str(c);
                }
                Err(why)
            }
            _ => Err("the wrong type".into()),
        }
    }
}

#[derive(Deserialize)]
struct Schema {
    schema: u64,
    settings: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Entry {
    key: String,
    label: String,
    #[serde(default)]
    help: String,
    #[serde(flatten)]
    kind: EntryKind,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum EntryKind {
    Bool {
        default: bool,
    },
    Size {
        default: String,
        min: String,
        max: String,
        #[serde(default)]
        choices: Vec<String>,
    },
}

/// Reads what `--config-schema` printed. Settings of a type this lobby doesn't know are left out, as
/// btm's README asks.
pub fn parse_schema(json: &str) -> Result<Vec<Setting>, String> {
    let schema: Schema =
        serde_json::from_str(json).map_err(|e| format!("btm's settings can't be read: {e}"))?;
    if schema.schema != 1 {
        return Err(format!(
            "this lobby can't read version {} of btm's settings",
            schema.schema
        ));
    }
    Ok(schema
        .settings
        .into_iter()
        .filter_map(|v| serde_json::from_value::<Entry>(v).ok())
        .filter_map(|e| {
            Some(Setting {
                kind: match e.kind {
                    EntryKind::Bool { default } => Kind::Bool { default },
                    EntryKind::Size {
                        default,
                        min,
                        max,
                        choices,
                    } => Kind::Size {
                        default,
                        min: size(&min)?,
                        max: size(&max)?,
                        choices,
                    },
                },
                key: e.key,
                label: e.label,
                help: e.help,
            })
        })
        .collect())
}

/// The file's text, and empty when there is no file.
fn read_text(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn not_toml(path: &Path, e: TomlError) -> String {
    format!("{} is not valid TOML: {e}", path.display())
}

/// `text` without the line that sets `key`. `DocumentMut::remove` would take the comments above it too.
fn without(text: &str, key: &str) -> Result<String, TomlError> {
    let doc = Document::parse(text)?;
    let span = doc
        .get_key_value(key)
        .filter(|(_, item)| item.is_value())
        .and_then(|(k, item)| Some(k.span()?.start..item.span()?.end));
    let Some(span) = span else {
        return Ok(text.to_string());
    };
    let start = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
    let end = text[span.end..]
        .find('\n')
        .map_or(text.len(), |i| span.end + i + 1);
    Ok(format!("{}{}", &text[..start], &text[end..]))
}

fn value_of(item: &Item) -> Option<Value> {
    item.as_bool()
        .map(Value::Bool)
        .or_else(|| item.as_str().map(|s| Value::Text(s.to_string())))
}

/// Reads the values the file gives `settings`.
pub fn read(path: &Path, settings: Vec<Setting>) -> Result<BtmSettings, String> {
    let doc: DocumentMut = read_text(path)?.parse().map_err(|e| not_toml(path, e))?;
    let in_file = settings
        .iter()
        .filter(|s| doc.get(&s.key).is_some_and(Item::is_value))
        .map(|s| s.key.clone())
        .collect();
    let values = settings
        .iter()
        .filter_map(|s| {
            let v = value_of(doc.get(&s.key)?)?;
            s.kind.check(&v).ok()?;
            Some((s.key.clone(), v))
        })
        .collect();
    Ok(BtmSettings {
        path: path.to_path_buf(),
        settings,
        values,
        in_file,
    })
}

/// Makes `changes` in the file, as it is on disk now, and leaves the rest of it alone.
pub fn save(path: &Path, changes: &[Change]) -> Result<(), String> {
    // a rename onto a symlink would replace the link and leave the player's real file behind
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut text = read_text(path)?;
    for (key, _) in changes.iter().filter(|(_, v)| v.is_none()) {
        text = without(&text, key).map_err(|e| not_toml(path, e))?;
    }
    let mut doc: DocumentMut = text.parse().map_err(|e| not_toml(path, e))?;
    for (key, value) in changes {
        let Some(value) = value else { continue };
        let mut new = match value {
            Value::Bool(b) => toml_edit::Value::from(*b),
            Value::Text(t) => toml_edit::Value::from(t.as_str()),
        };
        match doc.get_mut(key).and_then(Item::as_value_mut) {
            Some(old) => {
                *new.decor_mut() = old.decor().clone();
                *old = new;
            }
            None => doc[key.as_str()] = Item::Value(new),
        }
    }
    let io = |e| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
    fs::write(&tmp, doc.to_string()).map_err(io)?;
    if let Ok(meta) = fs::metadata(path) {
        let _ = fs::set_permissions(&tmp, meta.permissions());
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        io(e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = r#"{"schema": 1, "settings": [
        {"key": "size", "label": "Match size", "help": "h", "type": "size", "default": "640x480",
         "min": "640x480", "max": "3840x2160", "choices": ["native"]},
        {"key": "volume", "label": "Volume", "help": "h", "type": "slider", "default": 3},
        {"key": "fps", "label": "Frame-rate counter", "help": "h", "type": "bool", "default": false}]}"#;

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn unknown_types_and_versions_are_left_out() {
        let s = parse_schema(SCHEMA).unwrap();
        let keys: Vec<&str> = s.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["size", "fps"]);
        assert_eq!(s[1].kind, Kind::Bool { default: false });
        assert!(parse_schema(&SCHEMA.replacen('1', "2", 1)).is_err());
        assert!(parse_schema("no").is_err());
    }

    #[test]
    fn sizes_are_checked_as_btm_does() {
        let s = parse_schema(SCHEMA).unwrap().remove(0);
        for ok in ["640x480", "1920x1080", "3840x2160", "native"] {
            assert_eq!(s.kind.check(&text(ok)), Ok(()), "{ok}");
        }
        for bad in [
            "", "x", "639x480", "640x2161", "640X480", "+640x480", "Native",
        ] {
            assert!(s.kind.check(&text(bad)).is_err(), "{bad:?}");
        }
        assert!(s.kind.check(&Value::Bool(true)).is_err());
    }

    #[test]
    fn saving_changes_only_what_was_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("btm").join("btm-config.toml");
        save(&path, &[("fps".into(), Some(Value::Bool(true)))]).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "fps = true\n");

        fs::write(
            &path,
            "# mine\nsize = \"9x9\"\nfps = true # on\nlater = [1, 2]\n",
        )
        .unwrap();
        let schema = parse_schema(SCHEMA).unwrap();
        let read_back = read(&path, schema.clone()).unwrap();
        assert_eq!(
            read_back.values,
            [("fps".to_string(), Value::Bool(true))].into(),
            "a value btm would refuse isn't shown as set"
        );
        assert_eq!(
            read_back.in_file,
            ["fps".to_string(), "size".to_string()].into(),
            "but it can be reset"
        );
        save(
            &path,
            &[
                ("fps".into(), Some(Value::Bool(false))),
                ("size".into(), Some(text("native"))),
            ],
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# mine\nsize = \"native\"\nfps = false # on\nlater = [1, 2]\n"
        );
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);

        fs::write(&path, "fps = = 1\n").unwrap();
        assert!(read(&path, schema).is_err());
        assert!(save(&path, &[("fps".into(), Some(Value::Bool(false)))]).is_err());
        assert!(save(&path, &[("fps".into(), None)]).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "fps = = 1\n");
    }

    #[test]
    fn a_reset_removes_the_key_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("btm-config.toml");
        for (before, after) in [
            (
                "# my settings\n\n# big\nsize = \"native\" # all of it\nlater = 1\n",
                "# my settings\n\n# big\nlater = 1\n",
            ),
            ("later = 1\r\n  \"size\" = 3\r\n", "later = 1\n"),
            ("size = \"native\"", ""),
            (
                "size = [\n  1,\n]\n[size2]\nsize = 1\n",
                "[size2]\nsize = 1\n",
            ),
            ("[t]\nsize = 1\n", "[t]\nsize = 1\n"),
        ] {
            fs::write(&path, before).unwrap();
            save(&path, &[("size".into(), None)]).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), after);
        }

        fs::write(&path, "size = \"native\"\nfps = true\n").unwrap();
        save(
            &path,
            &[
                ("fps".into(), Some(Value::Bool(false))),
                ("size".into(), None),
            ],
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "fps = false\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_file_stays_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles.toml");
        let link = dir.path().join("btm-config.toml");
        fs::write(&real, "fps = true\n").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        save(&link, &[("fps".into(), Some(Value::Bool(false)))]).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "fps = false\n");
    }
}
