use opendot_peripherals::{
    improv::{
        Session, State,
        linux::{Server, Trial},
        radio::{Radio, controllers},
    },
    input::{Action, Button, Event},
};
use std::{fs, io, time::Duration};

mod btvirt;

struct Unused;

impl Trial for Unused {
    fn ready(&mut self) -> io::Result<bool> {
        unreachable!()
    }
    fn persist(self) -> io::Result<()> {
        unreachable!()
    }
}

fn at(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn descriptors() -> usize {
    fs::read_dir("/proc/self/fd")
        .unwrap()
        .map(Result::unwrap)
        .count()
}

fn wait_for(path: &str) {
    for _ in 0..100 {
        if fs::metadata(path).is_ok_and(|m| m.len() > 0) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("missing guest signal");
}

fn lease() {
    use opendot_peripherals::improv::lease::Lease;
    use std::{net::Ipv4Addr, process::Command};
    fs::create_dir_all("/run/wifi").unwrap();
    let mut child = Command::new("/udhcpc").spawn().unwrap();
    wait_for("/run/wifi/udhcpc.pid");
    let mut guard = Lease::acquire().unwrap();
    assert!(Lease::acquire().is_err());
    let ip = Ipv4Addr::new(192, 0, 2, 7);
    let status = format!("id=4\nwpa_state=COMPLETED\nip_address={ip}\n");
    assert!(guard.renew(3, &status).is_err());
    guard.renew(4, &status).unwrap();
    let path = "/run/wifi/improv-wait/lease";
    for _ in 0..100 {
        assert!(!guard.ready(&status).unwrap());
        if std::path::Path::new(path).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    wait_for(path);
    let record = fs::read_to_string(path).unwrap();
    let values: Vec<_> = record.split_whitespace().collect();
    assert_eq!(values.len(), 3);
    assert_eq!(values[0], child.id().to_string());
    assert!(values[1].parse::<u64>().unwrap() > 0);
    assert_eq!(values[2], ip.to_string());
    assert!(!guard.ready(&status).unwrap());
    fs::write("/run/deconfig", []).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(!std::path::Path::new(path).exists());
    drop(guard);
    assert!(!std::path::Path::new("/run/wifi/improv-wait").exists());
}

fn main() {
    assert_eq!(
        fs::read("/proc/device-tree/compatible").unwrap(),
        b"linux,dummy-virt\0"
    );
    assert!(
        fs::read_to_string("/proc/cmdline")
            .unwrap()
            .split_whitespace()
            .any(|s| s == "opendot.improv=1")
    );
    match std::env::args().nth(1).as_deref() {
        Some("--btvirt") => {
            btvirt::run();
            return;
        }
        Some("--btvirt-pair") => {
            btvirt::pair::run();
            return;
        }
        _ => {}
    }
    assert!(
        fs::read_dir("/sys/class/bluetooth")
            .unwrap()
            .next()
            .is_none()
    );
    let base = descriptors();
    lease();
    assert_eq!(descriptors(), base);
    assert!(controllers().unwrap().is_empty());
    let mut missing = Session::default();
    missing.input(at(0), Event::Button(Button::Action, Action::Press));
    missing.input(at(5), Event::Button(Button::Action, Action::Release));
    assert!(Radio::<Unused>::open(&mut missing, 0, || at(5)).is_err());
    assert_eq!(missing.poll(at(5)), None);
    assert_eq!(descriptors(), base);
    let address = [1, 2, 3, 4, 5, 6];
    let mut session = Session::default();
    for round in 0..3 {
        let start = round * 310;
        assert!(Server::<Unused>::bind(&mut session, at(start), address).is_err());
        assert_eq!(descriptors(), base);
        let press = Event::Button(Button::Action, Action::Press);
        let release = Event::Button(Button::Action, Action::Release);
        session.input(at(start), press);
        session.input(at(start + 5), release);
        let server = Server::<Unused>::bind(&mut session, at(start + 5), address).unwrap();
        assert_eq!(server.advertising(), Some(State::AuthorizationRequired));
        assert_eq!(descriptors(), base + 1);
        let server = server
            .step(|| at(start + 6), &[(at(start + 6), press)], |_| panic!())
            .unwrap()
            .unwrap();
        let server = server
            .step(|| at(start + 7), &[(at(start + 7), release)], |_| panic!())
            .unwrap()
            .unwrap();
        assert_eq!(server.advertising(), Some(State::Authorized));
        let server = server
            .step(|| at(start + 67), &[], |_| panic!())
            .unwrap()
            .unwrap();
        assert_eq!(server.advertising(), Some(State::AuthorizationRequired));
        let (t, event) = match round {
            0 => (305, None),
            1 => (70, Some(Event::Lost)),
            _ => {
                let server = server
                    .step(|| at(start + 70), &[(at(start + 70), press)], |_| panic!())
                    .unwrap()
                    .unwrap();
                assert!(
                    server
                        .step(
                            || at(start + 75),
                            &[(at(start + 75), release)],
                            |_| panic!()
                        )
                        .unwrap()
                        .is_none()
                );
                assert_eq!(descriptors(), base);
                continue;
            }
        };
        assert!(
            server
                .step(
                    || at(start + t),
                    event.map(|e| (at(start + t), e)).as_slice(),
                    |_| panic!()
                )
                .unwrap()
                .is_none()
        );
        assert_eq!(descriptors(), base);
    }
    assert_eq!(session.poll(at(930)), None);
    println!(
        "IMPROV-PASS dhcp=renew,deconfig controllers=0 absent=refused listeners=3 expired=1 lost=1 closed=1 leaked=0"
    );
}
