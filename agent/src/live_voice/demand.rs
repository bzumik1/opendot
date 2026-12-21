mod channel;
use super::*;
use crate::voice::ActionPress;
pub(super) use channel::Channel;
use micprobe::mute::MuteReading;
use opendot_peripherals::improv::buttons::{Buttons, Decision};
use std::time::Duration;

const TICK: Duration = Duration::from_millis(20);
const LIMIT: Duration = Duration::from_secs(24);

struct Batch {
    decision: Decision,
    pressed: Option<Duration>,
    held: bool,
    clean: bool,
}

trait Panel {
    fn poll_keys(&mut self, wait: Duration) -> Result<Batch, String>;
}

impl Panel for Buttons {
    fn poll_keys(&mut self, wait: Duration) -> Result<Batch, String> {
        let (decision, pressed, clean) = self.poll_action(wait).map_err(|e| e.to_string())?;
        Ok(Batch {
            decision,
            pressed,
            clean,
            held: self.action_pending(),
        })
    }
}

trait Capture {
    fn idle(&mut self) -> Result<MuteReading, String>;
    fn start(&mut self, current: impl FnMut() -> bool) -> Result<bool, String>;
    fn next(&mut self) -> Result<State, String>;
    fn park(&mut self) -> Result<(), String>;
}

impl Capture for Ul9 {
    fn idle(&mut self) -> Result<MuteReading, String> {
        self.checked_idle().map_err(|e| format!("{e:?}"))
    }
    fn start(&mut self, current: impl FnMut() -> bool) -> Result<bool, String> {
        self.request(current).map_err(|e| format!("{e:?}"))
    }
    fn next(&mut self) -> Result<State, String> {
        if self.suspended() {
            return Err("unexpected suspended capture".into());
        }
        self.period().map_err(|e| format!("{e:?}"))
    }
    fn park(&mut self) -> Result<(), String> {
        Ul9::park(self).map_err(|e| format!("{e:?}"))
    }
}

fn now() -> Result<Duration, String> {
    Kernel
        .monotonic_ns()
        .map(Duration::from_nanos)
        .map_err(|e| e.to_string())
}

struct Pending {
    press: ActionPress,
    until: Instant,
}

impl Pending {
    fn valid(&self, voice: &Voice) -> bool {
        voice.current_request(&self.press) && Instant::now() < self.until
    }
}

#[derive(Default)]
struct Controller<'a> {
    channel: Option<&'a mut Channel>,
    finishing: bool,
    finished: bool,
    previous: Option<(Duration, ActionPress)>,
    held: Option<ActionPress>,
    pending: Option<Pending>,
    active: bool,
    clean: bool,
}

