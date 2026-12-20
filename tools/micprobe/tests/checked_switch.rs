mod common;

use micprobe::{
    checked_switch::{CheckedLevel, SwitchGuard},
    cpld::{DirectRead, Fault, MAX_AGE_NS, MAX_SPAN_NS},
    cpld_sysfs::DriverHealth::{self, Busy, Clear, Fault as Failed, Unknown},
    mute::{Gate, MuteReading, Policy},
    mute_events::{Edge, Poll},
    mute_sensor::{Polarity, Status},
    timeline::TimedReading,
};

fn direct(seq: u64) -> DirectRead {
    let begin_ns = seq * 200_000_000;
    DirectRead {
        raw: true,
        begin_ns,
        end_ns: begin_ns + 100,
        seq,
    }
}

fn sample(read: DirectRead, low: bool, polarity: Polarity) -> Poll {
    let raw = read.raw ^ low;
    Poll {
        readings: vec![TimedReading {
            reading: polarity.reading(raw),
            taken_ns: read.end_ns + 1,
        }],
        edges: Vec::new(),
        raw: Some(raw),
        status: if polarity == Polarity::Unverified {
            Status::PolarityUnverified
        } else {
            Status::Ok
        },
    }
}

fn check(guard: &mut SwitchGuard, n: u64, health: DriverHealth) -> CheckedLevel {
    let read = direct(n);
    guard.check(
        Ok(read),
        true,
        &sample(read, true, Polarity::SetMeansMuted),
        health,
        read.end_ns + 2,
    )
}

fn refused(level: CheckedLevel) {
    assert_eq!(level.raw(), None);
    assert_eq!(level.reading().reading, MuteReading::Unknown);
}

#[test]
fn uses_the_earliest_time_and_never_guesses_polarity() {
    for low in [false, true] {
        for raw in [false, true] {
            for polarity in [
                Polarity::SetMeansMuted,
                Polarity::SetMeansUnmuted,
                Polarity::Unverified,
            ] {
                let r = DirectRead { raw, ..direct(1) };
                let p = sample(r, low, polarity);
                let mut guard = SwitchGuard::default();
                let level = guard.check(Ok(r), low, &p, Clear, r.begin_ns + MAX_AGE_NS - 1);
                assert_eq!(level.raw(), Some(raw ^ low));
                assert_eq!(
                    level.reading(),
                    TimedReading {
                        reading: polarity.reading(raw ^ low),
                        taken_ns: r.begin_ns
                    }
                );
            }
        }
    }
}

#[test]
fn bad_health_latches_and_busy_only_blocks_one_sample() {
    for health in [Failed, Unknown, Busy] {
        let mut guard = SwitchGuard::default();
        assert_eq!(
            check(&mut guard, 1, Clear).reading().reading,
            MuteReading::Unmuted
        );
        refused(check(&mut guard, 2, health));
        assert_eq!(check(&mut guard, 3, Clear).raw().is_some(), health == Busy);
    }
    for fault in [
        Fault::IdentityChanged,
        Fault::Busy,
        Fault::BadSequence,
        Fault::Malformed,
    ] {
        let mut guard = SwitchGuard::default();
        let r = direct(1);
        refused(guard.check(
            Err(fault),
            true,
            &sample(r, true, Polarity::SetMeansMuted),
            Clear,
            r.end_ns + 2,
        ));
        assert_eq!(
            check(&mut guard, 2, Clear).raw().is_some(),
            fault == Fault::Busy
        );
    }
}

#[test]
fn neither_matching_endpoints_nor_a_quiet_poll_hide_lost_events() {
    let r = direct(1);
    let p = sample(r, true, Polarity::SetMeansMuted);
    for status in [
        Status::EventsLost,
        Status::IdentityChanged,
        Status::Verifying,
        Status::Changed,
        Status::BadTimestamp,
    ] {
        let mut guard = SwitchGuard::default();
        refused(guard.check(
            Ok(r),
            true,
            &Poll {
                status,
                ..p.clone()
            },
            Clear,
            r.end_ns + 2,
        ));
        assert_eq!(
            check(&mut guard, 2, Clear).raw().is_some(),
            matches!(status, Status::Changed | Status::Verifying)
        );
    }
    let edges = [true, false]
        .map(|raw| Edge {
            raw,
            at_ns: r.end_ns,
        })
        .to_vec();
    for poll in [
        Poll { edges, ..p.clone() },
        Poll {
            raw: Some(true),
            ..p.clone()
        },
        Poll {
            raw: None,
            ..p.clone()
        },
        Poll {
            readings: vec![],
            ..p.clone()
        },
        Poll {
            readings: vec![p.readings[0]; 2],
            ..p.clone()
        },
    ] {
        refused(SwitchGuard::default().check(Ok(r), true, &poll, Clear, r.end_ns + 2));
    }
}

#[test]
fn refuses_replay_and_bad_clock_order() {
    let r = direct(2);
    let p = sample(r, true, Polarity::SetMeansMuted);
    for invalid in [
        DirectRead { seq: 1, ..r },
        DirectRead { begin_ns: 0, ..r },
        DirectRead {
            end_ns: r.begin_ns - 1,
            ..r
        },
        DirectRead {
            end_ns: r.end_ns + 3,
            ..r
        },
        DirectRead {
            begin_ns: r.end_ns - MAX_SPAN_NS - 1,
            ..r
        },
    ] {
        let mut guard = SwitchGuard::default();
        check(&mut guard, 1, Clear);
        refused(guard.check(Ok(invalid), true, &p, Clear, r.end_ns + 2));
        refused(check(&mut guard, 3, Clear));
    }
    for taken_ns in [r.end_ns - 1, r.end_ns + 3] {
        let mut poll = p.clone();
        poll.readings[0].taken_ns = taken_ns;
        refused(SwitchGuard::default().check(Ok(r), true, &poll, Clear, r.end_ns + 2));
    }
    refused(SwitchGuard::default().check(Ok(r), true, &p, Clear, r.begin_ns + MAX_AGE_NS));
}

#[test]
fn a_fault_or_disagreement_closes_an_open_gate_before_the_next_block() {
    for health in [Clear, Failed, Unknown, Busy] {
        let mut gate = Gate::new(Policy::synthetic(96_000), vec![0]);
        for i in 0..100 {
            gate.anchor(micprobe::timeline::Anchor::nominal((i + 1) * 960, 96_000));
            gate.observe(common::at(i as usize * 960, MuteReading::Unmuted));
            gate.process(&mut [vec![12345; 960]]);
        }
        assert!(gate.is_open());
        let r = direct(5);
        let mut poll = sample(r, true, Polarity::SetMeansMuted);
        if health == Clear {
            poll.raw = Some(true);
        }
        let level = SwitchGuard::default().check(Ok(r), true, &poll, health, r.end_ns + 2);
        gate.observe(level.reading());
        assert!(!gate.is_open());
        let mut audio = [vec![12345; 960]];
        gate.process(&mut audio);
        assert!(audio[0].iter().all(|v| *v == 0));
    }
}
