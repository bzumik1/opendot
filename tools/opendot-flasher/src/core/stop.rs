use crate::api::Stop;

pub const LINK_TEXT: &str = "The connection to the Echo was lost.";

pub fn link_lost() -> Stop {
    Stop::new("E_LINK", LINK_TEXT)
}

pub fn plain(text: impl Into<String>) -> Stop {
    Stop::new("E_UNEXPECTED", text)
}

pub fn is_link(stop: &Stop) -> bool {
    stop.code == "E_LINK" && !stop.text.starts_with("Connect to ")
}
