use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bootctl::file::VOLUME_LEB_BYTES;
use bootctl::identity::{BuildIdentity, SystemId};
use bootctl::slot::Slot;
use otactl::approved::{Approved, MAX_FIT_BYTES, MAX_SYSTEM_BYTES, Package, carried};
use otactl::measure::CHUNK;
use sha2::{Digest, Sha256};

const UBI_IOCVOLUP: u32 = 0x4008_4f00;
const UBI_IOCEBISMAP: u32 = 0x8004_4f05;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    System,
    Fit,
}

impl Part {
    pub const ALL: [Part; 2] = [Part::System, Part::Fit];

    pub fn name(self) -> &'static str {
        match self {
            Part::System => "system",
            Part::Fit => "fit",
        }
    }

    pub fn lebs(self) -> u32 {
        match self {
            Part::System => 508,
            Part::Fit => 53,
        }
    }

    fn limit(self) -> u64 {
        match self {
            Part::System => MAX_SYSTEM_BYTES.into(),
            Part::Fit => MAX_FIT_BYTES.into(),
        }
    }

    pub fn id(self, slot: Slot) -> u32 {
        match (self, slot) {
            (Part::Fit, Slot::A) => 7,
            (Part::Fit, Slot::B) => 8,
            (Part::System, Slot::A) => 9,
            (Part::System, Slot::B) => 10,
        }
    }

    fn label(self, slot: Slot) -> &'static str {
        match (self, slot) {
            (Part::Fit, Slot::A) => "boot_a",
            (Part::Fit, Slot::B) => "boot_b",
            (Part::System, Slot::A) => "system_a",
            (Part::System, Slot::B) => "system_b",
        }
    }

    pub fn bytes(self, package: &Package) -> u32 {
        match self {
            Part::System => package.identity.system.bytes,
            Part::Fit => package.fit_bytes,
        }
    }
}

#[derive(Clone, Copy)]
struct Plan {
    package: Package,
    fit_is_emptied_first: bool,
    after_clear: Option<usize>,
}

static PLAN: Mutex<Option<Plan>> = Mutex::new(None);

pub fn announce(package: &Package, fit_is_emptied_first: bool) {
    *PLAN.lock().unwrap() = Some(Plan {
        package: *package,
        fit_is_emptied_first,
        after_clear: None,
    });
}

pub fn fail_read_after_clear(peb: usize) {
    let mut plan = PLAN.lock().unwrap();
    let plan = plan.as_mut().unwrap();
    assert!(plan.fit_is_emptied_first && plan.after_clear.replace(peb).is_none());
}

#[derive(Debug)]
pub struct Volumes {
    approved: PathBuf,
}

#[derive(Debug)]
pub struct Update {
    file: File,
    at: u64,
    bytes: u64,
}

pub fn refuse_everything_but_the_lab() -> io::Result<()> {
    let machine = fs::read("/proc/device-tree/compatible")?;
    if machine != b"linux,dummy-virt\0" || !Path::new("/proc/synthnand").exists() {
        return Err(io::Error::other("this is not the synthetic NAND guest"));
    }
    Ok(())
}

pub fn attribute(id: u32, name: &str) -> io::Result<String> {
    let text = fs::read_to_string(format!("/sys/class/ubi/ubi0_{id}/{name}"))?;
    Ok(text.trim_end().to_owned())
}

