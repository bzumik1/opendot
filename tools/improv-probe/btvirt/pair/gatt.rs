use super::{
    AF_BLUETOOTH, IMPROV_UUID, MSG_DONTWAIT, MSG_NOSIGNAL, Monitor, SOCK_CLOEXEC, SOCK_NONBLOCK,
    advertising, mgmt, settings, silence, sys,
};
use crate::{at, descriptors};
use opendot_peripherals::{
    improv::{Session, Settings, linux::Trial, radio::Radio, store::Store, wifi::saved_trial},
    input::{Action, Button, Event},
};
use std::{
    cell::Cell,
    ffi::{c_int, c_short, c_void},
    fs, io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    path::Path,
    process::Command,
    rc::Rc,
    thread::sleep,
    time::{Duration, Instant},
};

mod supplicant;

use supplicant::Supplicant;

const SOCK_SEQPACKET: c_int = 5;
const BTPROTO_L2CAP: c_int = 0;
const SOL_SOCKET: c_int = 1;
const SO_ERROR: c_int = 4;
const POLLOUT: c_short = 0x4;
const POLLERR: c_short = 0x8;
const POLLHUP: c_short = 0x10;
const EINPROGRESS: i32 = 115;
const ATT_CID: u16 = 4;
const LE_PUBLIC: u8 = 1;
const ADDRESS_LEN: u32 = size_of::<SockaddrL2>() as u32;

const WAIT: Duration = Duration::from_secs(10);
const QUIET: Duration = Duration::from_millis(150);
const TICK: Duration = Duration::from_millis(2);

const ERROR_RESPONSE: u8 = 0x01;
const MTU_REQUEST: u8 = 0x02;
const MTU_RESPONSE: u8 = 0x03;
const FIND_INFORMATION_REQUEST: u8 = 0x04;
const FIND_INFORMATION_RESPONSE: u8 = 0x05;
const FIND_BY_TYPE_VALUE_REQUEST: u8 = 0x06;
const FIND_BY_TYPE_VALUE_RESPONSE: u8 = 0x07;
const READ_BY_TYPE_REQUEST: u8 = 0x08;
const READ_BY_TYPE_RESPONSE: u8 = 0x09;
const READ_REQUEST: u8 = 0x0a;
const READ_RESPONSE: u8 = 0x0b;
const READ_BY_GROUP_TYPE_REQUEST: u8 = 0x10;
const READ_BY_GROUP_TYPE_RESPONSE: u8 = 0x11;
const WRITE_REQUEST: u8 = 0x12;
const WRITE_RESPONSE: u8 = 0x13;
const NOTIFICATION: u8 = 0x1b;
const ATTRIBUTE_NOT_FOUND: u8 = 0x0a;
const READ_NOT_PERMITTED: u8 = 0x02;

const PRIMARY_SERVICE: u16 = 0x2800;
const CHARACTERISTIC: u16 = 0x2803;
const CLIENT_CONFIGURATION: u16 = 0x2902;
const GENERIC_ACCESS: u16 = 0x1800;
const GENERIC_ATTRIBUTE: u16 = 0x1801;

const CLIENT_MTU: u16 = 185;
const SERVER_MTU: u16 = 247;

const NAME: u16 = 3;
const STATE: u16 = 7;
const STATE_CONFIGURATION: u16 = 8;
const ERROR: u16 = 10;
const ERROR_CONFIGURATION: u16 = 11;
const COMMAND: u16 = 13;
const RESULT: u16 = 15;
const RESULT_CONFIGURATION: u16 = 16;
const CAPABILITIES: u16 = 18;
const CHARACTERISTICS: [(u16, u8, u16, u8); 5] = [
    (6, 0x12, STATE, 1),
    (9, 0x12, ERROR, 2),
    (12, 0x08, COMMAND, 3),
    (14, 0x12, RESULT, 4),
    (17, 0x02, CAPABILITIES, 5),
];

const AUTHORIZATION_REQUIRED: u8 = 1;
const AUTHORIZED: u8 = 2;
const PROVISIONING: u8 = 3;
const PROVISIONED: u8 = 4;
const NOT_AUTHORIZED: u8 = 4;

