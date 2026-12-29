use crate::btm_log::{BtmLog, Recorder};
use crate::error::{Error, io};
use crate::invite::{Secret, invite_secret};
use crate::version::btm_command;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::SyncSender;

/// The file in the `--net-out` directory that says why btm ended (shown as it is, not parsed).
pub const LOCKSTEP_FILE: &str = "lockstep.txt";
/// The file in a guest's `--net-out` directory that says it may come back into the match. Its
/// last line is the ticket, which the lobby never reads.
pub const REJOIN_FILE: &str = "rejoin.txt";
/// The longest time a seat is kept, as `--rejoin-secs` allows.
pub const REJOIN_SECS_MAX: u32 = 3600;
/// The most `--watchers` allows.
pub const WATCHERS_MAX: u32 = 8;
/// The longest `--watch-delay`, in seconds.
pub const WATCH_DELAY_MAX: u32 = 600;
/// Lines written to btm's stdin that wait for it to read them; more are dropped.
const STDIN_QUEUE: usize = 32;
/// Development knob, not part of the contract: whitespace-separated arguments appended to btm's command line.
pub const EXTRA_ARGS_ENV: &str = "BTM_LOBBY_EXTRA_ARGS";

fn extra_args(v: Option<&str>) -> Vec<OsString> {
    v.map(|s| s.split_whitespace().map(OsString::from).collect())
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Arm,
    Core,
}

impl Side {
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Arm => "ARM",
            Side::Core => "CORE",
        }
    }
}

/// An AI that one of the match's mods offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Computer {
    /// The digest of the mod, as in its [`ModArg`].
    pub digest: String,
    /// 1 to 32 of `a-z 0-9 _ -`.
    pub name: String,
}

/// One slot of the match. Slot 0 is the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    pub side: Side,
    /// 0 is no team, 1 to 4 a team.
    pub team: u8,
    /// 0 to 9, different for every seat.
    pub color: u8,
    /// The red, green and blue every player sees it in, in place of `color`; only for a btm that
    /// [`btm_takes_own_colors`](crate::btm_takes_own_colors).
    pub rgb: Option<[u8; 3]>,
    /// A computer player.
    pub ai: bool,
    /// The AI that plays it, when that isn't btm's own; only for a btm that plays mods with
    /// `computers`.
    pub computer: Option<Computer>,
}

/// The mods of a match (docs/DESIGN.md 7.8); with none, btm gets no mod flags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModSet {
    pub store: PathBuf,
    /// In load order.
    pub mods: Vec<ModArg>,
}

/// One mod of a [`ModSet`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModArg {
    /// The manifest's digest, 64 hex digits.
    pub digest: String,
    /// Names and values, the values as text.
    pub settings: Vec<(String, String)>,
    /// This player's values of the settings each player picks for itself, likewise.
    pub client_settings: Vec<(String, String)>,
}

