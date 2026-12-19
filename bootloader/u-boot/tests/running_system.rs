// SPDX-License-Identifier: GPL-2.0-or-later

use std::env;
use std::path::Path;
use std::process::ExitCode;

use bootctl::RunningSystem;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let [_, chosen, boot_id, stage1] = args.as_slice() else {
        eprintln!("usage: running_system CHOSEN_DIR BOOT_ID_FILE STAGE1_FILE");
        return ExitCode::from(2);
    };
    match RunningSystem::read_from(Path::new(chosen), Path::new(boot_id), Path::new(stage1)) {
        Ok(running) => {
            let build = running.build();
            println!(
                "slot {} reason {} trial {} fit {} bytes {} system {}",
                running.boot().slot,
                running.boot().reason.name(),
                running.boot().trial,
                hex(&build.fit_sha256),
                build.system.bytes,
                hex(&build.system.sha256)
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("refused {e}");
            ExitCode::FAILURE
        }
    }
}
