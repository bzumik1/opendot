mod simple_common;

use simple_common::*;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

struct Untouchable;

impl Hardware for Untouchable {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        panic!("serial was touched")
    }

    fn usb(&self) -> Outcome<Box<dyn opendot_flasher::api::UsbPipe>> {
        panic!("usb was touched")
    }

    fn seen(&self) -> Option<LinkKind> {
        panic!("the devices were listed")
    }

    fn bl2(&self, _: Duration, _: &AtomicBool) -> Outcome<Box<dyn Port>> {
        panic!("bl2 was waited for")
    }
}

impl Disks for Untouchable {
    fn list(&self, _: &Path) -> Vec<Disk> {
        panic!("the disks were listed")
    }
}

impl Reach for Untouchable {
    fn report(&self, _: &Login, _: &str) -> Outcome<Answer> {
        panic!("the network was used")
    }

    fn send(&self, _: &Login, _: &str) -> Outcome<Answer> {
        panic!("the network was used")
    }
}

impl Fetch for Untouchable {
    fn pin(&self, _: Option<&str>) -> Outcome<()> {
        panic!("a release was asked for")
    }

    fn get(&self, _: &str, _: u64, _: &mut dyn std::io::Write) -> Outcome<()> {
        panic!("a release was asked for")
    }
}

#[test]
fn without_a_release_key_nothing_is_touched_in_any_phase() {
    for phase in Phase::ALL {
        let bench = Bench::at(phase);
        if phase > Phase::Second {
            bench.edit_journal(|state| {
                state.second.state = SecondState::Done;
                state.second.folder = Some("/nowhere/at/all".to_owned());
            });
        }
        let mut setup = bench.setup();
        let mut plan = (*setup.plan).clone();
        plan.release_keys = Vec::new();
        setup.plan = Arc::new(plan);
        let nothing = Arc::new(Untouchable);
        setup.outside = Outside {
            hardware: nothing.clone(),
            fetch: nothing.clone(),
            reach: nothing.clone(),
            clock: bench.clock.clone(),
            disks: nothing,
        };
        let engine = SimpleEngine::open(setup).unwrap();
        engine.look();
        let _ = engine.snapshot();
        for action in [Go::Retry, Go::Restore { sure: true }, Go::Backup] {
            assert_eq!(code(go(&engine, action)), "E_RELEASE", "{phase:?}");
        }
        assert_eq!(code(engine.act(Action::Reveal)), "E_RELEASE");
        assert_eq!(bench.journal().phase, phase);
    }
}
