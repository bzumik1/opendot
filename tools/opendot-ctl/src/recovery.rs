// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{Failure, Outcome, args::Args};
use serde_json::{Value, json};

pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub intro: &'static str,
    pub steps: &'static [Step],
}

pub struct Step {
    pub label: &'static str,
    pub text: &'static str,
    pub stop: Option<&'static str>,
}

const fn step(label: &'static str, text: &'static str) -> Step {
    Step {
        label,
        text,
        stop: None,
    }
}

const fn gate(label: &'static str, text: &'static str, stop: &'static str) -> Step {
    Step {
        label,
        text,
        stop: Some(stop),
    }
}

pub const NOTICE: &str = "This is a checklist, not a permission. No supported installation exists, and nobody has run this session on an Echo yet. It describes a unit that already starts OpenDot's U-Boot from flash, has slot A committed, and has a tested way to start the USB flasher in RAM.";

pub const SECTIONS: [Section; 6] = [
    Section {
        id: "rules",
        title: "Rules for the whole session",
        intro: "Read these first. They come before every step below.",
        steps: &[
            step(
                "a",
                "Do not begin without a USB recovery path that worked today on this very unit.",
            ),
            step(
                "b",
                "Never cut the power during a write to uboot_a, uboot_b or userdata.",
            ),
            step(
                "c",
                "Never write tee1, tee2, idme_nand, persist, misc, mcupm_a, mcupm_b, scp_a, scp_b or BL2.",
            ),
            step(
                "d",
                "Keep anti-rollback-version at 2. A higher value burns an eFuse, and nothing can undo that.",
            ),
            step(
                "e",
                "Always write boot_X and system_X as one pair of the same build, and read every write back.",
            ),
            step(
                "f",
                "Always leave one complete slot that has started before. Never write both slots in one go.",
            ),
            step(
                "g",
                "Press no button on the Echo while service wires are connected.",
            ),
            step(
                "h",
                "Cold start means: unmount, ubidetach, sync, reboot -f into the RAM U-Boot, power off for 10 s, then power on with no loader waiting on the computer.",
            ),
        ],
    },
    Section {
        id: "before",
        title: "Before you connect the USB wires",
        intro: "The session should only write and check files that are ready.",
        steps: &[
            step(
                "a",
                "Decide about FIT signatures for good: a later change of U-Boot or key needs USB again.",
            ),
            step(
                "b",
                "Prepare four good builds A, B, C and D that differ from each other, and one build F that fails on purpose. Note the size and SHA-256 of every file.",
            ),
            step(
                "c",
                "Sign every FIT and approve all five builds as one package with sequence 1. From then on use only these exact files.",
            ),
            step(
                "d",
                "Check the package on the computer: opendot-ctl verify-package DIR --approver-key-file FILE",
            ),
            step(
                "e",
                "Check every FIT signature offline with fit_check_sign and with the slot loader in the U-Boot sandbox.",
            ),
            step(
                "f",
                "Prepare the new U-Boot as a packed container, never a bare u-boot.bin, and a RAM build of the same source.",
            ),
            step(
                "g",
                "Prepare the flasher: a kernel without the write guard, only mtd7 writable, with ubiupdatevol, ubidetach, ubinfo and nanddump.",
            ),
            step(
                "h",
                "Prepare the slot records with build ids, the reboot helper for the old system, and the per-device files. Keep per-device files outside the repository.",
            ),
            step(
                "i",
                "Install and enrol the update controller of Home Assistant, and try it in the QEMU lab.",
            ),
            step(
                "j",
                "Send scripts as files. The flasher's serial shell cuts pasted lines at about 1024 characters.",
            ),
            step(
                "k",
                "Have the whole sequence reviewed, and get the owner's written approval for the uboot_a and uboot_b writes.",
            ),
        ],
    },
    Section {
        id: "session",
        title: "The session (Option B)",
        intro: "Slot B first, then slot A, U-Boot last. Stop means: write nothing more and go to the way back.",
        steps: &[
            gate(
                "1",
                "Test the recovery path again: BL2 RAM boot, RAM U-Boot, flasher.",
                "it is not reliable",
            ),
            step(
                "2",
                "Read a full raw dump of the flash with OOB (about 565 MB, in parts). Check each part's SHA-256 on both sides, and store it off the repository.",
            ),
            gate(
                "3",
                "Change only opendot/ in userdata. Hash techo5-linux/ before and after; it holds Wi-Fi, SSH and host keys for both slots.",
                "any hash in techo5-linux/ changed",
            ),
            step(
                "4",
                "Write system_b and boot_b of build B, read both back and compare them with SHA256SUMS. Cold start into slot A.",
            ),
            gate(
                "5",
                "Start a trial of slot B with the reboot helper (try-b). Check kernel, sound card, Wi-Fi, SSH, API and write guard. Create /run/opendot/reachable before 300 s. The Echo must return to slot A by itself after 900 s at the latest.",
                "slot B does not start, or the Echo does not return to slot A",
            ),
            step(
                "6",
                "In the flasher write a record with a higher sequence: B active, only B bootable. Read it back. Cold start into slot B and check it.",
            ),
            step(
                "7",
                "In the flasher write system_a and boot_a of build A and read them back. Write a higher record: B active, both bootable. Cold start into B, try A once with opendot-ota-restart try-a, and let it return to B.",
            ),
            gate(
                "8",
                "Start the RAM build of the new U-Boot. oem board:ab-dryrun must show slot B and fit=ok. Read boot_a and boot_b back once more and compare both with the checked FITs.",
                "the dry run or one comparison fails",
            ),
            gate(
                "9",
                "Write uboot_a only and read it back. Cold start and compare /chosen/opendot,fit-sha256 with the FIT.",
                "the property is absent or different; do not write uboot_b",
            ),
            step(
                "10",
                "After repeated good cold starts write uboot_b and read it back. Do not count it as a proven fallback.",
            ),
            step(
                "11",
                "In the running system confirm that writes to the active slot, uboot_a, uboot_b and userdata are refused.",
            ),
            step(
                "12",
                "Install build C into slot A over Wi-Fi from Home Assistant: trial, confirmation, commit, cold start.",
            ),
            step("13", "Install build D into slot B in the same way."),
            step(
                "14",
                "Test the 900 s fallback: stop the controller with no open job, start a trial of slot A, create /run/opendot/reachable before 300 s and do not commit. The Echo must return to slot B with the reason trial-failed.",
            ),
            step(
                "15",
                "Test the 300 s fallback: install build F. The Echo must return to the old slot, and build F must stay blocked until opendot_ota.allow_retry.",
            ),
            step(
                "16",
                "Cut Wi-Fi during a transfer. In another run cut the power, but only while upd_marker of the inactive system_ volume is 1. The active slot must start and a new attempt must work.",
            ),
            step(
                "17",
                "Do three cold starts of each slot and compare a last read of all volumes with the records.",
            ),
            gate(
                "18",
                "Remove the wires with the power off, or keep a connector. Cold start, then do one last update without USB.",
                "one of the steps 11 to 17 failed; do not close the case",
            ),
        ],
    },
    Section {
        id: "way-back",
        title: "The way back while USB works",
        intro: "Start the flasher from RAM. Read both copies in cache and hash uboot_a and uboot_b first. Read back after every write. Keep this order.",
        steps: &[
            step(
                "1",
                "Only if U-Boot was changed: write the archived container to uboot_a, read it back, then to uboot_b, and read it back.",
            ),
            step(
                "2",
                "Restore the slot that cache does NOT name: its boot_ and system_ volumes as one pair from the dump of step 2.",
            ),
            step(
                "3",
                "Write a record to cache that names this restored slot and marks only it bootable.",
            ),
            step("4", "Restore the other slot as one pair."),
            step("5", "Write the saved content of cache."),
            gate(
                "6",
                "Restore the previous files in userdata.",
                "no pair is known to be good or a U-Boot write failed; then stay in the flasher and keep the power on until it is repaired",
            ),
        ],
    },
    Section {
        id: "flasher",
        title: "Commands of the flasher",
        intro: "opendot-flash runs inside the flasher on the Echo. It is part of the USB flasher kit, not of this program. REFUSED means that nothing was written. FAILED means: stay in the flasher and repeat or go back. Only VERIFIED means that a volume was read back in full.",
        steps: &[
            step("a", "opendot-flash attach"),
            step("b", "opendot-flash status"),
            step("c", "opendot-flash write VOLUME FILE SHA256"),
            step("d", "opendot-flash verify VOLUME BYTES SHA256"),
            step("e", "opendot-flash provision STAGE_DIR NEW_BACKUP_TAR"),
            step("f", "opendot-flash rollback begin"),
            step("g", "opendot-flash rollback VOLUME FILE SHA256"),
            step("h", "opendot-flash rollback userdata BACKUP_TAR SHA256"),
            step("i", "opendot-flash detach"),
        ],
    },
    Section {
        id: "no-usb",
        title: "Without USB: what the Echo repairs itself",
        intro: "After the wires are gone only the automatic fallback between the slots remains.",
        steps: &[
            step(
                "a",
                "A trial that nobody reaches ends after about 300 s, and one that is not committed ends after about 900 s. Both return to the old slot. Leave the power on and wait 20 minutes.",
            ),
            step(
                "b",
                "Cut the power for 10 s and wait 5 minutes. A cold start always uses the committed slot, never a trial.",
            ),
            step(
                "c",
                "If the committed slot fails to start three times, U-Boot tries the other slot.",
            ),
            step(
                "d",
                "Volume Up, pressed briefly during the start and released within 5 s, starts the other slot once. Use it only with the case closed and no wires connected.",
            ),
            step(
                "e",
                "Save the state before you install anything again: opendot-ctl diagnostics --ssh root@ECHO --json",
            ),
            gate(
                "f",
                "Wrong Wi-Fi settings, lost keys, a broken U-Boot or two broken slots need USB. Both slots read the same settings, so a change of the slot does not help.",
                "you have no USB access; do not experiment with writes",
            ),
        ],
    },
];

