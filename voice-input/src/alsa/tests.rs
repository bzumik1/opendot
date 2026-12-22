#[cfg(opendot_ul9)]
use super::live::{RouteProfile, Sku};
#[cfg(opendot_ul9)]
pub(super) const PROFILES: [RouteProfile; 3] = [
    RouteProfile::WithReferences(Sku::Tlv320adc5140),
    RouteProfile::WithReferences(Sku::Ak5704),
    RouteProfile::TiCaptureOnly,
];

mod fake;
pub(super) use fake::clock_gettime;

use super::{OpenError, PERIOD, Stream, identity};
use crate::{FRAME_BYTES, capture::Fault};
#[cfg(opendot_ul9)]
pub(super) use fake::Cut;
use fake::{Fail, Hardware, How, Record};

const EIO: i32 = -libc::EIO;
const ENODEV: i32 = -libc::ENODEV;
const ENXIO: i32 = -libc::ENXIO;

const TARGETS: [(identity::Target, Hardware); 2] = [
    (
        identity::UL9,
        Hardware {
            card: c"mtsndcard",
            card_name: c"mt-snd-card",
            driver: c"mt-snd-card",
            device: 9,
            pcm: c"UL9 Capture (*)",
            pcm_name: c"",
            address: c"hw:0,9,0",
        },
    ),
    (
        identity::LOOPBACK,
        Hardware {
            card: c"Loopback",
            card_name: c"Loopback",
            driver: c"Loopback",
            device: 1,
            pcm: c"Loopback PCM",
            pcm_name: c"Loopback PCM",
            address: c"hw:0,1,0",
        },
    ),
];

fn fail(name: &'static str, nth: usize, how: How) -> Fail {
    Fail { name, nth, how }
}

fn code(name: &'static str, code: i32) -> Fail {
    fail(name, 1, How::Code(code))
}

fn count(record: &Record, name: &str) -> usize {
    record.calls.iter().filter(|n| **n == name).count()
}

fn finished(fails: &[Fail]) -> Record {
    let record = fake::record();
    assert_eq!(record.hits, fails.len(), "{fails:?}");
    assert!(record.live.is_empty(), "{fails:?}: {:?}", record.live);
    assert!(record.misuse.is_empty(), "{fails:?}: {:?}", record.misuse);
    record
}

fn refused(target: &(identity::Target, Hardware), fails: &[Fail], error: OpenError) -> Record {
    fake::install(target.1, fails);
    assert_eq!(Stream::start(&target.0).err(), Some(error), "{fails:?}");
    let record = finished(fails);
    let started = count(&record, "snd_pcm_start");
    assert_eq!(count(&record, "snd_pcm_drop"), started, "{fails:?}");
    record
}

fn opened(target: &(identity::Target, Hardware), fails: &[Fail]) -> Stream {
    fake::install(target.1, fails);
    Stream::start(&target.0).unwrap()
}

fn tail(record: &Record) -> &[&'static str] {
    let start = record.calls.iter().position(|n| *n == "snd_pcm_start");
    &record.calls[start.unwrap()..]
}

const STOPPED: [&str; 4] = [
    "snd_pcm_start",
    "snd_pcm_drop",
    "snd_pcm_status_free",
    "snd_pcm_close",
];

#[test]
fn every_call_of_a_start_can_fail_without_a_leak_or_a_later_step() {
    for target in &TARGETS {
        let stream = opened(target, &[]);
        let good = fake::record();
        assert_eq!(stream.close(), Ok(()));
        finished(&[]);
        let opening = good.fallible.iter().position(|s| s.0 == "snd_pcm_open");
        for step in [
            ("snd_ctl_open", 2),
            ("snd_ctl_close", 2),
            ("snd_pcm_info", 2),
            ("snd_pcm_hw_params_current", 1),
            ("snd_pcm_sw_params_current", 2),
            ("snd_pcm_prepare", 1),
        ] {
            assert!(good.fallible.contains(&step), "{step:?}");
        }
        assert_eq!(good.fallible.last(), Some(&("snd_pcm_start", 1)));

        for (at, &(name, nth)) in good.fallible.iter().enumerate() {
            let record = refused(
                target,
                &[fail(name, nth, How::Code(EIO))],
                OpenError::Backend(Fault::Errno(EIO)),
            );
            assert_eq!(record.fallible[..=at], good.fallible[..=at]);
            for (later, _) in &record.fallible[at + 1..] {
                assert!(
                    ["snd_ctl_close", "snd_pcm_drop", "snd_pcm_close"].contains(later),
                    "{later} after {name} {nth}"
                );
            }
            let closes = usize::from(Some(at) > opening);
            assert_eq!(count(&record, "snd_pcm_close"), closes, "{name} {nth}");
            if closes == 1 {
                assert_eq!(record.calls.last(), Some(&"snd_pcm_close"));
            }
        }
    }
}

