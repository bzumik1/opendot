use super::bench::{Fake, Log, ask, daemon, identity, records, running};
use crate::{scratch::Scratch, source::Source};
use bootctl::{
    Slot, Snapshot,
    approved::{Approved, Builds, body, signed_message, with_signature},
    confirm::SigningKey,
    identity::{BootId, hex},
    mem::{Fault, MemStore, OpKind},
    uboot_ota::Flash,
};
use bootctl_ubi::control::{daemon::Daemon, wire::Reply};
use ed25519_dalek::Signer;
use std::{
    cell::RefCell,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

const ID: BootId = [7; 16];
const STEPS: usize = 24;

fn approver() -> SigningKey {
    SigningKey::from_bytes(&[3; 32])
}

fn list(key: &SigningKey, sequence: u64, versions: &[u8]) -> Vec<u8> {
    let mut builds = Builds::default();
    for n in versions {
        builds
            .add(&[
                &format!("v{n}"),
                "4096",
                &hex(&[*n; 32]),
                "4096",
                &hex(&[*n; 32]),
            ])
            .unwrap();
    }
    let text = body(sequence, &builds);
    with_signature(&text, &key.sign(&signed_message(&text)).to_bytes())
}

struct Rig {
    store: Rc<RefCell<MemStore>>,
    path: PathBuf,
    reason: &'static str,
    base: Instant,
    log: Rc<Log>,
    daemon: Daemon<Fake<Absent>>,
}

struct Mark {
    copies: Snapshot,
    changes: usize,
    fired: u32,
}

fn build(
    store: &Rc<RefCell<MemStore>>,
    path: &Path,
    reason: &str,
    log: &Rc<Log>,
) -> Daemon<Fake<Absent>> {
    let approver = approver().verifying_key();
    daemon(store, None, running(reason, 7), approver, path, log)
}

#[derive(Clone)]
struct Absent;

impl Flash for Absent {
    fn guard(&mut self) -> io::Result<String> {
        Err(io::Error::other("absent"))
    }

    fn running(&mut self) -> io::Result<Option<[u8; 32]>> {
        Err(io::Error::other("absent"))
    }

    fn os_committed(&mut self) -> io::Result<bool> {
        Err(io::Error::other("absent"))
    }

    fn loader(&mut self, _: Slot) -> io::Result<Vec<u8>> {
        Err(io::Error::other("absent"))
    }

    fn erase(&mut self, _: Slot, _: usize) -> io::Result<()> {
        Err(io::Error::other("absent"))
    }

    fn put(&mut self, _: Slot, _: usize, _: &[u8]) -> io::Result<()> {
        Err(io::Error::other("absent"))
    }

    fn misc(&mut self) -> io::Result<Vec<u8>> {
        Err(io::Error::other("absent"))
    }

    fn put_misc(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::Error::other("absent"))
    }

    fn reserve(&mut self, _: usize) -> io::Result<Vec<u8>> {
        Err(io::Error::other("absent"))
    }

    fn erase_reserves(&mut self) -> io::Result<()> {
        Err(io::Error::other("absent"))
    }

    fn bl2(&mut self, _: u32) -> io::Result<[[u8; 32]; bootctl::uboot_ota::BL2_COPIES]> {
        Err(io::Error::other("absent"))
    }

    fn coprocessors_match(&mut self) -> io::Result<bool> {
        Err(io::Error::other("absent"))
    }
}

impl Rig {
    fn restart(&mut self) {
        self.store.borrow_mut().power_on();
        self.log = Log::new(self.base);
        self.daemon = build(&self.store, &self.path, self.reason, &self.log);
    }

    fn changes(&self) -> usize {
        self.store
            .borrow()
            .log
            .iter()
            .filter(|op| op.kind != OpKind::Read)
            .count()
    }

    fn copies(&self) -> Snapshot {
        let [first, second] = self.store.borrow().lebs.clone();
        Snapshot::load(&mut MemStore::with_copies(first, second))
    }

