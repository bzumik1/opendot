use crate::chosen::BootReason;
use crate::record::{FLAG_FALLBACK_ALLOWED, FLAG_SLOT_A_BOOTABLE, MAX_FAIL_DEFAULT};
use crate::slot::Slot;

pub const REG_MODE_MASK: u32 = 0x0000_000f;
pub const REG_STATE_SHIFT: u32 = 8;
pub const REG_STATE_MASK: u32 = 0x0000_ff00;
pub const REG_FAIL_SHIFT: u32 = 16;
pub const REG_FAIL_MASK: u32 = 0x000f_0000;
pub const FAIL_COUNT_MAX: u8 = 15;

pub const STATE_CLEAN: u8 = 0x00;
pub const STATE_ORDERLY: u8 = 0xc0;
pub const STATE_ORDERLY_BOOTLOADER: u8 = 0xc1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    TrialRequest = 1,
    Committed = 2,
    Trial = 3,
    Fallback = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    None,
    Short,
    Long,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Diagnostics,
    Manual,
    BothFailing,
    Boot,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Boot(BootReason),
    Diagnostics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RawRecord {
    pub seq: u32,
    pub active_slot: u8,
    pub flags: u8,
    pub max_fail: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    pub el: u32,
    pub reg: u32,
    pub key: Key,
    pub record_valid: bool,
    pub record: RawRecord,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub action: Action,
    pub reason: Reason,
    pub slot: Slot,
    pub committed: Slot,
    pub trial: bool,
    pub record_valid: bool,
    pub flags: u8,
    pub tried: u8,
    pub state: u8,
    pub fail_count: u8,
    pub seq: u32,
    pub reg: u32,
}

pub fn state(slot: Slot, kind: Kind) -> u8 {
    (match slot {
        Slot::A => 0xa0,
        Slot::B => 0xb0,
    }) | kind as u8
}

pub fn reg_compose(reg: u32, state: u8, fail_count: u8) -> u32 {
    let mut reg = reg & !(REG_MODE_MASK | REG_STATE_MASK | REG_FAIL_MASK);
    reg |= u32::from(state) << REG_STATE_SHIFT;
    reg |= (u32::from(fail_count) << REG_FAIL_SHIFT) & REG_FAIL_MASK;
    reg
}

pub fn reg_state(reg: u32) -> u8 {
    ((reg & REG_STATE_MASK) >> REG_STATE_SHIFT) as u8
}

pub fn reg_fail_count(reg: u32) -> u8 {
    ((reg & REG_FAIL_MASK) >> REG_FAIL_SHIFT) as u8
}

pub fn state_parse(st: u8) -> Option<(Slot, Kind)> {
    let slot = match st & 0xf0 {
        0xa0 => Slot::A,
        0xb0 => Slot::B,
        _ => return None,
    };
    let kind = match st & 0x0f {
        1 => Kind::TrialRequest,
        2 => Kind::Committed,
        3 => Kind::Trial,
        4 => Kind::Fallback,
        _ => return None,
    };
    Some((slot, kind))
}

fn sane(r: &RawRecord) -> bool {
    if r.seq == 0 || r.seq == 0xffff_ffff {
        return false;
    }
    let Some(slot) = Slot::from_index(r.active_slot) else {
        return false;
    };
    r.flags & slot.bootable_flag() != 0 && (1..=7).contains(&r.max_fail)
}

fn bootable(flags: u8, slot: Slot) -> bool {
    flags & slot.bootable_flag() != 0
}

fn fail_increment(fc: u8) -> u8 {
    if fc < FAIL_COUNT_MAX {
        fc + 1
    } else {
        FAIL_COUNT_MAX
    }
}

fn set(d: &mut Decision, action: Action, slot: Slot, trial: bool, reason: BootReason, kind: Kind) {
    d.action = action;
    d.slot = slot;
    d.trial = trial;
    d.reason = Reason::Boot(reason);
    d.state = state(slot, kind);
}

