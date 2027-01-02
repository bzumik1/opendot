use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use bootctl::bl2::RESERVES;
use bootctl::confirm::VerifyingKey;
use bootctl::file::VOLUME_LEB_BYTES;
use bootctl::identity::unhex;
use bootctl::uboot_bundle::{HEADER, MAX_MANIFEST, Manifest, READY, SIGNATURE, receipt};
use bootctl::uboot_fit::SIZE;
use bootctl::uboot_ota::{self, BL2_COPIES, Flash, Guard};
use bootctl::{BootInfo, RunningSystem, Slot, Snapshot};
use sha2::{Digest, Sha256};

use crate::install::leb::{Lebs, Volume};
use crate::maintenance::Approvals;
use crate::target::{MTD_CLASS, cannoli_volume, expect};
use crate::verify::invalid;
use crate::{UbiStore, current_target, guard};

pub const GUARD_FILE: &str = "/sys/class/ubi/opendot_uboot";
const ERASE_FILE: &str = "/sys/class/ubi/opendot_uboot_reserve";
const RUNNING_FILE: &str = "/proc/device-tree/chosen/opendot,uboot-build";
const COPROCESSORS: [(&str, &str); 2] = [("scp_a", "scp_b"), ("mcupm_a", "mcupm_b")];
const BL2_SIZE: u32 = 0x4_0000;
const RESERVE_SIZE: u32 = 0xc_0000;
const RESERVE_READ: usize = 4096;
const CHARACTER_MAJOR: u32 = 90;

struct Part {
    index: u32,
    name: &'static str,
    offset: u32,
    size: u32,
}

const fn part(index: u32, name: &'static str, offset: u32, size: u32) -> Part {
    Part {
        index,
        name,
        offset,
        size,
    }
}

const BL2: [Part; BL2_COPIES] = [
    part(0, "brhgptlk_0", 0x00_0000, BL2_SIZE),
    part(2, "brhgptlk_1", 0x10_0000, BL2_SIZE),
    part(4, "brhgptlk_2", 0x20_0000, BL2_SIZE),
    part(6, "brhgptlk_3", 0x30_0000, BL2_SIZE),
];

const RESERVE: [Part; RESERVES] = [
    part(1, "reserve_0", 0x04_0000, RESERVE_SIZE),
    part(3, "reserve_1", 0x14_0000, RESERVE_SIZE),
    part(5, "reserve_2", 0x24_0000, RESERVE_SIZE),
];

impl Part {
    fn check(&self, class: &Path) -> io::Result<()> {
        let dir = class.join(format!("mtd{}", self.index));
        for (name, want) in [
            ("name", self.name.to_owned()),
            ("offset", self.offset.to_string()),
            ("size", self.size.to_string()),
            ("flags", "0x0".to_owned()),
        ] {
            expect(&dir, name, &want).map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn open(&self) -> io::Result<File> {
        self.check(Path::new(MTD_CLASS))?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(format!("/dev/mtd{}ro", self.index))?;
        let meta = file.metadata()?;
        let node = libc::makedev(CHARACTER_MAJOR, self.index * 2 + 1);
        if !meta.file_type().is_char_device() || meta.rdev() != node {
            return Err(invalid("wrong MTD node"));
        }
        Ok(file)
    }

    fn read(&self, bytes: usize) -> io::Result<Vec<u8>> {
        let mut data = vec![0; bytes];
        self.open()?.read_exact_at(&mut data, 0)?;
        Ok(data)
    }
}

pub fn supported() -> io::Result<bool> {
    fs::exists(GUARD_FILE)
}

fn guard_text() -> io::Result<String> {
    let mut text = String::new();
    File::open(GUARD_FILE)?
        .take(128)
        .read_to_string(&mut text)?;
    Ok(text)
}

fn committed_boot(boot: &BootInfo) -> bool {
    guard::install_boot(boot.trial, boot.reason) && boot.fail_count == 0 && boot.record_seq != 0
}

pub fn undecided() -> io::Result<bool> {
    if !supported()? {
        return Ok(false);
    }
    let text = guard_text()?;
    let guard = text.strip_suffix('\n').and_then(Guard::parse);
    Ok(guard.is_none_or(|guard| guard.undecided()))
}

fn running_id(raw: &[u8]) -> io::Result<[u8; 32]> {
    raw.strip_suffix(&[0])
        .and_then(|text| std::str::from_utf8(text).ok())
        .and_then(unhex)
        .ok_or_else(|| invalid("bad U-Boot build id"))
}

pub struct Loaders<'a> {
    store: &'a mut UbiStore,
    running: &'a RunningSystem,
}

impl<'a> Loaders<'a> {
    pub fn new(store: &'a mut UbiStore, running: &'a RunningSystem) -> Self {
        Loaders { store, running }
    }

