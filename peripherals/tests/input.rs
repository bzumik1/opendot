mod common;

use common::{BENCH_KEYS, Sysfs};
use opendot_peripherals::{
    Error,
    input::{
        self, Action, Button, EVENT_BYTES, EVIOCGBIT_KEY, EVIOCGBIT_SW, EVIOCGID, EVIOCGKEY,
        EVIOCGNAME, EVIOCGPHYS, EVIOCGSW, EVIOCSCLOCKID, Event, EventDevice, InputInfo, Inputs,
        Polarity, SW_MUTE_DEVICE, request_bytes,
    },
    scene::{Mute, Volume},
    simulate::{self, SimulatedInput},
};
use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    ffi::c_long,
    io,
    time::Duration,
};

const KEY: u16 = 1;
const SW: u16 = 5;
const REPORT: (u16, u16, i32) = (0, 0, 0);
const DROPPED: (u16, u16, i32) = (0, 3, 0);
const CLOCK_MONOTONIC: i32 = 1;

type TimedRecord = (c_long, c_long, (u16, u16, i32));

enum Step {
    Data(Vec<u8>),
    Errno(i32),
}

struct Synthetic {
    number: (u32, u32),
    name: &'static str,
    phys: &'static str,
    id: [u16; 4],
    keys: Vec<u16>,
    switches: Vec<u16>,
    pressed: Vec<u16>,
    set: bool,
    state_error: Option<i32>,
    steps: VecDeque<Step>,
    reply_bytes: HashMap<u32, usize>,
    clock: Cell<Option<i32>>,
    clock_reply: Result<usize, i32>,
}

impl Synthetic {
    fn new() -> Self {
        Synthetic {
            number: (13, 64),
            name: "gpio-keys",
            phys: "gpio-keys/input0",
            id: [0x19, 1, 1, 0x100],
            keys: vec![113, 114, 115, 138],
            switches: vec![SW_MUTE_DEVICE],
            pressed: Vec::new(),
            set: false,
            state_error: None,
            steps: VecDeque::new(),
            reply_bytes: HashMap::new(),
            clock: Cell::new(None),
            clock_reply: Ok(0),
        }
    }

    fn send(&mut self, events: &[(u16, u16, i32)]) {
        let mut data = Vec::new();
        for (kind, code, value) in events {
            data.extend(vec![0xa5; EVENT_BYTES - 8]);
            data.extend(kind.to_ne_bytes());
            data.extend(code.to_ne_bytes());
            data.extend(value.to_ne_bytes());
        }
        self.steps.push_back(Step::Data(data));
    }

    fn send_timed(&mut self, records: &[TimedRecord]) {
        let mut data = Vec::new();
        for (seconds, micros, (kind, code, value)) in records {
            data.extend(seconds.to_ne_bytes());
            data.extend(micros.to_ne_bytes());
            data.extend(kind.to_ne_bytes());
            data.extend(code.to_ne_bytes());
            data.extend(value.to_ne_bytes());
        }
        assert_eq!(data.len(), records.len() * EVENT_BYTES);
        self.steps.push_back(Step::Data(data));
    }

    fn force_reply_bytes(&mut self, request: u32, bytes: usize) {
        self.reply_bytes.insert(request, bytes);
    }
}

fn set_bits(buf: &mut [u8], codes: &[u16]) {
    buf.fill(0);
    for code in codes {
        buf[usize::from(code / 8)] |= 1 << (code % 8);
    }
}

impl EventDevice for Synthetic {
    fn device_number(&self) -> io::Result<(u32, u32)> {
        Ok(self.number)
    }