const SSID: &[u8] = b"synthetic-lab";
const PASSPHRASE: &[u8] = b"synthetic-secret-1";

const DATA: &str = "/data";
const STORE: &str = "/data/opendot";
const BOOT: &str = "/etc/wpa_supplicant";
const RUN: &str = "/run/wifi";
const LEASE: &str = "/run/wifi/improv-wait/lease";
const ACTIVE: &str = "wpa_supplicant.conf";
const PREVIOUS: &str = "wpa_supplicant.conf.prev";
const COUNTRY: &[u8] = b"country=CZ\n";
const MARKERS: [&str; 4] = [
    "improv-restore",
    "improv-publish",
    "improv-renew",
    "improv-wait",
];
const PUBLISHED: [&str; 2] = [BOOT, RUN];
const ADDRESS: &str = "192.0.2.7";
const GATEWAY: &str = "192.0.2.1";

#[repr(C)]
struct SockaddrL2 {
    family: u16,
    psm: u16,
    address: [u8; 6],
    cid: u16,
    address_type: u8,
}

fn l2cap(address: [u8; 6]) -> SockaddrL2 {
    SockaddrL2 {
        family: AF_BLUETOOTH,
        psm: 0,
        address,
        cid: ATT_CID.to_le(),
        address_type: LE_PUBLIC,
    }
}

mod ext {
    use std::ffi::{c_int, c_void};

    unsafe extern "C" {
        pub fn connect(fd: c_int, address: *const c_void, len: u32) -> c_int;
        pub fn getsockopt(
            fd: c_int,
            level: c_int,
            name: c_int,
            value: *mut c_void,
            len: *mut u32,
        ) -> c_int;
    }
}

enum Received {
    Pdu(Vec<u8>),
    Idle,
    Closed,
}

struct Client(OwnedFd);

impl Client {
    fn open(local: [u8; 6]) -> Self {
        let fd = unsafe {
            sys::socket(
                AF_BLUETOOTH.into(),
                SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC,
                BTPROTO_L2CAP,
            )
        };
        assert!(fd >= 0, "{}", io::Error::last_os_error());
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let address = l2cap(local);
        let bound = unsafe {
            sys::bind(
                fd.as_raw_fd(),
                (&raw const address).cast::<c_void>(),
                ADDRESS_LEN,
            )
        };
        assert_eq!(bound, 0, "{}", io::Error::last_os_error());
        Self(fd)
    }

    fn connect(&self, remote: [u8; 6]) {
        let address = l2cap(remote);
        let result = unsafe {
            ext::connect(
                self.0.as_raw_fd(),
                (&raw const address).cast::<c_void>(),
                ADDRESS_LEN,
            )
        };
        if result != 0 {
            let error = io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(EINPROGRESS), "{error}");
        }
    }

    fn pending_error(&self) -> c_int {
        let mut value: c_int = 0;
        let mut len = size_of::<c_int>() as u32;
        let result = unsafe {
            ext::getsockopt(
                self.0.as_raw_fd(),
                SOL_SOCKET,
                SO_ERROR,
                (&raw mut value).cast::<c_void>(),
                &mut len,
            )
        };
        assert_eq!(result, 0, "{}", io::Error::last_os_error());
        value
    }

    fn established(&self) -> bool {
        let mut fd = sys::PollFd {
            fd: self.0.as_raw_fd(),
            events: POLLOUT,
            revents: 0,
        };
        assert!(unsafe { sys::poll(&mut fd, 1, 0) } >= 0);
        assert!(
            fd.revents & (POLLERR | POLLHUP) == 0,
            "peer connection failed with errno {}",
            self.pending_error()
        );
        fd.revents & POLLOUT != 0
    }

    fn send(&self, pdu: &[u8]) {
        let sent = unsafe {
            sys::send(
                self.0.as_raw_fd(),
                pdu.as_ptr(),
                pdu.len(),
                MSG_DONTWAIT | MSG_NOSIGNAL,
            )
        };
        assert_eq!(sent, pdu.len() as isize, "{}", io::Error::last_os_error());
    }

    fn receive(&self) -> Received {
        let mut buffer = [0; 600];
        let n = unsafe {
            sys::recv(
                self.0.as_raw_fd(),
                buffer.as_mut_ptr(),
                buffer.len(),
                MSG_DONTWAIT,
            )
        };
        match n {
            0 => Received::Closed,
            1.. => Received::Pdu(buffer[..n as usize].to_vec()),
            _ => {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Received::Idle,
                    io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::NotConnected
                    | io::ErrorKind::BrokenPipe => Received::Closed,
                    _ => panic!("{error}"),
                }
            }
        }
    }
}

