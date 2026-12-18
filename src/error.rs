use std::fmt;
use std::io;

/// Everything that can go wrong.
#[derive(Debug)]
pub enum Error {
    /// The operating system refused an operation.
    Io(io::Error),
    /// A checksum or a structure on disk is wrong. The data is not returned.
    Corruption(String),
    /// The caller passed something the store does not accept.
    Invalid(String),
    /// A failpoint fired (tests only).
    Injected(&'static str),
    /// An earlier write failed, so the store refuses further work until it is reopened.
    Poisoned,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Corruption(m) => write!(f, "corruption: {m}"),
            Error::Invalid(m) => write!(f, "invalid argument: {m}"),
            Error::Injected(p) => write!(f, "injected failure at {p}"),
            Error::Poisoned => write!(f, "an earlier write failed; reopen the store"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub(crate) fn corrupt<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Corruption(msg.into()))
}
