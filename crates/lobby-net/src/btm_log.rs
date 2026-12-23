//! What btm prints, kept as a log file with the session's secret taken out (docs/DESIGN.md 3.8).
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many logs are kept, the new one included.
pub const LOGS_KEPT: usize = 20;
/// The most one look at a running btm takes in, so that a btm that prints without end can still be stopped.
const STEP: u64 = 4 << 20;
/// A log over this has its middle left out, and what btm printed is dropped from the disk each time it reaches this.
const LOG_MAX: u64 = 16 << 20;
/// How much of the end is kept then: why btm ended is there.
const TAIL: usize = 256 << 10;
/// The letters and digits of an invite code after `BTM`; codes of older versions have more.
const CODE_CHARS: usize = 20;

/// The log of one run of btm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BtmLog {
    pub path: PathBuf,
    pub errors: usize,
    pub warnings: usize,
}

/// Copies what btm prints into its log.
///
/// btm writes to a file that has no name any more, not to a pipe: a pipe nobody reads blocks btm when it is full, and one
/// whose reader is gone makes btm panic at its next line, so btm would not outlive the lobby.
#[derive(Debug)]
pub(crate) struct Recorder {
    raw: File,
    out: File,
    /// The start of a line whose end btm hasn't written.
    partial: Vec<u8>,
    written: u64,
    /// The end of what came after the log was full.
    tail: Vec<u8>,
    secrets: Vec<String>,
    log: BtmLog,
}

impl Recorder {
    /// A new log in `dir`, without the oldest ones there, and btm's stdout and stderr.
    pub(crate) fn new(dir: &Path, secrets: Vec<String>) -> io::Result<(Recorder, File, File)> {
        std::fs::create_dir_all(dir)?;
        let (path, out) = create(dir)?;
        prune(dir, &path);
        let made = nameless(&path.with_extension("raw"))
            .and_then(|(raw, w)| Ok((raw, w.try_clone()?, w)))
            .inspect_err(|_| drop(std::fs::remove_file(&path)));
        let (raw, stdout, stderr) = made?;
        let log = BtmLog {
            path,
            errors: 0,
            warnings: 0,
        };
        let recorder = Recorder {
            raw,
            out,
            partial: Vec::new(),
            written: 0,
            tail: Vec::new(),
            secrets,
            log,
        };
        Ok((recorder, stdout, stderr))
    }

    /// Takes in what btm printed since the last call; returns whether there was anything.
    pub(crate) fn step(&mut self) -> io::Result<bool> {
        let from = self.partial.len();
        let n = (&self.raw).take(STEP).read_to_end(&mut self.partial)?;
        if let Some(end) = self.partial[from..].iter().rposition(|b| *b == b'\n') {
            let rest = self.partial.split_off(from + end + 1);
            let lines = std::mem::replace(&mut self.partial, rest);
            self.write(&lines)?;
        }
        // a line btm prints right here is lost, which only a log with a gap can suffer
        if n == 0 && self.raw.stream_position()? >= LOG_MAX {
            self.raw.set_len(0)?;
            self.raw.rewind()?;
        }
        Ok(n > 0)
    }

    /// Takes in the rest, once btm has ended.
    pub(crate) fn finish(mut self) -> io::Result<BtmLog> {
        while self.step()? {}
        let rest = std::mem::take(&mut self.partial);
        self.write(&rest)?;
        if !self.tail.is_empty() {
            let from = self
                .tail
                .iter()
                .position(|b| *b == b'\n')
                .map_or(0, |i| i + 1);
            self.out.write_all(
                b"\n[btm-lobby: lines are left out here, since the log is too long]\n",
            )?;
            self.out.write_all(&self.tail[from..])?;
        }
        Ok(self.log)
    }

    /// Drops the log of a btm that didn't start.
    pub(crate) fn discard(self) {
        drop(self.out);
        let _ = std::fs::remove_file(&self.log.path);
    }

    fn write(&mut self, lines: &[u8]) -> io::Result<()> {
        let text = redact(&String::from_utf8_lossy(lines), &self.secrets);
        for line in text.lines() {
            match level(line) {
                Some(Level::Error) => self.log.errors += 1,
                Some(Level::Warning) => self.log.warnings += 1,
                None => {}
            }
        }
        if self.written + text.len() as u64 <= LOG_MAX && self.tail.is_empty() {
            self.written += text.len() as u64;
            return self.out.write_all(text.as_bytes());
        }
        self.tail.extend_from_slice(text.as_bytes());
        self.tail.drain(..self.tail.len().saturating_sub(TAIL));
        Ok(())
    }
}

