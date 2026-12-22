#![forbid(unsafe_code)]

#[path = "common/input.rs"]
mod input;

use bootctl_ubi::control::relay::{answer, input as read_input};
use bootctl_ubi::control::serve::{SOCKET, serve};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    if args.next().is_some() {
        return ExitCode::from(2);
    }
    match mode.as_ref().and_then(|m| m.to_str()) {
        Some("--serve") => match serve() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("opendot-ota-control: {e}");
                ExitCode::FAILURE
            }
        },
        Some("--stdio") => {
            let request = input::timed_input(|| read_input(io::stdin().lock()));
            let reply = answer(Path::new(SOCKET), request);
            match io::stdout().lock().write_all(reply.line().as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            }
        }
        _ => ExitCode::from(2),
    }
}
