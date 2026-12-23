mod common;

use common::{Faulty, SyntheticLeds, Sysfs};
use opendot_peripherals::{
    Error,
    indicator::{Change, Indicator, Leds, Outcome},
    ring::{self, Chip, MAX, ModuleState, Ring},
    scene::{self, Capture, Mute, Order, State, Voice, Volume},
    simulate::{self, SimulatedLeds},
};
use std::{io, num::NonZeroU8};

const READY: State = State {
    mute: Mute::Off,
    voice: Voice::Ready,
    volume: None,
    dim: false,
};

fn ceiling(value: u8) -> NonZeroU8 {
    NonZeroU8::new(value).unwrap()
}

fn volume(percent: u8) -> State {
    State {
        mute: Mute::Off,
        voice: Voice::Idle,
        volume: Volume::new(percent),
        dim: false,
    }
}

fn both() -> [(Sysfs, Ring); 2] {
    [Sysfs::lp5036, Sysfs::is31fl3246].map(|fill| {
        let sysfs = Sysfs::new();
        fill(&sysfs);
        let ring = ring::discover(&sysfs.tree()).unwrap();
        (sysfs, ring)
    })
}

fn simulated(ring: &Ring, limit: u8) -> Indicator<SimulatedLeds> {
    Indicator::new(
        ring.clone(),
        SimulatedLeds::new(ring),
        ceiling(limit),
        Order::Unknown,
    )
}