#[test]
fn a_null_handle_is_refused_and_never_released() {
    for target in &TARGETS {
        for (name, times, error) in [
            ("snd_ctl_open", 2, OpenError::Card),
            ("snd_pcm_open", 1, OpenError::Device),
            (
                "snd_ctl_card_info_malloc",
                2,
                OpenError::Backend(Fault::Buffer),
            ),
            ("snd_pcm_info_malloc", 4, OpenError::Backend(Fault::Buffer)),
            (
                "snd_pcm_hw_params_malloc",
                1,
                OpenError::Backend(Fault::Buffer),
            ),
            (
                "snd_pcm_sw_params_malloc",
                1,
                OpenError::Backend(Fault::Buffer),
            ),
            (
                "snd_pcm_status_malloc",
                1,
                OpenError::Backend(Fault::Buffer),
            ),
        ] {
            for nth in 1..=times {
                refused(target, &[fail(name, nth, How::Null)], error);
            }
        }
    }
}

#[test]
fn a_changed_identity_is_refused_at_every_check() {
    for target in &TARGETS {
        for (name, times, error) in [
            ("snd_ctl_type", 2, OpenError::NotHardware),
            ("snd_pcm_type", 1, OpenError::NotHardware),
            ("snd_ctl_card_info_get_card", 2, OpenError::Card),
            ("snd_ctl_card_info_get_id", 2, OpenError::Card),
            ("snd_ctl_card_info_get_name", 2, OpenError::Card),
            ("snd_ctl_card_info_get_driver", 2, OpenError::Card),
            ("snd_pcm_info_get_card", 4, OpenError::Device),
            ("snd_pcm_info_get_device", 4, OpenError::Device),
            ("snd_pcm_info_get_subdevice", 4, OpenError::Device),
            ("snd_pcm_info_get_stream", 4, OpenError::Device),
            ("snd_pcm_info_get_id", 4, OpenError::Device),
            ("snd_pcm_info_get_name", 4, OpenError::Device),
        ] {
            for nth in 1..=times {
                for how in [How::Wrong, How::Null] {
                    let record = refused(target, &[fail(name, nth, how)], error);
                    assert_eq!(count(&record, "snd_pcm_start"), 0);
                    assert_eq!(
                        count(&record, "snd_pcm_close"),
                        count(&record, "snd_pcm_open")
                    );
                }
            }
        }
    }
}

#[test]
fn parameters_that_read_back_differently_close_the_pcm() {
    for target in &TARGETS {
        for (name, times) in [
            ("snd_pcm_hw_params_get_access", 2),
            ("snd_pcm_hw_params_get_format", 2),
            ("snd_pcm_hw_params_get_channels", 2),
            ("snd_pcm_hw_params_get_rate", 2),
            ("snd_pcm_hw_params_get_period_size", 2),
            ("snd_pcm_hw_params_get_periods", 2),
            ("snd_pcm_hw_params_get_buffer_size", 2),
            ("snd_pcm_sw_params_get_tstamp_mode", 1),
            ("snd_pcm_sw_params_get_tstamp_type", 1),
            ("snd_pcm_sw_params_get_avail_min", 1),
        ] {
            for nth in 1..=times {
                let record = refused(
                    target,
                    &[fail(name, nth, How::Wrong)],
                    OpenError::Backend(Fault::Geometry),
                );
                assert_eq!(count(&record, "snd_pcm_prepare"), 0);
                assert_eq!(count(&record, "snd_pcm_close"), 1);
            }
        }
    }
}

#[test]
fn a_failed_cleanup_does_not_hide_the_first_error() {
    for target in &TARGETS {
        refused(
            target,
            &[
                fail("snd_ctl_card_info", 1, How::Code(EIO)),
                code("snd_ctl_close", ENXIO),
            ],
            OpenError::Backend(Fault::Errno(EIO)),
        );
        let record = refused(
            target,
            &[
                fail("snd_pcm_info", 2, How::Code(ENODEV)),
                code("snd_pcm_close", ENXIO),
            ],
            OpenError::Backend(Fault::Errno(ENODEV)),
        );
        assert_eq!(count(&record, "snd_pcm_close"), 1);
        let record = refused(
            target,
            &[
                code("snd_pcm_start", -libc::EPIPE),
                code("snd_pcm_drop", ENODEV),
                code("snd_pcm_close", ENXIO),
            ],
            OpenError::Backend(Fault::Xrun),
        );
        assert_eq!(tail(&record), STOPPED);
    }
}

