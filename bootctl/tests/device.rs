#![cfg(target_os = "linux")]

mod common;
#[path = "device/selection.rs"]
mod selection;

#[path = "device/health.rs"]
mod health;

use bootctl::mem::{MemStore, OpKind};

fn prepare(initial: &[u8]) -> MemStore {
    MemStore::with_copies(initial.to_vec(), initial.to_vec())
}

fn checkpoint(store: &mut MemStore, expected_changes: u64) -> [Vec<u8>; 2] {
    assert_eq!(
        store
            .log
            .iter()
            .filter(|op| op.kind == OpKind::Change)
            .count() as u64,
        expected_changes
    );
    store.lebs.clone()
}

fn finish(_: MemStore) {}

#[test]
fn the_watchdog_follows_the_record_in_both_trial_directions() {
    use bootctl::{Slot, chosen::BootReason};
    use common::{build, info, record};
    use selection::{initial, verify};
    for slot in [Slot::A, Slot::B] {
        let running = crate::common::running(
            &info(slot, BootReason::Trial, 2),
            &crate::common::boot_id(1),
            build(1),
        );
        let before = initial(&running);
        verify(&[before.clone(), before.clone()], &running, false);
        let mut builds = [build(2); 2];
        builds[usize::from(slot.index())] = build(1);
        let after = record(3, slot, builds).encode().unwrap();
        verify(&[before.clone(), after.clone()], &running, true);
        verify(&[after.clone(), before], &running, true);
        verify(&[after.clone(), after], &running, true);
    }
}
