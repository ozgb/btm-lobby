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
/// What an archive ends with.
const END: &[u8] = b"Cavedog Entertainment";
/// How many places in a program are tried as an archive's start, and as its end.
const PLACES_MAX: usize = 8;
/// How far into a program its first compressed file is looked for, and how much is unpacked to
/// find it: a wrong start seldom gets far, but a crafted one could at every byte.
const PACKED_FROM: usize = 64 << 10;
const SEARCH_MAX: u64 = 256 << 20;
/// The most files looked at in an installer.
const FILES_MAX: usize = 256;

/// Whether a file of this name can be one.
pub fn is_original(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".exe", ".ufo", ".hpi", ".ccx", ".gp3"]
        .iter()
        .any(|e| name.ends_with(e))
}

fn mounted(archive: &[u8]) -> Option<Fs> {
    let mut fs = Fs::new();
    let size = archive.len() as u64;
    fs.mount_archive_reader(
        "original",
        archive.to_vec(),
        size,
        0,
        ArchiveOptions::default(),
    )
    .ok()?;
    Some(fs)
}

/// Where `what` is in `bytes`.
fn places<'a>(bytes: &'a [u8], what: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let found = bytes.windows(what.len()).enumerate();
    found
        .filter(move |(_, w)| *w == what)
        .map(|(at, _)| at)
        .take(PLACES_MAX)
}

/// The archive that lies whole in a program, whatever comes after it.
fn whole(file: &[u8]) -> Option<Fs> {
    places(file, MAGIC).find_map(|at| {
        let rest = &file[at..];
        mounted(rest).or_else(|| {
            places(rest, END)
                .map(|end| end + END.len())
                .filter(|end| *end < rest.len())
                .find_map(|end| mounted(&rest[..end]))
        })
    })
}

/// The file compressed at the start of `bytes` when the checksum after it is right, and where
/// the next can start. Old Wise installers are a row of these, some with an empty byte between.
/// What it unpacks comes off `left`.
fn packed_file(bytes: &[u8], left: &mut u64) -> Option<(Vec<u8>, usize)> {
    let mut read = DeflateDecoder::new(bytes).take(*left);
    let mut out = Vec::new();
    let done = read.read_to_end(&mut out);
    *left -= out.len() as u64;
    if done.is_err() || out.is_empty() || *left == 0 {
        return None;
    }
    let end = usize::try_from(read.get_ref().total_in()).ok()?;
    let mut crc = Crc::new();
    crc.update(&out);
    let sum = crc.sum().to_le_bytes();
    let next = (end..=end + 1).find(|&at| bytes.get(at..at + 4) == Some(&sum[..]))?;
    Some((out, next + 4))
}

/// The archives compressed in an installer. `go_on` is asked now and then.
fn packed(file: &[u8], mut go_on: impl FnMut() -> bool) -> Vec<Fs> {
    let mut out = Vec::new();
    let mut search = SEARCH_MAX;
    let mut first = None;
    for at in 0..file.len().min(PACKED_FROM) {
        if search == 0 || at % 256 == 0 && !go_on() {
            return out;
        }
        if packed_file(&file[at..], &mut search).is_some() {
            first = Some(at);
            break;
        }
    }
    let (Some(mut at), mut left) = (first, 2 * FILE_MAX) else {
        return out;
    };
    for _ in 0..FILES_MAX {
        let rest = file.get(at..).unwrap_or_default();
        let next = (0..=1).find_map(|gap| {
            let (bytes, next) = packed_file(rest.get(gap..)?, &mut left)?;
            Some((bytes, gap + next))
        });
        let Some((bytes, next)) = next.filter(|_| go_on()) else {
            break;
        };
        at += next;
        if bytes.starts_with(MAGIC) {
            out.extend(mounted(&bytes));
        }
    }
    out
}

/// Tells `each` of every file of the archives in `file`: its folded path, and what reads it.
/// `each` is also asked with `None` now and then in between, and ends it by returning false.
pub fn read(
    file: &[u8],
    mut each: impl FnMut(Option<(&[u8], &dyn Fn() -> Option<Vec<u8>>)>) -> bool,
) {
    let found = match whole(file) {
        Some(fs) => vec![fs],
        None => packed(file, || each(None)),
    };
    for fs in found {
        for entry in fs.entries() {
            if entry.is_dir || entry.size > FILE_MAX {
                continue;
            }
            let read = || fs.read_file_limit(&entry.path, FILE_MAX).ok();
            if !each(Some((&fold(&entry.path), &read))) {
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

    fn made(path: &str, bytes: &[u8]) -> Vec<u8> {
        let options = ArchiveWriteOptions {
            compress: true,
            ..ArchiveWriteOptions::default()
        };
        write_archive(&[ArchiveFile::new(path, bytes)], options).unwrap()
    }

    /// An installer of compressed files, each with the empty bytes after it.
    fn installer(files: &[(&[u8], usize)]) -> Vec<u8> {
        let mut row = b"MZ an older one ".to_vec();
        for (file, gap) in files {
            let mut z = DeflateEncoder::new(Vec::new(), Compression::default());
            z.write_all(file).unwrap();
            row.extend(z.finish().unwrap());
            row.extend(vec![0; *gap]);
            let mut crc = Crc::new();
            crc.update(file);
            row.extend(crc.sum().to_le_bytes());
        }
        row
    }

    /// A game archive with one file, given out as it is and in both kinds of installer.
    pub fn given_out(path: &str, bytes: &[u8]) -> [Vec<u8>; 3] {
        let archive = made(path, bytes);
        let program = [b"MZ a program ".as_slice(), &[7; 300], &archive].concat();
        let row = installer(&[(b"a script of it", 0), (&archive, 1), (b"the end", 0)]);
        [archive, program, row]
    }

    fn all(file: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut got = Vec::new();
        read(file, |found| {
            got.extend(found.map(|(path, read)| (path.to_vec(), read().unwrap())));
            true
        });
        got
    }

    #[test]
    fn finds_the_archive_in_every_kind_of_original() {
        let map = [(b"MAPS/NEW.OTA".to_vec(), b"a map".to_vec())];
        let [archive, program, row] = given_out("maps/New.ota", b"a map");
        for file in [&archive, &program, &row] {
            assert_eq!(all(file), map);
            assert_eq!(all(&[file, b" signed".as_slice()].concat()), map);
        }
        let misled = [b"MZ HAPI\0\0\x01\0 is no archive".as_slice(), &row].concat();
        assert_eq!(all(&misled), map, "goes on to what is compressed");
        let mut asked = 0;
        read(&row, |_| {
            asked += 1;
            false
        });
        assert!(asked <= 2, "stops when told to");
    }

    #[test]
    fn a_large_first_file_does_not_hide_the_archive() {
        let noise: Vec<u8> = (0..200_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let archive = made("maps/New.ota", b"a map");
        assert_eq!(all(&installer(&[(&noise, 0), (&archive, 1)])).len(), 1);
    }

    #[test]
    fn a_file_without_an_archive_gives_nothing() {
        let broken = [MAGIC, &[0xff; 64]].concat();
        for file in [vec![], b"MZ".to_vec(), vec![0; 100_000], broken] {
            assert!(all(&file).is_empty());
        }
        assert!(is_original("Tropical.EXE") && is_original("a.ufo"));
        assert!(!is_original("parts.zip") && !is_original("exe"));
    }
}
