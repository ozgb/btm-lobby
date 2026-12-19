use crate::error::{Error, io};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);
/// The longest label; matches the cap on the listing's `btm` field (docs/DESIGN.md 2.1).
const LABEL_MAX: usize = 64;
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
    let mut child = Command::new(btm)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| io(format_args!("cannot start {}", btm.display()), e))?;
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(s) = child
            .try_wait()
            .map_err(|e| io("cannot ask whether btm ended", e))?
        {
            break s;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Version(format!(
                "{} --version did not exit within {} s",
                btm.display(),
                TIMEOUT.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut out = String::new();
    if let Some(s) = child.stdout.take() {
        s.take(4096)
            .read_to_string(&mut out)
            .map_err(|e| io("cannot read btm's version", e))?;
    }
    if !status.success() {
        return Err(Error::Version(format!(
            "{} --version exited with {status}",
            btm.display()
        )));
    }
    BtmVersion::parse(&out)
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