impl Controller<'_> {
    fn reset(&mut self, voice: &Voice, capture: &mut impl Capture) -> Result<(), String> {
        if self.channel.is_some() {
            return Err("Action cancelled".into());
        }
        self.previous = None;
        self.held = None;
        self.pending = None;
        self.active = false;
        voice.retire_input();
        capture.park()
    }

    fn tick(
        &mut self,
        voice: &Voice,
        capture: &mut impl Capture,
        keys: &mut impl Panel,
    ) -> Result<(), String> {
        let result = (|| {
            if let Some(channel) = self.channel.as_ref() {
                channel.check()?;
                if self.finishing {
                    if !keys.poll_keys(TICK)?.quiet() || capture.idle()? != MuteReading::Unmuted {
                        return Err("Action cancelled".into());
                    }
                    channel.check()?;
                    self.finished = voice.completed()?;
                    return Ok(());
                }
            }
            self.advance(voice, capture, keys)?;
            if let Some(channel) = self.channel.as_deref_mut() {
                channel.check()?;
                if self.active && !channel.ready {
                    voice.notify_running(|| channel.speak())?;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.pending = None;
            self.active = false;
            self.previous = None;
            self.held = None;
            voice.retire_input();
            capture.park()?;
            return Err(error);
        }
        Ok(())
    }

    fn retire(&mut self, voice: &Voice, capture: &mut impl Capture) -> Result<(), String> {
        if let Some(channel) = self.channel.as_ref() {
            if !self.active || !channel.ready {
                return Err("Assist stopped before audio".into());
            }
            self.finishing = true;
            voice.retire_input();
            capture.park()?;
            self.finished = voice.completed()?;
            return Ok(());
        }
        self.reset(voice, capture)
    }

    fn advance(
        &mut self,
        voice: &Voice,
        capture: &mut impl Capture,
        keys: &mut impl Panel,
    ) -> Result<(), String> {
        let idle = !self.active && self.pending.is_none();
        let press = voice.action_press();
        let before = now()?;
        let polled = Instant::now();
        let batch = keys.poll_keys(if idle { TICK } else { Duration::ZERO })?;
        let checked = !idle || capture.idle()? == MuteReading::Unmuted;
        let clean = checked && batch.clean && batch.decision != Decision::Window;
        if self.clean != clean {
            self.clean = clean;
            voice.set_switch(if clean { Mute::Off } else { Mute::Unknown });
        }
        if !clean {
            self.held = None;
            self.previous = None;
            if !idle {
                self.reset(voice, capture)?;
            }
            return Ok(());
        }
        if idle {
            let previous = self.previous.take();
            if voice.current_request(&press) {
                self.previous = Some((before, press));
            }
            if let Some(at) = batch.pressed {
                self.held = previous
                    .filter(|(since, _)| at > *since)
                    .map(|(_, press)| press);
            }
            if batch.held {
                return Ok(());
            }
            let Some(press) = self.held.take() else {
                return Ok(());
            };
            if batch.decision != Decision::Assist || !voice.current_request(&press) {
                return Ok(());
            }
            let pending = Pending {
                press,
                until: Instant::now() + LIMIT,
            };
            let check = keys.poll_keys(Duration::ZERO)?;
            let age = Duration::from_nanos(micprobe::cpld::MAX_AGE_NS);
            if let Some(channel) = self.channel.as_deref_mut() {
                if !check.quiet() || capture.idle()? != MuteReading::Unmuted {
                    return Err("Action cancelled".into());
                }
                voice.with_request(&pending.press, || {
                    if polled.elapsed() >= age {
                        return Err("Action expired".into());
                    }
                    channel.request()
                })?;
                loop {
                    let granted = channel.granted()?;
                    let checked = Instant::now();
                    if !keys.poll_keys(Duration::ZERO)?.quiet() || !pending.valid(voice) {
                        return Err("Action cancelled".into());
                    }
                    if granted {
                        if !capture.start(|| {
                            keys.poll_keys(Duration::ZERO).is_ok_and(|b| b.quiet())
                                && pending.valid(voice)
                                && checked.elapsed() < age
                                && channel.check().is_ok()
                        })? {
                            return Err("Action expired".into());
                        }
                        channel.opened();
                        break;
                    }
                    if capture.idle()? != MuteReading::Unmuted {
                        return Err("Action muted".into());
                    }
                }
            } else {
                if !check.quiet() {
                    return self.reset(voice, capture);
                }
                let mut panel_error = None;
                let started = capture.start(|| match keys.poll_keys(Duration::ZERO) {
                    Ok(batch) => batch.quiet() && pending.valid(voice) && polled.elapsed() < age,
                    Err(error) => {
                        panel_error = Some(error);
                        false
                    }
                });
                if let Some(error) = panel_error {
                    return Err(error);
                }
                if !started? {
                    return self.reset(voice, capture);
                }
            }
            self.pending = Some(pending);
            self.previous = None;
        } else if !batch.quiet() {
            return self.reset(voice, capture);
        }
        if !self.wanted(voice) {
            return self.retire(voice, capture);
        }
        let state = capture.next()?;
        if let Some(channel) = self.channel.as_ref() {
            channel.check()?;
        }
        match state {
            State::Open => {
                if let Some(request) = self.pending.take() {
                    if !keys.poll_keys(Duration::ZERO)?.quiet()
                        || !request.valid(voice)
                        || voice
                            .qualify(&request.press, request.until, self.channel.is_some())
                            .is_err()
                    {
                        return self.reset(voice, capture);
                    }
                    self.active = true;
                }
                voice.captured();
            }
            State::Rearming if self.active && !self.wanted(voice) => {
                return self.retire(voice, capture);
            }
            State::Rearming
            | State::Closed(Reason::Gate(Closed::Settling | Closed::RateUnqualified))
                if !self.active => {}
            State::Closed(Reason::Gate(
                Closed::Muted | Closed::HardwareUnconfirmed | Closed::Unknown | Closed::SuspectCut,
            )) => return self.reset(voice, capture),
            State::Rearming
            | State::Closed(Reason::Gate(Closed::Settling | Closed::RateUnqualified)) => {
                return self.reset(voice, capture);
            }
            _ => return Err("UL9 demand gate failed".into()),
        }
        if !self.wanted(voice) {
            self.retire(voice, capture)?;
        }
        Ok(())
    }

    fn wanted(&self, voice: &Voice) -> bool {
        if self.active {
            voice.needs_audio()
        } else {
            self.pending.as_ref().is_some_and(|p| p.valid(voice))
        }
    }
}

impl Batch {
    fn quiet(&self) -> bool {
        self.clean && !self.held && self.pressed.is_none() && self.decision == Decision::Idle
    }
}

pub(super) fn run(
    voice: &Voice,
    capture: &mut Ul9,
    keys: &mut Buttons,
    channel: Option<&mut Channel>,
) -> Result<(), String> {
    let mut controller = Controller {
        channel,
        ..Default::default()
    };
    while voice.closing().is_none() {
        controller.tick(voice, capture, keys)?;
        if controller.finished {
            return Ok(());
        }
    }
    controller.reset(voice, capture)
}

#[cfg(test)]
pub(super) mod tests {
    mod period;
    pub(in crate::live_voice) fn e2e(
        mut config: Config,
        addr: SocketAddr,
        channel: &mut Channel,
    ) -> Result<(), String> {
        use crate::{
            api::tests::NoiseClient,
            voice::{
                RESPONSE_FINISHED,
                tests::{accept, audio, subscribe},
            },
        };
        use std::fs;
        assert_eq!(
            std::env::args().collect::<Vec<_>>(),
            [
                "./opendot-agent-ul9",
                "serve-ul9",
                "127.0.0.1:1234",
                "02:00:00:00:00:01",
                "./api.key",
                "--button-only",
                "tlv320adc5140",
                "0",
                "/dev/input/event0",
                "/sys/bus/i2c/devices/3-0008",
                "--action-once-fd3",
                "--name",
                "dot-5",
            ]
        );
        assert_eq!(addr, "127.0.0.1:1234".parse().unwrap());
        let case = fs::read_to_string("case").unwrap();
        let rejected = case == "reject";
        let voice = Arc::new(Voice::synthetic());
        config.enable_voice(Arc::clone(&voice))?;
        let server = Server::bind(addr, config)?;
        thread::spawn(move || server.run());
        let mut client = NoiseClient::connect(addr);
        let key = fs::read_to_string("api.key").unwrap();
        let hello = client
            .handshake(key.split_whitespace().nth(1).unwrap())
            .unwrap();
        assert_eq!(hello, b"\x01dot-5\x00020000000001\x00");
        client.send(1, &[]);
        client.expect(2);
        subscribe(&mut client, 4);
        let mut control = Controller {
            channel: Some(channel),
            ..Default::default()
        };
        let mut input = Fake {
            state: Some(State::Open),
            ..Default::default()
        };
        prime(&mut control, &voice, &mut input);
        control.tick(&voice, &mut input, &mut VecDeque::from([Key::Tap]))?;
        assert!(control.active && !control.channel.as_ref().unwrap().ready);
        fs::write("opened", "").unwrap();
        if rejected {
            client.expect(RUN_REQUEST);
            control.tick(&voice, &mut input, &mut VecDeque::new())?;
            assert!(!control.channel.as_ref().unwrap().ready);
            client.send(RUN_RESPONSE as u16, &[16, 1]);
        } else {
            accept(&mut client);
            assert!(!audio(&client.expect(AUDIO)).unwrap().is_empty());
            control.tick(&voice, &mut input, &mut VecDeque::new())?;
            assert!(control.channel.as_ref().unwrap().ready);
        }
        if case == "disconnect" {
            drop(client);
        } else if !rejected {
            client.send(EVENT_RESPONSE as u16, &[8, 12]);
            while !control.finishing {
                control.tick(&voice, &mut input, &mut VecDeque::new())?;
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!((input.opens, input.closes), (1, 1));
            assert!(!control.finished);
            for event in [7, 8, 2] {
                client.send(EVENT_RESPONSE as u16, &[8, event]);
            }
            loop {
                let (kind, _) = client.receive().unwrap();
                if kind == RESPONSE_FINISHED {
                    break;
                }
                assert_eq!(kind, AUDIO);
            }
            control.tick(&voice, &mut input, &mut VecDeque::new())?;
            assert!(control.finished);
            voice.close();
            voice.wait_supervised(|| channel.check())?;
            fs::write("proof", "drained").unwrap();
            return Ok(());
        }
        loop {
            if let Err(error) = control.tick(&voice, &mut input, &mut VecDeque::new()) {
                assert_eq!((input.opens, input.closes), (1, 1));
                assert_eq!(control.channel.as_ref().unwrap().ready, !rejected);
                assert_eq!(
                    error,
                    if rejected {
                        "Assist stopped before audio"
                    } else {
                        "Assist client lost"
                    }
                );
                voice.close();
                assert!(voice.wait_supervised(|| channel.check()).is_err());
                fs::write("proof", if rejected { "rejected" } else { "lost" }).unwrap();
                return Err(error);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    use super::*;
    use crate::voice::{
        AUDIO, EVENT_RESPONSE, Outlet, RUN_REQUEST, RUN_RESPONSE, SUBSCRIBE_REQUEST, Timing,
    };
    use std::{collections::VecDeque, io};

    #[derive(Clone, Copy)]
    enum Key {
        Idle,
        Down,
        Up,
        Tap,
        Lost,
        Long,
        Stale,
        Error,
    }

    impl Panel for VecDeque<Key> {
        fn poll_keys(&mut self, _: Duration) -> Result<Batch, String> {
            let key = self.pop_front().unwrap_or(Key::Idle);
            if matches!(key, Key::Error) {
                return Err("panel".into());
            }
            Ok(Batch {
                pressed: match key {
                    Key::Down | Key::Tap => Some(now()?),
                    Key::Stale => Some(Duration::ZERO),
                    _ => None,
                },
                decision: match key {
                    Key::Tap | Key::Up | Key::Stale => Decision::Assist,
                    Key::Long => Decision::Window,
                    _ => Decision::Idle,
                },
                held: matches!(key, Key::Down),
                clean: !matches!(key, Key::Lost),
            })
        }
    }

    #[derive(Default)]
    struct Fake {
        opens: usize,
        closes: usize,
        muted: bool,
        deny: bool,
        fail: bool,
        state: Option<State>,
    }
    impl Capture for Fake {
        fn idle(&mut self) -> Result<MuteReading, String> {
            assert_eq!(self.opens, self.closes);
            Ok(if self.muted {
                MuteReading::Muted
            } else {
                MuteReading::Unmuted
            })
        }
        fn start(&mut self, current: impl FnMut() -> bool) -> Result<bool, String> {
            let mut current = current;
            if self.deny || !current() || !current() || !current() {
                return Ok(false);
            }
            self.opens += 1;
            Ok(true)
        }
        fn next(&mut self) -> Result<State, String> {
            assert_eq!(self.opens, self.closes + 1);
            if self.fail {
                return Err("period".into());
            }
            Ok(self
                .state
                .unwrap_or(State::Closed(Reason::Gate(Closed::Settling))))
        }
        fn park(&mut self) -> Result<(), String> {
            if self.opens > self.closes {
                self.closes += 1;
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct Rig {
        control: Controller<'static>,
        input: Fake,
    }

    impl Rig {
        fn tick(&mut self, voice: &Voice, key: Key) {
            self.control
                .tick(voice, &mut self.input, &mut VecDeque::from([key]))
                .unwrap();
        }
        fn settle(&mut self, voice: &Voice) {
            for _ in 0..4 {
                self.tick(voice, Key::Idle);
            }
            assert_eq!(self.input.opens, self.input.closes);
        }
        fn request(&mut self, voice: &Voice) {
            self.settle(voice);
            self.tick(voice, Key::Down);
            self.tick(voice, Key::Up);
            assert_eq!(self.input.opens, self.input.closes + 1);
            assert_eq!(voice.status().mute, Mute::Unknown);
            assert_eq!(voice.status().run, 0);
        }
    }

    #[derive(Default)]
    struct Wire(Vec<u32>);
    impl Outlet for Wire {
        fn writable(&self) -> io::Result<bool> {
            Ok(true)
        }
        fn send(&mut self, kind: u32, _: &[u8]) -> io::Result<()> {
            self.0.push(kind);
            Ok(())
        }
        fn send_first(&mut self, kind: u32, data: &[u8]) -> io::Result<()> {
            self.send(kind, data)
        }
    }

    #[test]
    fn first_tap_waits_for_open_and_retires_before_the_result() {
        let voice = Voice::synthetic();
        let link = voice.attach().unwrap();
        let mut rig = Rig::default();
        rig.settle(&voice);
        rig.tick(&voice, Key::Tap);
        assert_eq!(rig.input.opens, 0);
        link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
        rig.request(&voice);
        let mut wire = Wire::default();
        voice.step(link.id, &mut wire).unwrap();
        assert!(wire.0.is_empty());
        rig.input.state = Some(State::Open);
        rig.tick(&voice, Key::Idle);
        voice.step(link.id, &mut wire).unwrap();
        assert_eq!(wire.0, [RUN_REQUEST]);
        link.receive(RUN_RESPONSE, &[]).unwrap();
        voice.step(link.id, &mut wire).unwrap();
        assert!(wire.0.contains(&AUDIO));
        link.receive(EVENT_RESPONSE, &[8, 12]).unwrap();
        rig.settle(&voice);
        assert_eq!(voice.status().phase, "awaiting the end");
        assert_eq!(voice.status().mute, Mute::Unknown);
        link.receive(EVENT_RESPONSE, &[8, 2]).unwrap();
        rig.settle(&voice);
        assert_eq!(voice.status().phase, "idle");
        assert_eq!(rig.input.opens, 1);
    }

    #[test]
    fn stale_or_interrupted_gestures_never_open() {
        let voice = Voice::synthetic();
        let link = voice.attach().unwrap();
        let subscribe = || link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
        subscribe();
        let mut rig = Rig::default();
        for case in 0..7 {
            rig.settle(&voice);
            rig.tick(&voice, Key::Down);
            match case {
                0 => {
                    rig.input.muted = true;
                    rig.tick(&voice, Key::Idle);
                    rig.input.muted = false;
                }
                1 => {
                    link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                    subscribe();
                }
                2 => rig.tick(&voice, Key::Long),
                3 => rig.tick(&voice, Key::Lost),
                4 => voice.stop(),
                5 => rig.input.deny = true,
                _ => {}
            }
            rig.tick(&voice, if case == 6 { Key::Stale } else { Key::Up });
            rig.input.deny = false;
            assert_eq!(rig.input.opens, 0);
        }
        rig.settle(&voice);
        rig.control
            .tick(
                &voice,
                &mut rig.input,
                &mut VecDeque::from([Key::Tap, Key::Lost]),
            )
            .unwrap();
        assert_eq!(rig.input.opens, 0);
    }

    #[test]
    fn ordinary_setup_checks_the_panel_before_open_and_start() {
        for at in [3, 4] {
            for event in [Key::Down, Key::Lost, Key::Error] {
                let voice = Voice::synthetic();
                let link = voice.attach().unwrap();
                link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
                let mut rig = Rig::default();
                rig.settle(&voice);
                let mut keys =
                    VecDeque::from([Key::Tap, Key::Idle, Key::Idle, Key::Idle, Key::Idle]);
                keys[at] = event;
                let result = rig.control.tick(&voice, &mut rig.input, &mut keys);
                assert_eq!(result.is_err(), matches!(event, Key::Error));
                assert_eq!(rig.input.opens, 0);
                assert!(rig.control.pending.is_none());
            }
        }
    }

    #[test]
    fn cancelled_qualification_never_restarts() {
        for case in 0..9 {
            let voice = Voice::synthetic();
            let link = voice.attach().unwrap();
            link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
            let mut rig = Rig::default();
            rig.request(&voice);
            rig.input.state = Some(State::Open);
            match case {
                0 => voice.stop(),
                1 => {
                    link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                    link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
                }
                2 => rig.control.pending.as_mut().unwrap().until = Instant::now(),
                3 => rig.input.state = Some(State::Closed(Reason::Gate(Closed::Muted))),
                4 => rig.tick(&voice, Key::Down),
                5 => rig.tick(&voice, Key::Lost),
                6 => rig.tick(&voice, Key::Long),
                7 => drop(link),
                _ => rig
                    .control
                    .tick(
                        &voice,
                        &mut rig.input,
                        &mut VecDeque::from([Key::Idle, Key::Lost]),
                    )
                    .unwrap(),
            }
            rig.settle(&voice);
            assert_eq!((rig.input.opens, voice.status().run), (1, 0));
        }
    }

    #[test]
    fn active_capture_stops_without_a_phantom_restart() {
        for case in 0..5 {
            let voice = Voice::synthetic();
            let link = voice.attach().unwrap();
            link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
            let mut rig = Rig::default();
            rig.request(&voice);
            rig.input.state = Some(State::Open);
            rig.tick(&voice, Key::Idle);
            assert!(voice.needs_audio());
            match case {
                0 => drop(link),
                1 => voice.stop(),
                2 => rig.tick(&voice, Key::Down),
                3 => rig.tick(&voice, Key::Lost),
                _ => rig.input.state = Some(State::Closed(Reason::Gate(Closed::Muted))),
            }
            rig.settle(&voice);
            assert_eq!(rig.input.opens, 1);
            assert!(!voice.needs_audio());
        }
    }

    #[test]
    fn failures_retire_once_and_leave_no_request() {
        for case in 0..3 {
            let voice = Voice::synthetic();
            let link = voice.attach().unwrap();
            link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
            let mut rig = Rig::default();
            rig.request(&voice);
            rig.input.fail = case == 0;
            rig.input.state = Some(State::Closed(Reason::Gate(Closed::PartialCut)));
            let key = if case == 1 { Key::Error } else { Key::Idle };
            assert!(
                rig.control
                    .tick(&voice, &mut rig.input, &mut VecDeque::from([key]))
                    .is_err()
            );
            assert_eq!(rig.input.closes, 1);
            assert!(rig.control.pending.is_none());
            assert_eq!(voice.status().run, 0);
        }
    }

    #[test]
    fn stale_source_at_acceptance_aborts_without_audio() {
        let voice = Voice::with_source(Timing::default(), Box::new(|_| None));
        let link = voice.attach().unwrap();
        link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
        let mut rig = Rig::default();
        rig.request(&voice);
        rig.input.state = Some(State::Open);
        rig.tick(&voice, Key::Idle);
        let mut wire = Wire::default();
        voice.step(link.id, &mut wire).unwrap();
        assert_eq!(wire.0, [RUN_REQUEST]);
        link.receive(RUN_RESPONSE, &[]).unwrap();
        rig.settle(&voice);
        voice.step(link.id, &mut wire).unwrap();
        assert!(!wire.0.contains(&AUDIO));
        assert_eq!(voice.status().run, 1);
        assert_eq!(voice.status().mute, Mute::Unknown);
    }
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    fn pair() -> (OwnedFd, OwnedFd) {
        let mut fds = [-1; 2];
        unsafe {
            assert_eq!(
                libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, fds.as_mut_ptr()),
                0
            );
            (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
        }
    }

    fn validate(fd: &OwnedFd) -> Channel {
        Channel::validate(fd.as_raw_fd(), unsafe { libc::getpid() }).unwrap()
    }

    fn packet(peer: &OwnedFd, byte: u8) {
        let mut p = libc::pollfd {
            fd: peer.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let mut buf = [0u8; 2];
        unsafe {
            assert_eq!(libc::poll(&raw mut p, 1, 3000), 1);
            assert_eq!(
                libc::recv(p.fd, buf.as_mut_ptr().cast(), 2, libc::MSG_DONTWAIT),
                1
            );
        }
        assert_eq!(buf[0], byte);
    }

    fn send(peer: &OwnedFd, bytes: &[u8]) {
        unsafe {
            assert_eq!(
                libc::send(
                    peer.as_raw_fd(),
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    libc::MSG_NOSIGNAL
                ),
                bytes.len() as isize
            );
        }
    }

    #[test]
    fn channel_rejects_wrong_peer_stream_early_extra_truncated_ancillary_and_eof() {
        let (stream, _other) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(Channel::validate(stream.as_raw_fd(), unsafe { libc::getpid() }).is_err());
        for case in 0..7 {
            let (fd, peer) = pair();
            assert!(Channel::validate(fd.as_raw_fd(), unsafe { libc::getpid() + 1 }).is_err());
            if case == 0 {
                send(&peer, b"R");
                assert!(Channel::validate(fd.as_raw_fd(), unsafe { libc::getpid() }).is_err());
                continue;
            }
            let mut channel = validate(&fd);
            unsafe {
                assert_ne!(
                    libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) & libc::FD_CLOEXEC,
                    0
                );
                assert_ne!(
                    libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) & libc::O_NONBLOCK,
                    0
                );
            }
            channel.request().unwrap();
            assert!(channel.request().is_err());
            packet(&peer, b'A');
            match case {
                1 => send(&peer, b"RR"),
                2 => send(&peer, b"X"),
                3 => {
                    send(&peer, b"R");
                    send(&peer, b"R");
                }
                4 => drop(peer),
                5 => send(&peer, b""),
                _ => {
                    let enabled = 1i32;
                    unsafe {
                        assert_eq!(
                            libc::setsockopt(
                                fd.as_raw_fd(),
                                libc::SOL_SOCKET,
                                libc::SO_PASSCRED,
                                (&raw const enabled).cast(),
                                4
                            ),
                            0
                        );
                    }
                    send(&peer, b"R");
                }
            }
            assert!(channel.granted().is_err());
        }
    }

    fn prime(control: &mut Controller<'_>, voice: &Voice, input: &mut Fake) {
        for _ in 0..4 {
            control.tick(voice, input, &mut VecDeque::new()).unwrap();
        }
    }

    #[test]
    fn grant_wait_rechecks_panel_subscription_hardware_and_deadline() {
        for case in 0..5 {
            let (fd, peer) = pair();
            let mut channel = validate(&fd);
            let mut control = Controller {
                channel: Some(&mut channel),
                ..Default::default()
            };
            let voice = Voice::synthetic();
            let link = voice.attach().unwrap();
            let mut input = Fake::default();
            prime(&mut control, &voice, &mut input);
            control
                .tick(&voice, &mut input, &mut VecDeque::from([Key::Tap]))
                .unwrap();
            link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
            prime(&mut control, &voice, &mut input);
            control
                .tick(&voice, &mut input, &mut VecDeque::from([Key::Stale]))
                .unwrap();
            let mut keys = VecDeque::from([Key::Tap, Key::Idle]);
            if case == 0 {
                keys.push_back(Key::Down);
            }
            input.deny = case == 1;
            let start = Instant::now();
            thread::scope(|s| {
                s.spawn(|| {
                    packet(&peer, b'A');
                    if case == 2 {
                        link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                    }
                    if case == 1 || case == 2 {
                        send(&peer, b"R");
                    }
                    if case == 3 {
                        voice.close();
                    }
                });
                assert!(control.tick(&voice, &mut input, &mut keys).is_err());
            });
            if case == 4 {
                assert!(start.elapsed() >= Duration::from_secs(2));
            } else {
                assert!(start.elapsed() < Duration::from_secs(1));
            }
            assert_eq!(input.opens, 0);
        }
    }

    #[test]
    fn supervised_one_run_requires_audio_normal_end_and_flushed_answer() {
        for case in 0..17 {
            let (fd, peer) = pair();
            let mut channel = validate(&fd);
            let mut control = Controller {
                channel: Some(&mut channel),
                ..Default::default()
            };
            let voice = Voice::synthetic();
            let link = voice.attach().unwrap();
            link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
            let mut input = Fake::default();
            prime(&mut control, &voice, &mut input);
            thread::scope(|s| {
                s.spawn(|| {
                    packet(&peer, b'A');
                    thread::sleep(Duration::from_millis(25));
                    send(&peer, b"R");
                });
                control
                    .tick(&voice, &mut input, &mut VecDeque::from([Key::Tap]))
                    .unwrap();
            });
            assert_eq!(input.opens, 1);
            let mut keys = VecDeque::new();
            if case == 0 {
                control.pending.as_mut().unwrap().until = Instant::now();
            }
            if case == 1 {
                send(&peer, b"R");
            }
            input.state = Some(State::Open);
            let qualified = control.tick(&voice, &mut input, &mut keys);
            if case < 2 {
                assert!(qualified.is_err());
                assert_eq!(input.closes, 1);
                continue;
            }
            qualified.unwrap();
            let mut wire = Wire::default();
            voice.step(link.id, &mut wire).unwrap();
            assert_eq!(wire.0, [RUN_REQUEST]);
            control.tick(&voice, &mut input, &mut keys).unwrap();
            assert!(!control.channel.as_ref().unwrap().ready);
            if case == 13 {
                link.receive(RUN_RESPONSE, &[16, 1]).unwrap();
                assert!(control.tick(&voice, &mut input, &mut keys).is_err());
                assert!(!control.channel.as_ref().unwrap().ready);
                assert_eq!(input.closes, 1);
                continue;
            }
            link.receive(RUN_RESPONSE, &[]).unwrap();
            control.tick(&voice, &mut input, &mut keys).unwrap();
            packet(&peer, b'S');
            if case != 2 {
                voice.step(link.id, &mut wire).unwrap();
                assert!(wire.0.contains(&AUDIO));
            }
            if case >= 14 {
                input.state = Some(match case {
                    14 => State::Rearming,
                    15 => State::Closed(Reason::Gate(Closed::Muted)),
                    _ => State::Closed(Reason::Clock),
                });
                assert!(control.tick(&voice, &mut input, &mut keys).is_err());
                assert_eq!(input.closes, 1);
                assert!(!control.finishing);
                continue;
            }
            if case == 3 {
                voice.stop();
            }
            if case == 4 {
                link.receive(EVENT_RESPONSE, &[8, 0]).unwrap();
            }
            if case == 5 {
                drop(link);
                assert!(control.tick(&voice, &mut input, &mut keys).is_err());
                assert_eq!(input.closes, 1);
                continue;
            }
            if case <= 4 {
                link.receive(EVENT_RESPONSE, &[8, 2]).unwrap();
                assert!(control.tick(&voice, &mut input, &mut keys).is_err());
                assert_eq!(input.closes, 1);
                continue;
            }
            link.receive(EVENT_RESPONSE, &[8, 12]).unwrap();
            control.tick(&voice, &mut input, &mut keys).unwrap();
            assert_eq!(input.closes, 1);
            assert!(!control.finished);
            if case == 6 {
                drop(link);
                assert!(control.tick(&voice, &mut input, &mut keys).is_err());
                continue;
            }
            link.receive(EVENT_RESPONSE, &[8, 7]).unwrap();
            if case >= 8 {
                link.receive(EVENT_RESPONSE, &[8, 8]).unwrap();
            }
            link.receive(EVENT_RESPONSE, &[8, 2]).unwrap();
            if case == 7 {
                assert!(control.tick(&voice, &mut input, &mut keys).is_err());
                continue;
            }
            control.tick(&voice, &mut input, &mut keys).unwrap();
            assert!(!control.finished);
            voice.step(link.id, &mut wire).unwrap();
            assert_eq!(wire.0.last(), Some(&crate::voice::RESPONSE_FINISHED));
            control.tick(&voice, &mut input, &mut keys).unwrap();
            assert!(control.finished);
            if case == 12 {
                link.receive(SUBSCRIBE_REQUEST, &[]).unwrap();
                link.receive(SUBSCRIBE_REQUEST, &[8, 1, 16, 4]).unwrap();
                assert!(voice.completed().is_err());
                continue;
            }
            voice.close();
            if case == 9 {
                drop(link);
                assert!(voice.wait_supervised(|| channel.check()).is_err());
                continue;
            }
            voice.flushed(link.id);
            if case == 10 {
                send(&peer, b"X");
                drop(link);
                assert!(voice.wait_supervised(|| channel.check()).is_err());
                continue;
            }
            if case == 11 {
                drop(link);
                assert!(voice.wait_supervised(|| Err("signal".into())).is_err());
                continue;
            }
            drop(link);
            voice.wait_supervised(|| channel.check()).unwrap();
            assert_eq!((input.opens, input.closes), (1, 1));
            let mut byte = 0u8;
            assert_eq!(
                unsafe {
                    libc::recv(
                        peer.as_raw_fd(),
                        (&raw mut byte).cast(),
                        1,
                        libc::MSG_DONTWAIT,
                    )
                },
                -1
            );
        }
    }

    #[test]
    fn encrypted_client_receives_final_message_after_input_is_parked() {
        use crate::{
            api::tests::{noise_config, start},
            voice::{
                RESPONSE_FINISHED,
                tests::{accept, connect, subscribe},
            },
        };
        let voice = Arc::new(Voice::synthetic());
        let mut config = noise_config();
        config.enable_voice(Arc::clone(&voice)).unwrap();
        let mut client = connect(start(config));
        subscribe(&mut client, 4);
        let (fd, peer) = pair();
        let mut channel = validate(&fd);
        let mut control = Controller {
            channel: Some(&mut channel),
            ..Default::default()
        };
        let mut input = Fake {
            state: Some(State::Open),
            ..Default::default()
        };
        prime(&mut control, &voice, &mut input);
        thread::scope(|s| {
            s.spawn(|| {
                packet(&peer, b'A');
                send(&peer, b"R");
            });
            control
                .tick(&voice, &mut input, &mut VecDeque::from([Key::Tap]))
                .unwrap();
        });
        assert!(!control.channel.as_ref().unwrap().ready);
        accept(&mut client);
        client.expect(AUDIO);
        control
            .tick(&voice, &mut input, &mut VecDeque::new())
            .unwrap();
        packet(&peer, b'S');
        client.send(EVENT_RESPONSE as u16, &[8, 12]);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !control.finishing {
            assert!(Instant::now() < deadline);
            control
                .tick(&voice, &mut input, &mut VecDeque::new())
                .unwrap();
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!((input.opens, input.closes), (1, 1));
        assert!(!control.finished);
        for event in [7, 8, 2] {
            client.send(EVENT_RESPONSE as u16, &[8, event]);
        }
        loop {
            let (kind, _) = client.receive().unwrap();
            if kind == RESPONSE_FINISHED {
                break;
            }
            assert_eq!(kind, AUDIO);
        }
        control
            .tick(&voice, &mut input, &mut VecDeque::new())
            .unwrap();
        assert!(control.finished);
        voice.close();
        voice.wait_supervised(|| channel.check()).unwrap();
    }
}
