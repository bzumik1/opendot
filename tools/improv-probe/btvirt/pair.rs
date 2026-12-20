use super::{advertising, mgmt, settings};
use crate::{Unused, at, descriptors};
use opendot_peripherals::{
    improv::Session,
    improv::radio::{Radio, controllers},
    input::{Action, Button, Event},
};
use std::{
    collections::VecDeque,
    ffi::{c_int, c_short},
    fs,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    time::{Duration, Instant},
};

const AF_BLUETOOTH: u16 = 31;
const SOCK_RAW: c_int = 3;
const SOCK_NONBLOCK: c_int = 0o4000;
const SOCK_CLOEXEC: c_int = 0o2000000;
const BTPROTO_HCI: c_int = 1;
const HCI_DEV_NONE: u16 = 0xffff;
const HCI_CHANNEL_CONTROL: u16 = 3;
const MSG_DONTWAIT: c_int = 0x40;
const MSG_NOSIGNAL: c_int = 0x4000;
const POLLIN: c_short = 0x1;

const HEADER_LEN: usize = 6;
const COMPLETE: u16 = 0x0001;
const STATUS: u16 = 0x0002;
const DEVICE_FOUND: u16 = 0x0012;
const READ_INFO: u16 = 4;
const SET_POWERED: u16 = 5;
const START_DISCOVERY: u16 = 0x23;
const STOP_DISCOVERY: u16 = 0x24;
const LE_ADDRESSES: u8 = 0x06;
const LE: u32 = 1 << 9;
const FOUND_LEN: usize = 14;

const IMPROV_UUID: [u8; 16] = [
    0x00, 0x80, 0x26, 0x78, 0x74, 0x27, 0x63, 0x46, 0x72, 0x22, 0x28, 0x62, 0x68, 0x77, 0x46, 0x00,
];
const IMPROV_SERVICE_DATA: [u8; 2] = [0x77, 0x46];
const LAB_ADDRESSES: [[u8; 6]; 2] = [[0, 0, 0, 1, 0xaa, 0], [1, 0, 1, 1, 0xaa, 0]];
const REPLY: Duration = Duration::from_secs(2);
const OBSERVE: Duration = Duration::from_secs(8);
const SILENCE: Duration = Duration::from_secs(3);

mod gatt;

mod sys {
    use std::ffi::{c_int, c_short, c_ulong, c_void};

    #[repr(C)]
    pub struct PollFd {
        pub fd: c_int,
        pub events: c_short,
        pub revents: c_short,
    }

    unsafe extern "C" {
        pub fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
        pub fn bind(fd: c_int, address: *const c_void, len: u32) -> c_int;
        pub fn send(fd: c_int, data: *const u8, len: usize, flags: c_int) -> isize;
        pub fn recv(fd: c_int, data: *mut u8, len: usize, flags: c_int) -> isize;
        pub fn poll(fds: *mut PollFd, count: c_ulong, timeout: c_int) -> c_int;
    }
}

struct Frame {
    code: u16,
    index: u16,
    params: Vec<u8>,
}

struct Monitor {
    fd: OwnedFd,
    queue: VecDeque<Frame>,
}

impl Monitor {
    fn open() -> Self {
        let fd = unsafe {
            sys::socket(
                AF_BLUETOOTH.into(),
                SOCK_RAW | SOCK_NONBLOCK | SOCK_CLOEXEC,
                BTPROTO_HCI,
            )
        };
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let address = [AF_BLUETOOTH, HCI_DEV_NONE, HCI_CHANNEL_CONTROL];
        let bound = unsafe {
            sys::bind(
                fd.as_raw_fd(),
                address.as_ptr().cast(),
                size_of_val(&address) as u32,
            )
        };
        assert_eq!(bound, 0, "{}", std::io::Error::last_os_error());
        Self {
            fd,
            queue: VecDeque::new(),
        }
    }

