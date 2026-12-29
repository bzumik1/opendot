mod common;
use base64::Engine as _;
use common::{Outcome, Port};
use opendot_flasher::core::backup::{part_path, read_manifest, run_backup, verify_backup};
use opendot_flasher::core::bytes::sha;
use opendot_flasher::core::od1::{Od1, Tuning};
use opendot_flasher::core::plan::Plan;
use opendot_flasher::core::store::Store;
#[cfg(not(target_os = "linux"))]
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::VecDeque;
use std::io;
#[cfg(not(target_os = "linux"))]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(not(target_os = "linux"))]
struct Counted;

#[cfg(not(target_os = "linux"))]
static LIVE: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(target_os = "linux"))]
static PEAK: AtomicUsize = AtomicUsize::new(0);

#[cfg(not(target_os = "linux"))]
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(block, layout) }
    }
}

#[cfg(not(target_os = "linux"))]
#[global_allocator]
static COUNTED: Counted = Counted;

const PEB: u64 = 262144;
const PAGE: u64 = 4096;
const OOB: u64 = 256;

#[derive(Default)]
struct Dev {
    sizes: Vec<u64>,
    out: VecDeque<u8>,
    typed: Vec<u8>,
    chunk: Vec<u8>,
    nands: usize,
    gets: usize,
    cut_at_get: Option<usize>,
    broken: bool,
    longest: usize,
}

fn raw_chunk(mtd: u32, offset: u64, length: u64) -> Vec<u8> {
    let pages = length / PAGE;
    let mut raw = vec![0u8; (length + pages * OOB) as usize];
    for page in (0..pages).step_by(61) {
        let at = (page * (PAGE + OOB)) as usize;
        let tag =
            (u64::from(mtd) << 48) ^ (offset / PAGE + page).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        raw[at..at + 8].copy_from_slice(&tag.to_le_bytes());
    }
    raw
}

impl Dev {
    fn say(&mut self, mark: &str, text: &str) {
        let line = format!("OD1 {mark} {text}\r\n");
        self.longest = self.longest.max(line.len());
        self.out.extend(line.bytes());
    }

    fn run(&mut self, line: &str) {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.len() < 5 || words[0] != "sh" {
            return;
        }
        let mark = words[2].to_owned();
        match words[4] {
            "mtd" => {
                for (index, size) in self.sizes.clone().iter().enumerate() {
                    let last = index == self.sizes.len() - 1;
                    let (flags, name) = if last {
                        ("0x400", "ubi0")
                    } else {
                        ("0x0", "part")
                    };
                    self.say(
                        &mark,
                        &format!("MTD {index} {size} {PEB} {PAGE} {OOB} {flags} {name}"),
                    );
                }
                self.say(&mark, "OK");
            }
            "nand" => {
                self.nands += 1;
                let mtd: u32 = words[5].parse().unwrap();
                let offset: u64 = words[6].parse().unwrap();
                let length: u64 = words[7].parse().unwrap();
                self.chunk = raw_chunk(mtd, offset, length);
                if mtd == 7 && (offset / 4194304).is_multiple_of(10) {
                    self.say(&mark, &format!("ECC 0x{:08x}", offset + 4096));
                }
                let digest = sha(&self.chunk);
                let size = self.chunk.len();
                self.say(&mark, &format!("OK {size} {digest}"));
            }
            "get" => {
                self.gets += 1;
                if self.cut_at_get == Some(self.gets) {
                    self.broken = true;
                    return;
                }
                let offset: usize = words[6].parse().unwrap();
                let length: usize = words[7].parse().unwrap();
                let part = self.chunk[offset..offset + length].to_vec();
                let sum = sha(&part);
                self.say(&mark, &format!("DATA {length} {sum}"));
                let body = base64::engine::general_purpose::STANDARD.encode(&part);
                for piece in body.as_bytes().chunks(76) {
                    self.out.extend(piece);
                    self.out.extend(b"\r\n");
                }
                self.say(&mark, "OK");
            }
            "rm" => self.say(&mark, "OK"),
            other => panic!("unexpected command {other}"),
        }
    }
}

