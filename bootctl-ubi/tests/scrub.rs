use bootctl_ubi::scrub::{BOOT_BYTES, WEEK, Weekly, poll_saved, read_pair};
use std::fs;
use std::io::{self, Cursor, ErrorKind, Read};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[test]
fn invalid_lengths_refuse_both_before_any_read() {
    for lengths in [[0, 1], [1, 0], [1, BOOT_BYTES + 1], [u64::MAX, 1]] {
        let mut a = Cursor::new([0]);
        let mut b = Cursor::new([0]);
        assert_eq!(
            read_pair(&mut a, &mut b, lengths).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!((a.position(), b.position()), (0, 0));
    }
}

struct Short {
    remaining: u64,
    interrupt: bool,
}

impl Read for Short {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        assert!(buf.len() <= 16 * 1024);
        if std::mem::take(&mut self.interrupt) {
            return Err(ErrorKind::Interrupted.into());
        }
        let count = buf.len().min(4093).min(self.remaining as usize);
        buf[..count].fill(42);
        self.remaining -= count as u64;
        Ok(count)
    }
}

#[test]
fn both_full_and_partial_volumes_stop_at_the_limit_despite_short_reads() {
    let mut a = Short {
        remaining: BOOT_BYTES + 1,
        interrupt: true,
    };
    let mut b = Short {
        remaining: 11_295_819,
        interrupt: true,
    };
    read_pair(&mut a, &mut b, [BOOT_BYTES, 11_295_818]).unwrap();
    assert_eq!((a.remaining, b.remaining), (1, 1));
}

#[test]
fn a_truncated_volume_never_counts_as_a_scan() {
    for lengths in [[2, 1], [1, 2]] {
        let mut schedule = Weekly::default();
        let err = schedule
            .poll(Duration::ZERO, || {
                read_pair(&mut &[0][..], &mut &[0][..], lengths)
            })
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
        assert_eq!(schedule.last_success(), None);
    }
}

#[test]
fn a_completed_pass_survives_resume_and_missed_weeks_do_not_stack() {
    let start = Duration::from_secs(1234);
    let mut schedule = Weekly::default();
    assert!(schedule.poll(start, || Ok(())).unwrap());
    let mut schedule = Weekly::resume(schedule.last_success().unwrap());
    assert!(
        !schedule
            .poll(start + WEEK - Duration::from_nanos(1), || panic!())
            .unwrap()
    );
    assert!(schedule.poll(start + WEEK, || Ok(())).unwrap());
    assert!(schedule.poll(start + WEEK * 8, || Ok(())).unwrap());
    assert!(!schedule.poll(start + WEEK * 8, || panic!()).unwrap());
    assert_eq!(schedule.last_success(), Some(start + WEEK * 8));
}

#[test]
fn the_clock_cannot_wrap_or_move_behind_the_last_attempt() {
    let mut schedule = Weekly::resume(Duration::MAX);
    assert!(!schedule.poll(Duration::MAX, || panic!()).unwrap());
    assert_eq!(
        schedule
            .poll(Duration::ZERO, || panic!())
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
}

#[test]
fn a_read_error_on_b_preserves_success_and_delays_the_next_attempt() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(libc::EIO))
        }
    }
    let mut schedule = Weekly::resume(Duration::ZERO);
    let err = schedule
        .poll(WEEK, || read_pair(&mut &[0][..], &mut Broken, [1, 1]))
        .unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::EIO));
    assert_eq!(schedule.last_success(), Some(Duration::ZERO));
    assert!(
        !schedule
            .poll(WEEK + Duration::from_secs(3599), || panic!())
            .unwrap()
    );
    let retry = WEEK + Duration::from_secs(3600);
    assert!(schedule.poll(retry, || Ok(())).unwrap());
    assert_eq!(schedule.last_success(), Some(retry));
    assert!(
        !schedule
            .poll(retry + Duration::from_secs(3600), || panic!())
            .unwrap()
    );
}

