//! Which mods of a list get in each other's way (docs/DESIGN.md 7.12).
//!
//! Of two mods with a file at the same path, btm uses the later one's (btm's specs/mods.md 4.4).
//! That is often what the players want, so this says what is lost and never refuses a list.

use std::collections::{BTreeMap, BTreeSet};

use lobby_core::mods::Digest;

use crate::manifest::{Manifest, PartKind, fold};

/// Something about two mods of a list, by their places in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conflict {
    /// btm refuses the list: both replace this module of it.
    SameModule {
        earlier: usize,
        later: usize,
        module: String,
    },
    /// Two mods of one name, most likely versions of the same.
    SameMod { earlier: usize, later: usize },
    /// The later mod's files are used in place of the earlier one's.
    Files {
        earlier: usize,
        later: usize,
        /// The files of the earlier mod that aren't used.
        lost: usize,
        /// How many files the earlier mod has.
        of: usize,
        /// One of them.
        example: String,
        /// Only pictures, models and sounds of the player's own view.
        looks_only: bool,
        /// Less would be lost with the earlier mod after the later one.
        swap: bool,
    },
}

impl Conflict {
    /// Where the two mods are in the list.
    pub fn places(&self) -> (usize, usize) {
        match self {
            Self::SameModule { earlier, later, .. }
            | Self::SameMod { earlier, later }
            | Self::Files { earlier, later, .. } => (*earlier, *later),
        }
    }

    fn weight(&self) -> u8 {
        match self {
            Self::SameModule { .. } => 0,
            Self::SameMod { .. } => 1,
            Self::Files { swap: true, .. } => 2,
            Self::Files { .. } => 3,
        }
    }
}

/// A mod's data files by folded path: the digest and the path as the mod has it. A path can have a
/// synced and an unsynced file.
type Files<'a> = BTreeMap<(Vec<u8>, bool), (Digest, &'a str)>;

fn files(m: &Manifest) -> Files<'_> {
    let data = m.parts.iter().filter_map(|p| match &p.kind {
        PartKind::Data { path, synced } => {
            Some(((fold(path.as_bytes()), *synced), (p.digest, path.as_str())))
        }
        _ => None,
    });
    data.collect()
}

fn modules(m: &Manifest) -> BTreeSet<&str> {
    let parts = m.parts.iter().filter_map(|p| match &p.kind {
        PartKind::Module { replaces, .. } => replaces.as_deref(),
        _ => None,
    });
    parts.collect()
}

/// The files of `a` that aren't used with `b` after it, and whether the match itself stays the same.
fn lost<'a>(a: &Files<'a>, b: &Files<'_>) -> (Vec<&'a str>, bool) {
    let (mut gone, mut looks_only) = (Vec::new(), true);
    for ((path, synced), (digest, name)) in a {
        let by = |s: bool| b.get(&(path.clone(), s)).is_some_and(|(d, _)| d != digest);
        // the match reads only synced files, and each player's view the later mod's of either kind
        if by(true) || by(false) {
            gone.push(*name);
            looks_only &= !(*synced && by(true));
        }
    }
    (gone, looks_only)
}