    fn query(&self, request: u32, buf: &mut [u8]) -> io::Result<usize> {
        assert_eq!(buf.len(), request_bytes(request));
        match request {
            EVIOCSCLOCKID => {
                let clock = i32::from_ne_bytes(buf.try_into().unwrap());
                self.clock.set(Some(clock));
                return self.clock_reply.map_err(io::Error::from_raw_os_error);
            }
            EVIOCGID => {
                for (bytes, value) in buf.chunks_mut(2).zip(self.id) {
                    bytes.copy_from_slice(&value.to_ne_bytes());
                }
                return Ok(0);
            }
            EVIOCGNAME | EVIOCGPHYS => {
                let text = if request == EVIOCGNAME {
                    self.name
                } else {
                    self.phys
                };
                buf[..text.len()].copy_from_slice(text.as_bytes());
                return Ok(text.len() + 1);
            }
            EVIOCGBIT_KEY => set_bits(buf, &self.keys),
            EVIOCGBIT_SW => set_bits(buf, &self.switches),
            EVIOCGKEY | EVIOCGSW => {
                if let Some(errno) = self.state_error {
                    return Err(io::Error::from_raw_os_error(errno));
                }
                if request == EVIOCGKEY {
                    set_bits(buf, &self.pressed);
                } else if self.set {
                    set_bits(buf, &[SW_MUTE_DEVICE]);
                }
            }
            _ => return Err(io::Error::from_raw_os_error(25)),
        }
        let n = self.reply_bytes.get(&request).copied().unwrap_or(buf.len());
        if n < buf.len() {
            buf[n..].fill(0);
        }
        Ok(n)
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.steps.pop_front() {
            None => Err(io::ErrorKind::WouldBlock.into()),
            Some(Step::Errno(errno)) => Err(io::Error::from_raw_os_error(errno)),
            Some(Step::Data(data)) => {
                buf[..data.len()].copy_from_slice(&data);
                Ok(data.len())
            }
        }
    }
}

fn info() -> InputInfo {
    let sysfs = Sysfs::new();
    sysfs.bench_input(0);
    input::discover(&sysfs.tree()).unwrap()
}

fn open(device: Synthetic, polarity: Polarity) -> Inputs<Synthetic> {
    Inputs::new(device, &info(), polarity).unwrap()
}

fn monotonic() -> Inputs<Synthetic> {
    Inputs::new_monotonic(Synthetic::new(), &info(), Polarity::SetIsMuted).unwrap()
}

fn at(seconds: u64, micros: u32) -> Duration {
    Duration::new(seconds, micros * 1000)
}

#[test]
fn decodes_the_bitmap_of_the_bench() {
    let codes = input::parse_bitmap("400 e000000000000 0", 64).unwrap();
    assert_eq!(codes, [113, 114, 115, 138]);
    assert_eq!(
        input::parse_bitmap("400 e0000 0 0 0", 32).unwrap(),
        [113, 114, 115, 138]
    );
    assert_eq!(input::parse_bitmap("4000", 64).unwrap(), [14]);
    assert_eq!(input::parse_bitmap("0", 64).unwrap(), []);
    assert_eq!(input::parse_bitmap("", 64), None);
    assert_eq!(input::parse_bitmap("xyz", 64), None);
    assert_eq!(input::parse_bitmap("100000000", 32), None);
}

#[test]
fn finds_the_input_by_identity_not_by_number() {
    let sysfs = Sysfs::new();
    assert!(matches!(
        input::discover(&sysfs.tree()),
        Err(Error::Absent(_))
    ));
    sysfs.input(0, "usb-1/input0", BENCH_KEYS, "4000");
    sysfs.input(1, "gpio-keys/input0", "0", "4000");
    match input::discover(&sysfs.tree()) {
        Err(Error::Invalid(place, reason)) => {
            assert!(place.ends_with("event1"));
            assert!(reason.contains("volume-up, volume-down, action, mute"));
        }
        other => panic!("{other:?}"),
    }
    sysfs.bench_input(3);
    let info = input::discover(&sysfs.tree()).unwrap();
    assert_eq!((info.event.as_str(), info.device), ("event3", (13, 67)));
    sysfs.bench_input(4);
    assert!(matches!(
        input::discover(&sysfs.tree()),
        Err(Error::Ambiguous(..))
    ));
}

#[test]
fn refuses_another_device_behind_the_node() {
    let changes: [fn(&mut Synthetic); 6] = [
        |d| d.number = (13, 65),
        |d| d.name = "other",
        |d| d.phys = "gpio-keys/input1",
        |d| d.id[2] = 2,
        |d| d.keys = vec![113, 114, 115],
        |d| d.switches = vec![0],
    ];
    for change in changes {
        let mut device = Synthetic::new();
        change(&mut device);
        assert!(matches!(
            Inputs::new(device, &info(), Polarity::Unverified),
            Err(Error::Changed(_))
        ));
    }
}

