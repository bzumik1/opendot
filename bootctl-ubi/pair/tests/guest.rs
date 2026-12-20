#[path = "../../../bootctl/tests/common/mod.rs"]
mod common;
#[path = "../../../out/ubi-lab/transfer/conditions.rs"]
#[allow(dead_code, unused_imports)]
mod conditions;
#[allow(dead_code)]
mod device {
    include!("../../../out/ubi-lab/transfer/device.rs");
    impl Device {
        pub(super) fn trial_report(&self) -> bootctl::SupervisorReport {
            self.supervision.as_ref().unwrap().read().unwrap()
        }

        pub(super) fn marker(&self) -> std::path::PathBuf {
            self.supervision.as_ref().unwrap().marker()
        }

        pub(super) fn reach(&self, request: &[u8]) -> Option<bool> {
            let id = self.boot_id();
            if !self.boot.trial
                || self.committed
                || request != format!("reach {}\n", hex(&id)).as_bytes()
            {
                return None;
            }
            self.supervision.as_ref()?.mark_trial(&self.running().ok()?)
        }

        pub(super) fn while_closed(mut self, action: impl FnOnce()) -> Self {
            drop(self.store);
            action();
            self.store = FileStore::open(&self.dir.join("cache")).unwrap();
            self
        }
    }
}
#[path = "../../../out/ubi-lab/transfer/faults.rs"]
#[allow(dead_code)]
mod faults;
#[path = "guest/groups.rs"]
mod groups;
#[path = "guest/ha_update.rs"]
mod ha_update;
#[path = "guest/install.rs"]
mod install;
#[path = "guest/lab.rs"]
mod lab;
#[path = "../../tests/guest/nand.rs"]
#[allow(dead_code)]
mod nand;
#[path = "guest/net.rs"]
mod net;
#[path = "guest/resets.rs"]
mod resets;
#[allow(dead_code)]
mod server {
    include!("../../../out/ubi-lab/transfer/server.rs");
    pub(super) fn control(
        device: &mut Device,
        listener: &UnixListener,
        dir: &Path,
        request: &[u8],
    ) -> Vec<u8> {
        let (mut client, stream) = UnixStream::pair().unwrap();
        client.write_all(request).unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        device.tick().unwrap();
        answer(device, listener, &dir.join("fault"), stream).unwrap();
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).unwrap();
        reply
    }
}
#[path = "guest/spec.rs"]
mod spec;
#[path = "guest/ssh_install.rs"]
mod ssh_install;
#[allow(dead_code)]
mod supervision {
    include!("../../../out/ubi-lab/transfer/supervision.rs");

    impl Supervision {
        pub(super) fn marker(&self) -> PathBuf {
            self.dir.join(STATE).join("reachable")
        }

        pub(super) fn mark_trial(&self, running: &bootctl::RunningSystem) -> Option<bool> {
            use std::os::unix::fs::MetadataExt;
            let report = self.read().ok()?;
            if self.arranged.reachable.is_some() || !report.allows_reach(running, self.moment()) {
                return None;
            }
            let marker = self.marker();
            let existing = || {
                let meta = marker.symlink_metadata().ok()?;
                (meta.is_file() && meta.len() == 0 && meta.nlink() == 1).then_some(false)
            };
            if report.confirmed().is_some() {
                return existing();
            }
            match fs::File::create_new(&marker) {
                Ok(_) => Some(true),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => existing(),
                Err(_) => None,
            }
        }
    }
}
#[path = "guest/trust.rs"]
mod trust;
#[path = "guest/volumes.rs"]
mod volumes;
#[path = "guest/wire.rs"]
mod wire;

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
    fs::create_dir_all("/dev/shm").unwrap();
    mount(c"tmpfs", c"/dev/shm");
    let console = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/console")
        .unwrap();
    for fd in 0..3 {
        assert!(unsafe { libc::dup2(console.as_raw_fd(), fd) } >= 0);
    }
    provide_oracle();
}

fn provide_oracle() {
    let built = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(concat!("od_oracle_", env!("CARGO_CRATE_NAME")));
    fs::create_dir_all(built.parent().unwrap()).unwrap();
    fs::copy("/oracle", &built).unwrap();
    unsafe { std::env::set_var("CC", "/init") };
}

fn wanted() -> Option<Vec<String>> {
    let line = fs::read_to_string("/proc/cmdline").unwrap();
    let mut args = line
        .split_whitespace()
        .filter_map(|w| w.strip_prefix("lab.groups="));
    let list = args.next()?;
    assert!(args.next().is_none(), "multiple group lists");
    let mut selected = Vec::new();
    for name in list.split(',') {
        assert!(
            matches!(
                name,
                "reset" | "installreset" | "weeklyreset" | "weeklywrite" | "commitreset"
            ) || groups::GROUPS.iter().any(|(group, _)| *group == name),
            "unknown group {name:?}"
        );
        assert!(
            !selected.iter().any(|group| group == name),
            "duplicate group {name}"
        );
        selected.push(name.to_owned());
    }
    assert!(
        selected.len() == 1
            || !selected.iter().any(|name| matches!(
                name.as_str(),
                "haupdate" | "refusal" | "sshinstall" | "hassh" | "hasshrounds"
            ))
    );
    Some(selected)
}

fn run() {
    volumes::refuse_everything_but_the_lab().unwrap();
    net::require_only_loopback(std::path::Path::new("/sys")).unwrap();
    let only = wanted();
    if let Some(selected) = &only
        && selected.iter().any(|name| {
            matches!(
                name.as_str(),
                "installreset" | "weeklyreset" | "weeklywrite" | "commitreset"
            )
        })
    {
        assert_eq!(selected.len(), 1);
        if selected[0] == "installreset" {
            install::reset::run();
        } else if selected[0] == "commitreset" {
            lab::commit_reset();
        } else if selected[0] == "weeklywrite" {
            groups::weekly_write();
        } else {
            groups::weekly_reset();
        }
        println!("LAB physical power cuts: 0");
        println!("LAB PASSED");
        return;
    }
    let skip = |name: &str| match &only {
        Some(list) => !list.iter().any(|w| w == name),
        None => groups::ONLY_BY_NAME.contains(&name),
    };
    if !resets::resuming() {
        println!(
            "LAB groups {}",
            only.as_ref().map_or("all".into(), |l| l.join(","))
        );
        println!(
            "LAB kernel {}",
            fs::read_to_string("/proc/version").unwrap().trim()
        );
        println!("LAB network: lo only");
        lab::check_ordering();
        println!("LAB record ordering matches C");
        for (name, group) in groups::GROUPS {
            if skip(name) {
                continue;
            }
            println!("LAB {name} start");
            let start = Instant::now();
            let result = group();
            let seconds = start.elapsed().as_secs();
            println!("LAB {name} ok {result} seconds={seconds}");
        }
    }
    if !skip("reset") {
        println!("LAB reset ok {}", resets::run());
    }
    println!("LAB physical power cuts: 0");
    println!("LAB PASSED");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "scrub-interrupt") {
        volumes::refuse_everything_but_the_lab().unwrap();
        net::require_only_loopback(std::path::Path::new("/sys")).unwrap();
        groups::interrupt_scrub(std::path::Path::new(&args[2]));
    }
    if args.get(1).is_some_and(|a| a == "install") {
        volumes::refuse_everything_but_the_lab().unwrap();
        groups::child(&args[2..]);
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
