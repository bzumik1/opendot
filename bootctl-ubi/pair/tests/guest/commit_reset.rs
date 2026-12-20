use super::*;
use crate::groups::TORN;

const STATE: &str = "/proc/synthnand_state";
const KERNEL_BOOT: &str = "/proc/sys/kernel/random/boot_id";
const CASES: usize = TORN.len() * 4;

fn case(index: usize) -> (Slot, usize, &'static str) {
    assert!(index < CASES);
    let change = index / TORN.len();
    (
        Slot::ALL[change / 2],
        1 + change % 2,
        TORN[index % TORN.len()],
    )
}

fn protected() -> String {
    use sha2::{Digest, Sha256};
    let mut sha = Sha256::new();
    let flash = Flash::scan();
    for row in flash.rows {
        sha.update(row);
    }
    for (peb, (id, lnum, seq)) in flash.map {
        if id != nand::CACHE || lnum >= 2 {
            sha.update(peb.to_le_bytes());
            sha.update(id.to_le_bytes());
            sha.update(lnum.to_le_bytes());
            sha.update(seq.to_le_bytes());
        }
    }
    hex(&sha.finalize())
}

fn cut(index: usize, old: Package, new: Package) -> ! {
    let (slot, nth, mode) = case(index);
    Rig::new(old, new, slot);
    let rig = Rig::resumed([old, new, old], slot, "/trial");
    let ledger = rig.dir.join("ledger");
    Ledger::create(&ledger).unwrap();
    let mut dev = rig.power_on();
    let from = dev.boot_id();
    let seq = dev.retained(&from, slot, &new.identity).unwrap();
    let copies = cache_copies();
    assert_eq!(copies[0], copies[1]);
    let raw = copies[0].as_ref().unwrap();
    let before = record::parse(raw).unwrap();
    assert_eq!(*raw, before.encode().unwrap());
    assert_eq!(before.active, slot.other());
    assert_eq!(before.seq, seq);
    assert!(before.is_bootable(slot));
    if index.is_multiple_of(2 * TORN.len()) {
        let path = rig.dir.join("approved");
        let original = fs::read(&path).unwrap();
        let order = Order {
            device: unhex(&fs::read_to_string(rig.dir.join("device.pub")).unwrap()).unwrap(),
            from_boot: from,
            slot,
            seq,
            build: new.identity,
        };
        let mut foreign = order;
        foreign.device[0] ^= 1;
        let mut stale = order;
        stale.from_boot[0] ^= 1;
        for bad in [
            foreign,
            stale,
            Order {
                seq: bootctl::seq::next(seq),
                ..order
            },
            Order {
                slot: slot.other(),
                build: old.identity,
                ..order
            },
        ] {
            assert!(dev.try_order(&bad).is_err());
        }
        for incomplete in [old, new] {
            fs::write(&path, signed(&[incomplete])).unwrap();
            assert_eq!(
                dev.try_order(&order).unwrap_err().to_string(),
                "unapproved trial pair"
            );
        }
        for fit in [true, false] {
            let mut other = new;
            let reason = if fit {
                other.identity.fit_sha256[31] ^= 1;
                "FIT digest mismatch"
            } else {
                other.identity.system.sha256[31] ^= 1;
                "system digest mismatch"
            };
            assert_eq!(
                other.identity.system.build_id(),
                new.identity.system.build_id()
            );
            fs::write(&path, signed(&[old, other])).unwrap();
            let bad = Order {
                build: other.identity,
                ..order
            };
            assert_eq!(dev.try_order(&bad).unwrap_err().to_string(), reason);
        }
        fs::write(&path, original).unwrap();
        assert_eq!(cache_copies(), copies);
        assert_eq!(dev.boot_id(), from);
    }
    let kernel = fs::read_to_string(KERNEL_BOOT).unwrap();
    let digest = protected();
    trial_with(&rig, &mut dev, slot, seq, &new, || {
        assert_eq!(cache_copies(), copies);
        let state = format!(
            "{} {} {} {}\n{}",
            index + 1,
            kernel.trim(),
            digest,
            hex(&raw[..64]),
            fs::read_to_string(&ledger).unwrap()
        );
        fs::write(STATE, &state).unwrap();
        assert_eq!(fs::read_to_string(STATE).unwrap(), state);
        println!(
            "LAB commitreset cut={} target={slot} change={nth} mode={mode}",
            index + 1
        );
        nand::ctl(&format!("arm reset data {nth} {mode} 1 {}", nand::CACHE));
    });
    panic!("commit did not trigger a reset");
}

