use std::cell::{Cell, RefCell};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bootctl::Slot;
use bootctl::approved::Package;
use bootctl::identity::{BuildIdentity, SystemId, hex};
use bootctl::install::{Install, READY};
use bootctl::seq;
use otactl::install_stream::send;
use sha2::{Digest, Sha256};

const SYSTEM_BYTES: usize = 17 * 4096;
const FIT_BYTES: usize = 5000;

struct Builds {
    dir: PathBuf,
    system: Vec<u8>,
    fit: Vec<u8>,
    package: Package,
}

impl Builds {
    fn new(name: &str) -> Builds {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "install-stream-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let system: Vec<u8> = (0..SYSTEM_BYTES).map(|i| (i * 7 % 251) as u8).collect();
        let fit: Vec<u8> = (0..FIT_BYTES).map(|i| (i % 253) as u8 ^ 0x5a).collect();
        let package = Package {
            fit_bytes: FIT_BYTES as u32,
            identity: BuildIdentity {
                fit_sha256: Sha256::digest(&fit).into(),
                system: SystemId {
                    bytes: SYSTEM_BYTES as u32,
                    sha256: Sha256::digest(&system).into(),
                },
            },
        };
        let builds = Builds {
            dir,
            system,
            fit,
            package,
        };
        fs::write(builds.system_path(), &builds.system).unwrap();
        fs::write(builds.fit_path(), &builds.fit).unwrap();
        builds
    }

    fn system_path(&self) -> PathBuf {
        self.dir.join(format!(
            "{}.sqfs",
            hex(&self.package.identity.system.sha256)
        ))
    }

    fn fit_path(&self) -> PathBuf {
        self.dir
            .join(format!("{}.itb", hex(&self.package.identity.fit_sha256)))
    }

    fn request(&self, seq: u32) -> Install {
        Install {
            boot_id: [0xab; 16],
            slot: Slot::B,
            seq,
            approval_sequence: 17,
            package: self.package,
        }
    }

    fn payload(&self, request: &Install) -> Vec<u8> {
        let mut bytes = request.header().into_bytes();
        bytes.extend_from_slice(&self.system);
        bytes.extend_from_slice(&self.fit);
        bytes
    }
}