impl ModSet {
    pub(crate) fn args(&self) -> Result<Vec<OsString>, Error> {
        if self.mods.is_empty() {
            return Ok(Vec::new());
        }
        if self.mods.len() > 64 {
            return Err(bad("a match has at most 64 mods"));
        }
        let mut digests = Vec::new();
        let mut settings: Vec<OsString> = Vec::new();
        for (i, m) in self.mods.iter().enumerate() {
            if m.digest.len() != 64 || !m.digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(bad(format!("mod {}: not a digest", i + 1)));
            }
            digests.push(m.digest.as_str());
            for (name, value) in &m.settings {
                check_line("mod setting's name", name)?;
                check_line("mod setting's value", value)?;
                settings.push("--mod-setting".into());
                settings.push(format!("{}:{name}={value}", i + 1).into());
            }
            for (name, value) in &m.client_settings {
                check_line("mod setting's name", name)?;
                check_line("mod setting's value", value)?;
                settings.push("--client-setting".into());
                settings.push(format!("{}:{name}={value}", m.digest).into());
            }
        }
        let mut a: Vec<OsString> = vec!["--mod-set".into(), digests.join(",").into()];
        a.extend(settings);
        a.extend(["--mod-store".into(), self.store.clone().into()]);
        Ok(a)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sight {
    True,
    Circular,
    Permanent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difficulty {
    Easy,
    Medium,
    Hard,
}

/// The game's own match options, beside the commander's death.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchOptions {
    pub random_starts: bool,
    pub mapped: bool,
    pub sight: Sight,
    pub difficulty: Difficulty,
    /// What every player starts with, 200 to 10000 of each.
    pub metal: u32,
    pub energy: u32,
}

impl MatchOptions {
    fn args(&self) -> Result<Vec<OsString>, Error> {
        if [self.metal, self.energy]
            .iter()
            .any(|n| !(200..=10_000).contains(n))
        {
            return Err(bad("players start with 200 to 10000 metal and energy"));
        }
        let starts = if self.random_starts {
            "random"
        } else {
            "fixed"
        };
        let mapping = if self.mapped { "mapped" } else { "unmapped" };
        let sight = match self.sight {
            Sight::True => "true",
            Sight::Circular => "circular",
            Sight::Permanent => "permanent",
        };
        let difficulty = match self.difficulty {
            Difficulty::Easy => "easy",
            Difficulty::Medium => "medium",
            Difficulty::Hard => "hard",
        };
        Ok(vec![
            "--start-positions".into(),
            starts.into(),
            "--mapping".into(),
            mapping.into(),
            "--line-of-sight".into(),
            sight.into(),
            "--difficulty".into(),
            difficulty.into(),
            "--start-metal".into(),
            self.metal.to_string().into(),
            "--start-energy".into(),
            self.energy.to_string().into(),
        ])
    }
}

/// A host's btm (docs/DESIGN.md 3.1). The secret goes to btm's stdin, which stays open while btm runs.
#[derive(Clone, Debug)]
pub struct HostLaunch {
    /// `btm-playtest`.
    pub btm: PathBuf,
    pub game_dir: PathBuf,
    pub port: u16,
    /// The IP of the invite code.
    pub advertise: Ipv4Addr,
    pub secret: Secret,
    pub map: String,
    /// Every slot, people and computers, in slot order: 2 to 10.
    pub seats: Vec<Seat>,
    pub commander_death: bool,
    /// `None` for a btm that doesn't know the flags.
    pub options: Option<MatchOptions>,
    pub mods: ModSet,
    pub name: String,
    pub net_out: PathBuf,
    /// `--rejoin-secs`, how long a dropped player's seat is kept, 0 for not at all; `None` for a
    /// btm that doesn't know the flag.
    pub rejoin_secs: Option<u32>,
    /// `--watchers` and `--watch-delay`, when people may watch the match.
    pub watch: Option<Watchers>,
}

/// How many may watch a host's match, and how far behind the players.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watchers {
    pub max: u32,
    /// Seconds.
    pub delay: u32,
}

/// A guest's btm (docs/DESIGN.md 3.2). The invite code goes to btm's stdin, which is closed after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestLaunch {
    /// `btm-playtest`.
    pub btm: PathBuf,
    pub game_dir: PathBuf,
    pub port: u16,
    pub slot: u8,
    pub mods: ModSet,
    pub name: String,
    pub net_out: PathBuf,
    pub invite: String,
    /// `--rejoin`: back into the match that `net_out` has the ticket of.
    pub rejoin: bool,
    /// `--watch`: watches the match, with no seat, so `slot` isn't passed.
    pub watch: bool,
}

/// A btm that opens its own menus, for playing alone (docs/DESIGN.md 3.9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SingleLaunch {
    /// `btm-playtest`.
    pub btm: PathBuf,
    pub game_dir: PathBuf,
    pub mods: ModSet,
    /// Where a match started from btm's multiplayer menu leaves its record.
    pub net_out: PathBuf,
}

fn bad(why: impl Into<String>) -> Error {
    Error::Launch(why.into())
}

fn check_line(what: &str, v: &str) -> Result<(), Error> {
    if v.is_empty() || v.chars().any(char::is_control) {
        return Err(bad(format!(
            "the {what} is empty or has a control character"
        )));
    }
    Ok(())
}

fn check_seats(seats: &[Seat]) -> Result<(), Error> {
    if !(2..=10).contains(&seats.len()) {
        return Err(bad(format!(
            "a match has 2 to 10 seats, not {}",
            seats.len()
        )));
    }
    if seats[0].ai {
        return Err(bad("slot 0 is the host, not a computer player"));
    }
    for (i, s) in seats.iter().enumerate() {
        if s.team > 4 {
            return Err(bad(format!("slot {i}: team {} is not 0 to 4", s.team)));
        }
        if s.color > 9 {
            return Err(bad(format!("slot {i}: colour {} is not 0 to 9", s.color)));
        }
        if seats[..i].iter().any(|o| o.color == s.color) {
            return Err(bad(format!("slot {i}: colour {} is taken", s.color)));
        }
    }
    Ok(())
}

/// `M:NAME` for `--computers`: the place of the AI's mod in `--mod-set`, from 1, and its name.
fn computer_arg(slot: usize, seat: &Seat, mods: &ModSet) -> Result<String, Error> {
    let Some(c) = &seat.computer else {
        return Ok("-".into());
    };
    if !seat.ai {
        return Err(bad(format!("slot {slot}: an AI for a person's seat")));
    }
    let is_name = (1..=32).contains(&c.name.len())
        && c.name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'));
    if !is_name {
        return Err(bad(format!("slot {slot}: not the name of an AI")));
    }
    let at = mods.mods.iter().position(|m| m.digest == c.digest);
    let at = at.ok_or_else(|| bad(format!("slot {slot}: the match lacks the AI's mod")))?;
    Ok(format!("{}:{}", at + 1, c.name))
}