#[test]
fn bench_volume_and_action_taps_survive_split_reads() {
    let packets = [
        (KEY, 115, 1),
        REPORT,
        (KEY, 115, 0),
        REPORT,
        (KEY, 114, 1),
        REPORT,
        (KEY, 114, 0),
        REPORT,
        (KEY, 138, 1),
        REPORT,
        (KEY, 138, 0),
        REPORT,
    ];
    let expected = [Button::VolumeUp, Button::VolumeDown, Button::Action].map(|button| {
        [
            Event::Button(button, Action::Press),
            Event::Button(button, Action::Release),
        ]
    });
    for split in 1..packets.len() {
        let mut inputs = open(Synthetic::new(), Polarity::Unverified);
        inputs.device_mut().send(&packets[..split]);
        assert_eq!(
            inputs.read().unwrap(),
            &expected.as_flattened()[..split / 2]
        );
        inputs.device_mut().send(&packets[split..]);
        assert_eq!(
            inputs.read().unwrap(),
            &expected.as_flattened()[split / 2..]
        );
        assert!(Button::ALL.into_iter().all(|button| !inputs.held(button)));
        assert_eq!(inputs.mute(), Mute::Unknown);
    }
}

#[test]
fn bench_mute_taps_survive_split_reads_without_assuming_polarity() {
    let packets = [
        (KEY, 113, 1),
        REPORT,
        (SW, SW_MUTE_DEVICE, 1),
        REPORT,
        (KEY, 113, 2),
        (0, 0, 1),
        (KEY, 113, 0),
        REPORT,
        (KEY, 113, 1),
        REPORT,
        (SW, SW_MUTE_DEVICE, 0),
        REPORT,
        (KEY, 113, 2),
        (0, 0, 1),
        (KEY, 113, 2),
        (0, 0, 1),
        (KEY, 113, 0),
        REPORT,
    ];
    let key = |action| Event::Button(Button::Mute, action);
    let expected = [
        key(Action::Press),
        Event::MuteSwitch(true),
        key(Action::Repeat),
        key(Action::Release),
        key(Action::Press),
        Event::MuteSwitch(false),
        key(Action::Repeat),
        key(Action::Repeat),
        key(Action::Release),
    ];
    for split in 1..packets.len() {
        let mut inputs = open(Synthetic::new(), Polarity::Unverified);
        assert_eq!(inputs.switch(), Some(false));
        let reports = split / 2;
        inputs.device_mut().send(&packets[..split]);
        assert_eq!(inputs.read().unwrap(), &expected[..reports]);
        assert_eq!(inputs.switch(), Some((2..6).contains(&reports)));
        assert_eq!(inputs.mute(), Mute::Unknown);
        inputs.device_mut().send(&packets[split..]);
        assert_eq!(inputs.read().unwrap(), &expected[reports..]);
        assert_eq!(inputs.switch(), Some(false));
        assert_eq!(inputs.mute(), Mute::Unknown);
        assert!(!inputs.held(Button::Mute));
    }
}

#[test]
fn reports_presses_repeats_and_releases() {
    let mut inputs = open(Synthetic::new(), Polarity::Unverified);
    assert!(inputs.read().unwrap().is_empty());
    inputs.device_mut().send(&[(KEY, 115, 1)]);
    assert!(inputs.read().unwrap().is_empty());
    inputs.device_mut().send(&[
        REPORT,
        (KEY, 115, 2),
        REPORT,
        (KEY, 115, 0),
        (KEY, 30, 1),
        (4, 4, 115),
        REPORT,
    ]);
    let up = |a| Event::Button(Button::VolumeUp, a);
    assert_eq!(
        inputs.read().unwrap(),
        [up(Action::Press), up(Action::Repeat), up(Action::Release)]
    );
}

#[test]
fn a_pending_switch_cannot_leave_the_microphone_open() {
    for polarity in [Polarity::SetIsMuted, Polarity::SetIsUnmuted] {
        let mut device = Synthetic::new();
        device.set = polarity == Polarity::SetIsUnmuted;
        let mut inputs = open(device, polarity);
        assert_eq!(inputs.mute(), Mute::Off);
        for settled in [Mute::On, Mute::Off] {
            let previous = inputs.switch().unwrap();
            inputs
                .device_mut()
                .send(&[(SW, SW_MUTE_DEVICE, i32::from(!previous))]);
            for _ in 0..2 {
                assert!(inputs.read().unwrap().is_empty());
                assert_eq!(inputs.switch(), Some(previous));
                assert_ne!(inputs.mute(), Mute::Off);
            }
            inputs.device_mut().send(&[REPORT]);
            assert_eq!(inputs.read().unwrap(), [Event::MuteSwitch(!previous)]);
            assert_eq!(inputs.mute(), settled);
        }
    }
}

