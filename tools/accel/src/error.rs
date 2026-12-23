use std::{fmt, io};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Absent,
    Unbound {
        client: String,
    },
    Ambiguous(Vec<String>),
    Invalid {
        path: String,
        reason: String,
    },
    Io(String, io::Error),
    Changed,
    Unsupported,
    Gone,
    Restore {
        paths: Vec<String>,
        source: io::Error,
        earlier: Option<String>,
    },
}

impl Error {
    pub fn invalid(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Error::Invalid {
            path: path.into(),
            reason: reason.into(),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Error::Absent => "absent",
            Error::Unbound { .. } => "unbound",
            Error::Ambiguous(_) => "ambiguous",
            Error::Invalid { .. } => "invalid",
            Error::Io(..) => "io",
            Error::Changed => "changed",
            Error::Unsupported => "unsupported",
            Error::Gone => "gone",
            Error::Restore { .. } => "restore",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Absent => write!(f, "no accelerometer found"),
            Error::Unbound { client } => write!(
                f,
                "accelerometer {client} is on the I2C bus but has no driver bound"
            ),
            Error::Ambiguous(found) => {
                write!(f, "more than one accelerometer: {}", found.join(", "))
            }
            Error::Invalid { path, reason } => write!(f, "{path}: {reason}"),
            Error::Io(place, source) => write!(f, "{place}: {source}"),
            Error::Changed => write!(f, "the accelerometer settings changed during the reading"),
            Error::Unsupported => write!(f, "the driver offers no tap events"),
            Error::Gone => write!(f, "the accelerometer went away"),
            Error::Restore {
                paths,
                source,
                earlier,
            } => {
                write!(
                    f,
                    "could not switch {} back to 0: {source}",
                    paths.join(", ")
                )?;
                if let Some(earlier) = earlier {
                    write!(f, " (after: {earlier})")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {}