fn list(seats: &[Seat], f: impl Fn(&Seat) -> String) -> OsString {
    seats.iter().map(f).collect::<Vec<_>>().join(",").into()
}

impl HostLaunch {
    /// btm's arguments, after the program name.
    pub fn args(&self) -> Result<Vec<OsString>, Error> {
        check_seats(&self.seats)?;
        check_line("map", &self.map)?;
        check_line("name", &self.name)?;
        let mut a: Vec<OsString> = vec![
            "--game".into(),
            self.game_dir.clone().into(),
            "--host".into(),
            "--port".into(),
            self.port.to_string().into(),
            "--advertise".into(),
            self.advertise.to_string().into(),
            "--no-stun".into(),
            "--secret".into(),
            "-".into(),
            "--map".into(),
            self.map.clone().into(),
            "--players".into(),
            self.seats.len().to_string().into(),
            "--sides".into(),
            list(&self.seats, |s| s.side.as_str().to_string()),
            "--teams".into(),
            list(&self.seats, |s| s.team.to_string()),
            "--colors".into(),
            list(&self.seats, |s| s.color.to_string()),
        ];
        // a btm from before the flag refuses it
        if self.seats.iter().any(|s| s.rgb.is_some()) {
            a.push("--player-colors".into());
            a.push(list(&self.seats, |s| match s.rgb {
                Some([r, g, b]) => format!("{r:02X}{g:02X}{b:02X}"),
                None => "-".into(),
            }));
        }
        let ai: Vec<String> = self
            .seats
            .iter()
            .enumerate()
            .filter(|(_, s)| s.ai)
            .map(|(i, _)| i.to_string())
            .collect();
        if !ai.is_empty() {
            a.push("--ai".into());
            a.push(ai.join(",").into());
        }
        // a btm from before the flag refuses it
        if self.seats.iter().any(|s| s.computer.is_some()) {
            let seats = self.seats.iter().enumerate();
            let list: Result<Vec<String>, Error> =
                seats.map(|(i, s)| computer_arg(i, s, &self.mods)).collect();
            a.push("--computers".into());
            a.push(list?.join(",").into());
        }
        a.extend([
            "--commander-death".into(),
            if self.commander_death { "1" } else { "0" }.into(),
            "--auto-start".into(),
            "--name".into(),
            self.name.clone().into(),
            "--net-out".into(),
            self.net_out.clone().into(),
        ]);
        if let Some(o) = &self.options {
            a.extend(o.args()?);
        }
        if let Some(secs) = self.rejoin_secs {
            if secs > REJOIN_SECS_MAX {
                return Err(bad(format!("a seat is kept at most {REJOIN_SECS_MAX} s")));
            }
            a.extend(["--rejoin-secs".into(), secs.to_string().into()]);
        }
        if let Some(w) = self.watch {
            if w.max > WATCHERS_MAX || w.delay > WATCH_DELAY_MAX {
                return Err(bad(format!(
                    "at most {WATCHERS_MAX} watch, at most {WATCH_DELAY_MAX} s behind"
                )));
            }
            a.extend(["--watchers".into(), w.max.to_string().into()]);
            a.extend(["--watch-delay".into(), w.delay.to_string().into()]);
        }
        a.extend(self.mods.args()?);
        Ok(a)
    }

    /// Starts btm, with its log in `logs`. Returns once it is started and has the secret.
    pub fn spawn(&self, logs: &Path) -> Result<Running, Error> {
        start(
            &self.btm,
            self.args()?,
            &self.net_out,
            logs,
            vec![self.secret.hex()],
            Some(&self.secret.hex()),
            Start {
                keep_stdin: true,
                keep_rejoin: true,
            },
        )
    }
}

impl GuestLaunch {
    /// btm's arguments, after the program name.
    pub fn args(&self) -> Result<Vec<OsString>, Error> {
        check_line("name", &self.name)?;
        if self.slot > 9 {
            return Err(bad(format!("slot {} is not 0 to 9", self.slot)));
        }
        let mut a: Vec<OsString> = vec![
            "--game".into(),
            self.game_dir.clone().into(),
            "--join".into(),
        ];
        if self.watch {
            a.push("--watch".into());
        }
        a.extend([
            "--port".into(),
            self.port.to_string().into(),
            "--no-stun".into(),
        ]);
        if !self.watch {
            a.extend(["--slot".into(), self.slot.to_string().into()]);
        }
        a.extend([
            "--name".into(),
            self.name.clone().into(),
            "--net-out".into(),
            self.net_out.clone().into(),
        ]);
        a.extend(self.mods.args()?);
        if self.rejoin {
            a.push("--rejoin".into());
        }
        Ok(a)
    }

