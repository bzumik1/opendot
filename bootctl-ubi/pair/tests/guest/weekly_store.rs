use super::*;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

const ID: u32 = 17;
const UBI_IOCMKVOL: u32 = 0x4098_6f00;
const UBI_DYNAMIC_VOLUME: u8 = 3;

fn prepare() {
    crate::volumes::refuse_everything_but_the_lab().unwrap();
    nand::detach();
    nand::ctl("revive");
    nand::ctl("format cache 11 20 1 0 1 0 12 2048");
    nand::attach();
    assert!(!Path::new("/sys/class/ubi/ubi0_12").try_exists().unwrap());
    let dev = fs::OpenOptions::new()
        .write(true)
        .open("/dev/ubi0")
        .unwrap();
    let mut request = [0u8; 152];
    let name = b"lab_weekly";
    request[..4].copy_from_slice(&ID.to_ne_bytes());
    request[4..8].copy_from_slice(&1i32.to_ne_bytes());
    request[8..16].copy_from_slice(&(64i64 * i64::from(LEB)).to_ne_bytes());
    request[16] = UBI_DYNAMIC_VOLUME;
    request[18..20].copy_from_slice(&(name.len() as i16).to_ne_bytes());
    request[24..24 + name.len()].copy_from_slice(name);
    let result = unsafe { libc::ioctl(dev.as_raw_fd(), UBI_IOCMKVOL as _, request.as_mut_ptr()) };
    assert_eq!(
        result,
        0,
        "create schedule: {}",
        std::io::Error::last_os_error()
    );
}

fn mount(path: &Path, mode: libc::c_ulong) {
    assert_eq!(crate::volumes::attribute(ID, "name").unwrap(), "lab_weekly");
    let to = CString::new(path.as_os_str().as_bytes()).unwrap();
    let result = unsafe {
        libc::mount(
            c"ubi0:lab_weekly".as_ptr(),
            to.as_ptr(),
            c"ubifs".as_ptr(),
            mode | libc::MS_NODEV | libc::MS_NOSUID | libc::MS_NOEXEC | libc::MS_NOATIME,
            std::ptr::null(),
        )
    };
    assert_eq!(result, 0, "mount: {}", std::io::Error::last_os_error());
}

fn unmount(path: &Path) {
    let to = CString::new(path.as_os_str().as_bytes()).unwrap();
    let result = unsafe { libc::umount(to.as_ptr()) };
    assert_eq!(result, 0, "unmount: {}", std::io::Error::last_os_error());
    assert!(checkpoint(path).is_none());
}

fn service_dir(root: &Path, rig: &Rig, current: &bootctl::RunningSystem) -> std::path::PathBuf {
    fixture(current, root);
    let dir = root.join("service");
    fs::create_dir(&dir).unwrap();
    fs::write(root.join("approver"), hex(&keys().1.to_bytes())).unwrap();
    fs::copy(rig.dir.join("approved"), root.join("approved")).unwrap();
    dir
}

pub(super) fn run(old: Package, new: Package) {
    for slot in Slot::ALL {
        prepare();
        let rig = Rig::on_formatted(old, new, slot.other());
        let current = rig.power_on().running().unwrap();
        assert_eq!(current.boot().slot, slot);
        let root = Path::new("/dev/shm").join(format!("persist-{slot:?}"));
        let dir = service_dir(&root, &rig, &current);
        let mut before = Flash::scan();
        let boot = cache_copies();
        assert!(boot[0].is_some() && boot[0] == boot[1]);
        invoke(&rig, slot, &root, "unmounted");
        assert!(checkpoint(&dir).is_none());
        mount(&dir, 0);
        invoke(&rig, slot, &root, "service");
        let saved = checkpoint(&dir).unwrap();
        unmount(&dir);
        outage();
        mount(&dir, libc::MS_RDONLY);
        invoke(&rig, slot, &root, "readonly");
        assert_eq!(checkpoint(&dir).unwrap(), saved);
        unmount(&dir);
        mount(&dir, 0);
        assert_eq!(checkpoint(&dir).unwrap(), saved);
        let blocks = fit_blocks(&before);
        let bad = Slot::ALL.map(|s| {
            let block = &blocks[&(Part::Fit.id(s), 0)];
            assert_eq!(block.len(), 1);
            block[0].0 + 13
        });
        for peb in bad {
            nand::ctl(&format!("mark {peb} 1 127"));
        }
        invoke(&rig, slot, &root, "remounted");
        for peb in bad {
            nand::ctl(&format!("mark {peb} 1 0"));
        }
        assert_eq!(checkpoint(&dir).unwrap(), saved);
        unmount(&dir);
        nand::settle();
        let mut after = Flash::scan();
        for flash in [&mut before, &mut after] {
            flash.map.retain(|_, (id, _, _)| *id != ID);
        }
        assert_eq!(before.rows, after.rows);
        assert!(before.map == after.map);
        assert_eq!(cache_copies(), boot);
    }
}

const STATE: &str = "/proc/synthnand_state";
const KERNEL_BOOT: &str = "/proc/sys/kernel/random/boot_id";

fn protected() -> String {
    use sha2::{Digest, Sha256};
    let mut sha = Sha256::new();
    let flash = Flash::scan();
    for row in flash.rows {
        sha.update(row);
    }
    for (peb, (id, lnum, seq)) in flash.map {
        if id != ID {
            sha.update(peb.to_le_bytes());
            sha.update(id.to_le_bytes());
            sha.update(lnum.to_le_bytes());
            sha.update(seq.to_le_bytes());
        }
    }
    let [a, b] = cache_copies();
    assert_eq!(a, b);
    sha.update(a.unwrap());
    hex(&sha.finalize())
}

