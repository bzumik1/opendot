use crate::{
    Console,
    voice::{self, MAX_FRAMES, Voice},
};
use opendot_peripherals::{
    indicator::{Indicator, Outcome},
    input::{Action, Button, Event, Inputs, Polarity},
    ring::{Chip, ModuleState},
    scene::{self, Mute, Order, State, Volume},
    simulate::{self, SimulatedInput, SimulatedLeds},
};
use std::{
    io::{self, BufRead, BufReader, Read},
    num::NonZeroU8,
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

pub const PROFILES: &str = "simulated-lp5036:CEILING or simulated-is31fl3246:CEILING, then :set-is-muted or :set-is-unmuted";
const COMMANDS: &str = "panel press|repeat|release|tap volume-up|volume-down|action|mute, panel switch 0|1, panel drop, panel report, panel unplug, panel plug, panel fail MODULE TIMES, panel take MODULE, panel give MODULE, panel status";
const PREFIX: &str = "panel";
const MAX_LINE: u64 = 64;
const SIMULATED_VOLUME: u8 = 50;
const VOLUME_SHOWN: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_millis(100);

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
    Status,
}

enum Message {
    Voice,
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
    let voice = scene::Voice::from_phase(status.phase, capture);
    let mute = match status.mute {
        _ if voice.is_none() => Mute::Unknown,
        voice::Mute::Unknown => Mute::Unknown,
        voice::Mute::On => Mute::On,
        voice::Mute::Off => Mute::Off,
    };
    State {
        mute,
        voice: voice.unwrap_or_default(),
        volume,
    }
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
        (_, Some(_)) => "volume",
        (scene::Voice::Waiting, None) => "waiting",
        (scene::Voice::Idle, None) => "idle",
    }
}

pub struct Panel {
    voice: Arc<Voice>,
    profile: Profile,
    input: SimulatedInput,
    inputs: Option<Inputs<SimulatedInput>>,
    indicator: Indicator<SimulatedLeds>,
    volume: Volume,
    volume_until: Option<Instant>,
    closings: u64,
    shown: Option<State>,
    lit: bool,
    retry: Option<Instant>,
    messages: Receiver<Message>,
    sender: Sender<Message>,
}

impl Panel {
    pub fn new(profile: Profile, voice: Arc<Voice>) -> Result<Panel, String> {
        voice.set_switch(voice::Mute::Unknown);
        let (sender, messages) = channel();
        let observer = sender.clone();
        if !voice.observe(move || {
            let _ = observer.send(Message::Voice);
        }) {
            return Err("the voice satellite already has an observer".into());
        }
        let ring = simulate::ring(profile.chip);
        let leds = SimulatedLeds::new(&ring);
        Ok(Panel {
            closings: voice.status().closings,
            voice,
            profile,
            input: SimulatedInput::default(),
            inputs: None,
            indicator: Indicator::new(ring, leds, profile.ceiling, Order::Unknown),
            volume: Volume::new(SIMULATED_VOLUME).ok_or("invalid simulated volume")?,
            volume_until: None,
            shown: None,
            lit: false,
            retry: None,
            messages,
            sender,
        })
    }

