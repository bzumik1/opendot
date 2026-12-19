use micprobe::cpld::{
    CpldDevice, CpldIdentity, CpldOpener, CpldSensor, DirectRead, Errno, Fault, MAX_AGE_NS,
    MAX_SPAN_NS, MUTE_MASK, MUTE_REGISTER, Model, Report,
};
use micprobe::mute_compare::{Between, Comparator, SETTLE_NS, Verdict};
use micprobe::mute_events::{Edge, Poll};
use micprobe::mute_sensor::Status;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;

const MS: u64 = 1_000_000;
const START: u64 = 10_000 * MS;
const TRANSFER: u64 = MS / 2;
const EBUSY: i32 = 16;
const ENODEV: i32 = 19;
const ENXIO: i32 = 6;
const ETIMEDOUT: i32 = 110;

struct Chip {
    now: u64,
    toggles: Vec<u64>,
    seq: u64,
    model: Model,
    phandle: u32,
    wait: u64,
    transfer: u64,
    tail: u64,
    errors: VecDeque<i32>,
    replay: Option<Vec<u8>>,
    edit: Option<fn(Report) -> Vec<u8>>,
    clock_errors: bool,
    open_error: Option<i32>,
    transfers: usize,
    served: Vec<u8>,
}

type Shared = Rc<RefCell<Chip>>;

fn chip() -> Shared {
    Rc::new(RefCell::new(Chip {
        now: START,
        toggles: Vec::new(),
        seq: 0,
        model: Model::Cpld45575,
        phandle: 7,
        wait: 0,
        transfer: TRANSFER,
        tail: 0,
        errors: VecDeque::new(),
        replay: None,
        edit: None,
        clock_errors: false,
        open_error: None,
        transfers: 0,
        served: Vec::new(),
    }))
}

impl Chip {
    fn line(&self, at: u64) -> bool {
        self.toggles.iter().filter(|&&t| t <= at).count() % 2 == 0
    }
}

struct Opener(Shared);
struct Device(Shared);

impl CpldOpener for Opener {
    type Device = Device;
    fn open(&mut self) -> Result<Device, Fault> {
        match self.0.borrow().open_error {
            Some(code) => Err(Fault::OpenFailed(io::Error::from_raw_os_error(code).into())),
            None => Ok(Device(self.0.clone())),
        }
    }
}

impl CpldDevice for Device {
    fn identity(&mut self) -> Result<CpldIdentity, Fault> {
        let c = self.0.borrow();
        Ok(CpldIdentity {
            path: "/sys/devices/i2c-4/4-0008".to_string(),
            model: c.model,
            phandle: c.phandle,
            active_low: true,
        })
    }

    fn read_report(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut c = self.0.borrow_mut();
        let bytes = if let Some(old) = c.replay.clone() {
            c.now += TRANSFER;
            old
        } else {
            c.now += c.wait;
            let error = c.errors.pop_front();
            if error == Some(EBUSY) {
                return Err(io::Error::from_raw_os_error(EBUSY));
            }
            c.seq += 1;
            c.transfers += 1;
            let begin_ns = c.now;
            c.now += c.transfer;
            if let Some(code) = error {
                return Err(io::Error::from_raw_os_error(code));
            }
            let report = Report {
                model: c.model,
                register: MUTE_REGISTER,
                mask: MUTE_MASK,
                raw: c.line(begin_ns + c.transfer / 2),
                begin_ns,
                end_ns: c.now,
                seq: c.seq,
            };
            c.now += c.tail;
            c.edit
                .map_or_else(|| report.to_string().into_bytes(), |edit| edit(report))
        };
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        c.served = bytes;
        Ok(n)
    }
}

fn read(sensor: &mut CpldSensor<Opener>, chip: &Shared) -> Result<DirectRead, Fault> {
    chip.borrow_mut().now += 10 * MS;
    let c = chip.clone();
    sensor.read(move || {
        let c = c.borrow();
        if c.clock_errors {
            Err(io::Error::from_raw_os_error(ENXIO))
        } else {
            Ok(c.now)
        }
    })
}

