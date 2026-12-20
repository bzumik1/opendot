mod edges;
#[path = "../../voice-input/src/input.rs"]
pub mod input;
mod mute_ring;
#[path = "../../voice-input/src/period.rs"]
pub mod period;
#[path = "../../voice-input/src/simulation.rs"]
pub mod simulation;
#[path = "../../voice-input/src/tap.rs"]
pub mod tap;
mod voice;
pub use input::{Captured, Input, SimulatedSwitch, State};
pub use micprobe::mute_sensor::Polarity;
pub use tap::Tap;
pub type Clock = std::sync::Arc<dyn Fn() -> u64 + Send + Sync>;

use opendot_peripherals::{
    Error,
    files::Tree,
    improv::{Session, State as ImprovState},
    input::{self as buttons, Action, Button, Event, Inputs, Polarity as PanelPolarity},
    kernel::Evdev,
    scene::Mute,
};
use std::{fs, path::Path, time::Duration};

fn send(command: &str) {
    fs::write("/sys/devices/key-lab/command", command).unwrap();
}

fn events(client: &mut Inputs<Evdev>, expected: &[Event]) {
    assert!(client.device().wait(Duration::from_secs(1)).unwrap());
    assert_eq!(client.read().unwrap(), expected);
    assert!(!client.device().wait(Duration::ZERO).unwrap());
}

fn gestures(path: &Path, info: &buttons::InputInfo) {
    use opendot_peripherals::improv::buttons::{Buttons, Decision};
    let mut owner = Buttons::open(path, info, PanelPolarity::SetIsMuted).unwrap();
    let mut keys =
        Inputs::new_monotonic(Evdev::open(path).unwrap(), info, PanelPolarity::SetIsMuted).unwrap();
    let mut session = Session::default();
    let mut tap = |hold: Duration, assist: bool, state: Option<ImprovState>| {
        send("down");
        if hold.as_secs() > 0 {
            assert_eq!(owner.poll(Duration::ZERO).unwrap(), Decision::Idle);
        }
        std::thread::sleep(hold);
        send("up");
        if state != Some(ImprovState::Authorized) {
            let expected = if assist {
                Decision::Assist
            } else {
                Decision::Window
            };
            assert_eq!(owner.poll(Duration::ZERO).unwrap(), expected);
        }
        let batch = keys.read_timed().unwrap();
        let &[(start, press), (end, release)] = batch.as_slice() else {
            panic!("expected both Action edges in one read");
        };
        assert_eq!(press, Event::Button(Button::Action, Action::Press));
        assert_eq!(release, Event::Button(Button::Action, Action::Release));
        assert!(end - start >= hold);
        assert!(!session.route(start, press));
        assert_eq!(session.route(end, release), assist);
        assert_eq!(session.poll(end), state);
    };
    tap(Duration::from_millis(20), true, None);
    tap(
        Duration::from_millis(5100),
        false,
        Some(ImprovState::AuthorizationRequired),
    );
    tap(
        Duration::from_millis(20),
        false,
        Some(ImprovState::Authorized),
    );
    send("flood");
    send("down");
    let lost = keys.read_timed().unwrap();
    assert!(matches!(lost.as_slice(), [(_, Event::Lost)]));
    assert!(!session.route(lost[0].0, lost[0].1));
    assert!(keys.held(Button::Action));
    send("up");
    let release = keys.read_timed().unwrap();
    assert!(matches!(
        release.as_slice(),
        [(_, Event::Button(Button::Action, Action::Release))]
    ));
    assert!(!session.route(release[0].0, release[0].1));
    assert_eq!(session.poll(release[0].0), None);
    assert!(Buttons::open(path, info, PanelPolarity::Unverified).is_err());
    drop(owner);
    let mut fresh = Buttons::open(path, info, PanelPolarity::SetIsMuted).unwrap();
    send("down");
    send("up");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Idle);
    send("mute-down");
    send("mute-up");
    send("down");
    send("up");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Idle);
    send("down");
    send("up");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Idle);
    send("mute");
    send("open");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Idle);
    send("down");
    send("up");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Assist);
    send("mute-down");
    send("flood");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Idle);
    send("mute-up");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Idle);
    send("down");
    send("up");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Idle);
    send("mute");
    send("open");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Idle);
    send("down");
    send("up");
    assert_eq!(fresh.poll(Duration::ZERO).unwrap(), Decision::Assist);
    println!(
        "INPUT-OWNER assist=1 window=1 stale=refused missing_switch=refused hidden=refused recovered=2"
    );
    println!("INPUT-TIME queued=3 assist=1 opened=1 authorized=1 lost=1 replay=0");
}

