use super::{ACCESS_HINT, serial};
use crate::api::{Outcome, Stop, UsbPipe};
use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{Endpoint, Interface, MaybeFuture};
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

pub const VENDOR: u16 = 0x18d1;
pub const PRODUCT: u16 = 0x4ee0;
pub const CLASS: (u8, u8, u8) = (0xff, 0x42, 0x03);
const PACKET: usize = 512;
const PART: usize = 1 << 20;

pub struct Candidate {
    pub vendor: u16,
    pub product: u16,
    pub interfaces: Vec<(u8, u8, u8, u8)>,
}

pub fn matching_interface(candidate: &Candidate) -> Option<u8> {
    if candidate.vendor != VENDOR || candidate.product != PRODUCT {
        return None;
    }
    candidate
        .interfaces
        .iter()
        .find(|(_, class, sub, protocol)| (*class, *sub, *protocol) == CLASS)
        .map(|(number, ..)| *number)
}

pub fn pick(candidates: &[Candidate]) -> Outcome<usize> {
    let found: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| matching_interface(candidate).is_some())
        .map(|(index, _)| index)
        .collect();
    match found.as_slice() {
        [] => Err(Stop::new(
            "E_LINK",
            format!(
                "No Echo in U-Boot fastboot mode was found on USB (18d1:4ee0). Start the U-Boot of OpenDot from RAM with your own method, then try again. {ACCESS_HINT}"
            ),
        )),
        [one] => Ok(*one),
        _ => Err(Stop::new(
            "E_LINK",
            "More than one Echo in fastboot mode is connected. Unplug every other Echo and try again.",
        )),
    }
}

pub struct Pipe {
    out: Endpoint<Bulk, Out>,
    input: Endpoint<Bulk, In>,
    packet: usize,
    _interface: Interface,
}

fn stop(error: impl std::fmt::Display, what: &str) -> Stop {
    let text = error.to_string();
    let hint = if text.to_lowercase().contains("permission") {
        format!(" {ACCESS_HINT}")
    } else {
        String::new()
    };
    Stop::new("E_LINK", format!("{what}: {text}.{hint}"))
}

fn candidates(devices: &[nusb::DeviceInfo]) -> Vec<Candidate> {
    devices
        .iter()
        .map(|info| Candidate {
            vendor: info.vendor_id(),
            product: info.product_id(),
            interfaces: info
                .interfaces()
                .map(|face| {
                    (
                        face.interface_number(),
                        face.class(),
                        face.subclass(),
                        face.protocol(),
                    )
                })
                .collect(),
        })
        .collect()
}

pub fn find_in_sysfs(sys: &Path) -> io::Result<bool> {
    let mut found = false;
    for entry in fs::read_dir(sys.join("bus/usb/devices"))? {
        let entry = entry?;
        let name = entry.file_name();
        let device = name
            .as_encoded_bytes()
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'-' | b'.'));
        if !device {
            continue;
        }
        let path = entry.path();
        let read = serial::device_ids(&path)
            .and_then(|ids| ids.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData)));
        found |= serial::still_listed(&path, read)? == Some((VENDOR, PRODUCT));
    }
    Ok(found)
}

#[cfg(not(target_os = "macos"))]
pub fn is_present() -> Option<bool> {
    find_in_sysfs(&super::root().join("sys")).ok()
}

#[cfg(target_os = "macos")]
pub fn is_present() -> Option<bool> {
    let devices: Vec<nusb::DeviceInfo> = nusb::list_devices().wait().ok()?.collect();
    Some(
        candidates(&devices)
            .iter()
            .any(|candidate| matching_interface(candidate).is_some()),
    )
}

pub fn open_system() -> Outcome<Box<dyn UsbPipe>> {
    let devices: Vec<nusb::DeviceInfo> = nusb::list_devices()
        .wait()
        .map_err(|error| stop(error, "The USB devices could not be listed"))?
        .collect();
    let candidates = candidates(&devices);
    let index = pick(&candidates)?;
    let number = matching_interface(&candidates[index]).unwrap_or(0);
    let device = devices[index]
        .open()
        .wait()
        .map_err(|error| stop(error, "The Echo could not be opened"))?;
    let interface = device.claim_interface(number).wait().map_err(|error| {
        stop(
            error,
            "The fastboot interface is in use or cannot be claimed",
        )
    })?;
    let (mut address_out, mut address_in, mut packet) = (None, None, PACKET);
    if let Some(descriptor) = interface.descriptor() {
        for endpoint in descriptor.endpoints() {
            if endpoint.transfer_type() != nusb::descriptors::TransferType::Bulk {
                continue;
            }
            match endpoint.direction() {
                nusb::transfer::Direction::Out => address_out = Some(endpoint.address()),
                nusb::transfer::Direction::In => {
                    address_in = Some(endpoint.address());
                    packet = endpoint.max_packet_size().max(1);
                }
            }
        }
    }
    let (Some(address_out), Some(address_in)) = (address_out, address_in) else {
        return Err(Stop::new(
            "E_LINK",
            "The fastboot interface has no bulk endpoints.",
        ));
    };
    let out = interface
        .endpoint::<Bulk, Out>(address_out)
        .map_err(|error| stop(error, "The output endpoint could not be opened"))?;
    let input = interface
        .endpoint::<Bulk, In>(address_in)
        .map_err(|error| stop(error, "The input endpoint could not be opened"))?;
    Ok(Box::new(Pipe {
        out,
        input,
        packet,
        _interface: interface,
    }))
}

fn failure(error: TransferError) -> io::Error {
    match error {
        TransferError::Disconnected => {
            io::Error::new(io::ErrorKind::NotConnected, "the Echo was unplugged")
        }
        TransferError::Cancelled => {
            io::Error::new(io::ErrorKind::TimedOut, "the Echo did not answer in time")
        }
        other => io::Error::other(format!("USB transfer failed: {other}")),
    }
}

impl UsbPipe for Pipe {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            let done = self
                .out
                .transfer_blocking(Buffer::new(0), Duration::from_secs(10));
            return done.status.map_err(failure);
        }
        for part in data.chunks(PART) {
            let done = self
                .out
                .transfer_blocking(Buffer::from(part), Duration::from_secs(30));
            done.status.map_err(failure)?;
            if done.actual_len != part.len() {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "a USB write was cut short",
                ));
            }
        }
        Ok(())
    }

    fn receive(&mut self, length: usize, limit: Duration) -> io::Result<Vec<u8>> {
        let size = length.max(1).div_ceil(self.packet) * self.packet;
        let done = self.input.transfer_blocking(Buffer::new(size), limit);
        done.status.map_err(failure)?;
        let data = done.buffer[..done.actual_len.min(done.buffer.len())].to_vec();
        Ok(data)
    }
}