struct Wire(Arc<Mutex<Dev>>);

impl Port for Wire {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let mut dev = self.0.lock().unwrap();
        if dev.broken {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "cut"));
        }
        dev.typed.extend_from_slice(data);
        while let Some(at) = dev.typed.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = dev.typed.drain(..=at).collect();
            let line = String::from_utf8_lossy(&line).trim().to_owned();
            dev.run(&line);
        }
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8], _limit: Duration) -> io::Result<usize> {
        let mut dev = self.0.lock().unwrap();
        if dev.out.is_empty() {
            return if dev.broken {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "cut"))
            } else {
                Ok(0)
            };
        }
        let count = buffer.len().min(dev.out.len());
        let (first, second) = dev.out.as_slices();
        let head = first.len().min(count);
        buffer[..head].copy_from_slice(&first[..head]);
        buffer[head..count].copy_from_slice(&second[..count - head]);
        dev.out.drain(..count);
        Ok(count)
    }
}

fn od(dev: &Arc<Mutex<Dev>>, plan: &Arc<Plan>) -> Od1 {
    Od1::new(
        Box::new(Wire(dev.clone())),
        plan.clone(),
        Tuning {
            root: "/none".into(),
            idle: Duration::from_secs(5),
            poll: Duration::from_millis(50),
            ..Tuning::default()
        },
    )
}

#[cfg(target_os = "linux")]
fn peak_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .map(|rest| rest.trim().trim_end_matches(" kB").trim().parse().unwrap())
        .unwrap()
}

#[cfg(not(target_os = "linux"))]
fn peak_kib() -> u64 {
    (PEAK.load(Ordering::Relaxed) / 1024) as u64
}

fn start(dev: &Arc<Mutex<Dev>>) {
    let mut dev = dev.lock().unwrap();
    dev.broken = false;
    dev.cut_at_get = None;
    dev.nands = 0;
    dev.gets = 0;
    dev.out.clear();
    dev.typed.clear();
}

