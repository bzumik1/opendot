use crate::{
    common::{device_key, identity, running, supervisor_text},
    source::Source,
};
use bootctl::{
    Slot,
    chosen::{BootInfo, BootReason},
    confirm::{Confirmer, RemoteConfirmation, STATEMENT_BYTES},
    identity::{BootId, RunningSystem},
    mem::{Fault, MemStore},
    record::{self, BuildId, RECORD_LEN, Record, SEQ_FIRST, SEQ_LAST},
    seq,
    snapshot::Snapshot,
    supervisor::{Moment, SupervisorCheck, SupervisorLink, SupervisorReport},
    txn::{
        self, CommitLink, HealthCheck, ImageEvidence, InactiveSlotLease, LocalHealth,
        OperatorApproval, Proof, TrialRequest,
    },
    uboot::{self, Action, Inputs, Key, Kind, RawRecord},
};
use ed25519_dalek::Signer;
use std::time::{Duration, Instant};

const KEYS: [Key; 3] = [Key::None, Key::Short, Key::Long];

pub fn decisions(data: &[u8]) {
    let mut source = Source::new(data);
    let input = Inputs {
        el: source.pick(&[1, 2, 3]),
        reg: source.u32(),
        key: source.pick(&KEYS),
        record_valid: source.bool(),
        record: RawRecord {
            seq: source.number() as u32,
            active_slot: source.byte() % 4,
            flags: source.byte(),
            max_fail: source.byte() % 9,
        },
    };
    let kept = !(uboot::REG_MODE_MASK | uboot::REG_STATE_MASK | uboot::REG_FAIL_MASK);
    let loads = source.byte();
    let first = uboot::decide(&input);
    let mut tried = Vec::new();
    let last = uboot::boot(&input, |slot| {
        assert!(!tried.contains(&slot), "a slot was loaded twice");
        tried.push(slot);
        loads & (1 << slot.index()) != 0
    });
    if input.el == 3 {
        assert_eq!((first.action, first.reg), (Action::Diagnostics, input.reg));
        assert!(tried.is_empty() && last.boot_info().is_none());
        return;
    }
    assert!(!tried.is_empty() && tried[0] == first.slot);
    for slot in &tried {
        assert!(
            *slot == first.committed || first.flags & slot.bootable_flag() != 0,
            "an unbootable slot was loaded"
        );
    }
    assert_eq!(last.reg & kept, input.reg & kept);
    assert_eq!(uboot::reg_fail_count(last.reg), last.fail_count);
    assert_eq!(uboot::reg_state(last.reg), last.state);
    let info = last.boot_info();
    assert_eq!(info.is_none(), last.action == Action::Stop);
    if last.action == Action::Stop {
        assert!(loads & (1 << first.committed.index()) == 0);
        return;
    }
    let info = info.expect("a booted slot");
    assert_eq!(tried.last(), Some(&info.slot));
    assert_eq!(info.trial, info.reason.is_trial());
    let asked = uboot::state_parse(uboot::reg_state(input.reg));
    if info.reason == BootReason::Trial {
        assert_eq!(asked, Some((info.slot, Kind::TrialRequest)));
    }
    let again = uboot::decide(&Inputs {
        reg: last.reg,
        key: Key::None,
        ..input
    });
    assert!(!again.trial, "a trial was started twice");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Content {
    Image { build: BuildId, healthy: bool },
    Partial,
}

struct Device {
    store: MemStore,
    reg: u32,
    slots: [Content; 2],
    boots: u32,
    boot: BootInfo,
}

struct Healthy {
    text: String,
    now: Instant,
    asked: String,
}

impl SupervisorLink for Healthy {
    fn now(&mut self) -> Result<Moment, SupervisorCheck> {
        Ok(Moment {
            monotonic: self.now,
            uptime: Duration::from_secs(201),
        })
    }

    fn ask(&mut self, request: &str) -> Result<(), SupervisorCheck> {
        request.clone_into(&mut self.asked);
        Ok(())
    }

    fn answer(&mut self, _: Duration) -> Result<String, SupervisorCheck> {
        let (kind, nonce) = self.asked.split_once(' ').ok_or(SupervisorCheck::NoReply)?;
        let text = match kind {
            "committed" => self.text.replace("committed never", "committed 201.00"),
            _ => self.text.clone(),
        };
        Ok(format!("reply {nonce}\n{text}"))
    }
}

impl CommitLink for Healthy {
    fn check_local(&mut self, _: &RunningSystem) -> Result<(), HealthCheck> {
        Ok(())
    }
}

fn evidence(build: BuildId, read: BuildId) -> ImageEvidence {
    ImageEvidence {
        manifest: identity(build),
        readback: identity(read),
        fit_system: identity(build).system,
    }
}

impl Device {
    fn copies(&self) -> [Option<Record>; 2] {
        [0, 1].map(|at| record::parse(&self.store.lebs[at]).ok())
    }

    fn check(&self) {
        let copies = self.copies();
        assert!(copies.iter().any(Option::is_some), "no valid record left");
        for record in copies.iter().flatten() {
            for slot in Slot::ALL
                .into_iter()
                .filter(|slot| record.is_bootable(*slot))
            {
                let at = usize::from(slot.index());
                match self.slots[at] {
                    Content::Image { build, .. } => assert_eq!(
                        build, record.build_id[at],
                        "slot {slot} is bootable and holds another build"
                    ),
                    Content::Partial => panic!("slot {slot} is bootable and half written"),
                }
            }
        }
    }

    fn start(&mut self, key: Key, unreadable: Option<usize>) {
        self.store.power_on();
        self.store.clear_faults();
        self.store.log.clear();
        self.store.fired = 0;
        self.check();
        let mut copies = self.copies();
        if let Some(at) = unreadable.filter(|at| copies[1 - at].is_some()) {
            copies[at] = None;
        }
        let chosen = seq::select(copies[0].map(|r| r.seq), copies[1].map(|r| r.seq));
        let record = chosen.and_then(|at| copies[at]).expect("a valid record");
        let input = Inputs {
            el: 2,
            reg: self.reg,
            key,
            record_valid: true,
            record: RawRecord {
                seq: record.seq,
                active_slot: record.active.index(),
                flags: record.flags,
                max_fail: record.max_fail,
            },
        };
        let slots = self.slots;
        let booted = uboot::boot(&input, |slot| {
            matches!(slots[usize::from(slot.index())], Content::Image { .. })
        });
        assert_ne!(booted.action, Action::Stop, "no slot boots");
        self.reg = booted.reg;
        self.boots += 1;
        self.boot = booted.boot_info().expect("a booted slot");
    }

    fn running_image(&self) -> (BuildId, bool) {
        match self.slots[usize::from(self.boot.slot.index())] {
            Content::Image { build, healthy } => (build, healthy),
            Content::Partial => panic!("a half written slot runs"),
        }
    }

    fn id(&self) -> BootId {
        let mut id = [0x42; 16];
        id[..4].copy_from_slice(&self.boots.to_le_bytes());
        id
    }

    fn running(&self) -> RunningSystem {
        running(&self.boot, &self.id(), &identity(self.running_image().0))
    }

    fn proof(&self, now: Instant) -> Proof {
        let running = self.running();
        let supervisor =
            SupervisorReport::from_parts(&supervisor_text(&running), "201.00 1.00\n", now);
        let mut snapshot =
            MemStore::with_copies(self.store.lebs[0].clone(), self.store.lebs[1].clone());
        Proof {
            health: LocalHealth {
                supervisor: supervisor.expect("a healthy report"),
                boot_completed: true,
                agent: true,
            },
            remote: remote(&running, &mut snapshot, now),
        }
    }

    fn reboot(&mut self, state: u8) {
        self.reg = uboot::reg_compose(self.reg, state, uboot::reg_fail_count(self.reg));
    }

    fn write(&mut self, source: &mut Source, lease: InactiveSlotLease) {
        let at = usize::from(lease.slot().index());
        if lease.recheck(&mut self.store, &self.boot).is_err() {
            return;
        }
        assert_ne!(lease.slot(), self.boot.slot, "the running slot is written");
        self.slots[at] = Content::Partial;
        self.check();
        if source.byte().is_multiple_of(8) {
            return;
        }
        let build = [1 + source.byte() % 6; 8];
        let wrong = source.byte().is_multiple_of(8);
        if !wrong {
            self.slots[at] = Content::Image {
                build,
                healthy: !source.byte().is_multiple_of(4),
            };
        }
        let read = if wrong { [9; 8] } else { build };
        let marked =
            txn::mark_installed(&mut self.store, &self.boot, lease, &evidence(build, read));
        assert!(!(wrong && marked.is_ok()), "a bad image was installed");
    }
}

fn remote(running: &RunningSystem, store: &mut MemStore, now: Instant) -> RemoteConfirmation {
    let controller = device_key(0xc0);
    let mut confirmer = Confirmer::new(device_key(1), controller.verifying_key());
    let snapshot = Snapshot::load(store);
    let statement = confirmer
        .statement(running, &snapshot, [7; 32], now)
        .expect("a statement");
    let message = [
        &b"opendot trial confirmation 2\0"[..],
        &statement[..STATEMENT_BYTES],
    ]
    .concat();
    confirmer
        .accept(&controller.sign(&message).to_bytes(), now)
        .expect("a confirmation")
}

fn fault(source: &mut Source) -> Fault {
    let offset = source.below(RECORD_LEN);
    let xor = 1 << (source.byte() % 8);
    match source.byte() % 9 {
        0 => Fault::PowerCutBefore,
        1 => Fault::PowerCutTorn(source.below(RECORD_LEN + 1)),
        2 => Fault::PowerCutAfter,
        3 => Fault::WriteFails,
        4 => Fault::WriteFailsLanded,
        5 => Fault::WriteLandsCorrupt { offset, xor },
        6 => Fault::ReadFails,
        7 => Fault::ReadCorrupt { offset, xor },
        _ => Fault::ReadShort(offset),
    }
}

pub fn machine(data: &[u8]) {
    let mut source = Source::new(data);
    let builds = [[1; 8], [2; 8]];
    let active = source.pick(&Slot::ALL);
    let first = Record {
        seq: (source.number() as u32).clamp(SEQ_FIRST, SEQ_LAST),
        active,
        flags: if source.bool() {
            7
        } else {
            active.bootable_flag()
        },
        max_fail: 1 + source.byte() % 7,
        commit_time: 0,
        build_id: builds,
    };
    let raw = first.encode().expect("a valid record");
    let mut device = Device {
        store: MemStore::with_copies(raw.clone(), raw),
        reg: source.u32(),
        slots: builds.map(|build| Content::Image {
            build,
            healthy: true,
        }),
        boots: 0,
        boot: BootInfo {
            slot: active,
            reason: BootReason::Normal,
            trial: false,
            fail_count: 0,
            record_seq: first.seq,
        },
    };
    device.start(Key::None, None);
    let now = Instant::now();
    let mut leases: Vec<InactiveSlotLease> = Vec::new();
    let mut requests: Vec<TrialRequest> = Vec::new();
    let mut proofs = Vec::new();
    for _ in 0..48 {
        if source.is_empty() {
            break;
        }
        if !device.store.powered {
            device.reg = 0;
            device.start(Key::None, None);
            continue;
        }
        let running = device.running();
        let (build, healthy) = device.running_image();
        let boot = device.boot;
        let before = device.copies();
        match source.byte() % 14 {
            0 if device.store.fired == 0 => {
                let at = device.store.ops() + u64::from(source.byte() % 12);
                let fault = fault(&mut source);
                device.store.inject(at, fault);
                device.store.fired = 1;
            }
            0 | 1 => {
                let _ = if boot.reason == BootReason::Trial {
                    txn::repair_trial(&mut device.store, &running)
                } else {
                    txn::repair(&mut device.store, &boot)
                };
            }
            2 => {
                let target = source.pick(&Slot::ALL);
                let readback = identity(if source.byte().is_multiple_of(8) {
                    [9; 8]
                } else {
                    build
                });
                let lease =
                    txn::begin_verified_update(&mut device.store, &running, target, &readback);
                if let Ok(lease) = lease {
                    assert!(target != boot.slot && !boot.trial && readback == *running.build());
                    leases.push(lease);
                }
            }
            3 | 4 => {
                if !leases.is_empty() {
                    let lease = leases.swap_remove(source.below(leases.len()));
                    device.write(&mut source, lease);
                }
            }
            5 => {
                let target = source.pick(&Slot::ALL);
                let wanted = identity([1 + source.byte() % 6; 8]);
                let request = txn::authorize_trial(&mut device.store, &boot, target, &wanted);
                if let Ok(request) = request {
                    assert_ne!(request.slot(), boot.slot);
                    requests.push(request);
                }
            }
            6 => {
                if !requests.is_empty() {
                    let request = requests.swap_remove(source.below(requests.len()));
                    device.reboot(uboot::state(request.slot(), Kind::TrialRequest));
                    device.start(Key::None, None);
                }
            }
            7 if healthy => proofs.push((device.boots, device.proof(now))),
            7 | 8 => {
                if !proofs.is_empty() {
                    let (made, proof) = &proofs[source.below(proofs.len())];
                    let mut link = Healthy {
                        text: supervisor_text(&running)
                            .replace("checked 200.00", "checked 201.00")
                            .replace("fed 200.01", "fed 201.00"),
                        now,
                        asked: String::new(),
                    };
                    let store = &mut device.store;
                    let report = if boot.trial {
                        txn::commit_trial(store, &running, proof, &mut link, 1)
                    } else {
                        let approval = OperatorApproval {
                            boot_id: *running.boot_id(),
                        };
                        txn::adopt_running(store, &running, &approval, proof, &mut link, 1)
                    };
                    if let Ok(report) = report {
                        assert_eq!(*made, device.boots, "an old proof was accepted");
                        assert_eq!(report.record.active, boot.slot);
                        assert_eq!(device.copies(), [Some(report.record); 2]);
                    }
                }
            }
            9 => {
                device.reboot(uboot::STATE_ORDERLY);
                device.start(Key::None, None);
            }
            10 => device.start(Key::None, None),
            11 => {
                device.reg = 0;
                device.start(Key::None, None);
            }
            12 => {
                device.reg = source.u32();
                let key = source.pick(&KEYS);
                device.start(key, None);
            }
            _ => {
                let unreadable = usize::from(source.byte() % 2);
                device.start(Key::None, Some(unreadable));
            }
        }
        device.check();
        if device
            .store
            .log
            .iter()
            .all(|op| op.kind == bootctl::mem::OpKind::Read)
        {
            assert_eq!(
                device.copies(),
                before,
                "the record changed without a write"
            );
        }
    }
}