#[test]
fn an_invalid_switch_value_never_unmutes_or_delivers_a_button() {
    for polarity in [
        Polarity::SetIsMuted,
        Polarity::SetIsUnmuted,
        Polarity::Unverified,
    ] {
        for (value, complete) in [(-1, false), (2, true), (i32::MAX, true)] {
            let mut device = Synthetic::new();
            device.set = polarity == Polarity::SetIsMuted;
            let mut inputs = open(device, polarity);
            assert_ne!(inputs.mute(), Mute::Off);
            let mut events = vec![(KEY, 138, 1), REPORT, (SW, SW_MUTE_DEVICE, value)];
            if complete {
                events.push(REPORT);
            }
            inputs.device_mut().send(&events);
            assert!(matches!(inputs.read(), Err(Error::Invalid(..))));
            assert_eq!(inputs.switch(), None);
            assert_eq!(inputs.mute(), Mute::Unknown);
            assert!(!inputs.held(Button::Action));
            assert!(matches!(inputs.read(), Err(Error::Closed)));
        }
    }
}

#[test]
fn mute_needs_a_measured_polarity() {
    for (polarity, clear, set) in [
        (Polarity::Unverified, Mute::Unknown, Mute::Unknown),
        (Polarity::SetIsMuted, Mute::Off, Mute::On),
        (Polarity::SetIsUnmuted, Mute::On, Mute::Off),
    ] {
        let mut inputs = open(Synthetic::new(), polarity);
        assert_eq!(inputs.switch(), Some(false));
        assert_eq!(inputs.mute(), clear);
        inputs.device_mut().send(&[(SW, SW_MUTE_DEVICE, 1), REPORT]);
        assert_eq!(inputs.read().unwrap(), [Event::MuteSwitch(true)]);
        assert_eq!(inputs.mute(), set);
    }
}

#[test]
fn the_mute_button_alone_does_not_change_the_mute_state() {
    let mut inputs = open(Synthetic::new(), Polarity::SetIsMuted);
    assert!(!inputs.mute_key_active());
    inputs.device_mut().send(&[(KEY, 113, 1)]);
    assert!(inputs.read().unwrap().is_empty());
    assert!(inputs.mute_key_active());
    inputs.device_mut().send(&[REPORT]);
    assert_eq!(
        inputs.read().unwrap(),
        [Event::Button(Button::Mute, Action::Press)]
    );
    assert!(inputs.mute_key_active());
    assert_eq!(inputs.mute(), Mute::Off);
    inputs.device_mut().send(&[(KEY, 113, 0), REPORT]);
    inputs.read().unwrap();
    assert!(!inputs.mute_key_active());
    assert_eq!(inputs.mute(), Mute::Off);
}

#[test]
fn reads_the_state_at_the_start() {
    let mut device = Synthetic::new();
    device.pressed = vec![138];
    device.set = true;
    let inputs = open(device, Polarity::SetIsMuted);
    assert!(inputs.held(Button::Action));
    assert_eq!(inputs.mute(), Mute::On);
}

#[test]
fn a_dropped_packet_hides_mute_until_the_state_is_read_again() {
    let mut inputs = open(Synthetic::new(), Polarity::SetIsMuted);
    inputs.device_mut().send(&[(KEY, 115, 1), REPORT]);
    inputs.read().unwrap();
    inputs.device_mut().send(&[
        (KEY, 114, 1),
        DROPPED,
        (KEY, 138, 1),
        (SW, SW_MUTE_DEVICE, 0),
    ]);
    assert_eq!(inputs.read().unwrap(), [Event::Lost]);
    assert_eq!(inputs.mute(), Mute::Unknown);
    inputs.device_mut().set = true;
    inputs.device_mut().pressed = vec![138];
    inputs.device_mut().send(&[REPORT]);
    assert_eq!(
        inputs.read().unwrap(),
        [
            Event::Button(Button::VolumeUp, Action::Release),
            Event::Button(Button::Action, Action::Press),
            Event::MuteSwitch(true),
        ]
    );
    assert_eq!(inputs.mute(), Mute::On);
}