#[test]
fn close_halts_frees_and_closes_once_and_reports_the_first_failure() {
    let halt = code("snd_pcm_drop", ENODEV);
    let close = code("snd_pcm_close", ENXIO);
    for target in &TARGETS {
        for (fails, result) in [
            (vec![], Ok(())),
            (vec![halt], Err(Fault::Errno(ENODEV))),
            (vec![code("snd_pcm_drop", -libc::EPIPE)], Err(Fault::Xrun)),
            (vec![close], Err(Fault::Errno(ENXIO))),
            (vec![halt, close], Err(Fault::Errno(ENODEV))),
        ] {
            assert_eq!(opened(target, &fails).close(), result, "{fails:?}");
            assert_eq!(tail(&finished(&fails)), STOPPED, "{fails:?}");
            drop(opened(target, &fails));
            assert_eq!(tail(&finished(&fails)), STOPPED, "{fails:?}");
        }
    }
}

#[test]
fn a_capture_fault_halts_once_and_close_keeps_the_halt_result() {
    let halt = code("snd_pcm_drop", ENODEV);
    for target in &TARGETS {
        for (first, fault) in [
            (code("snd_pcm_wait", 0), Fault::Timeout),
            (code("snd_pcm_wait", 2), Fault::State),
            (code("snd_pcm_wait", -libc::EPIPE), Fault::Xrun),
            (code("clock_gettime", -1), Fault::Errno(EIO)),
            (code("snd_pcm_status", ENODEV), Fault::Errno(ENODEV)),
            (fail("snd_pcm_status_get_state", 1, How::Wrong), Fault::Xrun),
        ] {
            for (fails, result) in [
                (vec![first], Ok(())),
                (vec![first, halt], Err(Fault::Errno(ENODEV))),
            ] {
                let mut stream = opened(target, &fails);
                let mut bytes = vec![0xa5; PERIOD * FRAME_BYTES];
                assert_eq!(stream.period(&mut bytes).err(), Some(fault), "{fails:?}");
                assert!(bytes.iter().all(|b| *b == 0));
                assert_eq!(count(&fake::record(), "snd_pcm_drop"), 1);
                assert_eq!(stream.period(&mut bytes).err(), Some(fault), "{fails:?}");
                assert_eq!(stream.close(), result, "{fails:?}");
                let record = finished(&fails);
                assert_eq!(count(&record, "snd_pcm_wait"), 1);
                assert_eq!(record.calls[record.calls.len() - 3..], STOPPED[1..]);
            }
        }
    }
}

#[test]
fn failed_reads_discard_partial_audio_and_never_retry() {
    for target in &TARGETS {
        for nth in [1, 3] {
            for (rc, expected) in [
                (-libc::EPIPE, Fault::Xrun),
                (-libc::EAGAIN, Fault::Errno(-libc::EAGAIN)),
                (EIO, Fault::Errno(EIO)),
                (0, Fault::Short(0)),
                (1919, Fault::Short(1919)),
                (1921, Fault::Short(1921)),
            ] {
                let fails = [
                    fail("snd_pcm_readi", nth, How::Code(rc)),
                    code("snd_pcm_drop", ENODEV),
                ];
                let mut stream = opened(target, &fails);
                let mut bytes = vec![0; PERIOD * FRAME_BYTES];
                for _ in 1..nth {
                    stream.period(&mut bytes).unwrap();
                    assert!(bytes.iter().all(|b| *b == 0x71));
                }
                for _ in 0..2 {
                    bytes.fill(0xa5);
                    assert_eq!(stream.period(&mut bytes).err(), Some(expected));
                    assert!(bytes.iter().all(|b| *b == 0));
                    let record = fake::record();
                    for name in ["snd_pcm_wait", "snd_pcm_status", "snd_pcm_readi"] {
                        assert_eq!(count(&record, name), nth);
                    }
                    assert_eq!(count(&record, "snd_pcm_drop"), 1);
                }
                assert_eq!(stream.close(), Err(Fault::Errno(ENODEV)));
                let record = finished(&fails);
                assert_eq!(record.calls[record.calls.len() - 3..], STOPPED[1..]);
            }
        }
    }
}