fn recover(step: usize, header: &str, ledger: &str, old: Package, new: Package) {
    let (slot, nth, mode) = case(step - 1);
    let mut fields = header.split_whitespace();
    assert_ne!(
        fields.next().unwrap(),
        fs::read_to_string(KERNEL_BOOT).unwrap().trim()
    );
    let digest = fields.next().unwrap();
    let before = record::parse(&unhex::<64>(fields.next().unwrap()).unwrap()).unwrap();
    assert!(fields.next().is_none());
    let after = Record {
        seq: bootctl::seq::next(before.seq),
        active: slot,
        commit_time: 0,
        ..before
    };
    nand::attach();
    nand::settle();
    assert_eq!(protected(), digest);
    let raw = cache_copies();
    let prior = Some(before.encode().unwrap());
    let next = Some(after.encode().unwrap());
    let hit = match mode {
        "none" | "part" => prior.clone(),
        "parity" => None,
        "full" => next.clone(),
        _ => unreachable!(),
    };
    let expected = if nth == 1 { [prior, hit] } else { [hit, next] };
    assert_eq!(raw, expected);
    let committed = nth == 2 || mode == "full";
    let selected = if committed { after } else { before };
    let package = if committed { new } else { old };
    let rig = Rig::resumed([old, new, old], slot, "/recovered");
    let volumes = crate::volumes::Volumes::open(&rig.dir.join("volumes")).unwrap();
    let store = bootctl_ubi::UbiStore::open().unwrap();
    let approvals = bootctl_ubi::maintenance::Approvals {
        approver: &crate::trust::approver_key().verifying_key(),
        list: &rig.dir.join("approved"),
    };
    let loads = Slot::ALL.map(|s| {
        let expected = if s == slot { new } else { old };
        store.verify_slot(s, &expected, approvals).unwrap();
        if step == 1 {
            let other = if s == slot { old } else { new };
            let mut mixed = expected;
            mixed.identity.system = other.identity.system;
            for (bad, message) in [
                (other, "FIT digest mismatch"),
                (mixed, "unapproved slot package"),
            ] {
                assert_eq!(
                    store
                        .verify_slot(s, &bad, approvals)
                        .unwrap_err()
                        .to_string(),
                    message
                );
            }
            let wrong = bootctl_ubi::maintenance::Approvals {
                approver: &controller_key().verifying_key(),
                ..approvals
            };
            assert!(store.verify_slot(s, &expected, wrong).is_err());
        }
        volumes.read_back(s).unwrap() == expected
    });
    drop(store);
    assert_eq!(loads, [true; 2]);
    let c = c_boot(
        0,
        Key::None,
        raw.each_ref().map(|r| r.as_ref().map(|r| &r[..64])),
        loads,
    );
    assert!(!c.stopped && !c.trial);
    let selected_bytes = Some(selected.encode().unwrap());
    assert_eq!(c.copy, i32::from(raw[0] != selected_bytes));
    assert_eq!((c.slot, c.seq), (selected.active.index(), selected.seq));
    fs::write(rig.dir.join("boots"), "2").unwrap();
    let path = rig.dir.join("ledger");
    Ledger::create(&path).unwrap();
    fs::write(&path, ledger).unwrap();
    let open = || Controller::new(controller_key(), Ledger::open(&path).unwrap());
    let mut control = open();
    let attempts = control.ledger().attempts();
    assert_eq!(attempts.len(), 1);
    let order = attempts[0].order;
    assert_eq!(attempts[0].outcome, LedgerOutcome::Started);
    assert_eq!(
        (order.slot, order.seq, order.build),
        (slot, before.seq, new.identity)
    );
    let outcome = if committed {
        LedgerOutcome::Committed
    } else {
        LedgerOutcome::Failed
    };
    let mut previous = order.from_boot;
    for boot in 0..2 {
        let mut dev = rig.power_on();
        let running = dev.running().unwrap();
        assert_ne!(*running.boot_id(), order.from_boot);
        assert_ne!(*running.boot_id(), previous);
        previous = *running.boot_id();
        assert_eq!(running.boot().reason, BootReason::Normal);
        assert_eq!(running.boot().slot, selected.active);
        assert_eq!(running.boot().record_seq, selected.seq);
        assert_eq!(*running.build(), package.identity);
        for copy in cache_copies() {
            assert_eq!(copy, selected_bytes);
        }
        let nonce = control.query(&order.device, Instant::now()).unwrap();
        let statement = dev.statement(nonce).unwrap();
        let reply = control
            .receive(&order.device, &statement, Instant::now())
            .unwrap();
        assert_eq!(
            reply,
            if committed {
                Reply::Committed
            } else {
                Reply::Failed
            }
        );
        drop(control);
        control = open();
        assert_eq!(control.ledger().attempts().len(), 1);
        assert_eq!(control.ledger().attempts()[0].order, order);
        assert_eq!(control.ledger().attempts()[0].outcome, outcome);
        drop(dev);
        if boot == 0 {
            outage();
            for copy in cache_copies() {
                assert_eq!(copy, selected_bytes);
            }
        }
        assert_eq!(protected(), digest);
    }
    println!(
        "LAB commitreset recovered={step} running={} outcome={outcome:?}",
        selected.active
    );
}

pub fn commit_reset() {
    let old = real("old");
    let new = real("new");
    let progress = fs::read_to_string(STATE).unwrap();
    let step = if progress.is_empty() {
        0
    } else {
        let (header, ledger) = progress.split_once('\n').unwrap();
        let (number, rest) = header.split_once(' ').unwrap();
        let step = number.parse().unwrap();
        recover(step, rest, ledger, old, new);
        step
    };
    if step < CASES {
        cut(step, old, new);
    }
    println!(
        "LAB commitreset ok resets={CASES} signed_replies={}",
        2 * CASES
    );
}