    /// Starts btm, with its log in `logs`. Returns once it is started and has the invite code.
    pub fn spawn(&self, logs: &Path) -> Result<Running, Error> {
        check_line("invite code", self.invite.trim())?;
        let secrets = std::iter::once(self.invite.trim().to_string())
            .chain(invite_secret(&self.invite).map(|s| s.hex()))
            .collect();
        start(
            &self.btm,
            self.args()?,
            &self.net_out,
            logs,
            secrets,
            Some(self.invite.trim()),
            Start {
                keep_stdin: false,
                keep_rejoin: self.rejoin,
            },
        )
    }
}

impl SingleLaunch {
    /// btm's arguments, after the program name.
    pub fn args(&self) -> Result<Vec<OsString>, Error> {
        let mut a: Vec<OsString> = vec![
            "--game".into(),
            self.game_dir.clone().into(),
            "--net-out".into(),
            self.net_out.clone().into(),
        ];
        a.extend(self.mods.args()?);
        Ok(a)
    }

    /// Starts btm, with its log in `logs`. Returns once it is started.
    pub fn spawn(&self, logs: &Path) -> Result<Running, Error> {
        let secrets = Vec::new();
        start(
            &self.btm,
            self.args()?,
            &self.net_out,
            logs,
            secrets,
            None,
            Start {
                keep_stdin: false,
                keep_rejoin: false,
            },
        )
    }
}

/// What `start` keeps.
struct Start {
    /// btm's stdin stays open while it runs, to take more lines.
    keep_stdin: bool,
    /// The `rejoin.txt` of an earlier run is this one's too.
    keep_rejoin: bool,
}

/// How long a guest's seat is kept, by the `rejoin.txt` in `net_out`: `None` when there is none,
/// or it isn't one this lobby knows. Only the first three lines are read, never the ticket.
pub fn rejoin_secs(net_out: &Path) -> Option<u32> {
    // the three lines are a few dozen bytes: more than this is not the file btm writes
    let file = std::fs::File::open(net_out.join(REJOIN_FILE)).ok()?;
    let mut lines = BufReader::new(file.take(128)).lines();
    if lines.next()?.ok()? != "btm-rejoin 1" {
        return None;
    }
    let number = |line: String, key: &str| line.strip_prefix(key)?.trim().parse::<u32>().ok();
    number(lines.next()?.ok()?, "slot ")?;
    let secs = number(lines.next()?.ok()?, "secs ")?;
    (secs > 0).then(|| secs.min(REJOIN_SECS_MAX))
}

/// Writes the lines it is sent to btm's stdin, so that a btm that reads none holds up nobody.
fn feed(mut stdin: ChildStdin) -> SyncSender<String> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(STDIN_QUEUE);
    std::thread::spawn(move || {
        for line in rx {
            if let Err(e) = stdin
                .write_all(format!("{line}\n").as_bytes())
                .and_then(|_| stdin.flush())
            {
                log::warn!("cannot write btm's stdin: {e}");
                break;
            }
        }
    });
    tx
}

fn start(
    btm: &Path,
    args: Vec<OsString>,
    net_out: &Path,
    logs: &Path,
    secrets: Vec<String>,
    first_line: Option<&str>,
    how: Start,
) -> Result<Running, Error> {
    std::fs::create_dir_all(net_out)
        .map_err(|e| io(format_args!("cannot make {}", net_out.display()), e))?;
    // a file left by an earlier run would be shown as this one's
    match std::fs::remove_file(net_out.join(LOCKSTEP_FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(io(
                format_args!("cannot remove {}", net_out.join(LOCKSTEP_FILE).display()),
                e,
            ));
        }
        _ => {}
    }
    if !how.keep_rejoin {
        let _ = std::fs::remove_file(net_out.join(REJOIN_FILE));
    }
    let mut command = btm_command(btm);
    command
        .args(&args)
        .args(extra_args(std::env::var(EXTRA_ARGS_ENV).ok().as_deref()))
        .stdin(if first_line.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let recorder = match Recorder::new(logs, secrets) {
        Ok((recorder, stdout, stderr)) => {
            command.stdout(stdout).stderr(stderr);
            Some(recorder)
        }
        // a match is worth more than its log
        Err(e) => {
            log::warn!("cannot keep btm's log in {}: {e}", logs.display());
            None
        }
    };
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            if let Some(r) = recorder {
                r.discard();
            }
            return Err(io(format_args!("cannot start {}", btm.display()), e));
        }
    };
    let mut stdin = child.stdin.take();
    if let (Some(s), Some(first_line)) = (stdin.as_mut(), first_line) {
        // a btm that already exited shows why through its exit code
        if let Err(e) = s
            .write_all(format!("{first_line}\n").as_bytes())
            .and_then(|_| s.flush())
        {
            log::warn!("cannot write btm's stdin: {e}");
        }
    }
    Ok(Running {
        child,
        stdin: stdin.filter(|_| how.keep_stdin).map(feed),
        net_out: net_out.to_path_buf(),
        recorder,
        killed: false,
        ended: None,
    })
}

