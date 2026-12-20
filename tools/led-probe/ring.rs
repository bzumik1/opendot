use opendot_peripherals::{
    indicator::{Change, Indicator, Leds, Outcome},
    ring::{Chip, MODULES, ModuleState, Ring},
    scene::{Mute, Order, State, Voice},
    simulate,
    sysfs_ring::PanelRing,
};
use std::{
    fs, io,
    num::NonZeroU8,
    os::unix::process::parent_id,
    path::{Path, PathBuf},
};

struct Lab;

fn path(module: &str, attribute: &str) -> String {
    format!("/sys/class/leds/lab-{module}/{attribute}")
}

fn values<const N: usize>(module: &str, attribute: &str) -> io::Result<[u32; N]> {
    fs::read_to_string(path(module, attribute))?
        .split_whitespace()
        .map(|s| s.parse().map_err(io::Error::other))
        .collect::<io::Result<Vec<_>>>()?
        .try_into()
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

impl Leds for Lab {
    fn state(&self, module: &str) -> io::Result<ModuleState> {
        Ok(ModuleState {
            brightness: values::<1>(module, "brightness")?[0],
            intensity: values(module, "multi_intensity")?,
        })
    }

    fn write(&mut self, module: &str, change: Change) -> io::Result<()> {
        fs::write(path(module, change.attribute()), change.to_string())
    }
}

fn applied(module: &str) -> (ModuleState, u32, u32) {
    let [brightness, a, b, c, attempts, failures] = values(module, "applied").unwrap();
    (
        ModuleState {
            brightness,
            intensity: [a, b, c],
        },
        attempts,
        failures,
    )
}

fn run(chip: Chip) {
    let ring = simulate::ring(chip);
    let channels = match chip {
        Chip::Lp5036 => [20, 0, 20],
        Chip::Is31fl3246 => [0, 20, 20],
    };
    let lit = ModuleState {
        brightness: 255,
        intensity: channels,
    };
    let scene = State {
        mute: Mute::Off,
        voice: Voice::Waiting,
        ..Default::default()
    };
    let mut indicator = Indicator::new(
        ring.clone(),
        Lab,
        NonZeroU8::new(20).unwrap(),
        Order::Unknown,
    );
    for m in &ring.modules {
        assert_eq!(values::<1>(&m.name, "opendot_sync").unwrap(), [1]);
        assert_eq!(applied(&m.name), (m.state, 0, 0));
        assert_eq!(Lab.state(&m.name).unwrap(), m.state);
        let index = fs::read_to_string(path(&m.name, "multi_index")).unwrap();
        assert_eq!(
            index.split_whitespace().collect::<Vec<_>>(),
            m.channels.map(|c| c.name())
        );
    }
    indicator.probe().unwrap();
    for target in &ring.modules {
        assert_eq!(indicator.show(&scene).unwrap(), Outcome::Shown);
        for m in &ring.modules {
            assert_eq!(applied(&m.name).0, lit);
        }
        let name = &target.name;
        let (_, start, errors) = applied(name);
        fs::write(path(name, "fail_next"), "3").unwrap();
        for n in 1..=3 {
            assert!(indicator.release().is_err());
            assert!(Lab.state(name).unwrap().dark());
            assert_eq!(applied(name), (lit, start + n, errors + n));
            for m in &ring.modules {
                if m.name != *name {
                    assert_eq!(applied(&m.name).0, m.state);
                }
            }
        }
        indicator.release().unwrap();
        assert_eq!(applied(name), (target.state, start + 5, errors + 3));
        assert_eq!(Lab.state(name).unwrap(), target.state);
        indicator.release().unwrap();
        assert_eq!(applied(name).1, start + 5);
    }
    assert_eq!(indicator.show(&scene).unwrap(), Outcome::Shown);
    let foreign = &ring.modules[5].name;
    Lab.write(foreign, Change::Intensity([1, 2, 3])).unwrap();
    let before = applied(foreign);
    assert_eq!(before.0.intensity, [1, 2, 3]);
    indicator.release().unwrap();
    assert!(indicator.show(&scene).is_err());
    assert_eq!(applied(foreign), before);
    for m in &ring.modules {
        if m.name != *foreign {
            assert_eq!(applied(&m.name).0, m.state);
        }
    }
    println!(
        "LED-RING chip={} modules={} errors={} recovered={} foreign=1",
        chip.name(),
        MODULES,
        3 * MODULES,
        MODULES
    );
}

type Applied = (ModuleState, u32, u32);

fn numbers<const N: usize>(path: &Path) -> [u32; N] {
    fs::read_to_string(path)
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap()
}

struct Panel {
    chip: Chip,
    ring: Ring,
    root: PathBuf,
}

impl Panel {
    fn find() -> Panel {
        assert_eq!(parent_id(), 1);
        let platform = Path::new("/sys/devices/platform");
        let found: Vec<Chip> = Chip::ALL
            .into_iter()
            .filter(|c| {
                platform
                    .join(c.driver())
                    .join("leds")
                    .join(format!("{}:ledmod_0", c.name()))
                    .is_dir()
            })
            .collect();
        assert_eq!(found.len(), 1);
        let chip = found[0];
        let ring = simulate::ring(chip);
        let root = platform.join(chip.driver()).join("leds");
        for m in &ring.modules {
            let device = root.join(&m.name);
            assert_eq!(
                fs::canonicalize(format!("/sys/class/leds/{}", m.name)).unwrap(),
                device
            );
            for attribute in ["brightness", "multi_intensity", "applied", "fail_next"] {
                assert!(device.join(attribute).is_file());
            }
        }
        Panel { chip, ring, root }
    }

    fn state(&self, module: &str) -> ModuleState {
        let device = self.root.join(module);
        ModuleState {
            brightness: numbers::<1>(&device.join("brightness"))[0],
            intensity: numbers(&device.join("multi_intensity")),
        }
    }

    fn applied(&self, module: &str) -> Applied {
        let [brightness, a, b, c, attempts, failures] =
            numbers(&self.root.join(module).join("applied"));
        (
            ModuleState {
                brightness,
                intensity: [a, b, c],
            },
            attempts,
            failures,
        )
    }

    fn snapshot(&self) -> Vec<Applied> {
        self.ring
            .modules
            .iter()
            .map(|m| self.applied(&m.name))
            .collect()
    }

    fn write(&self, module: &str, attribute: &str, value: &str) {
        assert!(self.ring.modules.iter().any(|m| m.name == module));
        assert!(["brightness", "multi_intensity", "fail_next"].contains(&attribute));
        fs::write(self.root.join(module).join(attribute), value).unwrap();
    }

    fn restore(&self, module: &str) {
        let m = self.ring.modules.iter().find(|m| m.name == module).unwrap();
        let [a, b, c] = m.state.intensity;
        self.write(module, "multi_intensity", &format!("{a} {b} {c}"));
        self.write(module, "brightness", &m.state.brightness.to_string());
    }

    fn shows(&self, module: &str, expected: ModuleState) {
        assert_eq!(self.state(module), expected);
        assert_eq!(self.applied(module).0, expected);
    }

    fn all_show(&self, expected: ModuleState) {
        for m in &self.ring.modules {
            self.shows(&m.name, expected);
        }
    }

    fn resting_except(&self, skipped: &str) {
        for m in &self.ring.modules {
            if m.name != skipped {
                self.shows(&m.name, m.state);
            }
        }
    }

    fn resting(&self) {
        self.resting_except("");
    }
}

fn waiting_lit(chip: Chip) -> ModuleState {
    ModuleState {
        brightness: 255,
        intensity: match chip {
            Chip::Lp5036 => [20, 0, 20],
            Chip::Is31fl3246 => [0, 20, 20],
        },
    }
}

fn panel(panel: Panel) {
    let chip = panel.chip;
    let ceiling = NonZeroU8::new(20).unwrap();
    let lit = waiting_lit(chip);
    let waiting = State {
        mute: Mute::Off,
        voice: Voice::Waiting,
        ..Default::default()
    };
    let muted = State {
        mute: Mute::On,
        ..waiting
    };
    panel.resting();

    let other = Chip::ALL.into_iter().find(|c| *c != chip).unwrap();
    let start = panel.snapshot();
    assert!(PanelRing::open(other, ceiling).is_err());
    assert_eq!(panel.snapshot(), start);

    let last = &panel.ring.modules[11].name;
    let locked = fs::File::open(panel.root.join(last).join("multi_intensity")).unwrap();
    locked.try_lock().unwrap();
    assert!(PanelRing::open(chip, ceiling).is_err());
    assert_eq!(panel.snapshot(), start);
    drop(locked);
    let mut ring = PanelRing::open(chip, ceiling).unwrap();
    let opened = panel.snapshot();
    assert_eq!(opened, start);
    assert!(PanelRing::open(chip, ceiling).is_err());
    assert_eq!(panel.snapshot(), opened);

    ring.probe().unwrap();
    panel.resting();
    for (before, after) in opened.iter().zip(panel.snapshot()) {
        assert_eq!(after.2, before.2);
    }

    assert_eq!(ring.show(&waiting).unwrap(), Outcome::Shown);
    panel.all_show(lit);
    let shown = panel.snapshot();
    ring.refresh().unwrap();
    panel.all_show(lit);
    for (before, after) in shown.iter().zip(panel.snapshot()) {
        assert!(after.1 > before.1);
        assert_eq!(after.2, before.2);
    }

    assert_eq!(ring.show(&muted).unwrap(), Outcome::Released);
    panel.resting();

    panel.write(last, "brightness", "1");
    assert!(panel.state(last).dark());
    let changed = panel.snapshot();
    assert!(ring.show(&waiting).is_err());
    assert_eq!(panel.snapshot(), changed);
    panel.restore(last);

    for target in &panel.ring.modules {
        assert_eq!(ring.show(&waiting).unwrap(), Outcome::Shown);
        panel.all_show(lit);
        let (_, attempts, failures) = panel.applied(&target.name);
        panel.write(&target.name, "fail_next", "3");
        let mut failed = 0;
        while ring.release().is_err() {
            failed += 1;
            assert!(failed <= 3);
            panel.resting_except(&target.name);
        }
        assert_eq!(failed, 3);
        let (_, after_attempts, after_failures) = panel.applied(&target.name);
        assert_eq!(after_failures, failures + 3);
        assert_eq!(after_attempts, attempts + 5);
        panel.resting();
        let settled = panel.snapshot();
        ring.release().unwrap();
        assert_eq!(panel.snapshot(), settled);
    }

    assert_eq!(ring.show(&waiting).unwrap(), Outcome::Shown);
    let foreign = &panel.ring.modules[5].name;
    panel.write(foreign, "multi_intensity", "1 2 3");
    let before = panel.applied(foreign);
    assert_eq!(before.0.intensity, [1, 2, 3]);
    ring.release().unwrap();
    assert!(ring.show(&waiting).is_err());
    assert_eq!(panel.applied(foreign), before);
    panel.resting_except(foreign);
    drop(ring);

    let held = panel.snapshot();
    assert_eq!(panel.applied(foreign), before);
    assert!(PanelRing::open(chip, ceiling).is_err());
    assert_eq!(panel.snapshot(), held);

    panel.restore(foreign);
    panel.resting();
    let mut ring = PanelRing::open(chip, ceiling).unwrap();
    assert_eq!(ring.show(&waiting).unwrap(), Outcome::Shown);
    panel.all_show(lit);
    assert_eq!(ring.show(&State::default()).unwrap(), Outcome::Released);
    panel.resting();
    ring.show(&waiting).unwrap();
    panel.all_show(lit);
    drop(ring);
    panel.resting();

    println!(
        "LED-SYSFS chip={} exclusive=1 ceiling=20 retry=1 foreign=1 reopened=1",
        chip.name()
    );
}

fn main() {
    let synthetic = Panel::find();
    for chip in Chip::ALL {
        run(chip);
    }
    panel(synthetic);
}