#[test]
fn an_endless_packet_is_dropped() {
    let mut inputs = open(Synthetic::new(), Polarity::SetIsMuted);
    for _ in 0..4 {
        inputs.device_mut().send(&[(KEY, 30, 1); 64]);
        assert!(inputs.read().unwrap().is_empty());
    }
    inputs.device_mut().send(&[(KEY, 30, 1), REPORT]);
    assert_eq!(
        inputs.read().unwrap(),
        [Event::Lost, Event::MuteSwitch(false)]
    );
}

#[test]
fn errors_close_the_input_and_mute_becomes_unknown() {
    let faults: [fn(&mut Synthetic); 4] = [
        |d| d.steps.push_back(Step::Errno(19)),
        |d| d.steps.push_back(Step::Data(Vec::new())),
        |d| d.steps.push_back(Step::Data(vec![0; EVENT_BYTES - 1])),
        |d| {
            d.state_error = Some(5);
            d.send(&[DROPPED, REPORT]);
        },
    ];
    for fault in faults {
        let mut inputs = open(Synthetic::new(), Polarity::SetIsMuted);
        assert_eq!(inputs.mute(), Mute::Off);
        fault(inputs.device_mut());
        assert!(inputs.read().is_err());
        assert_eq!(inputs.mute(), Mute::Unknown);
        assert!(matches!(inputs.read(), Err(Error::Closed)));
    }
    let mut device = Synthetic::new();
    device.state_error = Some(5);
    assert!(Inputs::new(device, &info(), Polarity::SetIsMuted).is_err());
}

#[test]
fn an_interrupted_read_is_not_an_error() {
    let mut inputs = open(Synthetic::new(), Polarity::SetIsMuted);
    inputs.device_mut().steps.push_back(Step::Errno(4));
    assert!(inputs.read().unwrap().is_empty());
    assert_eq!(inputs.mute(), Mute::Off);
}

#[test]
fn volume_follows_the_buttons_within_its_range() {
    let press = |b| Event::Button(b, Action::Press);
    let volume = Volume::new(98).unwrap();
    let up = volume.after(press(Button::VolumeUp)).unwrap();
    assert_eq!(up.percent(), 100);
    let down = up
        .after(Event::Button(Button::VolumeDown, Action::Repeat))
        .unwrap();
    assert_eq!(down.percent(), 95);
    let low = Volume::new(3).unwrap();
    assert_eq!(low.after(press(Button::VolumeDown)).unwrap().percent(), 0);
    for event in [
        Event::Button(Button::VolumeUp, Action::Release),
        press(Button::Mute),
        press(Button::Action),
        Event::MuteSwitch(true),
        Event::Lost,
    ] {
        assert_eq!(low.after(event), None);
    }
    assert_eq!(Volume::new(101), None);
}

#[test]
fn takes_the_parameters_of_the_usb_bench() {
    let sysfs = Sysfs::new();
    let device = "class/input/event0/device";
    for (path, value) in [
        ("class/input/event0/dev", "13:64"),
        ("class/input/event0/device/name", "gpio-keys"),
        ("class/input/event0/device/phys", "gpio-keys/input0"),
        ("class/input/event0/device/id/bustype", "0019"),
        ("class/input/event0/device/id/product", "0001"),
        ("class/input/event0/device/id/vendor", "0001"),
        ("class/input/event0/device/id/version", "0100"),
    ] {
        sysfs.put(path, value);
    }
    for (kind, value, codes) in [
        ("ev", "100023", vec![0, 1, 5, 20]),
        ("key", BENCH_KEYS, vec![113, 114, 115, 138]),
        ("sw", "4000", vec![14]),
        ("abs", "0", vec![]),
        ("ff", "0", vec![]),
        ("led", "0", vec![]),
        ("msc", "0", vec![]),
        ("rel", "0", vec![]),
        ("snd", "0", vec![]),
    ] {
        sysfs.put(&format!("{device}/capabilities/{kind}"), value);
        assert_eq!(
            input::parse_bitmap(value, usize::BITS as u16),
            Some(codes),
            "{kind}"
        );
    }
    let info = input::discover(&sysfs.tree()).unwrap();
    assert_eq!(info, simulate::input_info());

    let simulated = SimulatedInput::default();
    let mut inputs = Inputs::new(simulated.clone(), &info, Polarity::default()).unwrap();
    simulated.switch(true);
    assert_eq!(inputs.read().unwrap(), [Event::MuteSwitch(true)]);
    assert_eq!(inputs.mute(), Mute::Unknown);
}