    pub fn run(mut self, console: Console) -> Result<Console, String> {
        let commands = self.sender.clone();
        let profile = self.profile;
        thread::Builder::new()
            .name("panel".into())
            .spawn(move || {
                let mut wait = self.step(Instant::now());
                while let Some(message) = self.next(wait) {
                    if let Some(Message::Command(command)) = message {
                        self.act(command);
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
            console(&mut BufReader::new(Split { input, commands }));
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
            Command::Fail(module, times) => {
                let module = self.module(module);
                self.indicator.leds_mut().fail_writes(&module, times);
            }
            Command::Take(module) | Command::Give(module) => {
                let taken = matches!(command, Command::Take(_));
                let name = self.module(module);
                let state = ModuleState {
                    brightness: 255,
                    intensity: [if taken { 7 } else { 0 }; 3],
                };
                self.indicator.leds_mut().set(&name, state);
            }
            Command::Status => {
                self.step(Instant::now());
                let status = self.voice.status();
                eprintln!(
                    "panel: {}, volume {} %, switch {}, voice mute {} {}, peak {}",
                    if self.lit { "lit" } else { "released" },
                    self.volume.percent(),
                    self.inputs
                        .as_ref()
                        .and_then(Inputs::switch)
                        .map_or("unknown", |set| if set { "1" } else { "0" }),
                    mute_name(state(&status, None).mute),
                    status.phase,
                    self.indicator.leds().peak()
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
        if status.mute != voice::Mute::Off || self.volume_until.is_some_and(|until| now >= until) {
            self.volume_until = None;
        }
        let volume = self.volume_until.map(|_| self.volume);
        self.show(state(&status, volume), now);
        [reopen, self.volume_until, self.retry]
            .into_iter()
            .flatten()
            .min()
    }

    fn show(&mut self, state: State, now: Instant) {
        if self.shown == Some(state) {
            if self.retry.is_some_and(|at| now >= at) {
                self.release(now);
            }
            return;
        }
        self.shown = Some(state);
        match self.indicator.show(&state) {
            Ok(Outcome::Released) => self.released(),
            Ok(Outcome::Shown) => {
                self.lit = true;
                self.retry = None;
                let writes = self.indicator.leds_mut().take_writes().len();
                if writes > 0 {
                    eprintln!(
                        "panel: ring {} {}, {writes} writes",
                        scene_name(&state),
                        self.modules()
                    );
                }
            }
            Err(e) => {
                eprintln!("panel: ring not shown, {e}");
                self.voice.discard("the ring cannot show it");
                self.release(now);
            }
        }
    }

    fn release(&mut self, now: Instant) {
        match self.indicator.release() {
            Ok(()) => self.released(),
            Err(e) => {
                self.retry = Some(now + RETRY);
                eprintln!("panel: ring not released, {e}");
            }
        }
    }

    fn released(&mut self) {
        self.retry = None;
        self.lit = false;
        let writes = self.indicator.leds_mut().take_writes().len();
        if writes > 0 {
            eprintln!("panel: ring released {}, {writes} writes", self.modules());
        }
    }

    fn modules(&self) -> String {
        let mut groups: Vec<(String, usize)> = Vec::new();
        for module in 0..opendot_peripherals::ring::MODULES {
            let state = opendot_peripherals::indicator::Leds::state(
                self.indicator.leds(),
                &self.module(module),
            )
            .map_or_else(|e| e.to_string(), |state| state.to_string());
            match groups.last_mut() {
                Some((last, count)) if *last == state => *count += 1,
                _ => groups.push((state, 1)),
            }
        }
        groups
            .iter()
            .map(|(state, count)| format!("{count} modules {state}"))
            .collect::<Vec<_>>()
            .join(", ")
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
                    self.voice.set_switch(voice_mute(inputs.mute()));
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
            match inputs.read() {
                Ok(events) => {
                    let mute = inputs.mute();
                    self.apply(&events, known, mute, now);
                }
                Err(e) => {
                    self.voice.set_switch(voice::Mute::Unknown);
                    self.inputs = None;
                    eprintln!("panel: input closed, {e}; the mute state is unknown");
                    return Some(now + RETRY);
                }
            }
        }
        None
    }

    fn apply(&mut self, events: &[Event], known: bool, mute: Mute, now: Instant) {
        let lost = events.contains(&Event::Lost);
        let switched = events.iter().any(|e| matches!(e, Event::MuteSwitch(_)));
        if lost {
            eprintln!("panel: events lost, the mute state is unknown until the next report");
            self.voice.set_switch(voice::Mute::Unknown);
        } else if switched && mute == Mute::Off {
            self.voice.set_switch(voice::Mute::On);
        }
        self.voice.set_switch(voice_mute(mute));
        for event in events {
            if let Some(volume) = self.volume.after(*event) {
                self.volume = volume;
                self.volume_until = Some(now + VOLUME_SHOWN);
                eprintln!("panel: simulated volume {} %", volume.percent());
            }
            match event {
                Event::Button(Button::Action, Action::Press) if !known || lost => {
                    eprintln!("panel: action ignored, events were lost");
                }
                Event::Button(Button::Action, Action::Press) => self.action(),
                Event::MuteSwitch(set) => {
                    eprintln!("panel: switch {}, mute {}", u8::from(*set), mute_name(mute));
                }
                _ => {}
            }
        }
    }

    fn action(&self) {
        if self.voice.status().phase != "idle" {
            self.voice.stop();
            eprintln!("panel: action stops the run");
            return;
        }
        match self.voice.start(MAX_FRAMES) {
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

struct Split<'a> {
    input: &'a mut dyn BufRead,
    commands: Sender<Message>,
}

impl Read for Split<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut line = Vec::new();
            let most = MAX_LINE.min(buf.len() as u64);
            (&mut *self.input).take(most).read_until(b'\n', &mut line)?;
            let text = String::from_utf8_lossy(&line);
            let words: Vec<_> = text.split_whitespace().collect();
            let Some((&PREFIX, words)) = words.split_first() else {
                buf[..line.len()].copy_from_slice(&line);
                return Ok(line.len());
            };
            if line.last() != Some(&b'\n') {
                return Ok(0);
            }
            match parse(words) {
                Some(command) => {
                    if self.commands.send(Message::Command(command)).is_err() {
                        return Ok(0);
                    }
                }
                None => eprintln!("panel: refused, use {COMMANDS}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        proto::Message as Payload,
        voice::{EVENT_RESPONSE, Link, Outlet, RUN_RESPONSE, SUBSCRIBE_REQUEST, Timing},
    };
    use opendot_peripherals::indicator::{Change, Leds};
    use std::sync::Mutex;

    const BOTH: [&str; 2] = [
        "simulated-lp5036:20:set-is-muted",
        "simulated-is31fl3246:20:set-is-muted",
    ];
    const STT_VAD_END: u64 = 12;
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
        let mut panel = Panel::new(profile(name).unwrap(), Arc::new(Voice::synthetic())).unwrap();
        panel.step(Instant::now());
        panel
    }

    fn act(panel: &mut Panel, command: &str) {
        let words: Vec<_> = command.split_whitespace().collect();
        panel.act(parse(&words).unwrap());
        panel.step(Instant::now());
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

    fn streaming(name: &str, run: impl Fn(&mut Panel, &Link)) {
        let voice = Arc::new(Voice::with_source(
            Timing::default(),
            Box::new(|frames| Some(Box::new(voice::Synthetic::new(frames)))),
        ));
        let mut panel = Panel::new(profile(name).unwrap(), Arc::clone(&voice)).unwrap();
        voice.set_mute(voice::Mute::Off);
        panel.step(Instant::now());
        let link = voice.attach().unwrap();
        subscribe(&link);
        act(&mut panel, "tap action");
        assert_eq!(voice.status().phase, "starting");
        voice.step(link.id, &mut Open).unwrap();
        link.receive(RUN_RESPONSE, &[]).unwrap();
        panel.step(Instant::now());
        assert_eq!(voice.status().phase, "streaming");
        assert_eq!(colors(&panel), vec![(255, [0, 0, 20]); 12]);
        run(&mut panel, &link);
    }

    fn on_both(run: impl Fn(&mut Panel, &Link)) {
        for name in BOTH {
            streaming(name, &run);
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
                panel.step(Instant::now());
                assert_eq!(colors(panel), vec![(255, waiting); 12]);
                event(link, RUN_END);
                panel.step(Instant::now());
                assert!(dark(panel));
                assert_eq!(panel.indicator.leds().peak(), 20);
            });
        }
    }

    struct Scripted(Arc<Mutex<voice::Capture>>);

    impl voice::AudioSource for Scripted {
        fn read(&mut self, _: &mut [u8; voice::FRAME_BYTES]) -> voice::Supply {
            voice::Supply::Pending
        }

        fn capture(&self) -> voice::Capture {
            *self.0.lock().unwrap()
        }
    }

    fn waiting_for_audio(name: &str, run: impl Fn(&mut Panel, &Link, &Mutex<voice::Capture>)) {
        let capture = Arc::new(Mutex::new(voice::Capture::Waiting));
        let source = Arc::clone(&capture);
        let voice = Arc::new(Voice::with_source(
            Timing::default(),
            Box::new(move |_| Some(Box::new(Scripted(Arc::clone(&source))))),
        ));
        let mut panel = Panel::new(profile(name).unwrap(), Arc::clone(&voice)).unwrap();
        voice.set_mute(voice::Mute::Off);
        panel.step(Instant::now());
        let link = voice.attach().unwrap();
        subscribe(&link);
        act(&mut panel, "tap action");
        voice.step(link.id, &mut Open).unwrap();
        panel.step(Instant::now());
        assert_eq!(voice.status().phase, "requested");
        assert!(dark(&panel));
        run(&mut panel, &link, &capture);
    }

    #[test]
    fn ready_to_speak_is_shown_only_while_audio_is_captured() {
        for (name, waiting) in BOTH.into_iter().zip([[20, 0, 20], [0, 20, 20]]) {
            waiting_for_audio(name, |panel, link, capture| {
                link.receive(RUN_RESPONSE, &[]).unwrap();
                panel.step(Instant::now());
                assert_eq!(panel.voice.status().phase, "streaming");
                assert!(dark(panel));
                for (now, color) in [
                    (voice::Capture::Running, [0, 0, 20]),
                    (voice::Capture::Over, waiting),
                ] {
                    *capture.lock().unwrap() = now;
                    panel.voice.captured();
                    panel.step(Instant::now());
                    assert_eq!(colors(panel), vec![(255, color); 12]);
                }
                *capture.lock().unwrap() = voice::Capture::Lost;
                panel.voice.captured();
                panel.step(Instant::now());
                assert_eq!(panel.voice.status().phase, "aborting");
                assert!(dark(panel));
            });
        }
    }

    #[test]
    fn a_ring_that_cannot_show_ready_ends_the_run() {
        for name in BOTH {
            for command in ["fail 5 1", "take 5"] {
                waiting_for_audio(name, |panel, link, capture| {
                    act(panel, command);
                    *capture.lock().unwrap() = voice::Capture::Running;
                    panel.voice.captured();
                    panel.step(Instant::now());
                    let status = panel.voice.status();
                    assert_eq!((status.phase, status.sent), ("aborting", 0), "{command}");
                    assert_eq!(status.capture, voice::Capture::Waiting);
                    link.receive(RUN_RESPONSE, &[]).unwrap();
                    panel.voice.step(link.id, &mut Open).unwrap();
                    assert_eq!(panel.voice.status().sent, 0);
                    assert!(colors(panel).iter().all(|m| m.1 != [0, 0, 20]));
                });
            }
        }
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
            assert_eq!(panel.volume.percent(), 55);
        });
    }

    #[test]
    fn a_closed_gate_releases_the_ring_whatever_the_switch_says() {
        for mute in [voice::Mute::On, voice::Mute::Unknown] {
            on_both(|panel, _| {
                panel.voice.set_mute(mute);
                panel.step(Instant::now());
                assert!(dark(panel));
                act(panel, "switch 0");
                assert_eq!(panel.voice.status().mute, mute);
                act(panel, "tap volume-up");
                assert!(dark(panel));
            });
        }
    }

    #[test]
    fn a_short_mute_is_not_missed() {
        on_both(|panel, _| {
            act(panel, "tap volume-up");
            panel.input.switch(true);
            panel.input.switch(false);
            panel.step(Instant::now());
            let status = panel.voice.status();
            assert_eq!((status.mute, status.phase), (voice::Mute::Off, "aborting"));
            assert!(dark(panel) && panel.volume_until.is_none());
        });
        on_both(|panel, _| {
            act(panel, "tap volume-up");
            panel.voice.set_mute(voice::Mute::Unknown);
            panel.voice.set_mute(voice::Mute::Off);
            panel.step(Instant::now());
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
            panel.step(Instant::now());
            assert_eq!(panel.voice.status().phase, "idle");
            panel.release(Instant::now());
            assert!(panel.retry.is_none(), "the failing write was not used up");
            assert!(dark(panel));
        });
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
            panel.step(Instant::now());
            let run = panel.voice.status().run;
            panel.input.lose_events();
            panel.input.button(Button::Action, Action::Press);
            panel.step(Instant::now());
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
            panel.step(Instant::now());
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
            assert!(panel.step(Instant::now()).is_some());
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
        act(&mut panel, "tap volume-down");
        assert_eq!(panel.volume.percent(), 45);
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
            panel.step(Instant::now());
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
            while let Some(at) = panel.retry {
                assert_eq!(panel.step(at), panel.retry);
                retries += 1;
            }
            assert!((1..=4).contains(&retries), "{retries}");
            assert!(dark(panel));
        });
    }

    #[test]
    fn a_ring_in_use_is_left_alone() {
        on_both(|panel, link| {
            act(panel, "take 3");
            event(link, STT_VAD_END);
            panel.step(Instant::now());
            let modules = colors(panel);
            assert_eq!(modules[3], (255, [7; 3]));
            assert!(modules.iter().all(|m| *m == modules[3] || m.1 == [0; 3]));
            act(panel, "switch 1");
            assert_eq!(colors(panel)[3], (255, [7; 3]));
        });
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
        let mut panel = Panel::new(profile(BOTH[0]).unwrap(), Arc::clone(&voice)).unwrap();
        voice.set_mute(voice::Mute::Off);
        panel.step(Instant::now());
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
        BufReader::new(Split {
            input: &mut input,
            commands,
        })
        .read_to_string(&mut rest)
        .unwrap();
        assert_eq!(rest, "start 5\nstop\n");
        let queue: Vec<_> = queue.into_iter().collect();
        assert!(matches!(
            queue[..],
            [Message::Command(Command::Switch(true))]
        ));
    }
}