#[derive(Default)]
struct Counts {
    started: Cell<u32>,
    ready: Cell<u32>,
    persisted: Cell<u32>,
    saved: Cell<u32>,
    dropped: Cell<u32>,
    matched: Cell<bool>,
}

struct Counted<T: Trial> {
    counts: Rc<Counts>,
    inner: Option<T>,
}

impl<T: Trial> Trial for Counted<T> {
    fn ready(&mut self) -> io::Result<bool> {
        self.counts.ready.set(self.counts.ready.get() + 1);
        self.inner.as_mut().unwrap().ready()
    }

    fn persist(mut self) -> io::Result<()> {
        self.counts.persisted.set(self.counts.persisted.get() + 1);
        self.inner.take().unwrap().persist()?;
        self.counts.saved.set(self.counts.saved.get() + 1);
        Ok(())
    }
}

impl<T: Trial> Drop for Counted<T> {
    fn drop(&mut self) {
        self.counts.dropped.set(self.counts.dropped.get() + 1);
    }
}

#[derive(PartialEq)]
struct Snapshot {
    names: Vec<String>,
    active: Vec<u8>,
    boot: Vec<u8>,
    run: Vec<u8>,
}

fn snapshot() -> Snapshot {
    let mut names: Vec<_> = fs::read_dir(STORE)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    Snapshot {
        names,
        active: fs::read(Path::new(STORE).join(ACTIVE)).unwrap(),
        boot: fs::read(Path::new(BOOT).join(ACTIVE)).unwrap(),
        run: fs::read(Path::new(RUN).join(ACTIVE)).unwrap(),
    }
}

fn default_route() -> bool {
    fs::read_to_string("/proc/net/route")
        .unwrap()
        .lines()
        .any(|line| {
            let mut fields = line.split_ascii_whitespace();
            fields.next() == Some("wlan0") && fields.next() == Some("00000000")
        })
}

