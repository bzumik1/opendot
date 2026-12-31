mod owner;
use crate::{
    Console,
    console::Split,
    diagnostics::{Control, Diagnostics, Report},
    history::Store,
    output::{self, Level, Output},
    timers,
    voice::{self, MAX_FRAMES, Voice},
};
use opendot_peripherals::{
    health::Health,
    improv::Session,
    indicator::Outcome,
    input::{Action, Button, Event, Inputs, Polarity},
    ring::Chip,
    scene::{self, Mute, State, Volume},
    simulate::{self, SimulatedInput},
};
pub(crate) use owner::worker;
use std::{
    io::BufReader,
    mem,
    num::NonZeroU8,
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

pub const PROFILES: &str = "simulated-lp5036:CEILING or simulated-is31fl3246:CEILING, then :set-is-muted or :set-is-unmuted";
const COMMANDS: &str = "panel press|repeat|release|tap volume-up|volume-down|action|mute, panel switch 0|1, panel drop, panel report, panel unplug, panel plug, panel fail MODULE TIMES, panel take MODULE, panel give MODULE, panel slow MS, panel wake, panel output-mute on|off|toggle, panel status";
const PREFIX: &str = "panel";
const VOLUME_SHOWN: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_millis(100);
const CHECK: Duration = Duration::from_millis(200);
const PULSE: Duration = Duration::from_secs(1);
const TIMER_CHECK: Duration = Duration::from_secs(1);
const SLOWEST: Duration = Duration::from_millis(500);
const MAX_SLOW_MS: u64 = 1000;
const _: () = assert!(Volume::STEP == output::STEP);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    chip: Chip,
    ceiling: NonZeroU8,
    polarity: Polarity,
}

pub fn profile(name: &str) -> Option<Profile> {
    let mut options = name.strip_prefix("simulated-")?.split(':');
    let chip = options.next()?;
    let profile = Profile {
        chip: Chip::ALL.into_iter().find(|c| c.name() == chip)?,
        ceiling: options.next()?.parse().ok()?,
        polarity: match options.next() {
            None => Polarity::Unverified,
            Some("set-is-muted") => Polarity::SetIsMuted,
            Some("set-is-unmuted") => Polarity::SetIsUnmuted,
            Some(_) => return None,
        },
    };
    options.next().is_none().then_some(profile)
}

pub fn allows(source: &str) -> bool {
    source == "synthetic" || source.starts_with("simulated-")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Button(Button, Action),
    Tap(Button),
    Switch(bool),
    Drop,
    Report,
    Unplug,
    Plug,
    Fail(usize, u32),
    Take(usize),
    Give(usize),
    Slow(Duration),
    Wake,
    OutputMute(Option<bool>),
    Status,
}

enum Message {
    RingLost,
    Changed,
    Command(Command),
}

fn parse(words: &[&str]) -> Option<Command> {
    let button = |name: &str| Button::ALL.into_iter().find(|b| b.name() == name);
    let module = |text: &str| {
        text.parse()
            .ok()
            .filter(|i| *i < opendot_peripherals::ring::MODULES)
    };
    Some(match *words {
        ["press", name] => Command::Button(button(name)?, Action::Press),
        ["repeat", name] => Command::Button(button(name)?, Action::Repeat),
        ["release", name] => Command::Button(button(name)?, Action::Release),
        ["tap", name] => Command::Tap(button(name)?),
        ["switch", "0"] => Command::Switch(false),
        ["switch", "1"] => Command::Switch(true),
        ["drop"] => Command::Drop,
        ["report"] => Command::Report,
        ["unplug"] => Command::Unplug,
        ["plug"] => Command::Plug,
        ["fail", name, times] => Command::Fail(module(name)?, times.parse().ok()?),
        ["take", name] => Command::Take(module(name)?),
        ["give", name] => Command::Give(module(name)?),
        ["slow", ms] => Command::Slow(Duration::from_millis(
            ms.parse().ok().filter(|ms| *ms <= MAX_SLOW_MS)?,
        )),
        ["wake"] => Command::Wake,
        ["output-mute", "on"] => Command::OutputMute(Some(true)),
        ["output-mute", "off"] => Command::OutputMute(Some(false)),
        ["output-mute", "toggle"] => Command::OutputMute(None),
        ["status"] => Command::Status,
        _ => return None,
    })
}

fn state(status: &voice::Status, volume: Option<Volume>) -> State {
    let capture = match status.capture {
        voice::Capture::Waiting => scene::Capture::NotYet,
        voice::Capture::Running => scene::Capture::Running,
        voice::Capture::Over | voice::Capture::Lost => scene::Capture::Over,
    };
    let voice = match status.answering {
        true => Some(scene::Voice::Idle),
        false => scene::Voice::from_phase(status.phase, capture),
    };
    let mute = match status.mute {
        _ if voice.is_none() => Mute::Unknown,
        voice::Mute::Unknown => Mute::Unknown,
        voice::Mute::On => Mute::On,
        voice::Mute::Off => Mute::Off,
    };
    let timer = match status.phase {
        "idle" => status.timer.unwrap_or_default().scene(),
        _ => scene::Voice::Idle,
    };
    State {
        mute,
        voice: voice
            .filter(|voice| *voice != scene::Voice::Idle)
            .unwrap_or(timer),
        volume,
        dim: false,
    }
}

fn shown_volume(level: Level) -> Option<Volume> {
    Volume::new(if level.muted { 0 } else { level.percent })
}

fn forward(commands: &Sender<Message>, words: &[&str]) -> bool {
    let Some(command) = parse(words) else {
        eprintln!("panel: refused, use {COMMANDS}");
        return true;
    };
    commands.send(Message::Command(command)).is_ok()
}

fn voice_mute(mute: Mute) -> voice::Mute {
    match mute {
        Mute::Unknown => voice::Mute::Unknown,
        Mute::On => voice::Mute::On,
        Mute::Off => voice::Mute::Off,
    }
}

fn mute_name(mute: Mute) -> &'static str {
    match mute {
        Mute::Unknown => "unknown",
        Mute::On => "on",
        Mute::Off => "off",
    }
}

fn scene_name(state: &State) -> &'static str {
    match (state.voice, state.volume) {
        (scene::Voice::Ready, _) => "ready",
        (scene::Voice::Error, _) => "error",
        (_, Some(_)) => "volume",
        (scene::Voice::Waiting, None) => "waiting",
        (scene::Voice::Speaking, None) => "speaking",
        (scene::Voice::Countdown(_), None) => "countdown",
        (scene::Voice::Ringing(_), None) => "ringing",
        (scene::Voice::Idle, None) => "idle",
    }
}

pub struct Panel {
    voice: Arc<Voice>,
    output: Arc<Output>,
    profile: Profile,
    input: SimulatedInput,
    inputs: Option<Inputs<SimulatedInput>>,
    awaiting_switch: bool,
    improv: Session,
    epoch: Instant,
    action_run: Option<voice::ActionPress>,
    indicator: owner::Owner,
    revision: u64,
    volume_until: Option<Instant>,
    closings: u64,
    shown: Option<State>,
    lit: bool,
    health: Health,
    store: Store,
    saved: bool,
    failure: String,
    check: Option<Instant>,
    confirmed: u32,
    pulse: Option<(Instant, bool)>,
    diagnostics: Arc<Diagnostics>,
    messages: Receiver<Message>,
    sender: Sender<Message>,
}

impl Panel {
    pub fn new(
        profile: Profile,
        voice: Arc<Voice>,
        output: Arc<Output>,
        diagnostics: Arc<Diagnostics>,
        health: Health,
        store: Store,
    ) -> Result<Panel, String> {
        voice.set_ring(false);
        voice.set_switch(voice::Mute::Unknown);
        let (sender, messages) = channel();
        let changed = sender.clone();
        if !voice.observe(move |_| {
            let _ = changed.send(Message::Changed);
        }) {
            return Err("the voice satellite already has an observer".into());
        }
        let changed = sender.clone();
        if !output.observe(move || {
            let _ = changed.send(Message::Changed);
        }) {
            return Err("the output already has an observer".into());
        }
        if health.held() {
            eprintln!(
                "panel: too many faults before the start, no run until ten quiet minutes have passed"
            );
        }
        Ok(Panel {
            closings: voice.status().closings,
            voice,
            revision: output.snapshot().0,
            output,
            profile,
            input: SimulatedInput::default(),
            inputs: None,
            awaiting_switch: false,
            improv: Session::default(),
            epoch: Instant::now(),
            action_run: None,
            indicator: owner::Owner::new(profile),
            volume_until: None,
            shown: None,
            lit: false,
            health,
            store,
            saved: true,
            failure: String::new(),
            check: None,
            confirmed: 0,
            pulse: None,
            diagnostics,
            messages,
            sender,
        })
    }

    pub fn run(mut self, console: Console) -> Result<Console, String> {
        self.store
            .share_lock()
            .and_then(|lock| self.indicator.start(lock, self.sender.clone()))
            .map_err(|e| format!("cannot start ring owner: {e}"))?;
        let commands = self.sender.clone();
        let profile = self.profile;
        thread::Builder::new()
            .name("panel".into())
            .spawn(move || {
                let mut wait = self.step(Instant::now());
                while let Some(message) = self.next(wait) {
                    match message {
                        Some(Message::Command(command)) => self.act(command),
                        Some(Message::RingLost) => self.failed("ring owner exited", Instant::now()),
                        _ => {}
                    }
                    wait = self.step(Instant::now());
                }
            })
            .map_err(|e| format!("cannot start the panel: {e}"))?;
        Ok(Box::new(move |input| {
            eprintln!(
                "panel: simulated {} ring, buttons and switch, no hardware; ceiling={} polarity={}; commands on stdin: {COMMANDS}",
                profile.chip.name(),
                profile.ceiling,
                match profile.polarity {
                    Polarity::Unverified => "unverified",
                    Polarity::SetIsMuted => "set-is-muted",
                    Polarity::SetIsUnmuted => "set-is-unmuted",
                }
            );
            console(&mut BufReader::new(Split::new(input, PREFIX, |words| {
                forward(&commands, words)
            })));
        }))
    }

