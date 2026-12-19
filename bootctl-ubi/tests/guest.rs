#[path = "../../bootctl/tests/common/mod.rs"]
mod common;
#[path = "guest/groups.rs"]
mod groups;
#[path = "guest/nand.rs"]
mod nand;
#[path = "guest/outage.rs"]
mod outage;
#[path = "guest/process.rs"]
mod process;
#[path = "guest/volume.rs"]
mod volume;

use std::ffi::CStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::time::Instant;

fn mount(kind: &CStr, to: &CStr) {
    let r = unsafe {
        libc::mount(
            kind.as_ptr(),
            to.as_ptr(),
            kind.as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    assert_eq!(r, 0, "{to:?}: {}", io::Error::last_os_error());
}

fn power_off() -> ! {
    io::stdout().flush().unwrap();
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
    }
    panic!("power off returned");
}

fn init() {
    mount(c"devtmpfs", c"/dev");
    mount(c"proc", c"/proc");
    mount(c"sysfs", c"/sys");
    let console = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/console")
        .unwrap();
    for fd in 0..3 {
        assert!(unsafe { libc::dup2(console.as_raw_fd(), fd) } >= 0);
    }
}

fn wanted() -> Option<Vec<String>> {
    fs::read_to_string("/proc/cmdline")
        .unwrap()
        .split_whitespace()
        .find_map(|w| w.strip_prefix("lab.groups="))
        .map(|list| list.split(',').map(str::to_owned).collect())
}

fn run() {
    let only = wanted();
    let skip = |name: &str| only.as_ref().is_some_and(|l| !l.iter().any(|w| w == name));
    if !outage::resuming() {
        println!(
            "LAB groups {}",
            only.as_ref().map_or("all".into(), |l| l.join(","))
        );
        println!(
            "LAB kernel {}",
            fs::read_to_string("/proc/version").unwrap().trim()
        );
        let network = fs::read_dir("/sys/class/net").map_or(0, Iterator::count);
        assert_eq!(network, 0, "the guest has a network device");
        for (name, group) in groups::GROUPS {
            if skip(name) {
                continue;
            }
            println!("LAB {name} start");
            let start = Instant::now();
            let result = group();
            let seconds = start.elapsed().as_secs();
            let pages = nand::verify_other_data(true);
            println!("LAB {name} ok {result} other_data_pages={pages} seconds={seconds}");
        }
    }
    if !skip("reset") {
        println!("LAB reset ok {}", outage::run());
    }
    println!("LAB physical power cuts: 0");
    println!("LAB PASSED");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "txn") {
        std::process::exit(process::child(&args[2..]));
    }
    if std::process::id() != 1 {
        println!("not run: this test is the init of the guest that lab/run.sh starts");
        return;
    }
    init();
    if std::panic::catch_unwind(run).is_err() {
        println!("LAB FAILED");
    }
    power_off();
}
