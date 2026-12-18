use std::fmt;

/// What went wrong, as text a person can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A socket, file or process call failed.
    Io(String),
    /// No STUN server answered and the router forwarded no port.
    NoAnswer,
    /// Launch settings outside the contract (docs/DESIGN.md 3.1, 3.2).
    Launch(String),
    /// `btm-playtest --version` failed or printed something else than docs/DESIGN.md 3.4.
    Version(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => f.write_str(e),
            Error::NoAnswer => f.write_str("no STUN server answered (is UDP blocked?)"),
            Error::Launch(e) => write!(f, "cannot start btm: {e}"),
            Error::Version(e) => write!(f, "cannot read the version of btm: {e}"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn io(what: impl fmt::Display, e: std::io::Error) -> Error {
    Error::Io(format!("{what}: {e}"))
}
