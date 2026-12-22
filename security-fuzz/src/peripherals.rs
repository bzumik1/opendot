use crate::source::Source;
use opendot_peripherals::{
    files::Files,
    input::{
        self, Action, Button, EVENT_BYTES, EVIOCGBIT_KEY, EVIOCGBIT_SW, EVIOCGID, EVIOCGKEY,
        EVIOCGNAME, EVIOCGPHYS, EVIOCGSW, EVIOCSCLOCKID, Event, EventDevice, InputInfo, Inputs,
        Polarity, SW_MUTE_DEVICE,
    },
    light, ring,
    scene::Mute,
    thermal,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    path::PathBuf,
    time::Duration,
};

const NUMBERS: [&str; 16] = [
    "0",
    "1",
    "255",
    "256",
    " ",
    "\n",
    "-",
    "+",
    "150000",
    "150001",
    "4294967295",
    "18446744073709551616",
    ".",
    "[none]",
    "red green blue",
    "ffffffffffffffff",
];

struct Tree {
    before: BTreeMap<String, String>,
    after: BTreeMap<String, String>,
    turn: usize,
    reads: Cell<usize>,
}

impl Tree {
    fn now(&self) -> &BTreeMap<String, String> {
        match self.reads.get() >= self.turn {
            true => &self.after,
            false => &self.before,
        }
    }
}

impl Files for Tree {
    fn read(&self, path: &str) -> io::Result<String> {
        let text = self.now().get(path).cloned();
        self.reads.set(self.reads.get() + 1);
        text.ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        let prefix = format!("{path}/");
        let names: BTreeSet<_> = self
            .now()
            .keys()
            .filter_map(|key| key.strip_prefix(&prefix)?.split('/').next())
            .map(str::to_owned)
            .collect();
        match names.is_empty() {
            true => Err(io::ErrorKind::NotFound.into()),
            false => Ok(names.into_iter().collect()),
        }
    }

    fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        self.read(path).map(PathBuf::from)
    }
}

fn valid(chip: ring::Chip, six: bool, sync: bool) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let mut put = |path: String, text: &str| {
        files.insert(path, text.to_owned());
    };
    put("class/thermal/thermal_zone0/type".into(), "cpu-thermal\n");
    put("class/thermal/thermal_zone0/temp".into(), "41234\n");
    if six {
        let path = "class/thermal/thermal_zone0/opendot_temperatures";
        put(path.into(), "41000 42000 -5 43000 40000 39000\n");
    }
    let iio = "bus/iio/devices/iio:device0";
    for (name, text) in [
        ("name", "tsl2540\n"),
        ("in_intensity_calibscale", "16\n"),
        ("in_intensity_calibscale_available", "1 4 16 128\n"),
        ("in_intensity_integration_time", "0.100100\n"),
        (
            "in_intensity_integration_time_available",
            "[0.002730 0.002782 0.711982]\n",
        ),
        ("in_intensity0_raw", "812\n"),
        ("in_intensity1_raw", "65535\n"),
    ] {
        put(format!("{iio}/{name}"), text);
    }
    for index in 0..ring::MODULES {
        let module = format!("class/leds/{}:ledmod_{index}", chip.name());
        put(format!("{module}/multi_index"), "green red blue\n");
        put(format!("{module}/multi_intensity"), "0 17 255\n");
        put(format!("{module}/brightness"), "255\n");
        put(format!("{module}/max_brightness"), "255\n");
        put(format!("{module}/trigger"), "[none] timer\n");
        put(format!("{module}/device"), "/sys/devices/ring");
        put(
            format!("{module}/device/driver"),
            &format!("/sys/bus/{}", chip.driver()),
        );
        if sync {
            put(format!("{module}/opendot_sync"), "1\n");
        }
    }
    let event = "class/input/event3";
    for (name, text) in [
        ("dev", "13:67\n"),
        ("device/name", "gpio-keys\n"),
        ("device/phys", "gpio-keys/input0\n"),
        ("device/id/bustype", "0019\n"),
        ("device/id/vendor", "0001\n"),
        ("device/id/product", "0001\n"),
        ("device/id/version", "0100\n"),
        ("device/capabilities/key", "400 e000000000000 0\n"),
        ("device/capabilities/sw", "4000\n"),
    ] {
        put(format!("{event}/{name}"), text);
    }
    files
}

