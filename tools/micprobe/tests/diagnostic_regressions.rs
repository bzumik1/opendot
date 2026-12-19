use micprobe::cpld::{DirectRead, Fault};
use micprobe::mute_compare::{
    Between, Comparator, Comparison, MAX_GAP_NS, SETTLE_NS, Tally, Verdict,
};
use micprobe::mute_events::{Edge, Poll};
use micprobe::mute_sensor::Status;
use std::io::ErrorKind;

const MS: u64 = 1_000_000;
const OK: Status = Status::PolarityUnverified;
const GONE: Status = Status::OpenFailed(ErrorKind::NotFound);

struct Run {
    comparator: Comparator,
    tally: Tally,
    seq: u64,
}

impl Run {
    fn new() -> Run {
        Run {
            comparator: Comparator::new(),
            tally: Tally::default(),
            seq: 0,
        }
    }

    fn observe(&mut self, direct: Result<DirectRead, Fault>, poll: &Poll, at: u64) -> Comparison {
        let found = self
            .comparator
            .observe(direct.ok(), true, poll, at * MS + 2 * MS);
        self.tally.add(&direct, poll, &found);
        found
    }

    fn direct(&mut self, raw: bool, at: u64) -> Result<DirectRead, Fault> {
        self.seq += 1;
        Ok(DirectRead {
            raw,
            begin_ns: at * MS,
            end_ns: at * MS + MS,
            seq: self.seq,
        })
    }

    fn both(&mut self, raw: bool, evdev: bool, at: u64, edges: &[(bool, u64)]) -> Verdict {
        let direct = self.direct(raw, at);
        self.observe(direct, &poll(OK, Some(evdev), edges), at)
            .verdict
    }

    fn agree(&mut self, at: u64) -> Verdict {
        self.both(true, false, at, &[])
    }

    fn differ(&mut self, at: u64) -> Verdict {
        self.both(false, false, at, &[])
    }
}

fn poll(status: Status, raw: Option<bool>, edges: &[(bool, u64)]) -> Poll {
    Poll {
        readings: Vec::new(),
        edges: edges
            .iter()
            .map(|&(raw, t)| Edge { raw, at_ns: t * MS })
            .collect(),
        raw,
        status,
    }
}

const FRESH: Verdict = Verdict::Settling { for_ns: 0 };

#[test]
fn one_agreement_and_49_outages_of_evdev_fail() {
    let mut run = Run::new();
    assert_eq!(run.agree(1_000), Verdict::Agree);
    for n in 1..50 {
        let at = 1_000 + n * 100;
        let direct = run.direct(true, at);
        let found = run.observe(direct, &poll(GONE, None, &[]), at);
        assert_eq!(found.verdict, Verdict::NoEvdev);
    }
    assert_eq!((run.tally.agree, run.tally.evdev_lost), (1, 49));
    assert!(!run.tally.passed());
    run.agree(6_000);
    assert!(!run.tally.passed(), "a good end does not undo the outages");
}

#[test]
fn only_the_first_verifying_sample_is_free() {
    let verifying = poll(Status::Verifying, Some(false), &[]);
    let mut run = Run::new();
    let direct = run.direct(true, 1_000);
    run.observe(direct, &verifying, 1_000);
    assert!(!run.tally.passed(), "no comparison yet");
    run.agree(1_100);
    assert_eq!(run.tally.evdev_lost, 0);
    assert!(run.tally.passed());
    let direct = run.direct(true, 1_200);
    run.observe(direct, &verifying, 1_200);
    run.agree(1_300);
    assert_eq!(run.tally.evdev_lost, 1);
    assert!(!run.tally.passed(), "a reopen in the middle is a loss");

    let mut run = Run::new();
    let direct = run.direct(true, 1_000);
    run.observe(direct, &poll(GONE, None, &[]), 1_000);
    run.agree(1_100);
    assert!(!run.tally.passed(), "a failed first open is a loss");
}

#[test]
fn evdev_lost_while_the_driver_is_busy_is_still_counted() {
    let mut run = Run::new();
    run.agree(1_000);
    run.observe(Err(Fault::Busy), &poll(GONE, None, &[]), 1_100);
    run.agree(1_200);
    assert_eq!((run.tally.busy, run.tally.evdev_lost), (1, 1));
    assert!(!run.tally.passed());
}

#[test]
fn an_old_direct_read_fails() {
    let mut run = Run::new();
    run.agree(1_000);
    let old = run.direct(true, 1_000);
    let found = run.observe(old, &poll(OK, Some(false), &[]), 1_200);
    assert_eq!(found.verdict, Verdict::StaleDirect);
    run.agree(1_300);
    assert_eq!(run.tally.stale, 1);
    assert!(!run.tally.passed());
}