    fn receive(&self, deadline: Instant) -> Option<Frame> {
        let mut buffer = vec![0; HEADER_LEN + usize::from(u16::MAX) + 1];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let mut fd = sys::PollFd {
                fd: self.fd.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            };
            let timeout = remaining.as_millis().clamp(1, c_int::MAX as u128) as c_int;
            if unsafe { sys::poll(&mut fd, 1, timeout) } <= 0 {
                continue;
            }
            let n = unsafe { sys::recv(fd.fd, buffer.as_mut_ptr(), buffer.len(), MSG_DONTWAIT) };
            if n < 0 {
                let error = std::io::Error::last_os_error();
                assert!(
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ),
                    "{error}"
                );
                continue;
            }
            let frame = &buffer[..n as usize];
            assert!(frame.len() >= HEADER_LEN, "short mgmt frame");
            let params = &frame[HEADER_LEN..];
            assert_eq!(
                params.len(),
                usize::from(u16::from_le_bytes([frame[4], frame[5]]))
            );
            return Some(Frame {
                code: u16::from_le_bytes([frame[0], frame[1]]),
                index: u16::from_le_bytes([frame[2], frame[3]]),
                params: params.to_vec(),
            });
        }
    }

    fn event(&mut self, deadline: Instant) -> Option<Frame> {
        self.queue.pop_front().or_else(|| self.receive(deadline))
    }

    fn command(&mut self, index: u16, opcode: u16, payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&opcode.to_le_bytes());
        frame.extend_from_slice(&index.to_le_bytes());
        frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        frame.extend_from_slice(payload);
        let sent = unsafe {
            sys::send(
                self.fd.as_raw_fd(),
                frame.as_ptr(),
                frame.len(),
                MSG_DONTWAIT | MSG_NOSIGNAL,
            )
        };
        assert_eq!(sent, frame.len() as isize);
        let deadline = Instant::now() + REPLY;
        loop {
            let frame = self.receive(deadline).expect("mgmt reply timed out");
            let answered = matches!(frame.code, COMPLETE | STATUS)
                && frame.index == index
                && frame.params.starts_with(&opcode.to_le_bytes());
            if !answered {
                self.queue.push_back(frame);
                continue;
            }
            assert!(frame.params.len() >= 3, "short mgmt reply");
            assert_eq!(
                frame.params[2], 0,
                "mgmt status for opcode {opcode:#06x} on index {index}"
            );
            return frame.params[3..].to_vec();
        }
    }
}

#[derive(Debug, Default)]
struct Seen {
    uuid: bool,
    name: bool,
    state: Option<u8>,
}

impl Seen {
    fn absorb(&mut self, mut eir: &[u8]) {
        while let [len, rest @ ..] = eir
            && *len != 0
        {
            let len = usize::from(*len);
            assert!(rest.len() >= len, "truncated advertising data");
            let (field, tail) = rest.split_at(len);
            let (kind, data) = (field[0], &field[1..]);
            match kind {
                0x07 => self.uuid |= data == IMPROV_UUID,
                0x09 => self.name |= data == b"OpenDot",
                0x16 if data.starts_with(&IMPROV_SERVICE_DATA) => {
                    assert_eq!(data.len(), 8);
                    assert_eq!(data[3..], [0; 5]);
                    self.state = Some(data[2]);
                }
                _ => {}
            }
            eir = tail;
        }
    }

    fn matches(&self, state: u8) -> bool {
        self.uuid && self.name && self.state == Some(state)
    }
}

fn found(frame: &Frame, peer: u16) -> Option<([u8; 6], &[u8])> {
    if frame.code != DEVICE_FOUND || frame.index != peer {
        return None;
    }
    let params = &frame.params;
    assert!(params.len() >= FOUND_LEN);
    let length = usize::from(u16::from_le_bytes([params[12], params[13]]));
    assert_eq!(params.len(), FOUND_LEN + length);
    Some((params[..6].try_into().unwrap(), &params[FOUND_LEN..]))
}

fn observe(monitor: &mut Monitor, peer: u16, address: [u8; 6], state: u8) {
    monitor.queue.clear();
    monitor.command(peer, START_DISCOVERY, &[LE_ADDRESSES]);
    let deadline = Instant::now() + OBSERVE;
    let mut seen = Seen::default();
    while let Some(frame) = monitor.event(deadline) {
        let Some((source, eir)) = found(&frame, peer) else {
            continue;
        };
        assert_eq!(source, address, "advertiser outside the lab");
        seen.absorb(eir);
        if seen.matches(state) {
            break;
        }
    }
    assert!(
        seen.matches(state),
        "state {state} not advertised: {seen:?}"
    );
    monitor.command(peer, STOP_DISCOVERY, &[LE_ADDRESSES]);
}

