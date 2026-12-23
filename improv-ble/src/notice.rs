use std::{fmt, io::ErrorKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    WindowOpened,
    WindowClosed,
    WindowFailed(ErrorKind),
    TrialStarted,
    TrialFailed(ErrorKind),
    TrialCancelled,
    ProfileSaved,
    SaveFailed(ErrorKind),
}

impl fmt::Display for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WindowOpened => f.write_str("window opened"),
            Self::WindowClosed => f.write_str("window closed"),
            Self::WindowFailed(kind) => write!(f, "window failed, {kind}"),
            Self::TrialStarted => f.write_str("Wi-Fi trial started"),
            Self::TrialFailed(kind) => write!(f, "Wi-Fi trial failed, {kind}"),
            Self::TrialCancelled => f.write_str("Wi-Fi trial cancelled"),
            Self::ProfileSaved => f.write_str("Wi-Fi profile saved"),
            Self::SaveFailed(kind) => write!(f, "saving the Wi-Fi profile failed, {kind}"),
        }
    }
}