/// The conflicts of a list in load order, the worst first. `None` is a mod whose manifest isn't
/// here yet.
pub fn find(mods: &[Option<&Manifest>]) -> Vec<Conflict> {
    let known: Vec<(usize, &Manifest, Files<'_>)> = mods
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.map(|m| (i, m, files(m))))
        .collect();
    let mut out = Vec::new();
    for (n, (later, b, b_files)) in known.iter().enumerate() {
        for (earlier, a, a_files) in &known[..n] {
            let (earlier, later) = (*earlier, *later);
            if let Some(module) = modules(a).intersection(&modules(b)).next() {
                out.push(Conflict::SameModule {
                    earlier,
                    later,
                    module: module.to_string(),
                });
            }
            if a.name.trim().eq_ignore_ascii_case(b.name.trim()) {
                // their files are the same ones, so naming those too says nothing more
                out.push(Conflict::SameMod { earlier, later });
                continue;
            }
            let (gone, looks_only) = lost(a_files, b_files);
            let Some(example) = gone.first() else {
                continue;
            };
            let swapped = lost(b_files, a_files).0.len();
            // by share: a small mod made to go over a large one loses most of itself before it
            let swap = gone.len() * b_files.len() > swapped * a_files.len()
                && gone.len() * 2 >= a_files.len();
            out.push(Conflict::Files {
                earlier,
                later,
                lost: gone.len(),
                of: a_files.len(),
                example: example.to_string(),
                looks_only,
                swap,
            });
        }
    }
    out.sort_by_key(Conflict::weight);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::read_checked;
    use crate::store::sha256;

    /// A mod with these files; one that starts with `~` is unsynced, and what is after `=` is its
    /// content.
    fn made(name: &str, files: &[&str]) -> Manifest {
        let parts: Vec<String> = files
            .iter()
            .map(|f| {
                let (path, content) = f.split_once('=').unwrap_or((f, name));
                let (path, scope) = match path.strip_prefix('~') {
                    Some(p) => (p, r#", "synced": false"#),
                    None => (path, ""),
                };
                let digest = sha256(format!("{path} {content}").as_bytes());
                format!(r#"{{"kind": "data", "digest": "{digest}", "path": "{path}"{scope}}}"#)
            })
            .collect();
        let json = format!(
            r#"{{"format": 1, "name": "{name}", "version": "1", "parts": [{}]}}"#,
            parts.join(", ")
        );
        read_checked(json.as_bytes()).unwrap()
    }

    fn found(mods: &[&Manifest]) -> Vec<Conflict> {
        find(&mods.iter().map(|m| Some(*m)).collect::<Vec<_>>())
    }

    #[test]
    fn mods_with_other_files_or_the_same_ones_go_together() {
        let a = made("A", &["units/a.fbi", "units/same.fbi=x"]);
        let b = made("B", &["units/b.fbi", "units/same.fbi=x"]);
        assert!(found(&[&a, &b]).is_empty());
        assert!(find(&[Some(&a), None]).is_empty());
    }

    #[test]
    fn a_small_mod_before_a_large_one_should_come_after_it() {
        let small = made("Small", &["units/ARMCOM.fbi"]);
        let large = made("Large", &["units/armcom.fbi", "units/b.fbi", "units/c.fbi"]);
        let files = |swap, of| Conflict::Files {
            earlier: 0,
            later: 1,
            lost: 1,
            of,
            example: if swap {
                "units/ARMCOM.fbi".into()
            } else {
                "units/armcom.fbi".into()
            },
            looks_only: false,
            swap,
        };
        assert_eq!(found(&[&small, &large]), [files(true, 1)]);
        // following the advice ends it
        assert_eq!(found(&[&large, &small]), [files(false, 3)]);
    }

    #[test]
    fn mods_that_cover_each_other_alike_get_no_advice() {
        let a = made("A", &["a.fbi", "b.fbi"]);
        let b = made("B", &["a.fbi", "b.fbi"]);
        for list in [[&a, &b], [&b, &a]] {
            let all = found(&list);
            assert!(
                matches!(all[..], [Conflict::Files { swap: false, .. }]),
                "{all:?}"
            );
        }
    }

    #[test]
    fn an_unsynced_file_changes_only_what_the_player_sees_and_hears() {
        let real = made("Real", &["sounds/a.wav"]);
        let looks = made("Looks", &["~sounds/a.wav"]);
        for list in [[&real, &looks], [&looks, &real]] {
            let all = found(&list);
            assert!(
                matches!(
                    all[..],
                    [Conflict::Files {
                        looks_only: true,
                        swap: false,
                        ..
                    }]
                ),
                "{all:?}"
            );
        }
    }

    #[test]
    fn two_versions_of_a_mod_are_said_once_and_first() {
        let old = made("Mine", &["a.fbi=1"]);
        let new = made("mine", &["a.fbi=2"]);
        let other = made("Other", &["a.fbi=3"]);
        let all = found(&[&other, &old, &new]);
        assert_eq!(
            all[0],
            Conflict::SameMod {
                earlier: 1,
                later: 2
            }
        );
        assert_eq!(all.len(), 3, "{all:?}");
    }
}
