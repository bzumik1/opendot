use super::send;
use micprobe::{
    evdev::{EvdevPairOpener, Syscalls, linux::Kernel},
    mute::MuteReading::{Muted, Unknown, Unmuted},
    mute_events::MuteEvents,
    mute_sensor::{Polarity, Status},
};
use std::path::Path;

pub fn run(path: &Path) {
    let source = |polarity| {
        MuteEvents::new(
            EvdevPairOpener {
                sys: Kernel,
                path: path.into(),
            },
            polarity,
        )
    };
    let mut verified = source(Polarity::SetMeansMuted);
    let mut unknown = source(Polarity::Unverified);
    let now = || Kernel.monotonic_ns().unwrap();
    let mut sample = |status, revoked, readings: &[_]| {
        let mut closed = false;
        let poll = verified.poll_guarded(now, || closed = true);
        assert_eq!(
            (poll.status, closed, poll.raw),
            (status, revoked, Some(false))
        );
        assert_eq!(
            poll.readings.iter().map(|r| r.reading).collect::<Vec<_>>(),
            readings
        );
        let other = unknown.poll_guarded(now, || {});
        assert_eq!(other.readings.len(), 1);
        assert_eq!(other.readings[0].reading, Unknown);
        assert_eq!(other.edges, poll.edges);
        poll.edges
    };
    assert!(sample(Status::Verifying, true, &[Unknown]).is_empty());
    assert!(sample(Status::Ok, false, &[Unmuted]).is_empty());
    send("mute-down");
    assert!(sample(Status::Changed, true, &[Unknown]).is_empty());
    assert!(sample(Status::Changed, true, &[Unknown]).is_empty());
    for command in ["mute", "mute-up", "mute-down", "open", "mute-up"] {
        send(command);
    }
    let cycle = sample(Status::Changed, true, &[Muted, Unknown]);
    assert_eq!(cycle.len(), 2);
    assert!(cycle[0].raw && !cycle[1].raw);
    assert!(sample(Status::Ok, false, &[Unmuted]).is_empty());
    let start = now();
    send("mute");
    send("open");
    let end = now();
    let edges = sample(Status::Changed, true, &[Muted]);
    assert_eq!(edges.len(), 2);
    assert!(edges[0].raw && !edges[1].raw);
    assert!(edges[0].at_ns + 999 >= start);
    assert!(edges[0].at_ns <= edges[1].at_ns && edges[1].at_ns <= end);
    assert!(sample(Status::Ok, false, &[Unmuted]).is_empty());
    send("mute");
    send("open");
    send("flood");
    assert!(sample(Status::EventsLost, true, &[Unknown]).is_empty());
    assert!(sample(Status::Ok, false, &[Unmuted]).is_empty());
    println!("INPUT-EDGES short=1 lost=1 unverified=1");
}
