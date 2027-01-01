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
pub const ACCESS_HINT: &str = "On Linux the rule file 70-opendot-flasher.rules gives your user access to the Echo without sudo. Run tools/opendot-flasher/install.sh --udev to see how to install it, then unplug and plug the cable again.";
#[cfg(target_os = "macos")]
pub const ACCESS_HINT: &str = "On a Mac allow the accessory if macOS asks, use a cable that carries data, plug it in without a hub, and close every other program that uses the Echo, such as adb, fastboot or a serial terminal.";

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
