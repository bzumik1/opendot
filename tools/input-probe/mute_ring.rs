use std::{
    fs,
    io::{BufRead, BufReader, Lines},
    process::{ChildStdout, Command, Stdio},
};

use opendot_peripherals::ring::Chip;

fn leds(chip: Chip, index: usize) -> String {
    format!("/sys/class/leds/{}:ledmod_{index}", chip.name())
}

fn state(chip: Chip, lit: bool) -> (u8, &'static str) {
    match (chip, lit) {
        (Chip::Lp5036, false) => (0, "0 0 0"),
        (Chip::Lp5036, true) => (255, "0 255 0"),
        (Chip::Is31fl3246, false) => (255, "0 0 0"),
        (Chip::Is31fl3246, true) => (255, "255 0 0"),
    }
}

fn expect(lines: &mut Lines<BufReader<ChildStdout>>, expected: &str) {
    assert_eq!(lines.next().unwrap().unwrap(), expected);
}

fn inspect(chip: Chip, attempts: usize, lit: bool) {
    for index in 0..12 {
        let path = leds(chip, index);
        assert!(
            fs::canonicalize(&path)
                .unwrap()
                .starts_with(format!("/sys/devices/platform/{}", chip.driver()))
        );
        let applied = fs::read_to_string(format!("{path}/applied")).unwrap();
        let calls = if index == 5 { attempts } else { 0 };
        let (brightness, intensity) = state(chip, lit && index == 5);
        assert_eq!(applied, format!("{brightness} {intensity} {calls} 0\n"));
    }
}

fn paint(chip: Chip, lit: bool) {
    let path = leds(chip, 5);
    let (brightness, intensity) = state(chip, lit);
    fs::write(format!("{path}/multi_intensity"), intensity).unwrap();
    fs::write(format!("{path}/brightness"), brightness.to_string()).unwrap();
}

#[derive(PartialEq, Clone, Copy)]
enum Trial {
    Action,
    Unchanged,
    Red,
    RedPersist,
}

fn mute_tap(step: usize, level: bool, update: impl FnOnce()) {
    use super::{
        Action, Button, Evdev, Event, Inputs, Mute, PanelPolarity, Tree, buttons, events, send,
    };
    let info = buttons::discover(&Tree::new("/sys")).unwrap();
    let path = std::path::Path::new("/dev/input").join(&info.event);
    let mut observer = Inputs::new(
        Evdev::open(&path).unwrap(),
        &info,
        PanelPolarity::Unverified,
    )
    .unwrap();
    assert_eq!(observer.switch(), Some(!level));
    send("mute-down");
    send(if level { "mute" } else { "open" });
    update();
    let mut expected = vec![
        Event::Button(Button::Mute, Action::Press),
        Event::MuteSwitch(level),
    ];
    for _ in 0..=step {
        send("mute-repeat");
        expected.push(Event::Button(Button::Mute, Action::Repeat));
    }
    send("mute-up");
    expected.push(Event::Button(Button::Mute, Action::Release));
    events(&mut observer, &expected);
    assert_eq!(observer.switch(), Some(level));
    assert_eq!(observer.mute(), Mute::Unknown);
}

fn trial(chip: Chip, kind: Trial) {
    let change = kind == Trial::Red || kind == Trial::RedPersist;
    let initial = usize::from(change);
    super::send(if change { "mute" } else { "open" });
    let mut child = Command::new("/bench-ring")
        .current_dir("/")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    expect(
        &mut lines,
        &format!(
            "sample=0 switch={initial} chip={} sysfs_nonzero=0 sysfs_red_only=0",
            chip.name()
        ),
    );
    if kind == Trial::Action {
        super::send("down");
        super::send("up");
        assert!(lines.next().is_none());
        assert_eq!(child.wait().unwrap().code(), Some(1));
        return;
    }
    let mut was_red = false;
    for step in 0..2 {
        let level = (initial + step + 1) % 2;
        let lit = kind == Trial::RedPersist || (kind == Trial::Red && step == 0);
        mute_tap(step, level == 1, || {
            if lit != was_red {
                paint(chip, lit);
            }
        });
        was_red = lit;
        let red = usize::from(lit);
        expect(
            &mut lines,
            &format!(
                "sample={} switch={} chip={} sysfs_nonzero={red} sysfs_red_only={red}",
                step + 1,
                level,
                chip.name()
            ),
        );
    }
    let unrestored = usize::from(kind == Trial::RedPersist);
    expect(
        &mut lines,
        &format!(
            "complete sysfs_changed={} sysfs_unrestored={unrestored} polarity=unknown",
            usize::from(change)
        ),
    );
    assert!(lines.next().is_none());
    assert!(child.wait().unwrap().success());
}

pub fn run() {
    let [chip] = Chip::ALL
        .into_iter()
        .filter(|&c| std::path::Path::new(&leds(c, 0)).try_exists().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .expect("expected one ring");
    inspect(chip, 0, false);
    trial(chip, Trial::Action);
    inspect(chip, 0, false);
    trial(chip, Trial::Unchanged);
    inspect(chip, 0, false);
    trial(chip, Trial::Red);
    super::send("open");
    inspect(chip, 4, false);
    trial(chip, Trial::RedPersist);
    inspect(chip, 6, true);
    paint(chip, false);
    super::send("open");
    inspect(chip, 8, false);
    println!(
        "INPUT-RING chip={} taps=6 repeats=9 unchanged=1 changed=2 restored=1 unrestored=1 probe_writes=0 refused=1",
        chip.name()
    );
}
