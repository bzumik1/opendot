use super::journal::{Ending, Phase, Pinned, Reserve, Restart, Trial};
use super::outside::{Answer, Login};
use super::{Core, Loader, Outside, Shared, state};
use crate::api::LinkKind;
use crate::api::{Outcome, Part, Plug, PlugPhase, PlugWhy, ReleaseState, Screen, Stop, Watch};
use crate::core::bl2usb::{self, RamImage};
use crate::core::bytes::{self, random, sha, text};
use crate::core::fastboot::Fastboot;
use crate::core::fdt::fdt_size;
use crate::core::keys::mac_hash;
use crate::core::od1::{Hello, Od1};
use crate::core::package::{
    FIT, PACKAGE_FILES, SYSTEM, check_approved, check_folder, open_approved, parse_sums,
};
use crate::core::plan::{Expect, FitKind, Plan, Slot};
use crate::core::record::build_id;
use crate::core::release::{self, Fetch, Release, path_of};
use crate::core::report::{Known, Report, judge_report, parse_report, report_command};
use crate::core::stop::link_lost;
use crate::core::store::{BytesSource, Store, plain_digest, read_all};
use crate::core::uboot::{inspect_new_pair, inspect_pair};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

const SERIAL_FILE: &str = "release-serial";
const ARMED: [&str; 2] = [
    "no deadman, the watchdog is fed until a reset",
    "watchdog open, fed every 5 s",
];
const UNFED: &str = "watchdog not fed";
const UNPLUG_LIMIT: Duration = Duration::from_secs(600);
const OFF_SECONDS: u32 = 10;
const ARM_LIMIT: Duration = Duration::from_secs(120);
const FASTBOOT_LIMIT: Duration = Duration::from_secs(60);
const SERIAL_LIMIT: Duration = Duration::from_secs(120);
const BOOT_GRACE: Duration = Duration::from_secs(30);
const SLICE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_secs(10);
const FIRST_LIMIT: Duration = Duration::from_secs(600);
const TRIAL_LIMIT: Duration = Duration::from_secs(600);
const RETURN_LIMIT: Duration = Duration::from_secs(1500);
const REPORT_MARKER: &str = "OPENDOT-REPORT 1 ";

enum Heard {
    New(Report, String),
    Unchanged(Report, String),
    Nothing,
}

fn refused(text: impl Into<String>) -> Stop {
    Stop::new("E_RELEASE", text)
}

pub fn host_name(mac: &str) -> String {
    let digits: String = mac
        .chars()
        .filter(char::is_ascii_hexdigit)
        .collect::<String>()
        .to_ascii_lowercase();
    format!("opendot-{}", &digits[digits.len().saturating_sub(6)..])
}

fn serial_floor(folder: &Path, raise: u32) -> Outcome<u32> {
    let record = Store::open_session(folder)?;
    let highest = match record.open(SERIAL_FILE)? {
        None => 0,
        Some(source) => read_all(source.as_ref(), Some(32))
            .ok()
            .and_then(|data| text(&data).ok())
            .and_then(|text| text.trim().parse().ok())
            .ok_or_else(|| {
                refused("The record of the newest release on this computer is damaged.")
            })?,
    };
    if raise > highest {
        record.save(SERIAL_FILE, format!("{raise}\n").as_bytes())?;
    }
    Ok(highest.max(raise))
}

fn whole(store: &Store, release: &Release, role: &str) -> Outcome<Vec<u8>> {
    let size = release
        .file(role)
        .map(|item| item.bytes)
        .ok_or_else(|| refused("The release does not list every file that is needed."))?;
    store.load(&path_of(role), Some(size))
}

