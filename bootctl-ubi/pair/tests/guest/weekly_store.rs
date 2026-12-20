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

pub(super) fn run(old: Package, new: Package) {
    for slot in Slot::ALL {
        prepare();
        let rig = Rig::on_formatted(old, new, slot.other());
        let current = rig.power_on().running().unwrap();
        assert_eq!(current.boot().slot, slot);
        let root = Path::new("/dev/shm").join(format!("persist-{slot:?}"));
        fixture(&current, &root);
        let dir = root.join("service");
        fs::create_dir(&dir).unwrap();
        fs::write(root.join("approver"), hex(&keys().1.to_bytes())).unwrap();
        fs::copy(rig.dir.join("approved"), root.join("approved")).unwrap();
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