#[cfg(opendot_ul9)]
#[test]
fn missing_mute_evidence_never_opens_alsa() {
    use super::live::{Error, Ul9};
    use std::{io::ErrorKind, path::Path};
    for profile in PROFILES {
        fake::install(TARGETS[0].1, &[]);
        for mic in 0..3 {
            assert!(
                matches!(Ul9::open_with_profile(Path::new(""), Path::new(""), profile, mic), Err(Error::Switch(e)) if e.kind() == ErrorKind::Unsupported)
            );
        }
        assert!(matches!(
            Ul9::open_with_profile(Path::new(""), Path::new(""), profile, 3),
            Err(Error::Configuration)
        ));
        assert!(finished(&[]).calls.is_empty());
    }
}

#[cfg(opendot_ul9)]
#[test]
fn a_board_without_its_own_mute_evidence_never_opens_alsa() {
    use super::live::{Error, RouteProfile, Ul9};
    use micprobe::{board, frame::Sku, mute::Evidence, mute_sensor::Polarity};
    use std::{
        fs, io,
        num::NonZeroU32,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
    };

    struct Sys(PathBuf);
    impl Drop for Sys {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let sys = |label: &str, clients: &[(&str, &str, &str)]| {
        let root =
            Sys(std::env::temp_dir()
                .join(format!("voice-input-board-{label}-{}", std::process::id())));
        for (address, name, driver) in clients {
            let client = root.0.join("bus/i2c/devices").join(address);
            let bound = root.0.join("bus/i2c/drivers").join(driver);
            fs::create_dir_all(&client).unwrap();
            fs::create_dir_all(&bound).unwrap();
            fs::write(client.join("name"), format!("{name}\n")).unwrap();
            symlink(bound, client.join("driver")).unwrap();
        }
        root
    };
    let converter = ("3-004c", "tlv320adc5140", "tlv320adcx140-codec");
    let ring = ("0-0031", "lp5036", "lp50xx");
    let ti = sys("ti", &[converter, ring]);
    let akm = sys("akm", &[("3-0010", "ak5704", "ak5704"), ring]);
    let other = sys(
        "other",
        &[converter, ("0-0031", "is31fl3246", "is31fl3246")],
    );
    let none = sys("none", &[]);
    let refusal = |profile, sys: &Path, polarity| {
        let evidence = Evidence {
            polarity,
            latency_bound_ms: NonZeroU32::new(120),
        };
        fake::install(TARGETS[0].1, &[]);
        let opened = Ul9::prepare_behind(profile, 0, false, true, |sku| {
            board::admitted(evidence, sku, sys, |_| Ok(true))?;
            Err(io::Error::other("the board passed"))
        });
        assert!(finished(&[]).calls.is_empty());
        match opened {
            Err(Error::Switch(e)) => e.to_string(),
            _ => panic!("no refusal at the mute switch"),
        }
    };
    const REFUSED: &str = "unverified microphone mute switch on this board variant";
    for polarity in [Polarity::SetMeansMuted, Polarity::SetMeansUnmuted] {
        let akm_profile = RouteProfile::WithReferences(Sku::Ak5704);
        let ti_profiles = [
            RouteProfile::WithReferences(Sku::Tlv320adc5140),
            RouteProfile::TiCaptureOnly,
        ];
        for sys in [&ti, &akm, &other, &none] {
            assert_eq!(refusal(akm_profile, &sys.0, polarity), REFUSED);
        }
        for profile in ti_profiles {
            for sys in [&akm, &other, &none] {
                assert_eq!(refusal(profile, &sys.0, polarity), REFUSED);
            }
            assert_eq!(refusal(profile, &ti.0, polarity), "the board passed");
        }
    }
}

#[cfg(opendot_ul9)]
pub(super) fn with_ul9(profile: RouteProfile, xrun: bool, resumed: bool, run: impl FnOnce()) {
    let faults = if xrun {
        vec![fail("snd_pcm_wait", 61, How::Code(-libc::EPIPE))]
    } else {
        vec![]
    };
    fake::install(TARGETS[0].1, &faults);
    fake::set_profile(profile);
    run();
    let record = finished(&faults);
    let streams = if resumed { 2 } else { 1 };
    for call in ["snd_pcm_start", "snd_pcm_drop", "snd_pcm_close"] {
        assert_eq!(count(&record, call), streams);
    }
    assert_eq!(
        count(&record, "snd_pcm_wait"),
        if resumed { 121 } else { 61 }
    );
}

#[cfg(opendot_ul9)]
pub(super) fn with_cut_ul9(
    sku: micprobe::frame::Sku,
    cuts: &[Cut],
    stop_faults: &[(&'static str, usize)],
    streams: usize,
    run: impl FnOnce(),
) {
    let faults: Vec<Fail> = stop_faults
        .iter()
        .map(|&(name, nth)| fail(name, nth, How::Code(EIO)))
        .collect();
    fake::install(TARGETS[0].1, &faults);
    fake::set_routes(sku);
    fake::set_cuts(cuts);
    run();
    let record = finished(&faults);
    for call in ["snd_pcm_start", "snd_pcm_drop", "snd_pcm_close"] {
        assert_eq!(count(&record, call), streams, "{call}");
    }
}

#[cfg(opendot_ul9)]
pub(super) fn with_idle_ul9(sku: micprobe::frame::Sku, run: impl FnOnce(fn())) {
    fake::install(TARGETS[0].1, &[]);
    fake::set_routes(sku);
    run(|| assert!(fake::record().calls.is_empty()));
    let record = finished(&[]);
    for call in ["snd_pcm_start", "snd_pcm_drop", "snd_pcm_close"] {
        assert_eq!(count(&record, call), 1);
    }
    assert_eq!(count(&record, "snd_pcm_readi"), 0);
}

#[cfg(opendot_ul9)]
#[test]
fn ul9_rejects_every_wrong_route_before_capture() {
    for profile in PROFILES {
        let start = || {
            Stream::start_checked(&identity::UL9, |ctl| unsafe {
                super::routes::verify(ctl, profile)
            })
        };
        for i in 1..=76 {
            let faults = [fail("snd_ctl_elem_read", i, How::Wrong)];
            fake::install(TARGETS[0].1, &faults);
            fake::set_profile(profile);
            assert_eq!(start().err(), Some(OpenError::Routing));
            let record = finished(&faults);
            assert_eq!(count(&record, "snd_pcm_start"), 0);
            assert_eq!(count(&record, "snd_pcm_open"), usize::from(i > 38));
        }
        for call in ["snd_ctl_elem_read", "snd_ctl_elem_info"] {
            for i in [1, 38, 39, 76] {
                let faults = [fail(call, i, How::Code(EIO))];
                fake::install(TARGETS[0].1, &faults);
                fake::set_profile(profile);
                assert!(start().is_err());
                assert_eq!(count(&finished(&faults), "snd_pcm_start"), 0);
            }
        }
        for other in PROFILES.into_iter().filter(|other| *other != profile) {
            fake::install(TARGETS[0].1, &[]);
            fake::set_profile(other);
            assert_eq!(start().err(), Some(OpenError::Routing));
            assert_eq!(count(&finished(&[]), "snd_pcm_open"), 0);
        }
    }
}

#[cfg(opendot_ul9)]
pub(super) fn with_changed_routes(run: impl Fn()) {
    for fault in [
        fail("snd_ctl_elem_read", 77, How::Wrong),
        fail("snd_ctl_elem_read", 152, How::Wrong),
        fail("extra_control", 3, How::Wrong),
        fail("extra_control", 4, How::Wrong),
        fail("snd_ctl_elem_list", 4, How::Code(EIO)),
    ] {
        fake::install(TARGETS[0].1, &[fault]);
        fake::set_profile(RouteProfile::TiCaptureOnly);
        run();
        let record = finished(&[fault]);
        assert_eq!(count(&record, "snd_pcm_start"), 1);
        assert_eq!(
            count(&record, "snd_pcm_open"),
            count(&record, "snd_pcm_close")
        );
    }
}

#[cfg(opendot_ul9)]
#[test]
fn revoked_demand_prevents_open_or_start_after_route_checks() {
    for stop in 1..=2 {
        fake::install(TARGETS[0].1, &[]);
        fake::set_profile(RouteProfile::TiCaptureOnly);
        let mut calls = 0;
        let result = Stream::start_guarded(
            &identity::UL9,
            |ctl| unsafe { super::routes::verify(ctl, RouteProfile::TiCaptureOnly) },
            || {
                calls += 1;
                calls < stop
            },
        );
        assert!(matches!(result, Err(OpenError::Backend(Fault::State))));
        let record = finished(&[]);
        assert_eq!(calls, stop);
        assert_eq!(count(&record, "snd_pcm_open"), stop - 1);
        assert_eq!(count(&record, "snd_pcm_close"), stop - 1);
        assert_eq!(count(&record, "snd_pcm_start"), 0);
    }
}