fn main() {
    let sys = Tree::new("/sys");
    let info = buttons::discover(&sys).unwrap();
    let node = fs::canonicalize(Path::new("/sys/class/input").join(&info.event)).unwrap();
    assert!(node.starts_with("/sys/devices/key-lab"));
    let path = Path::new("/dev/input").join(&info.event);
    gestures(&path, &info);
    mute_ring::run();
    edges::run(&path);
    let open = |polarity| Inputs::new(Evdev::open(&path).unwrap(), &info, polarity).unwrap();
    let mut panel = open(PanelPolarity::SetIsMuted);
    let mut gate = open(PanelPolarity::SetIsMuted);
    let mut unknown = open(PanelPolarity::Unverified);
    for reader in [&panel, &gate] {
        assert_eq!(reader.mute(), Mute::Off);
    }
    send("mute");
    events(&mut gate, &[Event::MuteSwitch(true)]);
    events(&mut unknown, &[Event::MuteSwitch(true)]);
    assert_eq!(unknown.mute(), Mute::Unknown);
    assert_eq!(gate.mute(), Mute::On);
    events(&mut panel, &[Event::MuteSwitch(true)]);
    send("open");
    send("down");
    send("up");
    let pressed = Event::Button(Button::Action, Action::Press);
    let released = Event::Button(Button::Action, Action::Release);
    for reader in [&mut panel, &mut gate] {
        events(reader, &[Event::MuteSwitch(false), pressed, released]);
        assert_eq!(reader.mute(), Mute::Off);
    }
    send("flood");
    send("mute-down");
    send("mute-up");
    send("down");
    send("up");
    send("mute");
    events(&mut panel, &[Event::Lost, Event::MuteSwitch(true)]);
    assert_eq!(panel.mute(), Mute::On);
    assert!(!panel.held(Button::Action));
    assert!(!panel.held(Button::Mute));
    assert!(panel.mute_press_seen());
    send("open");
    events(&mut gate, &[Event::Lost, Event::MuteSwitch(false)]);
    assert_eq!(gate.mute(), Mute::Off);
    assert!(!gate.held(Button::Mute));
    assert!(gate.mute_press_seen());
    events(&mut panel, &[Event::MuteSwitch(false)]);
    assert!(!panel.mute_press_seen());
    println!("INPUT-LOSS mute_press=2 released=2 next_read_clear=1");
    send("down");
    for reader in [&mut panel, &mut gate] {
        events(reader, &[pressed]);
        assert!(reader.held(Button::Action));
    }
    voice::run(&path);
    for reader in [&mut panel, &mut gate, &mut unknown] {
        assert!(reader.device().wait(Duration::from_secs(1)).unwrap());
        assert!(matches!(reader.read(), Err(Error::Io(_, ref e)) if e.raw_os_error() == Some(19)));
        assert_eq!(reader.mute(), Mute::Unknown);
        assert!(!reader.held(Button::Action));
        assert!(matches!(reader.read(), Err(Error::Closed)));
    }
    assert!(matches!(buttons::discover(&sys), Err(Error::Absent(_))));
    println!("INPUT-PASS clients=3 overflow=2 removed=3");
}