    fn mark(&self) -> Mark {
        Mark {
            copies: self.copies(),
            changes: self.changes(),
            fired: self.store.borrow().fired,
        }
    }

    fn only_repaired(&self, mark: &Mark, request: &str) {
        let fired = self.store.borrow().fired - mark.fired;
        let sound = mark.copies.consistent();
        let copies = self.copies();
        let newest = copies.newest_raw();
        let lost = newest.is_none() && !sound && fired >= 3;
        assert!(
            newest == mark.copies.newest_raw() || lost,
            "{request} changed the record"
        );
        assert!(
            self.changes() - mark.changes <= usize::from(fired > 0 || !sound),
            "{request} wrote"
        );
    }

    fn repairs_the_stale_copy(&self) {
        let [first, second] = self.store.borrow().lebs.clone();
        let store = Rc::new(RefCell::new(MemStore::with_copies(first, second)));
        let log = Log::new(self.base);
        let mut fresh = build(&store, &self.path, self.reason, &log);
        for wait in [0, 5, 10] {
            log.pass(wait);
            fresh.tick();
        }
        let copies = Snapshot::load(&mut *store.borrow_mut());
        assert!(copies.consistent(), "a fresh daemon left a stale copy");
    }

    fn stored(&self) -> Option<Vec<u8>> {
        fs::read(&self.path).ok()
    }

    fn ask(&mut self, bytes: &[u8]) -> Reply {
        ask(&mut self.daemon, bytes)
    }
}

fn slot_name(slot: Slot) -> &'static str {
    match slot {
        Slot::A => "a",
        Slot::B => "b",
    }
}

fn fault(source: &mut Source) -> Fault {
    let offset = source.below(64);
    let xor = source.byte() | 1;
    match source.below(9) {
        0 => Fault::PowerCutBefore,
        1 => Fault::PowerCutTorn(source.below(128)),
        2 => Fault::PowerCutAfter,
        3 => Fault::WriteFails,
        4 => Fault::WriteFailsLanded,
        5 => Fault::WriteLandsCorrupt { offset, xor },
        6 => Fault::ReadFails,
        7 => Fault::ReadCorrupt { offset, xor },
        _ => Fault::ReadShort(source.below(128)),
    }
}

fn versions(source: &mut Source) -> &'static [u8] {
    source.pick(&[
        &[1u8][..],
        &[1, 2][..],
        &[1, 2, 3][..],
        &[2][..],
        &[2, 3][..],
        &[1, 3][..],
    ])
}

fn approve(line_length: isize, payload: &[u8]) -> Vec<u8> {
    let mut bytes = format!(
        "approve {}\n",
        payload.len().saturating_add_signed(line_length)
    )
    .into_bytes();
    bytes.extend_from_slice(payload);
    bytes
}

fn identity_fields(n: u8) -> String {
    format!("{} 4096 {}", hex(&[n; 32]), hex(&[n; 32]))
}

