use std::fs::OpenOptions;
use std::thread;
use std::time::{Duration, Instant};

use bootctl::store::{IoError, RecordStore};
use bootctl::supervisor::Moment;
use bootctl::txn::{CommitLink, HealthCheck};
use bootctl::txn::{Proof, commit_trial};
use bootctl::{DeviceLink, RunningSystem, SupervisorCheck, SupervisorLink};
use bootctl_ubi::UbiStore;

const BETWEEN_COPIES: &str = "/tmp/board/between-copies";
const KILL_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) const REQUEST_SENT: &str = "/tmp/board/writer-request";

struct WriterLink(DeviceLink);

impl SupervisorLink for WriterLink {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        self.0.now()
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        assert!(request.starts_with("check "));
        self.0.ask(request)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(REQUEST_SENT)
            .unwrap();
        Ok(())
    }

    fn answer(&mut self, timeout: Duration) -> Result<String, SupervisorCheck> {
        self.0.answer(timeout)
    }
}

impl CommitLink for WriterLink {
    fn check_local(&mut self, running: &RunningSystem) -> Result<(), HealthCheck> {
        self.0.check_local(running)
    }
}

struct Interrupted {
    store: UbiStore,
    written: Option<Vec<u8>>,
    verified: bool,
}

impl Interrupted {
    fn wait_for_kill(&self) -> ! {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(BETWEEN_COPIES)
            .unwrap();
        let deadline = Instant::now() + KILL_TIMEOUT;
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the writer was not killed between the copies");
    }
}

impl RecordStore for Interrupted {
    fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
        let data = self.store.read(lnum)?;
        if lnum == 1 && self.written.is_some() {
            assert_eq!(self.written.as_ref(), Some(&data), "copy 1 readback");
            self.verified = true;
        }
        Ok(data)
    }

    fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
        if let Some(written) = &self.written {
            assert_eq!(lnum, 0, "the second write must go to copy 0");
            assert!(self.verified, "copy 1 was not read back");
            assert!(written == data, "the copies must get the same record");
            self.wait_for_kill();
        }
        assert_eq!(lnum, 1, "the first write must go to copy 1");
        self.store.change(lnum, data)?;
        self.written = Some(data.to_vec());
        Ok(())
    }
}

#[test]
#[ignore = "requires an isolated synthetic guest and a parent that kills it"]
fn interrupted_writer() {
    crate::require_synthetic_guest();
    let expected = std::env::var("OPENDOT_EXPECT").unwrap();
    assert!(
        matches!(expected.as_str(), "split" | "unsettled"),
        "unknown expected result {expected}"
    );
    let running = RunningSystem::read().unwrap();
    let mut store = Interrupted {
        store: UbiStore::open().unwrap(),
        written: None,
        verified: false,
    };
    let mut link = DeviceLink::default();
    let remote = if expected == "split" && !crate::ha_bridge() {
        use std::net::{Ipv4Addr, TcpStream};
        let port = std::env::var("LAB_TRIAL_PORT")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut answer = || {
            let socket = TcpStream::connect_timeout(
                &(Ipv4Addr::LOCALHOST, port).into(),
                Duration::from_secs(5),
            )
            .unwrap();
            bootctl::remote::answer(
                socket,
                &crate::common::device_key(1),
                &crate::common::controller_key().verifying_key(),
                &running,
                &mut store,
            )
            .unwrap()
        };
        assert!(
            answer().is_none(),
            "signature delivered despite lost reach reply"
        );
        answer().expect("signed retry")
    } else {
        crate::health::remote::confirm(&running, &mut store)
    };
    let proof = Proof {
        health: link.health(&running).unwrap(),
        remote,
    };
    let outcome = commit_trial(&mut store, &running, &proof, &mut WriterLink(link), 0);
    panic!("the writer was not interrupted: {outcome:?}");
}
