// SPDX-License-Identifier: MIT OR Apache-2.0
use opendot_ctl::{System, run};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).collect();
    ExitCode::from(run(args, &mut System::new()))
}
