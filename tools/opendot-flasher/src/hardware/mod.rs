use crate::api::{Hardware, Outcome, Port, UsbPipe};

#[cfg(feature = "ble")]
pub mod ble;
pub mod serial;
pub mod usb;

pub const UDEV_HINT: &str = "On Linux the rule file 70-opendot-flasher.rules gives your user access to the Echo without sudo. Run tools/opendot-flasher/install.sh --udev to see how to install it, then unplug and plug the cable again.";

pub struct SystemHardware;

impl Hardware for SystemHardware {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        serial::open_system()
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        usb::open_system()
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