    fn with<T>(
        &self,
        name: &str,
        writable: bool,
        work: impl FnOnce(&mut Volume<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        let current = || {
            if self.store.failed || current_target().map_err(io::Error::other)? != self.store.target
            {
                return Err(invalid("the UBI device changed"));
            }
            Ok(())
        };
        current()?;
        let (file, lebs) = cannoli_volume(name, self.store.target.major, writable)?;
        current()?;
        let result = work(&mut Volume { file: &file, lebs })?;
        current()?;
        Ok(result)
    }

    fn contents(&self, name: &str) -> io::Result<Vec<u8>> {
        self.with(name, false, |volume| {
            let mut data = vec![0; volume.lebs * VOLUME_LEB_BYTES];
            let lebs = data.as_chunks_mut::<VOLUME_LEB_BYTES>().0;
            for (lnum, leb) in lebs.iter_mut().enumerate() {
                volume.read(lnum, leb)?;
            }
            Ok(data)
        })
    }
}

fn loader_name(slot: Slot) -> &'static str {
    match slot {
        Slot::A => "uboot_a",
        Slot::B => "uboot_b",
    }
}

impl Flash for Loaders<'_> {
    fn guard(&mut self) -> io::Result<String> {
        guard_text()
    }

    fn running(&mut self) -> io::Result<Option<[u8; 32]>> {
        match fs::read(RUNNING_FILE) {
            Ok(raw) => running_id(&raw).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn os_committed(&mut self) -> io::Result<bool> {
        let boot = self.running.boot();
        if !committed_boot(boot) {
            return Ok(false);
        }
        let snapshot = Snapshot::load(self.store);
        Ok(snapshot.consistent() && snapshot.newest().is_some_and(|r| r.active == boot.slot))
    }

    fn loader(&mut self, slot: Slot) -> io::Result<Vec<u8>> {
        self.contents(loader_name(slot))
    }

    fn erase(&mut self, slot: Slot, leb: usize) -> io::Result<()> {
        self.with(loader_name(slot), true, |volume| {
            volume.erase(leb)?;
            if volume.mapped(leb)? {
                return Err(invalid("a loader LEB stayed mapped after its erase"));
            }
            Ok(())
        })
    }

    fn put(&mut self, slot: Slot, leb: usize, data: &[u8]) -> io::Result<()> {
        self.with(loader_name(slot), true, |volume| volume.change(leb, data))
    }

    fn misc(&mut self) -> io::Result<Vec<u8>> {
        self.contents("misc")
    }

    fn put_misc(&mut self, leb: &[u8]) -> io::Result<()> {
        self.with("misc", true, |volume| volume.change(0, leb))
    }

    fn reserve(&mut self, index: usize) -> io::Result<Vec<u8>> {
        RESERVE
            .get(index)
            .ok_or_else(|| invalid("no such reserve"))?
            .read(RESERVE_READ)
    }

    fn erase_reserves(&mut self) -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).open(ERASE_FILE)?;
        file.write_all(b"erase\n")
    }

    fn bl2(&mut self, bytes: u32) -> io::Result<[[u8; 32]; BL2_COPIES]> {
        if bytes > BL2_SIZE {
            return Err(invalid("BL2 length"));
        }
        let mut found = [[0; 32]; BL2_COPIES];
        for (hash, part) in found.iter_mut().zip(&BL2) {
            *hash = Sha256::digest(part.read(bytes as usize)?).into();
        }
        Ok(found)
    }