fn restart(dir: &Path, step: usize, digest: &str) -> ! {
    let (inode, bytes) = checkpoint(dir).unwrap();
    assert_eq!(bytes.len(), 72);
    assert_eq!(&bytes[..8], b"ODSCRUB2");
    let boot = fs::read_to_string(KERNEL_BOOT).unwrap();
    let state = format!("{step} {} {digest} {inode} {}", boot.trim(), hex(&bytes));
    fs::write(STATE, &state).unwrap();
    assert_eq!(fs::read_to_string(STATE).unwrap(), state);
    println!("LAB weeklyreset reset={step}");
    nand::ctl("reset");
    panic!("reset returned");
}

fn seconds(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

pub fn weekly_reset() {
    loopback();
    let old = real("old");
    let new = real("new");
    let progress = fs::read_to_string(STATE).unwrap();
    let mut fields = progress.split_whitespace();
    let step = fields
        .next()
        .map(|n| n.parse::<usize>().unwrap())
        .unwrap_or(0);
    assert!(step <= 4);
    if step != 0 {
        let slot = Slot::ALL[(step - 1) / 2];
        let attempt = step.is_multiple_of(2);
        let kernel = fs::read_to_string(KERNEL_BOOT).unwrap();
        assert_ne!(fields.next().unwrap(), kernel.trim());
        let digest = fields.next().unwrap();
        let inode = fields.next().unwrap().parse::<u64>().unwrap();
        let saved = bootctl::identity::unhex::<72>(fields.next().unwrap()).unwrap();
        assert!(fields.next().is_none());
        nand::attach();
        nand::settle();
        assert_eq!(protected(), digest);
        let rig = Rig::resumed([old, new, old], slot.other(), "/device-recovered");
        fs::write(rig.dir.join("boots"), format!("{}", 100 + step)).unwrap();
        let current = rig.power_on().running().unwrap();
        assert_eq!(current.boot().slot, slot);
        assert_eq!(*current.build(), old.identity);
        assert_ne!(&saved[40..56], current.boot_id());
        let root = Path::new("/dev/shm/recovered");
        let dir = service_dir(root, &rig, &current);
        mount(&dir, 0);
        assert_eq!(checkpoint(&dir).unwrap(), (inode, saved.to_vec()));
        let success = seconds(&saved, 16);
        assert!((1_800_000_000..1_800_000_005).contains(&success));
        assert_eq!(
            seconds(&saved, 32),
            if attempt { success + WEEK.as_secs() } else { 0 }
        );
        let phase = if attempt {
            "after-attempt"
        } else {
            "after-success"
        };
        invoke(&rig, slot, root, phase);
        let anchored = checkpoint(&dir).unwrap();
        let bytes = &anchored.1;
        assert_eq!(bytes.len(), 80);
        assert_eq!(&bytes[..8], b"ODSCRUB3");
        assert_eq!(&bytes[8..40], &saved[8..40]);
        assert_eq!(&bytes[40..56], current.boot_id());
        let elapsed = Duration::from_nanos(seconds(bytes, 68));
        assert!(elapsed >= Duration::from_secs(56) && elapsed < Duration::from_secs(65));
        let interval = if attempt {
            Duration::from_secs(3600)
        } else {
            WEEK
        };
        let deadline = Duration::from_secs(seconds(bytes, 56)) + interval - elapsed;
        let time = Some(TimeSample {
            boot_id: *current.boot_id(),
            uptime: Duration::ZERO,
            epoch_seconds: 1_900_000_000,
        });
        let fits = Plan {
            packages: if slot == Slot::A {
                [old, new]
            } else {
                [new, old]
            },
            approver: &keys().1,
            list: &rig.dir.join("approved"),
        };
        assert!(
            !poll(
                &dir,
                time,
                deadline - Duration::from_nanos(1),
                &current,
                fits,
                || panic!("early read")
            )
            .unwrap()
        );
        assert_eq!(checkpoint(&dir).unwrap(), anchored);
        assert_eq!(protected(), digest);
        println!(
            "LAB weeklyreset recovered={step} slot={slot} interval={}",
            interval.as_secs()
        );
        assert!(
            poll(&dir, time, deadline, &current, fits, || {
                if !attempt {
                    restart(&dir, step + 1, digest);
                }
                Ok(())
            })
            .unwrap()
        );
        let done = checkpoint(&dir).unwrap().1;
        assert_eq!(done.len(), 72);
        assert_eq!(seconds(&done, 16), success + WEEK.as_secs() + 3600);
        assert_eq!(seconds(&done, 32), 0);
        unmount(&dir);
        nand::settle();
        assert_eq!(protected(), digest);
        println!("LAB weeklyreset complete={slot}");
    }
    if step < 4 {
        let slot = Slot::ALL[step / 2];
        prepare();
        let rig = Rig::on_formatted(old, new, slot.other());
        let current = rig.power_on().running().unwrap();
        assert_eq!(current.boot().slot, slot);
        let root = Path::new("/dev/shm/fresh");
        let dir = service_dir(root, &rig, &current);
        let digest = protected();
        mount(&dir, 0);
        invoke(&rig, slot, root, "service");
        restart(&dir, step + 1, &digest);
    }
    println!("LAB weeklyreset ok resets=4 successes=2 attempts=2 retries=2");
}

#[path = "weekly_write.rs"]
mod weekly_write;
pub use weekly_write::weekly_write;
