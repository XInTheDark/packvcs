//! Error type shared by the library, the CLI and the remote helper.

use std::fmt::Display;

/// Every failure maps onto one of the documented process exit codes (SPEC §4.2).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Local or remote I/O failure.
    #[error("{0}")]
    Io(String),
    /// A condition expected to clear on its own, such as a lagging remote listing.
    #[error("transient: {0}")]
    Transient(String),
    /// Bad arguments, bad configuration, or an operation the transport forbids.
    #[error("{0}")]
    Usage(String),
    /// Stored data does not match its declared identity, or the clock cannot be trusted.
    #[error("integrity: {0}")]
    Integrity(String),
    /// A ref update, compare-and-swap or atomic group was rejected.
    #[error("rejected: {0}")]
    Rejected(String),
    /// The transport or its authentication is unavailable.
    #[error("transport: {0}")]
    Transport(String),
    /// Compaction or GC was skipped: not authorized, or a peer holds the lease.
    #[error("skipped: {0}")]
    Skipped(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::Io(_) | Error::Transient(_) => 1,
            Error::Usage(_) => 2,
            Error::Integrity(_) => 3,
            Error::Rejected(_) => 4,
            Error::Transport(_) => 5,
            Error::Skipped(_) => 6,
        }
    }

    /// Prefixes the message while keeping the error class.
    pub fn context(self, what: impl Display) -> Error {
        let wrap = |m: String| format!("{what}: {m}");
        match self {
            Error::Io(m) => Error::Io(wrap(m)),
            Error::Transient(m) => Error::Transient(wrap(m)),
            Error::Usage(m) => Error::Usage(wrap(m)),
            Error::Integrity(m) => Error::Integrity(wrap(m)),
            Error::Rejected(m) => Error::Rejected(wrap(m)),
            Error::Transport(m) => Error::Transport(wrap(m)),
            Error::Skipped(m) => Error::Skipped(wrap(m)),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error.to_string())
    }
}

/// Adds a description to any error convertible into [`Error`].
pub trait Context<T> {
    fn context(self, what: impl Display) -> Result<T>;
}

impl<T, E: Into<Error>> Context<T> for std::result::Result<T, E> {
    fn context(self, what: impl Display) -> Result<T> {
        self.map_err(|e| e.into().context(what))
    }
}

/// Shorthand for an integrity failure.
pub fn corrupt<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Integrity(message.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_follow_the_documented_table() {
        let table = [
            (Error::Io(String::new()), 1),
            (Error::Transient(String::new()), 1),
            (Error::Usage(String::new()), 2),
            (Error::Integrity(String::new()), 3),
            (Error::Rejected(String::new()), 4),
            (Error::Transport(String::new()), 5),
            (Error::Skipped(String::new()), 6),
        ];
        for (error, code) in table {
            assert_eq!(error.exit_code(), code, "{error:?}");
        }
    }

    #[test]
    fn context_preserves_the_class() {
        let error = Error::Integrity("bad".into()).context("pack");
        assert_eq!(error.exit_code(), 3);
        assert_eq!(error.to_string(), "integrity: pack: bad");
    }
}