fn check_contents(plan: &Plan, store: &Store, release: &Release, written: bool) -> Outcome<()> {
    let sum = |role: &str| {
        release
            .file(role)
            .map(|item| item.sha256.clone())
            .ok_or_else(|| refused("The release does not list every file that is needed."))
    };
    if !plan.flasher_fits.contains(&sum("flasher")?) {
        return Err(refused(
            "The installer system of this release is not one this program knows.",
        ));
    }
    if !plan.reboot_tools.contains(&sum("reboot-arg")?) {
        return Err(refused(
            "The restart tool of this release is not one this program knows.",
        ));
    }
    RamImage::new(whole(store, release, "ram-uboot")?, &sum("ram-uboot")?)
        .map_err(|stop| refused(stop.text))?;
    let known = [sum("uboot_a")?, sum("uboot_b")?];
    if known.iter().any(|sum| plan.known_uboot.contains(sum)) {
        return Err(refused(
            "The release holds the U-Boot that an Echo already has.",
        ));
    }
    let inspect = if written {
        inspect_pair
    } else {
        inspect_new_pair
    };
    inspect(
        plan,
        &whole(store, release, "uboot_a")?,
        &whole(store, release, "uboot_b")?,
    )
    .map_err(|stop| refused(stop.text))?;
    let sums =
        parse_sums(&text(&whole(store, release, "sums")?)?).map_err(|stop| refused(stop.text))?;
    let [(version, files)] = sums.as_slice() else {
        return Err(refused("The release holds more or less than one system."));
    };
    for name in PACKAGE_FILES {
        let listed = files.iter().find(|(file, _)| file == name);
        if listed.map(|(_, sum)| sum) != Some(&sum(name)?) {
            return Err(refused(
                "The list of the system files does not match the release.",
            ));
        }
    }
    let mut builds = Vec::new();
    for slot in [Slot::A, Slot::B] {
        builds.push(
            check_folder(plan, store, "release", version, &sums, slot, &mut |_| {})
                .map_err(|stop| refused(stop.text))?,
        );
    }
    build_id(&whole(store, release, SYSTEM)?).map_err(|stop| refused(stop.text))?;
    let approved = open_approved(&whole(store, release, "approved")?, &release.approver)
        .map_err(|stop| refused(stop.text))?;
    check_approved(&approved, &builds).map_err(|stop| refused(stop.text))
}

fn fetch_new(
    plan: &Plan,
    store: &Store,
    floor: &Path,
    fetch: &dyn Fetch,
    shared: &Shared,
) -> Outcome<Release> {
    let mut strict = plan.clone();
    strict.release_serial = plan.release_serial.max(serial_floor(floor, 0)?);
    let release = release::fetch_release(&strict, store, fetch, &mut |done, total| {
        shared.update(|snapshot| {
            if let Some(simple) = &mut snapshot.simple {
                simple.release.done = done;
                simple.release.total = total;
            }
        })
    })?;
    check_contents(plan, store, &release, false)?;
    newest(floor, release.serial)?;
    Ok(release)
}

fn newest(floor: &Path, serial: u32) -> Outcome<()> {
    if serial_floor(floor, serial)? > serial {
        return Err(refused("A newer release has been seen on this computer."));
    }
    Ok(())
}

pub(super) fn open_pinned(
    plan: &Plan,
    store: &Store,
    floor: &Path,
    pinned: &Pinned,
    written: bool,
) -> Outcome<Release> {
    let mut same = plan.clone();
    same.release_serial = if written {
        1
    } else {
        plan.release_serial.max(serial_floor(floor, 0)?)
    };
    let release = release::reopen(&same, store)?;
    if release.digest != pinned.digest {
        return Err(refused(
            "The release in this folder is not the one the installation began with.",
        ));
    }
    check_contents(plan, store, &release, written)?;
    if written {
        serial_floor(floor, release.serial)?;
    } else {
        newest(floor, release.serial)?;
    }
    Ok(release)
}

struct Watched<'a> {
    inner: &'a dyn Fetch,
    failed: AtomicBool,
}

impl Watched<'_> {
    fn saw<T>(&self, result: Outcome<T>) -> Outcome<T> {
        if result.is_err() {
            self.failed.store(true, Ordering::SeqCst);
        }
        result
    }
}

impl Fetch for Watched<'_> {
    fn pin(&self, name: Option<&str>) -> Outcome<()> {
        self.saw(self.inner.pin(name))
    }

    fn get(&self, name: &str, limit: u64, sink: &mut dyn std::io::Write) -> Outcome<()> {
        self.saw(self.inner.get(name, limit, sink))
    }
}