/// How btm ended (docs/DESIGN.md 3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// 0: the match ended normally (decided, or a player or the host left).
    Finished,
    /// 1: an error before or outside a match.
    Error,
    /// 2: the match never started.
    NeverStarted,
    /// 3: the connection was lost during the match.
    ConnectionLost,
    /// 4: desync.
    Desync,
    /// Another exit code (a crash, a panic).
    Other(i32),
    /// No exit code (ended by a signal), or stopped by `Running::kill`.
    Stopped,
}

impl Outcome {
    pub fn from_code(code: Option<i32>) -> Outcome {
        match code {
            Some(0) => Outcome::Finished,
            Some(1) => Outcome::Error,
            Some(2) => Outcome::NeverStarted,
            Some(3) => Outcome::ConnectionLost,
            Some(4) => Outcome::Desync,
            Some(c) => Outcome::Other(c),
            None => Outcome::Stopped,
        }
    }

    /// A sentence for the player.
    pub fn text(self) -> String {
        match self {
            Outcome::Finished => "The match ended.".to_string(),
            Outcome::Error => "btm failed before the match started (its arguments or the game directory).".to_string(),
            Outcome::NeverStarted => "The match never started: the join was refused or got no answer, or not every player arrived.".to_string(),
            Outcome::ConnectionLost => "The connection was lost during the match.".to_string(),
            Outcome::Desync => "The match went out of sync.".to_string(),
            Outcome::Other(c) => format!("btm ended unexpectedly (exit code {c})."),
            Outcome::Stopped => "btm was stopped.".to_string(),
        }
    }
}

/// How btm ended, with its `lockstep.txt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub outcome: Outcome,
    pub code: Option<i32>,
    /// The text of `<net-out>/lockstep.txt`, to show as it is; None when btm wrote none.
    pub lockstep: Option<String>,
    /// None when it could not be saved.
    pub log: Option<BtmLog>,
    /// From `<net-out>/rejoin.txt`: how long this player's seat is kept, when it may come back.
    pub rejoin: Option<u32>,
}

/// A running btm. Dropping it leaves btm running.
#[derive(Debug)]
pub struct Running {
    child: Child,
    stdin: Option<SyncSender<String>>,
    net_out: PathBuf,
    recorder: Option<Recorder>,
    killed: bool,
    ended: Option<Ended>,
}

impl Running {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn net_out(&self) -> &Path {
        &self.net_out
    }

    /// Writes a line to the stdin of a btm that keeps it open. A line it has no room for, or no
    /// longer reads, is lost.
    pub fn tell(&self, line: &str) {
        if line.chars().any(char::is_control) {
            return;
        }
        if let Some(tx) = &self.stdin
            && tx.try_send(line.to_string()).is_err()
        {
            log::warn!("btm doesn't read what the lobby writes to it");
        }
    }

    /// How btm ended, or None while it runs. Does not block. Brings btm's log up to date.
    pub fn try_wait(&mut self) -> Result<Option<Ended>, Error> {
        if let Some(e) = &self.ended {
            return Ok(Some(e.clone()));
        }
        match self
            .child
            .try_wait()
            .map_err(|e| io("cannot ask whether btm ended", e))?
        {
            Some(status) => Ok(Some(self.finish(status))),
            None => {
                if let Some(r) = &mut self.recorder
                    && let Err(e) = r.step()
                {
                    log::warn!("cannot go on with btm's log: {e}");
                    self.recorder = None;
                }
                Ok(None)
            }
        }
    }

    /// Waits for btm to end. Blocks.
    pub fn wait(&mut self) -> Result<Ended, Error> {
        if let Some(e) = &self.ended {
            return Ok(e.clone());
        }
        let status = self
            .child
            .wait()
            .map_err(|e| io("cannot wait for btm", e))?;
        Ok(self.finish(status))
    }

