use std::fs;
use std::time::Duration;

use bootctl::record;
use bootctl::slot::Slot;
use bootctl::store::RecordStore;
use bootctl::txn::{self, RepairReport};
use bootctl::uboot::Key;
use bootctl_ubi::UbiStore;

use crate::common::steps::{Case, Step, apply, case};
use crate::common::{Content, Device};
use crate::groups::{FLASH_FAULTS, expected};
use crate::nand;
use crate::volume::{Volume, boot_copies, raw_copies, try_copies};

const STATE: &str = "/proc/synthnand_state";
const STEPS: [Step; 3] = [Step::Disable, Step::Install, Step::Commit];
const CASES: usize = STEPS.len() * 2 * 2 * FLASH_FAULTS.len();

struct Progress {
    next: usize,
    foreign: u32,
    second_done: u32,
    booted_new: u32,
    lost: u32,
}

impl Progress {
    fn load() -> Option<Progress> {
        let text = fs::read_to_string(STATE).unwrap();
        let f: Vec<u32> = text
            .split_whitespace()
            .map(|w| w.parse().unwrap())
            .collect();
        (f.len() == 5).then(|| Progress {
            next: f[0] as usize,
            foreign: f[1],
            second_done: f[2],
            booted_new: f[3],
            lost: f[4],
        })
    }

    fn save(&self) {
        let text = format!(
            "{} {} {} {} {}\n",
            self.next, self.foreign, self.second_done, self.booted_new, self.lost
        );
        fs::write(STATE, text).unwrap();
    }
}

struct Outage {
    step: Step,
    slot: Slot,
    nth: usize,
    class: &'static str,
    torn: &'static str,
}

impl Outage {
    fn number(n: usize) -> Outage {
        let (class, torn) = FLASH_FAULTS[n % FLASH_FAULTS.len()];
        let n = n / FLASH_FAULTS.len();
        Outage {
            class,
            torn,
            nth: n % 2 + 1,
            slot: Slot::ALL[n / 2 % 2],
            step: STEPS[n / 4],
        }
    }

    fn case(&self) -> Case {
        case(self.step, 1, self.slot)
    }
}

pub fn resuming() -> bool {
    Progress::load().is_some()
}

fn fall(progress: &Progress) -> ! {
    let o = Outage::number(progress.next);
    let c = o.case();
    let old = c.before.encode().unwrap();
    let mut store = UbiStore::open().unwrap();
    for lnum in 0..2 {
        store.change(lnum, &old).unwrap();
    }
    nand::settle();
    progress.save();
    nand::ctl(&format!("arm reset {} {} {} 1", o.class, o.nth, o.torn));
    let result = apply(o.step, &mut store, &c);
    std::thread::sleep(Duration::from_secs(5));
    panic!("the guest was not reset: {result:?}");
}

fn check(progress: &mut Progress) {
    let o = Outage::number(progress.next);
    let c = o.case();
    let old = c.before.encode().unwrap().to_vec();
    let new = c.after.encode().unwrap().to_vec();
    let raw = try_copies();
    let [old, new] = [old, new].map(Some);
    let what = format!(
        "{:?} from {} change {} {} {}",
        o.step, o.slot, o.nth, o.class, o.torn
    );
    let copies = expected(o.nth, o.class, o.torn);
    let want = |c: Option<bool>| c.and_then(|n| if n { new.clone() } else { old.clone() });
    let done1 = copies[1] == Some(true);
    assert_eq!(raw[1], want(copies[1]), "{what}");
    if o.nth == 1 && matches!(o.class, "erase" | "ec") {
        assert!(raw[0] == old || raw[0] == new, "{what}");
        progress.second_done += u32::from(raw[0] == new);
    } else {
        assert_eq!(raw[0], want(copies[0]), "{what}");
    }
    progress.lost += u32::from(raw.contains(&None));
    let expect = if done1 { &c.after } else { &c.before };
    let b = boot_copies(0);
    assert!(!b.trial && !b.stopped, "{what}");
    assert_eq!(
        (b.slot, b.seq),
        (expect.active.index(), expect.seq),
        "{what}"
    );
    progress.booted_new += u32::from(done1);

    let slots = Slot::ALL.map(|slot| {
        let named = if c.after.is_bootable(slot) {
            &c.after
        } else {
            &c.before
        };
        Content::Image {
            build: named.build_id[usize::from(slot.index())],
            healthy: true,
        }
    });
    let mut dev = Device::with_store(Volume::attached(), slots);
    dev.boot(Key::None);
    let boot = dev.boot.unwrap();
    let report = txn::repair(&mut dev.store, &boot).unwrap();
    let equal = raw[0] == raw[1];
    assert_eq!(
        matches!(report, RepairReport::Consistent { .. }),
        equal,
        "{what}"
    );
    let after = raw_copies();
    assert_eq!(after[0], after[1]);
    assert_eq!(record::parse(&after[0]).unwrap(), *expect);
    dev.store.finish();
}

pub fn run() -> String {
    let progress = match Progress::load() {
        Some(mut progress) => {
            nand::attach();
            check(&mut progress);
            assert_eq!(
                nand::fingerprint(&nand::foreign_pebs()),
                progress.foreign,
                "another volume changed"
            );
            progress.next += 1;
            progress
        }
        None => {
            let vol = Volume::fresh();
            vol.finish();
            Progress {
                next: 0,
                foreign: nand::fingerprint(&nand::foreign_pebs()),
                second_done: 0,
                booted_new: 0,
                lost: 0,
            }
        }
    };
    if progress.next < CASES {
        if progress.next % 12 == 0 {
            println!("LAB reset {}/{CASES}", progress.next);
        }
        fall(&progress);
    }
    let pages = nand::verify_other_data(true);
    format!(
        "guest_resets={CASES} booted_new={} one_copy_unreadable={} second_copy_done_before_the_reset={} pages={pages}",
        progress.booted_new, progress.lost, progress.second_done
    )
}