fn sensor(chip: &Shared) -> CpldSensor<Opener> {
    CpldSensor::new(Opener(chip.clone()))
}

fn errno(code: i32) -> Errno {
    io::Error::from_raw_os_error(code).into()
}

#[test]
fn the_report_is_parsed_strictly() {
    let good = "v1 model=cpld45165 reg=0xf1 mask=0x20 raw=1 begin_ns=5 end_ns=9 seq=3\n";
    let report = Report::parse(good.as_bytes()).unwrap();
    assert_eq!(report.model, Model::Cpld45165);
    assert!(report.raw);
    assert_eq!((report.begin_ns, report.end_ns, report.seq), (5, 9, 3));
    assert_eq!(report.to_string(), good);
    for n in 0..good.len() {
        assert_eq!(Report::parse(&good.as_bytes()[..n]), None, "{n}");
    }
    for (from, to) in [
        ("v1", "v2"),
        ("cpld45165", "cpld1"),
        ("raw=1", "raw=2"),
        ("raw=1", "raw=-6"),
        ("raw=1", "raw="),
        ("begin_ns=5", "begin_ns=+5"),
        ("begin_ns=5", "begin_ns=05"),
        ("begin_ns=5", "begin_ns=99999999999999999999"),
        ("reg=0xf1", "reg=f1"),
        ("reg=0xf1", "reg=0xF1"),
        ("seq=3", "seq=3 more=1"),
        ("seq=3", "seq=3\n"),
        ("seq=3", "seq=3\0"),
        (" mask", "  mask"),
    ] {
        assert_eq!(Report::parse(good.replace(from, to).as_bytes()), None);
    }
    assert_eq!(Report::parse(&[0xff; 80]), None);
}

#[test]
fn both_models_report_the_line_as_it_was_inside_the_interval() {
    for model in [Model::Cpld45575, Model::Cpld45165] {
        let chip = chip();
        chip.borrow_mut().model = model;
        chip.borrow_mut().toggles = vec![START + 25 * MS];
        let mut s = sensor(&chip);
        let first = read(&mut s, &chip).unwrap();
        let second = read(&mut s, &chip).unwrap();
        let third = read(&mut s, &chip).unwrap();
        assert_eq!([first.raw, second.raw, third.raw], [true, true, false]);
        assert!(first.end_ns < second.begin_ns && second.end_ns < third.begin_ns);
        assert_eq!(s.identity().unwrap().model, model);
        assert_eq!((s.opens(), chip.borrow().transfers), (1, 3));
    }
}

#[test]
fn transfer_errors_reach_the_caller_with_their_number() {
    for code in [ENXIO, ETIMEDOUT, ENODEV, 5, 11, 121, 108] {
        let chip = chip();
        let mut s = sensor(&chip);
        assert!(read(&mut s, &chip).is_ok());
        chip.borrow_mut().errors.push_back(code);
        let fault = read(&mut s, &chip).unwrap_err();
        assert_eq!(fault, Fault::ReadFailed(errno(code)));
        assert_eq!(fault.name(), format!("read-failed:errno-{code}"));
        assert!(read(&mut s, &chip).is_ok());
        assert_eq!(s.opens(), 2);
    }
}

#[test]
fn a_busy_driver_costs_no_transfer_and_no_reopen() {
    let chip = chip();
    let mut s = sensor(&chip);
    chip.borrow_mut().errors.push_back(EBUSY);
    assert_eq!(read(&mut s, &chip), Err(Fault::Busy));
    assert_eq!(chip.borrow().transfers, 0);
    assert!(read(&mut s, &chip).is_ok());
    assert_eq!(s.opens(), 1);
}

#[test]
fn an_old_report_is_never_taken_for_a_new_read() {
    let chip = chip();
    let mut s = sensor(&chip);
    assert!(read(&mut s, &chip).is_ok());
    let old = chip.borrow().served.clone();
    {
        let mut chip = chip.borrow_mut();
        chip.toggles = vec![chip.now];
        chip.replay = Some(old);
    }
    for _ in 0..3 {
        assert_eq!(read(&mut s, &chip), Err(Fault::NotFromThisRead));
    }
    chip.borrow_mut().replay = None;
    assert!(!read(&mut s, &chip).unwrap().raw);
}