    fn coprocessors_match(&mut self) -> io::Result<bool> {
        for (a, b) in COPROCESSORS {
            if self.contents(a)? != self.contents(b)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

pub fn read_manifest(input: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut signed = Vec::new();
    loop {
        let at = signed.len();
        let left = (MAX_MANIFEST - at) as u64;
        input.by_ref().take(left).read_until(b'\n', &mut signed)?;
        let line = &signed[at..];
        if !line.ends_with(b"\n") {
            return Err(invalid("the U-Boot manifest is cut or too long"));
        }
        if line.starts_with(SIGNATURE.as_bytes()) {
            return Ok(signed);
        }
    }
}

pub fn receive(
    flash: &mut impl Flash,
    approver: &VerifyingKey,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> io::Result<()> {
    let signed = read_manifest(input)?;
    let manifest = Manifest::open(approver, &signed).map_err(io::Error::other)?;
    uboot_ota::ready(flash, &manifest).map_err(io::Error::other)?;
    output.write_all(READY)?;
    output.flush()?;
    let mut image = vec![0; SIZE];
    input.read_exact(&mut image)?;
    if input.read(&mut [0])? != 0 {
        return Err(invalid("trailing U-Boot data"));
    }
    crate::data::stop_before_update();
    uboot_ota::stage(flash, &manifest, &image).map_err(io::Error::other)?;
    output.write_all(receipt(&manifest.b.sha256).as_bytes())?;
    output.flush()
}

pub fn receive_any(
    store: &mut UbiStore,
    running: &RunningSystem,
    approvals: Approvals<'_>,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    let mut first = Vec::new();
    input
        .by_ref()
        .take(HEADER.len() as u64 + 1)
        .read_until(b'\n', &mut first)?;
    let bundle = first.strip_suffix(b"\n") == Some(HEADER.as_bytes());
    let mut input = first.as_slice().chain(input);
    if bundle {
        if !supported()? {
            return Err(invalid("this kernel does not support U-Boot updates"));
        }
        let mut flash = Loaders::new(store, running);
        return receive(&mut flash, approvals.approver, &mut input, &mut output);
    }
    if undecided()? {
        return Err(invalid("a U-Boot update is undecided"));
    }
    store.receive_install(running, approvals, input, output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use bootctl::identity::hex;

    use super::*;

    fn class(name: &str, part: &Part) -> std::path::PathBuf {
        let class = std::env::temp_dir().join(format!("uboot-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&class);
        let dir = class.join(format!("mtd{}", part.index));
        fs::create_dir_all(&dir).unwrap();
        for (file, value) in [
            ("name", part.name.to_owned()),
            ("offset", part.offset.to_string()),
            ("size", part.size.to_string()),
            ("flags", "0x0".to_owned()),
        ] {
            fs::write(dir.join(file), format!("{value}\n")).unwrap();
        }
        class
    }

    #[test]
    fn a_loader_update_needs_a_committed_boot_with_a_record_sequence() {
        use bootctl::BootReason;
        for reason in [
            BootReason::Normal,
            BootReason::TrialFailed,
            BootReason::TrialLoadFailed,
        ] {
            let boot = BootInfo {
                slot: Slot::A,
                reason,
                trial: false,
                fail_count: 0,
                record_seq: 1,
            };
            assert!(committed_boot(&boot), "{reason:?}");
            for refused in [
                BootInfo {
                    record_seq: 0,
                    ..boot
                },
                BootInfo {
                    fail_count: 1,
                    ..boot
                },
                BootInfo {
                    trial: true,
                    ..boot
                },
                BootInfo {
                    reason: BootReason::NoRecord,
                    ..boot
                },
            ] {
                assert!(!committed_boot(&refused), "{refused:?}");
            }
        }
    }

    #[test]
    fn the_parts_tile_the_boot_area_in_front_of_ubi() {
        let mut parts: Vec<&Part> = BL2.iter().chain(&RESERVE).collect();
        parts.sort_by_key(|part| part.index);
        let mut end = 0;
        for (index, part) in (0..).zip(parts) {
            assert_eq!((part.index, part.offset), (index, end));
            end += part.size;
        }
        assert_eq!(end, 0x34_0000);
    }

    #[test]
    fn a_part_is_read_only_under_its_exact_name_place_and_flags() {
        for part in BL2.iter().chain(&RESERVE) {
            let class = class("part", part);
            part.check(&class).unwrap();
            for (file, bad) in [
                ("name", "ubi0"),
                ("offset", "3407872"),
                ("size", "1"),
                ("flags", "0x400"),
            ] {
                let path = class.join(format!("mtd{}", part.index)).join(file);
                let good = fs::read(&path).unwrap();
                fs::write(&path, format!("{bad}\n")).unwrap();
                assert!(part.check(&class).is_err(), "{} {file}", part.name);
                fs::write(&path, good).unwrap();
            }
            fs::remove_dir_all(class).unwrap();
        }
    }

    #[test]
    fn the_running_id_is_one_hex_string() {
        let good = format!("{}\0", hex(&[0xab; 32]));
        assert_eq!(running_id(good.as_bytes()).unwrap(), [0xab; 32]);
        for bad in [
            String::new(),
            "\0".into(),
            hex(&[0xab; 32]),
            format!("{good}\0"),
            good.to_uppercase(),
            good[2..].to_owned(),
        ] {
            assert!(running_id(bad.as_bytes()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_manifest_ends_at_its_signature() {
        let text = b"one\nsignature 00\nimage";
        let mut input = &text[..];
        assert_eq!(read_manifest(&mut input).unwrap(), b"one\nsignature 00\n");
        assert_eq!(input, b"image");
        let long = [b"a\n".repeat(MAX_MANIFEST), b"signature 00\n".to_vec()].concat();
        for bad in [&b""[..], b"one\n", b"signature 00", &long] {
            assert!(read_manifest(&mut &bad[..]).is_err());
        }
    }
}
