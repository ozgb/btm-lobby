use crate::error::{Error, io};
use crate::launch::ModSet;
use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);
/// btm compiles its modules on the first check.
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest label; matches the cap on the listing's `btm` field (docs/DESIGN.md 2.1).
const LABEL_MAX: usize = 64;
/// The most output read from btm, in bytes: a check of mods that share thousands of files names each.
const OUTPUT_MAX: u64 = 16 << 20;
const UNKNOWN: &str = "unknown";

/// What `btm-playtest --version` prints (docs/DESIGN.md 3.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BtmVersion {
    /// The release tag without the `v`, or for example `0.1.3-dev`.
    pub version: String,
    /// The short commit hash, 7 lowercase hex digits, without `+dirty`; or `unknown`.
    pub commit: String,
    pub dirty: bool,
}

impl BtmVersion {
    /// Reads the one line, for example `btm-playtest 0.1.3 (a7e3c43+dirty)`; a newline, CR or CRLF may follow.
    pub fn parse(text: &str) -> Result<BtmVersion, Error> {
        let bad = |why: &str| Error::Version(format!("{why} in {text:?}"));
        let line = text.strip_suffix('\n').unwrap_or(text);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let rest = line
            .strip_prefix("btm-playtest ")
            .ok_or_else(|| bad("no \"btm-playtest \" at the start"))?;
        let (version, paren) = rest
            .split_once(' ')
            .ok_or_else(|| bad("no \"(<commit>)\" after the version"))?;
        if version.is_empty()
            || !version
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'(' && b != b')')
        {
            return Err(bad("a bad version"));
        }
        let inner = paren
            .strip_prefix('(')
            .and_then(|p| p.strip_suffix(')'))
            .ok_or_else(|| bad("no \"(<commit>)\" after the version"))?;
        let (commit, dirty) = match inner.strip_suffix("+dirty") {
            Some(c) => (c, true),
            None => (inner, false),
        };
        let hex = commit.len() == 7
            && commit
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !(hex || (commit == UNKNOWN && !dirty)) {
            return Err(bad(
                "not a 7 hex digit commit, with +dirty or not, nor \"unknown\"",
            ));
        }
        let v = BtmVersion {
            version: version.to_string(),
            commit: commit.to_string(),
            dirty,
        };
        if v.label().len() > LABEL_MAX {
            return Err(bad("a version too long"));
        }
        Ok(v)
    }

    /// The text host and guests compare: `0.1.3 (a7e3c43)`, `0.1.3 (a7e3c43+dirty)` or `0.1.3-dev (unknown)`.
    pub fn label(&self) -> String {
        let dirty = if self.dirty { "+dirty" } else { "" };
        format!("{} ({}{dirty})", self.version, self.commit)
    }
}

/// Runs `btm --version` and reads it. Blocks up to 10 s.
pub fn btm_version(btm: &Path) -> Result<BtmVersion, Error> {
    BtmVersion::parse(&version_text(btm)?)
}

/// What `program --version` prints. Blocks up to 10 s.
pub fn version_text(program: &Path) -> Result<String, Error> {
    let (out, status) = ask(program, &["--version".into()], Stream::Stdout, TIMEOUT)?;
    if !status.success() {
        return Err(Error::Version(format!(
            "{} --version exited with {status}",
            program.display()
        )));
    }
    Ok(out)
}

/// What `btm --config-schema` prints. Blocks up to 10 s.
pub fn btm_config_schema(btm: &Path) -> Result<String, Error> {
    let (out, status) = ask(btm, &["--config-schema".into()], Stream::Stdout, TIMEOUT)?;
    if !status.success() {
        return Err(Error::Version(format!(
            "{} has no --config-schema",
            btm.display()
        )));
    }
    Ok(out)
}

/// What `btm --mod-interfaces` prints, `None` when btm is built without mods (docs/DESIGN.md 3.6).
/// Blocks up to 20 s.
pub fn btm_mods(btm: &Path) -> Result<Option<String>, Error> {
    let (out, status) = ask(btm, &["--mod-interfaces".into()], Stream::Stdout, TIMEOUT)?;
    if status.success() {
        return Ok(Some(out));
    }
    // a btm with mods may fail too, for example when it is killed
    let (err, _) = ask(btm, &["--mod-interfaces".into()], Stream::Stderr, TIMEOUT)?;
    if err.contains("unknown argument --mod-interfaces") {
        return Ok(None);
    }
    Err(Error::Version(format!(
        "{} --mod-interfaces exited with {status}",
        btm.display()
    )))
}