#[test]
fn a_report_that_does_not_fit_the_read_is_refused() {
    type Edit = fn(Report) -> Vec<u8>;
    let cases: [(Edit, Fault); 8] = [
        (
            |r| {
                Report {
                    end_ns: r.end_ns + 1,
                    ..r
                }
                .to_string()
                .into()
            },
            Fault::NotFromThisRead,
        ),
        (
            |r| {
                Report {
                    begin_ns: r.begin_ns - 1,
                    ..r
                }
                .to_string()
                .into()
            },
            Fault::NotFromThisRead,
        ),
        (
            |r| {
                Report {
                    begin_ns: r.end_ns,
                    end_ns: r.begin_ns,
                    ..r
                }
                .to_string()
                .into()
            },
            Fault::NotFromThisRead,
        ),
        (
            |r| Report { seq: 1, ..r }.to_string().into(),
            Fault::BadSequence,
        ),
        (
            |r| {
                Report {
                    register: 0xf0,
                    ..r
                }
                .to_string()
                .into()
            },
            Fault::WrongSource,
        ),
        (
            |r| Report { mask: 1, ..r }.to_string().into(),
            Fault::WrongSource,
        ),
        (
            |r| {
                Report {
                    model: Model::Cpld45165,
                    ..r
                }
                .to_string()
                .into()
            },
            Fault::WrongSource,
        ),
        (|_| Vec::new(), Fault::Malformed),
    ];
    for (edit, fault) in cases {
        let chip = chip();
        let mut s = sensor(&chip);
        assert!(read(&mut s, &chip).is_ok());
        chip.borrow_mut().edit = Some(edit);
        assert_eq!(read(&mut s, &chip), Err(fault));
    }
}

#[test]
fn latency_widens_or_ages_a_read_until_it_is_refused() {
    let chip = chip();
    let mut s = sensor(&chip);
    chip.borrow_mut().transfer = MAX_SPAN_NS;
    assert!(read(&mut s, &chip).is_ok());
    chip.borrow_mut().transfer = MAX_SPAN_NS + 1;
    assert_eq!(read(&mut s, &chip), Err(Fault::TooSlow));
    chip.borrow_mut().transfer = 2_000 * MS;
    assert_eq!(read(&mut s, &chip), Err(Fault::TooSlow));
    chip.borrow_mut().transfer = TRANSFER;
    chip.borrow_mut().tail = MAX_AGE_NS - TRANSFER;
    assert!(read(&mut s, &chip).is_ok());
    chip.borrow_mut().tail += 1;
    assert_eq!(read(&mut s, &chip), Err(Fault::Stale));
    chip.borrow_mut().tail = 0;
    chip.borrow_mut().wait = 5_000 * MS;
    let late = read(&mut s, &chip).unwrap();
    assert_eq!(late.age_ns(chip.borrow().now), TRANSFER);
}

#[test]
fn another_cpld_or_another_wiring_after_a_reopen_is_refused_for_good() {
    let changes: [fn(&mut Chip); 2] = [|c| c.model = Model::Cpld45165, |c| c.phandle += 1];
    for change in changes {
        let chip = chip();
        let mut s = sensor(&chip);
        assert!(read(&mut s, &chip).is_ok());
        chip.borrow_mut().errors.push_back(ENODEV);
        assert!(read(&mut s, &chip).is_err());
        change(&mut chip.borrow_mut());
        for _ in 0..3 {
            assert_eq!(read(&mut s, &chip), Err(Fault::IdentityChanged));
        }
    }
}

#[test]
fn the_same_cpld_is_accepted_after_a_rebind_that_restarts_its_count() {
    let chip = chip();
    let mut s = sensor(&chip);
    for _ in 0..5 {
        assert!(read(&mut s, &chip).is_ok());
    }
    chip.borrow_mut().errors.push_back(ENODEV);
    assert!(read(&mut s, &chip).is_err());
    chip.borrow_mut().seq = 0;
    assert_eq!(read(&mut s, &chip).unwrap().seq, 1);
}