/// Makes a file only this user can read: a log names the players' addresses.
fn create_private(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.append(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

/// A file to append to and a reader of it, whose name is gone before btm writes the invite code there.
fn nameless(path: &Path) -> io::Result<(File, File)> {
    let w = create_private(path)?;
    // truncating takes write access
    let r = OpenOptions::new().read(true).write(true).open(path);
    std::fs::remove_file(path)?;
    Ok((r?, w))
}

fn create(dir: &Path) -> io::Result<(PathBuf, File)> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let base = format!("btm-{}", stamp(secs));
    let mut n = 1;
    loop {
        let name = match n {
            1 => format!("{base}.log"),
            n => format!("{base}-{n}.log"),
        };
        let path = dir.join(name);
        match create_private(&path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists && n < 100 => n += 1,
            r => return r.map(|f| (path, f)),
        }
    }
}

/// `20261223-210435Z`: UTC, so that names sort by time.
fn stamp(secs: u64) -> String {
    let (days, s) = (secs / 86400, secs % 86400);
    // years that start in March, from 0000-03-01, so that a leap day is a year's last
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    format!("{year:04}{month:02}{day:02}-{h:02}{m:02}{s:02}Z")
}

fn prune(dir: &Path, new: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut old: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            p != new && name.starts_with("btm-") && name.ends_with(".log")
        })
        .collect();
    old.sort();
    let extra = (old.len() + 1).saturating_sub(LOGS_KEPT);
    for p in &old[..extra] {
        if let Err(e) = std::fs::remove_file(p) {
            log::warn!("cannot remove {}: {e}", p.display());
        }
    }
}

/// The text without `secrets` and without any invite or reply code: btm makes new codes itself while it runs.
fn redact(text: &str, secrets: &[String]) -> String {
    let mut text = text.to_string();
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        text = text.replace(s.as_str(), "[hidden]");
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find("BTM-") {
        let (before, code) = rest.split_at(at);
        out.push_str(before);
        let end = code
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .unwrap_or(code.len());
        let chars = code[4..end].bytes().filter(|b| *b != b'-').count();
        if chars >= CODE_CHARS {
            out.push_str("BTM-[hidden]");
        } else {
            out.push_str(&code[..end]);
        }
        rest = &code[end..];
    }
    out + rest
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Error,
    Warning,
}

/// How btm's lines that tell of a failure start. It has no levels: only `warning:` is a word of its own.
const ERRORS: &[&str] = &[
    // what btm ends with exit code 1 for
    "btm-playtest: ",
    // a mod or a mod set refused, dropped or failing
    "mods: ",
    // the engine module says something only before it ends the match
    "engine: ",
    "netplay: desync at tick ",
    "netplay: the host reports a desync ",
    "no display server: ",
    "the window could not be opened: ",
    "the graphics adapter is lost: ",
    // a fault, as btm reports it on Windows
    "crash: fault ",
    "fatal runtime error: ",
];

fn level(line: &str) -> Option<Level> {
    // a guest's btm asks for the code with no line end, so its next line follows on
    let line = line.strip_prefix("invite code: ").unwrap_or(line);
    if says(line, "warning:")
        || line.starts_with("netplay: an order is dropped")
        || line.starts_with("lockstep: before tick ") && line.contains(" is refused: ")
    {
        Some(Level::Warning)
    } else if ERRORS.iter().any(|e| line.starts_with(e))
        || line.starts_with("thread '")
            && (line.contains(" panicked at ") || line.contains(" has overflowed its stack"))
        || says(line, "error:")
    {
        Some(Level::Error)
    } else {
        None
    }
}

