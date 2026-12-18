use crate::error::{Error, io};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

/// What `btm-playtest --version` prints (docs/DESIGN.md 3.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BtmVersion {
    /// The crate version.
    pub version: String,
    /// The short commit hash, without `+dirty`.
    pub commit: String,
    pub dirty: bool,
    /// The build digest, 64 lowercase hex digits: compared between host and guests.
    pub build: String,
    /// The join protocol number.
    pub join: u32,
}

impl BtmVersion {
    /// Reads the four lines (a CR before each newline and blank lines at the end are allowed).
    pub fn parse(text: &str) -> Result<BtmVersion, Error> {
        let bad = |why: &str| Error::Version(format!("{why} in {text:?}"));
        let lines: Vec<&str> = text.trim_end().lines().collect();
        let [l0, l1, l2, l3] = lines[..] else {
            return Err(bad("not four lines"));
        };
        let word = |l: &str, key: &str| {
            l.strip_prefix(key)
                .and_then(|v| v.strip_prefix(' '))
                .filter(|v| !v.is_empty() && !v.contains(char::is_whitespace))
                .map(str::to_string)
        };
        let version =
            word(l0, "btm-playtest").ok_or_else(|| bad("no \"btm-playtest <version>\" line"))?;
        let commit = word(l1, "commit").ok_or_else(|| bad("no \"commit <hash>\" line"))?;
        let (commit, dirty) = match commit.strip_suffix("+dirty") {
            Some(c) => (c.to_string(), true),
            None => (commit, false),
        };
        if commit.is_empty() {
            return Err(bad("an empty commit"));
        }
        let build = word(l2, "build")
            .filter(|b| b.len() == 64 && b.chars().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(|| bad("no \"build <64 hex>\" line"))?;
        let join = word(l3, "join")
            .and_then(|j| j.parse().ok())
            .ok_or_else(|| bad("no \"join <number>\" line"))?;
        Ok(BtmVersion {
            version,
            commit,
            dirty,
            build: build.to_ascii_lowercase(),
            join,
        })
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

    fn digest() -> String {
        "0123456789abcdef".repeat(4)
    }

    #[test]
    fn the_four_lines_are_read() {
        let v = BtmVersion::parse(&format!(
            "btm-playtest 0.1.0\ncommit 39c157258569\nbuild {}\njoin 3\n",
            digest()
        ))
        .unwrap();
        assert_eq!(
            v,
            BtmVersion {
                version: "0.1.0".into(),
                commit: "39c157258569".into(),
                dirty: false,
                build: digest(),
                join: 3
            }
        );
        let v = BtmVersion::parse(&format!(
            "btm-playtest 0.2.0-dev\r\ncommit abc1234+dirty\r\nbuild {}\r\njoin 12\r\n\n",
            digest().to_uppercase()
        ))
        .unwrap();
        assert_eq!(
            (v.commit.as_str(), v.dirty, v.build, v.join),
            ("abc1234", true, digest(), 12)
        );
    }

    #[test]
    fn anything_else_is_refused() {
        let ok = format!(
            "btm-playtest 0.1.0\ncommit 39c1572\nbuild {}\njoin 3",
            digest()
        );
        assert!(BtmVersion::parse(&ok).is_ok());
        let bad = [
            String::new(),
            ok.replace("\njoin 3", ""),
            format!("{ok}\nextra"),
            ok.replace("btm-playtest ", "btm "),
            ok.replace("btm-playtest 0.1.0", "btm-playtest "),
            ok.replace("btm-playtest 0.1.0", "btm-playtest 0.1 0"),
            ok.replace("commit 39c1572", "commit +dirty"),
            ok.replace("commit ", "commit:"),
            ok.replace(&digest(), &digest()[1..]),
            ok.replace(&digest(), &format!("{}g", &digest()[1..])),
            ok.replace("join 3", "join three"),
            ok.replace("join 3", "join -1"),
            format!("\n{ok}"),
        ];
        for b in bad {
            assert!(
                matches!(BtmVersion::parse(&b), Err(Error::Version(_))),
                "{b:?}"
            );
        }
    }
}