pub fn attributes(data: &[u8]) {
    let mut source = Source::new(data);
    let chip = source.pick(&ring::Chip::ALL);
    let (six, sync) = (source.bool(), source.bool());
    let before = valid(chip, six, sync);
    let mut after = before.clone();
    let changes = source.below(4);
    for _ in 0..changes {
        let key = after.keys().nth(source.below(after.len())).unwrap().clone();
        match source.below(4) {
            0 => {
                after.remove(&key);
            }
            1 => {
                let text = after.remove(&key).unwrap();
                let end = key.rsplit_once('/').unwrap().0.to_owned();
                after.insert(format!("{end}{}/x", source.byte()), text);
            }
            2 => after
                .get_mut(&key)
                .unwrap()
                .push_str(&source.text(&NUMBERS)),
            _ => {
                after.insert(key, source.text(&NUMBERS));
            }
        }
    }
    let tree = Tree {
        before,
        after,
        turn: source.below(64),
        reads: Cell::new(0),
    };
    let mut reader = thermal::Reader::default();
    for _ in 0..3 {
        let heat = reader.read(&tree);
        assert!(
            !heat
                .as_ref()
                .is_ok_and(|heat| !(-20_000..=150_000).contains(&heat.millidegrees))
        );
        assert!(changes > 0 || heat.unwrap().millidegrees == if six { 43_000 } else { 41_234 });
    }
    let seen = light::read(&tree);
    if let Ok(seen) = &seen {
        assert!((2_730..=u32::MAX).contains(&seen.settings.integration_us) || changes > 0);
    }
    let found = ring::discover(&tree);
    if let Ok(found) = &found {
        assert_eq!(found.modules.len(), ring::MODULES);
        for module in &found.modules {
            let state = module.state;
            assert!(state.brightness <= 255 && state.intensity.iter().all(|&v| v <= 255));
            assert!(
                ring::Color::Red != module.channels[0]
                    || module.channels[1..].iter().all(|&c| c != ring::Color::Red)
            );
        }
        let together = ring::synchronous(&tree, found);
        assert!(changes > 0 || together.unwrap() == sync);
    }
    let keys = input::discover(&tree);
    if let Ok(info) = &keys {
        assert_eq!((info.phys.as_str(), info.id[0]), ("gpio-keys/input0", 0x19));
    }
    assert!(changes > 0 || (seen.is_ok() && found.is_ok() && keys.is_ok()));
}

pub fn bitmap(data: &[u8]) {
    let mut source = Source::new(data);
    let bits = source.pick(&[32, 64]);
    let text = source.text(&[
        "0",
        "1",
        "f",
        " ",
        "\n",
        "8000000000000000",
        "ffffffff",
        "x",
        "-",
    ]);
    let found = input::parse_bitmap(&text, bits);
    let Some(codes) = found else {
        return;
    };
    assert!(codes.is_sorted() && codes.len() <= 4 * text.len());
    let mut expected = Vec::new();
    for (place, word) in text.split_whitespace().rev().enumerate() {
        let value = u64::from_str_radix(word, 16).unwrap();
        for bit in 0..64 {
            if value >> bit & 1 == 1 {
                assert!(bit < u32::from(bits));
                expected.push(place * usize::from(bits) + bit as usize);
            }
        }
    }
    assert!(codes.iter().map(|&code| usize::from(code)).eq(expected));
}

#[derive(Clone, Copy)]
struct Record {
    at: Duration,
    kind: u16,
    code: u16,
    value: i32,
}

struct Panel {
    down: [bool; 4],
    switch: bool,
    queue: RefCell<VecDeque<Record>>,
    chunk: usize,
    short: Option<(u32, usize)>,
    torn: usize,
}