pub fn open_volume(slot: Slot, part: Part, write: bool) -> io::Result<File> {
    refuse_everything_but_the_lab()?;
    let id = part.id(slot);
    for (name, want) in [
        ("name", part.label(slot)),
        ("type", "dynamic"),
        ("reserved_ebs", &part.lebs().to_string()),
        ("usable_eb_size", &VOLUME_LEB_BYTES.to_string()),
        ("alignment", "1"),
    ] {
        if attribute(id, name)? != want {
            return Err(io::Error::other(format!("volume {id} has another {name}")));
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(libc::O_NOFOLLOW)
        .open(format!("/dev/ubi0_{id}"))?;
    let meta = file.metadata()?;
    let dev = format!("{}:{}", libc::major(meta.rdev()), libc::minor(meta.rdev()));
    if !meta.file_type().is_char_device() || attribute(id, "dev")? != dev {
        return Err(io::Error::other("another node"));
    }
    Ok(file)
}

pub fn start_update(file: &File, bytes: i64) -> io::Result<()> {
    refuse_everything_but_the_lab()?;
    let r = unsafe { libc::ioctl(file.as_raw_fd(), UBI_IOCVOLUP as _, &raw const bytes) };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn mapped(file: &File, lnum: u32) -> bool {
    let r = unsafe { libc::ioctl(file.as_raw_fd(), UBI_IOCEBISMAP as _, &raw const lnum) };
    assert!(r >= 0, "{}", io::Error::last_os_error());
    r == 1
}

pub fn measure(slot: Slot, part: Part, lengths: &[u32]) -> io::Result<Vec<(u32, [u8; 32])>> {
    let mut lengths = lengths.to_vec();
    lengths.sort_unstable();
    lengths.dedup();
    let mut file = open_volume(slot, part, false)?;
    let mut buffer = vec![0; CHUNK];
    let mut hash = Sha256::new();
    let mut at = 0;
    let mut found = Vec::new();
    for length in lengths {
        while at < length {
            let most = CHUNK.min((length - at) as usize);
            let n = file.read(&mut buffer[..most])?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            hash.update(&buffer[..n]);
            at += n as u32;
        }
        found.push((length, hash.clone().finalize().into()));
    }
    Ok(found)
}

pub fn tail_is_blank(slot: Slot, part: Part, bytes: u32) -> io::Result<bool> {
    let file = open_volume(slot, part, false)?;
    let leb = VOLUME_LEB_BYTES as u32;
    let used = bytes.div_ceil(leb);
    if (used..part.lebs()).any(|l| mapped(&file, l)) {
        return Ok(false);
    }
    let mut rest = vec![0; (used * leb - bytes) as usize];
    file.read_exact_at(&mut rest, bytes.into())?;
    Ok(rest.iter().all(|b| *b == 0xff))
}

impl Volumes {
    pub fn authorize_trial(
        &self,
        store: &mut bootctl::file::FileStore,
        device: &bootctl::confirm::DeviceKey,
        running: &bootctl::RunningSystem,
        order: &bootctl::Order,
        approver: &bootctl::confirm::VerifyingKey,
        list: &Path,
    ) -> io::Result<bootctl::TrialRequest> {
        let approvals = self.approvals(approver, list)?;
        store
            .ubi()
            .authorize_trial(device, running, order, approvals)
    }

    pub fn authorize_rollback(
        &self,
        store: &mut bootctl::file::FileStore,
        device: &bootctl::confirm::DeviceKey,
        running: &bootctl::RunningSystem,
        order: &bootctl::Order,
        approver: &bootctl::confirm::VerifyingKey,
        list: &Path,
    ) -> io::Result<bootctl::TrialRequest> {
        let approvals = self.approvals(approver, list)?;
        store
            .ubi()
            .authorize_rollback(device, running, order, approvals)
    }

    fn approvals<'a>(
        &self,
        approver: &'a bootctl::confirm::VerifyingKey,
        list: &'a Path,
    ) -> io::Result<bootctl_ubi::maintenance::Approvals<'a>> {
        if self.approved != list {
            return Err(io::Error::other("wrong approval path"));
        }
        Ok(bootctl_ubi::maintenance::Approvals { approver, list })
    }

    pub fn create(dir: &Path) -> io::Result<Volumes> {
        fs::create_dir(dir)?;
        Volumes::open(dir)
    }

    pub fn open(dir: &Path) -> io::Result<Volumes> {
        for slot in Slot::ALL {
            for part in Part::ALL {
                open_volume(slot, part, false)?;
            }
        }
        let home = dir.parent().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Volumes {
            approved: home.join("approved"),
        })
    }

    pub fn update(&self, slot: Slot, part: Part) -> io::Result<Update> {
        let mut plan = PLAN.lock().unwrap();
        let plan = plan.as_mut().ok_or(io::Error::other("no length"))?;
        let mut bytes = u64::from(part.bytes(&plan.package));
        if part == Part::Fit && plan.fit_is_emptied_first {
            plan.fit_is_emptied_first = false;
            bytes = 0;
        }
        if bytes
            > part
                .limit()
                .min(u64::from(part.lebs()) * VOLUME_LEB_BYTES as u64)
        {
            return Err(io::Error::other("the volume is too small"));
        }
        let file = open_volume(slot, part, true)?;
        start_update(&file, bytes as i64)?;
        Ok(Update { file, at: 0, bytes })
    }

    pub fn read_back(&self, slot: Slot) -> io::Result<Package> {
        let list = carried(&self.approved)?.ok_or(io::Error::other("no approved builds"))?;
        let approved = Approved::open(&crate::trust::approver_key().verifying_key(), &list)
            .map_err(io::Error::other)?
            .builds;
        let mut known: Vec<Package> = PLAN.lock().unwrap().iter().map(|p| p.package).collect();
        known.extend(approved.iter().map(|b| b.package));
        let read = |part: Part| {
            let lengths: Vec<u32> = known.iter().map(|p| part.bytes(p)).collect();
            measure(slot, part, &lengths)
        };
        let systems = read(Part::System)?;
        let fits = read(Part::Fit)?;
        let find =
            |list: &[(u32, [u8; 32])], bytes: u32| *list.iter().find(|(n, _)| *n == bytes).unwrap();
        let held = |p: &Package| {
            let (bytes, sha256) = find(&systems, p.identity.system.bytes);
            let (fit_bytes, fit_sha256) = find(&fits, p.fit_bytes);
            Package {
                fit_bytes,
                identity: BuildIdentity {
                    fit_sha256,
                    system: SystemId { bytes, sha256 },
                },
            }
        };
        known
            .iter()
            .map(held)
            .find(|p| approved.holds(p))
            .or_else(|| known.first().map(held))
            .ok_or(io::Error::other("no length"))
    }
}

impl Update {
    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if self.at + data.len() as u64 > self.bytes {
            return Err(io::Error::other("more than was announced"));
        }
        self.file.write_all(data)?;
        self.at += data.len() as u64;
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        if self.at != self.bytes {
            return Err(io::Error::other("less than was announced"));
        }
        self.file.sync_all()?;
        if self.bytes == 0
            && let Some(peb) = PLAN.lock().unwrap().as_mut().unwrap().after_clear.take()
        {
            crate::nand::ctl(&format!("mark {peb} 1 127"));
        }
        Ok(())
    }
}
