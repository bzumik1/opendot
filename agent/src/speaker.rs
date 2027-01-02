use crate::{
    alsa::{AlsaSink, Fault, Pcm},
    dl2,
    pcm::{Format, Sink},
    speaker_tone::Voicing,
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub const DIGITAL_VOLUME_MAX: i64 = 67;
pub const SPEAKER_VOLUME_MAX: i64 = 1;
pub const BUFFER_FRAMES: u32 = 7_680;
pub const CEILING_RANGE: std::ops::RangeInclusive<i32> = -60..=-12;
pub const DEFAULT_CEILING: i32 = -31;
pub const OFF_WAIT: Duration = Duration::from_millis(200);
const MAX_RESTARTS: u32 = 8;
const LOW_FRAMES: u64 = 2_880;
const FILL_FRAMES: u64 = 1_920;
const EDGE_FRAMES: u64 = 480;
const QUIET_FRAMES: u64 = 60 * 96_000;
const GAP_LINES: u32 = 8;
const OFF_STEP: Duration = Duration::from_millis(10);
const ENODATA: i32 = 61;
const GAIN_ONE: i64 = 1 << 16;
const DRIVER_DIRECTORY: &str = "sys/bus/i2c/drivers/max98396";
const AMPLIFIER_SUFFIX: &str = "-0038";
const PLAYBACK_PROPERTY: &str = "proc/device-tree/sound/opendot,playback-enabled";
const FAULT_FILE: &str = "speaker_fault";
const PVDD_FILE: &str = "speaker_pvdd_mv";
const SILENCE_FILE: &str = "speaker_silence";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ceiling {
    dbfs: i32,
    gain: i64,
}

impl Ceiling {
    pub fn new(dbfs: i32) -> Result<Self, String> {
        if !CEILING_RANGE.contains(&dbfs) {
            return Err(format!(
                "--speaker-ceiling-dbfs must be an integer from {} to {}",
                CEILING_RANGE.start(),
                CEILING_RANGE.end()
            ));
        }
        let gain = (f64::from(GAIN_ONE as i32) * 10f64.powf(f64::from(dbfs) / 20.0)).floor() as i64;
        Ok(Self { dbfs, gain })
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let valid = text
            .strip_prefix('-')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
        match text.parse::<i32>() {
            Ok(value) if valid => Self::new(value),
            _ => Err(format!(
                "--speaker-ceiling-dbfs must be an integer from {} to {}",
                CEILING_RANGE.start(),
                CEILING_RANGE.end()
            )),
        }
    }

    pub fn dbfs(self) -> i32 {
        self.dbfs
    }

    #[cfg(test)]
    pub fn scale(self, sample: i16) -> i16 {
        (i64::from(sample) * self.gain / GAIN_ONE) as i16
    }

    #[cfg(test)]
    pub fn apply(self, pcm: &[u8]) -> Vec<u8> {
        pcm.as_chunks::<2>()
            .0
            .iter()
            .flat_map(|pair| self.scale(i16::from_le_bytes(*pair)).to_le_bytes())
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Opening {
    Busy,
    Refused(String),
}

pub trait Board {
    type Pcm: Pcm + Send;

    fn verify(&mut self) -> Result<(), String>;
    fn disarm(&mut self) -> Result<(), String>;
    fn arm(&mut self) -> Result<(), String>;
    fn open(&mut self) -> Result<Self::Pcm, Opening>;
    fn close(&mut self, pcm: Self::Pcm) -> Result<(), String>;
    fn fault(&mut self) -> bool;
    fn off(&mut self) -> bool;
    fn silence(&mut self) -> Result<(), String>;
}

#[derive(Default)]
struct Silence {
    last: [i16; 2],
    faded: u64,
    rising: Option<u64>,
    gap: u64,
    balance: u64,
    gaps: u32,
    total: u64,
}

impl Silence {
    fn piece(&mut self) -> Vec<u8> {
        let mut pcm = Vec::with_capacity(FILL_FRAMES as usize * 4);
        for frame in self.faded..self.faded + FILL_FRAMES {
            let left = EDGE_FRAMES.saturating_sub(frame + 1);
            for sample in self.last {
                pcm.extend_from_slice(&part(sample, left).to_le_bytes());
            }
        }
        self.faded += FILL_FRAMES;
        self.gap += FILL_FRAMES;
        self.balance += FILL_FRAMES;
        pcm
    }

    fn sound(&mut self, pcm: &mut [u8]) -> Option<u64> {
        if std::mem::take(&mut self.faded) > 0 {
            self.rising = Some(0);
        }
        let mut ended = None;
        for frame in pcm.as_chunks_mut::<4>().0 {
            let mut samples = [
                i16::from_le_bytes([frame[0], frame[1]]),
                i16::from_le_bytes([frame[2], frame[3]]),
            ];
            if let Some(done) = self.rising {
                let done = done + 1;
                samples = samples.map(|sample| part(sample, done));
                frame[..2].copy_from_slice(&samples[0].to_le_bytes());
                frame[2..].copy_from_slice(&samples[1].to_le_bytes());
                self.rising = (done < EDGE_FRAMES).then_some(done);
                if self.rising.is_none() {
                    let gap = std::mem::take(&mut self.gap);
                    self.gaps += 1;
                    self.total += gap;
                    ended = Some(gap);
                }
            }
            self.last = samples;
            self.balance = self.balance.saturating_sub(1);
        }
        ended
    }
}

fn part(sample: i16, of_edge: u64) -> i16 {
    (i64::from(sample) * of_edge as i64 / EDGE_FRAMES as i64) as i16
}

fn millis(frames: u64) -> u64 {
    frames * 1_000 / u64::from(dl2::FORMAT.rate)
}

struct Stream<P> {
    sink: AlsaSink<P>,
    fed: Instant,
}

pub struct Speaker<B: Board, V: Voicing> {
    board: B,
    voicing: V,
    stream: Option<Stream<B::Pcm>>,
    pending: Option<Format>,
    latched: bool,
    reasons: Vec<String>,
    restarts: u32,
    silence: Silence,
    #[cfg(test)]
    underruns: Vec<String>,
    #[cfg(test)]
    filled: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl<B: Board, V: Voicing> Speaker<B, V> {
    pub fn new(mut board: B, voicing: V) -> Result<Self, String> {
        board.disarm()?;
        board.verify()?;
        Ok(Self {
            board,
            voicing,
            stream: None,
            pending: None,
            latched: false,
            reasons: Vec::new(),
            restarts: 0,
            silence: Silence::default(),
            #[cfg(test)]
            underruns: Vec::new(),
            #[cfg(test)]
            filled: std::sync::Arc::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn underruns(&self) -> &[String] {
        &self.underruns
    }

    #[cfg(test)]
    pub(crate) fn filled(&self) -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
        std::sync::Arc::clone(&self.filled)
    }

    #[cfg(test)]
    pub(crate) fn reasons(&self) -> &[String] {
        &self.reasons
    }

    fn latch(&mut self, reason: &str) {
        self.latched = true;
        if !self.reasons.iter().any(|known| known == reason) {
            self.reasons.push(reason.to_owned());
            eprintln!("output: speaker stopped for good: {reason}");
        }
    }

    fn report_underrun(&mut self, details: String) {
        eprintln!("output: speaker underrun {details}");
        #[cfg(test)]
        self.underruns.push(details);
    }

    fn report_silence(&mut self, details: String) {
        eprintln!("output: speaker {details}");
        #[cfg(test)]
        self.filled.lock().unwrap().push(details);
    }

    fn count_silence(&mut self) {
        let Silence {
            gap, gaps, total, ..
        } = std::mem::take(&mut self.silence);
        if total > 0 {
            self.report_silence(format!("filled {gaps} gaps, {} ms in all", millis(total)));
        }
        if gap > 0 {
            self.report_silence(format!("filled {} ms before the end", millis(gap)));
        }
    }

    fn wait_off(&mut self) -> bool {
        let started = Instant::now();
        let mut off = self.board.off();
        while !off && started.elapsed() < OFF_WAIT {
            thread::sleep(OFF_STEP);
            off = self.board.off();
        }
        off || self.board.off()
    }

    fn silence(&mut self) {
        match self.board.silence() {
            Err(error) => self.latch(&format!("the amplifier could not be silenced: {error}")),
            Ok(()) => {
                if !self.wait_off() {
                    self.latch("the amplifier may still be on");
                }
            }
        }
    }

    fn disarm_or_silence(&mut self) -> bool {
        if self.board.disarm().is_ok() {
            return true;
        }
        self.silence();
        false
    }

    fn start(&mut self, format: Format) -> bool {
        if format != dl2::FORMAT {
            return false;
        }
        if self.board.fault() {
            self.latch("the amplifier reports a fault");
            return false;
        }
        if let Err(reason) = self.board.arm() {
            self.disarm_or_silence();
            self.latch(&format!("the amplifier cannot be armed: {reason}"));
            return false;
        }
        let pcm = match self.board.open() {
            Ok(pcm) => pcm,
            Err(Opening::Busy) => {
                if !self.disarm_or_silence() {
                    self.latch("the amplifier could not be disarmed");
                }
                return false;
            }
            Err(Opening::Refused(reason)) => {
                self.disarm_or_silence();
                self.latch(&format!("the PCM is refused: {reason}"));
                return false;
            }
        };
        let mut sink = AlsaSink::new(pcm, dl2::FORMAT, BUFFER_FRAMES);
        sink.begin(format);
        self.stream = Some(Stream {
            sink,
            fed: Instant::now(),
        });
        true
    }

    fn finish(&mut self) {
        let Some(mut stream) = self.stream.take() else {
            return;
        };
        stream.sink.abandon();
        let halted = stream.sink.halt_error().is_some();
        let closed = self.board.close(stream.sink.into_pcm());
        let off = self.wait_off();
        let disarmed = self.board.disarm().is_ok();
        let faulted = self.board.fault();
        let mut reasons = Vec::new();
        if halted {
            reasons.push("the PCM could not be halted");
        }
        if closed.is_err() {
            reasons.push("the PCM could not be closed");
        }
        if !off {
            reasons.push("the amplifier did not switch off");
        }
        if !disarmed {
            reasons.push("the amplifier could not be disarmed");
        }
        for reason in &reasons {
            self.latch(reason);
        }
        if !reasons.is_empty() {
            self.silence();
        }
        if faulted {
            self.latch("the amplifier reports a fault");
        }
    }

    #[cfg(all(test, opendot_aloop))]
    pub(crate) fn restarts(&self) -> usize {
        self.restarts as usize
    }

    fn shaped(&mut self, mut pcm: Vec<u8>, cancel: &AtomicBool) -> bool {
        if !self.voicing.shape(&mut pcm) {
            self.latch("the speaker engine failed or passed its ceiling");
            self.finish();
            return false;
        }
        self.feed(&pcm, cancel, true)
    }

    fn feed(&mut self, pcm: &[u8], cancel: &AtomicBool, restart: bool) -> bool {
        loop {
            if self.board.fault() {
                self.latch("the amplifier reports a fault");
                self.finish();
                return false;
            }
            let Some(stream) = self.stream.as_mut() else {
                return false;
            };
            let played = stream.sink.write(pcm, cancel);
            let silent = stream.fed.elapsed().as_millis();
            stream.fed = Instant::now();
            if self.board.fault() {
                self.latch("the amplifier reports a fault");
                self.finish();
                return false;
            }
            if played {
                return true;
            }
            let underrun =
                stream.sink.fault() == Some(Fault::Xrun) && stream.sink.halt_error().is_none();
            self.finish();
            if underrun && !restart {
                self.report_underrun(format!(
                    "after the last sample, {silent} ms after the last block"
                ));
                return !self.latched && !cancel.load(Ordering::SeqCst);
            }
            let Some(format) = self.pending else {
                return false;
            };
            if !underrun || self.latched || cancel.load(Ordering::SeqCst) {
                return false;
            }
            if self.restarts >= MAX_RESTARTS {
                self.report_underrun(format!(
                    "{}, {silent} ms after the last block, given up",
                    self.restarts + 1
                ));
                return false;
            }
            self.restarts += 1;
            self.report_underrun(format!(
                "{} of {MAX_RESTARTS}, {silent} ms after the last block, playing on",
                self.restarts
            ));
            if !self.start(format) {
                return false;
            }
        }
    }
}

impl<B: Board, V: Voicing> Sink for Speaker<B, V> {
    fn begin(&mut self, format: Format) {
        self.count_silence();
        self.pending = Some(format);
        self.restarts = 0;
        self.voicing.begin();
        if let Some(stream) = self.stream.as_mut() {
            stream.sink.begin(format);
            if stream.sink.fault().is_some() {
                self.finish();
            }
        }
    }

    fn write(&mut self, pcm: &[u8], cancel: &AtomicBool) -> bool {
        if self.latched {
            return false;
        }
        if pcm.is_empty() {
            return true;
        }
        if !pcm.len().is_multiple_of(2) {
            self.finish();
            return false;
        }
        if self.stream.is_none() {
            let Some(format) = self.pending else {
                return false;
            };
            if cancel.load(Ordering::SeqCst) || !self.start(format) {
                return false;
            }
        }
        let mut pcm = pcm.to_vec();
        if let Some(gap) = self.silence.sound(&mut pcm)
            && self.silence.gaps <= GAP_LINES
        {
            self.report_silence(format!(
                "gap {} filled with {} ms of silence, playing on",
                self.silence.gaps,
                millis(gap)
            ));
        }
        self.shaped(pcm, cancel)
    }

    fn drain(&mut self, cancel: &AtomicBool) -> bool {
        if self.latched {
            return false;
        }
        let ringing = self.voicing.tail_frames();
        let silent = self
            .silence
            .gap
            .saturating_sub(EDGE_FRAMES + ringing as u64);
        self.count_silence();
        let Some(stream) = self.stream.as_mut() else {
            return true;
        };
        if stream.sink.holds_less(silent) {
            self.finish();
            return !self.latched && !cancel.load(Ordering::SeqCst);
        }
        let ringing = ringing * dl2::FORMAT.frame_bytes();
        if ringing > 0 && !self.shaped(vec![0; ringing], cancel) {
            self.finish();
            return false;
        }
        let tail = vec![0u8; BUFFER_FRAMES as usize * dl2::FORMAT.frame_bytes()];
        let drained = self.feed(&tail, cancel, false)
            && self
                .stream
                .as_mut()
                .is_none_or(|stream| stream.sink.drain(cancel));
        self.finish();
        drained && !self.latched
    }

    fn discard(&mut self) {
        self.count_silence();
        self.finish();
    }

    #[cfg(feature = "announce")]
    fn started(&mut self) -> bool {
        self.stream
            .as_mut()
            .is_some_and(|stream| stream.sink.started())
    }

    #[cfg(feature = "announce")]
    fn keep(&mut self, cancel: &AtomicBool) -> bool {
        if self.latched {
            return false;
        }
        let resumed = self.restarts > 0;
        if !self
            .stream
            .as_mut()
            .is_some_and(|stream| stream.sink.runs_out(LOW_FRAMES, resumed))
        {
            return true;
        }
        if self.silence.balance >= QUIET_FRAMES {
            self.report_silence(format!(
                "had {} s more silence than sound, given up",
                millis(QUIET_FRAMES) / 1_000
            ));
            self.finish();
            return false;
        }
        let pcm = self.silence.piece();
        self.shaped(pcm, cancel)
    }

    fn healthy(&self) -> bool {
        !self.latched
    }

    fn owns_volume(&self) -> bool {
        V::OWNS_VOLUME
    }
}

impl<B: Board, V: Voicing> Drop for Speaker<B, V> {
    fn drop(&mut self) {
        self.finish();
    }
}

pub fn amp_is_off(read: io::Result<String>) -> bool {
    matches!(read, Err(error) if error.raw_os_error() == Some(ENODATA))
}

pub fn fault_value(read: io::Result<String>) -> bool {
    !matches!(read, Ok(text) if text.trim_end_matches('\n') == "0")
}

#[derive(Debug)]
pub struct Files {
    directory: PathBuf,
    property: PathBuf,
}

impl Files {
    pub fn find(root: &Path) -> Result<Self, String> {
        let drivers = root.join(DRIVER_DIRECTORY);
        let entries = fs::read_dir(&drivers)
            .map_err(|error| format!("cannot list the amplifier driver: {error}"))?;
        let mut found = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot list the amplifier driver: {error}"))?;
            if entry
                .file_name()
                .to_string_lossy()
                .ends_with(AMPLIFIER_SUFFIX)
            {
                found.push(entry.path());
            }
        }
        match found.as_slice() {
            [directory] => Ok(Self {
                directory: directory.clone(),
                property: root.join(PLAYBACK_PROPERTY),
            }),
            [] => Err("the amplifier is not bound to its driver".into()),
            _ => Err("more than one amplifier is bound to the driver".into()),
        }
    }

    pub fn playback_enabled(&self) -> bool {
        self.property.exists()
    }

    pub fn fault(&self) -> bool {
        fault_value(fs::read_to_string(self.directory.join(FAULT_FILE)))
    }

    pub fn off(&self) -> bool {
        amp_is_off(fs::read_to_string(self.directory.join(PVDD_FILE)))
    }

    pub fn silence(&self) -> io::Result<()> {
        fs::OpenOptions::new()
            .write(true)
            .open(self.directory.join(SILENCE_FILE))?
            .write_all(b"1")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Boolean,
    Integer,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlInfo {
    pub kind: Kind,
    pub count: u32,
    pub readable: bool,
    pub writable: bool,
    pub inactive: bool,
    pub min: i64,
    pub max: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expect {
    pub kind: Kind,
    pub writable: bool,
    pub range: Option<(i64, i64)>,
}

pub fn check_info(name: &str, info: &ControlInfo, expect: Expect) -> Result<(), String> {
    let bad = |what: &str| Err(format!("the control {name:?} {what}"));
    if info.kind != expect.kind {
        return bad("has the wrong type");
    }
    if info.count != 1 {
        return bad("does not have exactly one value");
    }
    if !info.readable || (expect.writable && !info.writable) || info.inactive {
        return bad("is not usable");
    }
    match expect.range {
        Some((min, max)) if (info.min, info.max) != (min, max) => bad("has the wrong range"),
        _ => Ok(()),
    }
}

pub trait Controls {
    fn info(&mut self, name: &str) -> Result<ControlInfo, String>;
    fn read(&mut self, name: &str) -> Result<i64, String>;
    fn write(&mut self, name: &str, value: i64) -> Result<(), String>;
}

pub const ROUTES: [&str; 2] = ["O04 I40 Switch", "O05 I41 Switch"];
pub const DIGITAL_VOLUME: &str = "Digital Volume";
pub const SPEAKER_VOLUME: &str = "Speaker Volume";
pub const LOCKED_SWITCHES: [&str; 3] = ["Safe Mode Switch", "Ramp Up Switch", "Ramp Down Switch"];

const SWITCH: Expect = Expect {
    kind: Kind::Boolean,
    writable: true,
    range: None,
};
const LOCKED: Expect = Expect {
    kind: Kind::Boolean,
    writable: false,
    range: None,
};
const DIGITAL: Expect = Expect {
    kind: Kind::Integer,
    writable: true,
    range: Some((0, DIGITAL_VOLUME_MAX)),
};

pub fn verify_controls(controls: &mut dyn Controls) -> Result<(), String> {
    for name in ROUTES {
        check_info(name, &controls.info(name)?, SWITCH)?;
    }
    check_info(DIGITAL_VOLUME, &controls.info(DIGITAL_VOLUME)?, DIGITAL)?;
    let info = controls.info(SPEAKER_VOLUME)?;
    check_info(
        SPEAKER_VOLUME,
        &info,
        Expect {
            kind: Kind::Integer,
            writable: false,
            range: None,
        },
    )?;
    if info.max != SPEAKER_VOLUME_MAX {
        return Err(format!(
            "the control {SPEAKER_VOLUME:?} has the wrong range"
        ));
    }
    if controls.read(SPEAKER_VOLUME)? != 0 {
        return Err(format!("the control {SPEAKER_VOLUME:?} is not 0"));
    }
    for name in LOCKED_SWITCHES {
        let info = controls.info(name)?;
        check_info(name, &info, LOCKED)?;
        if info.writable {
            return Err(format!(
                "the control {name:?} is writable but must be locked"
            ));
        }
        if controls.read(name)? != 1 {
            return Err(format!("the control {name:?} is not 1"));
        }
    }
    Ok(())
}

pub fn disarm_controls(controls: &mut dyn Controls) -> Result<(), String> {
    let mut result = Ok(());
    for name in ROUTES {
        let done = controls.write(name, 0);
        result = result.and(done);
    }
    let done = controls.write(DIGITAL_VOLUME, 0);
    result.and(done)
}

pub fn arm_controls(controls: &mut dyn Controls) -> Result<(), String> {
    verify_controls(controls)?;
    controls.write(DIGITAL_VOLUME, DIGITAL_VOLUME_MAX)?;
    for name in ROUTES {
        controls.write(name, 1)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub index: i32,
    pub id: &'static str,
    pub name: &'static str,
    pub driver: &'static str,
}

pub const CARD: Card = Card {
    index: 0,
    id: "mtsndcard",
    name: "mt-snd-card",
    driver: "mt-snd-card",
};

pub fn card_matches(expected: &Card, index: i32, id: &str, name: &str, driver: &str) -> bool {
    expected.index == index
        && expected.id == id
        && expected.name == name
        && expected.driver == driver
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        alsa::{EAGAIN, EPIPE, State},
        dl2::Dl2,
        output::Output,
        pcm::Attenuated,
    };
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex, MutexGuard, PoisonError},
    };

    const EIO: i32 = 5;
    const FRAME: usize = 4;

    #[derive(Default)]
    pub(crate) struct Shared {
        pub events: Vec<String>,
        pub played: Vec<u8>,
        pub writes: usize,
        pub opens: usize,
        pub closes: usize,
        pub write_error: Option<(usize, i32)>,
        pub drain_error: Option<i32>,
        pub halt_error: Option<i32>,
        pub xrun_at_drain: bool,
        pub close_error: bool,
        pub never_off: bool,
        pub disarm_error: bool,
        pub arm_error: Option<String>,
        pub verify_error: Option<String>,
        pub open_failures: Vec<Opening>,
        pub fault_always: bool,
        pub fault_when_written: bool,
        pub fault_when_closed: bool,
        pub silence_error: bool,
        pub slow_first_off: bool,
        pub off_calls: usize,
        pub xruns: usize,
        pub xrun_after: usize,
        pub cancel_on_xrun: Option<Arc<AtomicBool>>,
        pub open_calls: usize,
        pub open_at: Vec<(usize, Opening)>,
        pub fault_calls: usize,
        pub fault_from_call: Option<usize>,
    }

    pub(crate) type Handle = Arc<Mutex<Shared>>;

    pub(crate) fn lock(handle: &Handle) -> MutexGuard<'_, Shared> {
        handle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) struct FakePcm {
        shared: Handle,
        drained: bool,
        time: Duration,
    }

    impl Pcm for FakePcm {
        fn prepare(&mut self) -> Result<(), i32> {
            Ok(())
        }

        fn write(&mut self, pcm: &[u8]) -> Result<usize, i32> {
            let mut shared = lock(&self.shared);
            shared.writes += 1;
            if shared.xruns > 0 && shared.writes > shared.xrun_after {
                shared.xruns -= 1;
                if let Some(cancel) = &shared.cancel_on_xrun {
                    cancel.store(true, Ordering::SeqCst);
                }
                return Err(EPIPE);
            }
            if let Some((at, code)) = shared.write_error
                && shared.writes >= at
            {
                return Err(code);
            }
            shared.events.push("write".into());
            shared.played.extend_from_slice(pcm);
            Ok(pcm.len() / FRAME)
        }

        fn wait(&mut self, limit: Duration) -> Result<bool, i32> {
            self.time += limit;
            Ok(true)
        }

        fn queued(&mut self) -> Result<u64, i32> {
            Ok(0)
        }

        fn state(&mut self) -> State {
            if self.drained {
                State::Setup
            } else if lock(&self.shared).xrun_at_drain {
                State::Xrun
            } else {
                State::Running
            }
        }

        fn drain(&mut self) -> Result<(), i32> {
            let mut shared = lock(&self.shared);
            shared.events.push("drain".into());
            if let Some(code) = shared.drain_error {
                return Err(code);
            }
            self.drained = true;
            Ok(())
        }

        fn halt(&mut self) -> Result<(), i32> {
            let mut shared = lock(&self.shared);
            shared.events.push("halt".into());
            match shared.halt_error {
                Some(code) => Err(code),
                None => Ok(()),
            }
        }

        fn now(&mut self) -> Duration {
            self.time
        }

        fn sleep(&mut self, span: Duration) {
            self.time += span;
        }
    }

    pub(crate) struct FakeBoard(pub Handle);

    impl FakeBoard {
        fn log(&self, event: &str) {
            lock(&self.0).events.push(event.into());
        }
    }

    impl Board for FakeBoard {
        type Pcm = FakePcm;

        fn verify(&mut self) -> Result<(), String> {
            self.log("verify");
            match lock(&self.0).verify_error.clone() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }

        fn disarm(&mut self) -> Result<(), String> {
            self.log("disarm");
            if lock(&self.0).disarm_error {
                return Err("cannot disarm".into());
            }
            Ok(())
        }

        fn arm(&mut self) -> Result<(), String> {
            self.log("arm");
            match lock(&self.0).arm_error.clone() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }

        fn open(&mut self) -> Result<FakePcm, Opening> {
            self.log("open");
            let mut shared = lock(&self.0);
            shared.open_calls += 1;
            let call = shared.open_calls;
            if let Some(at) = shared.open_at.iter().position(|(n, _)| *n == call) {
                return Err(shared.open_at.remove(at).1);
            }
            if let Some(failure) = shared.open_failures.pop() {
                return Err(failure);
            }
            shared.opens += 1;
            Ok(FakePcm {
                shared: Arc::clone(&self.0),
                drained: false,
                time: Duration::ZERO,
            })
        }

        fn close(&mut self, _pcm: FakePcm) -> Result<(), String> {
            let mut shared = lock(&self.0);
            shared.events.push("close".into());
            shared.closes += 1;
            if shared.close_error {
                return Err("cannot close".into());
            }
            Ok(())
        }

        fn fault(&mut self) -> bool {
            let mut shared = lock(&self.0);
            shared.events.push("fault".into());
            shared.fault_calls += 1;
            shared.fault_always
                || shared
                    .fault_from_call
                    .is_some_and(|at| shared.fault_calls >= at)
                || (shared.fault_when_written && shared.writes > 0)
                || (shared.fault_when_closed && shared.closes > 0)
        }

        fn off(&mut self) -> bool {
            let mut shared = lock(&self.0);
            shared.events.push("off".into());
            shared.off_calls += 1;
            if shared.slow_first_off {
                let first = shared.off_calls == 1;
                drop(shared);
                if first {
                    thread::sleep(OFF_WAIT + OFF_STEP);
                }
                return !first;
            }
            !shared.never_off
        }

        fn silence(&mut self) -> Result<(), String> {
            self.log("silence");
            if lock(&self.0).silence_error {
                return Err("cannot silence".into());
            }
            Ok(())
        }
    }

    pub(crate) fn fixture(ceiling: i32) -> (Speaker<FakeBoard, Ceiling>, Handle) {
        let handle = Handle::default();
        let speaker = Speaker::new(
            FakeBoard(Arc::clone(&handle)),
            Ceiling::new(ceiling).unwrap(),
        )
        .unwrap();
        lock(&handle).events.clear();
        (speaker, handle)
    }

    fn data(frames: usize, value: i16) -> Vec<u8> {
        value
            .to_le_bytes()
            .iter()
            .copied()
            .cycle()
            .take(frames * FRAME)
            .collect()
    }

    fn samples(bytes: &[u8]) -> Vec<i16> {
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect()
    }

    #[test]
    fn single_samples_do_not_keep_the_amplifier_on_for_longer_than_a_minute() {
        let (mut speaker, handle) = fixture(-31);
        let cancel = AtomicBool::new(false);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(9_600, 10_000), &cancel));
        let mut pieces = 0;
        while speaker.keep(&cancel) {
            pieces += 1;
            assert!(pieces <= 3_010, "no end");
            if pieces % 10 == 0 {
                assert!(speaker.write(&data(1, 10_000), &cancel));
            }
        }
        assert!(
            (3_000..=3_002).contains(&pieces),
            "{pieces} pieces of 20 ms"
        );
        assert!(speaker.stream.is_none() && speaker.healthy());
        assert_eq!(count(&handle, "close"), 1);
        speaker.discard();
        let lines = speaker.filled.lock().unwrap().clone();
        assert_eq!(
            lines[0], "had 60 s more silence than sound, given up",
            "{lines:?}"
        );
    }

    #[test]
    fn a_source_that_plays_more_than_it_is_silent_goes_on_and_logs_eight_gaps() {
        let (mut speaker, handle) = fixture(-31);
        let cancel = AtomicBool::new(false);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(9_600, 10_000), &cancel));
        for _ in 0..1_500 {
            assert!(speaker.keep(&cancel));
            assert!(speaker.write(&data(1_921, 10_000), &cancel));
        }
        assert!(speaker.write(&data(480, 10_000), &cancel));
        speaker.discard();
        assert_eq!(lock(&handle).opens, 1);
        let lines = speaker.filled.lock().unwrap().clone();
        assert_eq!(lines.len(), 9, "{lines:?}");
        assert_eq!(lines[7], "gap 8 filled with 20 ms of silence, playing on");
        assert_eq!(lines[8], "filled 1500 gaps, 30000 ms in all");
    }

    fn count(handle: &Handle, name: &str) -> usize {
        lock(handle).events.iter().filter(|e| *e == name).count()
    }

    fn in_order(handle: &Handle, names: &[&str]) {
        let events = lock(handle).events.clone();
        let mut at = 0;
        for name in names {
            let Some(found) = events[at..].iter().position(|event| event == name) else {
                panic!("{name} missing after position {at} in {events:?}");
            };
            at += found + 1;
        }
    }

    fn stream(
        speaker: &mut Speaker<FakeBoard, Ceiling>,
        frames: usize,
        cancel: &AtomicBool,
    ) -> bool {
        speaker.begin(dl2::FORMAT);
        speaker.write(&data(frames, 1000), cancel) && speaker.drain(cancel)
    }

    #[test]
    fn a_normal_stream_runs_in_order_and_ends_with_a_silent_tail() {
        let (mut speaker, handle) = fixture(-12);
        let cancel = AtomicBool::new(false);
        assert!(stream(&mut speaker, 2_000, &cancel));
        in_order(
            &handle,
            &[
                "fault", "arm", "open", "write", "drain", "close", "off", "disarm", "fault",
            ],
        );
        assert_eq!(count(&handle, "silence"), 0);
        assert_eq!(count(&handle, "halt"), 0);
        assert!(speaker.healthy());
        let shared = lock(&handle);
        let tail = BUFFER_FRAMES as usize * FRAME;
        assert_eq!(shared.played.len(), 2_000 * FRAME + tail);
        let body = samples(&shared.played[..2_000 * FRAME]);
        let scaled = Ceiling::new(-12).unwrap().scale(1000);
        assert!(scaled != 1000 && body.iter().all(|&sample| sample == scaled));
        assert!(shared.played[2_000 * FRAME..].iter().all(|&byte| byte == 0));
        assert_eq!((shared.opens, shared.closes), (1, 1));
    }

    #[test]
    fn nothing_is_touched_before_the_first_sample() {
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&[], &AtomicBool::new(false)));
        speaker.discard();
        assert!(speaker.drain(&AtomicBool::new(false)));
        drop(speaker);
        assert!(lock(&handle).events.is_empty());
    }

    #[test]
    fn a_write_after_a_cancel_does_not_even_arm() {
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(100, 5), &AtomicBool::new(true)));
        assert!(lock(&handle).events.is_empty());
        assert!(speaker.healthy());
    }

    #[test]
    fn two_streams_open_the_device_twice() {
        let (mut speaker, handle) = fixture(-30);
        let cancel = AtomicBool::new(false);
        assert!(stream(&mut speaker, 500, &cancel));
        assert!(stream(&mut speaker, 500, &cancel));
        let shared = lock(&handle);
        assert_eq!((shared.opens, shared.closes), (2, 2));
        drop(shared);
        assert_eq!(count(&handle, "arm"), 2);
        assert_eq!(count(&handle, "silence"), 0);
        assert!(speaker.healthy());
    }

    #[cfg(feature = "announce")]
    #[test]
    fn the_speaker_has_started_only_while_its_stream_plays() {
        let (mut speaker, _) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.started());
        assert!(speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(speaker.started());
        speaker.discard();
        assert!(!speaker.started());
    }

    #[test]
    fn a_cancel_in_the_middle_stops_the_stream_and_closes_everything() {
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        let cancel = AtomicBool::new(false);
        assert!(speaker.write(&data(500, 7), &cancel));
        cancel.store(true, Ordering::SeqCst);
        assert!(!speaker.write(&data(500, 7), &cancel));
        in_order(
            &handle,
            &["arm", "open", "halt", "close", "off", "disarm", "fault"],
        );
        assert_eq!(count(&handle, "silence"), 0);
        assert!(speaker.healthy());
        let cancel = AtomicBool::new(false);
        assert!(stream(&mut speaker, 500, &cancel));
        assert_eq!(lock(&handle).opens, 2);
    }

    #[test]
    fn a_discard_in_the_middle_closes_the_stream() {
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &AtomicBool::new(false)));
        speaker.discard();
        in_order(&handle, &["open", "halt", "close", "off", "disarm"]);
        assert_eq!(lock(&handle).closes, 1);
        assert!(speaker.healthy());
    }

    #[test]
    fn dropping_the_speaker_in_the_middle_closes_and_disarms() {
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &AtomicBool::new(false)));
        drop(speaker);
        in_order(&handle, &["open", "halt", "close", "off", "disarm"]);
        assert_eq!(count(&handle, "silence"), 0);
    }

    #[test]
    fn a_format_change_stops_the_stream() {
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &AtomicBool::new(false)));
        speaker.begin(Format {
            rate: 48_000,
            channels: 2,
        });
        in_order(&handle, &["open", "halt", "close", "off", "disarm"]);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert_eq!(lock(&handle).opens, 1);
    }

    #[test]
    fn a_foreign_format_never_opens_the_device() {
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(Format {
            rate: 48_000,
            channels: 2,
        });
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(lock(&handle).events.is_empty());
    }

    #[test]
    fn a_write_error_ends_the_stream_without_latching() {
        for code in [EIO, EPIPE, EAGAIN] {
            let (mut speaker, handle) = fixture(-30);
            lock(&handle).write_error = Some((1, code));
            speaker.begin(dl2::FORMAT);
            assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
            in_order(&handle, &["open", "halt", "close", "off", "disarm"]);
            assert_eq!(count(&handle, "silence"), 0, "code {code}");
            assert!(speaker.healthy(), "code {code}");
            lock(&handle).write_error = None;
            assert!(stream(&mut speaker, 500, &AtomicBool::new(false)));
        }
    }

    #[test]
    fn an_xrun_while_draining_ends_the_stream_without_latching() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).xrun_at_drain = true;
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(!speaker.drain(&AtomicBool::new(false)));
        in_order(&handle, &["halt", "close", "off", "disarm"]);
        assert_eq!(count(&handle, "silence"), 0);
        assert!(speaker.healthy());
    }

    #[test]
    fn a_drain_error_ends_the_stream_without_latching() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).drain_error = Some(EIO);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(!speaker.drain(&AtomicBool::new(false)));
        in_order(&handle, &["drain", "halt", "close", "off", "disarm"]);
        assert_eq!(count(&handle, "silence"), 0);
        assert!(speaker.healthy());
    }

    #[test]
    fn a_stalled_pcm_ends_the_stream() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).write_error = Some((2, EAGAIN));
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(1, 7), &AtomicBool::new(false)));
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        in_order(&handle, &["halt", "close", "off", "disarm"]);
        assert!(speaker.healthy());
    }

    fn latched(speaker: &mut Speaker<FakeBoard, Ceiling>, handle: &Handle, reason: &str) {
        assert_eq!(count(handle, "silence"), 1, "{reason}");
        assert!(!speaker.healthy(), "{reason}");
        let opens = lock(handle).opens;
        speaker.begin(dl2::FORMAT);
        assert!(
            !speaker.write(&data(100, 7), &AtomicBool::new(false)),
            "{reason}"
        );
        assert!(!speaker.drain(&AtomicBool::new(false)), "{reason}");
        assert_eq!(lock(handle).opens, opens, "{reason}");
    }

    #[test]
    fn a_failed_halt_silences_the_amplifier_and_latches() {
        let (mut speaker, handle) = fixture(-30);
        {
            let mut shared = lock(&handle);
            shared.halt_error = Some(EIO);
            shared.write_error = Some((1, EIO));
        }
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        in_order(&handle, &["halt", "close", "off", "disarm", "silence"]);
        latched(&mut speaker, &handle, "halt");
    }

    #[test]
    fn a_failed_close_silences_the_amplifier_and_latches() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).close_error = true;
        assert!(!stream(&mut speaker, 500, &AtomicBool::new(false)));
        in_order(&handle, &["close", "off", "disarm", "silence"]);
        latched(&mut speaker, &handle, "close");
    }

    #[test]
    fn an_amplifier_that_stays_on_is_silenced_and_latches() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).never_off = true;
        let started = Instant::now();
        assert!(!stream(&mut speaker, 500, &AtomicBool::new(false)));
        assert!(started.elapsed() >= OFF_WAIT);
        assert!(count(&handle, "off") > 2);
        in_order(&handle, &["close", "off", "disarm", "silence"]);
        latched(&mut speaker, &handle, "off");
    }

    #[test]
    fn a_failed_disarm_silences_the_amplifier_and_latches() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).disarm_error = true;
        assert!(!stream(&mut speaker, 500, &AtomicBool::new(false)));
        in_order(&handle, &["close", "off", "disarm", "silence"]);
        latched(&mut speaker, &handle, "disarm");
    }

    fn has(speaker: &Speaker<FakeBoard, Ceiling>, reason: &str) -> bool {
        speaker.reasons().iter().any(|known| known.contains(reason))
    }

    #[test]
    fn a_failed_silence_is_logged_with_its_error() {
        let (mut speaker, handle) = fixture(-30);
        {
            let mut shared = lock(&handle);
            shared.close_error = true;
            shared.silence_error = true;
        }
        assert!(!stream(&mut speaker, 500, &AtomicBool::new(false)));
        assert!(has(
            &speaker,
            "the amplifier could not be silenced: cannot silence"
        ));
        assert!(has(&speaker, "the PCM could not be closed"));
        assert!(!speaker.healthy());
    }

    #[test]
    fn a_silenced_amplifier_that_stays_on_is_logged() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).never_off = true;
        assert!(!stream(&mut speaker, 500, &AtomicBool::new(false)));
        assert!(has(&speaker, "the amplifier did not switch off"));
        assert!(has(&speaker, "the amplifier may still be on"));
        assert!(!has(&speaker, "could not be silenced"));
        in_order(&handle, &["silence", "off"]);
    }

    #[test]
    fn a_fault_and_a_failed_close_are_both_reported_once() {
        let (mut speaker, handle) = fixture(-30);
        {
            let mut shared = lock(&handle);
            shared.fault_when_written = true;
            shared.close_error = true;
            shared.disarm_error = true;
            shared.silence_error = true;
        }
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(!speaker.drain(&AtomicBool::new(false)));
        let mut seen = speaker.reasons().to_vec();
        for wanted in [
            "the amplifier reports a fault",
            "the PCM could not be closed",
            "the amplifier could not be disarmed",
            "the amplifier could not be silenced: cannot silence",
        ] {
            assert_eq!(
                seen.iter().filter(|known| known.as_str() == wanted).count(),
                1,
                "{wanted}: {seen:?}"
            );
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), speaker.reasons().len());
    }

    #[test]
    fn a_slow_off_that_is_true_at_the_last_read_does_not_latch() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).slow_first_off = true;
        assert!(stream(&mut speaker, 500, &AtomicBool::new(false)));
        assert!(speaker.healthy());
        assert_eq!(count(&handle, "silence"), 0);
        assert_eq!(lock(&handle).off_calls, 2);
    }

    fn mid_answer(speaker: &mut Speaker<FakeBoard, Ceiling>, cancel: &AtomicBool) -> (bool, bool) {
        speaker.begin(dl2::FORMAT);
        let first = speaker.write(&data(500, 1000), cancel);
        (first, speaker.write(&data(500, 2000), cancel))
    }

    #[test]
    fn an_underrun_in_the_middle_restarts_and_the_whole_answer_arrives() {
        let (mut speaker, handle) = fixture(-12);
        {
            let mut shared = lock(&handle);
            shared.xruns = 1;
            shared.xrun_after = 1;
        }
        let cancel = AtomicBool::new(false);
        assert_eq!(mid_answer(&mut speaker, &cancel), (true, true));
        assert!(speaker.drain(&cancel));
        assert!(speaker.healthy());
        let ceiling = Ceiling::new(-12).unwrap();
        let shared = lock(&handle);
        assert_eq!((shared.opens, shared.closes), (2, 2));
        let tail = BUFFER_FRAMES as usize * FRAME;
        assert_eq!(shared.played.len(), 1_000 * FRAME + tail);
        let body = samples(&shared.played[..1_000 * FRAME]);
        assert!(body[..1_000].iter().all(|&s| s == ceiling.scale(1000)));
        assert!(body[1_000..].iter().all(|&s| s == ceiling.scale(2000)));
        drop(shared);
        assert_eq!(count(&handle, "arm"), 2);
        assert_eq!(count(&handle, "silence"), 0);
    }

    #[test]
    fn an_underrun_after_the_last_sample_ends_the_answer_as_played() {
        let cancel = AtomicBool::new(false);
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &cancel));
        lock(&handle).xruns = 1;
        assert!(speaker.drain(&cancel));
        assert!(speaker.healthy());
        assert_eq!(lock(&handle).opens, 1);
        assert_eq!(lock(&handle).closes, 1);
        assert_eq!(lock(&handle).played.len(), 500 * FRAME);
        assert_eq!(count(&handle, "arm"), 1);
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &cancel));
        lock(&handle).xruns = 1;
        lock(&handle).never_off = true;
        assert!(!speaker.drain(&cancel));
        assert!(!speaker.healthy());
    }

    #[test]
    fn eight_underruns_in_one_block_are_survived_and_the_ninth_fails_without_a_latch() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).xruns = 8;
        let cancel = AtomicBool::new(false);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &cancel));
        assert_eq!(lock(&handle).opens, 9);
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).xruns = 9;
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &cancel));
        assert_eq!(lock(&handle).opens, 9);
        assert!(speaker.healthy());
        assert_eq!(count(&handle, "silence"), 0);
        lock(&handle).xruns = 0;
        assert!(stream(&mut speaker, 500, &cancel));
    }

    fn after_the_last_block(details: &str, before: &str, after: &str) -> u64 {
        details
            .strip_prefix(before)
            .and_then(|rest| rest.strip_suffix(after))
            .and_then(|time| time.strip_suffix(" ms after the last block"))
            .unwrap_or_else(|| panic!("{details}"))
            .parse()
            .unwrap()
    }

    #[test]
    fn the_log_counts_the_underruns_and_says_how_long_nothing_came() {
        const PAUSE: u64 = 120;
        let cancel = AtomicBool::new(false);
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        for number in 1..=MAX_RESTARTS {
            assert!(speaker.write(&data(500, 7), &cancel));
            thread::sleep(Duration::from_millis(PAUSE));
            lock(&handle).xruns = 1;
            assert!(speaker.write(&data(500, 7), &cancel));
            let silent = after_the_last_block(
                speaker.underruns.last().unwrap(),
                &format!("{number} of 8, "),
                ", playing on",
            );
            assert!((PAUSE..PAUSE * 8).contains(&silent), "{silent}");
        }
        assert_eq!(speaker.underruns.len(), 8);
        thread::sleep(Duration::from_millis(PAUSE));
        lock(&handle).xruns = 1;
        assert!(!speaker.write(&data(500, 7), &cancel));
        assert_eq!(speaker.underruns.len(), 9);
        let silent = after_the_last_block(&speaker.underruns[8], "9, ", ", given up");
        assert!((PAUSE..PAUSE * 8).contains(&silent), "{silent}");
        lock(&handle).xruns = 0;
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &cancel));
        thread::sleep(Duration::from_millis(PAUSE));
        lock(&handle).xruns = 1;
        assert!(speaker.drain(&cancel));
        let silent = after_the_last_block(&speaker.underruns[9], "after the last sample, ", "");
        assert!((PAUSE..PAUSE * 8).contains(&silent), "{silent}");
        assert_eq!(speaker.underruns.len(), 10);
    }

    #[test]
    fn a_second_underrun_in_one_block_does_not_count_the_same_silence_again() {
        const PAUSE: u64 = 400;
        let cancel = AtomicBool::new(false);
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &cancel));
        thread::sleep(Duration::from_millis(PAUSE));
        lock(&handle).xruns = 2;
        assert!(speaker.write(&data(500, 7), &cancel));
        let silent = |at: usize| {
            after_the_last_block(
                &speaker.underruns[at],
                &format!("{} of 8, ", at + 1),
                ", playing on",
            )
        };
        assert!(silent(0) >= PAUSE);
        assert!(silent(1) < PAUSE);
    }

    #[test]
    fn the_time_counts_from_the_last_block_and_not_from_the_start() {
        const PLAYED: u64 = 600;
        let cancel = AtomicBool::new(false);
        let (mut speaker, handle) = fixture(-30);
        speaker.begin(dl2::FORMAT);
        assert!(speaker.write(&data(500, 7), &cancel));
        thread::sleep(Duration::from_millis(PLAYED));
        assert!(speaker.write(&data(500, 7), &cancel));
        lock(&handle).xruns = 1;
        assert!(speaker.write(&data(500, 7), &cancel));
        let silent = after_the_last_block(&speaker.underruns[0], "1 of 8, ", ", playing on");
        assert!(silent < PLAYED, "{silent}");
    }

    #[test]
    fn a_stop_or_another_error_is_not_reported_as_an_underrun() {
        let (mut speaker, handle) = fixture(-30);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut shared = lock(&handle);
            shared.xruns = 1;
            shared.cancel_on_xrun = Some(Arc::clone(&cancel));
        }
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &cancel));
        assert!(speaker.underruns.is_empty());
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).write_error = Some((1, EIO));
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(speaker.underruns.is_empty());
    }

    #[test]
    fn the_restarts_are_counted_again_after_each_begin() {
        let (mut speaker, handle) = fixture(-30);
        let cancel = AtomicBool::new(false);
        for _ in 0..3 {
            lock(&handle).xruns = 8;
            assert!(stream(&mut speaker, 500, &cancel));
        }
        assert!(speaker.healthy());
    }

    #[test]
    fn a_cancel_during_the_restart_stops_without_opening_again() {
        let (mut speaker, handle) = fixture(-30);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut shared = lock(&handle);
            shared.xruns = 1;
            shared.cancel_on_xrun = Some(Arc::clone(&cancel));
        }
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &cancel));
        assert_eq!(lock(&handle).opens, 1);
        assert_eq!(count(&handle, "arm"), 1);
        assert!(speaker.healthy());
    }

    #[test]
    fn a_fault_at_the_restart_latches_without_arming_again() {
        let (mut speaker, handle) = fixture(-30);
        {
            let mut shared = lock(&handle);
            shared.xruns = 1;
            shared.fault_from_call = Some(4);
        }
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(!speaker.healthy());
        assert_eq!(count(&handle, "arm"), 1);
        assert_eq!(lock(&handle).opens, 1);
        assert!(has(&speaker, "the amplifier reports a fault"));
    }

    #[test]
    fn a_busy_device_at_the_restart_fails_the_write_without_a_latch() {
        let (mut speaker, handle) = fixture(-30);
        {
            let mut shared = lock(&handle);
            shared.xruns = 1;
            shared.open_at.push((2, Opening::Busy));
        }
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(speaker.healthy());
        assert_eq!(count(&handle, "silence"), 0);
        assert!(stream(&mut speaker, 500, &AtomicBool::new(false)));
    }

    #[test]
    fn any_other_write_failure_is_not_restarted() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).write_error = Some((1, EIO));
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert_eq!(lock(&handle).opens, 1);
    }

    #[test]
    fn a_locked_switch_that_is_writable_is_refused() {
        for name in LOCKED_SWITCHES {
            let mut controls = FakeControls::good();
            controls
                .infos
                .insert(name.into(), info(Kind::Boolean, true, 0, 1));
            let error = verify_controls(&mut controls).unwrap_err();
            assert!(
                error.contains("writable") && error.contains(name),
                "{error}"
            );
        }
    }

    #[test]
    fn a_fault_before_the_stream_latches_without_arming() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).fault_always = true;
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert!(!speaker.healthy());
        assert_eq!(count(&handle, "arm"), 0);
        assert_eq!(count(&handle, "open"), 0);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert_eq!(count(&handle, "arm"), 0);
    }

    #[test]
    fn a_fault_during_the_stream_stops_it_and_latches() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).fault_when_written = true;
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        in_order(
            &handle,
            &["arm", "open", "write", "halt", "close", "off", "disarm"],
        );
        assert!(!speaker.healthy());
        let opens = lock(&handle).opens;
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert_eq!(lock(&handle).opens, opens);
    }

    #[test]
    fn a_fault_after_the_stream_latches() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).fault_when_closed = true;
        assert!(!stream(&mut speaker, 500, &AtomicBool::new(false)));
        in_order(&handle, &["close", "off", "disarm", "fault"]);
        assert!(!speaker.healthy());
        let opens = lock(&handle).opens;
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        assert_eq!(lock(&handle).opens, opens);
    }

    #[test]
    fn a_busy_device_fails_one_stream_and_the_next_plays() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle).open_failures.push(Opening::Busy);
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        in_order(&handle, &["arm", "open", "disarm"]);
        assert_eq!(count(&handle, "silence"), 0);
        assert!(speaker.healthy());
        assert!(stream(&mut speaker, 500, &AtomicBool::new(false)));
        assert_eq!(lock(&handle).opens, 1);
    }

    #[test]
    fn a_refused_device_or_arming_latches_and_disarms() {
        let (mut speaker, handle) = fixture(-30);
        lock(&handle)
            .open_failures
            .push(Opening::Refused("wrong".into()));
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        in_order(&handle, &["arm", "open", "disarm"]);
        assert!(!speaker.healthy());

        let (mut speaker, handle) = fixture(-30);
        lock(&handle).arm_error = Some("wrong".into());
        speaker.begin(dl2::FORMAT);
        assert!(!speaker.write(&data(500, 7), &AtomicBool::new(false)));
        in_order(&handle, &["arm", "disarm"]);
        assert_eq!(count(&handle, "open"), 0);
        assert!(!speaker.healthy());
    }

    #[test]
    fn the_constructor_disarms_first_and_refuses_a_bad_board() {
        let handle = Handle::default();
        lock(&handle).verify_error = Some("wrong".into());
        let result = Speaker::new(FakeBoard(Arc::clone(&handle)), Ceiling::new(-30).unwrap());
        assert_eq!(result.err(), Some("wrong".to_string()));
        assert_eq!(lock(&handle).events, ["disarm", "verify"]);
        let handle = Handle::default();
        lock(&handle).disarm_error = true;
        assert!(Speaker::new(FakeBoard(Arc::clone(&handle)), Ceiling::new(-30).unwrap()).is_err());
    }

    #[test]
    fn the_ceiling_is_exact_over_every_sample() {
        for dbfs in [-12, -30, -60] {
            let ceiling = Ceiling::new(dbfs).unwrap();
            let limit = 32768.0 * 10f64.powf(f64::from(dbfs) / 20.0);
            let mut last = i32::from(ceiling.scale(i16::MIN));
            for sample in i16::MIN..=i16::MAX {
                let scaled = i32::from(ceiling.scale(sample));
                assert!(f64::from(scaled.abs()) <= limit, "{dbfs} {sample}");
                assert!(scaled.abs() <= i32::from(sample).abs(), "{dbfs} {sample}");
                assert!(scaled * i32::from(sample) >= 0, "{dbfs} {sample}");
                assert!(scaled >= last, "{dbfs} {sample}");
                last = scaled;
                if sample != i16::MIN {
                    assert_eq!(scaled, -i32::from(ceiling.scale(-sample)));
                }
            }
            let top = f64::from(ceiling.scale(i16::MAX));
            assert!(top <= limit && top >= limit - 2.0, "{dbfs} {top} {limit}");
        }
    }

    #[test]
    fn the_ceiling_parses_only_whole_negative_numbers_in_range() {
        for good in ["-12", "-30", "-60", "-029"] {
            assert!(Ceiling::parse(good).is_ok(), "{good}");
        }
        assert_eq!(Ceiling::parse("-30").unwrap().dbfs(), -30);
        for bad in [
            "",
            "-",
            "0",
            "30",
            "+30",
            "-11",
            "-61",
            "-30.5",
            " -30",
            "-30 ",
            "-3e1",
            "--30",
            "-99999999999999",
        ] {
            assert!(Ceiling::parse(bad).is_err(), "{bad}");
        }
        assert!(Ceiling::new(DEFAULT_CEILING).is_ok());
    }

    #[test]
    fn a_full_scale_square_wave_at_full_volume_never_passes_the_ceiling() {
        for dbfs in [-12, -30, -60] {
            let (speaker, handle) = fixture(dbfs);
            let output = Arc::new(Output::default());
            output.set_percent(100, "test");
            let format = Format {
                rate: 48_000,
                channels: 2,
            };
            let mut chain = Attenuated::new(Dl2::new(speaker, Arc::clone(&output)), output);
            let wave: Vec<u8> = (0..48_000usize)
                .flat_map(|frame| {
                    let sample: i16 = if (frame / 24) % 2 == 0 {
                        i16::MAX
                    } else {
                        i16::MIN
                    };
                    let bytes = sample.to_le_bytes();
                    [bytes[0], bytes[1], bytes[0], bytes[1]]
                })
                .collect();
            let cancel = AtomicBool::new(false);
            chain.begin(format);
            assert!(chain.write(&wave, &cancel));
            assert!(chain.drain(&cancel));
            let limit = 32768.0 * 10f64.powf(f64::from(dbfs) / 20.0);
            let played = samples(&lock(&handle).played);
            let peak = played.iter().map(|s| i32::from(*s).abs()).max().unwrap();
            assert!(f64::from(peak) <= limit, "{dbfs}: {peak} > {limit}");
            assert!(f64::from(peak) >= limit * 0.5, "{dbfs}: {peak} too low");
            assert_eq!(count(&handle, "silence"), 0);
        }
    }

    #[test]
    fn only_the_missing_data_error_means_the_amplifier_is_off() {
        assert!(amp_is_off(Err(io::Error::from_raw_os_error(ENODATA))));
        assert!(!amp_is_off(Ok("3300\n".into())));
        assert!(!amp_is_off(Err(io::Error::from_raw_os_error(5))));
        assert!(!amp_is_off(Err(io::Error::from(io::ErrorKind::NotFound))));
    }

    #[test]
    fn only_a_zero_means_there_is_no_fault() {
        assert!(!fault_value(Ok("0\n".into())));
        assert!(!fault_value(Ok("0".into())));
        for bad in ["1\n", "", "\n", "00\n", "x", "0 \n", "01\n"] {
            assert!(fault_value(Ok(bad.into())), "{bad:?}");
        }
        assert!(fault_value(Err(io::Error::from_raw_os_error(5))));
    }

    #[test]
    fn the_card_must_match_in_every_field() {
        let card = CARD;
        assert!(card_matches(
            &card,
            0,
            "mtsndcard",
            "mt-snd-card",
            "mt-snd-card"
        ));
        assert!(!card_matches(
            &card,
            1,
            "mtsndcard",
            "mt-snd-card",
            "mt-snd-card"
        ));
        assert!(!card_matches(
            &card,
            0,
            "Loopback",
            "mt-snd-card",
            "mt-snd-card"
        ));
        assert!(!card_matches(
            &card,
            0,
            "mtsndcard",
            "Loopback",
            "mt-snd-card"
        ));
        assert!(!card_matches(
            &card,
            0,
            "mtsndcard",
            "mt-snd-card",
            "snd_aloop"
        ));
    }

    #[derive(Default)]
    struct FakeControls {
        infos: HashMap<String, ControlInfo>,
        values: HashMap<String, i64>,
        writes: Vec<(String, i64)>,
        fail_write: Option<String>,
    }

    fn info(kind: Kind, writable: bool, min: i64, max: i64) -> ControlInfo {
        ControlInfo {
            kind,
            count: 1,
            readable: true,
            writable,
            inactive: false,
            min,
            max,
        }
    }

    impl FakeControls {
        fn good() -> Self {
            let mut controls = Self::default();
            for name in ROUTES {
                controls
                    .infos
                    .insert(name.into(), info(Kind::Boolean, true, 0, 1));
                controls.values.insert(name.into(), 0);
            }
            controls.infos.insert(
                DIGITAL_VOLUME.into(),
                info(Kind::Integer, true, 0, DIGITAL_VOLUME_MAX),
            );
            controls.values.insert(DIGITAL_VOLUME.into(), 0);
            controls.infos.insert(
                SPEAKER_VOLUME.into(),
                info(Kind::Integer, false, 0, SPEAKER_VOLUME_MAX),
            );
            controls.values.insert(SPEAKER_VOLUME.into(), 0);
            for name in LOCKED_SWITCHES {
                controls
                    .infos
                    .insert(name.into(), info(Kind::Boolean, false, 0, 1));
                controls.values.insert(name.into(), 1);
            }
            controls
        }
    }

    impl Controls for FakeControls {
        fn info(&mut self, name: &str) -> Result<ControlInfo, String> {
            self.infos
                .get(name)
                .copied()
                .ok_or_else(|| format!("no control {name}"))
        }

        fn read(&mut self, name: &str) -> Result<i64, String> {
            self.values
                .get(name)
                .copied()
                .ok_or_else(|| format!("no control {name}"))
        }

        fn write(&mut self, name: &str, value: i64) -> Result<(), String> {
            self.writes.push((name.into(), value));
            if self.fail_write.as_deref() == Some(name) {
                return Err("write failed".into());
            }
            self.values.insert(name.into(), value);
            Ok(())
        }
    }

    #[test]
    fn good_controls_pass_and_arming_sets_the_volume_before_the_routes() {
        let mut controls = FakeControls::good();
        verify_controls(&mut controls).unwrap();
        assert!(controls.writes.is_empty());
        arm_controls(&mut controls).unwrap();
        assert_eq!(
            controls.writes,
            [
                (DIGITAL_VOLUME.to_string(), 67),
                (ROUTES[0].to_string(), 1),
                (ROUTES[1].to_string(), 1)
            ]
        );
    }

    #[test]
    fn disarming_closes_the_routes_before_the_volume_and_goes_on_after_an_error() {
        let mut controls = FakeControls::good();
        disarm_controls(&mut controls).unwrap();
        assert_eq!(
            controls.writes,
            [
                (ROUTES[0].to_string(), 0),
                (ROUTES[1].to_string(), 0),
                (DIGITAL_VOLUME.to_string(), 0)
            ]
        );
        let mut controls = FakeControls::good();
        controls.fail_write = Some(ROUTES[0].into());
        assert!(disarm_controls(&mut controls).is_err());
        assert_eq!(controls.writes.len(), 3);
    }

    #[test]
    fn controls_that_are_not_exactly_as_expected_are_refused() {
        type Change = fn(&mut FakeControls);
        let changes: [(&str, Change); 12] = [
            ("digital max", |c| {
                c.infos
                    .insert(DIGITAL_VOLUME.into(), info(Kind::Integer, true, 0, 66));
            }),
            ("digital max high", |c| {
                c.infos
                    .insert(DIGITAL_VOLUME.into(), info(Kind::Integer, true, 0, 68));
            }),
            ("digital min", |c| {
                c.infos
                    .insert(DIGITAL_VOLUME.into(), info(Kind::Integer, true, 1, 67));
            }),
            ("speaker max", |c| {
                c.infos
                    .insert(SPEAKER_VOLUME.into(), info(Kind::Integer, false, 0, 2));
            }),
            ("speaker value", |c| {
                c.values.insert(SPEAKER_VOLUME.into(), 1);
            }),
            ("safe mode off", |c| {
                c.values.insert(LOCKED_SWITCHES[0].into(), 0);
            }),
            ("ramp up off", |c| {
                c.values.insert(LOCKED_SWITCHES[1].into(), 0);
            }),
            ("ramp down off", |c| {
                c.values.insert(LOCKED_SWITCHES[2].into(), 0);
            }),
            ("route type", |c| {
                c.infos
                    .insert(ROUTES[0].into(), info(Kind::Integer, true, 0, 1));
            }),
            ("route read only", |c| {
                c.infos
                    .insert(ROUTES[1].into(), info(Kind::Boolean, false, 0, 1));
            }),
            ("missing", |c| {
                c.infos.remove(LOCKED_SWITCHES[0]);
            }),
            ("inactive", |c| {
                c.infos.get_mut(DIGITAL_VOLUME).unwrap().inactive = true;
            }),
        ];
        for (name, change) in changes {
            let mut controls = FakeControls::good();
            change(&mut controls);
            assert!(verify_controls(&mut controls).is_err(), "{name}");
            assert!(arm_controls(&mut controls).is_err(), "{name}");
            assert!(controls.writes.is_empty(), "{name}");
        }
        let mut controls = FakeControls::good();
        controls.infos.get_mut(ROUTES[0]).unwrap().count = 2;
        assert!(verify_controls(&mut controls).is_err());
        let mut controls = FakeControls::good();
        controls.infos.get_mut(ROUTES[0]).unwrap().readable = false;
        assert!(verify_controls(&mut controls).is_err());
    }

    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("opendot-speaker-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn directory(&self, name: &str) -> PathBuf {
            let path = self.0.join(DRIVER_DIRECTORY).join(name);
            fs::create_dir_all(&path).unwrap();
            path
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_amplifier_directory_must_be_the_only_match() {
        let tree = Tree::new("find");
        assert!(Files::find(&tree.0).is_err());
        fs::create_dir_all(tree.0.join(DRIVER_DIRECTORY)).unwrap();
        tree.directory("bind");
        tree.directory("1-0039");
        assert!(Files::find(&tree.0).is_err());
        tree.directory("1-0038");
        assert!(Files::find(&tree.0).is_ok());
        tree.directory("2-0038");
        assert!(Files::find(&tree.0).unwrap_err().contains("more than one"));
    }

    #[test]
    fn the_files_read_and_write_what_the_driver_exposes() {
        let tree = Tree::new("files");
        let directory = tree.directory("1-0038");
        let files = Files::find(&tree.0).unwrap();
        assert!(files.fault());
        fs::write(directory.join(FAULT_FILE), "0\n").unwrap();
        assert!(!files.fault());
        fs::write(directory.join(FAULT_FILE), "1\n").unwrap();
        assert!(files.fault());
        fs::write(directory.join(FAULT_FILE), "").unwrap();
        assert!(files.fault());
        fs::remove_file(directory.join(FAULT_FILE)).unwrap();
        assert!(files.fault());
        fs::write(directory.join(PVDD_FILE), "3300\n").unwrap();
        assert!(!files.off());
        fs::remove_file(directory.join(PVDD_FILE)).unwrap();
        assert!(!files.off());
        assert!(files.silence().is_err());
        assert!(!directory.join(SILENCE_FILE).exists());
        fs::write(directory.join(SILENCE_FILE), "").unwrap();
        files.silence().unwrap();
        assert_eq!(
            fs::read_to_string(directory.join(SILENCE_FILE)).unwrap(),
            "1"
        );
    }

    #[test]
    fn the_device_tree_property_must_exist() {
        let tree = Tree::new("property");
        tree.directory("1-0038");
        let files = Files::find(&tree.0).unwrap();
        assert!(!files.playback_enabled());
        let path = tree.0.join(PLAYBACK_PROPERTY);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, [0u8; 0]).unwrap();
        assert!(files.playback_enabled());
    }
}