const HOUR: Duration = Duration::from_secs(3600);
const START: Duration = Duration::new(1234, 567);
const DEATH_DIR: &str = "SCRUB_DEATH_DIR";

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("scrub-{}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn state(&self) -> PathBuf {
        self.0.join("weekly")
    }

    fn staged(&self) -> PathBuf {
        self.0.join("weekly.new")
    }

    fn scans(&self, now: Duration) -> bool {
        let mut called = false;
        let scanned = poll_saved(&self.0, now, || {
            called = true;
            Ok(())
        })
        .unwrap();
        assert_eq!(scanned, called);
        scanned
    }

    fn refuses(&self, now: Duration) -> io::Error {
        poll_saved(&self.0, now, || panic!("scanned")).unwrap_err()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn state(success: [u64; 3], attempt: [u64; 3]) -> Vec<u8> {
    let mut bytes = b"ODSCRUB1".to_vec();
    for [present, secs, nanos] in [success, attempt] {
        bytes.extend((present as u32).to_le_bytes());
        bytes.extend((nanos as u32).to_le_bytes());
        bytes.extend(secs.to_le_bytes());
    }
    seal(bytes)
}

fn seal(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.extend(bootctl::crc::crc32(&bytes).to_le_bytes());
    bytes
}

#[test]
fn a_saved_pass_is_checkpointed_before_and_after_the_scan() {
    let dir = Dir::new("pass");
    let start = [1, 1234, 567];
    let scanned = poll_saved(&dir.0, START, || {
        assert_eq!(fs::read(dir.state()).unwrap(), state([0; 3], start));
        assert!(!dir.staged().exists());
        Ok(())
    });
    assert!(scanned.unwrap());
    assert_eq!(fs::read(dir.state()).unwrap(), state(start, [0; 3]));
    assert!(!dir.staged().exists());
    assert!(!dir.scans(START + WEEK - Duration::from_nanos(1)));
    assert!(dir.scans(START + WEEK));
    assert!(dir.scans(START + WEEK * 8));
    assert!(!dir.scans(START + WEEK * 8));
}

#[test]
fn a_saved_failure_keeps_the_last_success_and_retries_after_an_hour() {
    let dir = Dir::new("failure");
    assert!(dir.scans(START));
    let due = START + WEEK;
    let err = poll_saved(&dir.0, due, || Err(io::Error::from_raw_os_error(libc::EIO)));
    assert_eq!(err.unwrap_err().raw_os_error(), Some(libc::EIO));
    assert_eq!(
        fs::read(dir.state()).unwrap(),
        state([1, 1234, 567], [1, due.as_secs(), 567])
    );
    assert!(!dir.scans(due + HOUR - Duration::from_nanos(1)));
    assert!(dir.scans(due + HOUR));
    assert!(!dir.scans(due + HOUR * 2));
}

#[test]
fn a_process_that_dies_in_the_scan_leaves_its_attempt() {
    if let Some(dir) = std::env::var_os(DEATH_DIR) {
        let _ = poll_saved(Path::new(&dir), START, || std::process::exit(42));
        panic!("the scan did not run");
    }
    let dir = Dir::new("death");
    let exe = std::env::current_exe().unwrap();
    let mut command = if let Some(runner) = std::env::var_os("OPENDOT_SCRUB_TEST_RUNNER") {
        let mut command = Command::new(runner);
        command.arg(exe);
        command
    } else {
        Command::new(exe)
    };
    let child = command
        .args([
            "--exact",
            "a_process_that_dies_in_the_scan_leaves_its_attempt",
        ])
        .env(DEATH_DIR, &dir.0)
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(42), "{child:?}");
    assert!(!dir.scans(START + HOUR - Duration::from_nanos(1)));
    assert!(dir.scans(START + HOUR));
    assert!(!dir.scans(START + HOUR * 2));
}

#[test]
fn a_leftover_staged_state_is_ignored_and_replaced() {
    let dir = Dir::new("leftover");
    fs::write(dir.staged(), b"torn").unwrap();
    assert!(dir.scans(START));
    fs::write(dir.staged(), b"torn").unwrap();
    assert!(!dir.scans(START));
    assert!(dir.scans(START + WEEK));
    assert!(!dir.staged().exists());
}

