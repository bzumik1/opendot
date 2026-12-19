mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use bootctl::chosen::{BootInfo, BootReason, ChosenError};
use bootctl::confirm::{ConfirmError, Confirmer, RemoteConfirmation};
use bootctl::control::{ControlError, Controller, Item, Ledger, Order, Outcome, Recovery, Reply};
use bootctl::file::{FileStore, leb_path};
use bootctl::identity::{BuildIdentity, IdentityError, RunningSystem, SystemId};
use bootctl::record::{self, Record};
use bootctl::slot::Slot;
use bootctl::snapshot::Snapshot;
use bootctl::store::RecordStore;
use bootctl::txn::{self, CommitReport, ImageEvidence, OperatorApproval, Proof, Refusal, TxnError};
use common::{
    HealthyLink, boot_id, confirm_by_hand, controller_key, device_key, health, hex, info,
    record as slot_record,
};

const FIXTURE: &str = include_str!("data/handover.txt");

const NORMAL_A: &str = "normal-a";
const TRIAL_B: &str = "trial-b";
const NORMAL_B: &str = "normal-b";
const TRIAL_FAILED_A: &str = "trial-failed-a";
const TRIAL_NOT_LOADED_A: &str = "trial-load-failed-a";
const FALLBACK_A: &str = "fallback-a";
const FALLBACK_B: &str = "fallback-b";
const MANUAL: &str = "manual-a";
const FALLBACK_B_AFTER_FAILURES: &str = "fallback-b-after-failures";
const NO_RECORD_A: &str = "no-record-a";
const REPLACED_B: &str = "replaced-b";
const RUNS: [&str; 11] = [
    NORMAL_A,
    TRIAL_B,
    NORMAL_B,
    TRIAL_FAILED_A,
    TRIAL_NOT_LOADED_A,
    FALLBACK_A,
    FALLBACK_B,
    MANUAL,
    FALLBACK_B_AFTER_FAILURES,
    NO_RECORD_A,
    REPLACED_B,
];

const FIT: &str = "opendot,fit-sha256";

fn unhex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2));
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn values<'a>(block: &'a str, key: &str) -> Vec<&'a str> {
    block
        .lines()
        .filter_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
        .collect()
}

fn value<'a>(block: &'a str, key: &str) -> &'a str {
    let all = values(block, key);
    assert_eq!(all.len(), 1, "{key}");
    all[0]
}

fn text(block: &str, key: &str) -> String {
    values(block, key)
        .iter()
        .map(|l| format!("{l}\n"))
        .collect()
}

fn inputs() -> &'static str {
    FIXTURE.split("\n\n").next().unwrap()
}

fn runs() -> impl Iterator<Item = &'static str> {
    FIXTURE.split("\n\n").skip(1)
}

fn block(run: &str) -> &'static str {
    runs().find(|b| value(b, "run") == run).unwrap()
}

fn system() -> SystemId {
    SystemId::from_manifest(&text(inputs(), "pair-manifest")).unwrap()
}

fn exported_record(name: &str) -> Record {
    record::parse(&unhex(value(inputs(), name))).unwrap()
}

#[derive(Clone)]
struct Boot {
    chosen: BTreeMap<String, Vec<u8>>,
    boot_id: String,
    stage1: Option<String>,
}

impl Boot {
    fn of(run: &str) -> Boot {
        let block = block(run);
        Boot {
            chosen: values(block, "chosen")
                .into_iter()
                .map(|l| {
                    let (name, raw) = l.split_once(' ').unwrap();
                    (name.to_owned(), unhex(raw))
                })
                .collect(),
            boot_id: text(block, "boot-id"),
            stage1: Some(text(block, "running-system")),
        }
    }

    fn with(mut self, name: &str, raw: &[u8]) -> Boot {
        assert!(self.chosen.insert(name.to_owned(), raw.to_vec()).is_some());
        self
    }

    fn without(mut self, name: &str) -> Boot {
        assert!(self.chosen.remove(name).is_some());
        self
    }

