//! The game archives in the files that maps were first given out as (docs/DESIGN.md 7.4).
//!
//! Cavedog gave its maps out as installers: programs that hold a `.ufo` archive, whole or
//! compressed. Its terms let anyone pass the untouched file on, but not what is in it. The lobby
//! takes the archive out of a player's own copy; it never runs the program.

use std::io::Read;

use btm_files::vfs::{ArchiveOptions, Fs};
use flate2::Crc;
use flate2::bufread::DeflateDecoder;

use crate::manifest::fold;

/// The largest file read whole, and the most unpacked from one.
pub const FILE_MAX: u64 = 64 << 20;
const MAGIC: &[u8] = b"HAPI\0\0\x01\0";
/// How far into a program its archive or its first compressed file is looked for.
const PROGRAM_MAX: usize = 1 << 20;
const PACKED_FROM: usize = 64 << 10;
/// The most files looked at in an installer.
const FILES_MAX: usize = 256;

/// Whether a file of this name can be one.
pub fn is_original(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".exe", ".ufo", ".hpi", ".ccx", ".gp3"]
        .iter()
        .any(|e| name.ends_with(e))
}

/// The archives in the bytes of an archive or an installer.
fn archives(file: Vec<u8>) -> Vec<Vec<u8>> {
    if file.starts_with(MAGIC) {
        return vec![file];
    }
    let head = &file[..file.len().min(PROGRAM_MAX)];
    if let Some(at) = head.windows(MAGIC.len()).position(|w| w == MAGIC) {
        return vec![file[at..].to_vec()];
    }
    packed(&file)
}

/// The file compressed at the start of `bytes` when the checksum after it is right, and where
/// the next can start. Old Wise installers are a row of these, some with an empty byte between.
fn packed_file(bytes: &[u8], max: u64) -> Option<(Vec<u8>, usize)> {
    let mut read = DeflateDecoder::new(bytes).take(max + 1);
    let mut out = Vec::new();
    read.read_to_end(&mut out).ok()?;
    if out.is_empty() || out.len() as u64 > max {
        return None;
    }
    let end = usize::try_from(read.get_ref().total_in()).ok()?;
    let mut crc = Crc::new();
    crc.update(&out);
    let sum = crc.sum().to_le_bytes();
    (0..=1)
        .find_map(|gap| {
            let at = end + gap;
            (bytes.get(at..at + 4) == Some(&sum[..])).then_some(at + 4)
        })
        .map(|next| (out, next))
}

fn packed(file: &[u8]) -> Vec<Vec<u8>> {
    // a wrong start seldom gets far, but a crafted one could at every byte
    const FIRST_MAX: u64 = 64 << 10;
    let first = (0..file.len().min(PACKED_FROM)).find(|&at| {
        packed_file(
            &file[at..file.len().min(at + 2 * FIRST_MAX as usize)],
            FIRST_MAX,
        )
        .is_some()
    });
    let mut out = Vec::new();
    let (Some(mut at), mut left) = (first, FILE_MAX) else {
        return out;
    };
    for _ in 0..FILES_MAX {
        let rest = file.get(at..).unwrap_or_default();
        let Some((bytes, next)) = (0..=1).find_map(|gap| {
            let (b, n) = packed_file(rest.get(gap..)?, left)?;
            Some((b, n + gap))
        }) else {
            break;
        };
        left -= bytes.len() as u64;
        at += next;
        if bytes.starts_with(MAGIC) {
            out.push(bytes);
        }
    }
    out
}

/// Gives `each` the files of the archives in `file` that `wanted` says yes to, by folded path,
/// until it returns false.
pub fn read(
    file: Vec<u8>,
    wanted: impl Fn(&[u8]) -> bool,
    mut each: impl FnMut(&[u8], &[u8]) -> bool,
) {
    for archive in archives(file) {
        let size = archive.len() as u64;
        let mut fs = Fs::new();
        let options = ArchiveOptions {
            max_file_bytes: FILE_MAX as i64,
            ..ArchiveOptions::default()
        };
        if fs
            .mount_archive_reader("original", archive, size, 0, options)
            .is_err()
        {
            continue;
        }
        for entry in fs.entries() {
            let path = fold(&entry.path);
            if entry.is_dir || entry.size > FILE_MAX || !wanted(&path) {
                continue;
            }
            let Ok(bytes) = fs.read_file_limit(&entry.path, FILE_MAX) else {
                continue;
            };
            if !each(&path, &bytes) {
                return;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use btm_files::write::{ArchiveFile, ArchiveWriteOptions, write_archive};
    use flate2::Compression;
    use flate2::write::DeflateEncoder;

    use super::*;

    /// A game archive with one file, given out as it is and in both kinds of installer.
    pub fn given_out(path: &str, bytes: &[u8]) -> [Vec<u8>; 3] {
        let options = ArchiveWriteOptions {
            compress: true,
            ..ArchiveWriteOptions::default()
        };
        let archive = write_archive(&[ArchiveFile::new(path, bytes)], options).unwrap();
        let program = [b"MZ a program ".as_slice(), &[7; 300], &archive].concat();
        let mut row = b"MZ an older one ".to_vec();
        for (file, gap) in [
            (b"a script of it".as_slice(), 0),
            (&archive, 1),
            (b"the end", 0),
        ] {
            let mut z = DeflateEncoder::new(Vec::new(), Compression::default());
            z.write_all(file).unwrap();
            row.extend(z.finish().unwrap());
            row.extend(vec![0; gap]);
            let mut crc = Crc::new();
            crc.update(file);
            row.extend(crc.sum().to_le_bytes());
        }
        [archive, program, row]
    }

    #[test]
    fn finds_the_archive_in_every_kind_of_original() {
        for file in given_out("maps/New.ota", b"a map") {
            let mut got = Vec::new();
            read(
                file.clone(),
                |p| p == b"MAPS/NEW.OTA",
                |p, b| {
                    got.push((p.to_vec(), b.to_vec()));
                    true
                },
            );
            assert_eq!(got, [(b"MAPS/NEW.OTA".to_vec(), b"a map".to_vec())]);
            read(file, |_| false, |_, _| panic!("not asked for"));
        }
    }

    #[test]
    fn a_file_without_an_archive_gives_nothing() {
        let broken = [MAGIC, &[0xff; 64]].concat();
        for file in [vec![], b"MZ".to_vec(), vec![0; 100_000], broken] {
            read(file, |_| true, |_, _| panic!("nothing is in it"));
        }
        assert!(is_original("Tropical.EXE") && is_original("a.ufo"));
        assert!(!is_original("parts.zip") && !is_original("exe"));
    }
}
