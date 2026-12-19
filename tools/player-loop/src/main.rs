use player_loop::{Mode, run};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mode = match args.as_slice() {
        [name] => name.to_str().and_then(Mode::parse),
        _ => None,
    };
    let Some(mode) = mode else {
        eprintln!(
            "usage: player-loop play|stop|halt-fault|malformed|truncated|cue-delay|pair-delay < 48000-hz-mono-s16le.raw"
        );
        return ExitCode::from(2);
    };
    match run(mode) {
        Ok(counts) => {
            eprintln!("player-loop: ok {counts}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("player-loop: failed: {error}");
            ExitCode::from(1)
        }
    }
}