#[test]
fn the_snapshot_after_loss_supersedes_the_whole_read() {
    let mut inputs = open(Synthetic::new(), Polarity::SetIsMuted);
    inputs.device_mut().set = true;
    inputs.device_mut().send(&[
        DROPPED,
        REPORT,
        (KEY, 138, 1),
        REPORT,
        (SW, SW_MUTE_DEVICE, 0),
        REPORT,
    ]);
    assert_eq!(
        inputs.read().unwrap(),
        [Event::Lost, Event::MuteSwitch(true)]
    );
    assert_eq!(inputs.mute(), Mute::On);
    assert!(!inputs.held(Button::Action));
    inputs.device_mut().send(&[(KEY, 138, 1), REPORT]);
    assert_eq!(
        inputs.read().unwrap(),
        [Event::Button(Button::Action, Action::Press)]
    );
}

#[test]
fn a_second_loss_without_a_report_keeps_the_switch_unknown() {
    let mut inputs = open(Synthetic::new(), Polarity::SetIsMuted);
    inputs.device_mut().send(&[DROPPED, REPORT, DROPPED]);
    assert_eq!(inputs.read().unwrap(), [Event::Lost]);
    assert_eq!(inputs.mute(), Mute::Unknown);
    inputs.device_mut().send(&[REPORT]);
    assert_eq!(inputs.read().unwrap(), [Event::MuteSwitch(false)]);
}

#[test]
fn the_simulator_flushes_queued_keys_and_switches_when_resynchronising() {
    let source = SimulatedInput::default();
    let mut inputs = Inputs::new(
        source.clone(),
        &simulate::input_info(),
        Polarity::SetIsMuted,
    )
    .unwrap();
    source.lose_events();
    source.report();
    for _ in 0..48 {
        source.button(Button::Action, Action::Press);
        source.button(Button::Action, Action::Release);
        source.switch(true);
        source.switch(false);
    }
    source.switch(true);
    assert_eq!(
        inputs.read().unwrap(),
        [Event::Lost, Event::MuteSwitch(true)]
    );
    while source.pending() {
        assert!(inputs.read().unwrap().is_empty());
        assert_eq!(inputs.mute(), Mute::On);
    }
    source.button(Button::Action, Action::Press);
    assert_eq!(
        inputs.read().unwrap(),
        [Event::Button(Button::Action, Action::Press)]
    );
}

#[test]
fn new_enforces_the_byte_contract_on_every_bitmap_ioctl() {
    let cases = [
        (EVIOCGBIT_KEY, 18usize),
        (EVIOCGKEY, 18usize),
        (EVIOCGBIT_SW, 2usize),
        (EVIOCGSW, 2usize),
    ];
    for (request, minimum) in cases {
        let capacity = request_bytes(request);
        for bytes in [minimum - 1, capacity + 1] {
            let mut device = Synthetic::new();
            device.force_reply_bytes(request, bytes);
            assert!(matches!(
                Inputs::new(device, &info(), Polarity::Unverified),
                Err(Error::Invalid(..))
            ));
        }
        let mut device = Synthetic::new();
        device.force_reply_bytes(request, minimum);
        assert!(Inputs::new(device, &info(), Polarity::Unverified).is_ok());
    }
}

#[test]
fn a_short_key_snapshot_cannot_hide_the_action_button() {
    let mut device = Synthetic::new();
    device.pressed = vec![138];
    device.force_reply_bytes(EVIOCGKEY, 17);
    assert!(matches!(
        Inputs::new(device, &info(), Polarity::Unverified),
        Err(Error::Invalid(..))
    ));

    let mut device = Synthetic::new();
    device.pressed = vec![138];
    device.force_reply_bytes(EVIOCGKEY, 18);
    let inputs = Inputs::new(device, &info(), Polarity::Unverified).unwrap();
    assert!(inputs.held(Button::Action));
}

