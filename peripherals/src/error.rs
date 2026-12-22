use std::{fmt, io};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Absent(&'static str),
    Ambiguous(&'static str, Vec<String>),
    Invalid(String, String),
    Changed(&'static str),
    Busy(String),
    Closed,
    Unbound(&'static str, String),
    Io(String, io::Error),
}

impl Error {
    pub fn invalid(place: impl Into<String>, reason: impl Into<String>) -> Self {
        Error::Invalid(place.into(), reason.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Absent(what) => write!(f, "no {what} found"),
            Error::Ambiguous(what, found) => {
                write!(f, "more than one {what}: {}", found.join(", "))
            }
            Error::Invalid(place, reason) => write!(f, "{place}: {reason}"),
            Error::Changed(what) => write!(f, "the {what} changed during the reading"),
            Error::Busy(what) => write!(f, "{what} is in use by something else"),
            Error::Closed => write!(f, "the input is closed after an error"),
            Error::Unbound(what, client) => {
                write!(f, "the {what} {client} has no driver bound to it")
            }
            Error::Io(place, source) => write!(f, "{place}: {source}"),
        }
    }
}

impl std::error::Error for Error {}
