use opendot_peripherals::{
    Error,
    files::Tree,
    input::{self, Action, Button, Event, Inputs, Polarity},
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

fn main() {
    let sys = Tree::new("/sys");
    let info = input::discover(&sys).unwrap();
    let path = Path::new("/dev/input").join(&info.event);
    let open = |polarity| Inputs::new(Evdev::open(&path).unwrap(), &info, polarity).unwrap();
    let mut panel = open(Polarity::SetIsMuted);
    let mut gate = open(Polarity::SetIsMuted);
    let mut unknown = open(Polarity::Unverified);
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
    send("down");
    send("up");
    send("mute");
    events(&mut panel, &[Event::Lost, Event::MuteSwitch(true)]);
    assert_eq!(panel.mute(), Mute::On);
    assert!(!panel.held(Button::Action));
    send("open");
    events(&mut gate, &[Event::Lost, Event::MuteSwitch(false)]);
    assert_eq!(gate.mute(), Mute::Off);
    events(&mut panel, &[Event::MuteSwitch(false)]);
    send("down");
    for reader in [&mut panel, &mut gate] {
        events(reader, &[pressed]);
        assert!(reader.held(Button::Action));
    }
    send("remove");
    for reader in [&mut panel, &mut gate, &mut unknown] {
        assert!(reader.device().wait(Duration::from_secs(1)).unwrap());
        assert!(matches!(reader.read(), Err(Error::Io(_, ref e)) if e.raw_os_error() == Some(19)));
        assert_eq!(reader.mute(), Mute::Unknown);
        assert!(!reader.held(Button::Action));
        assert!(matches!(reader.read(), Err(Error::Closed)));
    }
    assert!(matches!(input::discover(&sys), Err(Error::Absent(_))));
    println!("INPUT-PASS clients=3 overflow=2 removed=3");
}
