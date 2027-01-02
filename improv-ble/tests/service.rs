#![cfg(target_os = "linux")]

mod common;

use common::{
    contains, frame, millis,
    panel::{Panel, World},
    phone::{Phone, Seen},
    radio::{Air, FakeRadio},
    wifi,
};
use improv_ble::{
    notice::Notice::{self, *},
    service::{Host, Service},
};
use opendot_peripherals::{
    improv::{Settings, State, linux::Trial},
    input::Button,
};
use std::{
    cell::{Cell, RefCell},
    io::{self, ErrorKind},
    rc::Rc,
    time::Duration,
};

const SSID: &[u8] = b"new-network";
const SECRET: &[u8] = b"correct horse";
const WORKING: &[u8] = b"working profile";

#[derive(Clone, Copy)]
enum Outcome {
    Joins(Duration),
    Rejected(Duration),
    Unavailable,
    Unwritable,
    Hangs,
}

struct Network {
    world: Rc<World>,
    outcomes: RefCell<Vec<Outcome>>,
    stored: RefCell<Vec<u8>>,
    live: RefCell<Vec<u8>>,
    trials: Cell<usize>,
}

struct Attempted {
    network: Rc<Network>,
    outcome: Outcome,
    started: Duration,
    profile: Vec<u8>,
}

impl Network {
    fn start(self: &Rc<Self>, settings: Settings<'_>) -> io::Result<Attempted> {
        self.trials.set(self.trials.get() + 1);
        let outcome = self.outcomes.borrow_mut().remove(0);
        if matches!(outcome, Outcome::Unavailable) {
            return Err(ErrorKind::ResourceBusy.into());
        }
        let profile = [settings.ssid, b"/", settings.passphrase].concat();
        self.live.borrow_mut().clone_from(&profile);
        Ok(Attempted {
            network: self.clone(),
            outcome,
            started: self.world.now(),
            profile,
        })
    }
}

impl Trial for Attempted {
    fn ready(&mut self) -> io::Result<bool> {
        let elapsed = self.network.world.now() - self.started;
        assert_eq!(*self.network.stored.borrow(), WORKING);
        match self.outcome {
            Outcome::Joins(after) => Ok(elapsed >= after),
            Outcome::Unwritable => Ok(true),
            Outcome::Rejected(after) if elapsed >= after => Err(ErrorKind::TimedOut.into()),
            _ => Ok(false),
        }
    }

    fn persist(self) -> io::Result<()> {
        if matches!(self.outcome, Outcome::Unwritable) {
            return Err(ErrorKind::ReadOnlyFilesystem.into());
        }
        self.network.stored.borrow_mut().clone_from(&self.profile);
        Ok(())
    }
}

impl Drop for Attempted {
    fn drop(&mut self) {
        let stored = self.network.stored.borrow();
        self.network.live.borrow_mut().clone_from(&stored);
    }
}

struct Bench {
    world: Rc<World>,
    air: Rc<Air>,
    network: Rc<Network>,
    writable: Cell<bool>,
    check_takes: Cell<Duration>,
    notices: RefCell<Vec<(Duration, Notice)>>,
}

impl Bench {
    fn new() -> Self {
        let world = World::simulated();
        Self {
            network: Rc::new(Network {
                world: world.clone(),
                outcomes: RefCell::default(),
                stored: RefCell::new(WORKING.to_vec()),
                live: RefCell::new(WORKING.to_vec()),
                trials: Cell::default(),
            }),
            world,
            air: Rc::default(),
            writable: Cell::new(true),
            check_takes: Cell::default(),
            notices: RefCell::default(),
        }
    }

    fn phone(self, phone: Phone) -> Self {
        self.air.phones.borrow_mut().push_back(phone);
        self
    }

    fn network(self, outcomes: &[Outcome]) -> Self {
        self.network.outcomes.borrow_mut().extend(outcomes);
        self
    }

    fn open_at(&self, seconds: u64) {
        self.world.hold(at(seconds), at(5));
    }

    fn tap_at(&self, seconds: u64) {
        self.world.hold(at(seconds), millis(200));
    }