fn silence(monitor: &mut Monitor, peer: u16) {
    monitor.queue.clear();
    monitor.command(peer, START_DISCOVERY, &[LE_ADDRESSES]);
    let deadline = Instant::now() + SILENCE;
    while let Some(frame) = monitor.event(deadline) {
        assert!(found(&frame, peer).is_none(), "advertisement after closure");
    }
    monitor.command(peer, STOP_DISCOVERY, &[LE_ADDRESSES]);
}

fn lab_controllers() -> [u16; 2] {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match controllers().unwrap().as_slice() {
            [first, second] => return [*first.min(second), *first.max(second)],
            [] | [_] => assert!(Instant::now() < deadline, "missing virtual controllers"),
            indices => panic!("expected two virtual controllers, got {indices:?}"),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn virtual_only(index: u16) {
    let path = fs::canonicalize(format!("/sys/class/bluetooth/hci{index}")).unwrap();
    assert!(
        path.starts_with(Path::new("/sys/devices/virtual/bluetooth")),
        "{path:?}"
    );
}

fn address(control: &mut mgmt::Control, index: u16) -> [u8; 6] {
    control.command(index, READ_INFO, &[]).unwrap()[..6]
        .try_into()
        .unwrap()
}

pub(crate) fn run() {
    eprintln!("probe-phase=pair-startup");
    let base = descriptors();
    let [opendot, peer] = lab_controllers();
    virtual_only(opendot);
    virtual_only(peer);
    let mut control = mgmt::Control::open().unwrap();
    let mut monitor = Monitor::open();
    let addresses = [address(&mut control, opendot), address(&mut control, peer)];
    assert_eq!(addresses, LAB_ADDRESSES);
    let original = settings(&mut control, opendot);
    let peer_original = settings(&mut control, peer);
    assert_eq!([original, peer_original], [LE, LE]);
    advertising(&mut control, opendot, &[]);
    advertising(&mut control, peer, &[]);

    let press = Event::Button(Button::Action, Action::Press);
    let release = Event::Button(Button::Action, Action::Release);
    let mut session = Session::default();
    session.input(at(0), press);
    session.input(at(5), release);
    eprintln!("probe-phase=discovery-unauthorized");
    monitor.command(peer, SET_POWERED, &[1]);
    let radio = Radio::<Unused>::open(&mut session, opendot, || at(5)).unwrap();
    advertising(&mut control, opendot, &[1]);
    observe(&mut monitor, peer, addresses[0], 1);

    eprintln!("probe-phase=discovery-authorized");
    let radio = radio
        .step(|| at(6), &[(at(6), press)], |_| unreachable!())
        .unwrap()
        .unwrap()
        .step(|| at(7), &[(at(7), release)], |_| unreachable!())
        .unwrap()
        .unwrap();
    observe(&mut monitor, peer, addresses[0], 2);
    eprintln!("probe-phase=discovery-expired");
    let radio = radio
        .step(|| at(67), &[], |_| unreachable!())
        .unwrap()
        .unwrap();
    observe(&mut monitor, peer, addresses[0], 1);
    eprintln!("probe-phase=power-restore-opendot");
    assert!(
        radio
            .step(|| at(305), &[], |_| unreachable!())
            .unwrap()
            .is_none()
    );
    advertising(&mut control, opendot, &[]);
    assert_eq!(settings(&mut control, opendot), original);
    eprintln!("probe-phase=silence");
    silence(&mut monitor, peer);
    eprintln!("probe-phase=gatt");
    let gatt = gatt::run(
        &mut control,
        &mut monitor,
        [opendot, peer],
        addresses,
        original,
    );

    eprintln!("probe-phase=power-restore-peer");
    monitor.command(peer, SET_POWERED, &[0]);
    assert_eq!(settings(&mut control, peer), peer_original);
    drop(monitor);
    drop(control);
    assert_eq!(descriptors(), base);
    println!("IMPROV-INTEROP controllers=2 uuid=1 name=1 states=1,2,1 gone=1 restored=1 leaked=0");
    println!("{gatt}");
}
