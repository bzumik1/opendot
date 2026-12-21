use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const EIO: i32 = 5;
const ENXIO: i32 = 6;
const EBUSY: i32 = 16;
const ENODEV: i32 = 19;
const ETIMEDOUT: i32 = 110;
const EREMOTEIO: i32 = 121;
const EVIOCGSW: c_ulong = (2 << 30) | (8 << 16) | ((b'E' as c_ulong) << 8) | 0x1b;
const SW_MUTE_DEVICE: u32 = 14;
const POWER_OFF: c_int = 0x4321_fedc;
const LOG_READ_ALL: c_int = 3;
const NOT_OBSERVED: i32 = -1;

unsafe extern "C" {
    fn mount(
        source: *const c_char,
        target: *const c_char,
        kind: *const c_char,
        flags: c_ulong,
        data: *const c_void,
    ) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn klogctl(kind: c_int, buf: *mut c_char, len: c_int) -> c_int;
    fn reboot(command: c_int) -> c_int;
}

type Fields = BTreeMap<String, String>;

fn fields(text: &str) -> Fields {
    text.split_whitespace()
        .filter_map(|w| w.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn kernel_log() -> String {
    let mut buf = vec![0u8; 1 << 20];
    let n = unsafe { klogctl(LOG_READ_ALL, buf.as_mut_ptr().cast(), buf.len() as c_int) };
    String::from_utf8_lossy(&buf[..n.max(0) as usize]).into_owned()
}

#[derive(Default)]
struct Report {
    checks: usize,
    failed: usize,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: impl AsRef<str>) {
        self.checks += 1;
        self.failed += usize::from(!ok);
        let word = if ok { "ok" } else { "FAIL" };
        println!("{word} {name}: {}", detail.as_ref());
    }
}

#[derive(Clone, Debug)]
struct Stats(Fields);

impl Stats {
    fn get(&self, key: &str) -> i64 {
        self.0[key].parse().unwrap_or_else(|_| panic!("{key}"))
    }

    fn since(&self, before: &Stats, key: &str) -> i64 {
        self.get(key) - before.get(key)
    }

    fn register(&self, number: usize) -> u8 {
        let at = (number - 0xf0) * 2;
        u8::from_str_radix(&self.0["regs"][at..at + 2], 16).expect("register")
    }

    fn writes(&self, before: &Stats) -> i64 {
        ["diag", "driver", "keys", "other"]
            .iter()
            .map(|o| self.since(before, &format!("{o}_writes")))
            .sum()
    }

    fn origins(&self, before: &Stats) -> String {
        ["diag", "driver", "keys", "other"]
            .iter()
            .map(|o| {
                format!(
                    "{o}:{}r/{}w",
                    self.since(before, &format!("{o}_reads")),
                    self.since(before, &format!("{o}_writes"))
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

struct Probe {
    samples: Vec<Fields>,
    summary: Fields,
    edges: usize,
    exit: i32,
}

impl Probe {
    fn all(&self, key: &str) -> Vec<&str> {
        self.samples.iter().map(|s| s[key].as_str()).collect()
    }

    fn has(&self, key: &str, prefix: &str) -> bool {
        self.all(key).iter().any(|v| v.starts_with(prefix))
    }

    fn last(&self, key: &str) -> &str {
        self.samples.last().map_or("", |s| s[key].as_str())
    }

    fn count(&self, key: &str) -> i64 {
        self.summary
            .get(key)
            .map_or(-1, |v| v.parse().unwrap_or(-1))
    }

    fn brief(&self) -> String {
        let mut runs: Vec<(String, usize)> = Vec::new();
        for s in &self.samples {
            let compare = s["compare"].split(':').next().unwrap_or_default();
            let now = format!("{}/{}/{}", s["status"], compare, s["between"]);
            match runs.last_mut() {
                Some((last, n)) if *last == now => *n += 1,
                _ => runs.push((now, 1)),
            }
        }
        let runs: Vec<String> = runs.iter().map(|(r, n)| format!("{n}x {r}")).collect();
        format!(
            "exit={} edges={} [{}]",
            self.exit,
            self.edges,
            runs.join(", ")
        )
    }
}

#[derive(Clone)]
struct Bus {
    model: String,
    ctl: PathBuf,
    dev: PathBuf,
    event: String,
    other_button: u8,
}

struct Holder(File);

impl Holder {
    fn muted(&self) -> i32 {
        let mut bits = [0u8; 8];
        if unsafe { ioctl(self.0.as_raw_fd(), EVIOCGSW, bits.as_mut_ptr()) } < 0 {
            return NOT_OBSERVED;
        }
        i32::from(bits[SW_MUTE_DEVICE as usize / 8] >> (SW_MUTE_DEVICE % 8) & 1)
    }
}

type Raw = Result<String, i32>;

impl Bus {
    fn find(number: usize) -> Bus {
        let dev = PathBuf::from(format!("/sys/bus/i2c/devices/{number}-0008"));
        let model = fs::read_to_string(dev.join("name")).expect("the CPLD is bound");
        let keys = format!("keys{number}");
        let event = fs::read_dir("/sys/class/input")
            .expect("inputs")
            .map(|e| e.expect("input"))
            .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
            .find(|e| {
                fs::canonicalize(e.path().join("device/device")).is_ok_and(|p| p.ends_with(&keys))
            })
            .expect("the gpio-keys input");
        Bus {
            other_button: if number == 0 { 1 << 3 } else { 1 << 4 },
            model: model.trim().to_string(),
            ctl: format!("/sys/bus/platform/devices/i2c@{number}/ctl").into(),
            dev,
            event: format!("/dev/input/{}", event.file_name().to_string_lossy()),
        }
    }

    fn name(&self, check: &str) -> String {
        format!("{check}[{}]", self.model)
    }

    fn ctl(&self, command: &str) {
        fs::write(&self.ctl, command).unwrap_or_else(|e| panic!("{command}: {e}"));
    }

    fn stats(&self) -> Stats {
        Stats(fields(&fs::read_to_string(&self.ctl).expect("ctl")))
    }

    fn reset(&self) {
        for command in [
            "hold none",
            "release",
            "clear-masks 0",
            "delay 0",
            "fail diag 0 0 0",
            "fail driver 0 0 0",
            "fail keys 0 0 0",
            "irq 0",
            "level 1",
        ] {
            self.ctl(command);
        }
        pause(600);
    }

    fn irq_faults(&self) -> Result<u64, i32> {
        fs::read_to_string(self.dev.join("mute_irq_faults"))
            .map_err(|e| e.raw_os_error().unwrap_or(NOT_OBSERVED))?
            .trim_end()
            .parse()
            .map_err(|_| NOT_OBSERVED)
    }

    fn read(&self) -> Raw {
        let errno = |e: std::io::Error| e.raw_os_error().unwrap_or(NOT_OBSERVED);
        let mut buf = [0u8; 256];
        let mut file = File::open(self.dev.join("mute_diag")).map_err(errno)?;
        let n = file.read(&mut buf).map_err(errno)?;
        Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
    }

    fn read_in_background(&self) -> mpsc::Receiver<(Raw, Duration)> {
        let (bus, (tx, rx)) = (self.clone(), mpsc::channel());
        std::thread::spawn(move || {
            let begin = Instant::now();
            let result = bus.read();
            let _ = tx.send((result, begin.elapsed()));
        });
        rx
    }

    fn wait_held(&self) -> bool {
        for _ in 0..100 {
            if self.stats().get("held") == 1 {
                return true;
            }
            pause(5);
        }
        false
    }

    fn hold_input(&self) -> Holder {
        Holder(File::open(&self.event).expect("input"))
    }

    fn probe(&self, samples: u32, interval_ms: u64, meanwhile: impl FnOnce()) -> Probe {
        let child = Command::new("/micprobe")
            .args(["mute", "--source", "direct", "--input", &self.event])
            .arg("--cpld")
            .arg(&self.dev)
            .args(["--samples", &samples.to_string()])
            .args(["--interval-ms", &interval_ms.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("micprobe");
        meanwhile();
        let out = child.wait_with_output().expect("micprobe");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let lines = |prefix: &str| -> Vec<Fields> {
            text.lines()
                .filter(|l| l.starts_with(prefix))
                .map(fields)
                .collect()
        };
        Probe {
            samples: lines("sample="),
            summary: lines("reads=").pop().unwrap_or_default(),
            edges: lines("edge ").len(),
            exit: out.status.code().unwrap_or(NOT_OBSERVED),
        }
    }
}

fn level(raw: &Raw) -> Option<u8> {
    fields(raw.as_ref().ok()?).get("raw")?.parse().ok()
}

fn seq(raw: &Raw) -> Option<u64> {
    fields(raw.as_ref().ok()?).get("seq")?.parse().ok()
}

fn isolation(report: &mut Report) {
    let absent = [
        "/sys/class/net",
        "/proc/net",
        "/sys/class/sound",
        "/proc/asound",
    ];
    let found: Vec<&str> = absent
        .into_iter()
        .filter(|p| fs::symlink_metadata(p).is_ok())
        .collect();
    let hostfs = fs::read_to_string("/proc/filesystems").is_ok_and(|f| f.contains("hostfs"));
    report.check(
        "isolation",
        found.is_empty() && !hostfs,
        format!("network or sound present: {found:?}, host file system: {hostfs}"),
    );
}

fn irq_meta(bus: &Bus) -> Result<[u64; 10], i32> {
    let line = fs::read_to_string(bus.dev.join("mute_irq_meta"))
        .map_err(|e| e.raw_os_error().unwrap_or(NOT_OBSERVED))?;
    let mut parts = line.trim_end().split(' ');
    assert_eq!(parts.next(), Some("v1"));
    let values = [
        "generation",
        "begin_ns",
        "end_ns",
        "valid",
        "button",
        "delta",
        "ok",
        "button_count",
        "delta_count",
        "faults",
    ]
    .map(|key| {
        let (name, value) = parts.next().unwrap().split_once('=').unwrap();
        assert_eq!(name, key);
        value.parse().unwrap()
    });
    assert_eq!(parts.next(), None);
    Ok(values)
}

fn irq_observations(bus: &Bus, report: &mut Report) {
    let path = bus.dev.join("mute_irq_meta");
    let mode = fs::metadata(&path).unwrap();
    let before = bus.stats();
    let mut prev = irq_meta(bus).unwrap();
    let after = bus.stats();
    let mut ok = mode.mode() & 0o7777 == 0o400
        && mode.uid() == 0
        && fs::write(path, "0").is_err()
        && prev[0] == 1
        && prev[2] > prev[1]
        && prev[3..] == [1, 0, 0, 1, 0, 0, 0]
        && after.writes(&before) == 0
        && ["keys_reads", "diag_reads", "driver_reads", "other_reads"]
            .iter()
            .all(|k| after.since(&before, k) == 0);
    for status in [bus.other_button, 2, 1, 3, 0] {
        let before = bus.stats();
        bus.ctl(&format!("irq {status}"));
        pause(400);
        let now = irq_meta(bus).unwrap();
        let after = bus.stats();
        let windows = after.since(&before, "opened");
        ok &= windows == if status == 0 { 1 } else { 2 }
            && after.since(&before, "driver_reads") == 3 * windows
            && after.since(&before, "driver_writes") == 2 * windows
            && now[0] == prev[0] + windows as u64
            && now[1] >= prev[2]
            && now[2] > now[1]
            && now[3..7] == [1, 0, 0, 1]
            && now[7] == prev[7] + u64::from(status & 2 != 0)
            && now[8] == prev[8] + u64::from(status & 1 != 0)
            && now[9] == 0;
        prev = now;
    }
    report.check(
        &bus.name("irq-observations"),
        ok,
        "permissions, traffic, generation, bounds and retained counts",
    );
}

fn identity(bus: &Bus, report: &mut Report) {
    let flag = bus.dev.join("mute_gpio_fault");
    let mode = fs::metadata(&flag).expect("GPIO fault flag");
    let before = bus.stats();
    let value = fs::read_to_string(&flag).expect("GPIO fault");
    let after = bus.stats();
    report.check(
        &bus.name("gpio-fault-flag"),
        mode.mode() & 0o7777 == 0o400
            && mode.uid() == 0
            && fs::write(flag, "0").is_err()
            && value == "0\n"
            && after.writes(&before) == 0
            && ["keys_reads", "diag_reads", "driver_reads", "other_reads"]
                .iter()
                .all(|k| after.since(&before, k) == 0),
        format!("initial={} {}", value.trim(), after.origins(&before)),
    );
    let counter = bus.dev.join("mute_irq_faults");
    let mode = fs::metadata(&counter).expect("fault counter");
    let before = bus.stats();
    let value = bus.irq_faults();
    let after = bus.stats();
    report.check(
        &bus.name("irq-fault-counter"),
        mode.mode() & 0o7777 == 0o400
            && mode.uid() == 0
            && fs::write(counter, "0").is_err()
            && value == Ok(0)
            && after.writes(&before) == 0
            && ["keys_reads", "diag_reads", "driver_reads", "other_reads"]
                .iter()
                .all(|k| after.since(&before, k) == 0),
        format!("initial={value:?} {}", after.origins(&before)),
    );
    let meta = fs::metadata(bus.dev.join("mute_diag")).expect("mute_diag");
    let writable = fs::write(bus.dev.join("mute_diag"), "1").is_ok();
    let s = bus.stats();
    report.check(
        &bus.name("attribute"),
        meta.mode() & 0o7777 == 0o400 && meta.uid() == 0 && !writable,
        format!(
            "mode={:o} uid={} writable={writable}",
            meta.mode() & 0o7777,
            meta.uid()
        ),
    );
    report.check(
        &bus.name("boot"),
        s.get("driver_writes") > 0 && s.get("diag_reads") == 0 && s.get("diag_writes") == 0,
        format!(
            "driver_writes={} diag_reads={} before anything read the diagnostic",
            s.get("driver_writes"),
            s.get("diag_reads")
        ),
    );
}

fn quiet_reads(bus: &Bus, report: &mut Report) {
    bus.reset();
    let before = bus.stats();
    let reads: Vec<Raw> = (0..20)
        .map(|_| {
            pause(7);
            bus.read()
        })
        .collect();
    pause(300);
    let after = bus.stats();
    let seqs: Vec<u64> = reads.iter().filter_map(seq).collect();
    let one_each = after.since(&before, "diag_mute_reads") == 20
        && after.since(&before, "diag_reads") == 20
        && seqs.len() == 20
        && seqs.windows(2).all(|w| w[1] == w[0] + 1);
    report.check(
        &bus.name("one-transfer-per-read"),
        one_each,
        format!("20 reads, {}", after.origins(&before)),
    );
    report.check(
        &bus.name("quiet-reads-write-nothing"),
        after.writes(&before) == 0 && after.0["regs"] == before.0["regs"],
        format!(
            "{} regs {} -> {}",
            after.origins(&before),
            before.0["regs"],
            after.0["regs"]
        ),
    );
}

fn follows_level(bus: &Bus, report: &mut Report) {
    bus.reset();
    let seen: Vec<Option<u8>> = [0, 1, 0, 1]
        .iter()
        .map(|l| {
            bus.ctl(&format!("silent {l}"));
            level(&bus.read())
        })
        .collect();
    report.check(
        &bus.name("reads-the-register-now"),
        seen == [Some(0), Some(1), Some(0), Some(1)],
        format!("levels 0 1 0 1 without an interrupt read as {seen:?}"),
    );
}

fn unverified_gate(bus: &Bus, report: &mut Report) {
    use micprobe::{
        frame::{Layout, Sku, UL9_CHANNELS, UL9_RATE},
        hardware::HardwareSwitch,
        mute::{Evidence, Policy},
        split::Pipeline,
    };
    bus.reset();
    let before = bus.stats();
    let mut switch = HardwareSwitch::new(bus.event.as_ref(), &bus.dev).unwrap();
    let mut revoked = 0;
    let mut silent = true;
    for sku in [Sku::Tlv320adc5140, Sku::Ak5704] {
        let mut pipeline = Pipeline::new(
            &Layout::ul9(sku),
            Policy::live(UL9_RATE, Evidence::NONE),
            true,
        )
        .unwrap();
        for _ in 0..3 {
            switch.poll_into(&mut pipeline, || revoked += 1).unwrap();
            let out = pipeline.process(&vec![vec![1 << 29; 960]; UL9_CHANNELS]);
            silent &= !pipeline.gate().is_open()
                && out
                    .voice_mics
                    .iter()
                    .chain(&out.wideband)
                    .all(|ch| !ch.is_empty() && ch.iter().all(|v| *v == 0.0));
            pause(10);
        }
    }
    let after = bus.stats();
    report.check(
        &bus.name("unverified-gate"),
        revoked == 6
            && silent
            && switch.opens() == 1
            && after.since(&before, "diag_mute_reads") == 6
            && after.writes(&before) == 0,
        format!(
            "revoked={revoked} silent={silent} {}",
            after.origins(&before)
        ),
    );
}

fn steady_and_announced(bus: &Bus, report: &mut Report) {
    bus.reset();
    let before = bus.stats();
    let p = bus.probe(6, 100, || {});
    let after = bus.stats();
    report.check(
        &bus.name("micprobe-steady-exit"),
        p.exit == 0,
        format!(
            "exit={} final_gpio={} final_irq={} {}",
            p.exit,
            p.count("gpio_fault"),
            p.count("irq_faults"),
            p.brief()
        ),
    );
    report.check(
        &bus.name("micprobe-steady-health"),
        p.all("health") == ["clear"; 6]
            && p.all("checked_raw") == ["unknown", "0", "0", "0", "0", "0"]
            && p.count("health_failures") == 0,
        format!(
            "health={:?} checked={:?} failures={}",
            p.all("health"),
            p.all("checked_raw"),
            p.count("health_failures")
        ),
    );
    report.check(
        &bus.name("micprobe-steady"),
        p.exit == 0
            && p.last("compare") == "agree"
            && after.since(&before, "diag_mute_reads") == 6
            && after.writes(&before) == 0,
        format!("{} {}", p.brief(), after.origins(&before)),
    );

    let before = bus.stats();
    let p = bus.probe(16, 100, || {
        pause(450);
        bus.ctl("level 0");
        pause(600);
        bus.ctl("level 1");
    });
    let after = bus.stats();
    report.check(
        &bus.name("micprobe-announced-edges"),
        p.exit == 0 && p.edges == 2 && p.has("between", "changed") && p.last("compare") == "agree",
        p.brief(),
    );
    report.check(
        &bus.name("writes-belong-to-the-driver"),
        after.since(&before, "driver_writes") > 0
            && after.since(&before, "driver_writes") == 2 * after.since(&before, "closed")
            && after.writes(&before) == after.since(&before, "driver_writes")
            && after.since(&before, "diag_reads") > 0,
        format!(
            "{} windows={}",
            after.origins(&before),
            after.since(&before, "closed")
        ),
    );
}

fn held_window(bus: &Bus, report: &mut Report) {
    for point in ["status", "set", "reread"] {
        bus.reset();
        bus.ctl(&format!("hold {point}"));
        bus.ctl("irq 1");
        let held = bus.wait_held();
        let before = bus.stats();
        let faults = bus.irq_faults();
        let meta = irq_meta(bus);
        let pending = bus.read_in_background();
        let answer = pending.recv_timeout(Duration::from_millis(1000));
        let after = bus.stats();
        bus.ctl("release");
        pause(400);
        let later = bus.read();
        let shown = match &answer {
            Ok((raw, took)) => format!("{raw:?} after {} us", took.as_micros()),
            Err(_) => "no answer within 1 s".to_string(),
        };
        report.check(
            &bus.name(&format!("busy-in-window-{point}")),
            held && faults == Err(EBUSY)
                && meta == Err(EBUSY)
                && matches!(&answer, Ok((Err(EBUSY), _)))
                && after.since(&before, "diag_reads") == 0
                && later.is_ok(),
            format!(
                "window held={held}, read gave {shown}, transfers={}, after the window ok={}",
                after.since(&before, "diag_reads"),
                later.is_ok()
            ),
        );
    }

    bus.reset();
    let p = bus.probe(12, 100, || {
        pause(350);
        bus.ctl("hold status");
        bus.ctl("irq 1");
        pause(400);
        bus.ctl("release");
    });
    report.check(
        &bus.name("micprobe-busy"),
        p.exit == 0
            && p.has("health", "busy")
            && p.last("health") == "clear"
            && p.count("health_failures") == 0
            && p.count("busy") > 0
            && p.count("faults") == 0
            && p.last("compare") == "agree",
        p.brief(),
    );

    bus.reset();
    bus.ctl("hold status");
    bus.ctl("irq 1");
    let held = bus.wait_held();
    let before = bus.stats();
    let input = bus.hold_input();
    let after = bus.stats();
    drop(input);
    bus.ctl("release");
    report.check(
        &bus.name("limit-gpio-keys-reads-in-window"),
        held && after.since(&before, "keys_inside") > 0,
        format!(
            "opening the input made {} reads of F1 inside the window; the lock does not cover gpio_get",
            after.since(&before, "keys_inside")
        ),
    );
}

fn held_reader(bus: &Bus, report: &mut Report) {
    bus.reset();
    bus.ctl("hold diag");
    let first = bus.read_in_background();
    let held = bus.wait_held();
    let before = bus.stats();
    let second = bus
        .read_in_background()
        .recv_timeout(Duration::from_millis(1000));
    bus.ctl("irq 1");
    pause(400);
    let during = bus.stats();
    bus.ctl("release");
    pause(400);
    let after = bus.stats();
    let first = first.recv_timeout(Duration::from_millis(1000));
    report.check(
        &bus.name("busy-for-a-second-reader"),
        held && matches!(second, Ok((Err(EBUSY), _))) && matches!(first, Ok((Ok(_), _))),
        format!(
            "second={:?} first ok={}",
            second.map(|(r, _)| r),
            matches!(first, Ok((Ok(_), _)))
        ),
    );
    report.check(
        &bus.name("window-waits-for-the-reader"),
        held && during.since(&before, "opened") == 0 && after.since(&before, "opened") > 0,
        format!(
            "windows opened during the read: {}, after it: {}",
            during.since(&before, "opened"),
            after.since(&before, "opened")
        ),
    );
}

fn edge_in_window(bus: &Bus, report: &mut Report) {
    bus.reset();
    let input = bus.hold_input();
    let was = input.muted();
    bus.ctl("hold status");
    bus.ctl(&format!("irq {}", bus.other_button));
    let held = bus.wait_held();
    let before = bus.stats();
    bus.ctl("level 0");
    bus.ctl("release");
    pause(600);
    let dropped = bus.stats().since(&before, "dropped");
    report.check(
        &bus.name("edge-inside-window-recovered"),
        held && dropped == 1 && was == 0 && input.muted() == 1,
        format!("dropped={dropped} evdev {was} -> {}", input.muted()),
    );
}

fn hammer(bus: &Bus, report: &mut Report) {
    bus.reset();
    let before = bus.stats();
    let toggler = {
        let bus = bus.clone();
        std::thread::spawn(move || {
            for i in 0..40 {
                bus.ctl(&format!("level {}", i % 2));
                pause(97);
            }
        })
    };
    let (mut ok, mut busy, mut other) = (0i64, 0i64, 0i64);
    let mut random = 0x9e37_79b9_u32;
    while !toggler.is_finished() {
        match bus.read() {
            Ok(_) => ok += 1,
            Err(EBUSY) => busy += 1,
            Err(_) => other += 1,
        }
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        std::thread::sleep(Duration::from_micros(u64::from(random % 2500)));
    }
    let _ = toggler.join();
    pause(400);
    let after = bus.stats();
    report.check(
        &bus.name("concurrent-reads"),
        other == 0
            && ok > 100
            && busy > 0
            && after.since(&before, "diag_mute_reads") == ok
            && after.since(&before, "diag_reads") == ok
            && after.since(&before, "diag_inside") == 0
            && after.since(&before, "diag_writes") == 0
            && after.since(&before, "driver_writes") == 2 * after.since(&before, "opened"),
        format!(
            "ok={ok} busy={busy} other={other} inside_window={} windows={} {}",
            after.since(&before, "diag_inside"),
            after.since(&before, "opened"),
            after.origins(&before)
        ),
    );
}

fn lost_edge(bus: &Bus, report: &mut Report, name: &str, lose: &str, command: &str) {
    bus.reset();
    let p = bus.probe(20, 200, || {
        pause(500);
        if !lose.is_empty() {
            bus.ctl(lose);
        }
        bus.ctl(command);
        pause(2000);
        bus.ctl("irq 1");
    });
    report.check(
        &bus.name(name),
        p.exit == 4
            && p.has("compare", "settling")
            && p.has("compare", "mismatch")
            && p.last("compare") == "agree"
            && p.count("faults") == 0,
        format!("{}; the last interrupt was real", p.brief()),
    );
}

fn lost_edges(bus: &Bus, report: &mut Report) {
    lost_edge(bus, report, "lost-edge-no-interrupt", "", "silent 0");
    lost_edge(
        bus,
        report,
        "lost-edge-gpio-keys-read-fails",
        "fail keys 110 0 1",
        "level 0",
    );
}

fn irq_errors(bus: &Bus, report: &mut Report) {
    for transfer in 1..=5 {
        bus.reset();
        let log = kernel_log().matches("failed to clear irq").count();
        let input = bus.hold_input();
        let prev = irq_meta(bus).unwrap();
        bus.ctl(&format!("fail driver {ETIMEDOUT} {} 1", transfer - 1));
        bus.ctl("silent 0");
        bus.ctl("irq 3");
        pause(400);
        let now = irq_meta(bus).unwrap();
        let valid = u64::from(transfer != 1);
        let stuck = bus.stats().register(0xf4) & 1;
        let logged = kernel_log().matches("failed to clear irq").count() - log;
        let before = bus.stats();
        let p = bus.probe(8, 200, || {});
        let after = bus.stats();
        report.check(
            &bus.name(&format!("window-transfer-{transfer}-fails")),
            p.exit == 4
                && now[0] == prev[0] + 1
                && now[1] >= prev[2] && now[2] >= now[1]
                && now[3..7] == [valid, valid, valid, 0]
                && now[7] == prev[7] + valid && now[8] == prev[8] + valid
                && now[9] == prev[9] + 1
                && p.last("compare").starts_with("mismatch")
                && input.muted() == 0
                && p.count("irq_faults") == transfer
                && stuck == u8::from(transfer >= 4)
                && logged == usize::from(transfer >= 2)
                && after.writes(&before) == 0
                && after.register(0xf4) & 1 == stuck,
            format!(
                "press lost, irq_faults={transfer}, clear bit left at {stuck}, kernel messages {logged}, {}",
                p.brief()
            ),
        );
    }
}

fn stuck_clear(bus: &Bus, report: &mut Report) {
    for transfer in [4, 5] {
        for masks in [0, 1] {
            bus.reset();
            let log = kernel_log().matches("failed to clear irq").count();
            let input = bus.hold_input();
            bus.ctl(&format!("clear-masks {masks}"));
            bus.ctl(&format!("fail driver {ETIMEDOUT} {} 1", 5 + transfer - 1));
            bus.ctl("level 0");
            pause(400);
            let stuck = bus.stats().register(0xf4) & 1;
            let logged = kernel_log().matches("failed to clear irq").count() - log;
            let delivered = input.muted() == 1;
            let quiet = bus.probe(8, 200, || {});
            let next = bus.probe(14, 200, || {
                pause(300);
                bus.ctl("level 1");
            });
            let healed = bus.stats().register(0xf4) & 1 == 0;
            let faults = 6 + (transfer - 4) * 2 + masks;
            let detected = stuck == 1
                && logged == 1
                && delivered
                && quiet.exit == 4
                && quiet.last("compare") == "agree"
                && quiet.count("gpio_fault") == i64::from(bus.model == "cpld45575")
                && quiet.all("health") == ["fault"; 8]
                && quiet.all("checked_raw") == ["unknown"; 8]
                && quiet.count("health_failures") == 8
                && quiet.count("irq_faults") == faults
                && next.count("irq_faults") == faults
                && next.exit == 4;
            let seen_later = if masks == 1 {
                next.last("compare").starts_with("mismatch") && !healed
            } else {
                next.last("compare") == "agree" && healed
            };
            let model = if masks == 1 { "masks" } else { "allows" };
            report.check(
                &bus.name(&format!("limit-clear-bit-stuck-{transfer}-{model}-interrupts")),
                detected && seen_later,
                format!(
                    "clear bit={stuck} irq_faults={faults} kernel messages={logged}, at rest {}; next press {}; healed={healed}",
                    quiet.brief(),
                    next.brief()
                ),
            );
        }
    }
}

fn pulses(bus: &Bus, report: &mut Report) {
    bus.reset();
    let silent = bus.probe(4, 500, || {
        pause(700);
        bus.ctl("silent 0");
        pause(100);
        bus.ctl("silent 1");
    });
    report.check(
        &bus.name("pulse-without-interrupt"),
        silent.exit == 0
            && silent.edges == 0
            && silent.count("pulses_seen") == 0
            && silent.last("between") == "pulse-not-excluded"
            && silent.summary.get("absence_of_pulses").map(String::as_str) == Some("not-proven"),
        silent.brief(),
    );

    bus.reset();
    let before = bus.stats();
    let short = bus.probe(4, 500, || {
        pause(700);
        bus.ctl("level 0");
        pause(20);
        bus.ctl("level 1");
    });
    let windows = bus.stats().since(&before, "opened");
    report.check(
        &bus.name("pulse-shorter-than-debounce"),
        short.exit == 0
            && short.edges == 0
            && windows > 0
            && short.count("pulses_seen") == 0
            && short.last("between") == "pulse-not-excluded",
        format!("{} windows={windows}", short.brief()),
    );

    bus.reset();
    let long = bus.probe(4, 1000, || {
        pause(1300);
        bus.ctl("level 0");
        pause(300);
        bus.ctl("level 1");
    });
    report.check(
        &bus.name("pulse-reported-by-evdev"),
        long.exit == 4 && long.edges == 2 && long.count("pulses_seen") == 1,
        long.brief(),
    );
}

fn transfer_errors(bus: &Bus, report: &mut Report) {
    for errno in [EIO, ENXIO, ETIMEDOUT, EREMOTEIO] {
        bus.reset();
        let before = bus.stats();
        bus.ctl(&format!("fail diag {errno} 0 1"));
        let failed = bus.read();
        let middle = bus.stats();
        let next = bus.read();
        let after = bus.stats();
        report.check(
            &bus.name(&format!("i2c-error-{errno}")),
            failed == Err(errno)
                && level(&next) == Some(1)
                && middle.since(&before, "diag_reads") == 1
                && after.writes(&before) == 0,
            format!(
                "{failed:?} after {} transfer, then level {:?}, {}",
                middle.since(&before, "diag_reads"),
                level(&next),
                after.origins(&before)
            ),
        );
    }

    bus.reset();
    let before = bus.stats();
    bus.ctl(&format!("fail diag {EBUSY} 0 1"));
    let failed = bus.read();
    let transfers = bus.stats().since(&before, "diag_reads");
    report.check(
        &bus.name("limit-bus-ebusy-looks-like-the-window"),
        failed == Err(EBUSY) && transfers == 1,
        format!("{failed:?} after {transfers} transfer"),
    );

    bus.reset();
    let p = bus.probe(12, 100, || {
        pause(350);
        bus.ctl(&format!("fail diag {ETIMEDOUT} 0 2"));
    });
    report.check(
        &bus.name("micprobe-i2c-timeout"),
        p.exit == 4
            && p.all("status")
                .iter()
                .filter(|s| **s == "read-failed:errno-110")
                .count()
                == 2
            && p.last("compare") == "agree",
        p.brief(),
    );

    bus.reset();
    bus.ctl("delay 30000");
    let p = bus.probe(3, 100, || {});
    report.check(
        &bus.name("micprobe-slow-transfer"),
        p.exit == 4 && p.all("status").iter().all(|s| *s == "too-slow"),
        p.brief(),
    );
}

fn evdev_open(bus: &Bus, report: &mut Report) {
    bus.reset();
    let input = bus.hold_input();
    bus.ctl("silent 0");
    pause(300);
    let before = bus.stats();
    let held = bus.probe(8, 200, || {});
    let after = bus.stats();
    report.check(
        &bus.name("open-with-a-holder-keeps-the-loss"),
        held.exit == 4
            && held.last("compare").starts_with("mismatch")
            && input.muted() == 0
            && after.since(&before, "keys_reads") == 0,
        format!("{} {}", held.brief(), after.origins(&before)),
    );
    drop(input);

    let before = bus.stats();
    let input = bus.hold_input();
    let after = bus.stats();
    let muted = input.muted();
    drop(input);
    report.check(
        &bus.name("first-open-restores-the-state"),
        muted == 1 && after.since(&before, "keys_mute_reads") == 1 && after.writes(&before) == 0,
        format!("evdev 0 -> {muted}, {}", after.origins(&before)),
    );

    bus.reset();
    bus.ctl("silent 0");
    pause(300);
    let hidden = bus.probe(8, 200, || {});
    report.check(
        &bus.name("micprobe-first-open-hides-the-loss"),
        hidden.exit == 0 && hidden.last("compare") == "agree" && hidden.edges == 0,
        hidden.brief(),
    );
}

fn guarded_open(bus: &Bus, report: &mut Report) {
    bus.reset();
    bus.ctl("fail keys 110 0 1");
    let log = kernel_log();
    let input = bus.hold_input();
    let messages = kernel_log();
    let errors = messages
        .strip_prefix(&log)
        .map(|d| d.matches("failed to get gpio state: -110").count());
    let flag = fs::read_to_string(bus.dev.join("mute_gpio_fault")).expect("GPIO fault");
    report.check(
        &bus.name("volume-error-is-not-mute"),
        errors == Some(1) && flag == "0\n" && input.muted() == 0,
        format!("errors={errors:?} gpio_fault={}", flag.trim()),
    );
    drop(input);
    for (name, held, fail, expected) in [
        ("guarded-first-open", false, false, 1),
        ("guarded-held-cache", true, false, 0),
        ("guarded-failed-refresh", false, true, 0),
    ] {
        bus.reset();
        let input = bus.hold_input();
        let initial = input.muted();
        let holder = held.then_some(input);
        bus.ctl("silent 0");
        pause(300);
        if fail {
            bus.ctl("fail keys 110 0 2");
        }
        let before = bus.stats();
        let log = kernel_log();
        let out = Command::new("/micprobe")
            .args(["mute", "--source", "events-once", "--input", &bus.event])
            .args(["--samples", "50", "--interval-ms", "100"])
            .stdin(Stdio::null())
            .output()
            .expect("guarded probe");
        let after = bus.stats();
        let messages = kernel_log();
        let delta = messages.strip_prefix(&log);
        let errors = delta.map(|d| d.matches("failed to get gpio state: -110").count());
        let text = String::from_utf8_lossy(&out.stdout);
        let mut lines = text.lines();
        let header = format!(
            "input={} polarity=unverified source=events-once state=kernel-cache",
            bus.event
        );
        let constant = lines.next() == Some(header.as_str())
            && (0..50).all(|n| {
                let status = if n == 0 { "verifying" } else { "polarity-unverified" };
                lines.next() == Some(format!("sample={n} readings=[Unknown] raw={expected} status={status} name=gpio-keys").as_str())
            })
            && lines.next() == Some("opens=1 failures=0")
            && lines.next().is_none();
        let fresh = level(&bus.read());
        report.check(
            &bus.name(name),
            initial == 0
                && out.status.success()
                && out.stderr.is_empty()
                && constant
                && fresh == Some(0)
                && !log.is_empty()
                && errors == Some(if fail { 2 } else { 0 })
                && after.since(&before, "keys_reads") == if held { 0 } else { 2 }
                && after.since(&before, "keys_mute_reads") == i64::from(!held)
                && after.since(&before, "diag_reads") == 0
                && after.writes(&before) == 0,
            format!(
                "exit={:?} first={:?} line={fresh:?} errors={errors:?} {}",
                out.status.code(),
                text.lines().nth(1),
                after.origins(&before),
            ),
        );
        drop(holder);
        if fail {
            let flag = fs::read_to_string(bus.dev.join("mute_gpio_fault")).expect("GPIO fault");
            report.check(
                &bus.name("gpio-fault-before-refresh"),
                flag == "1\n",
                format!("gpio_fault={}", flag.trim()),
            );
            let input = bus.hold_input();
            pause(300);
            let p = bus.probe(8, 200, || {});
            let irq = if bus.model == "cpld45575" { 0 } else { 9 };
            report.check(
                &bus.name("gpio-fault-survives-refresh"),
                input.muted() == 1
                    && p.exit == 4
                    && p.last("compare") == "agree"
                    && p.count("faults") == 0
                    && p.count("irq_faults") == irq
                    && p.all("health") == ["fault"; 8]
                    && p.all("checked_raw") == ["unknown"; 8]
                    && p.count("health_failures") == 8
                    && p.count("gpio_fault") == 1,
                format!(
                    "gpio_fault={} irq_faults={} {}",
                    p.count("gpio_fault"),
                    p.count("irq_faults"),
                    p.brief()
                ),
            );
        }
    }
}

fn wrong_input(buses: &[Bus; 2], report: &mut Report) {
    for (cpld, input) in [(0, 1), (1, 0)] {
        let mixed = Bus {
            event: buses[input].event.clone(),
            ..buses[cpld].clone()
        };
        let before = mixed.stats();
        let p = mixed.probe(3, 100, || {});
        let reads = mixed.stats().since(&before, "diag_reads");
        report.check(
            &mixed.name("input-of-the-other-cpld"),
            p.exit == 4 && reads == 0 && p.all("status").iter().all(|s| *s == "not-wired-to-input"),
            format!("{} transfers={reads}", p.brief()),
        );
    }
}

fn totals(bus: &Bus, report: &mut Report) {
    bus.reset();
    let s = bus.stats();
    let zero = [
        "diag_writes",
        "diag_inside",
        "keys_writes",
        "other_reads",
        "other_writes",
        "alien",
        "expired",
    ];
    let bad: Vec<&&str> = zero.iter().filter(|k| s.get(k) != 0).collect();
    report.check(
        &bus.name("totals"),
        bad.is_empty() && s.get("diag_reads") > 0 && s.get("driver_writes") > 0,
        format!(
            "not zero: {bad:?}; diag_reads={} diag_writes={} driver_reads={} driver_writes={} keys_reads={} keys_writes={} unknown={}",
            s.get("diag_reads"),
            s.get("diag_writes"),
            s.get("driver_reads"),
            s.get("driver_writes"),
            s.get("keys_reads"),
            s.get("keys_writes"),
            s.get("other_reads") + s.get("other_writes")
        ),
    );
}

fn kernel_health(report: &mut Report) {
    let log = kernel_log();
    let signs = [
        "WARNING",
        "BUG",
        "possible ",
        "circular",
        "inconsistent lock",
        "sleeping function",
        "unknown caller",
        "Call Trace",
    ];
    let bad: Vec<&str> = log
        .lines()
        .filter(|l| signs.iter().any(|s| l.contains(s)))
        .take(5)
        .collect();
    let locks = fs::read_to_string("/proc/lockdep_stats").unwrap_or_default();
    let active = locks
        .lines()
        .any(|l| l.split_whitespace().eq(["debug_locks:", "1"]));
    report.check(
        "kernel-log-and-lock-checking",
        bad.is_empty() && active,
        format!("lockdep active={active} warnings={bad:?}"),
    );
}

fn unbind(bus: &Bus, report: &mut Report) {
    let mut open = File::open(bus.dev.join("mute_diag")).expect("mute_diag");
    let device = bus
        .dev
        .file_name()
        .expect("name")
        .to_string_lossy()
        .into_owned();
    let unbound = fs::write("/sys/bus/i2c/drivers/amzn_cpld/unbind", device);
    let after = open.read(&mut [0u8; 256]).map_err(|e| e.raw_os_error());
    report.check(
        &bus.name("open-file-after-unbind"),
        unbound.is_ok() && after == Err(Some(ENODEV)),
        format!("{after:?}"),
    );
}

fn mount_all() {
    let kinds: [(&CStr, &str); 3] = [
        (c"proc", "/proc"),
        (c"sysfs", "/sys"),
        (c"devtmpfs", "/dev"),
    ];
    for (kind, target) in kinds {
        let target = CString::new(target).expect("path");
        let r = unsafe {
            mount(
                kind.as_ptr(),
                target.as_ptr(),
                kind.as_ptr(),
                0,
                std::ptr::null(),
            )
        };
        assert_eq!(r, 0, "mount {kind:?}");
    }
}

fn run(report: &mut Report) {
    isolation(report);
    let buses = [Bus::find(0), Bus::find(1)];
    for bus in &buses {
        for test in [
            identity,
            irq_observations,
            quiet_reads,
            follows_level,
            steady_and_announced,
            unverified_gate,
            held_window,
            held_reader,
            edge_in_window,
            hammer,
            pulses,
            transfer_errors,
            evdev_open,
        ] {
            test(bus, report);
        }
        if bus.model == "cpld45575" {
            guarded_open(bus, report);
            lost_edges(bus, report);
            irq_errors(bus, report);
            stuck_clear(bus, report);
        } else {
            irq_errors(bus, report);
            stuck_clear(bus, report);
            guarded_open(bus, report);
            lost_edges(bus, report);
        }
        totals(bus, report);
    }
    wrong_input(&buses, report);
    kernel_health(report);
    for bus in &buses {
        unbind(bus, report);
    }
}

fn main() {
    mount_all();
    pause(1000);
    let mut report = Report::default();
    let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut report)));
    if finished.is_err() {
        report.check("guest", false, "the test program panicked");
    }
    println!("result: {} checks, {} failed", report.checks, report.failed);
    let _ = std::io::stdout().flush();
    pause(100);
    unsafe { reboot(POWER_OFF) };
}
