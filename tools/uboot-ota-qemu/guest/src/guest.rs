use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use bootctl::bl2::RESERVES;
use bootctl::confirm::{SigningKey, fresh_nonce};
use bootctl::identity::{hex, unhex};
use bootctl::uboot_bundle::Bl2Build;
use bootctl::uboot_ota::{
    self, BL2_COPIES, Flash, Guard, Refusal, Repaired, Settled, Statement, Status, Witness,
};
use bootctl::{RunningSystem, Slot};
use bootctl_ubi::UbiStore;
use bootctl_ubi::uboot::{GUARD_FILE, Loaders};

use crate::{builds, images, raw, sweep};

const CONTROL: &str = "/proc/synthnand";
const LOG: &str = "/proc/synthnand_log";
const RUNNING: &str = "/etc/opendot/running-system";
const UBI_MTD: i32 = 7;
const ZEROS: &str = "00000000";

type Failure = Box<dyn std::error::Error>;

pub fn say(name: &str, value: impl Display) {
    println!("LAB {name} {value}\x1e");
}

pub struct Lab<'a>(Loaders<'a>);

impl Flash for Lab<'_> {
    fn guard(&mut self) -> io::Result<String> {
        self.0.guard()
    }

    fn running(&mut self) -> io::Result<Option<[u8; 32]>> {
        self.0.running()
    }

    fn os_committed(&mut self) -> io::Result<bool> {
        self.0.os_committed()
    }

    fn loader(&mut self, slot: Slot) -> io::Result<Vec<u8>> {
        self.0.loader(slot)
    }

    fn erase(&mut self, slot: Slot, leb: usize) -> io::Result<()> {
        self.0.erase(slot, leb)
    }

    fn put(&mut self, slot: Slot, leb: usize, data: &[u8]) -> io::Result<()> {
        self.0.put(slot, leb, data)
    }

    fn misc(&mut self) -> io::Result<Vec<u8>> {
        self.0.misc()
    }

    fn put_misc(&mut self, leb: &[u8]) -> io::Result<()> {
        self.0.put_misc(leb)
    }

    fn reserve(&mut self, index: usize) -> io::Result<Vec<u8>> {
        self.0.reserve(index)
    }

    fn erase_reserves(&mut self) -> io::Result<()> {
        self.0.erase_reserves()
    }

    fn bl2(&mut self, bytes: u32) -> io::Result<[[u8; 32]; BL2_COPIES]> {
        self.0.bl2(bytes)
    }

    fn bl2_is_known(&self, _: &Bl2Build) -> bool {
        true
    }

    fn coprocessors_match(&mut self) -> io::Result<bool> {
        self.0.coprocessors_match()
    }
}

