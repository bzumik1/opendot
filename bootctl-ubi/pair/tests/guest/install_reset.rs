use super::*;
use crate::lab::{Flash, real};
use bootctl::identity::{hex, unhex};

const STATE: &str = "/proc/synthnand_state";
const STAGES: [&str; 6] = ["disable1", "disable2", "system", "fit", "mark1", "mark2"];
const CASES: usize = STAGES.len() * Slot::ALL.len();

fn case(index: usize) -> (Slot, &'static str) {
    (
        Slot::ALL[index / STAGES.len()],
        STAGES[index % STAGES.len()],
    )
}

fn cut(index: usize, [active, old, new]: [Package; 3]) -> ! {
    let (target, stage) = case(index);
    let rig = Rig::new(active, old, target);
    let running = identity(&rig);
    let order = request(&running, target, new, 1);
    let (volume, nth, mode) = match stage {
        "disable1" => (nand::CACHE, 1, "part"),
        "disable2" => (nand::CACHE, 2, "parity"),
        "system" => (Part::System.id(target), 2, "part"),
        "fit" => (Part::Fit.id(target), 2, "part"),
        "mark1" => (nand::CACHE, 3, "parity"),
        "mark2" => (nand::CACHE, 4, "part"),
        _ => unreachable!(),
    };
    nand::settle();
    let fingerprint = Flash::scan().fingerprint(target);
    let step = index + 1;
    let state = format!(
        "{step} {} {} {fingerprint}",
        hex(running.boot_id()),
        order.seq
    );
    fs::write(STATE, &state).unwrap();
    assert_eq!(fs::read_to_string(STATE).unwrap(), state);
    println!("LAB installreset cut={step} target={target} stage={stage}");
    nand::ctl(&format!("arm reset data {nth} {mode} 1 {volume}"));
    let result = invoke(&order);
    panic!("receiver did not reset the guest: {result:?}");
}

fn recover(step: usize, previous: [u8; 16], seq: u32, fingerprint: u32, packages: [Package; 3]) {
    let (target, stage) = case(step - 1);
    let active = target.other();
    let new = packages[2];
    nand::attach();
    nand::settle();
    assert_eq!(Flash::scan().fingerprint(target), fingerprint);
    let rig = Rig::resumed(packages, target, "/recovered");
    let outcome = rig.check(&new);
    let (expected, changes) = match stage {
        "disable1" => ("Old/Old/bootable", 0),
        "disable2" => ("Old/Old/not", 1),
        "system" => ("Torn/Empty/not", 1),
        "fit" => ("New/Torn/not", 1),
        "mark1" => ("New/New/not", 1),
        "mark2" => ("New/New/bootable", 2),
        _ => unreachable!(),
    };
    assert_eq!(outcome.name(), expected);
    let missing = matches!(stage, "disable2" | "mark1");
    assert_eq!(outcome.copies_lost, usize::from(missing));
    assert_eq!(outcome.diverged, missing || stage == "mark2");
    let chosen = newest();
    assert_eq!(chosen.seq, seq + changes);
    assert_eq!(chosen.active, active);
    let running = identity(&rig);
    assert_ne!(running.boot_id(), &previous);
    assert_eq!(running.boot().slot, active);
    assert_eq!(running.boot().record_seq, chosen.seq);
    assert_eq!(running.build(), &rig.active.identity);
    assert_eq!(records(), [chosen; 2]);
    let order = request(&running, target, new, 1);
    let before = cache_copies();
    let (reply, result) = invoke(&Install {
        boot_id: previous,
        ..order
    });
    assert!(reply.is_err());
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("wrong install boot or slot"));
    assert!(nand::log().iter().all(|op| op.class == "read"));
    assert!(before == cache_copies());
    let retry = if stage == "mark2" {
        "no"
    } else {
        let (reply, result) = invoke(&order);
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "{result:?}"
        );
        assert_eq!(reply.unwrap(), seq + 2);
        ordered(target, stage == "disable1");
        "yes"
    };
    assert_eq!(rig.check(&new).name(), "New/New/bootable");
    assert_eq!(records(), [newest(); 2]);
    assert_eq!(newest().seq, seq + 2);
    rig.finish();
    println!(
        "LAB installreset recovered={step} target={target} stage={stage} active={active} stale=refused retry={retry}"
    );
}

pub fn run() {
    crate::mount(c"tmpfs", c"/sys/firmware/devicetree/base/chosen");
    fs::create_dir_all("/etc/opendot").unwrap();
    fs::create_dir_all("/run/opendot").unwrap();
    let packages = [real("old"), smalls()[1], real("new")];
    let (_, approver) = keys();
    fs::write(
        "/etc/opendot/approver.pub",
        format!("{}\n", hex(&approver.to_bytes())),
    )
    .unwrap();
    fs::write("/run/opendot/approved", signed_at(1, &packages)).unwrap();
    let progress = fs::read_to_string(STATE).unwrap();
    let step = if progress.is_empty() {
        0
    } else {
        let mut fields = progress.split_whitespace();
        let step = fields.next().unwrap().parse().unwrap();
        assert!((1..=CASES).contains(&step));
        let previous = unhex(fields.next().unwrap()).unwrap();
        let seq = fields.next().unwrap().parse().unwrap();
        let fingerprint = fields.next().unwrap().parse().unwrap();
        assert!(fields.next().is_none());
        recover(step, previous, seq, fingerprint, packages);
        step
    };
    if step < CASES {
        cut(step, packages);
    }
    println!(
        "LAB installreset ok resets={CASES} stale={CASES} retries={}",
        CASES - 2
    );
}
