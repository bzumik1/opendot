use std::{
    ffi::c_int,
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

const AF_BLUETOOTH: u16 = 31;
const SOCK_SEQPACKET: c_int = 5;
const SOCK_NONBLOCK: c_int = 0o4000;
const SOCK_CLOEXEC: c_int = 0o2000000;
const BTPROTO_L2CAP: c_int = 0;
const L2CAP_CID_ATT: u16 = 4;
const BDADDR_LE_PUBLIC: u8 = 1;
const BDADDR_LE_RANDOM: u8 = 2;
const BACKLOG: c_int = 1;
const ADDRESS_LEN: SockLen = size_of::<SockaddrL2>() as SockLen;

type SockLen = u32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SockaddrL2 {
    family: u16,
    psm: u16,
    address: [u8; 6],
    cid: u16,
    address_type: u8,
}

impl SockaddrL2 {
    fn local(address: [u8; 6]) -> io::Result<Self> {
        if address == [0; 6] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "controller address must not be zero",
            ));
        }
        Ok(SockaddrL2 {
            family: AF_BLUETOOTH,
            psm: 0,
            address,
            cid: L2CAP_CID_ATT.to_le(),
            address_type: BDADDR_LE_PUBLIC,
        })
    }

    fn validate_peer(&self, len: SockLen) -> io::Result<()> {
        let valid = len == ADDRESS_LEN
            && self.family == AF_BLUETOOTH
            && u16::from_le(self.cid) == L2CAP_CID_ATT
            && matches!(self.address_type, BDADDR_LE_PUBLIC | BDADDR_LE_RANDOM);
        if valid {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected peer address",
            ))
        }
    }
}

mod sys {
    use super::{SockLen, SockaddrL2};
    use std::ffi::c_int;

    unsafe extern "C" {
        pub fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
        pub fn bind(fd: c_int, address: *const std::ffi::c_void, len: SockLen) -> c_int;
        pub fn listen(fd: c_int, backlog: c_int) -> c_int;
        pub fn accept4(
            fd: c_int,
            address: *mut SockaddrL2,
            len: *mut SockLen,
            flags: c_int,
        ) -> c_int;
    }
}

fn check(result: c_int) -> io::Result<c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

pub struct Listener(OwnedFd);

impl Listener {
    pub(super) fn bind(address: [u8; 6]) -> io::Result<Self> {
        let local = SockaddrL2::local(address)?;
        let fd = check(unsafe {
            sys::socket(
                c_int::from(AF_BLUETOOTH),
                SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC,
                BTPROTO_L2CAP,
            )
        })?;
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        check(unsafe {
            sys::bind(
                fd.as_raw_fd(),
                std::ptr::from_ref(&local).cast(),
                ADDRESS_LEN,
            )
        })?;
        check(unsafe { sys::listen(fd.as_raw_fd(), BACKLOG) })?;
        Ok(Listener(fd))
    }

    pub(super) fn accept(&self) -> io::Result<Option<OwnedFd>> {
        let mut peer = SockaddrL2::default();
        let mut len = ADDRESS_LEN;
        let result = unsafe {
            sys::accept4(
                self.0.as_raw_fd(),
                &mut peer,
                &mut len,
                SOCK_NONBLOCK | SOCK_CLOEXEC,
            )
        };
        let fd = match check(result) {
            Ok(fd) => unsafe { OwnedFd::from_raw_fd(fd) },
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(error),
        };
        peer.validate_peer(len)?;
        Ok(Some(fd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of};

    const ADDRESS: [u8; 6] = [0x66, 0x55, 0x44, 0x33, 0x22, 0x11];

    fn peer(address_type: u8) -> SockaddrL2 {
        SockaddrL2 {
            family: AF_BLUETOOTH,
            psm: 0,
            address: ADDRESS,
            cid: L2CAP_CID_ATT.to_le(),
            address_type,
        }
    }

    #[test]
    fn layout_matches_linux_sockaddr_l2() {
        assert_eq!(size_of::<SockaddrL2>(), 14);
        assert_eq!(align_of::<SockaddrL2>(), 2);
        assert_eq!(offset_of!(SockaddrL2, family), 0);
        assert_eq!(offset_of!(SockaddrL2, psm), 2);
        assert_eq!(offset_of!(SockaddrL2, address), 4);
        assert_eq!(offset_of!(SockaddrL2, cid), 10);
        assert_eq!(offset_of!(SockaddrL2, address_type), 12);
        assert_eq!(ADDRESS_LEN, 14);
    }

    #[test]
    fn flags_match_linux() {
        assert_eq!(SOCK_NONBLOCK, 0x800);
        assert_eq!(SOCK_CLOEXEC, 0x80000);
    }

    #[test]
    fn local_address_binds_att_on_le_public() {
        let local = SockaddrL2::local(ADDRESS).unwrap();
        assert_eq!(local.family, 31);
        assert_eq!(local.psm, 0);
        assert_eq!(local.address, ADDRESS);
        assert_eq!(local.cid.to_ne_bytes(), [4, 0]);
        assert_eq!(local.address_type, 1);
    }

    #[test]
    fn zero_local_address_is_rejected() {
        let error = SockaddrL2::local([0; 6]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn non_zero_local_address_is_accepted() {
        assert!(SockaddrL2::local([0, 0, 0, 0, 0, 1]).is_ok());
    }

    #[test]
    fn le_peers_are_accepted() {
        assert!(peer(BDADDR_LE_PUBLIC).validate_peer(ADDRESS_LEN).is_ok());
        assert!(peer(BDADDR_LE_RANDOM).validate_peer(ADDRESS_LEN).is_ok());
    }

    #[test]
    fn non_le_address_types_are_rejected() {
        for address_type in [0, 3, 0xff] {
            let error = peer(address_type).validate_peer(ADDRESS_LEN).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn wrong_family_is_rejected() {
        let mut address = peer(BDADDR_LE_PUBLIC);
        address.family = 1;
        assert!(address.validate_peer(ADDRESS_LEN).is_err());
    }

    #[test]
    fn wrong_cid_is_rejected() {
        for cid in [0, 5, 0x0400, 0x40] {
            let mut address = peer(BDADDR_LE_PUBLIC);
            address.cid = u16::to_le(cid);
            assert!(address.validate_peer(ADDRESS_LEN).is_err());
        }
    }

    #[test]
    fn wrong_length_is_rejected() {
        let address = peer(BDADDR_LE_PUBLIC);
        for len in [0, 2, 13, 15, 16] {
            assert!(address.validate_peer(len).is_err());
        }
    }
}
