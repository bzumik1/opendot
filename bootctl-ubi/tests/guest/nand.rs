use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use bootctl::file::VOLUME_LEB_BYTES;

pub const NODE: &str = "/dev/ubi0_11";
pub const PEBS: usize = 2027;
pub const PEB_BYTES: u64 = 262_144;
pub const PAGE: usize = 4096;
pub const CACHE: u32 = 11;

pub const VOLUMES: [(&str, u32); 17] = [
    ("uboot_a", 4),
    ("uboot_b", 4),
    ("tee1", 3),
    ("tee2", 3),
    ("idme_nand", 1),
    ("persist", 20),
    ("misc", 1),
    ("boot_a", 53),
    ("boot_b", 53),
    ("system_a", 508),
    ("system_b", 508),
    ("cache", 20),
    ("userdata", 791),
    ("mcupm_a", 2),
    ("mcupm_b", 2),
    ("scp_a", 5),
    ("scp_b", 5),
];

const UBI_IOCATT: u32 = 0x4018_6f40;
const UBI_IOCDET: u32 = 0x4004_6f41;
const UBI_IOCEBCH: u32 = 0x4004_4f02;
const UBI_IOCEBUNMAP: u32 = 0x4004_4f04;
const UBI_IOCEBISMAP: u32 = 0x8004_4f05;

#[repr(C)]
struct Attach {
    ubi_num: i32,
    mtd_num: i32,
    vid_hdr_offset: i32,
    max_beb_per1024: i16,
    disable_fm: i8,
    need_resv_pool: i8,
    padding: [i8; 8],
}

pub fn command(text: &str) -> io::Result<()> {
    fs::write("/proc/synthnand", text)
}

pub fn ctl(text: &str) {
    command(text).unwrap_or_else(|e| panic!("synthnand {text}: {e}"));
}

pub fn status(name: &str) -> i64 {
    let text = fs::read_to_string("/proc/synthnand").unwrap();
    text.lines()
        .filter_map(|l| l.split_once(' '))
        .find(|(k, _)| *k == name)
        .unwrap_or_else(|| panic!("no {name} in the driver's status"))
        .1
        .parse()
        .unwrap()
}

pub fn dead() -> bool {
    status("dead") != 0
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Op {
    pub class: String,
    pub peb: usize,
    pub page: usize,
    pub len: usize,
    pub volume: i64,
    pub lnum: i64,
}

pub fn log() -> Vec<Op> {
    let count = status("log");
    assert!(count <= 32_768, "the driver's log overflowed: {count}");
    fs::read_to_string("/proc/synthnand_log")
        .unwrap()
        .lines()
        .map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            Op {
                class: f[0].into(),
                peb: f[1].parse().unwrap(),
                page: f[2].parse().unwrap(),
                len: f[3].parse().unwrap(),
                volume: f[4].parse().unwrap(),
                lnum: f[5].parse().unwrap(),
            }
        })
        .collect()
}

pub fn wait_for(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > Duration::from_secs(20) {
            let status = fs::read_to_string("/proc/synthnand").unwrap();
            let log = log();
            let tail = &log[log.len().saturating_sub(12)..];
            panic!("waiting for {what}: {status}{tail:?}");
        }
        sleep(Duration::from_millis(1));
    }
}

pub fn settle() {
    let mut last = status("log");
    let mut quiet = 0;
    while quiet < 6 {
        sleep(Duration::from_millis(5));
        let now = status("log");
        quiet = if now == last { quiet + 1 } else { 0 };
        last = now;
    }
}

pub fn settle_if(wanted: bool) {
    if wanted {
        settle();
    }
}