#[test]
fn a_saved_clock_cannot_move_behind_the_last_success_or_attempt() {
    let dir = Dir::new("clock");
    for bytes in [
        state([1, 100, 0], [0; 3]),
        state([0; 3], [1, 100, 0]),
        state([1, 50, 0], [1, 100, 0]),
    ] {
        fs::write(dir.state(), &bytes).unwrap();
        let err = dir.refuses(Duration::from_secs(99));
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert_eq!(fs::read(dir.state()).unwrap(), bytes);
    }
}

#[test]
fn broken_saved_bytes_refuse_the_scan_and_stay_untouched() {
    let dir = Dir::new("broken");
    let good = state([1, 50, 0], [1, 100, 0]);
    let mut broken = vec![
        state([0; 3], [0; 3]),
        state([1, 101, 0], [1, 100, 0]),
        state([2, 50, 0], [0; 3]),
        state([1, 50, 1_000_000_000], [0; 3]),
        state([1, 50, 0], [0, 100, 0]),
        seal([b"ODSCRUB2", &good[8..40]].concat()),
        [&good[..], &[0]].concat(),
        vec![0; 1 << 20],
    ];
    broken.extend((0..good.len()).map(|n| good[..n].to_vec()));
    broken.extend((0..good.len() * 8).map(|bit| {
        let mut bytes = good.clone();
        bytes[bit / 8] ^= 1 << (bit % 8);
        bytes
    }));
    for bytes in broken {
        fs::write(dir.state(), &bytes).unwrap();
        let err = dir.refuses(START + WEEK);
        assert_eq!(err.kind(), ErrorKind::InvalidData, "{:?}", bytes.get(..44));
        assert!(fs::read(dir.state()).unwrap() == bytes);
    }
    fs::write(dir.state(), good).unwrap();
    assert!(dir.scans(START + WEEK));
}

#[test]
fn links_and_special_files_refuse_the_scan() {
    let dir = Dir::new("links");
    let other = dir.0.join("other");
    let good = state([1, 50, 0], [0; 3]);

    symlink(&other, dir.state()).unwrap();
    assert_eq!(dir.refuses(START).raw_os_error(), Some(libc::ELOOP));
    fs::write(&other, &good).unwrap();
    assert_eq!(dir.refuses(START + WEEK).raw_os_error(), Some(libc::ELOOP));
    fs::remove_file(dir.state()).unwrap();

    fs::hard_link(&other, dir.state()).unwrap();
    assert_eq!(dir.refuses(START + WEEK).kind(), ErrorKind::InvalidData);
    fs::remove_file(dir.state()).unwrap();

    fs::create_dir(dir.state()).unwrap();
    assert_eq!(dir.refuses(START).kind(), ErrorKind::InvalidData);
    fs::remove_dir(dir.state()).unwrap();

    fs::hard_link(&other, dir.staged()).unwrap();
    assert_eq!(dir.refuses(START).kind(), ErrorKind::InvalidData);
    fs::remove_file(dir.staged()).unwrap();

    symlink(&other, dir.staged()).unwrap();
    assert_eq!(dir.refuses(START).kind(), ErrorKind::InvalidData);
    assert!(!dir.state().exists());
    assert_eq!(fs::read(&other).unwrap(), good);
}

#[test]
fn a_missing_or_linked_directory_refuses_the_scan() {
    let dir = Dir::new("directory");
    let path = dir.0.join("inner");
    let poll = || poll_saved(&path, START, || panic!("scanned")).unwrap_err();
    assert_eq!(poll().kind(), ErrorKind::NotFound);
    symlink(&dir.0, &path).unwrap();
    poll();
    assert!(!dir.state().exists());
}

#[test]
fn an_unsaved_success_fails_and_leaves_the_attempt() {
    let dir = Dir::new("unsaved");
    let err = poll_saved(&dir.0, START, || fs::create_dir(dir.staged())).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert_eq!(
        fs::read(dir.state()).unwrap(),
        state([0; 3], [1, 1234, 567])
    );
    fs::remove_dir(dir.staged()).unwrap();
    assert!(!dir.scans(START + HOUR - Duration::from_nanos(1)));
    assert!(dir.scans(START + HOUR));
}