#[test]
fn a_short_switch_snapshot_cannot_falsely_report_unmuted() {
    let mut device = Synthetic::new();
    device.set = true;
    device.force_reply_bytes(EVIOCGSW, 1);
    assert!(matches!(
        Inputs::new(device, &info(), Polarity::SetIsMuted),
        Err(Error::Invalid(..))
    ));

    let mut device = Synthetic::new();
    device.set = true;
    device.force_reply_bytes(EVIOCGSW, 2);
    let inputs = Inputs::new(device, &info(), Polarity::SetIsMuted).unwrap();
    assert_eq!(inputs.mute(), Mute::On);
}

#[test]
fn a_contract_breaking_snapshot_during_resync_closes_the_input() {
    let cases = [
        (EVIOCGKEY, 17usize),
        (EVIOCGKEY, request_bytes(EVIOCGKEY) + 1),
        (EVIOCGSW, 1usize),
        (EVIOCGSW, request_bytes(EVIOCGSW) + 1),
    ];
    for polarity in [Polarity::SetIsMuted, Polarity::SetIsUnmuted] {
        for (request, bytes) in cases {
            let mut device = Synthetic::new();
            device.pressed = vec![138];
            device.set = true;
            let mut inputs = open(device, polarity);
            assert!(inputs.held(Button::Action));
            assert_ne!(inputs.mute(), Mute::Unknown);
            inputs.device_mut().force_reply_bytes(request, bytes);
            inputs.device_mut().send(&[DROPPED, REPORT]);
            assert!(matches!(inputs.read(), Err(Error::Invalid(..))));
            assert_eq!(inputs.mute(), Mute::Unknown);
            assert!(Button::ALL.into_iter().all(|button| !inputs.held(button)));
            assert_eq!(inputs.switch(), None);
            assert!(matches!(inputs.read(), Err(Error::Closed)));
        }
    }
}

#[test]
fn new_monotonic_selects_the_monotonic_clock() {
    let inputs = monotonic();
    assert_eq!(inputs.device().clock.get(), Some(CLOCK_MONOTONIC));
    assert_eq!(inputs.mute(), Mute::Off);
    let inputs = open(Synthetic::new(), Polarity::SetIsMuted);
    assert_eq!(inputs.device().clock.get(), None);
}

#[test]
fn new_monotonic_refuses_a_device_that_rejects_the_clock() {
    for reply in [Err(25), Err(22), Ok(1), Ok(4)] {
        let mut device = Synthetic::new();
        device.clock_reply = reply;
        assert!(Inputs::new_monotonic(device, &info(), Polarity::SetIsMuted).is_err());
    }
}

#[test]
fn read_timed_needs_the_monotonic_clock() {
    let mut inputs = open(Synthetic::new(), Polarity::SetIsMuted);
    inputs
        .device_mut()
        .send_timed(&[(10, 0, (KEY, 138, 1)), (10, 0, REPORT)]);
    assert!(inputs.read_timed().is_err());
    assert!(!inputs.held(Button::Action));
}

#[test]
fn timestamps_follow_each_event_through_split_packets() {
    let records = [
        (10, 500_000, (KEY, 138, 1)),
        (10, 500_000, REPORT),
        (11, 250_000, (KEY, 138, 0)),
        (11, 250_000, REPORT),
    ];
    let expected = [
        (
            at(10, 500_000),
            Event::Button(Button::Action, Action::Press),
        ),
        (
            at(11, 250_000),
            Event::Button(Button::Action, Action::Release),
        ),
    ];
    for split in 1..records.len() {
        let mut inputs = monotonic();
        inputs.device_mut().send_timed(&records[..split]);
        assert_eq!(inputs.read_timed().unwrap(), &expected[..split / 2]);
        inputs.device_mut().send_timed(&records[split..]);
        assert_eq!(inputs.read_timed().unwrap(), &expected[split / 2..]);
        assert!(!inputs.held(Button::Action));
    }
}