#[test]
fn a_failed_open_or_clock_gives_no_state() {
    let chip = chip();
    let mut s = sensor(&chip);
    chip.borrow_mut().open_error = Some(13);
    assert_eq!(read(&mut s, &chip), Err(Fault::OpenFailed(errno(13))));
    chip.borrow_mut().open_error = None;
    chip.borrow_mut().clock_errors = true;
    assert_eq!(read(&mut s, &chip), Err(Fault::ClockFailed(errno(ENXIO))));
    assert_eq!(chip.borrow().transfers, 0);
}

struct Evdev {
    state: bool,
    pending: VecDeque<Edge>,
}

struct World {
    chip: Shared,
    sensor: CpldSensor<Opener>,
    evdev: Evdev,
    comparator: Comparator,
}

impl World {
    fn new(toggles_ms: &[u64], reported: bool, delay_ms: u64) -> World {
        let chip = chip();
        let toggles: Vec<u64> = toggles_ms.iter().map(|t| START + t * MS).collect();
        let pending = toggles
            .iter()
            .filter(|_| reported)
            .enumerate()
            .map(|(n, t)| Edge {
                raw: n % 2 == 0,
                at_ns: t + delay_ms * MS,
            })
            .collect();
        chip.borrow_mut().toggles = toggles;
        World {
            sensor: sensor(&chip),
            chip,
            evdev: Evdev {
                state: false,
                pending,
            },
            comparator: Comparator::new(),
        }
    }

    fn step(&mut self, every_ms: u64) -> (Verdict, Between) {
        self.chip.borrow_mut().now += every_ms * MS - 10 * MS - TRANSFER;
        let direct = read(&mut self.sensor, &self.chip).ok();
        let now = self.chip.borrow().now;
        let mut edges = Vec::new();
        while let Some(e) = self.evdev.pending.pop_front_if(|e| e.at_ns <= now) {
            self.evdev.state = e.raw;
            edges.push(e);
        }
        let poll = Poll {
            readings: Vec::new(),
            edges,
            raw: Some(self.evdev.state),
            status: Status::PolarityUnverified,
        };
        let c = self.comparator.observe(direct, true, &poll, now);
        (c.verdict, c.between)
    }

    fn run(&mut self, every_ms: u64, until_ms: u64) -> Vec<(Verdict, Between)> {
        (0..until_ms / every_ms)
            .map(|_| self.step(every_ms))
            .collect()
    }
}

fn mismatches(seen: &[(Verdict, Between)]) -> usize {
    seen.iter()
        .filter(|(v, _)| matches!(v, Verdict::Mismatch { .. }))
        .count()
}

fn pulses(seen: &[(Verdict, Between)]) -> usize {
    seen.iter()
        .filter(|(_, b)| matches!(b, Between::PulseSeen { .. }))
        .count()
}

#[test]
fn a_reported_press_settles_and_then_agrees() {
    let seen = World::new(&[500], true, 110).run(50, 3_000);
    assert_eq!((mismatches(&seen), pulses(&seen)), (0, 0));
    assert!(
        seen.iter()
            .any(|(v, _)| matches!(v, Verdict::Settling { .. }))
    );
    assert_eq!(seen.last().unwrap().0, Verdict::Agree);
    assert_eq!(
        seen.iter().filter(|(_, b)| *b == Between::Changed).count(),
        1
    );
}

#[test]
fn a_lost_edge_becomes_a_mismatch_only_after_the_settling_time() {
    let seen = World::new(&[500], false, 0).run(50, 3_000);
    let first = seen
        .iter()
        .position(|(v, _)| matches!(v, Verdict::Mismatch { .. }))
        .unwrap() as u64;
    assert!((first + 1) * 50 >= 500 + SETTLE_NS / MS);
    assert!((first + 1) * 50 <= 500 + SETTLE_NS / MS + 150);
    assert_eq!(
        mismatches(&seen[first as usize..]),
        seen.len() - first as usize
    );
}