#[test]
fn partitions_of_more_than_4_gib_together_are_refused() {
    let plan = Arc::new(Plan::shipped());
    let folder = std::env::temp_dir().join(format!("opendot-r1-claim-{}", std::process::id()));
    let small = 4 * PEB;
    let rest = (1u64 << 32) - 7 * small;
    let refused = |mtd: usize| {
        (
            "E_DEVICE",
            format!("The flash partition mtd{mtd} is not the one this kit knows."),
        )
    };
    for (name, changes, wanted) in [
        ("exactly", vec![(7, rest)], None),
        ("over", vec![(7, rest + PEB)], Some(refused(7))),
        (
            "wrapping",
            vec![(1, 0u64.wrapping_sub(PEB))],
            Some(refused(1)),
        ),
    ] {
        let mut sizes = vec![small; 8];
        for (mtd, size) in changes {
            sizes[mtd] = size;
        }
        let dev = Arc::new(Mutex::new(Dev {
            sizes,
            cut_at_get: Some(1),
            ..Dev::default()
        }));
        let _ = std::fs::remove_dir_all(&folder);
        let store = Store::open_session(&folder.join("session")).unwrap();
        let stop = run_backup(
            &plan,
            &mut od(&dev, &plan),
            &store,
            "boot-one",
            &mut |_, _| {},
            &mut || Ok(()),
        )
        .unwrap_err();
        match wanted {
            Some(wanted) => assert_eq!((stop.code.as_str(), stop.text), wanted, "{name}"),
            None => assert_eq!(stop.code, "E_LINK", "{name}"),
        }
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_large_backup_runs_in_small_memory_resumes_and_finds_a_damaged_part() {
    let began = Instant::now();
    let plan = Arc::new(Plan::shipped());
    let mut sizes = vec![4 * PEB; 7];
    sizes.push(2000 * PEB);
    let raw: u64 = sizes.iter().map(|size| size + size / PAGE * OOB).sum();
    assert!(raw > 560_000_000 && raw < 570_000_000, "{raw}");
    let total_parts: usize = sizes
        .iter()
        .map(|size| size.div_ceil(4194304) as usize)
        .sum();
    let dev = Arc::new(Mutex::new(Dev {
        sizes,
        out: VecDeque::new(),
        typed: Vec::new(),
        chunk: Vec::new(),
        nands: 0,
        gets: 0,
        cut_at_get: None,
        broken: false,
        longest: 0,
    }));
    let folder = std::env::temp_dir().join(format!("opendot-r1-large-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let store = Store::open_session(&folder.join("session")).unwrap();

    dev.lock().unwrap().cut_at_get = Some(20);
    let mut link = od(&dev, &plan);
    let stopped: Outcome<_> = run_backup(
        &plan,
        &mut link,
        &store,
        "boot-one",
        &mut |_, _| {},
        &mut || Ok(()),
    );
    assert_eq!(stopped.unwrap_err().code, "E_LINK");
    let partial = read_manifest(&store).unwrap().unwrap();
    assert!(!partial.complete);
    assert_eq!(partial.parts.len(), 8);
    assert_eq!(
        verify_backup(&plan, &store, &mut |_, _| {})
            .unwrap_err()
            .code,
        "E_BACKUP"
    );

    start(&dev);
    let mut link = od(&dev, &plan);
    let last = Mutex::new((0u64, 0u64));
    let manifest = run_backup(
        &plan,
        &mut link,
        &store,
        "boot-one",
        &mut |done, total| *last.lock().unwrap() = (done, total),
        &mut || Ok(()),
    )
    .unwrap();
    assert!(manifest.complete);
    assert_eq!(manifest.parts.len(), total_parts);
    assert_eq!(dev.lock().unwrap().nands, total_parts - 8);
    assert_eq!(*last.lock().unwrap(), (raw, raw));
    assert!(manifest.parts.iter().any(|part| !part.ecc.is_empty()));
    assert!(dev.lock().unwrap().longest < 512);
    let sums = String::from_utf8(store.load("backup/SHA256SUMS", None).unwrap()).unwrap();
    assert_eq!(sums.lines().count(), total_parts);

    let verified = verify_backup(&plan, &store, &mut |_, _| {}).unwrap();
    assert_eq!(verified, manifest);
    let text = std::fs::read_to_string(folder.join("session/backup/manifest.json")).unwrap();
    assert!(text.ends_with("}\n") && !text.contains("\n  "));
    assert!(peak_kib() < 200 * 1024, "peak {} KiB", peak_kib());

    let damaged = folder.join("session").join(part_path(7, 63));
    let mut data = std::fs::read(&damaged).unwrap();
    data[1_000_000] ^= 1;
    std::fs::write(&damaged, data).unwrap();
    let refusal = verify_backup(&plan, &store, &mut |_, _| {}).unwrap_err();
    assert_eq!(refusal.code, "E_BACKUP");
    assert!(refusal.text.contains("mtd7/0063"), "{}", refusal.text);

    start(&dev);
    let mut link = od(&dev, &plan);
    run_backup(
        &plan,
        &mut link,
        &store,
        "boot-one",
        &mut |_, _| {},
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(dev.lock().unwrap().nands, 1);
    assert_eq!(dev.lock().unwrap().gets, 5);
    verify_backup(&plan, &store, &mut |_, _| {}).unwrap();
    assert!(peak_kib() < 200 * 1024, "peak {} KiB", peak_kib());
    let _ = std::fs::remove_dir_all(&folder);
    assert!(
        began.elapsed() < Duration::from_secs(if cfg!(target_os = "linux") { 60 } else { 180 }),
        "{:?}",
        began.elapsed()
    );
}
