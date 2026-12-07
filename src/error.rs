//! The application error type.
//!
//! Most failures are only shown to the user, so an error is mainly a message.
//! The few conditions that callers act on carry an [`ErrorKind`], which stays
//! intact when context is added and when the error crosses a process boundary.

use std::fmt;
use std::io;

/// Conditions that callers handle differently from a plain failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ErrorKind {
    /// Any failure without special handling.
    Failed = 0,
    /// No supported TRYX display is connected.
    NoDisplay = 1,
    /// Windows found a device on a TRYX port but could not identify it.
    /// The display firmware is not responding and needs a power cycle.
    DisplayNotIdentified = 2,
    /// The display did not answer before the transfer deadline.
    TimedOut = 3,
    /// The user declined a Windows elevation prompt.
    Canceled = 4,
}

impl ErrorKind {
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::NoDisplay,
            2 => Self::DisplayNotIdentified,
            3 => Self::TimedOut,
            4 => Self::Canceled,
            _ => Self::Failed,
        }
    }

    /// The display is missing or unusable for now, so playback should wait
    /// for it to return instead of failing.
    pub fn display_unavailable(self) -> bool {
        matches!(self, Self::NoDisplay | Self::DisplayNotIdentified)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// Prefixes the message and keeps the kind.
    #[must_use]
    pub fn context(self, context: impl fmt::Display) -> Self {
        Self {
            kind: self.kind,
            message: format!("{context} {}", self.message),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::new(ErrorKind::Failed, message)
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::new(ErrorKind::Failed, message)
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        let kind = if error.kind() == io::ErrorKind::TimedOut {
            ErrorKind::TimedOut
        } else {
            ErrorKind::Failed
        };
        Self::new(kind, error.to_string())
    }
}

/// Lets code that still reports plain messages call code that returns
/// [`Error`]. The kind is dropped at that boundary.
impl From<Error> for String {
    fn from(error: Error) -> Self {
        error.message
    }
}

/// Adds context to the error of a result.
pub trait Context<T> {
    fn context(self, context: impl fmt::Display) -> Result<T>;
}

impl<T, E: Into<Error>> Context<T> for std::result::Result<T, E> {
    fn context(self, context: impl fmt::Display) -> Result<T> {
        self.map_err(|error| error.into().context(context))
    }
}

#[cfg(test)]
#[path = "../tests/unit/error.rs"]
mod tests;