    fn try_run(&self, until: Duration) -> io::Result<()> {
        let world = self.world.clone();
        let clock = move || world.now();
        let stop = || self.world.now() >= until;
        let report = |notice: Notice| {
            let shown = format!("{notice} {notice:?}");
            assert!(!contains(shown.as_bytes(), SSID));
            assert!(!contains(shown.as_bytes(), SECRET));
            self.notices.borrow_mut().push((self.world.now(), notice));
        };
        let host = Host {
            clock: &clock,
            stop: &stop,
            report: &report,
        };
        let radio = FakeRadio(self.air.clone());
        let result = Service::new(Panel::gate(&self.world), radio, host).run(
            || {
                self.world.advance(self.check_takes.get());
                match self.writable.get() {
                    true => Ok(()),
                    false => Err(ErrorKind::ReadOnlyFilesystem.into()),
                }
            },
            |settings| self.network.start(settings),
        );
        assert!(!self.air.powered.get());
        assert_eq!(*self.network.live.borrow(), *self.network.stored.borrow());
        result
    }

    fn run(&self, seconds: u64) -> Vec<Notice> {
        self.try_run(at(seconds)).unwrap();
        self.notices.borrow().iter().map(|(_, n)| *n).collect()
    }

    fn time_of(&self, notice: Notice) -> Duration {
        let notices = self.notices.borrow();
        notices.iter().find(|(_, n)| *n == notice).unwrap().0
    }

    fn seen(&self) -> Vec<Seen> {
        self.air.done.borrow_mut().remove(0).seen
    }

    fn untouched(&self) {
        assert_eq!(*self.network.stored.borrow(), WORKING);
        assert_eq!(*self.network.live.borrow(), WORKING);
    }
}