    fn with_system(mut self, system: &SystemId) -> Boot {
        let stage1 = self.stage1.as_mut().unwrap();
        let (kept, _) = stage1.split_once("bytes ").unwrap();
        *stage1 = format!(
            "{kept}bytes {}\nsha256 {}\n",
            system.bytes,
            hex(&system.sha256)
        );
        self
    }

    fn read(&self, dir: &Path) -> Result<RunningSystem, IdentityError> {
        let _ = fs::remove_dir_all(dir);
        fs::create_dir_all(dir.join("chosen")).unwrap();
        for (name, raw) in &self.chosen {
            fs::write(dir.join("chosen").join(name), raw).unwrap();
        }
        fs::write(dir.join("boot_id"), &self.boot_id).unwrap();
        if let Some(stage1) = &self.stage1 {
            fs::write(dir.join("running-system"), stage1).unwrap();
        }
        RunningSystem::read_from(
            &dir.join("chosen"),
            &dir.join("boot_id"),
            &dir.join("running-system"),
        )
    }
}

fn fit_of(run: &str) -> [u8; 32] {
    Boot::of(run).chosen[FIT].as_slice().try_into().unwrap()
}

fn build_of(run: &str) -> BuildIdentity {
    BuildIdentity {
        fit_sha256: fit_of(run),
        system: system(),
    }
}

fn other_system() -> SystemId {
    let mut other = system();
    other.sha256[31] ^= 1;
    other
}

struct Unit {
    dir: PathBuf,
    store: FileStore,
    confirmer: Confirmer,
    control: Controller,
    order: Order,
}