impl Drop for Builds {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Sink(Rc<RefCell<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Peer {
    bytes: Vec<u8>,
    read: Rc<Cell<usize>>,
}

impl Read for Peer {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let at = self.read.get();
        let n = buffer.len().min(self.bytes.len() - at);
        buffer[..n].copy_from_slice(&self.bytes[at..at + n]);
        self.read.set(at + n);
        Ok(n)
    }
}

struct Outcome {
    result: io::Result<u32>,
    sent: Vec<u8>,
    finished_at: Option<usize>,
    read: usize,
}

fn run(request: &Install, builds: &Path, input: Vec<u8>, finish: io::Result<()>) -> Outcome {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let read = Rc::new(Cell::new(0));
    let finished_at = Rc::new(Cell::new(None));
    let peer = Peer {
        bytes: input,
        read: read.clone(),
    };
    let result = send(request, builds, peer, Sink(sent.clone()), {
        let sent = sent.clone();
        let finished_at = finished_at.clone();
        move || {
            finished_at.set(Some(sent.borrow().len()));
            finish
        }
    });
    Outcome {
        result,
        sent: sent.take(),
        finished_at: finished_at.get(),
        read: read.get(),
    }
}

fn reply(receipt: &[u8]) -> Vec<u8> {
    [READY, receipt].concat()
}

fn assert_installs(builds: &Builds, request: &Install, new_seq: u32) {
    let receipt = request.receipt(new_seq);
    let input = reply(receipt.as_bytes());
    let total = input.len();
    let outcome = run(request, &builds.dir, input, Ok(()));
    let payload = builds.payload(request);
    assert_eq!(outcome.result.unwrap(), new_seq);
    assert_eq!(outcome.sent, payload);
    assert_eq!(outcome.finished_at, Some(payload.len()));
    assert_eq!(outcome.read, total);
}

fn assert_refused_after_payload(builds: &Builds, request: &Install, receipt: &[u8]) {
    let outcome = run(request, &builds.dir, reply(receipt), Ok(()));
    let payload = builds.payload(request);
    assert!(
        outcome.result.is_err(),
        "accepted {:?}",
        String::from_utf8_lossy(receipt)
    );
    assert_eq!(outcome.sent, payload);
    assert_eq!(outcome.finished_at, Some(payload.len()));
}

fn assert_refused_before_any_bytes(builds: &Builds, request: &Install) {
    let receipt = request.receipt(seq::next(request.seq));
    let outcome = run(request, &builds.dir, reply(receipt.as_bytes()), Ok(()));
    assert!(outcome.result.is_err());
    assert!(outcome.sent.is_empty());
    assert_eq!(outcome.finished_at, None);
    assert_eq!(outcome.read, 0);
}

#[test]
fn header_matches_the_install_wire_format() {
    let builds = Builds::new("header");
    let request = builds.request(42);
    assert_eq!(
        request.header(),
        format!(
            "ODINSTALL1 {} b 42 17 {} {} {} {}\n",
            "ab".repeat(16),
            FIT_BYTES,
            hex(&builds.package.identity.fit_sha256),
            SYSTEM_BYTES,
            hex(&builds.package.identity.system.sha256)
        )
    );
    assert_eq!(
        request.receipt(43),
        format!("installed 43 {}", request.header())
    );
}

#[test]
fn sends_header_system_fit_then_finishes_and_accepts_either_receipt() {
    let builds = Builds::new("ok");
    let request = builds.request(42);
    assert_installs(&builds, &request, 43);
    assert_installs(&builds, &request, 44);
}

#[test]
fn refuses_a_peer_that_is_not_ready() {
    let builds = Builds::new("ready");
    let request = builds.request(42);
    let receipt = request.receipt(43);
    for ready in [
        &b""[..],
        b"ready",
        b"ready\r\n",
        b"READY\n",
        b"ready \n",
        b" ready\n",
        b"ok\n\n\n\n",
        b"no\n",
        b"\0\0\0\0\0\0",
    ] {
        let input = [ready, receipt.as_bytes()].concat();
        let outcome = run(&request, &builds.dir, input, Ok(()));
        assert!(
            outcome.result.is_err(),
            "accepted {:?}",
            String::from_utf8_lossy(ready)
        );
        assert_eq!(outcome.sent, request.header().as_bytes());
        assert_eq!(outcome.finished_at, None);
    }
}

#[test]
fn refuses_receipts_with_a_wrong_sequence() {
    let builds = Builds::new("receipt-seq");
    let request = builds.request(42);
    for new_seq in [0, 41, 42, 45, 46, u32::MAX] {
        assert_refused_after_payload(&builds, &request, request.receipt(new_seq).as_bytes());
    }
}

#[test]
fn refuses_receipts_for_a_different_request() {
    let builds = Builds::new("receipt-fields");
    let request = builds.request(42);
    let mut other_package = request.package;
    other_package.fit_bytes += 1;
    let mut other_fit = request.package;
    other_fit.identity.fit_sha256[0] ^= 1;
    let mut other_system = request.package;
    other_system.identity.system.sha256[31] ^= 1;
    let mut other_system_bytes = request.package;
    other_system_bytes.identity.system.bytes += 4096;
    let mut other_boot = request.boot_id;
    other_boot[15] ^= 1;
    for other in [
        Install {
            slot: Slot::A,
            ..request
        },
        Install {
            boot_id: other_boot,
            ..request
        },
        Install { seq: 43, ..request },
        Install { seq: 41, ..request },
        Install {
            approval_sequence: 18,
            ..request
        },
        Install {
            package: other_package,
            ..request
        },
        Install {
            package: other_fit,
            ..request
        },
        Install {
            package: other_system,
            ..request
        },
        Install {
            package: other_system_bytes,
            ..request
        },
    ] {
        for new_seq in [43, 44] {
            assert_refused_after_payload(&builds, &request, other.receipt(new_seq).as_bytes());
        }
    }
}

#[test]
fn refuses_malformed_receipts() {
    let builds = Builds::new("receipt-format");
    let request = builds.request(42);
    let header = request.header();
    let line = header.trim_end();
    for receipt in [
        format!("installed 43 {line}"),
        format!("installed 43 {line}\r\n"),
        format!("installed  43 {header}"),
        format!("installed 043 {header}"),
        format!("installed +43 {header}"),
        format!("Installed 43 {header}"),
        format!("installed 43{header}"),
        format!("installed 43 {}", header.to_uppercase()),
        format!(" installed 43 {header}"),
        format!("installed 43 {line} \n"),
        format!("installed 43\n{header}"),
        header.clone(),
    ] {
        assert_refused_after_payload(&builds, &request, receipt.as_bytes());
    }
}

#[test]
fn refuses_bytes_after_the_receipt() {
    let builds = Builds::new("trailing");
    let request = builds.request(42);
    for new_seq in [43, 44] {
        let receipt = request.receipt(new_seq);
        for trailing in [
            &b"\n"[..],
            b"\0",
            b"x",
            b"ready\n",
            request.receipt(new_seq).as_bytes(),
            &[b'x'; 4096],
        ] {
            assert_refused_after_payload(
                &builds,
                &request,
                &[receipt.as_bytes(), trailing].concat(),
            );
        }
    }
}

#[test]
fn refuses_eof_before_a_complete_receipt() {
    let builds = Builds::new("eof");
    let request = builds.request(42);
    let receipt = request.receipt(43);
    for cut in [
        0,
        1,
        "installed".len(),
        receipt.len() / 2,
        receipt.len() - 1,
    ] {
        assert_refused_after_payload(&builds, &request, &receipt.as_bytes()[..cut]);
    }
}

#[test]
fn reports_finish_failure_without_reading_the_receipt() {
    let builds = Builds::new("finish");
    let request = builds.request(42);
    let receipt = request.receipt(43);
    let outcome = run(
        &request,
        &builds.dir,
        reply(receipt.as_bytes()),
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "peer closed early",
        )),
    );
    let payload = builds.payload(&request);
    let error = outcome.result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(error.to_string(), "peer closed early");
    assert_eq!(outcome.sent, payload);
    assert_eq!(outcome.finished_at, Some(payload.len()));
    assert_eq!(outcome.read, READY.len());
}