#[test]
fn a_pulse_between_two_equal_reads_is_seen_only_if_evdev_reported_it() {
    let reported = World::new(&[1_110, 1_250], true, 100).run(500, 4_000);
    assert_eq!(pulses(&reported), 1);
    assert_eq!(mismatches(&reported), 0);
    let lost = World::new(&[1_110, 1_250], false, 0).run(500, 4_000);
    assert_eq!((mismatches(&lost), pulses(&lost)), (0, 0));
    assert!(
        lost[1..]
            .iter()
            .all(|r| *r == (Verdict::Agree, Between::PulseNotExcluded))
    );
}

#[test]
fn the_late_report_of_a_change_already_read_is_not_a_pulse() {
    for delay in [60, 110, 400, 900] {
        let seen = World::new(&[500, 2_000], true, delay).run(50, 4_000);
        assert_eq!((mismatches(&seen), pulses(&seen)), (0, 0), "{delay}");
    }
}

fn direct(raw: bool, begin_ms: u64, seq: u64) -> DirectRead {
    DirectRead {
        raw,
        begin_ns: START + begin_ms * MS,
        end_ns: START + begin_ms * MS + TRANSFER,
        seq,
    }
}

fn poll(status: Status, raw: Option<bool>, edges: &[(bool, u64)]) -> Poll {
    Poll {
        readings: Vec::new(),
        edges: edges
            .iter()
            .map(|&(raw, ms)| Edge {
                raw,
                at_ns: START + ms * MS,
            })
            .collect(),
        raw,
        status,
    }
}

#[test]
fn doubtful_events_prove_nothing() {
    for status in [
        Status::Verifying,
        Status::EventsLost,
        Status::BadSequence,
        Status::BadTimestamp,
        Status::StateMismatch,
        Status::ReadFailed(io::ErrorKind::Other),
    ] {
        let mut c = Comparator::new();
        let clean = poll(Status::Ok, Some(false), &[]);
        c.observe(Some(direct(true, 0, 1)), true, &clean, START + MS);
        let doubtful = poll(status, Some(false), &[(true, 200), (false, 300)]);
        let found = c.observe(
            Some(direct(true, 500, 2)),
            true,
            &doubtful,
            START + 501 * MS,
        );
        assert_eq!(found.verdict, Verdict::NoEvdev);
        assert_eq!(found.between, Between::PulseNotExcluded);
    }
}

#[test]
fn an_edge_close_after_a_read_is_left_undecided() {
    for (at, seen) in [(5, false), (19, false), (30, true)] {
        let mut c = Comparator::new();
        let clean = poll(Status::Ok, Some(false), &[]);
        c.observe(Some(direct(true, 0, 1)), true, &clean, START + MS);
        let edges = poll(Status::Changed, Some(false), &[(true, at), (false, 60)]);
        let found = c.observe(Some(direct(true, 500, 2)), true, &edges, START + 501 * MS);
        assert_eq!(
            matches!(found.between, Between::PulseSeen { .. }),
            seen,
            "{at}"
        );
    }
}

#[test]
fn a_missing_or_old_direct_read_is_never_compared() {
    let mut c = Comparator::new();
    let clean = poll(Status::Ok, Some(false), &[]);
    let none = c.observe(None, true, &clean, START);
    assert_eq!(none.verdict, Verdict::NoDirect);
    let read = direct(true, 0, 1);
    let at_limit = c.observe(Some(read), true, &clean, read.begin_ns + MAX_AGE_NS);
    assert_eq!(at_limit.verdict, Verdict::Agree);
    let old = c.observe(Some(read), true, &clean, read.begin_ns + MAX_AGE_NS + 1);
    assert_eq!(old.verdict, Verdict::StaleDirect);
}

#[test]
fn active_high_wiring_compares_without_inversion() {
    let mut c = Comparator::new();
    let set = poll(Status::Ok, Some(true), &[]);
    let found = c.observe(Some(direct(true, 0, 1)), false, &set, START + MS);
    assert_eq!(found.verdict, Verdict::Agree);
}
