use core::fmt;

pub const COPIES: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoError {
    Read,
    Write,
    ReadOnly,
    PowerLost,
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IoError::Read => write!(f, "read error"),
            IoError::Write => write!(f, "write error"),
            IoError::ReadOnly => write!(f, "volume switched to read-only"),
            IoError::PowerLost => write!(f, "power lost"),
        }
    }
}

pub trait RecordStore {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError>;
    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError>;
}