fn load(
    plan: &Plan,
    loader: &Loader,
    outside: &Outside,
    shared: &Shared,
    pinned: Option<(&Pinned, bool)>,
    floor: &Path,
) -> Outcome<Release> {
    let mut held = loader
        .release
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(release) = held.as_ref() {
        return Ok(release.clone());
    }
    let tell = |state: ReleaseState, name: Option<String>| {
        shared.update(|snapshot| {
            if let Some(simple) = &mut snapshot.simple {
                simple.release.state = state;
                simple.release.name = name;
            }
        })
    };
    tell(ReleaseState::Loading, None);
    let watched = Watched {
        inner: outside.fetch.as_ref(),
        failed: AtomicBool::new(false),
    };
    let result = match pinned {
        Some((pinned, written)) => open_pinned(plan, &loader.store, floor, pinned, written),
        None => fetch_new(plan, &loader.store, floor, &watched, shared),
    };
    if let Err(stop) = &result {
        let what = if watched.failed.load(Ordering::SeqCst) {
            "the release could not be downloaded"
        } else {
            "the release did not pass the check"
        };
        let note = format!("{what}: {}", stop.text);
        loader
            .notes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(note.clone());
        shared.update(|snapshot| {
            if let Some(simple) = &mut snapshot.simple {
                simple.details.push(note);
            }
        });
    }
    match &result {
        Ok(release) => {
            *held = Some(release.clone());
            tell(ReleaseState::Ready, Some(release.name.clone()));
        }
        Err(_) => tell(ReleaseState::Refused, None),
    }
    result
}

impl Core {
    pub(super) fn load_in_background(&self) -> Option<JoinHandle<()>> {
        if self.setup.plan.release_keys.is_empty() {
            return None;
        }
        self.shared.update(|snapshot| {
            if let Some(simple) = &mut snapshot.simple {
                simple.release.state = ReleaseState::Loading;
            }
        });
        let plan = self.setup.plan.clone();
        let outside = self.setup.outside.clone();
        let loader = Arc::clone(&self.loader);
        let shared = self.shared.clone();
        let pinned = self.journal.release.clone();
        let written = self.journal.written;
        let floor = self.setup.floor.clone();
        Some(std::thread::spawn(move || {
            let pinned = pinned.as_ref().map(|pinned| (pinned, written));
            let _ = load(&plan, &loader, &outside, &shared, pinned, &floor);
        }))
    }

    pub(super) fn release(&mut self) -> Outcome<Release> {
        let release = load(
            &self.setup.plan,
            &self.loader,
            &self.setup.outside,
            &self.shared,
            self.journal
                .release
                .as_ref()
                .map(|pinned| (pinned, self.journal.written)),
            &self.setup.floor,
        )?;
        if self.journal.release.is_none() {
            self.journal.release = Some(Pinned {
                name: release.name.clone(),
                serial: release.serial,
                digest: release.digest.clone(),
            });
            self.persist()?;
        }
        Ok(release)
    }

    pub(super) fn release_roles(&self) -> Vec<String> {
        let held = self
            .loader
            .release
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        held.iter()
            .flat_map(|release| release.files.iter().map(|item| item.role.clone()))
            .collect()
    }

    pub(super) fn role(&mut self, role: &str) -> Outcome<Vec<u8>> {
        let release = self.release()?;
        let changed = || {
            Stop::new(
                "E_HASH",
                format!("The file {role} of the release changed on this computer."),
            )
        };
        let data = whole(&self.store(), &release, role).map_err(|_| changed())?;
        if release
            .file(role)
            .is_none_or(|item| item.sha256 != sha(&data))
        {
            return Err(changed());
        }
        Ok(data)
    }

    pub(super) fn own(&self, path: &str) -> Outcome<Vec<u8>> {
        self.store()
            .load(path, Some(65536))
            .ok()
            .filter(|data| self.journal.files.get(path) == Some(&sha(data)))
            .ok_or_else(|| {
                Stop::new(
                    "E_HASH",
                    "A key or settings file in the session folder changed or is damaged.",
                )
            })
    }