pub fn run(data: &[u8]) {
    let mut source = Source::new(data);
    let scratch = Scratch::new().unwrap();
    let path = scratch.path().join("approved");
    let reason = source.pick(&["normal", "normal", "trial"]);
    let mut valid: Vec<(u64, Vec<u8>)> = Vec::new();
    let start = source.byte();
    if start & 1 == 1 {
        let held = list(&approver(), 1, &[1, 2]);
        fs::write(&path, &held).unwrap();
        valid.push((1, held));
    }
    let store = records();
    if start & 2 != 0 {
        store.borrow_mut().lebs[usize::from(start >> 2 & 1)][0] ^= 1;
    }
    let base = Instant::now();
    let log = Log::new(base);
    let mut rig = Rig {
        daemon: build(&store, &path, reason, &log),
        store,
        path,
        reason,
        base,
        log,
    };
    let mut last_sequence = valid.first().map_or(0, |(sequence, _)| *sequence);
    let mut armed = false;
    for _ in 0..STEPS {
        if source.is_empty() {
            break;
        }
        let before_list = rig.stored();
        let before = rig.mark();
        let before_restarts = rig.log.restarts.borrow().len();
        let held = rig.daemon.restarting();
        let mut expect_quiet = false;
        let mut foreign = false;
        let mut payload: Option<Vec<u8>> = None;
        let mut running_slot = false;
        let op = source.below(16);
        let reply = match op {
            0 | 1 => {
                let sequence = source.pick(&[1u64, 2, 3, 3, 5]);
                let text = list(&approver(), sequence, versions(&mut source));
                valid.push((sequence, text.clone()));
                payload = Some(text.clone());
                rig.ask(&approve(0, &text))
            }
            2 => {
                let sequence = source.pick(&[1u64, 2, 3, 5]);
                let mut text = list(&approver(), sequence, versions(&mut source));
                let pristine = text.clone();
                match source.below(5) {
                    0 => {
                        let at = source.below(text.len());
                        text[at] ^= 1 << source.below(8);
                    }
                    1 => text = list(&SigningKey::from_bytes(&[4; 32]), sequence, &[1, 2]),
                    2 => text.truncate(text.len() - source.below(text.len()).max(1)),
                    3 => text.extend_from_slice(source.block()),
                    _ => {}
                }
                let shift = source.pick(&[0isize, 0, 1, -1]);
                if text == pristine {
                    valid.push((sequence, text.clone()));
                }
                payload = Some(text.clone());
                rig.ask(&approve(shift, &text))
            }
            3 => {
                let nonce = source.array::<32>();
                rig.ask(format!("statement {}\n", hex(&nonce)).as_bytes())
            }
            4 => {
                let signature = source.array::<64>();
                let reply = rig.ask(format!("confirm {}\n", hex(&signature)).as_bytes());
                assert!(
                    !matches!(reply, Reply::Ok(_)),
                    "a random signature confirmed a trial"
                );
                rig.only_repaired(&before, "a refused confirmation");
                reply
            }
            5 => {
                let slot = source.pick(&[Slot::A, Slot::B, Slot::B]);
                let n = source.pick(&[1u8, 2, 3]);
                running_slot = slot == Slot::A;
                rig.ask(
                    format!(
                        "retained {} {} {}\n",
                        hex(&ID),
                        slot_name(slot),
                        identity_fields(n)
                    )
                    .as_bytes(),
                )
            }
            6 => {
                let slot = source.pick(&[Slot::A, Slot::B, Slot::B]);
                let seq = source.pick(&[5u32, 5, 4, 6]);
                let n = source.pick(&[1u8, 2, 3]);
                let verb = source.pick(&["try", "try", "try-retained"]);
                running_slot = slot == Slot::A;
                rig.ask(
                    format!(
                        "{verb} {} {} {seq} {}\n",
                        hex(&ID),
                        slot_name(slot),
                        identity_fields(n)
                    )
                    .as_bytes(),
                )
            }
            7 => rig.ask(format!("reboot {}\n", hex(&ID)).as_bytes()),
            8 => {
                foreign = true;
                let mut other = ID;
                other[source.below(16)] ^= source.byte() | 1;
                let slot = slot_name(source.pick(&[Slot::A, Slot::B]));
                let n = source.pick(&[1u8, 2]);
                let line = match source.below(3) {
                    0 => format!("reboot {}\n", hex(&other)),
                    1 => format!("retained {} {slot} {}\n", hex(&other), identity_fields(n)),
                    _ => format!("try {} {slot} 5 {}\n", hex(&other), identity_fields(n)),
                };
                rig.ask(line.as_bytes())
            }
            9 => {
                let id = source.array::<16>();
                let reply = rig.ask(format!("reach {}\n", hex(&id)).as_bytes());
                assert_eq!(
                    reply,
                    if held {
                        Reply::refused("restarting")
                    } else {
                        Reply::Ok(hex(&id))
                    }
                );
                reply
            }
            10 => {
                rig.daemon.tick();
                Reply::ok()
            }
            11 => {
                let step = source.pick(&[1u64, 6, 30, 100, 400, 4000]);
                let now = rig.log.ahead.get();
                rig.log.ahead.set(now + Duration::from_secs(step));
                Reply::ok()
            }
            12 => {
                let at = rig.store.borrow().ops() + source.below(6) as u64;
                let fault = fault(&mut source);
                rig.store.borrow_mut().inject(at, fault);
                armed = true;
                continue;
            }
            13 => {
                rig.restart();
                Reply::ok()
            }
            14 => {
                rig.log.no_restart.set(source.bool());
                Reply::ok()
            }
            _ => {
                expect_quiet = true;
                let line = match source.below(3) {
                    0 => format!("uboot-statement {}\n", hex(&source.array::<32>())),
                    1 => format!("uboot-try {} b {}\n", hex(&ID), hex(source.block())),
                    _ => format!("uboot-confirm {}\n", hex(&source.array::<64>())),
                };
                rig.ask(line.as_bytes())
            }
        };
        let faulted = armed && rig.store.borrow().fired != before.fired;
        armed = false;
        rig.store.borrow_mut().clear_faults();
        if held && matches!(op, 0 | 1 | 3..=9) {
            assert_eq!(
                reply,
                Reply::refused("restarting"),
                "a request was served during a restart"
            );
            assert_eq!(rig.changes(), before.changes);
        }
        if expect_quiet {
            assert!(!matches!(reply, Reply::Ok(_)), "a loader request worked");
            rig.only_repaired(&before, "a loader request");
        }
        if foreign {
            let answer = if held { "restarting" } else { "another-boot" };
            assert_eq!(reply, Reply::refused(answer));
            assert_eq!(
                rig.changes(),
                before.changes,
                "another boot changed the record"
            );
            assert_eq!(rig.log.restarts.borrow().len(), before_restarts);
        }
        if running_slot {
            assert!(
                !matches!(reply, Reply::Ok(_)),
                "the running slot was offered for a trial"
            );
            assert_eq!(rig.log.restarts.borrow().len(), before_restarts);
        }
        let after_list = rig.stored();
        match payload {
            Some(text) if matches!(reply, Reply::Ok(_)) => {
                assert_eq!(
                    after_list.as_deref(),
                    Some(&text[..]),
                    "an approval was not stored"
                );
            }
            Some(_) => assert_eq!(after_list, before_list, "a refused approval wrote"),
            None => assert_eq!(after_list, before_list, "a request changed the list"),
        }
        if let Some(stored) = &after_list {
            let found = valid.iter().find(|(_, text)| text == stored);
            let (sequence, _) = found.expect("a list without the approver's signature was stored");
            assert!(
                *sequence >= last_sequence,
                "an older list replaced a newer one"
            );
            last_sequence = *sequence;
            let list = Approved::open(&approver().verifying_key(), stored).unwrap();
            assert!(
                list.builds
                    .by_fit(&identity(1).fit_sha256)
                    .is_some_and(|p| p.identity == identity(1)),
                "a list without the running build was stored"
            );
        }
        let snapshot = {
            let mut store = rig.store.borrow_mut();
            store.power_on();
            Snapshot::load(&mut *store)
        };
        if let Some(newest) = snapshot.newest() {
            assert_eq!(
                newest.build_id[0],
                identity(1).system.build_id(),
                "the running slot was rewritten"
            );
            assert!(newest.seq >= 5);
            if rig.reason == "normal" && !snapshot.consistent() {
                rig.repairs_the_stale_copy();
            }
        }
        if faulted || !rig.store.borrow().powered {
            let probe_log = Log::new(base);
            rig.store.borrow_mut().power_on();
            let mut probe = build(&rig.store, &rig.path, rig.reason, &probe_log);
            let reach = ask(&mut probe, format!("reach {}\n", hex(&ID)).as_bytes());
            assert_eq!(reach, Reply::Ok(hex(&ID)));
            let reboot = ask(&mut probe, format!("reboot {}\n", hex(&ID)).as_bytes());
            assert_eq!(
                reboot,
                Reply::ok(),
                "a fresh daemon does not answer after a failed write"
            );
            rig.restart();
        }
    }
}
