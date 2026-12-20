use opendot_peripherals::{
    indicator::{Change, Indicator, Leds, Outcome},
    ring::{Chip, MODULES, ModuleState},
    scene::{Mute, Order, State, Voice},
    simulate,
};
use std::{fs, io, num::NonZeroU8};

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

fn main() {
    for chip in Chip::ALL {
        run(chip);
    }
}
