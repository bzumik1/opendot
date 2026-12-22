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

pub const NOTICE: &str = "This is a checklist, not a permission. No supported installation exists, and nobody has run this session on an Echo yet. It covers only a unit that already starts OpenDot's U-Boot from flash, has slot A committed, and has a tested way to start the USB flasher in RAM. There is no path from Amazon's original software. The full plan is docs/non-usb-update-plan.md on the branch t3-hp/usb-flasher-kit; it wins if this list differs.";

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
                "Never cut the power while the flasher writes anything. The only planned cut during a write is the one in step 16.",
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
                "Always write system_X and boot_X as one pair of the same build, and read every write back.",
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
                "Cold start means: unmount, opendot-flash detach, sync, reboot -f into the RAM U-Boot, power off for 10 s, then power on with no loader waiting on the computer.",
            ),
        ],
    },
    Section {
        id: "before",
        title: "Before you connect the USB wires",
        intro: "The session should only write and check files that are ready. Do not start while one box is open.",
        steps: &[
            step(
                "a",
                "Decide about FIT signatures for good: a later change of U-Boot or key needs USB again.",
            ),
            step(
                "b",
                "Prepare four good builds A, B, C and D and one build F that fails on purpose. Each needs its own commit that changes a marker file; the same commit built twice gives identical files. Note the size and SHA-256 of every file.",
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
                "Prepare the new U-Boot as a packed container, never a bare u-boot.bin, and a RAM build of the same source. Have the container of the old U-Boot ready for the way back.",
            ),
            step(
                "g",
                "Build and check the flasher: tools/verify-option-b-kit.sh --build. Use exactly the out/kit/opendot-usb-flasher.itb whose SHA-256 it printed. The normal kernel cannot be the flasher.",
            ),
            step(
                "h",
                "Have the reboot helper out/kit/reboot_arg ready. The old system in slot A cannot ask for a trial without it.",
            ),
            step(
                "i",
                "Make all slot records in advance with tools/usb-flasher/make_record.py: first (sequence 8), b-only (9), both (10), and back-a and back-b (1000) for the way back.",
            ),
            step(
                "j",
                "Prepare the files of this Echo outside the repository: API key and update keys. The SSH host key must stay the one that the Echo already has.",
            ),
            gate(
                "k",
                "Test a way to move files over the serial console of the flasher: 7 MB to the Echo, about 565 MB back in parts, SHA-256 compared on both sides. Send scripts as files too; the console cuts pasted lines at about 1024 characters.",
                "you have no such tool; the repository does not contain one yet",
            ),
            step(
                "l",
                "Install and enrol the update controller of Home Assistant, and try it in the QEMU lab.",
            ),
            step(
                "m",
                "Decide about the volume table of UBI. Each volume update rewrites it, and nobody knows what BL2 does after a power cut there. Test that first or accept the risk in writing.",
            ),
            step(
                "n",
                "Have the whole sequence reviewed, and get the owner's written approval for the uboot_a and uboot_b writes.",
            ),
        ],
    },
    Section {
        id: "session",
        title: "The session (Option B)",
        intro: "Slot B first, then slot A, U-Boot last. STOP means: write nothing more and keep the power on. In steps 3 to 10 then go to the way back. In all other steps find the cause first and keep the wires.",
        steps: &[
            gate(
                "1",
                "Test the recovery path again: BL2 RAM boot, RAM U-Boot, flasher. The console must say: no deadman.",
                "it is not reliable or the line is missing",
            ),
            gate(
                "2",
                "BEFORE opendot-flash attach, read a full raw dump of the flash with OOB (nanddump, about 565 MB, in parts). Attaching may already move blocks. Then attach and save boot_a, boot_b, system_a, system_b, uboot_a, uboot_b and cache as files too. Check every SHA-256 on both sides and against the known values, and store all of it off the repository.",
                "a hash differs, or opendot-flash status does not show upd_marker 0 for every volume",
            ),
            gate(
                "3",
                "opendot-flash provision changes only opendot/ in userdata. Fetch the backup it writes and note its SHA-256. Hash techo5-linux/ before and after; it holds Wi-Fi, SSH and host keys for both slots.",
                "any hash in techo5-linux/ changed",
            ),
            gate(
                "4",
                "Write system_b, then boot_b of build B, and compare both with SHA256SUMS. Then, before the first start of a guarded system, write the record first to cache (sequence 8, A active, both bootable). Cold start into slot A.",
                "a file differs, or upd_marker of cache is not 0",
            ),
            gate(
                "5",
                "Copy reboot_arg to the Echo, check its SHA-256 and start a trial of slot B with try-b. Check kernel, sound card with microphones, Wi-Fi, SSH, API and write guard. Create /run/opendot/reachable before 300 s. The Echo must return to slot A by itself after 900 s at the latest.",
                "slot B does not start, a check fails, or the Echo does not return to slot A",
            ),
            gate(
                "6",
                "In the flasher write the record b-only to cache (sequence 9, B active, only B bootable) and read it back. Cold start into slot B and repeat the checks of step 5.",
                "slot B does not start, a check fails, or upd_marker of cache is not 0",
            ),
            gate(
                "7",
                "In the flasher write system_a, then boot_a of build A, and compare both with SHA256SUMS. Write the record both (sequence 10, B active, both bootable). Cold start into slot B. There run opendot-ota-restart try-a, repeat the checks of step 5, create /run/opendot/reachable before 300 s, and let the Echo return to slot B.",
                "slot A did not start and pass; it is the only fallback when U-Boot is written",
            ),
            gate(
                "8",
                "Start the RAM build of the new U-Boot. oem board:ab-dryrun must show slot B and fit=ok. It checks only that slot and no signature, so read boot_a and boot_b back in the flasher and compare both with the FITs that passed the offline signature check.",
                "the dry run or one comparison fails; do not write uboot_a",
            ),
            gate(
                "9",
                "Write uboot_a only and read it back. Cold start and compare /chosen/opendot,fit-sha256 with the FIT.",
                "the property is absent or different; do not write uboot_b",
            ),
            gate(
                "10",
                "After repeated good cold starts write uboot_b, read it back and start cold again. Do not count it as a proven fallback.",
                "the cold start fails. If the write itself failed or was cut, stay in the flasher and write uboot_b again before anything else",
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
                "Test the 900 s fallback: check that no job is open and stop the controller. Start a trial of slot A with opendot-ota-restart try-a, create /run/opendot/reachable before 300 s and do not commit. The Echo must return to slot B with the reason trial-failed. Start the controller again.",
            ),
            step(
                "15",
                "Test the 300 s fallback: install build F and do not create the file by hand. The Echo must return to the old slot, and build F must stay blocked until opendot_ota.allow_retry.",
            ),
            gate(
                "16",
                "Cut Wi-Fi during a transfer. In another run cut the power while the installer writes system_ of the inactive slot. With the volume-update installer that is only while upd_marker of this volume is 1. If the installer writes single blocks (branch t3-hp/ota-ubi-ebch-hardening), leave the power cut out: upd_marker stays 0 there and no safe signal is defined yet. After each cut the active slot must start and a new attempt must work.",
                "the active slot does not start",
            ),
            step(
                "17",
                "Do three cold starts of each slot and compare a last read of all volumes with the records.",
            ),
            gate(
                "18",
                "Remove the wires with the power off, or keep a connector. Cold start, then do one last update without USB.",
                "one of the steps 11 to 17 failed; do not remove the wires or close the case",
            ),
        ],
    },
    Section {
        id: "way-back",
        title: "The way back while USB works",
        intro: "STOP if no pair of system_ and boot_ is known to be good, or if a write of uboot_a or uboot_b failed: stay in the flasher and keep the power on until it is repaired. Otherwise start the flasher from RAM and use the files of step 2. Read back after every write and keep this order.",
        steps: &[
            step(
                "1",
                "Read both copies in cache, hash uboot_a and uboot_b, then run opendot-flash rollback begin. After a power cut start again here and repeat all steps; volumes that already hold their file are not written again. If the cut hit uboot_b, first write uboot_b with the file that uboot_a holds.",
            ),
            gate(
                "2",
                "Write the container of the old U-Boot to uboot_a and read it back. The flasher asks for this step and the next one even if U-Boot was never changed; a volume that already holds the file is only checked.",
                "it is not VERIFIED; do not touch uboot_b",
            ),
            step("3", "Write the same container to uboot_b and read it back."),
            step(
                "4",
                "Restore the slot that cache does NOT name: its system_ and boot_ volumes as one pair.",
            ),
            step(
                "5",
                "Write the record that names this restored slot and marks only it bootable: back-a for slot A, back-b for slot B. Have both ready, because the slots change places if the power fails after this step.",
            ),
            step("6", "Restore the other slot as one pair."),
            step("7", "Write the saved content of cache."),
            step(
                "8",
                "Restore the previous files in userdata from the backup of step 3.",
            ),
        ],
    },
    Section {
        id: "flasher",
        title: "Commands of the flasher",
        intro: "opendot-flash runs inside the flasher on the Echo. It is part of the USB flasher kit, not of this program. REFUSED means that nothing was written. FAILED means: stay in the flasher and repeat or go back. Only VERIFIED means that a volume was read back in full.",
        steps: &[
            step("a", "opendot-flash attach (only after the raw dump)"),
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
        intro: "After the wires are gone only the automatic fallback between the slots remains. It works only if the other slot is marked bootable. During an update it is not, and after a failed update it stays that way.",
        steps: &[
            step(
                "a",
                "Leave the power on and wait 20 minutes. A trial that nobody reaches ends after about 300 s, and one that is not committed ends after about 900 s. Both return to the old slot.",
            ),
            step(
                "b",
                "Cut the power for 10 s and wait 5 minutes. This ends a trial: the Echo starts the committed slot.",
            ),
            step(
                "c",
                "If the committed slot crashes three times in a row, U-Boot starts the other slot, if that one is marked bootable. Cutting the power sets this count back to zero, so let the Echo restart by itself.",
            ),
            step(
                "d",
                "If you can still reach the Echo, save its state before you change anything: opendot-ctl diagnostics --ssh root@ECHO --json",
            ),
            step(
                "e",
                "Last resort, never tested on a real Echo: press Volume Up alone while the Echo starts and release it after one or two seconds. It starts the other slot, if that one is marked bootable. Unless contact from outside is confirmed, this start ends after about 5 minutes. It can never become permanent. Holding it for 5 s after it was detected starts the committed slot instead. The first development boot loader may also take a read error or a second button as a release. Use it only with the case closed and no wires connected.",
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
            "Write system_b, then boot_b",
            "start a trial of slot B",
            "record b-only",
            "write system_a, then boot_a",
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
    fn the_dump_comes_before_attach_and_the_record_before_guarded_linux() {
        let session = section("session");
        let dump = session.steps[1].text;
        assert!(dump.starts_with("BEFORE opendot-flash attach"));
        assert!(dump.find("raw dump") < dump.find("Then attach"));
        let first = session.steps[3].text;
        assert!(first.find("record first") < first.find("Cold start"));
        for (step, record) in [(3, "sequence 8"), (5, "sequence 9"), (6, "sequence 10")] {
            assert!(session.steps[step].text.contains(record), "{record}");
        }
    }

    #[test]
    fn every_step_before_the_boot_loader_can_stop_the_session() {
        let session = section("session");
        assert!(session.steps[..10].iter().all(|s| s.stop.is_some()));
        assert!(session.steps[15].text.contains("leave the power cut out"));
    }

    #[test]
    fn the_way_back_restores_the_boot_loader_first_and_userdata_last() {
        let back = section("way-back");
        assert!(back.intro.starts_with("STOP if no pair"));
        let order = [
            "rollback begin",
            "to uboot_a and read",
            "to uboot_b and read",
            "does NOT name",
            "marks only it bootable",
            "other slot as one pair",
            "saved content of cache",
            "userdata",
        ];
        let found: Vec<_> = order.iter().map(|n| position(back, n)).collect();
        assert_eq!(found, (0..back.steps.len()).collect::<Vec<_>>());
        assert!(back.steps[1].stop.unwrap().contains("uboot_b"));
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