pub fn decide(input: &Inputs) -> Decision {
    let st = reg_state(input.reg);
    let mut fc = reg_fail_count(input.reg);
    let record_valid = input.record_valid && sane(&input.record);
    let mut d = Decision {
        action: Action::Diagnostics,
        reason: Reason::Boot(BootReason::Normal),
        slot: Slot::A,
        committed: Slot::A,
        trial: false,
        record_valid,
        flags: FLAG_SLOT_A_BOOTABLE,
        tried: 0,
        state: 0,
        fail_count: 0,
        seq: 0,
        reg: 0,
    };
    let mut max_fail = MAX_FAIL_DEFAULT;
    let mut x = Slot::A;
    if record_valid {
        x = Slot::from_index(input.record.active_slot).unwrap_or(Slot::A);
        d.flags = input.record.flags;
        d.seq = input.record.seq;
        max_fail = input.record.max_fail;
    }
    d.committed = x;
    let fallback_ok = d.flags & FLAG_FALLBACK_ALLOWED != 0 && bootable(d.flags, x.other());

    if input.el == 3 {
        d.action = Action::Diagnostics;
        d.reason = Reason::Diagnostics;
        d.slot = x;
        d.state = st;
        d.fail_count = fc;
        d.reg = input.reg;
        return d;
    }

    let mut prev_slot = Slot::A;
    let mut trial_request = false;
    let mut trial_failed = false;
    match state_parse(st) {
        None => fc = 0,
        Some((slot, Kind::TrialRequest)) => {
            prev_slot = slot;
            fc = 0;
            trial_request = true;
        }
        Some((slot, Kind::Trial)) if slot != x => {
            prev_slot = slot;
            trial_failed = true;
        }
        Some((slot, _)) => {
            prev_slot = slot;
            fc = fail_increment(fc);
        }
    }

    let both = u16::from(fc) >= 2 * u16::from(max_fail);
    if st == STATE_ORDERLY_BOOTLOADER || input.key == Key::Long {
        set(
            &mut d,
            Action::Manual,
            x,
            false,
            BootReason::Manual,
            Kind::Committed,
        );
    } else if input.key == Key::Short && bootable(d.flags, x.other()) {
        set(
            &mut d,
            Action::Boot,
            x.other(),
            true,
            BootReason::Key,
            Kind::Trial,
        );
    } else if trial_request && bootable(d.flags, prev_slot) {
        set(
            &mut d,
            Action::Boot,
            prev_slot,
            true,
            BootReason::Trial,
            Kind::Trial,
        );
    } else if both && fallback_ok && prev_slot == x {
        set(
            &mut d,
            Action::BothFailing,
            x.other(),
            false,
            BootReason::BothFailing,
            Kind::Fallback,
        );
    } else if both {
        set(
            &mut d,
            Action::BothFailing,
            x,
            false,
            BootReason::BothFailing,
            Kind::Committed,
        );
    } else if fc >= max_fail && fallback_ok {
        set(
            &mut d,
            Action::Boot,
            x.other(),
            false,
            BootReason::Fallback,
            Kind::Fallback,
        );
    } else {
        let reason = if trial_failed {
            BootReason::TrialFailed
        } else if !record_valid {
            BootReason::NoRecord
        } else {
            BootReason::Normal
        };
        set(&mut d, Action::Boot, x, false, reason, Kind::Committed);
    }

    d.fail_count = fc;
    d.reg = reg_compose(input.reg, d.state, fc);
    d
}

fn slot_bit(slot: Slot) -> u8 {
    match slot {
        Slot::A => 0x01,
        Slot::B => 0x02,
    }
}

pub fn load_failed(d: &mut Decision) {
    let x = d.committed;
    let y = x.other();
    if matches!(d.action, Action::Diagnostics | Action::Stop) {
        return;
    }
    d.tried |= slot_bit(d.slot);
    if d.tried & slot_bit(x) == 0 {
        let reason = if d.trial {
            BootReason::TrialLoadFailed
        } else {
            BootReason::FallbackLoadFailed
        };
        set(d, Action::Boot, x, false, reason, Kind::Committed);
    } else if d.tried & slot_bit(y) == 0 && bootable(d.flags, y) {
        set(
            d,
            Action::Boot,
            y,
            false,
            BootReason::Fallback,
            Kind::Fallback,
        );
    } else {
        set(
            d,
            Action::Stop,
            x,
            false,
            BootReason::BothFailing,
            Kind::Committed,
        );
    }
    d.reg = reg_compose(d.reg, d.state, d.fail_count);
}

pub fn boot<F: FnMut(Slot) -> bool>(input: &Inputs, mut loads: F) -> Decision {
    let mut d = decide(input);
    if d.action == Action::Diagnostics {
        return d;
    }
    while d.action != Action::Stop && !loads(d.slot) {
        load_failed(&mut d);
    }
    d
}

impl Decision {
    pub fn boot_info(&self) -> Option<crate::chosen::BootInfo> {
        if !matches!(
            self.action,
            Action::Boot | Action::Manual | Action::BothFailing
        ) {
            return None;
        }
        let Reason::Boot(reason) = self.reason else {
            return None;
        };
        Some(crate::chosen::BootInfo {
            slot: self.slot,
            reason,
            trial: self.trial,
            fail_count: u32::from(self.fail_count),
            record_seq: self.seq,
        })
    }
}