fn invalid(sysfs: &Sysfs, place: &str) {
    match ring::discover(&sysfs.tree()) {
        Err(Error::Invalid(p, _)) => assert!(p.contains(place), "{p}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn finds_both_variants_in_numeric_order() {
    let [(_a, lp), (_b, is31)] = both();
    assert_eq!(lp.chip, Chip::Lp5036);
    assert_eq!(is31.chip, Chip::Is31fl3246);
    assert_eq!(lp.modules[2].name, "lp5036:ledmod_2");
    assert_eq!(lp.modules[10].name, "lp5036:ledmod_10");
    assert_eq!(is31.modules.len(), 12);
    assert!(is31.modules.iter().all(|m| m.state.dark()));
}

#[test]
fn colors_follow_multi_index_of_each_module() {
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    sysfs.put("class/leds/lp5036:ledmod_7/multi_index", "blue green red");
    let ring = ring::discover(&sysfs.tree()).unwrap();
    let mut indicator = Indicator::new(ring, SyntheticLeds(&sysfs), ceiling(40), Order::Unknown);
    assert_eq!(indicator.show(&READY).unwrap(), Outcome::Shown);
    let intensity = |i| sysfs.get(&format!("class/leds/lp5036:ledmod_{i}/multi_intensity"));
    assert_eq!(intensity(0), "0 0 40\n");
    assert_eq!(intensity(7), "40 0 0\n");
    assert_eq!(sysfs.get("class/leds/lp5036:ledmod_7/brightness"), "255\n");
}

#[test]
fn refuses_wrong_rings() {
    let sysfs = Sysfs::new();
    assert!(matches!(
        ring::discover(&sysfs.tree()),
        Err(Error::Absent(_))
    ));
    sysfs.lp5036();
    sysfs.remove("class/leds/lp5036:ledmod_4");
    invalid(&sysfs, "ledmod_4");

    for name in ["lp5036:ledmod_12", "lp5036:ledmod_0_1", "lp5036:ledmod_01"] {
        let sysfs = Sysfs::new();
        sysfs.lp5036();
        sysfs.module(name, "green red blue", "0", "devices/i2c/0-0031");
        invalid(&sysfs, name);
    }

    let sysfs = Sysfs::new();
    sysfs.lp5036();
    sysfs.is31fl3246();
    assert!(matches!(
        ring::discover(&sysfs.tree()),
        Err(Error::Ambiguous(..))
    ));
}

#[test]
fn refuses_unexpected_attributes() {
    for (attribute, value) in [
        ("multi_index", "green red red"),
        ("multi_index", "green red"),
        ("multi_index", "green red blue white"),
        ("multi_index", "green red amber"),
        ("multi_intensity", "0 0"),
        ("multi_intensity", "0 0 256"),
        ("multi_intensity", "0 0 -1"),
        ("max_brightness", "127"),
        ("brightness", "256"),
        ("brightness", ""),
    ] {
        let sysfs = Sysfs::new();
        sysfs.lp5036();
        sysfs.put(&format!("class/leds/lp5036:ledmod_5/{attribute}"), value);
        invalid(&sysfs, &format!("ledmod_5/{attribute}"));
    }
}

#[test]
fn refuses_a_trigger_and_accepts_none() {
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    let trigger = "class/leds/lp5036:ledmod_5/trigger";
    sysfs.put(trigger, "[none] timer heartbeat");
    assert!(ring::discover(&sysfs.tree()).is_ok());
    sysfs.put(trigger, "none [timer] heartbeat");
    assert!(matches!(ring::discover(&sysfs.tree()), Err(Error::Busy(_))));
}

#[test]
fn refuses_swapped_controllers() {
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    sysfs.link(
        "devices/i2c/0-0031/driver",
        "bus/i2c/drivers/is31fl3246_led",
    );
    invalid(&sysfs, "device/driver");

    let sysfs = Sysfs::new();
    sysfs.lp5036();
    sysfs.link("devices/i2c/1-0031/driver", "bus/i2c/drivers/lp50xx");
    sysfs.link("class/leds/lp5036:ledmod_6/device", "devices/i2c/1-0031");
    invalid(&sysfs, "ledmod_6/device");
}

#[test]
fn reports_a_read_error_with_its_place() {
    let sysfs = Sysfs::new();
    sysfs.lp5036();
    let files = Faulty {
        tree: sysfs.tree(),
        path: "lp5036:ledmod_3/brightness",
        errno: 5,
    };
    match ring::discover(&files) {
        Err(Error::Io(place, e)) => {
            assert!(place.ends_with("ledmod_3/brightness"));
            assert_eq!(e.raw_os_error(), Some(5));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn muted_or_unknown_never_touches_the_ring() {
    for (_sysfs, ring) in both() {
        for mute in [Mute::On, Mute::Unknown] {
            for voice in [Voice::Idle, Voice::Ready, Voice::Waiting] {
                let mut indicator = simulated(&ring, 255);
                let state = State {
                    mute,
                    voice,
                    volume: Volume::new(80),
                    dim: false,
                };
                assert_eq!(indicator.show(&state).unwrap(), Outcome::Released);
                assert!(indicator.leds_mut().take_writes().is_empty());
            }
        }
    }
}

#[test]
fn mute_returns_every_module_to_its_first_state() {
    for (sysfs, ring) in both() {
        let before: Vec<_> = ring.modules.iter().map(|m| m.state).collect();
        let mut indicator = Indicator::new(
            ring.clone(),
            SyntheticLeds(&sysfs),
            ceiling(90),
            Order::Unknown,
        );
        indicator.show(&READY).unwrap();
        indicator.show(&volume(30)).unwrap();
        let muted = State {
            mute: Mute::On,
            ..READY
        };
        assert_eq!(indicator.show(&muted).unwrap(), Outcome::Released);
        let after = ring::discover(&sysfs.tree()).unwrap();
        let after: Vec<_> = after.modules.iter().map(|m| m.state).collect();
        assert_eq!(before, after);
    }
}

#[test]
fn the_product_never_passes_the_ceiling() {
    for (_sysfs, ring) in both() {
        for limit in [1, 7, 26, 100, 255] {
            let mut indicator = simulated(&ring, limit);
            for state in [READY, volume(100), volume(1), volume(0), READY] {
                indicator.show(&state).unwrap();
            }
            indicator.release().unwrap();
            assert_eq!(indicator.leds().peak(), u32::from(limit));
        }
    }
}

#[test]
fn an_unchanged_state_writes_nothing() {
    let [(_a, ring), _] = both();
    let mut indicator = simulated(&ring, 50);
    indicator.show(&READY).unwrap();
    assert_eq!(indicator.leds_mut().take_writes().len(), 24);
    indicator.show(&READY).unwrap();
    assert!(indicator.leds_mut().take_writes().is_empty());
}

#[test]
fn does_not_take_a_ring_that_something_else_lights() {
    let [(_a, ring), _] = both();
    let mut indicator = simulated(&ring, 50);
    let red = ModuleState {
        brightness: 255,
        intensity: [0, 200, 0],
    };
    indicator.leds_mut().set("lp5036:ledmod_9", red);
    assert!(matches!(indicator.show(&READY), Err(Error::Busy(_))));
    assert!(indicator.leds_mut().take_writes().is_empty());
}

#[test]
fn leaves_a_module_that_something_else_took_over() {
    let [(_a, ring), _] = both();
    let mut indicator = simulated(&ring, 50);
    indicator.show(&READY).unwrap();
    indicator.leds_mut().take_writes();
    let red = ModuleState {
        brightness: 255,
        intensity: [0, 200, 0],
    };
    indicator.leds_mut().set("lp5036:ledmod_9", red);
    assert!(matches!(indicator.show(&volume(50)), Err(Error::Busy(_))));
    let writes = indicator.leds_mut().take_writes();
    assert_eq!(writes.len(), 22);
    assert!(writes.iter().all(|(m, _)| m != "lp5036:ledmod_9"));
    assert!(matches!(indicator.show(&volume(50)), Err(Error::Busy(_))));
    assert!(indicator.leds_mut().take_writes().is_empty());
}

#[test]
fn a_write_error_rolls_the_ring_back() {
    for (_sysfs, ring) in both() {
        let mut indicator = simulated(&ring, 50);
        let name = ring.modules[5].name.clone();
        indicator.leds_mut().fail_writes(&name, 1);
        match indicator.show(&READY) {
            Err(Error::Io(place, _)) => assert!(place.contains("ledmod_5/multi_intensity")),
            other => panic!("{other:?}"),
        }
        for module in &ring.modules {
            assert_eq!(indicator.leds().state(&module.name).unwrap(), module.state);
        }
        assert_eq!(indicator.show(&READY).unwrap(), Outcome::Shown);
    }
}

#[test]
fn a_failed_release_is_tried_again() {
    let [(_a, ring), _] = both();
    let mut indicator = simulated(&ring, 50);
    indicator.show(&READY).unwrap();
    indicator.leds_mut().fail_writes("lp5036:ledmod_3", 1);
    assert!(matches!(indicator.release(), Err(Error::Io(..))));
    indicator.leds_mut().take_writes();
    indicator.release().unwrap();
    assert_eq!(
        indicator.leds_mut().take_writes(),
        [
            ("lp5036:ledmod_3".into(), Change::Brightness(0)),
            ("lp5036:ledmod_3".into(), Change::Intensity([0; 3])),
        ]
    );
}

#[test]
fn volume_is_uniform_until_the_order_is_measured() {
    let [(_a, ring), _] = both();
    let mut indicator = simulated(&ring, 255);
    indicator.show(&volume(50)).unwrap();
    let writes = indicator.leds_mut().take_writes();
    assert_eq!(writes.len(), 24);
    let half = Change::Intensity([128; 3]);
    assert!(writes.iter().step_by(2).all(|(_, c)| *c == half));

    assert_eq!(Order::measured([0; 12]), None);
    let order = Order::measured([3, 2, 1, 0, 11, 10, 9, 8, 7, 6, 5, 4]).unwrap();
    let leds = SimulatedLeds::new(&ring);
    let mut indicator = Indicator::new(ring, leds, ceiling(255), order);
    indicator.show(&volume(25)).unwrap();
    let lit: Vec<_> = indicator
        .leds_mut()
        .take_writes()
        .into_iter()
        .filter(|(_, c)| *c == Change::Brightness(MAX))
        .map(|(m, _)| m)
        .collect();
    assert_eq!(
        lit,
        ["lp5036:ledmod_1", "lp5036:ledmod_2", "lp5036:ledmod_3"]
    );
}

#[test]
fn ready_to_speak_stays_visible_during_a_volume_change() {
    let [(_a, ring), _] = both();
    let mut indicator = simulated(&ring, 255);
    let state = State {
        volume: Volume::new(10),
        ..READY
    };
    indicator.show(&state).unwrap();
    let writes = indicator.leds_mut().take_writes();
    assert_eq!(writes[0].1, Change::Intensity([0, 0, 255]));
}

#[test]
fn phases_of_the_agent_map_to_voice_states() {
    for (phase, voice) in [
        ("idle", Some(Voice::Idle)),
        ("starting", Some(Voice::Ready)),
        ("requested", Some(Voice::Ready)),
        ("streaming", Some(Voice::Ready)),
        ("awaiting the end", Some(Voice::Waiting)),
        ("aborting", Some(Voice::Idle)),
        ("draining", Some(Voice::Idle)),
        ("new phase", None),
    ] {
        assert_eq!(Voice::from_phase(phase, Capture::Running), voice);
        let without = |capture, shown| {
            let expected = match voice {
                Some(Voice::Ready) => Some(shown),
                other => other,
            };
            assert_eq!(Voice::from_phase(phase, capture), expected);
        };
        without(Capture::NotYet, Voice::Idle);
        without(Capture::Over, Voice::Waiting);
    }
}

#[test]
fn simulated_rings_match_the_discovered_ones() {
    for (_sysfs, ring) in both() {
        assert_eq!(simulate::ring(ring.chip), ring);
    }
}

#[test]
fn a_refresh_writes_the_same_again_and_finds_a_fault() {
    for chip in [Chip::Lp5036, Chip::Is31fl3246] {
        let ring = simulate::ring(chip);
        let mut indicator = simulated(&ring, 20);
        indicator.show(&READY).unwrap();
        let shown = indicator.leds_mut().take_writes();
        assert!(!shown.is_empty());
        indicator.refresh().unwrap();
        let again = indicator.leds_mut().take_writes();
        assert_eq!(again.len(), 2 * ring.modules.len());
        assert!(shown.iter().all(|write| again.contains(write)));
        indicator
            .leds_mut()
            .fail_writes(&ring.modules[7].name, u32::MAX);
        assert!(matches!(indicator.refresh(), Err(Error::Io(..))));
        indicator.leds_mut().fail_writes(&ring.modules[7].name, 0);
        indicator.release().unwrap();
        for module in &ring.modules {
            assert_eq!(indicator.leds().state(&module.name).unwrap(), module.state);
        }
    }
}

#[test]
fn a_refresh_finds_a_module_that_something_else_changed() {
    let ring = simulate::ring(Chip::Lp5036);
    let mut indicator = simulated(&ring, 20);
    indicator.show(&READY).unwrap();
    let red = ModuleState {
        brightness: 255,
        intensity: [0, 200, 0],
    };
    indicator.leds_mut().set("lp5036:ledmod_9", red);
    assert!(matches!(indicator.refresh(), Err(Error::Busy(_))));
    assert_eq!(indicator.leds().state("lp5036:ledmod_9").unwrap(), red);
}

#[test]
fn only_waiting_is_dimmed() {
    let dim = |state: State| State { dim: true, ..state };
    let waiting = State {
        voice: Voice::Waiting,
        ..READY
    };
    let frame = |state| scene::frame(&state, &Order::Unknown);
    assert_eq!(frame(dim(READY)), frame(READY));
    assert_eq!(frame(dim(volume(40))), frame(volume(40)));
    let (full, dimmed) = (frame(waiting).unwrap(), frame(dim(waiting)).unwrap());
    assert_eq!((full[0].red, full[0].green, full[0].blue), (0, 255, 255));
    assert_eq!(
        (dimmed[0].red, dimmed[0].green, dimmed[0].blue),
        (0, 128, 128)
    );
}

struct CacheLeds {
    leds: SimulatedLeds,
    failing: String,
}

impl Leds for CacheLeds {
    fn state(&self, module: &str) -> io::Result<ModuleState> {
        self.leds.state(module)
    }

    fn write(&mut self, module: &str, change: Change) -> io::Result<()> {
        self.leds.write(module, change)?;
        if module == self.failing && matches!(change, Change::Intensity(_)) {
            return Err(io::Error::other("sync failed after cache change"));
        }
        Ok(())
    }
}

#[test]
fn a_cached_clear_needs_a_successful_transfer_before_release() {
    for (_, ring) in both() {
        let target = ring.modules[4].name.clone();
        let leds = CacheLeds {
            leds: SimulatedLeds::new(&ring),
            failing: String::new(),
        };
        let mut indicator = Indicator::new(ring.clone(), leds, ceiling(50), Order::Unknown);
        indicator.show(&READY).unwrap();
        indicator.leds_mut().failing = target.clone();
        for _ in 0..2 {
            assert!(matches!(indicator.release(), Err(Error::Io(..))));
            assert_eq!(
                indicator.leds().state(&target).unwrap(),
                ring.modules[4].state
            );
        }
        indicator.leds_mut().failing.clear();
        indicator.leds_mut().leds.take_writes();
        indicator.release().unwrap();
        let writes = indicator.leds_mut().leds.take_writes();
        let off = Change::Intensity([0; 3]);
        let expected = match ring.chip {
            Chip::Lp5036 => [Change::Brightness(0), off],
            Chip::Is31fl3246 => [off, Change::Brightness(255)],
        };
        assert_eq!(writes, expected.map(|change| (target.clone(), change)));
        indicator.release().unwrap();
        assert!(indicator.leds_mut().leds.take_writes().is_empty());
    }
}

#[test]
fn a_failed_dark_probe_requires_a_real_retry_unless_the_module_changed_owner() {
    for (_, ring) in both() {
        let mut indicator = simulated(&ring, 50);
        let target = &ring.modules[6].name;
        indicator.leds_mut().fail_writes(target, 3);
        assert!(matches!(indicator.probe(), Err(Error::Io(..))));
        assert!(matches!(indicator.release(), Err(Error::Io(..))));
        indicator.leds_mut().take_writes();
        let foreign = ModuleState {
            brightness: 17,
            intensity: [2, 1, 0],
        };
        indicator.leds_mut().set(target, foreign);
        indicator.release().unwrap();
        assert_eq!(indicator.leds().state(target).unwrap(), foreign);
        assert!(indicator.leds_mut().take_writes().is_empty());
    }
}

#[cfg(all(target_os = "linux", feature = "ring-write"))]
#[test]
fn sysfs_requires_the_full_idle_panel_and_matching_transfer_support() {
    use opendot_peripherals::sysfs_ring::resting;

    for (sys, ring) in both() {
        let path = |i, key| format!("class/leds/{}/{}", ring.modules[i as usize].name, key);
        let check = || resting(&sys.tree(), ring.chip);
        for i in 0..12 {
            assert!(check().is_err());
            sys.put(&path(i, "opendot_sync"), "1");
        }
        assert_eq!(check().unwrap(), ring);
        for other in Chip::ALL {
            if other != ring.chip {
                assert!(resting(&sys.tree(), other).is_err());
            }
        }
        for (attr, bad) in [
            ("opendot_sync", "1\n"),
            ("multi_index", "blue red green"),
            ("multi_intensity", "1 0 0"),
            ("brightness", "3"),
        ] {
            let file = path(11, attr);
            let saved = sys.get(&file);
            sys.put(&file, bad);
            assert!(check().is_err(), "{attr}");
            assert_eq!(sys.get(&file), format!("{bad}\n"));
            sys.put(&file, saved.trim_end());
        }
        assert_eq!(check().unwrap(), ring);
        sys.remove(&path(10, "brightness"));
        assert!(check().is_err());
    }
}