#[test]
fn the_run_must_end_in_agreement() {
    let mut run = Run::new();
    run.agree(1_000);
    run.differ(1_100);
    assert_eq!(run.tally.end(), "settling:0ms");
    assert!(!run.tally.passed(), "open settling");
    run.agree(1_200);
    assert!(run.tally.passed(), "a closed settling is a normal press");
    run.observe(Err(Fault::Busy), &poll(OK, Some(false), &[]), 1_300);
    assert_eq!(run.tally.end(), "no-direct");
    assert!(!run.tally.passed(), "busy proves nothing");
    run.agree(1_400);
    assert!(run.tally.passed(), "busy in the middle is no fault");
    assert!(!Tally::default().passed());
}

#[test]
fn separate_differences_2999_ms_apart_are_no_mismatch() {
    let mut run = Run::new();
    assert_eq!(run.differ(1_000), FRESH);
    let edges = [(true, 1_100), (false, 3_950)];
    assert_eq!(run.both(false, false, 4_000, &edges), FRESH);
    assert_eq!(run.tally.mismatches, 0);

    let mut run = Run::new();
    assert_eq!(run.differ(1_000), FRESH);
    assert_eq!(run.differ(4_000), FRESH, "the gap alone is enough");
}

#[test]
fn an_edge_to_agreement_between_two_close_reads_starts_again() {
    let mut run = Run::new();
    let mut seen = Vec::new();
    for at in (1_000..=4_000).step_by(100) {
        let edges = [(true, at - 60), (false, at - 30)];
        let edges = if at == 1_900 { &edges[..] } else { &[] };
        seen.push((at, run.both(false, false, at, edges)));
    }
    let first = seen
        .iter()
        .find(|(_, v)| matches!(v, Verdict::Mismatch { .. }));
    assert_eq!(first.unwrap().0, 3_000, "1 s after the edge, not before");
}

#[test]
fn separate_differences_7999_ms_apart_are_no_mismatch() {
    type Break = fn(&mut Run, u64) -> Verdict;
    let breaks: [(Break, Verdict); 3] = [
        (
            |run, at| {
                let poll = poll(OK, Some(false), &[]);
                run.observe(Err(Fault::Busy), &poll, at).verdict
            },
            Verdict::NoDirect,
        ),
        (
            |run, at| {
                let direct = run.direct(false, at);
                let lost = poll(Status::EventsLost, Some(false), &[]);
                run.observe(direct, &lost, at).verdict
            },
            Verdict::NoEvdev,
        ),
        (
            |run, at| {
                let old = run.direct(false, at - 200);
                run.observe(old, &poll(OK, Some(false), &[]), at).verdict
            },
            Verdict::StaleDirect,
        ),
    ];
    for (interrupt, expected) in breaks {
        let mut run = Run::new();
        assert_eq!(run.differ(1_000), FRESH);
        assert_eq!(interrupt(&mut run, 2_000), expected);
        assert_eq!(run.differ(9_000), FRESH);

        let mut run = Run::new();
        for at in (1_000..=9_000).step_by(100) {
            if (at - 1_000) % 900 == 800 {
                assert_eq!(interrupt(&mut run, at), expected);
            } else {
                let found = run.differ(at);
                assert!(matches!(found, Verdict::Settling { .. }), "{at} {found:?}");
            }
        }
        assert!(!run.tally.passed());
    }
}

#[test]
fn an_unbroken_difference_is_still_a_mismatch() {
    let gap = MAX_GAP_NS / MS;
    for every in [20, 100, gap] {
        let mut run = Run::new();
        let seen: Vec<Verdict> = (0..=3_000 / every)
            .map(|n| run.differ(1_000 + n * every))
            .collect();
        assert!(matches!(
            seen.last(),
            Some(Verdict::Mismatch { for_ns }) if *for_ns >= SETTLE_NS
        ));
    }
    let mut run = Run::new();
    for n in 0..5 {
        assert_eq!(run.differ(1_000 + n * (gap + 2)), FRESH);
    }
    assert!(!run.tally.passed(), "too slow to prove, still not a pass");
}

#[test]
fn limit_an_edge_stamped_late_is_seen_as_a_pulse_in_the_next_interval() {
    for (stamp, seen) in [(120, false), (125, true)] {
        let mut run = Run::new();
        run.agree(100);
        let direct = run.direct(true, 200);
        let late = poll(OK, Some(false), &[(true, stamp), (false, stamp + 1)]);
        let found = run.observe(direct, &late, 200);
        assert_eq!(matches!(found.between, Between::PulseSeen { .. }), seen);
        assert_eq!(run.tally.passed(), !seen);
    }
}
