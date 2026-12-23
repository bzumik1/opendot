mod builds;
mod guest;
mod images;
mod oracle;
mod raw;
mod sweep;

use std::path::Path;

fn main() {
    if std::process::id() == 1 {
        guest::main();
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir] = &args[..] else {
        eprintln!("usage: uboot-ota-lab NEW_DIR | uboot-ota-lab --oracle");
        std::process::exit(2);
    };
    let result = match dir.as_str() {
        "--oracle" => oracle::run(),
        dir => builds::export(Path::new(dir)),
    };
    if let Err(e) = result {
        eprintln!("uboot-ota-lab: {e}");
        std::process::exit(1);
    }
}