fn absent(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn writable_store() {
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
    let mut matching = mounts
        .lines()
        .filter(|line| line.split_ascii_whitespace().nth(4) == Some(DATA));
    let (head, tail) = matching
        .next()
        .and_then(|line| line.split_once(" - "))
        .expect("store is not mounted");
    assert!(matching.next().is_none(), "store is mounted twice");
    let writable = |options: &str| options.split(',').next() == Some("rw");
    assert!(
        head.split_ascii_whitespace().nth(5).is_some_and(writable)
            && tail
                .strip_prefix("ubifs ubi0:userdata ")
                .is_some_and(writable),
        "store is not a writable ubifs volume"
    );
}

fn att(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn le(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn improv(suffix: u8) -> [u8; 16] {
    let mut uuid = IMPROV_UUID;
    uuid[0] = suffix;
    uuid
}

fn read(handle: u16) -> Vec<u8> {
    att(&[&[READ_REQUEST], &le(&[handle])])
}

fn value(bytes: &[u8]) -> Vec<u8> {
    att(&[&[READ_RESPONSE], bytes])
}

fn write(handle: u16, bytes: &[u8]) -> Vec<u8> {
    att(&[&[WRITE_REQUEST], &le(&[handle]), bytes])
}

fn notification(handle: u16, bytes: &[u8]) -> Vec<u8> {
    att(&[&[NOTIFICATION], &le(&[handle]), bytes])
}

fn failure(opcode: u8, handle: u16, code: u8) -> Vec<u8> {
    att(&[&[ERROR_RESPONSE, opcode], &le(&[handle]), &[code]])
}

fn wifi_command() -> Vec<u8> {
    let mut frame = vec![
        1,
        (2 + SSID.len() + PASSPHRASE.len()) as u8,
        SSID.len() as u8,
    ];
    frame.extend(SSID);
    frame.push(PASSPHRASE.len() as u8);
    frame.extend(PASSPHRASE);
    frame.push(frame.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
    frame
}

struct Rig<'a, T: Trial> {
    radio: Option<Radio<'a, Counted<T>>>,
    start: fn(Settings<'_>) -> io::Result<T>,
    now: Duration,
    counts: Rc<Counts>,
    client: Client,
    store: Snapshot,
}

impl<T: Trial> Rig<'_, T> {
    fn step(&mut self, events: &[(Duration, Event)]) {
        let radio = self.radio.take().expect("radio already closed");
        let now = self.now;
        let counts = Rc::clone(&self.counts);
        let start = self.start;
        self.radio = radio
            .step(
                move || now,
                events,
                move |settings| {
                    counts.started.set(counts.started.get() + 1);
                    counts
                        .matched
                        .set(settings.ssid == SSID && settings.passphrase == PASSPHRASE);
                    Ok(Counted {
                        inner: Some(start(settings)?),
                        counts,
                    })
                },
            )
            .unwrap();
    }

    fn drain(&self, into: &mut Vec<Vec<u8>>) -> bool {
        let mut closed = false;
        loop {
            match self.client.receive() {
                Received::Pdu(pdu) => into.push(pdu),
                Received::Idle => return closed,
                Received::Closed if closed => return true,
                Received::Closed => closed = true,
            }
        }
    }

    fn collect(&mut self, label: &str, expected: &[&[u8]]) {
        let deadline = Instant::now() + WAIT;
        let mut got = Vec::new();
        while got.len() < expected.len() {
            assert!(
                Instant::now() < deadline,
                "{label}: received {} of {} PDUs",
                got.len(),
                expected.len()
            );
            self.step(&[]);
            assert!(!self.drain(&mut got), "{label}: peer closed early");
            sleep(TICK);
        }
        assert_eq!(got, expected, "{label}");
    }

    fn exchange(&mut self, label: &str, request: &[u8], expected: &[&[u8]]) {
        self.client.send(request);
        self.collect(label, expected);
    }

    fn idle(&mut self, label: &str) {
        self.step(&[]);
        assert!(self.radio.is_some(), "{label}: provisioning finished early");
        let mut got = Vec::new();
        assert!(!self.drain(&mut got), "{label}: peer closed early");
        assert!(got.is_empty(), "{label}: unexpected PDUs {got:?}");
    }

    fn quiet(&mut self, label: &str) {
        let deadline = Instant::now() + QUIET;
        while Instant::now() < deadline {
            self.idle(label);
            sleep(TICK);
        }
    }

    fn input(&mut self, at_second: u64, event: Event) {
        self.now = at(at_second);
        self.step(&[(self.now, event)]);
    }

    fn untouched(&self, label: &str) {
        assert!(snapshot() == self.store, "{label}: store changed");
    }

    fn committed(&self) {
        let mut names = self.store.names.clone();
        if !names.iter().any(|name| name == PREVIOUS) {
            names.push(PREVIOUS.to_owned());
        }
        names.sort();
        let now = snapshot();
        assert!(now.names == names, "store entries");
        assert!(now.active != self.store.active, "profile unchanged");
        let dir = Path::new(STORE);
        assert!(
            fs::read(dir.join(PREVIOUS)).unwrap() == self.store.active,
            "previous profile"
        );
        let meta = fs::metadata(dir.join(ACTIVE)).unwrap();
        assert!(meta.is_file() && meta.nlink() == 1, "profile file");
        assert_eq!(meta.mode() & 0o7777, 0o600, "profile mode");
        let loaded = Store::open(dir).unwrap().load().unwrap();
        assert!(loaded == now.active, "validated profile");
        let line: Vec<u8> = [b"\nssid=".as_slice(), &hex(SSID), b"\n"].concat();
        assert!(
            now.active
                .windows(line.len())
                .any(|window| window == line.as_slice()),
            "profile ssid"
        );
        let published = [COUNTRY, now.active.as_slice()].concat();
        assert!(now.boot == published, "boot publication");
        assert!(now.run == published, "runtime publication");
        assert!(self.store.boot != now.boot, "boot profile unchanged");
        assert!(self.store.run != now.run, "runtime profile unchanged");
        for location in PUBLISHED {
            let dir = Path::new(location);
            let meta = fs::metadata(dir.join(ACTIVE)).unwrap();
            assert!(meta.is_file() && meta.nlink() == 1, "published file");
            assert_eq!(meta.mode() & 0o7777, 0o600, "published mode");
            assert!(absent(&dir.join(".opendot-wifi.new")), "publication stage");
        }
        for marker in MARKERS {
            assert!(absent(&Path::new(RUN).join(marker)), "{marker} left behind");
        }
    }
}

fn hex(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .flat_map(|byte| format!("{byte:02x}").into_bytes())
        .collect()
}

fn discover<T: Trial>(rig: &mut Rig<'_, T>) {
    rig.exchange(
        "mtu",
        &att(&[&[MTU_REQUEST], &le(&[CLIENT_MTU])]),
        &[&att(&[&[MTU_RESPONSE], &le(&[SERVER_MTU])])],
    );
    rig.exchange(
        "services",
        &att(&[
            &[READ_BY_GROUP_TYPE_REQUEST],
            &le(&[1, 0xffff, PRIMARY_SERVICE]),
        ]),
        &[&att(&[
            &[READ_BY_GROUP_TYPE_RESPONSE, 6],
            &le(&[1, 3, GENERIC_ACCESS, 4, 4, GENERIC_ATTRIBUTE]),
        ])],
    );
    rig.exchange(
        "improv service",
        &att(&[
            &[READ_BY_GROUP_TYPE_REQUEST],
            &le(&[5, 0xffff, PRIMARY_SERVICE]),
        ]),
        &[&att(&[
            &[READ_BY_GROUP_TYPE_RESPONSE, 20],
            &le(&[5, 18]),
            &IMPROV_UUID,
        ])],
    );
    rig.exchange(
        "services end",
        &att(&[
            &[READ_BY_GROUP_TYPE_REQUEST],
            &le(&[19, 0xffff, PRIMARY_SERVICE]),
        ]),
        &[&failure(
            READ_BY_GROUP_TYPE_REQUEST,
            19,
            ATTRIBUTE_NOT_FOUND,
        )],
    );
    rig.exchange(
        "service by uuid",
        &att(&[
            &[FIND_BY_TYPE_VALUE_REQUEST],
            &le(&[1, 0xffff, PRIMARY_SERVICE]),
            &IMPROV_UUID,
        ]),
        &[&att(&[&[FIND_BY_TYPE_VALUE_RESPONSE], &le(&[5, 18])])],
    );
    let mut declarations = att(&[&[READ_BY_TYPE_RESPONSE, 21]]);
    for (declaration, properties, handle, suffix) in CHARACTERISTICS {
        declarations.extend(att(&[
            &le(&[declaration]),
            &[properties],
            &le(&[handle]),
            &improv(suffix),
        ]));
    }
    rig.exchange(
        "characteristics",
        &att(&[&[READ_BY_TYPE_REQUEST], &le(&[5, 18, CHARACTERISTIC])]),
        &[&declarations],
    );
    rig.exchange(
        "characteristics end",
        &att(&[&[READ_BY_TYPE_REQUEST], &le(&[18, 18, CHARACTERISTIC])]),
        &[&failure(READ_BY_TYPE_REQUEST, 18, ATTRIBUTE_NOT_FOUND)],
    );
    for handle in [
        STATE_CONFIGURATION,
        ERROR_CONFIGURATION,
        RESULT_CONFIGURATION,
    ] {
        rig.exchange(
            "descriptors",
            &att(&[&[FIND_INFORMATION_REQUEST], &le(&[handle, handle])]),
            &[&att(&[
                &[FIND_INFORMATION_RESPONSE, 1],
                &le(&[handle, CLIENT_CONFIGURATION]),
            ])],
        );
    }
    rig.exchange("name", &read(NAME), &[&value(b"OpenDot")]);
    rig.exchange("state", &read(STATE), &[&value(&[AUTHORIZATION_REQUIRED])]);
    rig.exchange("capabilities", &read(CAPABILITIES), &[&value(&[0])]);
    rig.exchange("error", &read(ERROR), &[&value(&[0])]);
    rig.exchange("result", &read(RESULT), &[&value(&[])]);
    rig.exchange(
        "command read",
        &read(COMMAND),
        &[&failure(READ_REQUEST, COMMAND, READ_NOT_PERMITTED)],
    );
}

fn subscribe<T: Trial>(rig: &mut Rig<'_, T>) {
    for handle in [
        STATE_CONFIGURATION,
        ERROR_CONFIGURATION,
        RESULT_CONFIGURATION,
    ] {
        rig.exchange("unsubscribed", &read(handle), &[&value(&[0, 0])]);
        rig.exchange("subscribe", &write(handle, &[1, 0]), &[&[WRITE_RESPONSE]]);
        rig.exchange("subscribed", &read(handle), &[&value(&[1, 0])]);
    }
    rig.quiet("subscription");
}

fn refuse<T: Trial>(rig: &mut Rig<'_, T>) {
    rig.exchange(
        "unauthorized command",
        &write(COMMAND, &wifi_command()),
        &[&[WRITE_RESPONSE], &notification(ERROR, &[NOT_AUTHORIZED])],
    );
    assert_eq!(rig.counts.started.get(), 0, "trial started unauthorized");
    assert_eq!(rig.counts.persisted.get(), 0, "persisted unauthorized");
    rig.untouched("unauthorized");
    rig.exchange("error", &read(ERROR), &[&value(&[NOT_AUTHORIZED])]);
    rig.exchange("state", &read(STATE), &[&value(&[AUTHORIZATION_REQUIRED])]);
    rig.quiet("refusal");
}

fn authorize<T: Trial>(rig: &mut Rig<'_, T>) {
    rig.input(6, Event::Button(Button::Action, Action::Press));
    rig.input(7, Event::Button(Button::Action, Action::Release));
    rig.collect("authorization", &[&notification(STATE, &[AUTHORIZED])]);
    rig.exchange("state", &read(STATE), &[&value(&[AUTHORIZED])]);
    rig.quiet("authorization");
    rig.now = at(37);
    rig.collect("repeated state", &[&notification(STATE, &[AUTHORIZED])]);
    rig.quiet("repeated state");
}

fn genuine_receipt(owner: &str, record: &str) -> bool {
    let Some(line) = record.strip_suffix('\n') else {
        return false;
    };
    let fields: Vec<_> = line.split(' ').collect();
    matches!(
        fields.as_slice(),
        [pid, started, ip]
            if *pid == owner.trim_end()
                && started.parse::<u64>().is_ok_and(|ticks| ticks > 0)
                && *ip == ADDRESS
    )
}

fn leased<T: Trial>(rig: &mut Rig<'_, T>, supplicant: &Supplicant) {
    let deadline = Instant::now() + WAIT;
    while !Path::new(LEASE).exists() {
        assert!(Instant::now() < deadline, "lease hook did not run");
        rig.step(&[]);
        sleep(TICK);
    }
    let owner = fs::read_to_string(Path::new(RUN).join("udhcpc.pid")).unwrap();
    let record = fs::read_to_string(LEASE).unwrap();
    assert!(genuine_receipt(&owner, &record), "lease receipt");
    assert!(!default_route(), "default route before the lease check");
    let checked = supplicant.completed_statuses() + 3;
    let deadline = Instant::now() + WAIT;
    while supplicant.completed_statuses() < checked {
        assert!(Instant::now() < deadline, "supplicant was not polled again");
        assert!(!default_route(), "default route appeared without a grant");
        rig.idle("lease without a route");
        sleep(TICK);
    }
    rig.quiet("lease without a route");
    assert!(rig.radio.is_some(), "provisioning finished without a route");
    assert!(rig.counts.ready.get() > 0, "readiness was never polled");
    assert_eq!(rig.counts.persisted.get(), 0, "persisted without a route");
    rig.untouched("lease without a route");
    rig.exchange("state", &read(STATE), &[&value(&[PROVISIONING])]);
}

fn route() {
    let added = Command::new("/bin/busybox")
        .args([
            "ip", "route", "add", "default", "via", GATEWAY, "dev", "wlan0",
        ])
        .status()
        .unwrap();
    assert!(added.success(), "route add failed");
    assert!(default_route(), "default route missing");
}

fn final_mismatch(got: &[Vec<u8>]) -> Option<String> {
    let expected = [
        notification(STATE, &[PROVISIONED]),
        notification(RESULT, &[1, 0, 1]),
    ];
    if got == expected {
        return None;
    }
    let state = got.iter().filter(|pdu| **pdu == expected[0]).count();
    let result = got.iter().filter(|pdu| **pdu == expected[1]).count();
    let ordered = matches!(
        (
            got.iter().position(|pdu| *pdu == expected[0]),
            got.iter().position(|pdu| *pdu == expected[1]),
        ),
        (Some(first), Some(second)) if first < second
    );
    let first = got
        .iter()
        .zip(&expected)
        .take_while(|(pdu, wanted)| pdu == wanted)
        .count();
    Some(format!(
        "final notifications: total={} state={state} result={result} other={} ordered={ordered} first_mismatch={first}",
        got.len(),
        got.len() - state - result,
    ))
}

fn provision<T: Trial>(rig: &mut Rig<'_, T>, supplicant: &Supplicant) {
    rig.exchange(
        "command",
        &write(COMMAND, &wifi_command()),
        &[
            &[WRITE_RESPONSE],
            &notification(ERROR, &[0]),
            &notification(STATE, &[PROVISIONING]),
        ],
    );
    assert_eq!(rig.counts.started.get(), 1, "trial starts");
    assert!(rig.counts.matched.get(), "trial settings");
    assert_eq!(rig.counts.persisted.get(), 0, "persisted early");
    rig.untouched("trial start");
    rig.exchange("state", &read(STATE), &[&value(&[PROVISIONING])]);
    rig.exchange("error", &read(ERROR), &[&value(&[0])]);
    rig.quiet("provisioning");
    assert_eq!(rig.counts.persisted.get(), 0, "persisted before ready");
    rig.untouched("before ready");

    supplicant.associated();
    leased(rig, supplicant);
    route();
    let deadline = Instant::now() + WAIT;
    while rig.radio.is_some() {
        assert!(Instant::now() < deadline, "provisioning did not finish");
        rig.step(&[]);
        sleep(TICK);
    }
    let mut got = Vec::new();
    let deadline = Instant::now() + WAIT;
    while !rig.drain(&mut got) {
        assert!(Instant::now() < deadline, "peer connection stayed open");
        sleep(TICK);
    }
    if let Some(report) = final_mismatch(&got) {
        panic!("{report}");
    }
    assert_eq!(rig.counts.started.get(), 1);
    assert_eq!(rig.counts.persisted.get(), 1, "persistence count");
    assert_eq!(rig.counts.saved.get(), 1, "store saves");
    assert_eq!(rig.counts.dropped.get(), 1, "trial released");
    rig.committed();
}

pub(super) fn run(
    control: &mut mgmt::Control,
    monitor: &mut Monitor,
    [opendot, peer]: [u16; 2],
    addresses: [[u8; 6]; 2],
    original: u32,
) -> &'static str {
    let base = descriptors();
    writable_store();
    let store = snapshot();
    let previous = [COUNTRY, store.active.as_slice()].concat();
    assert!(
        store.boot == previous && store.run == previous,
        "previous publication"
    );
    let supplicant = Supplicant::start(SSID, PASSPHRASE);
    let client = Client::open(addresses[1]);
    let mut session = Session::default();
    session.input(at(0), Event::Button(Button::Action, Action::Press));
    session.input(at(5), Event::Button(Button::Action, Action::Release));
    let radio = Radio::open(&mut session, opendot, || at(5)).unwrap();
    advertising(control, opendot, &[1]);
    let mut rig = Rig {
        radio: Some(radio),
        start: saved_trial,
        now: at(5),
        counts: Rc::default(),
        client,
        store,
    };

    rig.client.connect(addresses[0]);
    let deadline = Instant::now() + WAIT;
    while !rig.client.established() {
        assert!(Instant::now() < deadline, "peer connection timed out");
        rig.step(&[]);
        sleep(TICK);
    }
    discover(&mut rig);
    advertising(control, opendot, &[]);
    subscribe(&mut rig);
    refuse(&mut rig);
    authorize(&mut rig);
    provision(&mut rig, &supplicant);
    supplicant.finish();
    drop(rig);
    drop(session);

    advertising(control, opendot, &[]);
    assert_eq!(settings(control, opendot), original);
    silence(monitor, peer);
    assert_eq!(descriptors(), base);
    "IMPROV-GATT services=3 characteristics=5 read=1 subscribed=3 refused=1 authorized=1 provisioning=1 persisted=1 result=1 closed=1 restored=1 leaked=0"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> Vec<u8> {
        notification(STATE, &[PROVISIONED])
    }

    fn result() -> Vec<u8> {
        notification(RESULT, &[1, 0, 1])
    }

    #[test]
    fn exact_pair_passes() {
        assert_eq!(final_mismatch(&[state(), result()]), None);
    }

    #[test]
    fn mismatches_report_only_counts() {
        let wrong_state = notification(STATE, &[PROVISIONED + 1]);
        let wrong_result = notification(RESULT, &[1, 0, 2]);
        let wrong_handle = notification(NAME, &[PROVISIONED]);
        let longer = notification(RESULT, &[1, 0, 1, 0]);
        let cases = [
            (
                "absent",
                vec![],
                "final notifications: total=0 state=0 result=0 other=0 ordered=false first_mismatch=0",
            ),
            (
                "single state",
                vec![state()],
                "final notifications: total=1 state=1 result=0 other=0 ordered=false first_mismatch=1",
            ),
            (
                "single result",
                vec![result()],
                "final notifications: total=1 state=0 result=1 other=0 ordered=false first_mismatch=0",
            ),
            (
                "duplicate state",
                vec![state(), state()],
                "final notifications: total=2 state=2 result=0 other=0 ordered=false first_mismatch=1",
            ),
            (
                "duplicate result",
                vec![result(), result()],
                "final notifications: total=2 state=0 result=2 other=0 ordered=false first_mismatch=0",
            ),
            (
                "duplicate pair",
                vec![state(), state(), result(), result()],
                "final notifications: total=4 state=2 result=2 other=0 ordered=true first_mismatch=1",
            ),
            (
                "reversed",
                vec![result(), state()],
                "final notifications: total=2 state=1 result=1 other=0 ordered=false first_mismatch=0",
            ),
            (
                "same length wrong state",
                vec![wrong_state.clone(), result()],
                "final notifications: total=2 state=0 result=1 other=1 ordered=false first_mismatch=0",
            ),
            (
                "same length wrong result",
                vec![state(), wrong_result.clone()],
                "final notifications: total=2 state=1 result=0 other=1 ordered=false first_mismatch=1",
            ),
            (
                "same length wrong handle",
                vec![wrong_handle, result()],
                "final notifications: total=2 state=0 result=1 other=1 ordered=false first_mismatch=0",
            ),
            (
                "both wrong",
                vec![wrong_state, wrong_result],
                "final notifications: total=2 state=0 result=0 other=2 ordered=false first_mismatch=0",
            ),
            (
                "extra after pair",
                vec![state(), result(), longer],
                "final notifications: total=3 state=1 result=1 other=1 ordered=true first_mismatch=2",
            ),
            (
                "extra before pair",
                vec![notification(ERROR, &[0]), state(), result()],
                "final notifications: total=3 state=1 result=1 other=1 ordered=true first_mismatch=0",
            ),
            (
                "repeated pair",
                vec![state(), result(), state()],
                "final notifications: total=3 state=2 result=1 other=0 ordered=true first_mismatch=2",
            ),
        ];
        for (name, got, report) in cases {
            assert_eq!(final_mismatch(&got).as_deref(), Some(report), "{name}");
        }
    }

    #[test]
    fn report_does_not_depend_on_payload() {
        let first = final_mismatch(&[
            notification(STATE, &[0x11]),
            notification(RESULT, &[0x22, 0x33, 0x44]),
        ]);
        let second = final_mismatch(&[
            notification(STATE, &[0xee]),
            notification(RESULT, &[0xdd, 0xcc, 0xbb]),
        ]);
        assert_eq!(first, second);
        assert_eq!(
            first.as_deref(),
            Some(
                "final notifications: total=2 state=0 result=0 other=2 ordered=false first_mismatch=0"
            )
        );
    }
}