fn text(section: &Section) -> String {
    let mut out = format!("\n{}  [{}]\n", section.title, section.id);
    out += &wrap(section.intro, "  ", "  ");
    for step in section.steps {
        out += &wrap(
            step.text,
            &format!("  [ ] {:<4}", format!("{}.", step.label)),
            "          ",
        );
        if let Some(stop) = step.stop {
            out += &wrap(&format!("STOP if {stop}."), "          ", "          ");
        }
    }
    out
}

fn wrap(text: &str, first: &str, rest: &str) -> String {
    let mut out = first.trim_end_matches('\n').to_owned();
    let mut column = first.chars().count();
    let mut fresh = true;
    for word in text.split_whitespace() {
        let width = word.chars().count();
        if !fresh && column + 1 + width > 78 {
            out += "\n";
            out += rest;
            column = rest.len();
            fresh = true;
        }
        if !fresh {
            out.push(' ');
            column += 1;
        }
        out += word;
        column += width;
        fresh = false;
    }
    out + "\n"
}

fn json(section: &Section) -> Value {
    json!({
        "id": section.id,
        "title": section.title,
        "intro": section.intro,
        "steps": section.steps.iter().map(|s| json!({
            "step": s.label,
            "text": s.text,
            "stop_if": s.stop,
        })).collect::<Vec<_>>(),
    })
}

