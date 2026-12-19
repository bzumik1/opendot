use std::collections::BTreeMap;
use std::fs;

use bootctl::slot::Slot;
use otactl::approved::Package;

use crate::groups::{LEB, TORN, smalls, tally};
use crate::lab::{Flash, Outcome, Rig, real, small};
use crate::nand;
use crate::spec::Shape;
use crate::wire::{Fault, Stage};

const STATE: &str = "/proc/synthnand_state";
const STAGES: u32 = 6;

#[derive(Default)]
struct Progress {
    phase: u32,
    n: u32,
    turn: u32,
    frozen: u32,
    counts: BTreeMap<String, u32>,
}

impl Progress {
    fn load() -> Option<Progress> {
        let text = fs::read_to_string(STATE).unwrap();
        let mut lines = text.lines();
        let f: Vec<u32> = lines
            .next()?
            .split(' ')
            .map(|w| w.parse().unwrap())
            .collect();
        Some(Progress {
            phase: f[0],
            n: f[1],
            turn: f[2],
            frozen: f[3],
            counts: lines
                .map(|l| {
                    let (name, n) = l.rsplit_once(' ').unwrap();
                    (name.to_owned(), n.parse().unwrap())
                })
                .collect(),
        })
    }

    fn save(&self) {
        let mut text = format!("{} {} {} {}\n", self.phase, self.n, self.turn, self.frozen);
        for (name, n) in &self.counts {
            text += &format!("{name} {n}\n");
        }
        fs::write(STATE, text).unwrap();
    }

    fn packages(&self) -> (Slot, [Package; 3]) {
        let target = Slot::ALL[(self.phase as usize + 1) % 2];
        let packages = match self.phase {
            0 | 1 => smalls(),
            _ => {
                let [old, new] = ["old", "new"].map(real);
                let filler = small(6, 27 * LEB, 3 * LEB + 1, Shape::Sparse);
                if self.phase == 2 {
                    [old, new, filler]
                } else {
                    [new, old, filler]
                }
            }
        };
        (target, packages)
    }
}

pub fn resuming() -> bool {
    Progress::load().is_some()
}

fn count(progress: &mut Progress, outcome: &Outcome) {
    let kind = if progress.phase < 2 { "small" } else { "real" };
    *progress.counts.entry(format!("{kind}_resets")).or_default() += 1;
    tally(&mut progress.counts, outcome);
}

pub fn run() -> String {
    let mut rig = None;
    let mut progress = match Progress::load() {
        None => Progress::default(),
        Some(mut progress) => {
            nand::attach();
            nand::settle();
            let (target, [active, x, y]) = progress.packages();
            let (old, new) = if progress.turn == 0 { (x, y) } else { (y, x) };
            let mut now = Rig::resumed([active, old, new], target, "/device-reset");
            assert_eq!(
                Flash::scan().fingerprint(target),
                progress.frozen,
                "another volume changed"
            );
            let outcome = now.check(&new);
            if progress.phase >= 2 {
                println!(
                    "LAB reset target {target} stage {}: {}",
                    progress.n,
                    outcome.name()
                );
            }
            count(&mut progress, &outcome);
            now.recover(&outcome, new);
            progress.turn ^= 1;
            progress.n += 1;
            rig = Some(now);
            progress
        }
    };
    while progress.phase < 4 {
        let (target, [active, x, y]) = progress.packages();
        let mut now = rig.take().unwrap_or_else(|| {
            progress.n = 0;
            progress.turn = 0;
            Rig::new(active, x, target)
        });
        if progress.phase < 2 || progress.n < STAGES {
            if progress.n.is_multiple_of(25) {
                println!(
                    "LAB reset phase {} operation {}",
                    progress.phase,
                    progress.n + 1
                );
            }
            let new = if progress.turn == 0 { y } else { x };
            progress.frozen = Flash::scan().fingerprint(target);
            let mut dev = now.power_on();
            nand::settle();
            progress.save();
            if progress.phase < 2 {
                let torn = TORN[(progress.n + progress.phase) as usize % 4];
                nand::ctl(&format!("arm reset any {} {torn} 1", progress.n + 1));
            }
            let stage = (progress.phase >= 2).then_some(progress.n);
            let result = now.install_with(&mut dev, &new, Fault::None, &mut |at| {
                let hit = match (stage, at) {
                    (Some(0), Stage::Ready) | (Some(4), Stage::Written) => true,
                    (Some(1), Stage::At("system", n)) => n >= 13 * u64::from(LEB),
                    (Some(2), Stage::At("fit", n)) => n == 0,
                    (Some(3), Stage::At("fit", n)) => n >= 2 * u64::from(LEB) + 9,
                    _ => false,
                };
                if hit {
                    nand::ctl("reset");
                }
            });
            result.unwrap();
            if stage.is_some() {
                nand::ctl("reset");
            }
            nand::settle();
            drop(dev);
            assert_eq!(now.check(&new).name(), "New/New/bootable");
            now.old = new;
        }
        now.finish();
        progress.phase += 1;
    }
    format!("{:?}", progress.counts)
}