#[test]
fn several_reports_in_one_read_keep_their_own_times() {
    let mut inputs = monotonic();
    inputs.device_mut().send_timed(&[
        (10, 999_999, (KEY, 138, 1)),
        (10, 999_999, REPORT),
        (11, 0, (KEY, 115, 1)),
        (11, 0, REPORT),
        (11, 0, (KEY, 115, 0)),
        (11, 0, REPORT),
        (12, 1, (SW, SW_MUTE_DEVICE, 1)),
        (12, 1, REPORT),
    ]);
    assert_eq!(
        inputs.read_timed().unwrap(),
        [
            (
                at(10, 999_999),
                Event::Button(Button::Action, Action::Press)
            ),
            (at(11, 0), Event::Button(Button::VolumeUp, Action::Press)),
            (at(11, 0), Event::Button(Button::VolumeUp, Action::Release)),
            (at(12, 1), Event::MuteSwitch(true)),
        ]
    );
    assert_eq!(inputs.mute(), Mute::On);
    inputs
        .device_mut()
        .send_timed(&[(12, 1, (KEY, 138, 0)), (12, 1, REPORT)]);
    assert_eq!(
        inputs.read_timed().unwrap(),
        [(at(12, 1), Event::Button(Button::Action, Action::Release))]
    );
}

#[test]
fn invalid_or_reversed_times_close_the_input() {
    let press = (KEY, 138, 1);
    let release = (KEY, 138, 0);
    let cases: [&[&[TimedRecord]]; 8] = [
        &[&[(-1, 0, press), (-1, 0, REPORT)]],
        &[&[(10, -1, press), (10, -1, REPORT)]],
        &[&[(10, 1_000_000, press), (10, 1_000_000, REPORT)]],
        &[&[(10, 5, press), (10, 4, REPORT)]],
        &[&[
            (10, 5, press),
            (10, 5, REPORT),
            (10, 4, release),
            (10, 4, REPORT),
        ]],
        &[&[
            (11, 0, press),
            (11, 0, REPORT),
            (10, 999_999, release),
            (10, 999_999, REPORT),
        ]],
        &[
            &[(10, 5, press), (10, 5, REPORT)],
            &[(10, 4, release), (10, 4, REPORT)],
        ],
        &[&[(10, 5, press)], &[(10, 4, REPORT)]],
    ];
    for reads in cases {
        let (last, earlier) = reads.split_last().unwrap();
        let mut inputs = monotonic();
        for records in earlier {
            inputs.device_mut().send_timed(records);
            inputs.read_timed().unwrap();
        }
        inputs.device_mut().send_timed(last);
        assert!(matches!(inputs.read_timed(), Err(Error::Invalid(..))));
        assert_eq!(inputs.switch(), None);
        assert_eq!(inputs.mute(), Mute::Unknown);
        assert!(!inputs.held(Button::Action));
        inputs
            .device_mut()
            .send_timed(&[(20, 0, release), (20, 0, REPORT)]);
        assert!(matches!(inputs.read_timed(), Err(Error::Closed)));
    }
}

#[test]
fn a_timed_overflow_discards_earlier_taps_and_never_timestamps_a_snapshot() {
    for split in [true, false] {
        let mut inputs = monotonic();
        inputs.device_mut().pressed.push(138);
        inputs.device_mut().set = true;
        let mut records = vec![
            (1, 0, (KEY, 138, 1)),
            (1, 1, REPORT),
            (1, 2, (KEY, 138, 0)),
            (1, 3, REPORT),
            (1, 4, DROPPED),
        ];
        if !split {
            records.push((1, 5, REPORT));
        }
        inputs.device_mut().send_timed(&records);
        assert_eq!(inputs.read_timed().unwrap(), [(at(1, 4), Event::Lost)]);
        if split {
            assert_eq!(inputs.mute(), Mute::Unknown);
            inputs.device_mut().send_timed(&[(1, 5, REPORT)]);
            assert!(inputs.read_timed().unwrap().is_empty());
        }
        assert!(inputs.held(Button::Action));
        assert_eq!(inputs.mute(), Mute::On);
        inputs
            .device_mut()
            .send_timed(&[(2, 0, (KEY, 138, 0)), (2, 1, REPORT)]);
        assert_eq!(
            inputs.read_timed().unwrap(),
            [(at(2, 0), Event::Button(Button::Action, Action::Release))]
        );
    }
}
