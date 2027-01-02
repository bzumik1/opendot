use crate::api::{Hardware, LinkKind, Outcome, Port, UsbPipe, Watch};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub mod bl2;
#[cfg(feature = "ble")]
pub mod ble;
pub mod disks;
pub mod reach;
pub mod serial;
pub mod usb;

#[cfg(not(target_os = "macos"))]
pub const ACCESS_HINT: &str = "On Linux the rule file 70-opendot-flasher.rules gives your user access to the Echo without sudo. An older version of the file that is already installed may not know this Echo, so install the file again in that case too. Run tools/opendot-flasher/install.sh --udev to see how to install it, then unplug and plug the cable again.";
#[cfg(target_os = "macos")]
pub const ACCESS_HINT: &str = "On a Mac allow the accessory if macOS asks, use a cable that carries data, plug it in without a hub, and close every other program that uses the Echo, such as adb, fastboot or a serial terminal.";

#[cfg(not(any(test, target_os = "macos")))]
fn root() -> std::path::PathBuf {
    "/".into()
}
#[cfg(all(test, not(target_os = "macos")))]
use computer::root;

pub struct SystemHardware;

fn find_window() -> std::io::Result<bool> {
    bl2::find_system().map(|found| !found.is_empty())
}

impl Hardware for SystemHardware {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        serial::open_system()
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        usb::open_system()
    }

    fn bl2(&self, limit: Duration, stop: &AtomicBool) -> Outcome<Box<dyn Port>> {
        bl2::wait(limit, stop)
    }

    fn watch(&self) -> Box<dyn Watch> {
        bl2::watch(find_window)
    }

    fn seen(&self) -> Option<LinkKind> {
        if serial::is_present()? {
            return Some(LinkKind::Serial);
        }
        Some(if usb::is_present()? {
            LinkKind::Fastboot
        } else {
            LinkKind::None
        })
    }
}

#[cfg(feature = "ble")]
pub struct BleWifi;

#[cfg(feature = "ble")]
impl crate::serve::Wifi for BleWifi {
    fn provision(&self, ssid: &str, password: &str, on_state: &mut dyn FnMut(&str)) -> Outcome<()> {
        let limits = crate::core::improv::Limits::default();
        let mut link = ble::connect(&limits, on_state)?;
        crate::core::improv::provision(&mut link, ssid, password, on_state, limits)
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod computer {
    use crate::core::plan::Plan;
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    pub const OLD: (u16, u16) = (0x0525, 0xa4a7);

    thread_local! {
        static ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    pub fn root() -> PathBuf {
        ROOT.with_borrow(Clone::clone)
            .expect("a unit test looks at a computer of its own")
    }

    pub struct Computer(PathBuf);

    impl Computer {
        pub fn new() -> Computer {
            let mut tag = [0u8; 8];
            getrandom::fill(&mut tag).unwrap();
            let name = format!("odf-computer-{:016x}", u64::from_le_bytes(tag));
            let root = std::env::temp_dir().join(name);
            for dir in ["dev", "sys/class/tty", "sys/bus/usb/devices"] {
                fs::create_dir_all(root.join(dir)).unwrap();
            }
            ROOT.set(Some(root.clone()));
            Computer(root)
        }

        pub fn with_installer() -> Computer {
            let plan = Plan::shipped();
            let id = plan.usb.installer;
            let computer = Computer::new();
            computer.plug("1-1", (id.vendor_id, id.product_id), Some(&plan.usb.serial));
            computer.tty("1-1", 0);
            computer
        }

        pub fn with_old_installer() -> Computer {
            let computer = Computer::new();
            computer.plug("1-1", OLD, None);
            computer.tty("1-1", 0);
            computer
        }

        pub fn plug(&self, bus: &str, (vendor, product): (u16, u16), serial: Option<&str>) {
            let device = self.0.join("sys/devices").join(bus);
            fs::create_dir_all(&device).unwrap();
            fs::write(device.join("idVendor"), format!("{vendor:04x}\n")).unwrap();
            fs::write(device.join("idProduct"), format!("{product:04x}\n")).unwrap();
            if let Some(serial) = serial {
                fs::write(device.join("serial"), format!("{serial}\n")).unwrap();
            }
            symlink(&device, self.0.join("sys/bus/usb/devices").join(bus)).unwrap();
        }

        pub fn tty(&self, bus: &str, number: u32) {
            let name = format!("ttyACM{number}");
            let tty = self
                .0
                .join(format!("sys/devices/{bus}/{bus}:1.0/tty/{name}"));
            fs::create_dir_all(&tty).unwrap();
            symlink(&tty, self.0.join("sys/class/tty").join(&name)).unwrap();
        }

        pub fn port(&self, number: u32) -> PathBuf {
            self.0.join(format!("dev/ttyACM{number}"))
        }

        pub fn hide(&self, list: &str) {
            fs::remove_dir_all(self.0.join("sys").join(list)).unwrap();
        }
    }

    impl Drop for Computer {
        fn drop(&mut self) {
            ROOT.set(None);
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