    fn next(&self, wait: Option<Instant>) -> Option<Option<Message>> {
        let Some(until) = wait else {
            return self.messages.recv().ok().map(Some);
        };
        match self
            .messages
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            Ok(message) => Some(Some(message)),
            Err(RecvTimeoutError::Timeout) => Some(None),
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    #[cfg(test)]
    fn module(&self, module: usize) -> String {
        format!("{}:ledmod_{module}", self.profile.chip.name())
    }

    fn act(&mut self, command: Command) {
        match command {
            Command::Button(button, action) => self.input.button(button, action),
            Command::Tap(button) => {
                self.input.button(button, Action::Press);
                self.input.button(button, Action::Release);
            }
            Command::Switch(set) => self.input.switch(set),
            Command::Drop => self.input.lose_events(),
            Command::Report => self.input.report(),
            Command::Unplug => self.input.unplug(),
            Command::Plug => self.input.plug(),
            Command::Fail(..) | Command::Take(_) | Command::Give(_) | Command::Slow(_) => {
                if let Err(e) = self.indicator.control(command) {
                    self.failed(&e, Instant::now());
                }
            }
            Command::Wake => self.wake_word(),
            Command::OutputMute(muted) => {
                self.output.change("the panel", |level| Level {
                    muted: muted.unwrap_or(!level.muted),
                    ..level
                });
            }
            Command::Status => {
                self.step(Instant::now());
                let status = self.voice.status();
                let report = self.report(&status);
                eprintln!(
                    "panel: {}, {}, switch {}, voice mute {} {}, control {}, ring problem {}, wake {}, peak {}",
                    if self.lit { "lit" } else { "released" },
                    self.output.level(),
                    self.inputs
                        .as_ref()
                        .and_then(Inputs::switch)
                        .map_or("unknown", |set| if set { "1" } else { "0" }),
                    mute_name(state(&status, None).mute),
                    status.phase,
                    report.control.name(),
                    report.problem_name(),
                    if status.wake() { "on" } else { "off" },
                    self.indicator.peak
                );
            }
        }
    }

    fn step(&mut self, now: Instant) -> Option<Instant> {
        let reopen = self.read_inputs(now);
        let status = self.voice.status();
        if status.closings != self.closings {
            self.closings = status.closings;
            self.volume_until = None;
            self.release(now);
            self.shown = None;
        }
        let (revision, level) = self.output.snapshot();
        if revision != self.revision {
            self.revision = revision;
            self.volume_until = Some(now + VOLUME_SHOWN);
        }
        if status.mute != voice::Mute::Off || self.volume_until.is_some_and(|until| now >= until) {
            self.volume_until = None;
        }
        let volume = self.volume_until.and_then(|_| shown_volume(level));
        let mut state = state(&status, volume);
        state.dim = self.dim(&state, now);
        self.signal(&status, state, now);
        self.diagnostics.publish(self.report(&self.voice.status()));
        let pulse = self.pulse.map(|(at, _)| at);
        let timer = status.timer.map(|light| match light {
            timers::Light::None => now + TIMER_CHECK,
            _ => now + timers::LIGHT_STEP,
        });
        [reopen, self.volume_until, self.check, pulse, timer]
            .into_iter()
            .flatten()
            .min()
    }

    fn report(&self, status: &voice::Status) -> Report {
        let control = match state(status, None).mute {
            Mute::On => Control::Muted,
            Mute::Unknown => Control::MuteUnknown,
            Mute::Off if self.health.blocked() || !status.output_healthy => Control::Blocked,
            Mute::Off if !self.health.verified() || !status.ready => Control::Verifying,
            Mute::Off => Control::Ready,
        };
        Report {
            problem: self.health.problem(),
            control,
            notice: status.notice,
        }
    }

    fn dim(&mut self, state: &State, now: Instant) -> bool {
        if scene_name(state) != "waiting" || state.mute != Mute::Off {
            self.pulse = None;
            return false;
        }
        let (at, dim) = self.pulse.get_or_insert((now + PULSE, false));
        if now >= *at {
            (*at, *dim) = (now + PULSE, !*dim);
        }
        *dim
    }

    fn signal(&mut self, status: &voice::Status, state: State, now: Instant) {
        if !status.ready && self.health.verified() {
            self.failed("ring not confirmed in time", now);
            self.release(now);
        }
        if state.mute != Mute::Off {
            self.health.unwatched();
            self.shown = None;
            if !self.lit {
                self.check = None;
            } else if self.due(now) {
                self.release(now);
            }
            return;
        }
        if !self.health.verified() && !self.verify(now) {
            return;
        }
        let capturing = matches!(status.phase, "starting" | "requested" | "streaming")
            && state.voice != scene::Voice::Idle;
        let changed = self.shown != Some(state);
        let result = if changed {
            self.shown = Some(state);
            self.indicator.show(&state)
        } else if capturing && (self.due(now) || self.confirmed != status.run) {
            self.indicator.refresh().map(|()| Outcome::Shown)
        } else {
            return;
        };
        match result {
            Ok(Outcome::Released) => self.released(),
            Ok(Outcome::Shown) => {
                self.lit = true;
                self.check = None;
                let writes = self.indicator.take_writes();
                if writes > 0 && changed {
                    eprintln!(
                        "panel: ring {} {}, {writes} writes",
                        scene_name(&state),
                        self.indicator.modules
                    );
                }
                if capturing {
                    if self.voice.confirm(status.run, now) == voice::Confirmation::Stale {
                        self.check = Some(now);
                    } else {
                        self.check = Some(now + CHECK);
                        self.confirmed = status.run;
                    }
                }
            }
            Err(e) => {
                self.failed(&format!("ring not written, {e}"), now);
                self.release(now);
                self.check = Some(now + RETRY);
            }
        }
    }

    fn due(&self, now: Instant) -> bool {
        self.check.is_none_or(|at| now >= at)
    }

    fn failed(&mut self, failure: &str, now: Instant) {
        if self.failure != failure {
            self.failure = failure.into();
            eprintln!("panel: {failure}");
        }
        self.lit = true;
        self.check = Some(now + RETRY);
        self.shown = None;
        if self.health.failed(now) {
            self.voice.set_ring(false);
            eprintln!("panel: signalling faulty, no run until it is verified");
            self.save(now);
            if self.health.held() {
                eprintln!("panel: too many faults, no run until ten quiet minutes have passed");
            }
        }
    }

    fn save(&mut self, now: Instant) -> bool {
        let result = self.store.save(&self.health.history(now));
        let saved = mem::replace(&mut self.saved, result.is_ok());
        if let Err(e) = result {
            self.health.hold();
            if saved {
                eprintln!(
                    "panel: history of faults not saved, {e}; no run until ten quiet minutes after it is"
                );
            }
        }
        self.saved
    }

    fn verify(&mut self, now: Instant) -> bool {
        if !self.due(now) {
            return false;
        }
        let started = Instant::now();
        let probed = self.indicator.probe();
        let slow = started.elapsed() >= SLOWEST;
        match probed.and_then(|()| if slow { Err("too slow".into()) } else { Ok(()) }) {
            Ok(()) => {
                if self.lit {
                    self.released();
                }
                self.indicator.take_writes();
                self.check = Some(now + CHECK);
                let passed = self.health.passed(now);
                if (passed || !self.saved) && !self.save(now) {
                    return false;
                }
                if !passed {
                    return false;
                }
                self.check = None;
                self.failure.clear();
                self.shown = None;
                self.voice.set_ring(true);
                eprintln!("panel: signalling verified, a new request may start a run");
                true
            }
            Err(e) => {
                self.indicator.take_writes();
                self.failed(&format!("ring not verified, {e}"), now);
                false
            }
        }
    }

    fn release(&mut self, now: Instant) {
        match self.indicator.release() {
            Ok(()) => self.released(),
            Err(e) => self.failed(&format!("ring not released, {e}"), now),
        }
    }

    fn released(&mut self) {
        self.check = None;
        self.lit = false;
        let writes = self.indicator.take_writes();
        if writes > 0 {
            eprintln!(
                "panel: ring released {}, {writes} writes",
                self.indicator.modules
            );
        }
    }

    fn read_inputs(&mut self, now: Instant) -> Option<Instant> {
        if self.inputs.is_none() {
            match Inputs::new(
                self.input.clone(),
                &simulate::input_info(),
                self.profile.polarity,
            ) {
                Ok(inputs) => {
                    eprintln!("panel: input open");
                    self.awaiting_switch |= inputs.held(Button::Mute);
                    self.publish_switch(inputs.mute(), inputs.mute_key_active());
                    self.inputs = Some(inputs);
                }
                Err(_) => return Some(now + RETRY),
            }
        }
        while self.input.pending() {
            let Some(inputs) = &mut self.inputs else {
                break;
            };
            let known = inputs.switch().is_some();
            let result = inputs.read();
            self.awaiting_switch |= inputs.mute_press_seen();
            match result {
                Ok(events) => {
                    let mute = inputs.mute();
                    let active = inputs.mute_key_active();
                    self.apply(&events, known, mute, active, now);
                }
                Err(e) => {
                    self.voice.set_switch(voice::Mute::Unknown);
                    self.improv.close();
                    self.action_run = None;
                    self.inputs = None;
                    eprintln!("panel: input closed, {e}; the mute state is unknown");
                    return Some(now + RETRY);
                }
            }
        }
        None
    }

    fn publish_switch(&self, mute: Mute, active: bool) -> Mute {
        let mute = match mute {
            Mute::Off if self.awaiting_switch || active => Mute::Unknown,
            mute => mute,
        };
        self.voice.set_switch(voice_mute(mute));
        mute
    }

    fn apply(&mut self, events: &[Event], known: bool, mute: Mute, active: bool, now: Instant) {
        let lost = events.contains(&Event::Lost);
        let switched = events.iter().any(|e| matches!(e, Event::MuteSwitch(_)));
        let mut mute_key = false;
        for event in events {
            match event {
                Event::Button(Button::Mute, action) => {
                    mute_key = true;
                    if *action == Action::Press {
                        self.awaiting_switch = true;
                    }
                }
                Event::MuteSwitch(_) if known && !lost => self.awaiting_switch = false,
                _ => {}
            }
        }
        if lost {
            eprintln!("panel: events lost, the mute state is unknown until the next report");
            self.voice.set_switch(voice::Mute::Unknown);
        } else if switched && mute == Mute::Off {
            self.voice.set_switch(voice::Mute::On);
        }
        let mute = self.publish_switch(mute, active);
        let elapsed = now.checked_duration_since(self.epoch);
        let safe = known && !lost && elapsed.is_some();
        let interrupted = switched || mute_key || active || self.awaiting_switch;
        if !safe {
            self.improv.close();
            self.action_run = None;
        } else if interrupted {
            self.improv.cancel_gesture();
            self.action_run = None;
        }
        for event in events {
            if (!known || lost) && matches!(event, Event::Button(..)) {
                eprintln!("panel: button ignored, events were lost");
                continue;
            }
            let mut pressed = false;
            self.output.change("the panel", |level| {
                let Some(volume) = Volume::new(level.percent).and_then(|v| v.after(*event)) else {
                    return level;
                };
                pressed = true;
                Level {
                    percent: volume.percent(),
                    ..level
                }
            });
            if pressed {
                self.volume_until = Some(now + VOLUME_SHOWN);
            }
            match event {
                Event::Button(Button::Action, action) if safe && !interrupted => {
                    if *action == Action::Press {
                        self.action_run = Some(self.voice.action_press());
                    }
                    let assist = self.improv.route(elapsed.unwrap(), *event);
                    if *action == Action::Release {
                        let pressed = self.action_run.take();
                        if assist && let Some(press) = pressed {
                            self.action(&press);
                        }
                    }
                }
                Event::MuteSwitch(set) => {
                    eprintln!("panel: switch {}, mute {}", u8::from(*set), mute_name(mute));
                }
                _ => {}
            }
        }
    }

    fn wake_word(&self) {
        if !self.voice.status().wake() {
            eprintln!("panel: wake word ignored, the wake is off");
            return;
        }
        match self.voice.start(MAX_FRAMES) {
            Ok(()) => eprintln!("panel: the wake word starts a run"),
            Err(reason) => eprintln!("panel: wake word refused, {reason}"),
        }
    }

    fn action(&self, press: &voice::ActionPress) {
        match self.voice.action_release(press) {
            Ok(()) if !press.idle => eprintln!("panel: action stops the run"),
            Ok(()) => eprintln!("panel: action starts a run"),
            Err(reason) => eprintln!("panel: action refused, {reason}"),
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.voice.set_switch(voice::Mute::Unknown);
        self.release(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        history::tests::Directory,
        proto::Message as Payload,
        voice::{EVENT_RESPONSE, Link, Outlet, RUN_RESPONSE, SUBSCRIBE_REQUEST, Timing},
    };
    use opendot_peripherals::{
        health::{QUIET, STABLE},
        indicator::{Change, Indicator, Leds},
        scene::Order,
        simulate::SimulatedLeds,
    };
    use std::{
        cell::Cell,
        io::{self, Read},
        sync::{
            Mutex, OnceLock,
            atomic::{AtomicUsize, Ordering},
        },
    };

    const BOTH: [&str; 2] = [
        "simulated-lp5036:20:set-is-muted",
        "simulated-is31fl3246:20:set-is-muted",
    ];
    const STT_VAD_END: u64 = 12;
    const MARGIN: Duration = Duration::from_secs(1);

    thread_local! {
        static AHEAD: Cell<Duration> = const { Cell::new(Duration::ZERO) };
        static FULL: Cell<bool> = const { Cell::new(false) };
    }

    fn boottime() -> io::Result<Duration> {
        static START: OnceLock<Instant> = OnceLock::new();
        if FULL.get() {
            return Err(io::Error::other("simulated storage error"));
        }
        let start = *START.get_or_init(Instant::now);
        Ok(QUIET + clock().saturating_duration_since(start))
    }

    fn store() -> Store {
        Directory::new().store(boottime).unwrap().0
    }

    fn started(name: &str, directory: &Directory) -> Result<Panel, String> {
        let (store, history) = directory.store(boottime)?;
        let mut panel = Panel::new(
            profile(name).unwrap(),
            silent(),
            Arc::default(),
            Arc::default(),
            Health::restore(&history, clock()),
            store,
        )?;
        panel.voice.set_mute(voice::Mute::Off);
        panel.step(clock());
        Ok(panel)
    }

    fn fault(panel: &mut Panel) {
        act(panel, "fail 5 1");
        act(panel, "tap volume-up");
        assert!(!panel.health.verified());
    }

    fn closed_for(panel: &mut Panel, duration: Duration) {
        let end = clock() + duration;
        while clock() < end {
            let left = end.saturating_duration_since(clock());
            pass(panel, left.min(STABLE));
            assert_eq!(control(panel), "blocked");
            assert!(!panel.voice.status().ready && !panel.voice.status().wake());
            assert_eq!(
                panel.voice.start(MAX_FRAMES),
                Err(voice::Refused::Signalling)
            );
        }
    }

    fn clock() -> Instant {
        Instant::now() + AHEAD.get()
    }

    fn pass(panel: &mut Panel, duration: Duration) {
        let end = clock() + duration;
        loop {
            let now = clock();
            let wait = panel.step(now);
            if now >= end {
                return;
            }
            let next = wait.unwrap_or(end).min(end);
            let ahead = next.saturating_duration_since(now);
            AHEAD.set(AHEAD.get() + ahead.max(Duration::from_millis(1)));
        }
    }

    fn verified(panel: &mut Panel) {
        pass(panel, STABLE + MARGIN);
        assert!(panel.health.verified());
        assert!(colors(panel).iter().all(|c| c.0 == 0 || c.1 == [0; 3]));
    }

    fn patient() -> Timing {
        Timing {
            signal: Duration::from_secs(600),
            fresh: Duration::from_secs(600),
            ..Timing::default()
        }
    }

    fn silent() -> Arc<Voice> {
        Arc::new(Voice::with_source(
            patient(),
            Box::new(|frames| Some(Box::new(voice::Synthetic::new(frames)))),
        ))
    }

    fn control(panel: &Panel) -> &'static str {
        panel.report(&panel.voice.status()).control.name()
    }

    fn published(panel: &Panel) -> Report {
        let mut link = panel.diagnostics.attach().unwrap();
        link.subscribe();
        link.pending().unwrap().1
    }
    const RUN_END: u64 = 2;

    struct Open;

    impl Outlet for Open {
        fn writable(&self) -> io::Result<bool> {
            Ok(true)
        }

        fn send(&mut self, _: u32, _: &[u8]) -> io::Result<()> {
            Ok(())
        }

        fn send_first(&mut self, _: u32, _: &[u8]) -> io::Result<()> {
            Ok(())
        }
    }

    fn panel(name: &str) -> Panel {
        let mut panel = Panel::new(
            profile(name).unwrap(),
            silent(),
            Arc::default(),
            Arc::default(),
            Health::default(),
            store(),
        )
        .unwrap();
        panel.step(clock());
        panel
    }

    fn act(panel: &mut Panel, command: &str) {
        let words: Vec<_> = command.split_whitespace().collect();
        panel.act(parse(&words).unwrap());
        panel.step(clock());
    }

    fn subscribe(link: &Link) {
        let request = Payload::default().bool(1, true).uint(2, 4).into_bytes();
        link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
    }

    fn event(link: &Link, kind: u64) {
        let event = Payload::default().uint(1, kind).into_bytes();
        link.receive(EVENT_RESPONSE, &event).unwrap();
    }

    fn colors(panel: &Panel) -> Vec<(u32, [u32; 3])> {
        (0..12)
            .map(|i| panel.indicator.leds().state(&panel.module(i)).unwrap())
            .map(|s| (s.brightness, s.intensity))
            .collect()
    }

    fn dark(panel: &Panel) -> bool {
        let first = simulate::ring(panel.profile.chip).modules[0].state;
        colors(panel) == vec![(first.brightness, first.intensity); 12]
    }

    fn ring_with(panel: &Panel, foreign: Option<(usize, (u32, [u32; 3]))>) -> Vec<(u32, [u32; 3])> {
        let first = simulate::ring(panel.profile.chip).modules[0].state;
        let mut ring = vec![(first.brightness, first.intensity); 12];
        if let Some((module, state)) = foreign {
            ring[module] = state;
        }
        ring
    }

    fn streaming(name: &str, run: impl Fn(&mut Panel, &Link)) {
        let mut panel = panel(name);
        let voice = Arc::clone(&panel.voice);
        voice.set_mute(voice::Mute::Off);
        verified(&mut panel);
        let link = voice.attach().unwrap();
        subscribe(&link);
        act(&mut panel, "tap action");
        assert_eq!(voice.status().phase, "starting");
        voice.step(link.id, &mut Open).unwrap();
        link.receive(RUN_RESPONSE, &[]).unwrap();
        panel.step(clock());
        assert_eq!(voice.status().phase, "streaming");
        assert_eq!(colors(&panel), vec![(255, [0, 0, 20]); 12]);
        run(&mut panel, &link);
    }

    fn on_both(run: impl Fn(&mut Panel, &Link)) {
        for name in BOTH {
            streaming(name, &run);
        }
    }

    fn timer_event(timers: &timers::Timers, kind: u64, id: &str, left: u64) {
        let payload = timers::tests::message(kind, id, "", left, left, kind < 2);
        timers.receive(timers::decode(&payload).unwrap().unwrap());
    }

    #[test]
    fn a_timer_lights_the_ring_below_the_ceiling_and_action_silences_it() {
        for (name, ceiling) in [
            ("simulated-lp5036:26:set-is-muted", 26),
            ("simulated-lp5036:1:set-is-muted", 1),
            (BOTH[1], 20),
        ] {
            let mut panel = panel(name);
            let (timers, _) = timers::tests::service(timers::RING_LIMIT);
            assert!(panel.voice.set_timers(Arc::clone(&timers)));
            panel.voice.set_mute(voice::Mute::Off);
            verified(&mut panel);
            let voice = Arc::clone(&panel.voice);
            let link = voice.attach().unwrap();
            subscribe(&link);
            timer_event(&timers, 0, "a", 600);
            panel.step(clock());
            let full = colors(&panel);
            assert_eq!(full, vec![full[0]; 12]);
            assert_eq!(full[0].1.iter().max(), Some(&ceiling));
            timer_event(&timers, 3, "b", 0);
            let mut seen = std::collections::BTreeSet::new();
            let end = Instant::now() + timers::LIGHT_STEP * 9;
            while Instant::now() < end {
                let wait = panel.step(clock()).unwrap();
                assert!(wait <= clock() + timers::LIGHT_STEP);
                assert_eq!(scene_name(panel.shown.as_ref().unwrap()), "ringing");
                let ring = colors(&panel);
                assert_eq!(ring, vec![ring[0]; 12]);
                assert!(ring[0].1.iter().all(|value| *value <= ceiling));
                seen.insert(ring[0].1);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(seen.len(), if ceiling == 1 { 1 } else { 5 });
            act(&mut panel, "tap action");
            assert_eq!(panel.voice.status().phase, "idle");
            assert_eq!(scene_name(panel.shown.as_ref().unwrap()), "countdown");
            act(&mut panel, "tap action");
            assert_eq!(panel.voice.status().phase, "starting");
            panel.voice.stop();
            panel.voice.set_mute(voice::Mute::On);
            panel.step(clock());
            assert!(dark(&panel) || colors(&panel).iter().all(|c| c.1 == [0; 3]));
        }
    }

    #[test]
    fn only_simulated_peripherals_exist() {
        for (name, chip, polarity) in [
            ("simulated-lp5036:20", Chip::Lp5036, Polarity::Unverified),
            (
                "simulated-is31fl3246:20:set-is-muted",
                Chip::Is31fl3246,
                Polarity::SetIsMuted,
            ),
            (
                "simulated-lp5036:20:set-is-unmuted",
                Chip::Lp5036,
                Polarity::SetIsUnmuted,
            ),
        ] {
            let ceiling = NonZeroU8::new(20).unwrap();
            assert_eq!(
                profile(name),
                Some(Profile {
                    chip,
                    ceiling,
                    polarity
                })
            );
        }
        for name in [
            "",
            "lp5036:20",
            "simulated-lp5036",
            "simulated-lp5036:",
            "simulated-lp5036:0",
            "simulated-lp5036:256",
            "simulated-lp5036:set-is-muted",
            "simulated-lp5036:20:muted",
            "simulated-lp5036:20:set-is-muted:x",
            "simulated-other:20",
            "/sys",
            "/dev/input/event0",
        ] {
            assert_eq!(profile(name), None, "{name}");
        }
    }

    #[test]
    fn only_simulated_audio_gets_simulated_peripherals() {
        assert!(allows("synthetic") && allows("simulated-ul9:stepped"));
        for source in ["", "ul9", "mic", "live", "synthetic2"] {
            assert!(!allows(source), "{source}");
        }
    }

    #[test]
    fn the_console_takes_no_path_and_no_mute_state() {
        for line in [
            "",
            "mute off",
            "switch off",
            "switch 2",
            "press",
            "press power",
            "fail 12 1",
            "take lp5036:ledmod_0",
            "open /dev/input/event0",
        ] {
            let words: Vec<_> = line.split_whitespace().collect();
            assert_eq!(parse(&words), None, "{line}");
        }
    }

    #[test]
    fn the_ring_follows_a_run() {
        for (name, waiting) in BOTH.into_iter().zip([[20, 0, 20], [0, 20, 20]]) {
            streaming(name, |panel, link| {
                event(link, STT_VAD_END);
                panel.step(clock());
                assert_eq!(colors(panel), vec![(255, waiting); 12]);
                event(link, RUN_END);
                panel.step(clock());
                assert!(dark(panel));
                assert_eq!(panel.indicator.leds().peak(), 20);
            });
        }
    }

    struct Scripted {
        capture: Arc<Mutex<voice::Capture>>,
        restarts: Arc<AtomicUsize>,
    }

    impl voice::AudioSource for Scripted {
        fn read(&mut self, _: &mut [u8; voice::FRAME_BYTES]) -> voice::Supply {
            voice::Supply::Pending
        }

        fn capture(&self) -> voice::Capture {
            *self.capture.lock().unwrap()
        }

        fn discard(&mut self) {
            self.restarts.fetch_add(1, Ordering::Relaxed);
        }
    }

    struct Microphone {
        capture: Arc<Mutex<voice::Capture>>,
        restarts: Arc<AtomicUsize>,
    }

    impl Microphone {
        fn is(&self, panel: &mut Panel, capture: voice::Capture) {
            *self.capture.lock().unwrap() = capture;
            panel.voice.captured();
            panel.step(clock());
        }

        fn restarts(&self) -> usize {
            self.restarts.load(Ordering::Relaxed)
        }
    }

    fn waiting_for_audio(name: &str, run: impl Fn(&mut Panel, &Link, &Microphone)) {
        let microphone = Microphone {
            capture: Arc::new(Mutex::new(voice::Capture::Waiting)),
            restarts: Arc::default(),
        };
        let capture = Arc::clone(&microphone.capture);
        let restarts = Arc::clone(&microphone.restarts);
        let voice = Arc::new(Voice::with_source(
            patient(),
            Box::new(move |_| {
                Some(Box::new(Scripted {
                    capture: Arc::clone(&capture),
                    restarts: Arc::clone(&restarts),
                }))
            }),
        ));
        let mut panel = Panel::new(
            profile(name).unwrap(),
            Arc::clone(&voice),
            Arc::default(),
            Arc::default(),
            Health::default(),
            store(),
        )
        .unwrap();
        voice.set_mute(voice::Mute::Off);
        panel.step(clock());
        verified(&mut panel);
        let link = voice.attach().unwrap();
        subscribe(&link);
        act(&mut panel, "tap action");
        voice.step(link.id, &mut Open).unwrap();
        panel.step(clock());
        assert_eq!(voice.status().phase, "requested");
        assert!(dark(&panel));
        assert_eq!(microphone.restarts(), 0);
        run(&mut panel, &link, &microphone);
    }

    #[test]
    fn ready_to_speak_is_shown_only_while_audio_is_captured() {
        for (name, waiting) in BOTH.into_iter().zip([[20, 0, 20], [0, 20, 20]]) {
            waiting_for_audio(name, |panel, link, microphone| {
                link.receive(RUN_RESPONSE, &[]).unwrap();
                panel.step(clock());
                assert_eq!(panel.voice.status().phase, "streaming");
                assert!(dark(panel));
                for (now, color) in [
                    (voice::Capture::Running, [0, 0, 20]),
                    (voice::Capture::Over, waiting),
                ] {
                    microphone.is(panel, now);
                    assert_eq!(colors(panel), vec![(255, color); 12]);
                    assert_eq!(microphone.restarts(), 1);
                }
                microphone.is(panel, voice::Capture::Lost);
                assert_eq!(panel.voice.status().phase, "aborting");
                assert!(dark(panel));
            });
        }
    }

    #[cfg(feature = "simulated-voice-input")]
    struct Recorder(Vec<i16>);

    #[cfg(feature = "simulated-voice-input")]
    impl Outlet for Recorder {
        fn writable(&self) -> io::Result<bool> {
            Ok(true)
        }

        fn send(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
            if kind == voice::AUDIO && payload.len() > voice::FRAME_BYTES {
                let frame = &payload[payload.len() - voice::FRAME_BYTES..];
                let samples = frame.as_chunks::<2>().0;
                self.0
                    .extend(samples.iter().map(|s| i16::from_le_bytes(*s)));
            }
            Ok(())
        }

        fn send_first(&mut self, kind: u32, payload: &[u8]) -> io::Result<()> {
            self.send(kind, payload)
        }
    }

    #[cfg(feature = "simulated-voice-input")]
    #[test]
    fn nothing_said_before_the_decision_or_the_blue_is_ever_sent() {
        use crate::tap_voice::TapSource;
        use std::sync::atomic::AtomicU64;
        use voice_input::{
            Clock, Input,
            simulation::{Microphones, POLARITY, START_NS, SYNTHETIC_LATENCY_MS, policy},
        };

        const FRAMES: u32 = 10;
        const LOUD: i16 = 20_000;
        const QUIET: u16 = 8192;

        for (name, before_blue, loud_after) in BOTH
            .into_iter()
            .flat_map(|name| [(name, 1, false), (name, 30, false), (name, 30, true)])
        {
            let now = Arc::new(AtomicU64::new(START_NS));
            let read = Arc::clone(&now);
            let clock: Clock = Arc::new(move || read.load(Ordering::SeqCst));
            let mut microphones = Microphones::new(Arc::clone(&clock), 11);
            let (mut input, tap) = Input::ul9(
                microphones.switch(),
                POLARITY,
                0,
                policy(SYNTHETIC_LATENCY_MS),
                clock,
            )
            .unwrap();
            let mut capture = |microphones: &mut Microphones| {
                let (block, captured) = microphones.block();
                now.store(captured.mono_ns, Ordering::SeqCst);
                input.block(&block, captured)
            };
            while capture(&mut microphones) != voice_input::State::Open {}
            microphones.say(vec![LOUD; 100_000].into());
            for _ in 0..100 {
                capture(&mut microphones);
            }
            let voice = Arc::new(Voice::with_source(
                patient(),
                Box::new(move |frames| {
                    let samples = frames as usize * voice::FRAME_SAMPLES;
                    Some(Box::new(TapSource(tap.start(samples)?)))
                }),
            ));
            let mut panel = Panel::new(
                profile(name).unwrap(),
                Arc::clone(&voice),
                Arc::default(),
                Arc::default(),
                Health::default(),
                store(),
            )
            .unwrap();
            voice.set_mute(voice::Mute::Off);
            panel.step(self::clock());
            verified(&mut panel);
            let link = voice.attach().unwrap();
            subscribe(&link);
            let mut sent = Recorder(Vec::new());
            voice.start(FRAMES).unwrap();
            panel.step(self::clock());
            voice.step(link.id, &mut sent).unwrap();
            link.receive(RUN_RESPONSE, &[]).unwrap();
            assert!(dark(&panel));
            for _ in 0..before_blue {
                capture(&mut microphones);
                voice.captured();
                voice.step(link.id, &mut sent).unwrap();
            }
            assert!(sent.0.is_empty() && dark(&panel));
            panel.step(self::clock());
            assert_eq!(colors(&panel), vec![(255, [0, 0, 20]); 12]);
            if !loud_after {
                microphones.say(vec![0; 1].into());
            }
            while voice.status().capture == voice::Capture::Running {
                capture(&mut microphones);
                voice.captured();
            }
            for _ in 0..60 {
                capture(&mut microphones);
            }
            while voice.status().phase == "streaming" {
                voice.step(link.id, &mut sent).unwrap();
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(sent.0.len(), FRAMES as usize * voice::FRAME_SAMPLES);
            let loudest = sent.0.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert_eq!(
                loudest > QUIET,
                loud_after,
                "{name} {before_blue} {loudest}"
            );
        }
    }

    #[test]
    fn the_first_colour_of_a_run_is_blue_also_when_all_its_audio_is_captured() {
        for (name, waiting) in BOTH.into_iter().zip([[20, 0, 20], [0, 20, 20]]) {
            waiting_for_audio(name, |panel, _, microphone| {
                microphone.is(panel, voice::Capture::Over);
                assert_eq!(colors(panel), vec![(255, [0, 0, 20]); 12]);
                assert_eq!(microphone.restarts(), 1);
                microphone.is(panel, voice::Capture::Over);
                assert_eq!(colors(panel), vec![(255, waiting); 12]);
            });
        }
    }

    #[test]
    fn the_ring_is_checked_until_the_last_audio_has_left() {
        for name in BOTH {
            waiting_for_audio(name, |panel, link, microphone| {
                link.receive(RUN_RESPONSE, &[]).unwrap();
                microphone.is(panel, voice::Capture::Running);
                microphone.is(panel, voice::Capture::Over);
                pass(panel, Duration::from_secs(2));
                assert_eq!(panel.voice.status().phase, "streaming");
                act(panel, "fail 5 1000");
                pass(panel, Duration::from_millis(250));
                let status = panel.voice.status();
                assert_eq!((status.phase, status.sent), ("aborting", 0));
                assert!(!status.wake());
            });
        }
    }

    #[cfg(feature = "announce")]
    #[derive(Default)]
    struct Playback {
        busy: std::sync::atomic::AtomicBool,
        failed: std::sync::atomic::AtomicBool,
    }

    #[cfg(feature = "announce")]
    impl Playback {
        fn set(&self, busy: bool) {
            self.busy.store(busy, Ordering::SeqCst);
        }
    }

    #[cfg(feature = "announce")]
    impl crate::speech::Speaker for Playback {
        fn speak(
            &self,
            _: &[&str],
            _: crate::output::Order,
            _: crate::speech::Completion,
        ) -> Result<u64, String> {
            Err("refused".into())
        }

        fn hush(&self, _: u64) {}

        fn interrupt(&self) {}

        fn generation(&self) -> u64 {
            0
        }

        fn playing(&self) -> bool {
            self.busy.load(Ordering::SeqCst)
        }

        fn healthy(&self) -> bool {
            !self.failed.load(Ordering::SeqCst)
        }

        fn quiet(&self) -> bool {
            !self.busy.load(Ordering::SeqCst)
        }
    }

    #[cfg(feature = "announce")]
    fn behind_a_playback(name: &str, run: impl Fn(&mut Panel, &Link, &Playback)) {
        let mut panel = panel(name);
        let voice = Arc::clone(&panel.voice);
        let playback = Arc::new(Playback::default());
        assert!(voice.set_speaker(Arc::clone(&playback) as Arc<dyn crate::speech::Speaker>));
        voice.set_mute(voice::Mute::Off);
        verified(&mut panel);
        let link = voice.attach().unwrap();
        subscribe(&link);
        playback.set(true);
        act(&mut panel, "tap action");
        let status = voice.status();
        assert_eq!((status.phase, status.sent), ("starting", 0));
        assert!(!voice.is_confirmed() && dark(&panel));
        run(&mut panel, &link, &playback);
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_failed_output_blocks_voice_without_reporting_a_ring_fault() {
        for name in BOTH {
            let mut panel = panel(name);
            let playback = Arc::new(Playback::default());
            assert!(panel.voice.set_speaker(playback.clone()));
            panel.voice.set_mute(voice::Mute::Off);
            verified(&mut panel);
            assert_eq!(control(&panel), "ready");
            assert!(panel.voice.status().wake());
            playback.failed.store(true, Ordering::SeqCst);
            panel.step(clock());
            assert!(!panel.voice.status().wake());
            assert_eq!(published(&panel).control, Control::Blocked);
            assert_eq!(published(&panel).problem, Some(false));
            assert!(panel.health.verified());
            panel.voice.set_mute(voice::Mute::On);
            assert_eq!(control(&panel), "muted");
            panel.voice.set_mute(voice::Mute::Off);
            assert_eq!(control(&panel), "blocked");
        }
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_ring_is_confirmed_at_once_when_the_playback_releases_the_output() {
        for name in BOTH {
            behind_a_playback(name, |panel, link, playback| {
                pass(panel, CHECK * 3);
                assert!(!panel.voice.is_confirmed() && dark(panel));
                assert_eq!(panel.voice.status().phase, "starting");
                playback.set(false);
                panel.voice.step(link.id, &mut Open).unwrap();
                assert_eq!(panel.voice.status().phase, "requested");
                assert!(!panel.voice.is_confirmed());
                let wait = panel.step(clock());
                assert!(panel.voice.is_confirmed());
                assert_eq!(colors(panel), vec![(255, [0, 0, 20]); 12]);
                assert_eq!(panel.voice.status().sent, 0);
                assert!(wait.is_some_and(|at| at <= clock() + CHECK));
            });
        }
    }

    #[cfg(feature = "announce")]
    #[test]
    fn a_ring_that_fails_after_the_playback_released_the_output_sends_nothing() {
        for name in BOTH {
            behind_a_playback(name, |panel, link, playback| {
                act(panel, "fail 5 1000");
                assert!(!panel.voice.is_confirmed());
                playback.set(false);
                panel.voice.step(link.id, &mut Open).unwrap();
                panel.step(clock());
                let status = panel.voice.status();
                assert_eq!((status.phase, status.sent), ("aborting", 0));
                assert_eq!(status.capture, voice::Capture::Waiting);
                assert!(!status.wake() && !panel.voice.is_confirmed());
                assert!(!panel.health.verified());
                assert!(colors(panel).iter().all(|m| m.1 != [0, 0, 20]));
            });
        }
    }

    #[test]
    fn a_confirmation_that_predates_the_opening_is_checked_again_at_once() {
        for name in BOTH {
            let mut panel = panel(name);
            let voice = Arc::clone(&panel.voice);
            voice.set_mute(voice::Mute::Off);
            verified(&mut panel);
            let link = voice.attach().unwrap();
            subscribe(&link);
            let earlier = Instant::now() - Duration::from_millis(1);
            voice.start(MAX_FRAMES).unwrap();
            let wait = panel.step(earlier);
            assert!(!voice.is_confirmed());
            assert!(wait.is_some_and(|at| at <= earlier));
            let later = clock();
            let wait = panel.step(later);
            assert!(voice.is_confirmed());
            assert_eq!(colors(&panel), vec![(255, [0, 0, 20]); 12]);
            assert!(wait.is_some_and(|at| at > later));
            voice.step(link.id, &mut Open).unwrap();
            assert_eq!(voice.status().phase, "requested");
        }
    }

    #[test]
    fn a_ring_that_cannot_show_ready_ends_the_run() {
        const FOREIGN: (u32, [u32; 3]) = (255, [7; 3]);
        const FREED: (u32, [u32; 3]) = (255, [0; 3]);
        for name in BOTH {
            for module in 0..opendot_peripherals::ring::MODULES {
                for taken in [false, true] {
                    waiting_for_audio(name, |panel, link, microphone| {
                        let run = panel.voice.status().run;
                        let command = if taken {
                            format!("take {module}")
                        } else {
                            format!("fail {module} 1")
                        };
                        let case = format!("{name} {command}");
                        let foreign = taken.then_some((module, FOREIGN));
                        let freed = taken.then_some((module, FREED));
                        let expected = ring_with(panel, foreign);
                        let partial = if taken || module == 0 { 0 } else { 20 };
                        assert_eq!(colors(panel), ring_with(panel, None), "{case}");
                        assert_eq!(panel.indicator.leds().peak(), 0, "{case}");
                        act(panel, &command);
                        assert_eq!(colors(panel), expected, "{case}");
                        microphone.is(panel, voice::Capture::Running);
                        let status = panel.voice.status();
                        assert_eq!((status.phase, status.sent), ("aborting", 0), "{case}");
                        assert_eq!(status.capture, voice::Capture::Waiting, "{case}");
                        assert!(!status.wake() && !panel.voice.is_confirmed(), "{case}");
                        assert!(!panel.health.verified(), "{case}");
                        assert_eq!(microphone.restarts(), 0, "{case}");
                        assert_eq!(colors(panel), expected, "{case}");
                        assert_eq!(panel.indicator.leds().peak(), partial, "{case}");
                        link.receive(RUN_RESPONSE, &[]).unwrap();
                        panel.voice.step(link.id, &mut Open).unwrap();
                        panel.step(clock());
                        let status = panel.voice.status();
                        assert_eq!((status.phase, status.sent), ("draining", 0), "{case}");
                        assert!(!status.wake() && !panel.voice.is_confirmed(), "{case}");
                        assert_eq!(microphone.restarts(), 0, "{case}");
                        assert_eq!(colors(panel), expected, "{case}");
                        event(link, RUN_END);
                        panel.step(clock());
                        assert_eq!(colors(panel), expected, "{case}");
                        assert!(!panel.health.verified(), "{case}");
                        if taken {
                            act(panel, &format!("give {module}"));
                            assert_eq!(colors(panel), ring_with(panel, freed), "{case}");
                        }
                        verified(panel);
                        assert_eq!(colors(panel), ring_with(panel, freed), "{case}");
                        let status = panel.voice.status();
                        let idle = (status.run, status.phase, status.sent);
                        assert_eq!(idle, (run, "idle", 0), "{case}");
                        assert!(!panel.voice.is_confirmed(), "{case}");
                        assert_eq!(microphone.restarts(), 0, "{case}");
                        assert_eq!(control(panel), "ready", "{case}");
                    });
                }
            }
        }
    }

    #[test]
    fn an_incomplete_switch_report_aborts_streaming_before_sync() {
        on_both(|panel, link| {
            panel.voice.step(link.id, &mut Open).unwrap();
            let sent = panel.voice.status().sent;
            assert!(sent > 0);
            panel.input.pending_switch(true);
            panel.step(clock());
            let status = panel.voice.status();
            assert_eq!(
                (status.mute, status.phase),
                (voice::Mute::Unknown, "aborting")
            );
            assert!(!status.wake());
            assert!(dark(panel));
            panel.voice.step(link.id, &mut Open).unwrap();
            panel.input.report();
            panel.step(clock());
            assert_eq!(panel.voice.status().mute, voice::Mute::On);
            assert_eq!(panel.voice.status().sent, sent);
        });
    }

    #[test]
    fn the_switch_aborts_the_run_and_releases_the_ring() {
        on_both(|panel, _| {
            act(panel, "switch 1");
            let status = panel.voice.status();
            assert_eq!((status.mute, status.phase), (voice::Mute::On, "aborting"));
            assert!(dark(panel));
            for command in ["tap volume-up", "tap action", "tap mute"] {
                act(panel, command);
                assert!(dark(panel), "{command}");
                assert_eq!(panel.voice.status().mute, voice::Mute::On);
            }
            assert_eq!(panel.output.level().percent, 55);
        });
    }

    #[test]
    fn a_closed_gate_releases_the_ring_whatever_the_switch_says() {
        for mute in [voice::Mute::On, voice::Mute::Unknown] {
            on_both(|panel, _| {
                panel.voice.set_mute(mute);
                panel.step(clock());
                assert!(dark(panel));
                act(panel, "switch 0");
                assert_eq!(panel.voice.status().mute, mute);
                act(panel, "tap volume-up");
                assert!(dark(panel));
            });
        }
    }

    #[test]
    fn mute_key_cuts_speech_before_the_switch_and_requires_an_edge() {
        on_both(|panel, link| {
            act(panel, "press mute");
            let status = panel.voice.status();
            assert_eq!(
                (status.mute, status.phase),
                (voice::Mute::Unknown, "aborting")
            );
            assert!(dark(panel));
            panel.voice.step(link.id, &mut Open).unwrap();
            event(link, RUN_END);
            for command in [
                "repeat mute",
                "tap action",
                "release mute",
                "switch 0",
                "drop",
                "report",
                "tap action",
                "wake",
            ] {
                act(panel, command);
                let status = panel.voice.status();
                assert_eq!(
                    (status.mute, status.phase),
                    (voice::Mute::Unknown, "idle"),
                    "{command}"
                );
                assert!(panel.voice.start(MAX_FRAMES).is_err());
            }
            act(panel, "switch 1");
            assert_eq!(panel.voice.status().mute, voice::Mute::On);
            act(panel, "press mute");
            act(panel, "switch 0");
            act(panel, "tap action");
            assert_eq!(panel.voice.status().mute, voice::Mute::Unknown);
            panel.input.button(Button::Action, Action::Press);
            panel.input.button(Button::Mute, Action::Release);
            panel.step(clock());
            assert_eq!(panel.voice.status().mute, voice::Mute::Off);
            assert_eq!(panel.voice.status().phase, "idle");
            act(panel, "release action");
            act(panel, "tap action");
            assert_eq!(panel.voice.status().phase, "starting");
        });
    }

    #[test]
    fn an_interrupted_mute_press_still_requires_a_switch_edge() {
        for disconnect in [true, false] {
            on_both(|panel, link| {
                panel.input.pending_button(Button::Mute, Action::Press);
                panel.step(clock());
                assert_eq!(panel.voice.status().mute, voice::Mute::Unknown);
                assert!(dark(panel));
                panel.voice.step(link.id, &mut Open).unwrap();
                event(link, RUN_END);
                if disconnect {
                    act(panel, "unplug");
                    panel.input.button(Button::Mute, Action::Release);
                    act(panel, "plug");
                } else {
                    panel.input.lose_events();
                    panel.input.button(Button::Mute, Action::Release);
                    panel.step(clock());
                }
                check_awaiting_edge(panel);
            });
        }
    }

    #[test]
    fn a_mute_tap_read_during_loss_cannot_be_cleared_by_the_snapshot() {
        on_both(|panel, link| {
            panel.input.lose_events();
            panel.input.button(Button::Mute, Action::Press);
            panel.input.button(Button::Mute, Action::Release);
            panel.step(clock());
            panel.voice.step(link.id, &mut Open).unwrap();
            event(link, RUN_END);
            check_awaiting_edge(panel);
        });
    }

    fn check_awaiting_edge(panel: &mut Panel) {
        for command in ["switch 0", "report", "tap action", "wake"] {
            act(panel, command);
            let status = panel.voice.status();
            assert_eq!(status.mute, voice::Mute::Unknown, "{command}");
            assert_eq!(status.phase, "idle");
            assert!(!status.wake());
            assert!(dark(panel));
            assert!(panel.voice.start(MAX_FRAMES).is_err());
        }
        act(panel, "switch 1");
        assert_eq!(panel.voice.status().mute, voice::Mute::On);
        act(panel, "switch 0");
        assert_eq!(panel.voice.status().mute, voice::Mute::Off);
        act(panel, "tap action");
        assert_eq!(panel.voice.status().phase, "starting");
    }

    #[test]
    fn mute_key_held_on_reopen_needs_a_later_switch_change() {
        on_both(|panel, _| {
            act(panel, "unplug");
            act(panel, "press mute");
            act(panel, "plug");
            assert_eq!(panel.voice.status().mute, voice::Mute::Unknown);
            act(panel, "release mute");
            act(panel, "unplug");
            act(panel, "plug");
            assert_eq!(panel.voice.status().mute, voice::Mute::Unknown);
            act(panel, "switch 1");
            assert_eq!(panel.voice.status().mute, voice::Mute::On);
            act(panel, "switch 0");
            assert_eq!(panel.voice.status().mute, voice::Mute::Off);
        });
    }

    #[test]
    fn mute_key_tap_in_one_read_cannot_leave_voice_open() {
        on_both(|panel, _| {
            act(panel, "tap mute");
            assert_eq!(panel.voice.status().mute, voice::Mute::Unknown);
            assert_eq!(panel.voice.status().phase, "aborting");
            assert!(dark(panel));
        });
    }

    #[test]
    fn a_short_mute_is_not_missed() {
        on_both(|panel, _| {
            act(panel, "tap volume-up");
            panel.input.switch(true);
            panel.input.switch(false);
            panel.step(clock());
            let status = panel.voice.status();
            assert_eq!((status.mute, status.phase), (voice::Mute::Off, "aborting"));
            assert!(dark(panel) && panel.volume_until.is_none());
        });
        on_both(|panel, _| {
            act(panel, "tap volume-up");
            panel.voice.set_mute(voice::Mute::Unknown);
            panel.voice.set_mute(voice::Mute::Off);
            panel.step(clock());
            assert!(dark(panel) && panel.volume_until.is_none());
        });
    }

    #[test]
    fn a_short_mute_releases_the_ring_also_when_the_next_run_is_already_there() {
        on_both(|panel, link| {
            act(panel, "fail 5 1");
            panel.voice.set_mute(voice::Mute::Unknown);
            panel.voice.set_mute(voice::Mute::Off);
            panel.voice.step(link.id, &mut Open).unwrap();
            event(link, RUN_END);
            assert_eq!(panel.voice.status().phase, "idle");
            panel.voice.start(MAX_FRAMES).unwrap();
            assert_eq!(panel.voice.status().phase, "starting");
            panel.step(clock());
            assert!(!panel.health.verified());
            assert_eq!(panel.voice.status().phase, "idle");
            verified(panel);
            assert_eq!(panel.voice.status().phase, "idle");
            assert!(dark(panel));
        });
    }

    #[test]
    fn provisioning_gestures_never_toggle_assist() {
        on_both(|panel, link| {
            event(link, RUN_END);
            panel.step(clock());
            let run = panel.voice.status().run;
            act(panel, "press action");
            assert_eq!(panel.voice.status().phase, "idle");
            pass(panel, Duration::from_secs(6));
            act(panel, "release action");
            let state = |panel: &mut Panel| panel.improv.poll(clock().duration_since(panel.epoch));
            use opendot_peripherals::improv::State;
            assert_eq!(state(panel), Some(State::AuthorizationRequired));
            act(panel, "tap action");
            assert_eq!(state(panel), Some(State::Authorized));
            act(panel, "tap action");
            act(panel, "press action");
            pass(panel, Duration::from_secs(6));
            act(panel, "release action");
            assert_eq!(state(panel), None);
            assert_eq!(panel.voice.status().run, run);
            act(panel, "press action");
            assert_eq!(panel.voice.status().phase, "idle");
            act(panel, "release action");
            assert_eq!(panel.voice.status().phase, "starting");
        });
    }

    #[test]
    fn releasing_a_stop_after_run_end_never_restarts_voice() {
        on_both(|panel, link| {
            act(panel, "press action");
            assert_eq!(panel.voice.status().phase, "streaming");
            event(link, RUN_END);
            panel.step(clock());
            act(panel, "release action");
            assert_eq!(panel.voice.status().phase, "idle");
        });
    }

    #[test]
    fn an_interrupted_action_cannot_resume_after_recovery() {
        for commands in [&["switch 1", "switch 0"][..], &["drop", "report"]] {
            on_both(|panel, link| {
                event(link, RUN_END);
                panel.step(clock());
                act(panel, "press action");
                for cmd in commands {
                    act(panel, cmd);
                }
                act(panel, "release action");
                assert_eq!(panel.voice.status().phase, "idle");
                act(panel, "tap action");
                assert_eq!(panel.voice.status().phase, "starting");
            });
        }
    }

    #[test]
    fn an_action_in_the_same_read_as_unmute_does_not_start_a_run() {
        on_both(|panel, link| {
            event(link, RUN_END);
            panel.step(clock());
            act(panel, "switch 1");
            panel.input.button(Button::Action, Action::Press);
            panel.input.button(Button::Action, Action::Release);
            panel.input.switch(false);
            panel.step(clock());
            assert_eq!(panel.voice.status().mute, voice::Mute::Off);
            assert_eq!(panel.voice.status().phase, "idle");
            act(panel, "tap action");
            assert_eq!(panel.voice.status().phase, "starting");
        });
    }

    #[test]
    fn a_recovered_volume_key_is_not_a_new_press() {
        for split in [true, false] {
            on_both(|panel, _| {
                panel.input.lose_events();
                if split {
                    panel.step(clock());
                }
                panel.input.button(Button::VolumeUp, Action::Press);
                panel.step(clock());
                assert_eq!(panel.output.level().percent, 50);
                assert!(dark(panel));
                act(panel, "release volume-up");
                act(panel, "tap volume-up");
                assert_eq!(panel.output.level().percent, 55);
            });
        }
    }

    #[test]
    fn lost_events_release_the_ring_until_the_next_report() {
        on_both(|panel, _| {
            act(panel, "drop");
            let status = panel.voice.status();
            assert_eq!(
                (status.mute, status.phase),
                (voice::Mute::Unknown, "aborting")
            );
            assert!(dark(panel));
            let run = status.run;
            act(panel, "press action");
            let status = panel.voice.status();
            assert_eq!(status.mute, voice::Mute::Off);
            assert_eq!((status.run, status.phase), (run, "aborting"));
            assert!(dark(panel));
        });
        on_both(|panel, link| {
            event(link, RUN_END);
            panel.step(clock());
            let run = panel.voice.status().run;
            panel.input.lose_events();
            panel.input.button(Button::Action, Action::Press);
            panel.step(clock());
            let status = panel.voice.status();
            assert_eq!((status.run, status.phase), (run, "idle"));
            assert_eq!(status.mute, voice::Mute::Off);
        });
    }

    #[test]
    fn a_short_mute_whose_events_were_dropped_still_ends_the_run() {
        on_both(|panel, _| {
            panel.input.switch(true);
            panel.input.switch(false);
            panel.input.lose_events();
            panel.input.report();
            panel.step(clock());
            let status = panel.voice.status();
            assert_eq!((status.mute, status.phase), (voice::Mute::Off, "aborting"));
            assert!(dark(panel));
        });
    }

    #[test]
    fn a_removed_input_means_unknown_until_it_is_open_again() {
        on_both(|panel, _| {
            act(panel, "unplug");
            assert_eq!(panel.voice.status().mute, voice::Mute::Unknown);
            assert!(dark(panel));
            assert!(panel.step(clock()).is_some());
            act(panel, "switch 1");
            act(panel, "plug");
            assert_eq!(panel.voice.status().mute, voice::Mute::On);
            act(panel, "switch 0");
            assert_eq!(panel.voice.status().mute, voice::Mute::Off);
            assert!(dark(panel));
        });
    }

    #[test]
    fn an_unverified_polarity_never_opens() {
        let mut panel = panel("simulated-lp5036:20");
        panel.voice.set_mute(voice::Mute::Off);
        for command in ["switch 1", "switch 0", "tap action", "tap volume-up"] {
            act(&mut panel, command);
            assert_eq!(panel.voice.status().mute, voice::Mute::Unknown);
            assert_eq!(panel.indicator.leds().peak(), 0);
        }
    }

    #[test]
    fn the_other_polarity_is_the_opposite() {
        let mut panel = panel("simulated-lp5036:20:set-is-unmuted");
        panel.voice.set_mute(voice::Mute::Off);
        assert_eq!(panel.voice.status().mute, voice::Mute::On);
        act(&mut panel, "switch 1");
        assert_eq!(panel.voice.status().mute, voice::Mute::Off);
    }

    #[test]
    fn volume_is_shown_for_its_time_only() {
        let mut panel = panel(BOTH[0]);
        panel.voice.set_mute(voice::Mute::Off);
        verified(&mut panel);
        act(&mut panel, "tap volume-down");
        assert_eq!(panel.output.level().percent, 45);
        assert_eq!(colors(&panel), vec![(255, [10; 3]); 12]);
        let until = panel.volume_until.unwrap();
        assert_eq!(panel.step(until - Duration::from_millis(1)), Some(until));
        assert!(!dark(&panel));
        assert_eq!(panel.step(until), None);
        assert!(dark(&panel));
    }

    #[test]
    fn a_disconnection_releases_the_ring() {
        on_both(|panel, link| {
            let request = Payload::default().into_bytes();
            link.receive(SUBSCRIBE_REQUEST, &request).unwrap();
            panel.step(clock());
            assert!(!dark(panel));
            assert_eq!(panel.voice.status().phase, "streaming");
            std::thread::sleep(Timing::default().hold);
            link.voice.step(link.id, &mut Open).unwrap();
            panel.step(clock());
            assert!(dark(panel));
            assert_eq!(panel.voice.status().phase, "idle");
        });
    }

    #[test]
    fn a_failed_release_is_repeated_until_the_ring_is_dark() {
        on_both(|panel, _| {
            act(panel, "fail 5 4");
            act(panel, "switch 1");
            assert!(!dark(panel));
            let mut retries = 0;
            while let Some(at) = panel.check {
                assert_eq!(panel.step(at), panel.check);
                retries += 1;
            }
            assert!((1..=4).contains(&retries), "{retries}");
            assert!(dark(panel));
        });
    }

    #[test]
    fn mute_retries_a_failed_clear_even_when_the_cache_shows_darkness() {
        streaming(BOTH[1], |panel, _| {
            let name = panel.module(5);
            let baseline = simulate::ring(panel.profile.chip).modules[5].state;
            panel.indicator.leds_mut().fail_writes(&name, 2);
            act(panel, "switch 1");
            assert!(!dark(panel));
            panel.indicator.leds_mut().set(&name, baseline);
            assert!(dark(panel));

            panel.step(panel.check.unwrap());
            assert!(panel.lit && !panel.health.verified());
            assert_eq!(panel.voice.start(MAX_FRAMES), Err(voice::Refused::Muted));
            panel.step(panel.check.unwrap());
            assert!(!panel.lit && panel.check.is_none() && dark(panel));
            assert!(!panel.health.verified());
        });
    }

    #[test]
    fn a_ring_in_use_is_left_alone() {
        on_both(|panel, link| {
            act(panel, "take 3");
            event(link, STT_VAD_END);
            panel.step(clock());
            let modules = colors(panel);
            assert_eq!(modules[3], (255, [7; 3]));
            assert!(modules.iter().all(|m| *m == modules[3] || m.1 == [0; 3]));
            assert!(!panel.health.verified());
            act(panel, "switch 1");
            assert_eq!(colors(panel)[3], (255, [7; 3]));
            act(panel, "switch 0");
            assert!(!panel.health.verified());
            act(panel, "give 3");
            verified(panel);
        });
    }

    #[test]
    fn a_fault_before_the_start_refuses_every_request_until_it_is_verified() {
        on_both(|panel, link| {
            event(link, RUN_END);
            panel.step(clock());
            let run = panel.voice.status().run;
            act(panel, "fail 5 1000");
            act(panel, "tap volume-up");
            assert!(!panel.health.verified() && dark(panel));
            assert_eq!(panel.output.level().percent, 55);
            act(panel, "tap action");
            assert_eq!(
                panel.voice.start(MAX_FRAMES),
                Err(voice::Refused::Signalling)
            );
            pass(panel, STABLE * 2);
            assert!(!panel.health.verified());
            assert_eq!(control(panel), "blocked");
            act(panel, "fail 5 0");
            verified(panel);
            let status = panel.voice.status();
            assert_eq!((status.run, status.phase), (run, "idle"));
            act(panel, "tap action");
            let status = panel.voice.status();
            assert_eq!((status.run, status.phase), (run + 1, "starting"));
        });
    }

    #[test]
    fn a_fault_at_the_start_cancels_before_any_audio() {
        on_both(|panel, link| {
            event(link, RUN_END);
            panel.step(clock());
            act(panel, "fail 5 1000");
            act(panel, "tap action");
            let status = panel.voice.status();
            assert!(!panel.health.verified() && dark(panel));
            assert_eq!((status.phase, status.sent), ("idle", 0));
        });
    }

    #[test]
    fn a_fault_during_the_run_cancels_it_for_good() {
        on_both(|panel, link| {
            let run = panel.voice.status().run;
            panel.voice.step(link.id, &mut Open).unwrap();
            act(panel, "take 3");
            assert_eq!(panel.voice.status().phase, "streaming");
            pass(panel, Duration::from_millis(250));
            assert!(!panel.health.verified());
            let status = panel.voice.status();
            assert_eq!((status.mute, status.phase), (voice::Mute::Off, "aborting"));
            let sent = status.sent;
            assert!(status.notice && sent > 0);
            assert!(panel.voice.is_drained());
            act(panel, "give 3");
            verified(panel);
            assert!(published(panel).notice);
            panel.voice.step(link.id, &mut Open).unwrap();
            event(link, RUN_END);
            panel.step(clock());
            let status = panel.voice.status();
            assert_eq!((status.run, status.phase, status.sent), (run, "idle", sent));
        });
    }

    #[test]
    fn a_release_at_mute_is_no_fault_but_a_failed_one_is() {
        on_both(|panel, _| {
            act(panel, "switch 1");
            assert!(panel.health.verified() && panel.check.is_none() && dark(panel));
            act(panel, "switch 0");
            assert!(panel.health.verified());
        });
        on_both(|panel, link| {
            act(panel, "fail 5 2");
            act(panel, "switch 1");
            assert!(!panel.health.verified());
            pass(panel, STABLE * 2);
            assert!(!panel.health.verified() && dark(panel));
            assert_eq!(panel.voice.start(MAX_FRAMES), Err(voice::Refused::Muted));
            event(link, RUN_END);
            act(panel, "switch 0");
            assert!(!panel.health.verified());
            verified(panel);
            assert_eq!(panel.voice.status().phase, "idle");
        });
    }

    #[test]
    fn a_start_is_verified_for_five_seconds_and_never_while_muted() {
        for name in BOTH {
            let mut panel = panel(name);
            for module in 0..12 {
                act(&mut panel, &format!("fail {module} 1000"));
            }
            pass(&mut panel, QUIET);
            assert_eq!(published(&panel), Report::default());
            act(&mut panel, "switch 1");
            pass(&mut panel, QUIET);
            assert_eq!(published(&panel).problem, None);
            assert_eq!(published(&panel).control.name(), "muted");
            assert!(dark(&panel) && panel.check.is_none());
            for module in 0..12 {
                act(&mut panel, &format!("fail {module} 0"));
            }
            panel.indicator.leds_mut().take_writes();
            pass(&mut panel, STABLE * 2);
            act(&mut panel, "switch 0");
            pass(&mut panel, STABLE * 2);
            assert_eq!(published(&panel).control.name(), "mute_unknown");
            assert!(panel.indicator.leds_mut().take_writes().is_empty());
            panel.voice.set_mute(voice::Mute::Off);
            panel.step(clock());
            assert_eq!(published(&panel).control.name(), "verifying");
            pass(&mut panel, STABLE - MARGIN);
            assert_eq!(published(&panel).problem, None);
            assert_eq!(
                panel.voice.start(MAX_FRAMES),
                Err(voice::Refused::Signalling)
            );
            assert!(!panel.voice.status().wake());
            pass(&mut panel, MARGIN * 2);
            assert_eq!(published(&panel).problem, Some(false));
            assert_eq!(published(&panel).control.name(), "ready");
            assert!(panel.voice.status().wake() && dark(&panel));
            assert_eq!(panel.indicator.leds().peak(), 0);
        }
    }

    #[test]
    fn a_mute_during_the_verification_starts_it_again() {
        for name in BOTH {
            let mut panel = panel(name);
            panel.voice.set_mute(voice::Mute::Off);
            pass(&mut panel, STABLE - MARGIN);
            act(&mut panel, "switch 1");
            act(&mut panel, "switch 0");
            pass(&mut panel, STABLE - MARGIN);
            assert_eq!(control(&panel), "verifying");
            verified(&mut panel);
        }
    }

    #[test]
    fn a_fault_without_any_change_is_found_within_a_quarter_of_a_second() {
        on_both(|panel, _| {
            pass(panel, Duration::from_secs(20));
            assert_eq!(panel.voice.status().phase, "streaming");
            for step in 0..5 {
                act(panel, &format!("fail {step} 0"));
                pass(panel, Duration::from_millis(70));
            }
            act(panel, "fail 7 1000");
            pass(panel, Duration::from_millis(250));
            assert_eq!(panel.voice.status().phase, "aborting");
            let lit = colors(panel)
                .iter()
                .filter(|c| c.0 != 0 && c.1 != [0; 3])
                .count();
            assert!(lit <= 1, "{lit}");
            assert_eq!(published(panel).problem, Some(true));
            assert_eq!(published(panel).control.name(), "blocked");
        });
    }

    #[test]
    fn a_fault_after_the_listening_leaves_the_answer_but_blocks_the_next_start() {
        on_both(|panel, link| {
            act(panel, "take 3");
            event(link, STT_VAD_END);
            panel.step(clock());
            assert!(!panel.health.verified());
            pass(panel, STABLE);
            let status = panel.voice.status();
            assert_eq!((status.phase, status.notice), ("awaiting the end", false));
            event(link, RUN_END);
            panel.step(clock());
            assert_eq!(panel.voice.status().phase, "idle");
            assert_eq!(
                panel.voice.start(MAX_FRAMES),
                Err(voice::Refused::Signalling)
            );
        });
    }

    #[test]
    fn three_faults_block_until_ten_quiet_minutes_have_passed() {
        for name in BOTH {
            let mut panel = panel(name);
            panel.voice.set_mute(voice::Mute::Off);
            verified(&mut panel);
            for fault in 1..=3 {
                act(&mut panel, "fail 5 1");
                act(&mut panel, "tap volume-up");
                assert!(!panel.health.verified());
                if fault < 3 {
                    verified(&mut panel);
                }
            }
            pass(&mut panel, QUIET - MARGIN);
            assert_eq!(control(&panel), "blocked");
            assert!(!panel.voice.status().wake());
            pass(&mut panel, MARGIN * 2);
            assert_eq!(control(&panel), "ready");
        }
    }

    #[test]
    fn a_restart_does_not_shorten_the_ten_minutes_after_three_faults() {
        for name in BOTH {
            let directory = Directory::new();
            let mut panel = started(name, &directory).unwrap();
            verified(&mut panel);
            for number in 1..=3 {
                fault(&mut panel);
                if number < 3 {
                    verified(&mut panel);
                }
            }
            closed_for(&mut panel, QUIET / 2);
            for _ in 0..2 {
                drop(panel);
                panel = started(name, &directory).unwrap();
                closed_for(&mut panel, QUIET - MARGIN);
            }
            pass(&mut panel, MARGIN * 2);
            assert_eq!(control(&panel), "ready");
            drop(panel);
            panel = started(name, &directory).unwrap();
            assert_eq!(control(&panel), "verifying");
            assert!(!panel.voice.status().ready && dark(&panel));
            verified(&mut panel);
        }
    }

    #[test]
    fn faults_on_both_sides_of_a_restart_count_together() {
        for name in BOTH {
            let (directory, other) = (Directory::new(), Directory::new());
            let mut panel = started(name, &directory).unwrap();
            let mut apart = started(name, &other).unwrap();
            for _ in 0..2 {
                verified(&mut panel);
                fault(&mut panel);
                drop(panel);
                panel = started(name, &directory).unwrap();
                assert_eq!(control(&panel), "verifying");
            }
            verified(&mut panel);
            fault(&mut panel);
            assert!(panel.health.held());
            verified(&mut apart);
            assert!(started(name, &directory).is_err());
        }
    }

    #[test]
    fn a_storage_error_never_opens_the_microphone_early() {
        for name in BOTH {
            let directory = Directory::new();
            let mut panel = started(name, &directory).unwrap();
            verified(&mut panel);
            FULL.set(true);
            fault(&mut panel);
            closed_for(&mut panel, QUIET + MARGIN);
            FULL.set(false);
            closed_for(&mut panel, QUIET - MARGIN);
            pass(&mut panel, MARGIN * 2);
            assert_eq!(control(&panel), "ready");
            FULL.set(true);
            fault(&mut panel);
            drop(panel);
            assert!(started(name, &directory).is_err());
            FULL.set(false);
            let mut panel = started(name, &directory).unwrap();
            closed_for(&mut panel, QUIET - MARGIN);
            pass(&mut panel, MARGIN * 2);
            assert_eq!(control(&panel), "ready");
        }
    }

    #[test]
    fn a_verification_that_cannot_be_saved_is_none() {
        for name in BOTH {
            let directory = Directory::new();
            let mut panel = started(name, &directory).unwrap();
            FULL.set(true);
            pass(&mut panel, STABLE + MARGIN);
            assert!(!panel.health.verified());
            closed_for(&mut panel, STABLE * 2);
            FULL.set(false);
            closed_for(&mut panel, QUIET - MARGIN);
            pass(&mut panel, MARGIN * 2);
            assert_eq!(control(&panel), "ready");
        }
    }

    #[test]
    fn the_waiting_ring_changes_its_brightness_once_a_second_at_most() {
        on_both(|panel, link| {
            event(link, STT_VAD_END);
            panel.step(clock());
            let mut last = colors(panel);
            let mut changes = Vec::new();
            for _ in 0..500 {
                pass(panel, Duration::from_millis(20));
                let shown = colors(panel);
                if shown != last {
                    changes.push(clock());
                    last = shown;
                }
                let order = last[0].1;
                assert!(order.iter().all(|c| [0, 11, 20].contains(c)), "{order:?}");
            }
            assert!((8..=10).contains(&changes.len()), "{}", changes.len());
            for pair in changes.windows(2) {
                assert!(pair[1] - pair[0] >= PULSE - Duration::from_millis(25));
            }
        });
    }

    #[test]
    fn the_wake_word_is_off_unless_the_control_is_ready() {
        on_both(|panel, link| {
            event(link, RUN_END);
            panel.step(clock());
            let run = panel.voice.status().run;
            act(panel, "switch 1");
            act(panel, "wake");
            assert_eq!(panel.voice.status().run, run);
            act(panel, "switch 0");
            act(panel, "fail 5 1");
            act(panel, "tap volume-up");
            act(panel, "wake");
            assert_eq!(panel.voice.status().run, run);
            verified(panel);
            assert_eq!(panel.voice.status().run, run);
            act(panel, "wake");
            let status = panel.voice.status();
            assert_eq!((status.run, status.phase), (run + 1, "starting"));
        });
    }

    #[test]
    fn mute_comes_before_every_other_control_state() {
        on_both(|panel, _| {
            act(panel, "take 3");
            pass(panel, Duration::from_millis(250));
            assert_eq!(control(panel), "blocked");
            act(panel, "switch 1");
            assert_eq!(control(panel), "muted");
            act(panel, "unplug");
            assert_eq!(control(panel), "mute_unknown");
            assert_eq!(published(panel).problem, Some(true));
        });
    }

    #[test]
    fn a_ring_that_answers_too_slowly_is_not_verified() {
        let mut panel = panel(BOTH[0]);
        act(&mut panel, "slow 30");
        panel.voice.set_mute(voice::Mute::Off);
        panel.step(clock());
        assert_eq!(published(&panel).problem, Some(true));
        act(&mut panel, "slow 0");
        verified(&mut panel);
    }

    #[test]
    fn the_output_and_the_microphone_mute_are_independent() {
        on_both(|panel, _| {
            for muted in [true, false] {
                panel.output.set_muted(muted, "the API");
                panel.step(clock());
                let status = panel.voice.status();
                assert_eq!((status.mute, status.phase), (voice::Mute::Off, "streaming"));
            }
            panel.output.set_muted(true, "the API");
            act(panel, "switch 1");
            for mute in [voice::Mute::On, voice::Mute::Unknown] {
                panel.voice.set_mute(mute);
                for command in [
                    "output-mute on",
                    "output-mute off",
                    "output-mute toggle",
                    "output-mute toggle",
                    "tap volume-up",
                ] {
                    act(panel, command);
                    assert_ne!(panel.voice.status().mute, voice::Mute::Off, "{command}");
                    assert!(panel.voice.start(MAX_FRAMES).is_err() && dark(panel));
                }
                panel.output.change("the API", |_| Level {
                    percent: 100,
                    muted: false,
                });
                panel.step(clock());
                assert_ne!(panel.voice.status().mute, voice::Mute::Off);
                assert!(dark(panel));
            }
            assert!(!panel.output.level().muted);
            act(panel, "tap mute");
            act(panel, "switch 0");
            assert!(!panel.output.level().muted);
        });
    }

    #[test]
    fn a_remote_change_and_the_buttons_share_one_level_and_the_ring_shows_it() {
        for name in BOTH {
            let mut panel = panel(name);
            panel.voice.set_mute(voice::Mute::Off);
            act(&mut panel, "switch 0");
            verified(&mut panel);
            panel.output.set_percent(100, "the API");
            panel.step(clock());
            assert_eq!(colors(&panel), vec![(255, [20; 3]); 12]);
            act(&mut panel, "tap volume-down");
            assert_eq!(panel.output.level().percent, 95);
            act(&mut panel, "output-mute on");
            assert!(colors(&panel).iter().all(|c| c.1 == [0; 3]));
            act(&mut panel, "tap volume-down");
            let level = panel.output.level();
            assert_eq!((level.percent, level.muted), (90, true));
            act(&mut panel, "output-mute toggle");
            assert!(!panel.output.level().muted && !dark(&panel));
            panel.step(panel.volume_until.unwrap());
            assert!(dark(&panel));
        }
    }

    #[test]
    fn taking_the_ring_back_lights_nothing() {
        let ring = simulate::ring(Chip::Lp5036);
        let leds = SimulatedLeds::new(&ring);
        let mut indicator = Indicator::new(ring, leds, NonZeroU8::new(20).unwrap(), Order::Unknown);
        let ready = State {
            mute: Mute::Off,
            voice: scene::Voice::Ready,
            volume: None,
            dim: false,
        };
        indicator.show(&ready).unwrap();
        indicator.leds_mut().take_writes();
        let muted = State {
            mute: Mute::Unknown,
            ..ready
        };
        indicator.show(&muted).unwrap();
        let writes = indicator.leds_mut().take_writes();
        assert_eq!(writes.len(), 24);
        for (_, change) in writes {
            assert!(
                matches!(change, Change::Brightness(0) | Change::Intensity([0, 0, 0])),
                "{change}"
            );
        }
    }

    #[test]
    fn a_dead_panel_closes_the_voice() {
        let voice = Arc::new(Voice::synthetic());
        let mut panel = Panel::new(
            profile(BOTH[0]).unwrap(),
            Arc::clone(&voice),
            Arc::default(),
            Arc::default(),
            Health::default(),
            store(),
        )
        .unwrap();
        voice.set_mute(voice::Mute::Off);
        panel.step(clock());
        assert_eq!(voice.status().mute, voice::Mute::Off);
        drop(panel);
        assert_eq!(voice.status().mute, voice::Mute::Unknown);
    }

    #[test]
    fn an_unknown_phase_is_an_unknown_mute() {
        let mut status = Voice::synthetic().status();
        status.mute = voice::Mute::Off;
        assert_eq!(state(&status, None).mute, Mute::Off);
        status.phase = "something new";
        assert_eq!(state(&status, None).mute, Mute::Unknown);
    }

    #[test]
    fn the_console_is_split() {
        let (commands, queue) = channel();
        let mut input: &[u8] = b"start 5\npanel switch 1\npanel nonsense\nstop\npanel drop";
        let mut rest = String::new();
        BufReader::new(Split::new(&mut input, PREFIX, |words| {
            forward(&commands, words)
        }))
        .read_to_string(&mut rest)
        .unwrap();
        drop(commands);
        assert_eq!(rest, "start 5\nstop\n");
        let queue: Vec<_> = queue.into_iter().collect();
        assert!(matches!(
            queue[..],
            [Message::Command(Command::Switch(true))]
        ));
    }
}
