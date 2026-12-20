use std::io::{self, Read};
use std::path::Path;

use crate::measure::read_only;
pub use bootctl::approved::*;

pub fn carried(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match read_only(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let mut list = Vec::new();
    file.take(MAX_LIST_BYTES as u64 + 1)
        .read_to_end(&mut list)?;
    if list.len() > MAX_LIST_BYTES {
        return Err(io::Error::other("longer than its limit"));
    }
    Ok(Some(list))
}