/// Whether `word` is in the line as a word, in any case, as in graphics drivers' `MESA: error: ...`.
fn says(line: &str, word: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.match_indices(word)
        .any(|(i, _)| !line[..i].ends_with(|c: char| c.is_alphanumeric()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn btms_own_lines_are_counted() {
        for (line, want) in [
            (
                "btm-playtest: warning: /c/btm-config.toml:3: unknown setting",
                Some(Level::Warning),
            ),
            (
                "netplay: warning: slot 1 (\"Al\") runs another build of the program; the match may go out of step",
                Some(Level::Warning),
            ),
            (
                "mods: warning: the record's game data (ab) is not this machine's (cd)",
                Some(Level::Warning),
            ),
            (
                "netplay: an order is dropped: too many wait for the host",
                Some(Level::Warning),
            ),
            (
                "lockstep: before tick 90 a command of slot 1 is refused: no such unit",
                Some(Level::Warning),
            ),
            (
                "WARNING: some driver is not conformant",
                Some(Level::Warning),
            ),
            (
                "btm-playtest: netplay: cannot bind: Address already in use",
                Some(Level::Error),
            ),
            (
                "mods: snow: dropped: the Lua runtime trapped: unreachable",
                Some(Level::Error),
            ),
            (
                "invite code: btm-playtest: netplay: the code is mistyped",
                Some(Level::Error),
            ),
            ("engine: the arena is full", Some(Level::Error)),
            (
                "netplay: desync at tick 812: slot 0 00ff, slot 1 00fe",
                Some(Level::Error),
            ),
            (
                "netplay: the host reports a desync at tick 812: slot 0 00ff",
                Some(Level::Error),
            ),
            (
                "thread 'main' (71) panicked at src/main.rs:3:5:",
                Some(Level::Error),
            ),
            ("thread 'main' has overflowed its stack", Some(Level::Error)),
            ("crash: fault 0xc0000005 at 0x1", Some(Level::Error)),
            ("MESA: error: ZINK: failed", Some(Level::Error)),
            ("netplay: hosting as slot 0", None),
            ("lockstep: the match is over after tick 900", None),
            ("lockstep: ended before tick 1: left", None),
            ("12 sounds", None),
            ("noerror: x", None),
        ] {
            assert_eq!(level(line), want, "{line}");
        }
    }

    #[test]
    fn codes_and_secrets_are_hidden() {
        let secrets = ["deadbeef01".to_string(), String::new()];
        for (text, want) in [
            ("    BTM-25ZG-0001-XT3P-MHTP-ZXSX\n", "    BTM-[hidden]\n"),
            (
                "a BTM-25ZG-0001-XT3P-MHTP-ZXSX, b BTM-25ZG-0001-XT3P-MHTP-ZXSX-SGR8-AZZP-PG0C.",
                "a BTM-[hidden], b BTM-[hidden].",
            ),
            ("BTM-short é BTM-", "BTM-short é BTM-"),
            ("secret deadbeef01!", "secret [hidden]!"),
        ] {
            assert_eq!(redact(text, &secrets), want);
        }
    }

    #[test]
    fn a_log_that_is_too_long_keeps_its_start_its_end_and_the_counts() {
        let dir = std::env::temp_dir().join(format!("btm-log-long-{}", std::process::id()));
        let (mut r, mut btm, _) = Recorder::new(&dir, Vec::new()).unwrap();
        writeln!(btm, "the start").unwrap();
        let mebibyte = "mods: a: no\n".repeat((1 << 20) / 12);
        for _ in 0..18 {
            btm.write_all(mebibyte.as_bytes()).unwrap();
            while r.step().unwrap() {}
        }
        assert!(r.raw.metadata().unwrap().len() < LOG_MAX);
        writeln!(btm, "the end").unwrap();
        let log = r.finish().unwrap();
        assert_eq!(log.errors, 18 * ((1 << 20) / 12));
        let text = std::fs::read_to_string(&log.path).unwrap();
        #[cfg(unix)]
        {
            let m = std::fs::metadata(&log.path).unwrap();
            assert_eq!(
                std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(text.starts_with("the start\nmods: a: no\n") && text.ends_with("no\nthe end\n"));
        assert!(text.contains("no\n\n[btm-lobby: lines are left out here"));
        assert!(text.len() as u64 <= LOG_MAX + TAIL as u64 + 100);
    }

    #[test]
    fn names_are_the_time_in_utc() {
        assert_eq!(stamp(0), "19700101-000000Z");
        assert_eq!(stamp(951_782_400), "20000229-000000Z");
        assert_eq!(stamp(1_798_059_875), "20261223-210435Z");
        assert_eq!(stamp(1_798_761_599), "20261231-235959Z");
    }
}