/// Whether btm knows `--player-colors` (docs/DESIGN.md 3.1). Blocks up to 10 s.
pub fn btm_takes_own_colors(btm: &Path) -> Result<bool, Error> {
    // Without --host every btm refuses the flag before it starts anything, and says which way.
    let args = ["--player-colors", "-", "--game", ".", "--headless"].map(OsString::from);
    let (err, _) = ask(btm, &args, Stream::Stderr, TIMEOUT)?;
    Ok(err.contains("--player-colors") && !err.contains("unknown argument"))
}

/// Whether btm knows `--rejoin-secs`, and with it `--rejoin` and reply codes on its stdin
/// (docs/DESIGN.md 3.10). Blocks up to 10 s.
pub fn btm_takes_rejoin(btm: &Path) -> Result<bool, Error> {
    knows_flag(btm, "--rejoin-secs", "0")
}

/// Whether btm knows `--watchers`, and with it `--join --watch` (docs/DESIGN.md 3.11). Blocks up
/// to 10 s.
pub fn btm_takes_watch(btm: &Path) -> Result<bool, Error> {
    knows_flag(btm, "--watchers", "0")
}

/// Whether btm knows `--mapping`, and with it the other flags of [`MatchOptions`](crate::MatchOptions).
/// Blocks up to 10 s.
pub fn btm_takes_match_options(btm: &Path) -> Result<bool, Error> {
    knows_flag(btm, "--mapping", "mapped")
}

/// Whether btm knows a host's flag: without `--host` none is started, and one that doesn't know
/// it says `unknown argument`.
fn knows_flag(btm: &Path, flag: &str, value: &str) -> Result<bool, Error> {
    let args = [flag, value, "--game", ".", "--headless"].map(OsString::from);
    let (err, _) = ask(btm, &args, Stream::Stderr, TIMEOUT)?;
    Ok(!err.is_empty() && !err.contains("unknown argument"))
}