    /// Stops btm and waits for it. A btm that had already ended keeps its outcome.
    pub fn kill(&mut self) -> Result<Ended, Error> {
        if let Some(e) = self.try_wait()? {
            return Ok(e);
        }
        self.killed = true;
        self.child.kill().map_err(|e| io("cannot stop btm", e))?;
        self.wait()
    }

    fn finish(&mut self, status: ExitStatus) -> Ended {
        self.stdin = None;
        let code = status.code();
        let outcome = if self.killed {
            Outcome::Stopped
        } else {
            Outcome::from_code(code)
        };
        let lockstep = std::fs::read_to_string(self.net_out.join(LOCKSTEP_FILE)).ok();
        let log = self.recorder.take().and_then(|r| {
            r.finish()
                .inspect_err(|e| log::warn!("cannot finish btm's log: {e}"))
                .ok()
        });
        let e = Ended {
            outcome,
            code,
            lockstep,
            log,
            rejoin: rejoin_secs(&self.net_out),
        };
        self.ended = Some(e.clone());
        e
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(side: Side, team: u8, color: u8, ai: bool) -> Seat {
        Seat {
            side,
            team,
            color,
            rgb: None,
            ai,
            computer: None,
        }
    }

    fn host() -> HostLaunch {
        HostLaunch {
            btm: "btm-playtest".into(),
            game_dir: "/games/ta".into(),
            port: 40000,
            advertise: Ipv4Addr::new(203, 0, 113, 5),
            secret: Secret::from_bytes([1, 2, 3, 4, 5]),
            map: "Lava Run".into(),
            seats: vec![
                seat(Side::Arm, 1, 0, false),
                seat(Side::Core, 2, 3, false),
                seat(Side::Core, 2, 1, true),
                seat(Side::Arm, 0, 9, true),
            ],
            commander_death: true,
            options: None,
            mods: ModSet::default(),
            name: "oscar".into(),
            net_out: "/runs/abc".into(),
            rejoin_secs: None,
            watch: None,
        }
    }

    fn strs(v: Vec<OsString>) -> Vec<String> {
        v.into_iter().map(|a| a.into_string().unwrap()).collect()
    }

    #[test]
    fn the_host_arguments_are_the_contract() {
        let want = [
            "--game",
            "/games/ta",
            "--host",
            "--port",
            "40000",
            "--advertise",
            "203.0.113.5",
            "--no-stun",
            "--secret",
            "-",
            "--map",
            "Lava Run",
            "--players",
            "4",
            "--sides",
            "ARM,CORE,CORE,ARM",
            "--teams",
            "1,2,2,0",
            "--colors",
            "0,3,1,9",
            "--ai",
            "2,3",
            "--commander-death",
            "1",
            "--auto-start",
            "--name",
            "oscar",
            "--net-out",
            "/runs/abc",
        ];
        assert_eq!(strs(host().args().unwrap()), want);
        // no computer players: no --ai
        let mut h = host();
        h.seats.truncate(2);
        h.commander_death = false;
        let a = strs(h.args().unwrap());
        assert!(!a.contains(&"--ai".to_string()));
        let at = a.iter().position(|w| w == "--colors").unwrap();
        assert_eq!(
            a[at..at + 6],
            [
                "--colors",
                "0,3",
                "--commander-death",
                "0",
                "--auto-start",
                "--name"
            ]
        );
    }

    #[test]
    fn own_colours_are_given_for_every_seat_once_one_has_one() {
        let mut h = host();
        assert!(!strs(h.args().unwrap()).contains(&"--player-colors".to_string()));
        h.seats[1].rgb = Some([212, 255, 30]);
        h.seats[3].rgb = Some([0, 0, 10]);
        let a = strs(h.args().unwrap());
        let at = a.iter().position(|w| w == "--player-colors").unwrap();
        assert_eq!(
            a[at - 2..at + 2],
            [
                "--colors",
                "0,3,1,9",
                "--player-colors",
                "-,D4FF1E,-,00000A"
            ]
        );
    }

    #[test]
    fn the_ais_of_mods_are_given_for_every_seat_once_one_has_one() {
        let arg = |c: &str| ModArg {
            digest: c.repeat(64),
            settings: Vec::new(),
            client_settings: Vec::new(),
        };
        let of = |c: &str, name: &str| {
            Some(Computer {
                digest: c.repeat(64),
                name: name.into(),
            })
        };
        let mut h = host();
        // the last one stands for a list of banned units
        h.mods = ModSet {
            store: "/s".into(),
            mods: vec![arg("a"), arg("b"), arg("c"), arg("d")],
        };
        let plain = strs(h.args().unwrap());
        assert!(!plain.contains(&"--computers".to_string()));
        h.seats[2].computer = of("c", "hard");
        let all = strs(h.args().unwrap());
        let at = all.iter().position(|w| w == "--computers").unwrap();
        assert_eq!(
            all[at - 2..at + 2],
            ["--ai", "2,3", "--computers", "-,-,3:hard,-"]
        );
        assert_eq!([&all[..at], &all[at + 2..]].concat(), plain);
        h.seats[3].computer = of("a", "a-1_b");
        assert_eq!(strs(h.args().unwrap())[at + 1], "-,-,3:hard,1:a-1_b");
        h.mods.mods.swap(0, 2);
        assert_eq!(strs(h.args().unwrap())[at + 1], "-,-,1:hard,3:a-1_b");

        for bad in [
            of("e", "hard"),
            of("a", ""),
            of("a", "x,1:y"),
            of("a", "Hard"),
            of("a", &"a".repeat(33)),
        ] {
            h.seats[3].computer = bad.clone();
            assert!(h.args().is_err(), "{bad:?}");
        }
        h.seats[3].computer = None;
        h.seats[1].computer = of("a", "hard");
        assert!(h.args().is_err(), "a person's seat");
    }

    #[test]
    fn the_match_options_are_given_to_a_btm_that_knows_them() {
        let mut h = host();
        assert!(!strs(h.args().unwrap()).contains(&"--mapping".to_string()));
        let options = MatchOptions {
            random_starts: true,
            mapped: true,
            sight: Sight::Circular,
            difficulty: Difficulty::Hard,
            metal: 200,
            energy: 10_000,
        };
        h.options = Some(options);
        let a = strs(h.args().unwrap()).join(" ");
        assert!(a.contains(
            " --start-positions random --mapping mapped --line-of-sight circular \
             --difficulty hard --start-metal 200 --start-energy 10000"
        ));
        h.options = Some(MatchOptions {
            metal: 199,
            ..options
        });
        assert!(h.args().is_err());
    }

    #[test]
    fn a_kept_seat_is_given_to_a_btm_that_knows_of_one() {
        let mut h = host();
        for secs in [0, 300] {
            h.rejoin_secs = Some(secs);
            let a = strs(h.args().unwrap());
            let at = a.iter().position(|w| w == "--rejoin-secs").unwrap();
            assert_eq!(a[at + 1], secs.to_string());
        }
        h.rejoin_secs = Some(REJOIN_SECS_MAX + 1);
        assert!(h.args().is_err());
    }

    #[test]
    fn only_the_first_three_lines_of_rejoin_txt_count() {
        let dir = std::env::temp_dir().join(format!("lobby-net-rejoin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let read = |text: &str| {
            std::fs::write(dir.join(REJOIN_FILE), text).unwrap();
            rejoin_secs(&dir)
        };
        let ok = "btm-rejoin 1\nslot 2\nsecs 120\nticket 00ff\n";
        assert_eq!(read(ok), Some(120));
        assert_eq!(read(&ok.replace('\n', "\r\n")), Some(120));
        assert_eq!(read(&ok.replace("120", "99999")), Some(REJOIN_SECS_MAX));
        for bad in [
            "",
            "btm-rejoin 2\nslot 2\nsecs 120\n",
            "btm-rejoin 1\nsecs 120\n",
            "btm-rejoin 1\nslot 2\nsecs 0\n",
            "btm-rejoin 1\nslot 2\nsecs x\n",
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(rejoin_secs(&dir), None);
    }

    #[test]
    fn the_guest_arguments_are_the_contract() {
        let g = GuestLaunch {
            btm: "btm-playtest".into(),
            game_dir: "/games/ta".into(),
            port: 51000,
            slot: 2,
            mods: ModSet::default(),
            name: "guest".into(),
            net_out: "/runs/x".into(),
            invite: "BTM-0000".into(),
            rejoin: false,
            watch: false,
        };
        assert_eq!(strs(g.args().unwrap()), "--game /games/ta --join --port 51000 --no-stun --slot 2 --name guest --net-out /runs/x".split(' ').collect::<Vec<_>>());
        let mut back = g.clone();
        let mut watching = back.clone();
        watching.watch = true;
        let a: Vec<String> = watching
            .args()
            .unwrap()
            .iter()
            .map(|w| w.to_string_lossy().into_owned())
            .collect();
        assert_eq!(a[2..4], ["--join", "--watch"]);
        assert!(!a.contains(&"--slot".to_string()));
        back.rejoin = true;
        let a = strs(back.args().unwrap());
        assert_eq!(a.last().map(String::as_str), Some("--rejoin"));
        assert_eq!(a[..a.len() - 1], strs(g.args().unwrap()));
        let mut g2 = g.clone();
        g2.slot = 10;
        assert!(g2.args().is_err());
        let mut g3 = g;
        g3.name = String::new();
        assert!(g3.args().is_err());
    }

    #[test]
    fn a_single_player_btm_gets_no_match() {
        let mut s = SingleLaunch {
            btm: "btm-playtest".into(),
            game_dir: "/games/t a".into(),
            mods: ModSet::default(),
            net_out: "/runs/x".into(),
        };
        let plain = ["--game", "/games/t a", "--net-out", "/runs/x"];
        assert_eq!(strs(s.args().unwrap()), plain);
        s.mods = ModSet {
            store: "/s".into(),
            mods: vec![ModArg {
                digest: "a".repeat(64),
                settings: vec![("snow".into(), "1".into())],
                client_settings: vec![("tracks".into(), "0".into())],
            }],
        };
        let all = strs(s.args().unwrap());
        assert_eq!(all[..4], plain);
        let digest = "a".repeat(64);
        assert_eq!(
            all[4..],
            [
                "--mod-set",
                &digest,
                "--mod-setting",
                "1:snow=1",
                "--client-setting",
                &format!("{digest}:tracks=0"),
                "--mod-store",
                "/s",
            ]
        );
        s.mods.mods[0].digest = "x".into();
        assert!(s.args().is_err());
    }

    #[test]
    fn mods_come_after_the_other_arguments() {
        let digest = |c: &str| c.repeat(64);
        let arg = |c, settings: &[(&str, &str)]| ModArg {
            digest: digest(c),
            settings: settings
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect(),
            client_settings: Vec::new(),
        };
        let mut h = host();
        let plain = strs(h.args().unwrap());
        h.mods = ModSet {
            store: "/s t".into(),
            mods: vec![arg("a", &[]), arg("b", &[("mode", "a=b c"), ("snow", "0")])],
        };
        let all = strs(h.args().unwrap());
        assert_eq!(all[..plain.len()], plain);
        assert_eq!(
            all[plain.len()..],
            [
                "--mod-set",
                &format!("{},{}", digest("a"), digest("b")),
                "--mod-setting",
                "2:mode=a=b c",
                "--mod-setting",
                "2:snow=0",
                "--mod-store",
                "/s t",
            ]
        );
        h.mods.mods = vec![arg("x", &[])];
        assert!(h.args().is_err());
        h.mods.mods = vec![arg("a", &[("n", "1\n2")])];
        assert!(h.args().is_err());
        h.mods.mods = (0..65).map(|_| arg("a", &[])).collect();
        assert!(h.args().is_err());
    }

    #[test]
    fn seats_outside_the_contract_are_refused() {
        let with = |f: &dyn Fn(&mut HostLaunch)| {
            let mut h = host();
            f(&mut h);
            h.args()
        };
        assert!(with(&|_| {}).is_ok());
        assert!(with(&|h| h.seats.truncate(1)).is_err());
        assert!(
            with(&|h| h.seats = vec![seat(Side::Arm, 0, 0, false); 11]
                .into_iter()
                .enumerate()
                .map(|(i, mut s)| {
                    s.color = i as u8;
                    s
                })
                .collect())
            .is_err()
        );
        assert!(with(&|h| h.seats[0].ai = true).is_err());
        assert!(with(&|h| h.seats[1].team = 5).is_err());
        assert!(with(&|h| h.seats[1].color = 10).is_err());
        assert!(with(&|h| h.seats[1].color = 0).is_err());
        assert!(with(&|h| h.map = String::new()).is_err());
        assert!(with(&|h| h.name = "a\nb".into()).is_err());
        let ten: Vec<Seat> = (0..10)
            .map(|i| seat(Side::Core, (i % 5) as u8, i as u8, i > 0))
            .collect();
        assert!(with(&|h| h.seats = ten.clone()).is_ok());
    }

    #[test]
    fn extra_arguments_are_split_on_whitespace() {
        assert!(extra_args(None).is_empty());
        assert!(extra_args(Some("  ")).is_empty());
        assert_eq!(
            extra_args(Some(" --headless  --frames 300\n")),
            ["--headless", "--frames", "300"].map(OsString::from)
        );
    }

    #[test]
    fn exit_codes_map_to_outcomes() {
        let want = [
            (Some(0), Outcome::Finished),
            (Some(1), Outcome::Error),
            (Some(2), Outcome::NeverStarted),
            (Some(3), Outcome::ConnectionLost),
            (Some(4), Outcome::Desync),
            (Some(5), Outcome::Other(5)),
            (Some(101), Outcome::Other(101)),
            (Some(-1), Outcome::Other(-1)),
            (None, Outcome::Stopped),
        ];
        for (code, o) in want {
            assert_eq!(Outcome::from_code(code), o, "{code:?}");
            assert!(!o.text().is_empty());
        }
        assert!(Outcome::Other(101).text().contains("101"));
    }
}
