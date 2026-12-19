use bootctl_ubi::scrub::{BOOT_BYTES, WEEK, Weekly, read_pair};
use std::io::{self, Cursor, ErrorKind, Read};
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
