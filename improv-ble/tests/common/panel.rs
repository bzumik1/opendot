use improv_ble::gate::{ButtonDevice, Gate};
use opendot_peripherals::input::{
    Button, EVENT_BYTES, EVIOCGBIT_KEY, EVIOCGBIT_SW, EVIOCGID, EVIOCGKEY, EVIOCGNAME, EVIOCGPHYS,
    EVIOCSCLOCKID, EventDevice, InputInfo, SW_MUTE_DEVICE,
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::c_long,
    io,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

const SYN: u16 = 0;
const KEY: u16 = 1;
const SWITCH: u16 = 5;
const NAME: &str = "gpio-keys";
const PHYS: &str = "gpio-keys/input0";
const ID: [u16; 4] = [0x19, 1, 1, 0x100];
const DEVICE: (u32, u32) = (13, 64);

type Report = Vec<(u16, u16, i32)>;

pub struct World {
    now: Cell<Duration>,
    real: Option<Instant>,
    latency: Cell<Duration>,
    held: Cell<Option<Button>>,
    reports: RefCell<VecDeque<(Duration, Report)>>,
}

impl World {
    pub fn simulated() -> Rc<Self> {
        Self::new(None)
    }

    pub fn real() -> Rc<Self> {
        Self::new(Some(Instant::now()))
    }

    fn new(real: Option<Instant>) -> Rc<Self> {
        Rc::new(Self {
            now: Cell::default(),
            real,
            latency: Cell::default(),
            held: Cell::default(),
            reports: RefCell::default(),
        })
    }

    pub fn now(&self) -> Duration {
        self.real.map_or(self.now.get(), |start| start.elapsed())
    }

    pub fn delay_delivery(&self, latency: Duration) {
        self.latency.set(latency);
    }

    pub fn advance(&self, by: Duration) {
        match self.real {
            Some(_) => thread::sleep(by),
            None => self.now.set(self.now.get() + by),
        }
    }

    pub fn hold_down(&self, button: Option<Button>) {
        self.held.set(button);
    }

    pub fn report(&self, at: Duration, records: &[(u16, u16, i32)]) {
        self.fragment(at, &[records, &[(SYN, 0, 0)]].concat());
    }

    pub fn fragment(&self, at: Duration, records: &[(u16, u16, i32)]) {
        let mut reports = self.reports.borrow_mut();
        assert!(reports.back().is_none_or(|(last, _)| *last <= at));
        reports.push_back((at, records.to_vec()));
    }

    pub fn key(&self, at: Duration, button: Button, down: bool) {
        self.report(at, &[(KEY, button.code(), i32::from(down))]);
    }

    pub fn hold(&self, at: Duration, length: Duration) {
        self.key(at, Button::Action, true);
        self.key(at + length, Button::Action, false);
    }

    pub fn mute_switch(&self, at: Duration, set: bool) {
        self.report(at, &[(SWITCH, SW_MUTE_DEVICE, i32::from(set))]);
    }

    pub fn overflow(&self, at: Duration) {
        self.report(at, &[(SYN, 3, 0)]);
    }

    fn due(&self) -> Option<Duration> {
        let reports = self.reports.borrow();
        reports.front().map(|(at, _)| *at + self.latency.get())
    }
}

pub struct Panel(pub Rc<World>);

impl Panel {
    pub fn gate(world: &Rc<World>) -> Gate<Self> {
        let info = InputInfo {
            event: "event0".into(),
            device: DEVICE,
            name: NAME.into(),
            phys: PHYS.into(),
            id: ID,
        };
        Gate::new(Self(world.clone()), &info).unwrap()
    }
}

fn set_bits(buf: &mut [u8], codes: &[u16]) {
    for code in codes {
        buf[usize::from(code / 8)] |= 1 << (code % 8);
    }
}

impl EventDevice for Panel {
    fn device_number(&self) -> io::Result<(u32, u32)> {
        Ok(DEVICE)
    }

    fn query(&self, request: u32, buf: &mut [u8]) -> io::Result<usize> {
        if request == EVIOCSCLOCKID {
            assert_eq!(buf, 1i32.to_ne_bytes());
            return Ok(0);
        }
        buf.fill(0);
        match request {
            EVIOCGID => {
                for (bytes, value) in buf.chunks_mut(2).zip(ID) {
                    bytes.copy_from_slice(&value.to_ne_bytes());
                }
                return Ok(0);
            }
            EVIOCGNAME => buf[..NAME.len()].copy_from_slice(NAME.as_bytes()),
            EVIOCGPHYS => buf[..PHYS.len()].copy_from_slice(PHYS.as_bytes()),
            EVIOCGBIT_KEY => set_bits(buf, &Button::ALL.map(Button::code)),
            EVIOCGBIT_SW => set_bits(buf, &[SW_MUTE_DEVICE]),
            EVIOCGKEY => set_bits(buf, self.0.held.get().map(Button::code).as_slice()),
            _ => {}
        }
        Ok(buf.len())
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0.due().is_none_or(|due| due > self.0.now()) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let (at, records) = self.0.reports.borrow_mut().pop_front().unwrap();
        let mut len = 0;
        for (kind, code, value) in records {
            let mut record = Vec::with_capacity(EVENT_BYTES);
            record.extend((at.as_secs() as c_long).to_ne_bytes());
            record.extend(c_long::from(at.subsec_micros()).to_ne_bytes());
            record.extend(kind.to_ne_bytes());
            record.extend(code.to_ne_bytes());
            record.extend(value.to_ne_bytes());
            buf[len..][..EVENT_BYTES].copy_from_slice(&record);
            len += EVENT_BYTES;
        }
        Ok(len)
    }
}

impl ButtonDevice for Panel {
    fn wait(&self, timeout: Duration) -> io::Result<bool> {
        let now = self.0.now();
        let due = self.0.due().filter(|due| *due <= now + timeout);
        self.0
            .advance(due.map_or(timeout, |due| due.saturating_sub(now)));
        Ok(due.is_some())
    }
}