#[test]
fn refuses_missing_sources_before_any_bytes() {
    let builds = Builds::new("missing-system");
    fs::remove_file(builds.system_path()).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("missing-fit");
    fs::remove_file(builds.fit_path()).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("missing-dir");
    fs::remove_dir_all(&builds.dir).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));
}

#[test]
fn refuses_sources_that_differ_from_the_package_before_any_bytes() {
    let builds = Builds::new("system-content");
    let mut system = builds.system.clone();
    system[SYSTEM_BYTES - 1] ^= 1;
    fs::write(builds.system_path(), system).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("fit-content");
    let mut fit = builds.fit.clone();
    fit[0] ^= 1;
    fs::write(builds.fit_path(), fit).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("fit-long");
    fs::write(builds.fit_path(), [&builds.fit[..], b"\0"].concat()).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("fit-short");
    fs::write(builds.fit_path(), &builds.fit[..FIT_BYTES - 1]).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("system-long");
    fs::write(
        builds.system_path(),
        [&builds.system[..], &[0; 4096][..]].concat(),
    )
    .unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("system-empty");
    fs::write(builds.system_path(), b"").unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("swapped");
    fs::write(builds.system_path(), &builds.fit).unwrap();
    fs::write(builds.fit_path(), &builds.system).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));
}

#[test]
fn refuses_sources_that_are_not_regular_files_before_any_bytes() {
    let builds = Builds::new("system-link");
    let real = builds.dir.join("system.real");
    fs::rename(builds.system_path(), &real).unwrap();
    std::os::unix::fs::symlink(&real, builds.system_path()).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("fit-link");
    let real = builds.dir.join("fit.real");
    fs::rename(builds.fit_path(), &real).unwrap();
    std::os::unix::fs::symlink(&real, builds.fit_path()).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));

    let builds = Builds::new("fit-dir");
    fs::remove_file(builds.fit_path()).unwrap();
    fs::create_dir(builds.fit_path()).unwrap();
    assert_refused_before_any_bytes(&builds, &builds.request(42));
}

#[test]
fn refuses_invalid_requests_before_any_bytes() {
    let builds = Builds::new("request");
    let request = builds.request(42);
    let mut no_system = request.package;
    no_system.identity.system.bytes = 0;
    let mut no_fit = request.package;
    no_fit.fit_bytes = 0;
    let mut unaligned = request.package;
    unaligned.identity.system.bytes += 1;
    for invalid in [
        Install { seq: 0, ..request },
        Install {
            seq: u32::MAX,
            ..request
        },
        Install {
            approval_sequence: 0,
            ..request
        },
        Install {
            package: no_system,
            ..request
        },
        Install {
            package: no_fit,
            ..request
        },
        Install {
            package: unaligned,
            ..request
        },
    ] {
        assert_refused_before_any_bytes(&builds, &invalid);
    }
}

#[test]
fn receipt_sequence_wraps_past_the_last_value() {
    let builds = Builds::new("wrap");
    for (seq, accepted, refused) in [
        (0xffff_fffd, [0xffff_fffe, 1], [0xffff_ffff, 0, 2]),
        (0xffff_fffe, [1, 2], [0xffff_ffff, 0, 3]),
        (1, [2, 3], [0, 1, 4]),
    ] {
        let request = builds.request(seq);
        assert_eq!(
            [seq::next(seq), seq::next(seq::next(seq))],
            accepted,
            "{seq:#x}"
        );
        for new_seq in accepted {
            assert_installs(&builds, &request, new_seq);
        }
        for new_seq in refused.into_iter().chain([seq]) {
            assert_refused_after_payload(&builds, &request, request.receipt(new_seq).as_bytes());
        }
    }
}