fn ioctl<T>(file: &File, request: u32, arg: &T) -> io::Result<i32> {
    let r = unsafe { libc::ioctl(file.as_raw_fd(), request as _, std::ptr::from_ref(arg)) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

pub fn mtd(name: &str) -> i32 {
    for n in 0..16 {
        if let Ok(found) = fs::read_to_string(format!("/sys/class/mtd/mtd{n}/name"))
            && found.trim_end() == name
        {
            return n;
        }
    }
    panic!("no MTD device {name}");
}

pub fn attach_as(ubi_num: i32, mtd_name: &str, vid_hdr_offset: i32) -> io::Result<()> {
    let request = Attach {
        ubi_num,
        mtd_num: mtd(mtd_name),
        vid_hdr_offset,
        max_beb_per1024: 0,
        disable_fm: 0,
        need_resv_pool: 0,
        padding: [0; 8],
    };
    ioctl(&File::open("/dev/ubi_ctrl")?, UBI_IOCATT, &request).map(drop)
}

pub fn detach_from(ubi_num: i32) -> io::Result<()> {
    ioctl(&File::open("/dev/ubi_ctrl")?, UBI_IOCDET, &ubi_num).map(drop)
}

pub fn attach() {
    attach_as(0, "ubi0", 0).unwrap();
}

pub fn detach() {
    if Path::new("/sys/class/ubi/ubi0").exists() {
        detach_from(0).unwrap();
    }
}

pub fn reattach() {
    detach();
    ctl("revive");
    attach();
}

pub fn format_good() {
    ctl("format cache 11 20 1 0 1 0 -1 2048");
}

pub fn open_volume(write: bool) -> io::Result<File> {
    OpenOptions::new().read(true).write(write).open(NODE)
}

pub fn start_change(file: &File, lnum: i32, bytes: i32) -> io::Result<()> {
    let mut request = [0u8; 16];
    request[..4].copy_from_slice(&lnum.to_le_bytes());
    request[4..8].copy_from_slice(&bytes.to_le_bytes());
    request[8] = 3;
    ioctl(file, UBI_IOCEBCH, &request).map(drop)
}

pub fn unmap(lnum: i32) {
    ioctl(&open_volume(true).unwrap(), UBI_IOCEBUNMAP, &lnum).unwrap();
}

pub fn mapped(lnum: i32) -> bool {
    ioctl(&open_volume(false).unwrap(), UBI_IOCEBISMAP, &lnum).unwrap() == 1
}

pub fn read_leb(lnum: usize) -> Vec<u8> {
    let mut leb = vec![0; VOLUME_LEB_BYTES];
    open_volume(false)
        .unwrap()
        .read_exact_at(&mut leb, (lnum * VOLUME_LEB_BYTES) as u64)
        .unwrap();
    leb
}

pub fn pattern(volume: u32, leb: u32, page: u32) -> Vec<u8> {
    (0..1024u32)
        .flat_map(|i| {
            ((volume << 24) ^ (leb << 14) ^ (page << 8) ^ i)
                .wrapping_mul(2_654_435_761)
                .to_le_bytes()
        })
        .collect()
}

pub fn raw_mtd() -> File {
    File::open(format!("/dev/mtd{}ro", mtd("ubi0"))).unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vid {
    pub volume: u32,
    pub lnum: u32,
    pub sqnum: u64,
    pub copy_flag: u8,
    pub data_size: u32,
    pub data_crc: u32,
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes(b[..4].try_into().unwrap())
}

pub fn vid(raw: &File, peb: usize) -> Option<Vid> {
    let mut b = [0u8; 64];
    raw.read_exact_at(&mut b, peb as u64 * PEB_BYTES + 2048)
        .ok()?;
    (&b[..4] == b"UBI!").then(|| Vid {
        volume: be32(&b[8..]),
        lnum: be32(&b[12..]),
        sqnum: u64::from_be_bytes(b[40..48].try_into().unwrap()),
        copy_flag: b[6],
        data_size: be32(&b[20..]),
        data_crc: be32(&b[32..]),
    })
}

pub fn foreign_pebs() -> BTreeMap<usize, (u32, u32, u64)> {
    let raw = raw_mtd();
    (0..PEBS)
        .filter_map(|p| vid(&raw, p).map(|v| (p, v)))
        .filter(|(_, v)| v.volume != CACHE || v.lnum >= 2)
        .map(|(p, v)| (p, (v.volume, v.lnum, v.sqnum)))
        .collect()
}

pub fn fingerprint(map: &BTreeMap<usize, (u32, u32, u64)>) -> u32 {
    let mut bytes = Vec::new();
    for (peb, (volume, lnum, sqnum)) in map {
        bytes.extend_from_slice(&(*peb as u32).to_le_bytes());
        bytes.extend_from_slice(&volume.to_le_bytes());
        bytes.extend_from_slice(&lnum.to_le_bytes());
        bytes.extend_from_slice(&sqnum.to_le_bytes());
    }
    bootctl::crc::crc32(&bytes)
}

pub fn peb_of(lnum: u32) -> usize {
    let raw = raw_mtd();
    (0..PEBS)
        .filter_map(|p| vid(&raw, p).map(|v| (p, v)))
        .filter(|(_, v)| v.volume == CACHE && v.lnum == lnum)
        .max_by_key(|(_, v)| v.sqnum)
        .unwrap()
        .0
}

pub fn verify_other_data(every_page: bool) -> usize {
    let mut pages = 0;
    for (id, (name, lebs)) in VOLUMES.iter().enumerate() {
        let id = id as u32;
        let volume = File::open(format!("/dev/ubi0_{id}")).unwrap();
        let cache = id == CACHE;
        for leb in if cache { 2 } else { 0 }..*lebs {
            let blank = cache && (leb == 5 || leb == 19);
            for page in 0..63u32 {
                let filled = !blank && (cache || page == 0 || page == 62);
                if !filled && !every_page && !blank {
                    continue;
                }
                let mut data = vec![0; PAGE];
                let at = leb as u64 * VOLUME_LEB_BYTES as u64 + u64::from(page) * PAGE as u64;
                volume.read_exact_at(&mut data, at).unwrap();
                let want = if filled {
                    pattern(id, leb, page + 1)
                } else {
                    vec![0xff; PAGE]
                };
                assert!(data == want, "{name} LEB {leb} page {page} changed");
                pages += 1;
            }
        }
    }
    pages
}