fn info() -> InputInfo {
    InputInfo {
        event: "event3".into(),
        device: (13, 67),
        name: "gpio-keys".into(),
        phys: "gpio-keys/input0".into(),
        id: [0x19, 1, 1, 0x100],
    }
}

fn set(buf: &mut [u8], code: u16) {
    buf[usize::from(code / 8)] |= 1 << (code % 8);
}

impl EventDevice for Panel {
    fn device_number(&self) -> io::Result<(u32, u32)> {
        Ok(info().device)
    }

    fn query(&self, request: u32, buf: &mut [u8]) -> io::Result<usize> {
        let answer = match request {
            EVIOCGID => {
                for (field, id) in buf.as_chunks_mut::<2>().0.iter_mut().zip(info().id) {
                    *field = id.to_ne_bytes();
                }
                buf.len()
            }
            EVIOCGNAME | EVIOCGPHYS => {
                let text = if request == EVIOCGNAME {
                    info().name
                } else {
                    info().phys
                };
                buf[..text.len()].copy_from_slice(text.as_bytes());
                text.len() + 1
            }
            EVIOCGBIT_KEY | EVIOCGKEY => {
                for (button, down) in Button::ALL.into_iter().zip(self.down) {
                    if down || request == EVIOCGBIT_KEY {
                        set(buf, button.code());
                    }
                }
                if request == EVIOCGKEY {
                    self.queue.borrow_mut().retain(|record| record.kind != 1);
                }
                buf.len()
            }
            EVIOCGBIT_SW | EVIOCGSW => {
                if self.switch || request == EVIOCGBIT_SW {
                    set(buf, SW_MUTE_DEVICE);
                }
                if request == EVIOCGSW {
                    self.queue.borrow_mut().retain(|record| record.kind != 5);
                }
                buf.len()
            }
            EVIOCSCLOCKID => 0,
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        Ok(match self.short {
            Some((which, length)) if which == request => length,
            _ => answer,
        })
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut queue = self.queue.borrow_mut();
        let count = queue.len().min(self.chunk).min(buf.len() / EVENT_BYTES);
        if count == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        for slot in buf.as_chunks_mut::<EVENT_BYTES>().0[..count].iter_mut() {
            let record = queue.pop_front().unwrap();
            slot[..8].copy_from_slice(&(record.at.as_secs() as i64).to_ne_bytes());
            slot[8..16].copy_from_slice(&i64::from(record.at.subsec_micros()).to_ne_bytes());
            slot[16..18].copy_from_slice(&record.kind.to_ne_bytes());
            slot[18..20].copy_from_slice(&record.code.to_ne_bytes());
            slot[20..].copy_from_slice(&record.value.to_ne_bytes());
        }
        Ok(count * EVENT_BYTES - std::mem::take(&mut self.torn))
    }
}

fn note(held: &mut Option<[bool; 4]>, event: Event) {
    match (event, &mut *held) {
        (Event::Lost, _) => *held = None,
        (Event::Button(button, action), Some(held)) => {
            let at = Button::ALL.iter().position(|&b| b == button).unwrap();
            assert_eq!(held[at], action != Action::Press, "{button:?} {action:?}");
            held[at] = action != Action::Release;
        }
        _ => {}
    }
}

pub fn keys(data: &[u8]) {
    let mut source = Source::new(data);
    let polarity = source.pick(&[
        Polarity::Unverified,
        Polarity::SetIsMuted,
        Polarity::SetIsUnmuted,
    ]);
    let timed = source.bool();
    let short = (source.below(16) == 0).then(|| {
        let requests = [
            EVIOCGID,
            EVIOCGNAME,
            EVIOCGPHYS,
            EVIOCGBIT_KEY,
            EVIOCGBIT_SW,
            EVIOCGKEY,
            EVIOCGSW,
        ];
        (source.pick(&requests), source.below(300))
    });
    let panel = Panel {
        down: [false; 4],
        switch: source.bool(),
        queue: RefCell::default(),
        chunk: 1 + source.below(80),
        short,
        torn: 0,
    };
    let open = if timed {
        Inputs::new_monotonic
    } else {
        Inputs::new
    };
    let Ok(mut inputs) = open(panel, &info(), polarity) else {
        assert!(short.is_some());
        return;
    };
    let mut honest = short.is_none();
    let mut held = Some([false; 4]);
    let mut now = Duration::from_secs(1);
    while !source.is_empty() {
        let kernel = inputs.device_mut();
        let step = source.byte();
        let push = |kernel: &Panel, kind, code, value| {
            kernel.queue.borrow_mut().push_back(Record {
                at: now,
                kind,
                code,
                value,
            });
        };
        match step % 16 {
            0..=4 => {
                let at = source.below(4);
                kernel.down[at] ^= true;
                push(
                    kernel,
                    1,
                    Button::ALL[at].code(),
                    i32::from(kernel.down[at]),
                );
                push(kernel, 0, 0, 0);
            }
            5 | 6 => {
                kernel.switch ^= true;
                push(kernel, 5, SW_MUTE_DEVICE, i32::from(kernel.switch));
                push(kernel, 0, 0, 0);
            }
            7 => {
                let at = source.below(4);
                if kernel.down[at] {
                    push(kernel, 1, Button::ALL[at].code(), 2);
                    push(kernel, 0, 0, 1);
                }
            }
            8 => {
                kernel.queue.borrow_mut().clear();
                push(kernel, 0, 3, 0);
                push(kernel, 0, 0, 0);
            }
            9 if kernel.queue.borrow().len() < 1024 => {
                for _ in 0..=source.byte() {
                    push(kernel, 1, 30, 1);
                }
                push(kernel, 1, 30, 0);
                push(kernel, 0, 0, 0);
            }
            10 => now += Duration::from_micros(source.number() % 1_000_000_000),
            11 if step >= 128 => {
                honest = false;
                now = Duration::from_micros(source.number());
            }
            12 if step >= 128 => {
                honest = false;
                push(
                    kernel,
                    source.u16() % 8,
                    source.u16() % 160,
                    source.number() as i32,
                );
            }
            13 if step >= 192 => {
                honest = false;
                kernel.torn = source.below(EVENT_BYTES);
            }
            _ => {}
        }
        if source.bool() {
            continue;
        }
        let rounds = 1 + source.below(3);
        for _ in 0..rounds {
            let events = match timed {
                true => inputs.read_timed().map(|events| {
                    assert!(events.is_sorted_by_key(|(at, _)| *at));
                    events.into_iter().map(|(_, event)| event).collect()
                }),
                false => inputs.read(),
            };
            let Ok(events) = events else {
                assert!(!honest);
                assert!(inputs.read().is_err() && inputs.switch().is_none());
                assert!(Button::ALL.into_iter().all(|button| !inputs.held(button)));
                assert!(inputs.mute() == Mute::Unknown && !inputs.at_report_boundary());
                return;
            };
            assert!(events.len() <= 256 + 64 + 5);
            for event in events {
                note(&mut held, event);
            }
            if held.is_none() && inputs.at_report_boundary() {
                held = Some(Button::ALL.map(|button| inputs.held(button)));
            }
        }
        if polarity == Polarity::Unverified || inputs.switch().is_none() {
            assert_eq!(inputs.mute(), Mute::Unknown);
        }
    }
    if !honest {
        return;
    }
    while !inputs.device().queue.borrow().is_empty() {
        inputs.read().unwrap();
    }
    assert!(inputs.at_report_boundary());
    let kernel = inputs.device();
    assert_eq!(Button::ALL.map(|button| inputs.held(button)), kernel.down);
    assert_eq!(inputs.switch(), Some(kernel.switch));
    let expected = match polarity {
        Polarity::Unverified => Mute::Unknown,
        Polarity::SetIsMuted if kernel.switch => Mute::On,
        Polarity::SetIsUnmuted if !kernel.switch => Mute::On,
        _ => Mute::Off,
    };
    assert_eq!(inputs.mute(), expected);
}
