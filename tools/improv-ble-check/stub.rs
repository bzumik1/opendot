use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    process, thread,
    time::Duration,
};

fn log(line: &str) {
    if let Some(path) = env::var_os("STUB_LOG") {
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{line}");
        }
    }
}

fn wait_for_stop(dir: &PathBuf) {
    while !dir.join("stop").exists() {
        thread::sleep(Duration::from_millis(20));
    }
}

fn main() {
    let dir = PathBuf::from(env::var_os("STUB_DIR").unwrap_or_default());
    let args: Vec<String> = env::args().skip(1).collect();
    log(&args.join(" "));
    match args.as_slice() {
        [arg] if arg == "--check-store" => {
            process::exit(if env::var_os("STUB_STORE_FAIL").is_some() { 1 } else { 0 })
        }
        [arg] if arg == "--managed" => {
            if env::var_os("STUB_EARLY_EXIT").is_some() {
                process::exit(1);
            }
            if env::var_os("STUB_NOT_READY").is_some() {
                return wait_for_stop(&dir);
            }
            let mut ready = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dir.join("ready"))
                .unwrap_or_else(|_| process::exit(1));
            if writeln!(ready, "{}", process::id()).is_err() {
                process::exit(1);
            }
            drop(ready);
            if env::var_os("STUB_IGNORE_STOP").is_some() {
                thread::sleep(Duration::from_secs(60));
            }
            wait_for_stop(&dir);
            let _ = fs::remove_file(dir.join("stop"));
        }
        [arg] if arg == "--idle" => wait_for_stop(&dir),
        _ => process::exit(2),
    }
}