    pub(super) fn space(&self) -> Outcome<()> {
        let root = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(
            self.store().root().as_os_str(),
        ))
        .map_err(|_| state("The session path is not valid."))?;
        let mut found: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(root.as_ptr(), &mut found) } != 0 {
            return Err(Stop::new(
                "E_DISK",
                "The free space on the disk is not known.",
            ));
        }
        #[allow(clippy::unnecessary_cast)]
        let free = (found.f_bavail as u64).saturating_mul(found.f_frsize as u64);
        if free < self.setup.free_needed {
            return Err(Stop::new(
                "E_DISK",
                "There is not enough free space on the disk of this computer.",
            ));
        }
        Ok(())
    }

    pub(super) fn again(&self) -> PlugWhy {
        if self.journal.restore.is_some() {
            PlugWhy::Restore
        } else if self.journal.phase == Phase::Read {
            PlugWhy::Connect
        } else {
            PlugWhy::Again
        }
    }

    fn now(&self) -> std::time::Instant {
        self.setup.outside.clock.now()
    }

    fn sleep(&self, time: Duration) -> Outcome<()> {
        let mut left = time;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Err(state("The program is closing."));
            }
            if left.is_zero() {
                return Ok(());
            }
            let slice = left.min(SLICE);
            self.setup.outside.clock.sleep(slice);
            left -= slice;
        }
    }

    fn countdown(&mut self, why: PlugWhy) -> Outcome<()> {
        let show = |phase, seconds| Plug {
            why,
            phase,
            seconds,
        };
        let given = std::mem::take(&mut self.given);
        self.shared.pressed.store(given, Ordering::SeqCst);
        let end = self.now() + UNPLUG_LIMIT;
        let in_time = |now| {
            if now < end {
                Ok(())
            } else {
                Err(Stop::new("E_POWER", "The power of the Echo was not cut."))
            }
        };
        let mut was_there = false;
        'cut: loop {
            self.plug(show(PlugPhase::Unplug, 0));
            loop {
                let seen = self.setup.outside.hardware.seen();
                was_there |= matches!(seen, Some(LinkKind::Serial | LinkKind::Fastboot));
                if seen == Some(LinkKind::None)
                    && (was_there || self.shared.pressed.load(Ordering::SeqCst))
                {
                    break;
                }
                in_time(self.now())?;
                self.sleep(Duration::from_millis(500))?;
            }
            if !was_there {
                self.may_have_started()?;
            }
            let mut left = OFF_SECONDS;
            while left > 0 {
                self.plug(show(PlugPhase::Wait, left));
                self.sleep(Duration::from_secs(1))?;
                match self.setup.outside.hardware.seen() {
                    Some(LinkKind::None) => left -= 1,
                    Some(_) => {
                        was_there = true;
                        self.may_have_started()?;
                        in_time(self.now())?;
                        continue 'cut;
                    }
                    None => in_time(self.now())?,
                }
            }
            return Ok(());
        }
    }

    pub(super) fn may_have_started(&mut self) -> Outcome<()> {
        if self.journal.dump == 0 || self.journal.nand_start {
            return Ok(());
        }
        self.journal.nand_start = true;
        self.persist()
    }

    pub(super) fn count_windows(&mut self, watch: &dyn Watch) -> Outcome<()> {
        match watch.windows() {
            Some(1) => Ok(()),
            Some(0) | None if self.volumes_done() => {
                self.unwatched = true;
                Ok(())
            }
            _ => self.may_have_started(),
        }
    }

    fn missed(&mut self, stop: Stop) -> Stop {
        self.journal.restart = None;
        if self.journal.dump > 0 {
            self.journal.nand_start = true;
        }
        match self.persist() {
            Ok(()) => stop,
            Err(error) => error,
        }
    }

    pub(super) fn ram_uboot_on(
        &mut self,
        mut port: Box<dyn crate::api::Port>,
    ) -> Outcome<Fastboot> {
        let data = self.role("ram-uboot")?;
        let sum = sha(&data);
        let image = RamImage::new(data, &sum)?;
        bl2usb::send(port.as_mut(), &image, &mut |_, _| {})?;
        drop(port);
        let end = self.now() + FASTBOOT_LIMIT;
        loop {
            let found = self.setup.outside.hardware.usb().and_then(|pipe| {
                let mut fastboot = Fastboot::new(pipe, self.setup.plan.clone());
                fastboot.gate().map(|_| fastboot)
            });
            match found {
                Ok(fastboot) => return Ok(fastboot),
                Err(stop) if stop.code == "E_DEVICE" => return Err(stop),
                Err(_) if self.now() < end => self.sleep(Duration::from_secs(1))?,
                Err(_) => {
                    return Err(Stop::new("E_BL2", "The Echo did not come back over USB."));
                }
            }
        }
    }

    fn boot_installer(&mut self, port: Box<dyn crate::api::Port>) -> Outcome<Hello> {
        self.work(Part::Loader, 0, 0);
        let image = BytesSource(self.role("flasher")?);
        let mut fastboot = self.ram_uboot_on(port)?;
        self.work(Part::Flasher, 0, 0);
        fastboot.boot(&image, &mut |_| {})?;
        drop(fastboot);
        let end = self.now() + SERIAL_LIMIT;
        loop {
            match self.join() {
                Ok(hello) => return Ok(hello),
                Err(stop) if stop.code == "E_TOOL" => return Err(stop),
                Err(_) if self.now() < end => self.sleep(Duration::from_secs(1))?,
                Err(_) => {
                    return Err(Stop::new("E_BL2", "The installer system did not start."));
                }
            }
        }
    }

    pub(super) fn join(&mut self) -> Outcome<Hello> {
        self.drop_link();
        let port = self.setup.outside.hardware.serial()?;
        let mut od = Od1::new(port, self.setup.plan.clone(), self.setup.tuning.clone());
        od.probe()?;
        let hello = od.start()?;
        self.boot = Some(hello.boot.clone());
        self.link = Some(od);
        Ok(hello)
    }

    pub(super) fn od(&mut self) -> Outcome<&mut Od1> {
        self.link.as_mut().ok_or_else(link_lost)
    }

    fn examine(&mut self, hello: &Hello) -> Outcome<()> {
        let device = |text: &str| Stop::new("E_DEVICE", text.to_owned());
        let ubi = self.setup.plan.device.ubi_mtd;
        let count = self.setup.plan.device.mtd_count;
        let size = self.setup.probe_bytes;
        let od = self.od()?;
        for line in ARMED {
            if !od.log_holds(line)? {
                return Err(device("The installer system did not arm its watchdog."));
            }
        }
        if od.log_holds(UNFED)? {
            return Err(device(
                "The installer system does not feed the watchdog. The Echo will restart by itself.",
            ));
        }
        let mtds = od.mtds()?;
        let flags_ok = mtds.len() == count
            && mtds.iter().all(|mtd| {
                mtd.flags
                    == if mtd.index as usize == ubi {
                        "0x400"
                    } else {
                        "0x0"
                    }
            });
        if !flags_ok {
            return Err(device(
                "The flash of this Echo is not laid out as expected.",
            ));
        }
        if hello.attached {
            return Err(Stop::new(
                "E_POWER",
                "The flash is already open. Cut the power.",
            ));
        }
        let data = BytesSource(random(size));
        let sum = plain_digest(&data)?.sha256;
        od.remove("echo")?;
        od.put("echo", &data, &mut |_| {})?;
        od.get("echo", size as u64, &sum, &mut |_| {})?;
        od.remove("echo")
    }

    pub(super) fn still_newest(&mut self) -> Outcome<()> {
        if self.journal.written {
            return Ok(());
        }
        let serial = self.release()?.serial;
        newest(&self.setup.floor, serial)
    }

    pub(super) fn record_start(&mut self, hello: &Hello) -> Outcome<()> {
        let mut next = self.journal.clone();
        if next.cold_starts.last() != Some(&hello.boot) {
            next.cold_starts.push(hello.boot.clone());
        }
        next.restart = None;
        if !next.sound() {
            return Err(Stop::new("E_POWER", "The Echo was not started anew."));
        }
        self.journal = next;
        self.unsure = false;
        self.planned = false;
        self.persist()
    }

    pub(super) fn plug_cycle(&mut self, why: PlugWhy) -> Outcome<Hello> {
        self.planned = false;
        if self.unsure && self.journal.dump > 0 {
            let same = match self.join() {
                Ok(hello) => {
                    self.settle()?;
                    self.journal.cold_starts.last() == Some(&hello.boot)
                }
                Err(_) => false,
            };
            if !same {
                self.journal.nand_start = true;
                self.persist()?;
            }
        }
        self.unsure = false;
        self.drop_link();
        let watch = self.setup.outside.hardware.watch();
        self.countdown(why)?;
        self.journal.restart = Some(Restart::Armed);
        self.persist()?;
        let show = |phase, seconds| Plug {
            why,
            phase,
            seconds,
        };
        self.plug(show(PlugPhase::Replug, ARM_LIMIT.as_secs() as u32));
        let port = match self.setup.outside.hardware.bl2(ARM_LIMIT, &self.stop) {
            Ok(port) => port,
            Err(_) => {
                return Err(self.missed(Stop::new(
                    "E_BL2",
                    "The Echo was not seen when the power came back.",
                )));
            }
        };
        self.plug(show(PlugPhase::Found, 0));
        let hello = match self.boot_installer(port).and_then(|_| {
            let (hello, _) = self.settle()?;
            self.examine(&hello)?;
            Ok(hello)
        }) {
            Ok(hello) => hello,
            Err(stop) => {
                self.drop_link();
                return Err(self.missed(stop));
            }
        };
        self.count_windows(watch.as_ref())?;
        self.record_start(&hello)?;
        self.reconcile = self.journal.written;
        Ok(hello)
    }

    pub(super) fn flasher(&mut self) -> Outcome<bool> {
        let planned = std::mem::take(&mut self.planned);
        let boot = self.boot.clone();
        if boot.as_ref() == self.journal.cold_starts.last()
            && let Some(od) = &mut self.link
            && od.hello().is_ok_and(|hello| Some(hello.boot) == boot)
        {
            return self.after_start();
        }
        match self.join() {
            Ok(_) => {
                let (hello, _) = self.settle()?;
                if self.journal.cold_starts.last() != Some(&hello.boot) {
                    if self.journal.dump > 0 && !planned {
                        self.journal.nand_start = true;
                    }
                    self.reconcile = self.journal.written;
                    self.examine(&hello)?;
                }
                self.record_start(&hello)?;
            }
            Err(stop) if stop.code == "E_TOOL" => {
                self.drop_link();
                if self.journal.dump > 0 {
                    self.journal.nand_start = true;
                    self.persist()?;
                }
                return Err(stop);
            }
            Err(_) => {
                self.drop_link();
                if self.journal.write.is_some() {
                    self.absent = true;
                    return Err(link_lost());
                }
                if self.journal.dump > 0 && !planned {
                    self.journal.nand_start = true;
                    self.persist()?;
                }
                self.unsure = false;
                self.plug_cycle(self.again())?;
            }
        }
        self.after_start()
    }

    pub(super) fn after_start(&mut self) -> Outcome<bool> {
        if self.link.is_some() {
            self.settle()?;
        }
        if !self.journal.nand_start || self.journal.dump == 0 {
            return Ok(true);
        }
        if !self.journal.written && self.journal.acceptance.is_some() {
            return self.read_again();
        }
        if !self.journal.written {
            self.new_dump(None)?;
            return Ok(false);
        }
        self.later_dump()?;
        if let Some(back) = &mut self.journal.restore {
            back.volumes_done = false;
            back.verified = false;
            self.journal.phase = Phase::Restore;
        }
        self.journal.nand_start = false;
        self.journal.recheck = true;
        self.reconcile = true;
        self.persist()?;
        Ok(true)
    }

    pub(super) fn connect(&mut self) -> Outcome<()> {
        self.release()?;
        match self.join() {
            Ok(_) => {
                self.work(Part::Flasher, 0, 0);
                let (hello, _) = self.settle()?;
                self.examine(&hello)?;
                self.record_start(&hello)?;
            }
            Err(stop) if stop.code == "E_TOOL" => return Err(stop),
            Err(_) => {
                self.plug_cycle(PlugWhy::Connect)?;
            }
        }
        self.advance(Phase::Read)
    }

    pub(super) fn cycle4(&mut self) -> Outcome<()> {
        self.drop_link();
        self.journal.restart = Some(Restart::Start);
        self.persist()?;
        self.countdown(PlugWhy::Start)?;
        self.journal.restart = None;
        self.journal.nand_start = true;
        self.advance(Phase::FirstReport)?;
        self.unarmed(PlugWhy::Start)
    }

    fn unarmed(&mut self, why: PlugWhy) -> Outcome<()> {
        self.plug(Plug {
            why,
            phase: PlugPhase::Replug,
            seconds: BOOT_GRACE.as_secs() as u32,
        });
        self.planned = false;
        self.sleep(BOOT_GRACE)?;
        self.work(Part::Starting, 0, 0);
        Ok(())
    }

    fn plain_start(&mut self) -> Outcome<()> {
        self.journal.restart = Some(Restart::Start);
        self.persist()?;
        self.countdown(PlugWhy::Again)?;
        self.journal.restart = None;
        self.persist()?;
        self.unarmed(PlugWhy::Again)
    }

    fn login(&self) -> Outcome<Login> {
        let mac = self
            .journal
            .mac
            .as_deref()
            .ok_or_else(|| state("The address of the Echo was not made yet."))?;
        Ok(Login {
            key: self.own("unit/login")?,
            host_key: self.own("unit/host.pub")?,
            names: vec![format!("{}.local", host_name(mac))],
        })
    }

    fn ask(&mut self, login: &Login) -> Outcome<Option<(String, String)>> {
        let nonce = bytes::nonce();
        let command = report_command(&nonce);
        match self.setup.outside.reach.report(login, &command)? {
            Answer::Silent => Ok(None),
            Answer::WrongKey => Err(other_key()),
            Answer::Line(line) => Ok(line.contains(REPORT_MARKER).then_some((line, nonce))),
        }
    }

    fn judged(
        &mut self,
        report: &Report,
        slot: Slot,
        trial: u8,
        reasons: &[&str],
        again: Option<&str>,
    ) -> Outcome<()> {
        let image = self.role(FIT)?;
        let size = fdt_size(&image)?.min(image.len());
        let fit = sha(&image[..size]);
        let (first, second) = (self.role("uboot_a")?, self.role("uboot_b")?);
        let (a, b) = inspect_pair(&self.setup.plan, &first, &second)?;
        let expect = Expect {
            slot,
            trial,
            seq: 2,
            reasons: reasons.iter().map(|reason| (*reason).to_owned()).collect(),
            fit: if slot == Slot::A {
                FitKind::NewA
            } else {
                FitKind::NewB
            },
            fit_required: true,
        };
        let mut boots = self.journal.cold_starts.clone();
        if let Some(seen) = &self.journal.trial {
            boots.push(seen.boot_before.clone());
            boots.extend(seen.boot_a.clone());
        }
        boots.retain(|boot| Some(boot.as_str()) != again);
        let known = Known {
            seq: Some(0),
            old_a: None,
            new_a: Some(&fit),
            new_b: Some(&fit),
            boots: &boots,
            mac: None,
            pair: Some((&a.id, &b.id)),
        };
        judge_report(report, &expect, &known).map_err(|stop| Stop::new("E_FLASHSTATE", stop.text))
    }

    fn own_address(&self, report: &Report, nonce: &str) -> Outcome<()> {
        let mac = self.journal.mac.as_deref().unwrap_or_default();
        if report.mac != mac_hash(nonce, mac) {
            return Err(Stop::new(
                "E_ADDRESS",
                "OpenDot runs, but Home Assistant will not find it.",
            ));
        }
        Ok(())
    }

    pub(super) fn first_report(&mut self) -> Outcome<()> {
        self.release()?;
        let login = self.login()?;
        if self.journal.restart == Some(Restart::Start) {
            self.plain_start()?;
        }
        self.work(Part::Starting, 0, 0);
        loop {
            let end = self.now() + FIRST_LIMIT;
            while self.now() < end {
                if let Some((line, nonce)) = self.ask(&login)? {
                    let report = parse_report(&line, &nonce)
                        .map_err(|stop| Stop::new("E_FLASHSTATE", stop.text))?;
                    self.judged(&report, Slot::B, 0, &["normal"], None)?;
                    self.own_address(&report, &nonce)?;
                    self.journal.trial = Some(Trial {
                        boot_before: report.boot,
                        ..Trial::default()
                    });
                    return self.advance(Phase::Trial);
                }
                self.sleep(POLL)?;
            }
            if self.journal.silent_again {
                break;
            }
            self.journal.silent_again = true;
            self.plain_start()?;
        }
        self.journal.result = Some(Ending {
            started: false,
            reserve: None,
        });
        self.advance(Phase::Done)
    }

    fn finish(&mut self, reserve: Reserve) -> Outcome<()> {
        self.journal.result = Some(Ending {
            started: true,
            reserve: Some(reserve),
        });
        self.advance(Phase::Done)
    }

    fn next_report(
        &mut self,
        login: &Login,
        old: &str,
        limit: Duration,
        (slot, trial, reasons): (Slot, u8, &[&str]),
    ) -> Outcome<Heard> {
        let end = self.now() + limit;
        let mut unchanged = None;
        while self.now() < end {
            if let Some((line, nonce)) = self.ask(login)? {
                let report = parse_report(&line, &nonce)
                    .map_err(|stop| Stop::new("E_FLASHSTATE", stop.text))?;
                if report.boot != old {
                    return Ok(Heard::New(report, nonce));
                }
                self.judged(&report, slot, trial, reasons, Some(old))?;
                self.own_address(&report, &nonce)?;
                unchanged = Some((report, nonce));
            }
            self.sleep(POLL)?;
        }
        Ok(match unchanged {
            Some((report, nonce)) => Heard::Unchanged(report, nonce),
            None => Heard::Nothing,
        })
    }

    fn stayed(&mut self, report: &Report, nonce: &str, again: Option<&str>) -> Outcome<()> {
        self.judged(report, Slot::B, 0, &["normal", "trial-failed"], again)?;
        self.own_address(report, nonce)?;
        self.finish(Reserve::Unknown)
    }

    pub(super) fn trial(&mut self) -> Outcome<()> {
        self.release()?;
        let login = self.login()?;
        let mut trial = self
            .journal
            .trial
            .clone()
            .ok_or_else(|| state("The first start was not reported."))?;
        self.journal.result = Some(Ending {
            started: true,
            reserve: None,
        });
        self.screen(Screen::Done);
        if !trial.sent {
            trial.sent = true;
            self.journal.trial = Some(trial.clone());
            self.persist()?;
            let command = format!(
                "[ \"$(cat /proc/sys/kernel/random/boot_id)\" = \"{}\" ] && /usr/sbin/opendot-ota-restart try-a",
                trial.boot_before
            );
            if matches!(
                self.setup.outside.reach.send(&login, &command),
                Ok(Answer::WrongKey)
            ) {
                return Err(other_key());
            }
        }
        if !trial.seen_a {
            let still = (Slot::B, 0, ["normal"].as_slice());
            match self.next_report(&login, &trial.boot_before, TRIAL_LIMIT, still)? {
                Heard::Nothing => return Err(unconfirmed()),
                Heard::Unchanged(report, nonce) => {
                    return self.stayed(&report, &nonce, Some(&trial.boot_before));
                }
                Heard::New(report, nonce) if report.slot == Slot::B => {
                    return self.stayed(&report, &nonce, None);
                }
                Heard::New(report, nonce) => {
                    self.judged(&report, Slot::A, 1, &["trial"], None)?;
                    self.own_address(&report, &nonce)?;
                    trial.seen_a = true;
                    trial.boot_a = Some(report.boot);
                    self.journal.trial = Some(trial.clone());
                    self.persist()?;
                }
            }
        }
        let old = trial.boot_a.clone().unwrap_or_default();
        let still = (Slot::A, 1, ["trial"].as_slice());
        let Heard::New(report, nonce) = self.next_report(&login, &old, RETURN_LIMIT, still)? else {
            return Err(unconfirmed());
        };
        self.judged(&report, Slot::B, 0, &["normal", "trial-failed"], None)?;
        self.own_address(&report, &nonce)?;
        trial.back_b = true;
        self.journal.trial = Some(trial);
        self.finish(Reserve::Checked)
    }
}

fn other_key() -> Stop {
    Stop::new(
        "E_KEYS",
        "A computer answered with another key than the one this program made.",
    )
}

fn unconfirmed() -> Stop {
    Stop::new(
        "E_RETURN",
        "We could not confirm that the Echo returned to its normal system. Keep the USB cable connected. Do not repeat the test.",
    )
}