/// Has btm resolve and load these mods as for a match, and returns the JSON it answers with.
/// Blocks up to 60 s, or until `cancel` is set.
pub fn btm_check_mods(btm: &Path, mods: &ModSet, cancel: &AtomicBool) -> Result<String, Error> {
    let mut args: Vec<OsString> = vec!["--check-mods".into()];
    args.extend(mods.args()?);
    args.push("--json".into());
    let (out, status) = ask_until(btm, &args, Stream::Stdout, CHECK_TIMEOUT, cancel)?;
    if out.is_empty() {
        return Err(Error::Version(format!(
            "{} --check-mods exited with {status} and no answer",
            btm.display()
        )));
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    Stdout,
    Stderr,
}

fn ask(
    btm: &Path,
    args: &[OsString],
    from: Stream,
    timeout: Duration,
) -> Result<(String, ExitStatus), Error> {
    ask_until(btm, args, from, timeout, &AtomicBool::new(false))
}

/// btm, to be started without a console window: Windows opens one for a console program that a
/// program without a console starts.
pub(crate) fn btm_command(btm: &Path) -> Command {
    #[cfg_attr(not(windows), expect(unused_mut))]
    let mut command = Command::new(btm);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Runs btm and reads one of its streams; the other goes nowhere. Kills it once `cancel` is set.
fn ask_until(
    btm: &Path,
    args: &[OsString],
    from: Stream,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<(String, ExitStatus), Error> {
    let pipe = |s| {
        if s == from {
            Stdio::piped()
        } else {
            Stdio::null()
        }
    };
    let mut command = btm_command(btm);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(pipe(Stream::Stdout))
        .stderr(pipe(Stream::Stderr));
    let mut tries = 0;
    let mut child = loop {
        match command.spawn() {
            // a program just written stays busy while a child another thread forked has yet to exec
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            r => break r.map_err(|e| io(format_args!("cannot start {}", btm.display()), e))?,
        }
    };
    let mut text = Vec::new();
    // read while it runs: a full pipe would keep btm from ending
    let (tx, rx) = std::sync::mpsc::channel();
    let mut pipe: Box<dyn Read + Send> = match (child.stderr.take(), child.stdout.take()) {
        (Some(e), _) => Box::new(e),
        (None, Some(o)) => Box::new(o),
        (None, None) => Box::new(std::io::empty()),
    };
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = pipe.by_ref().take(OUTPUT_MAX).read_to_end(&mut buf);
        let _ = tx.send(r.map(|_| buf));
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(s) = child
            .try_wait()
            .map_err(|e| io("cannot ask whether btm ended", e))?
        {
            break s;
        }
        let cancelled = cancel.load(Ordering::Relaxed);
        if cancelled || Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            if cancelled {
                return Err(Error::Version("cancelled".into()));
            }
            return Err(Error::Version(format!(
                "{} {} did not exit within {} s",
                btm.display(),
                args.first()
                    .map(|a| a.to_string_lossy())
                    .unwrap_or_default(),
                timeout.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if let Ok(read) = rx.recv_timeout(TIMEOUT) {
        text = read.map_err(|e| io("cannot read what btm printed", e))?;
    }
    if text.len() as u64 == OUTPUT_MAX {
        return Err(Error::Version(format!(
            "{} printed more than the lobby reads",
            btm.display()
        )));
    }
    Ok((String::from_utf8_lossy(&text).into_owned(), status))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(version: &str, commit: &str, dirty: bool) -> BtmVersion {
        BtmVersion {
            version: version.into(),
            commit: commit.into(),
            dirty,
        }
    }

    #[test]
    fn a_clean_build_is_read() {
        let got = BtmVersion::parse("btm-playtest 0.1.3 (a7e3c43)\n").unwrap();
        assert_eq!(got, v("0.1.3", "a7e3c43", false));
        assert_eq!(got.label(), "0.1.3 (a7e3c43)");
        assert_eq!(
            BtmVersion::parse("btm-playtest 0.1.3 (a7e3c43)").unwrap(),
            got
        );
        assert_eq!(
            BtmVersion::parse("btm-playtest 0.1.3 (a7e3c43)\r\n").unwrap(),
            got
        );
        assert_eq!(
            BtmVersion::parse("btm-playtest 0.1.3 (a7e3c43)\r").unwrap(),
            got
        );
    }

    #[test]
    fn a_dirty_build_is_read() {
        let got = BtmVersion::parse("btm-playtest 0.2.0-dev (0123abc+dirty)\n").unwrap();
        assert_eq!(got, v("0.2.0-dev", "0123abc", true));
        assert_eq!(got.label(), "0.2.0-dev (0123abc+dirty)");
    }

    #[test]
    fn an_unknown_commit_is_read() {
        let got = BtmVersion::parse("btm-playtest 0.1.3-dev (unknown)\n").unwrap();
        assert_eq!(got, v("0.1.3-dev", "unknown", false));
        assert_eq!(got.label(), "0.1.3-dev (unknown)");
    }

    #[test]
    fn anything_else_is_refused() {
        let ok = "btm-playtest 0.1.3 (a7e3c43)";
        let long = format!("btm-playtest {} (a7e3c43)", "1".repeat(LABEL_MAX));
        let bad = [
            String::new(),
            "\n".into(),
            format!("{ok}\n\n"),
            format!("{ok}\njoin 3\n"),
            format!("\n{ok}"),
            format!(" {ok}"),
            format!("{ok} "),
            "btm-playtest 0.1.3\ncommit a7e3c43\nbuild 00\njoin 3\n".into(),
            ok.replace("btm-playtest ", "btm "),
            ok.replace("0.1.3 ", ""),
            ok.replace("0.1.3", ""),
            ok.replace("0.1.3", "0.1 3"),
            ok.replace("0.1.3", "0.(1)"),
            ok.replace("0.1.3", "0.1.3\t"),
            ok.replace('(', ""),
            ok.replace(')', ""),
            ok.replace("a7e3c43", "a7e3c4"),
            ok.replace("a7e3c43", "a7e3c43a"),
            ok.replace("a7e3c43", "A7E3C43"),
            ok.replace("a7e3c43", "a7e3c4g"),
            ok.replace("a7e3c43", "+dirty"),
            ok.replace("a7e3c43", "a7e3c43-dirty"),
            ok.replace("a7e3c43", "a7e3c43+dirty+dirty"),
            ok.replace("a7e3c43", "unknown+dirty"),
            ok.replace("(a7e3c43)", "(a7e3c43) (a7e3c43)"),
            long,
        ];
        for b in bad {
            assert!(
                matches!(BtmVersion::parse(&b), Err(Error::Version(_))),
                "{b:?}"
            );
        }
    }
}