impl Unit {
    fn installed(name: &str) -> Unit {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("handover-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let base = slot_record(3, Slot::A, [system().build_id(), [0xee; 8]])
            .encode()
            .unwrap();
        let mut store = FileStore::create(&dir.join("cache")).unwrap();
        store.change(0, &base).unwrap();
        store.change(1, &base).unwrap();

        let installing = info(Slot::A, BootReason::Normal, 3);
        let build = build_of(TRIAL_B);
        let lease = txn::begin_update(&mut store, &installing, Slot::B).unwrap();
        let evidence = ImageEvidence {
            manifest: build,
            readback: build,
            fit_system: build.system,
        };
        let rec = txn::mark_installed(&mut store, &installing, lease, &evidence).unwrap();
        let key = device_key(1);
        let order = Order {
            device: key.verifying_key().to_bytes(),
            from_boot: boot_id(1),
            slot: Slot::B,
            seq: rec.seq,
            build,
        };
        let mut control = Controller::new(
            controller_key(),
            Ledger::create(&dir.join("ledger")).unwrap(),
        );
        control.begin(&order).unwrap();
        txn::authorize_trial(&mut store, &installing, Slot::B, &build).unwrap();
        Unit {
            dir,
            store,
            confirmer: Confirmer::new(key, controller_key().verifying_key()),
            control,
            order,
        }
    }

    fn committed(name: &str) -> Unit {
        let mut unit = Unit::installed(name);
        let now = Instant::now();
        let running = unit.boots(TRIAL_B);
        let remote = unit.confirmed(&running, now);
        unit.commit(&running, &proof(&running, remote, now), now)
            .unwrap();
        let running = unit.boots(NORMAL_B);
        assert!(matches!(unit.report(&running, now), Ok(Reply::Committed)));
        assert_eq!(unit.outcome(), Outcome::Committed);
        unit
    }

    fn start(&mut self, boot: &Boot) -> RunningSystem {
        self.confirmer = Confirmer::new(device_key(1), controller_key().verifying_key());
        boot.read(&self.dir.join("boot")).unwrap()
    }

    fn boots(&mut self, run: &str) -> RunningSystem {
        self.start(&Boot::of(run))
    }

    fn record(&mut self) -> Record {
        let snap = Snapshot::load(&mut self.store);
        assert!(snap.consistent());
        *snap.newest().unwrap()
    }

    fn state(&self) -> [Vec<u8>; 2] {
        [0, 1].map(|l| fs::read(leb_path(&self.dir.join("cache"), l)).unwrap())
    }

    fn statement(&mut self, running: &RunningSystem, now: Instant) -> Vec<u8> {
        let nonce = self.control.query(&self.order.device, now).unwrap();
        let snap = Snapshot::load(&mut self.store);
        self.confirmer
            .statement(running, &snap, nonce, now)
            .unwrap()
            .to_vec()
    }

    fn report(&mut self, running: &RunningSystem, now: Instant) -> Result<Reply, ControlError> {
        let statement = self.statement(running, now);
        self.control.receive(&self.order.device, &statement, now)
    }

    fn confirmed(&mut self, running: &RunningSystem, now: Instant) -> RemoteConfirmation {
        match self.report(running, now).unwrap() {
            Reply::Confirm(c) => self.confirmer.accept(&c, now).unwrap(),
            other => panic!("not confirmed: {other:?}"),
        }
    }

    fn confirmed_by_a_faulty_controller(
        &mut self,
        running: &RunningSystem,
        now: Instant,
    ) -> RemoteConfirmation {
        let statement = self.statement(running, now);
        self.confirmer
            .accept(&confirm_by_hand(&controller_key(), &statement), now)
            .unwrap()
    }

    fn commit(
        &mut self,
        running: &RunningSystem,
        proof: &Proof,
        now: Instant,
    ) -> Result<CommitReport, TxnError> {
        let mut link = HealthyLink::new(running, now);
        txn::commit_trial(&mut self.store, running, proof, &mut link, 0)
    }

    fn outcome(&self) -> Outcome {
        self.control.ledger().attempts().last().unwrap().outcome
    }
}

fn proof(running: &RunningSystem, remote: RemoteConfirmation, now: Instant) -> Proof {
    Proof {
        health: health(running, now),
        remote,
    }
}

fn refused(r: Result<CommitReport, TxnError>) -> Refusal {
    match r {
        Err(TxnError::Refused(x)) => x,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn scratch(name: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("handover-{name}"))
}

#[test]
fn the_fixture_is_one_build_with_two_fits() {
    let inputs = inputs();
    assert_eq!(value(inputs, "stage1-init"), value(inputs, "pair-init"));
    assert_eq!(
        runs().map(|r| value(r, "run")).collect::<Vec<_>>(),
        RUNS.to_vec()
    );
    for run in runs() {
        if value(run, "run") == MANUAL {
            assert!(values(run, "fit").is_empty());
            assert_eq!(value(run, "one-build"), "no");
            continue;
        }
        assert_eq!(value(run, "fit-kernel"), value(inputs, "pair-image"));
        assert_eq!(value(run, "fit-dtb"), value(inputs, "pair-dtb"));
        assert_eq!(value(run, "one-build"), "yes");
    }
    let (a, b) = (fit_of(NORMAL_A), fit_of(TRIAL_B));
    assert_ne!(a, b);
    for (run, fit) in [
        (NORMAL_B, b),
        (TRIAL_FAILED_A, a),
        (TRIAL_NOT_LOADED_A, a),
        (FALLBACK_A, a),
        (FALLBACK_B, b),
        (FALLBACK_B_AFTER_FAILURES, b),
        (NO_RECORD_A, a),
        (REPLACED_B, a),
    ] {
        assert_eq!(fit_of(run), fit, "{run}");
    }
    let build = system().build_id();
    for name in ["rec-a", "rec-b"] {
        let rec = exported_record(name);
        assert_eq!(rec.build_id, [build; 2]);
        assert!(rec.is_bootable(Slot::A) && rec.is_bootable(Slot::B));
    }
}

#[test]
fn every_export_with_a_fit_hash_gives_the_identity_of_that_fit() {
    let dir = scratch("every");
    let mut seen = 0;
    for run in runs() {
        let name = value(run, "run");
        let read = Boot::of(name).read(&dir);
        let Some(fit) = values(run, "fit").first().copied() else {
            assert_eq!(name, MANUAL);
            assert!(matches!(read, Err(IdentityError::NoFitIdentity)));
            continue;
        };
        let running = read.unwrap();
        assert_eq!(
            hex(&running.build().fit_sha256),
            fit.rsplit(' ').next().unwrap()
        );
        assert_eq!(running.build().system, system());
        seen += 1;
    }
    assert_eq!(seen, RUNS.len() - 1);
}

#[test]
fn the_exports_are_the_boots_the_scenarios_take_them_for() {
    let boot = |slot, reason, fail_count, record_seq| BootInfo {
        slot,
        reason,
        trial: reason == BootReason::Trial,
        fail_count,
        record_seq,
    };
    for (run, expected) in [
        (NORMAL_A, boot(Slot::A, BootReason::Normal, 0, 5)),
        (NORMAL_B, boot(Slot::B, BootReason::Normal, 0, 6)),
        (FALLBACK_B, boot(Slot::B, BootReason::Fallback, 0, 5)),
        (FALLBACK_A, boot(Slot::A, BootReason::Fallback, 0, 6)),
        (TRIAL_B, boot(Slot::B, BootReason::Trial, 0, 5)),
        (TRIAL_FAILED_A, boot(Slot::A, BootReason::TrialFailed, 0, 5)),
        (REPLACED_B, boot(Slot::B, BootReason::Normal, 0, 6)),
        (
            TRIAL_NOT_LOADED_A,
            boot(Slot::A, BootReason::TrialLoadFailed, 0, 5),
        ),
        (
            FALLBACK_B_AFTER_FAILURES,
            boot(Slot::B, BootReason::Fallback, 3, 5),
        ),
        (NO_RECORD_A, boot(Slot::A, BootReason::NoRecord, 0, 0)),
    ] {
        let running = Boot::of(run).read(&scratch("boots")).unwrap();
        assert_eq!(*running.boot(), expected, "{run}");
    }
}

#[test]
fn a_trial_is_confirmed_once_and_committed() {
    let mut unit = Unit::installed("trial");
    let now = Instant::now();
    let same_boot_decision = |ours: Record, theirs: Record| {
        assert_eq!(
            (
                ours.seq,
                ours.active,
                ours.flags,
                ours.max_fail,
                ours.build_id
            ),
            (
                theirs.seq,
                theirs.active,
                theirs.flags,
                theirs.max_fail,
                theirs.build_id
            )
        );
    };
    same_boot_decision(unit.record(), exported_record("rec-a"));

    let running = unit.boots(TRIAL_B);
    assert_eq!(*running.build(), unit.order.build);
    let statement = unit.statement(&running, now);
    let device = unit.order.device;
    let Reply::Confirm(c) = unit.control.receive(&device, &statement, now).unwrap() else {
        panic!();
    };
    assert!(matches!(
        unit.control.receive(&device, &statement, now),
        Err(ControlError::NoQuery)
    ));
    let remote = unit.confirmer.accept(&c, now).unwrap();
    assert_eq!(
        unit.confirmer.accept(&c, now),
        Err(ConfirmError::NothingPending)
    );
    assert_eq!(*remote.seen(), running);
    let proof = proof(&running, remote, now);
    unit.commit(&running, &proof, now).unwrap();
    same_boot_decision(unit.record(), exported_record("rec-b"));
    let committed = unit.state();
    assert_eq!(
        refused(unit.commit(&running, &proof, now)),
        Refusal::AlreadyCommitted
    );

    let after = unit.boots(NORMAL_B);
    assert!(matches!(unit.report(&after, now), Ok(Reply::Committed)));
    assert_eq!(unit.outcome(), Outcome::Committed);
    unit.statement(&after, now);
    assert_eq!(
        unit.confirmer.accept(&c, now),
        Err(ConfirmError::BadSignature)
    );
    assert_eq!(
        refused(unit.commit(&after, &proof, now)),
        Refusal::NotAnUpdateTrial
    );
    assert_eq!(unit.state(), committed);
}

#[test]
fn a_fallback_after_the_commit_fails_the_build_and_is_adopted_by_hand() {
    let mut unit = Unit::committed("late-fallback");
    let now = Instant::now();
    let running = unit.boots(FALLBACK_A);
    assert!(matches!(unit.report(&running, now), Ok(Reply::Failed)));
    let order = unit.order;
    assert!(matches!(
        unit.control.begin(&order),
        Err(ControlError::BuildFailed)
    ));

    let expected = Recovery {
        boot_id: *running.boot_id(),
        slot: Slot::A,
        build: build_of(NORMAL_A),
    };
    let wrong = Recovery {
        build: order.build,
        ..expected
    };
    let statement = unit.statement(&running, now);
    assert!(matches!(
        unit.control
            .confirm_recovery(&order.device, &wrong, &statement, now),
        Err(ControlError::Mismatch(Item::Build))
    ));
    let statement = unit.statement(&running, now);
    let c = unit
        .control
        .confirm_recovery(&order.device, &expected, &statement, now)
        .unwrap();
    let proof = proof(&running, unit.confirmer.accept(&c, now).unwrap(), now);
    let approval = OperatorApproval {
        boot_id: *running.boot_id(),
    };
    let before = unit.state();
    assert_eq!(
        refused(unit.commit(&running, &proof, now)),
        Refusal::NotAnUpdateTrial
    );
    assert_eq!(unit.state(), before);
    let mut link = HealthyLink::new(&running, now);
    txn::adopt_running(&mut unit.store, &running, &approval, &proof, &mut link, 0).unwrap();
    let rec = unit.record();
    assert_eq!((rec.seq, rec.active), (7, Slot::A));
    assert!(!rec.is_bootable(Slot::B));
}

#[test]
fn a_trial_that_reset_or_did_not_load_commits_nothing() {
    for run in [TRIAL_FAILED_A, TRIAL_NOT_LOADED_A] {
        let mut unit = Unit::installed(run);
        let before = unit.state();
        let now = Instant::now();
        let running = unit.boots(run);
        assert_eq!(*running.build(), build_of(NORMAL_A));
        assert!(matches!(unit.report(&running, now), Ok(Reply::Failed)));
        assert_eq!(unit.outcome(), Outcome::Failed);
        let remote = unit.confirmed_by_a_faulty_controller(&running, now);
        assert_eq!(
            refused(unit.commit(&running, &proof(&running, remote, now), now)),
            Refusal::NotAnUpdateTrial
        );
        assert_eq!(unit.state(), before);
        let order = unit.order;
        assert!(matches!(
            unit.control.begin(&order),
            Err(ControlError::BuildFailed)
        ));
        let lease = txn::begin_update(&mut unit.store, running.boot(), Slot::B).unwrap();
        assert_eq!(lease.slot(), Slot::B);
    }
}

#[test]
fn a_confirmation_of_the_trial_is_worth_nothing_after_its_reset() {
    for run in [TRIAL_FAILED_A, FALLBACK_B, REPLACED_B] {
        let mut unit = Unit::installed("reset");
        let before = unit.state();
        let now = Instant::now();
        let trial = unit.boots(TRIAL_B);
        let remote = unit.confirmed(&trial, now);
        let running = unit.boots(run);
        let proof = proof(&running, remote, now);
        assert_eq!(
            refused(unit.commit(&running, &proof, now)),
            Refusal::NotAnUpdateTrial
        );
        assert_eq!(unit.state(), before);
    }
}

#[test]
fn the_right_build_in_a_fallback_is_not_a_trial() {
    for run in [FALLBACK_B, FALLBACK_B_AFTER_FAILURES] {
        let mut unit = Unit::installed("fallback-b");
        let before = unit.state();
        let now = Instant::now();
        let running = unit.boots(run);
        assert_eq!(*running.build(), unit.order.build);
        assert!(matches!(
            unit.report(&running, now),
            Err(ControlError::Mismatch(Item::BootReason))
        ));
        let remote = unit.confirmed_by_a_faulty_controller(&running, now);
        assert_eq!(
            refused(unit.commit(&running, &proof(&running, remote, now), now)),
            Refusal::NotAnUpdateTrial
        );
        assert_eq!(unit.state(), before);
    }
}

#[test]
fn another_fit_or_system_in_the_trial_is_not_confirmed() {
    let trial = Boot::of(TRIAL_B);
    let mut one_bit = fit_of(TRIAL_B);
    one_bit[31] ^= 1;
    let mut swaps: Vec<Boot> = [fit_of(NORMAL_A), one_bit]
        .into_iter()
        .map(|fit| trial.clone().with(FIT, &fit))
        .collect();
    swaps.push(trial.clone().with_system(&other_system()));
    swaps.push(trial.clone().with_system(&SystemId {
        bytes: system().bytes + 4096,
        ..system()
    }));
    for swap in swaps {
        let mut unit = Unit::installed("swap");
        let before = unit.state();
        let now = Instant::now();
        let good = unit.start(&trial);
        let remote = unit.confirmed(&good, now);
        let running = unit.start(&swap);
        assert_ne!(running.build(), good.build());
        assert_eq!(
            refused(unit.commit(&running, &proof(&running, remote, now), now)),
            Refusal::ConfirmationForAnotherSystem
        );
        assert!(matches!(unit.report(&running, now), Ok(Reply::Failed)));
        assert_eq!(unit.outcome(), Outcome::Failed);
        assert_eq!(unit.state(), before);
    }
}

#[test]
fn another_fit_in_the_committed_slot_is_noticed() {
    let mut unit = Unit::committed("replaced");
    let now = Instant::now();
    let running = unit.boots(REPLACED_B);
    assert_eq!(running.boot(), &info(Slot::B, BootReason::Normal, 6));
    assert_eq!(running.build().system, unit.order.build.system);
    assert!(matches!(
        unit.report(&running, now),
        Err(ControlError::Mismatch(Item::Build))
    ));
}

#[test]
fn stage1_of_another_slot_or_boot_gives_no_identity() {
    let dir = scratch("mixed");
    let trial = Boot::of(TRIAL_B);
    for run in [NORMAL_A, NORMAL_B, FALLBACK_B] {
        let mixed = Boot {
            stage1: Boot::of(run).stage1,
            ..trial.clone()
        };
        assert!(matches!(
            mixed.read(&dir),
            Err(IdentityError::StaleStage1Identity)
        ));
    }
    let other = Boot::of(NORMAL_A);
    let mixed = Boot {
        chosen: trial.chosen,
        ..other
    };
    assert!(matches!(
        mixed.read(&dir),
        Err(IdentityError::SlotMismatch {
            uboot: Slot::B,
            stage1: Slot::A
        })
    ));
}

#[test]
fn a_missing_item_gives_no_identity() {
    let dir = scratch("missing");
    assert!(matches!(
        Boot::of(MANUAL).read(&dir),
        Err(IdentityError::NoFitIdentity)
    ));
    let trial = Boot::of(TRIAL_B);
    assert!(matches!(
        trial.clone().without(FIT).read(&dir),
        Err(IdentityError::NoFitIdentity)
    ));
    assert!(matches!(
        trial.clone().without("opendot,slot").read(&dir),
        Err(IdentityError::Chosen(ChosenError::NotOpenDotUboot))
    ));
    for name in [
        "opendot,boot-reason",
        "opendot,trial",
        "opendot,fail-count",
        "opendot,record-seq",
    ] {
        assert!(matches!(
            trial.clone().without(name).read(&dir),
            Err(IdentityError::Chosen(ChosenError::Missing(n))) if n == name
        ));
    }
    let fit = fit_of(TRIAL_B);
    for bad in [&fit[..31], &[0; 32], &[]] {
        assert!(matches!(
            trial.clone().with(FIT, bad).read(&dir),
            Err(IdentityError::MalformedFitIdentity)
        ));
    }
    let no_stage1 = Boot {
        stage1: None,
        ..trial
    };
    assert!(matches!(
        no_stage1.read(&dir),
        Err(IdentityError::NoStage1Identity)
    ));
}