fn mount(kind: &str, at: &str) -> io::Result<()> {
    let kind = std::ffi::CString::new(kind)?;
    let at = std::ffi::CString::new(at)?;
    let none = std::ptr::null();
    match unsafe { libc::mount(kind.as_ptr(), at.as_ptr(), kind.as_ptr(), 0, none) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

pub struct Settings(BTreeMap<String, String>);

impl Settings {
    fn read() -> io::Result<Settings> {
        let line = fs::read_to_string("/proc/cmdline")?;
        let pairs = line.split_whitespace().filter_map(|word| {
            let (name, value) = word.strip_prefix("lab.")?.split_once('=')?;
            Some((name.to_owned(), value.to_owned()))
        });
        Ok(Settings(pairs.collect()))
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    fn build(&self) -> u32 {
        self.get("build").and_then(|v| v.parse().ok()).unwrap_or(1)
    }

    fn bl2(&self) -> Option<Bl2Build> {
        let (bytes, sha256) = self.get("bl2")?.split_once(':')?;
        Some(Bl2Build {
            bytes: bytes.parse().ok()?,
            sha256: unhex(sha256)?,
        })
    }
}

fn running_system() -> io::Result<()> {
    let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let slot = fs::read_to_string("/proc/device-tree/chosen/opendot,slot")?;
    fs::write(
        RUNNING,
        format!(
            "format 1\nboot-id {}\nslot {}\nslot-policy uboot\nbytes 4096\nsha256 {}\n",
            boot_id.trim_end(),
            slot.trim_end_matches('\0'),
            ZEROS.repeat(8)
        ),
    )
}

fn arm_fault(settings: &Settings, at: &str) -> io::Result<()> {
    if settings.get("when").unwrap_or("settle") != at {
        return Ok(());
    }
    match settings.get("arm") {
        Some(spec) => fs::write(CONTROL, format!("arm {}\n", spec.replace(':', " "))),
        None => Ok(()),
    }
}

fn restart_needed(done: &Settled) -> bool {
    done.restart || matches!(done.guard, Some(Guard::Repaired { .. }))
}

fn say_settled(done: &Settled) {
    let guard = done.guard.as_ref().map(Guard::to_string);
    say("settled.guard", guard.as_deref().unwrap_or("unreadable"));
    say(
        "settled.rejected",
        done.rejected
            .map_or("-".to_owned(), |slot| slot.to_string()),
    );
    say("settled.restart", done.restart);
    say("settled.cleaned", done.cleaned);
    say("settled.derived", done.derived);
    match &done.problem {
        Some(problem) => say("settled.problem", problem),
        None => say("settled.problem", "-"),
    }
}

fn confirm(flash: &mut Lab<'_>, running: &RunningSystem) -> Result<(), Failure> {
    let device = SigningKey::from_bytes(&[2; 32]);
    let controller = SigningKey::from_bytes(&[3; 32]);
    let device_key = device.verifying_key();
    let mut witness = Witness::new(device, controller.verifying_key());
    let nonce = fresh_nonce().map_err(|_| "no randomness")?;
    let status = Status::read(flash)?;
    let signed = witness
        .statement(*running.boot_id(), nonce, status, Instant::now())
        .map_err(|e| e.to_string())?;
    let statement = Statement::open(&device_key, &nonce, &signed).ok_or("bad statement")?;
    let signature = statement.confirm(&controller);
    let status = Status::read(flash)?;
    let seen = witness
        .accept(&signature, &status, Instant::now())
        .map_err(|e| e.to_string())?;
    let done = uboot_ota::commit(flash, &seen)?;
    say("committed", done.slot);
    done.cleaned?;
    Ok(())
}

fn running_sequence(flash: &mut Lab<'_>, slot: Slot) -> Result<u32, Failure> {
    let image = flash.loader(slot)?;
    let fit = bootctl::uboot_fit::Fit::open(&image).map_err(|e| e.to_string())?;
    Ok(fit.stamp.sequence)
}

fn advance(
    flash: &mut Lab<'_>,
    running: &RunningSystem,
    settings: &Settings,
) -> Result<&'static str, Failure> {
    let next = settings.build();
    let bl2 = settings.bl2().ok_or("no BL2 hash")?;
    let guard = Guard::parse(flash.guard()?.trim_end()).ok_or("bad guard")?;
    if !flash.os_committed()? {
        return Ok("os-not-committed");
    }
    match guard {
        Guard::Trial(_) => {
            confirm(flash, running)?;
            Ok("commit")
        }
        Guard::Stable { slot, .. } => {
            let current = running_sequence(flash, slot)?;
            if current >= next {
                return Ok("current");
            }
            if slot == Slot::B {
                uboot_ota::arm(flash, &builds::manifest(current, bl2), Slot::A)?;
                return Ok("sync");
            }
            let manifest = builds::manifest(next, bl2);
            uboot_ota::stage(flash, &manifest, &builds::image(Slot::B, next))?;
            uboot_ota::arm(flash, &manifest, Slot::B)?;
            Ok("update")
        }
        _ => Ok("blocked"),
    }
}

fn wait() {
    std::thread::sleep(Duration::from_secs(1200));
    say("waited", "1200");
}

fn step(flash: &mut Lab<'_>, running: &RunningSystem, settings: &Settings) -> Result<(), Failure> {
    let step = settings.get("step").unwrap_or("idle");
    if step == "sweep" {
        if settings.get("armed") == Some("1") {
            images::arm(settings)?;
        }
        return Ok(sweep::run(settings)?);
    }
    if step == "images" {
        return Ok(images::run(settings)?);
    }
    if step == "raw-arm" {
        return Ok(images::arm(settings)?);
    }
    let done = uboot_ota::settle(flash);
    say_settled(&done);
    match step {
        "idle" => {}
        "auto" | "auto-wait" if restart_needed(&done) => say("action", "restart"),
        "auto" | "auto-wait" => {
            let action = advance(flash, running, settings);
            say("action", action.as_deref().unwrap_or("failed"));
            if let Err(e) = action {
                say("refused", e);
            }
            if step == "auto-wait" {
                wait();
            }
        }
        "expire" => match uboot_ota::repair(flash) {
            Ok(Repaired::Stable(slot)) => say("expired", format!("stable {slot}")),
            Ok(Repaired::Restart(slot)) => say("expired", format!("restart {slot}")),
            Err(Refusal::Guard(guard)) => say("expired", format!("guard {guard}")),
            Err(e) => say("refused", e),
        },
        "wait" => wait(),
        _ => return Err("unknown step".into()),
    }
    Ok(())
}

fn say_status(flash: &mut Lab<'_>) {
    match Status::read(flash) {
        Ok(status) => {
            for line in status.text().lines() {
                say("status", line);
            }
        }
        Err(e) => say("status-failed", e),
    }
    for index in 0..RESERVES {
        let head = flash.reserve(index).map(|page| hex(&page[..16]));
        say(
            &format!("reserve.{index}"),
            head.unwrap_or_else(|e| format!("error {e}")),
        );
    }
}

fn log_lines() -> io::Result<Vec<String>> {
    Ok(fs::read_to_string(LOG)?
        .lines()
        .map(str::to_owned)
        .collect())
}

fn lab() -> Result<(), Failure> {
    mount("devtmpfs", "/dev")?;
    mount("proc", "/proc")?;
    mount("sysfs", "/sys")?;
    let settings = Settings::read()?;
    arm_fault(&settings, "attach")?;
    let attached = raw::attach(0, UBI_MTD);
    if let Err(e) = attached {
        say("attach", format!("failed {e}"));
        return Ok(());
    }
    say("attach", "ok");
    say("guard", fs::read_to_string(GUARD_FILE)?.trim_end());
    if settings.get("step") == Some("wait-only") {
        wait();
        return Ok(());
    }
    let before = log_lines()?.len();
    running_system()?;
    let running = RunningSystem::read()?;
    let mut store = UbiStore::open()?;
    arm_fault(&settings, "settle")?;
    let mut flash = Lab(Loaders::new(&mut store, &running));
    if let Err(e) = step(&mut flash, &running, &settings) {
        say("failed", e);
    }
    let lines = log_lines()?;
    say("log.attach", before);
    if settings.get("log") == Some("1") {
        for line in &lines {
            println!("LOG {line}\x1e");
        }
    }
    for line in fs::read_to_string(CONTROL)?.lines() {
        println!("NAND {line}\x1e");
    }
    say_status(&mut flash);
    Ok(())
}

pub fn main() -> ! {
    match std::panic::catch_unwind(lab) {
        Ok(Ok(())) => say("end", "ok"),
        Ok(Err(e)) => say("end", format!("error {e}")),
        Err(_) => say("end", "panic"),
    }
    let _ = io::stdout().flush();
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}