fn at(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn near(actual: Duration, expected: Duration) {
    assert!(
        actual >= expected && actual - expected <= millis(120),
        "{actual:?} is not just after {expected:?}"
    );
}

fn credentials() -> Vec<u8> {
    wifi(SSID, SECRET)
}

#[test]
fn stays_off_without_a_long_action_press() {
    let bench = Bench::new();
    bench.tap_at(1);
    bench.world.hold(at(10), millis(4_999));
    bench.world.hold(at(20), millis(15_001));
    for button in [Button::VolumeUp, Button::VolumeDown] {
        let start = 40 + 10 * u64::from(button == Button::VolumeDown);
        bench.world.key(at(start), button, true);
        bench.world.key(at(start + 6), button, false);
    }
    bench.world.key(at(70), Button::Action, false);
    assert_eq!(bench.run(3_600), []);
    assert_eq!(bench.air.openings.get(), 0);
}

#[test]
fn window_opens_at_exactly_five_seconds_and_closes_after_five_minutes() {
    let bench = Bench::new();
    bench.open_at(1);
    assert_eq!(bench.run(400), [WindowOpened, WindowClosed]);
    near(bench.time_of(WindowOpened), at(6));
    near(bench.time_of(WindowClosed), at(306));
    assert_eq!(bench.air.openings.get(), 1);
}

#[test]
fn second_long_press_closes_and_a_third_opens_a_new_window() {
    let bench = Bench::new();
    bench.open_at(1);
    bench.open_at(20);
    bench.open_at(40);
    assert_eq!(
        bench.run(400),
        [WindowOpened, WindowClosed, WindowOpened, WindowClosed]
    );
    near(bench.time_of(WindowClosed), at(25));
    assert_eq!(bench.air.openings.get(), 2);
}

#[test]
fn success_saves_the_profile_reports_it_and_turns_the_radio_off() {
    for phone in [
        Phone::default().sends(State::Authorized, credentials()),
        Phone::default().prepares(State::Authorized, credentials()),
    ] {
        let bench = Bench::new().phone(phone).network(&[Outcome::Joins(at(3))]);
        bench.open_at(1);
        bench.tap_at(10);
        assert_eq!(
            bench.run(400),
            [WindowOpened, TrialStarted, ProfileSaved, WindowClosed]
        );
        near(bench.time_of(WindowClosed), millis(13_200));
        assert_eq!(
            bench.seen(),
            [
                Seen::State(2),
                Seen::State(3),
                Seen::State(4),
                Seen::Result(vec![1, 0, 1])
            ]
        );
        assert_eq!(
            *bench.network.stored.borrow(),
            [SSID, b"/", SECRET].concat()
        );
    }
}

#[test]
fn credentials_before_the_tap_are_refused_without_a_trial() {
    let bench =
        Bench::new().phone(Phone::default().sends(State::AuthorizationRequired, credentials()));
    bench.open_at(1);
    assert_eq!(bench.run(400), [WindowOpened, WindowClosed]);
    assert_eq!(bench.seen(), [Seen::Error(4)]);
    assert_eq!(bench.network.trials.get(), 0);
    bench.untouched();
}

#[test]
fn authorization_expires_after_sixty_seconds() {
    let bench = Bench::new().phone(
        Phone::default()
            .sends(State::Provisioning, credentials())
            .sends(State::AuthorizationRequired, credentials()),
    );
    bench.open_at(1);
    bench.tap_at(10);
    assert_eq!(bench.run(400), [WindowOpened, WindowClosed]);
    assert_eq!(bench.seen(), [Seen::State(2), Seen::State(1)]);
    assert_eq!(bench.network.trials.get(), 0);
}

#[test]
fn an_idle_client_hears_the_state_again_and_gains_no_time() {
    let bench = Bench::new().phone(Phone::default());
    bench.open_at(1);
    bench.tap_at(100);
    assert_eq!(bench.run(400), [WindowOpened, WindowClosed]);
    near(bench.time_of(WindowClosed), at(306));
    let phone = bench.air.done.borrow_mut().remove(0);
    assert_eq!(phone.seen, [Seen::State(2), Seen::State(1)]);
    assert_eq!(phone.repeats, 8);
}

#[test]
fn malformed_and_unknown_frames_keep_the_authorization_usable() {
    let mut bad = credentials();
    *bad.last_mut().unwrap() ^= 1;
    let phone = Phone::default()
        .sends(State::Authorized, bad)
        .sends(State::Authorized, frame(2, &[]))
        .sends(State::Authorized, frame(3, &[]))
        .sends(State::Authorized, credentials());
    let bench = Bench::new().phone(phone).network(&[Outcome::Joins(at(1))]);
    bench.open_at(1);
    bench.tap_at(10);
    assert_eq!(
        bench.run(400),
        [WindowOpened, TrialStarted, ProfileSaved, WindowClosed]
    );
    assert_eq!(
        bench.seen(),
        [
            Seen::State(2),
            Seen::Error(1),
            Seen::Error(2),
            Seen::Error(2),
            Seen::Error(0),
            Seen::State(3),
            Seen::State(4),
            Seen::Result(vec![1, 0, 1])
        ]
    );
}

#[test]
fn failed_trial_reports_unable_to_connect_and_allows_a_retry() {
    let bench = Bench::new()
        .phone(
            Phone::default()
                .sends(State::Authorized, wifi(SSID, b"wrong password"))
                .sends(State::Authorized, credentials()),
        )
        .network(&[Outcome::Rejected(at(8)), Outcome::Joins(at(2))]);
    bench.open_at(1);
    bench.tap_at(10);
    assert_eq!(
        bench.run(400),
        [
            WindowOpened,
            TrialStarted,
            TrialFailed(ErrorKind::TimedOut),
            TrialStarted,
            ProfileSaved,
            WindowClosed
        ]
    );
    assert_eq!(
        bench.seen()[..5],
        [
            Seen::State(2),
            Seen::State(3),
            Seen::Error(3),
            Seen::State(2),
            Seen::Error(0)
        ]
    );
}

#[test]
fn refused_unwritable_and_hanging_trials_leave_the_working_profile() {
    for (outcome, notice) in [
        (Outcome::Unavailable, TrialFailed(ErrorKind::ResourceBusy)),
        (
            Outcome::Unwritable,
            SaveFailed(ErrorKind::ReadOnlyFilesystem),
        ),
        (Outcome::Hangs, TrialCancelled),
    ] {
        let bench = Bench::new()
            .phone(Phone::default().sends(State::Authorized, credentials()))
            .network(&[outcome]);
        bench.open_at(1);
        bench.tap_at(10);
        assert_eq!(
            bench.run(400),
            [WindowOpened, TrialStarted, notice, WindowClosed]
        );
        assert_eq!(
            bench.seen()[..3],
            [Seen::State(2), Seen::State(3), Seen::Error(3)]
        );
        bench.untouched();
        if notice == TrialCancelled {
            near(bench.time_of(TrialCancelled), millis(55_200));
        }
    }
}

#[test]
fn long_press_during_a_trial_cancels_it_and_restores_wifi() {
    let bench = Bench::new()
        .phone(Phone::default().sends(State::Authorized, credentials()))
        .network(&[Outcome::Hangs]);
    bench.open_at(1);
    bench.tap_at(10);
    bench.open_at(20);
    assert_eq!(
        bench.run(400),
        [WindowOpened, TrialStarted, TrialCancelled, WindowClosed]
    );
    bench.untouched();
}

#[test]
fn termination_during_a_trial_cancels_it_and_restores_wifi() {
    let bench = Bench::new()
        .phone(Phone::default().sends(State::Authorized, credentials()))
        .network(&[Outcome::Hangs]);
    bench.open_at(1);
    bench.tap_at(10);
    assert_eq!(
        bench.run(20),
        [WindowOpened, TrialStarted, TrialCancelled, WindowClosed]
    );
    near(bench.time_of(WindowClosed), at(20));
    bench.untouched();
}

#[test]
fn lost_events_close_the_window_and_cancel_the_trial() {
    let bench = Bench::new()
        .phone(Phone::default().sends(State::Authorized, credentials()))
        .network(&[Outcome::Hangs]);
    bench.open_at(1);
    bench.tap_at(10);
    bench.world.overflow(at(20));
    assert_eq!(
        bench.run(400),
        [WindowOpened, TrialStarted, TrialCancelled, WindowClosed]
    );
    near(bench.time_of(WindowClosed), at(20));
    bench.untouched();
}

#[test]
fn mute_interrupts_the_gesture() {
    let bench = Bench::new();
    bench.world.key(at(1), Button::Action, true);
    bench.world.mute_switch(at(3), true);
    bench.world.key(at(7), Button::Action, false);
    assert_eq!(bench.run(400), []);
}

#[test]
fn stale_or_dropped_events_never_open_a_window() {
    let bench = Bench::new();
    bench.world.delay_delivery(millis(300));
    bench.open_at(1);
    assert_eq!(bench.run(100), []);
    let bench = Bench::new();
    bench.world.key(at(1), Button::Action, true);
    bench.world.overflow(at(3));
    bench.world.key(at(7), Button::Action, false);
    assert_eq!(bench.run(100), []);
}

#[test]
fn unavailable_store_or_radio_fails_the_window_and_the_next_one_works() {
    let bench = Bench::new();
    bench.writable.set(false);
    bench.open_at(1);
    assert_eq!(
        bench.run(20),
        [WindowOpened, WindowFailed(ErrorKind::ReadOnlyFilesystem)]
    );
    assert_eq!(bench.air.openings.get(), 0);
    let bench = Bench::new();
    bench.air.refuse.set(true);
    bench.open_at(1);
    assert_eq!(
        bench.run(20),
        [WindowOpened, WindowFailed(ErrorKind::NotFound)]
    );
    bench.air.refuse.set(false);
    bench.notices.borrow_mut().clear();
    bench.open_at(30);
    assert_eq!(bench.run(400), [WindowOpened, WindowClosed]);
}

#[test]
fn a_slow_check_or_a_stop_during_it_never_opens_the_radio() {
    for (latency, takes, until) in [(0, 300, 100_000), (200, 100, 100_000), (0, 100, 6_050)] {
        let bench = Bench::new();
        bench.world.delay_delivery(millis(latency));
        bench.check_takes.set(millis(takes));
        bench.open_at(1);
        bench.try_run(millis(until)).unwrap();
        let notices = bench.notices.borrow();
        let notices: Vec<_> = notices.iter().map(|(_, n)| *n).collect();
        assert_eq!(
            notices,
            [WindowOpened, WindowFailed(ErrorKind::PermissionDenied)]
        );
        assert_eq!(bench.air.openings.get(), 0);
    }
}

#[test]
fn a_failed_clock_ends_the_service() {
    let world = World::simulated();
    let host = Host {
        clock: &|| Duration::MAX,
        stop: &|| world.now() >= at(10),
        report: &|_| {},
    };
    let radio = FakeRadio(Rc::default());
    let result = Service::new(Panel::gate(&world), radio, host).run(
        || Ok(()),
        |_| Err::<Attempted, _>(ErrorKind::Unsupported.into()),
    );
    assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
}

#[test]
fn a_broken_link_closes_the_window() {
    let bench = Bench::new().phone(Phone::default());
    bench.air.drop_link.set(true);
    bench.open_at(1);
    assert_eq!(
        bench.run(400),
        [WindowOpened, WindowFailed(ErrorKind::ConnectionAborted)]
    );
    assert_eq!(bench.air.openings.get(), 1);
}
