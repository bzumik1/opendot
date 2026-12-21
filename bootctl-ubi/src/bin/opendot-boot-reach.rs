#![forbid(unsafe_code)]

#[path = "common/input.rs"]
mod input;

use bootctl::identity::hex;
use bootctl_ubi::reach::{reach, refused, request};
use std::io::{self, Write};

fn main() -> io::Result<()> {
    if std::env::args_os().skip(1).ne(["--stdio"]) {
        return Err(refused());
    }
    let id = input::timed_input(|| request(io::stdin().lock()))?;
    reach(id)?;
    writeln!(io::stdout().lock(), "ok {}", hex(&id))
}
