#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    let error = bootctl_ubi::restart::run(std::env::args_os().skip(1));
    eprintln!("opendot-ota-restart: {error}");
    std::process::ExitCode::FAILURE
}