pub(crate) fn command(mut args: Args) -> Result<Outcome, Failure> {
    let list = args.flag(&["--list"]);
    let wanted = args.value("--section")?;
    args.finish()?;
    if list && wanted.is_some() {
        return Err(Failure::usage("--list and --section exclude each other"));
    }
    if list {
        return Ok(Outcome {
            ok: true,
            json: json!({ "sections": SECTIONS.iter().map(|s| json!({ "id": s.id, "title": s.title })).collect::<Vec<_>>() }),
            human: SECTIONS
                .iter()
                .map(|s| format!("{:<10}{}\n", s.id, s.title))
                .collect(),
        });
    }
    let shown: Vec<_> = SECTIONS
        .iter()
        .filter(|s| wanted.as_deref().is_none_or(|w| w == s.id))
        .collect();
    if shown.is_empty() {
        let names: Vec<_> = SECTIONS.iter().map(|s| s.id).collect();
        return Err(Failure::usage(format!(
            "unknown section; choose one of: {}",
            names.join(", ")
        )));
    }
    let mut human = String::from("OpenDot recovery guide\n\n") + &wrap(NOTICE, "", "");
    for section in &shown {
        human += &text(section);
    }
    Ok(Outcome {
        ok: true,
        json: json!({
            "notice": NOTICE,
            "sections": shown.iter().map(|s| json(s)).collect::<Vec<_>>(),
        }),
        human,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(id: &str) -> &'static Section {
        SECTIONS.iter().find(|s| s.id == id).unwrap()
    }

    fn position(section: &Section, needle: &str) -> usize {
        section
            .steps
            .iter()
            .position(|s| s.text.contains(needle))
            .unwrap_or_else(|| panic!("{needle}"))
    }

    #[test]
    fn the_session_is_complete_and_in_order() {
        let session = section("session");
        let labels: Vec<_> = session.steps.iter().map(|s| s.label.to_owned()).collect();
        let numbers: Vec<_> = (1..=18).map(|n| n.to_string()).collect();
        assert_eq!(labels, numbers);
        let order = [
            "raw dump",
            "Write system_b and boot_b",
            "Start a trial of slot B",
            "write system_a and boot_a",
            "RAM build of the new U-Boot",
            "Write uboot_a only",
            "write uboot_b",
            "over Wi-Fi",
            "Remove the wires",
        ];
        let found: Vec<_> = order.iter().map(|n| position(session, n)).collect();
        assert!(found.is_sorted(), "{found:?}");
    }

    #[test]
    fn the_way_back_restores_the_boot_loader_first_and_userdata_last() {
        let back = section("way-back");
        assert_eq!(position(back, "uboot_a"), 0);
        assert_eq!(position(back, "does NOT name"), 1);
        assert_eq!(position(back, "marks only it bootable"), 2);
        assert_eq!(position(back, "userdata"), back.steps.len() - 1);
    }

    #[test]
    fn text_fits_a_terminal() {
        for section in &SECTIONS {
            let text = text(section);
            assert!(text.lines().all(|l| l.chars().count() <= 78), "{text}");
            assert!(text.is_ascii());
        }
        assert_eq!(wrap("a b", "", ""), "a b\n");
    }
}
