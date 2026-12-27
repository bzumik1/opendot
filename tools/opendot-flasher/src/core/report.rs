use crate::api::{Outcome, Stop};
use crate::core::bytes::{is_hex, sha, text, unhex};
use crate::core::plan::{Expect, FitKind, Slot};

pub const TEMPLATE: &str = include_str!("../../../../web-flasher/shared/report.sh");

pub const COPY_B: &str = "The Echo started copy B of the new U-Boot, not copy A. Either copy A does not start, or this Echo is set to begin with copy B. The installation cannot go on from here. Use the way back.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub slot: Slot,
    pub reason: String,
    pub trial: u32,
    pub seq: u32,
    pub fit: Option<String>,
    pub uboot: Option<String>,
    pub boot: String,
    pub up: u64,
    pub mac: String,
}

fn refuse<T>(message: impl Into<String>) -> Outcome<T> {
    Err(Stop::new("E_REPORT", message))
}

pub fn report_command(nonce: &str) -> String {
    TEMPLATE.trim().replacen("NONCE", nonce, 1)
}

fn word(value: &str, name: &str) -> Outcome<String> {
    if value == "none" {
        return refuse(format!(
            "The Echo gave no {name}. This report did not come from OpenDot started by its own U-Boot."
        ));
    }
    let trimmed = value.strip_suffix("00").unwrap_or(value);
    text(&unhex(trimmed)?)
}

fn number(value: &str, name: &str) -> Outcome<u32> {
    if !is_hex(value, 8) {
        return refuse(format!("The Echo gave no usable {name}."));
    }
    Ok(u32::from_str_radix(value, 16).unwrap_or(0))
}

fn hex_or_none(value: &str) -> bool {
    value == "none"
        || (!value.is_empty()
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

struct Found<'a> {
    body: String,
    own: &'a str,
    fields: Vec<&'a str>,
    sum: &'a str,
}

fn find_at(joined: &str) -> Option<Found<'_>> {
    let tokens: Vec<&str> = joined.splitn(11, ' ').collect();
    if tokens.len() < 11 {
        return None;
    }
    let value = |at: usize, key: &str| tokens[at].strip_prefix(key);
    let own = tokens[0];
    let slot = value(1, "slot=")?;
    let reason = value(2, "reason=")?;
    let trial = value(3, "trial=")?;
    let seq = value(4, "seq=")?;
    let fit = value(5, "fit=")?;
    let uboot = value(6, "uboot=")?;
    let boot = value(7, "boot=")?;
    let up = value(8, "up=")?;
    let mac = value(9, "mac=")?;
    let sum = tokens[10].strip_prefix("sum=")?;
    let sum = sum.get(..8).filter(|s| is_hex(s, 8))?;
    if !is_hex(own, 16)
        || ![slot, reason, trial, seq, uboot]
            .iter()
            .all(|v| hex_or_none(v))
        || !(fit == "none" || is_hex(fit, 64))
        || boot.len() != 36
        || !boot
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
        || up.is_empty()
        || up.len() > 9
        || !up.bytes().all(|b| b.is_ascii_digit())
        || !is_hex(mac, 64)
    {
        return None;
    }
    Some(Found {
        body: tokens[..10].join(" "),
        own,
        fields: vec![slot, reason, trial, seq, fit, uboot, boot, up, mac],
        sum,
    })
}

pub fn parse_report(input: &str, nonce: &str) -> Outcome<Report> {
    let joined: String = input.chars().filter(|c| *c != '\r' && *c != '\n').collect();
    let marker = "OPENDOT-REPORT 1 ";
    let mut found = None;
    let mut from = 0;
    while let Some(at) = joined[from..].find(marker) {
        let start = from + at + marker.len();
        if let Some(hit) = find_at(&joined[start..]) {
            found = Some(hit);
            break;
        }
        from = from + at + 1;
    }
    let Some(found) = found else {
        return refuse(
            "This is not a complete report. Copy the whole line that starts with OPENDOT-REPORT.",
        );
    };
    if sha(found.body.as_bytes())[..8] != *found.sum {
        return refuse("The report was changed while it was copied. Copy it again.");
    }
    if found.own != nonce {
        return refuse("This report belongs to another session. Run the command shown here.");
    }
    let [slot, reason, trial, seq, fit, uboot, boot, up, mac] = found.fields[..] else {
        return refuse("This is not a complete report.");
    };
    let slot = match word(slot, "slot")?.as_str() {
        "a" => Slot::A,
        "b" => Slot::B,
        _ => return refuse("The Echo named an unknown slot."),
    };
    Ok(Report {
        slot,
        reason: word(reason, "start reason")?,
        trial: number(trial, "trial state")?,
        seq: number(seq, "record number")?,
        fit: if fit == "none" {
            None
        } else {
            Some(fit.to_owned())
        },
        uboot: match uboot {
            "none" => None,
            build => Some(word(build, "U-Boot build")?),
        },
        boot: boot.to_owned(),
        up: up.parse().unwrap_or(0),
        mac: mac.to_owned(),
    })
}

#[derive(Clone, Copy)]
pub struct Known<'a> {
    pub seq: Option<u32>,
    pub old_a: Option<&'a str>,
    pub new_a: Option<&'a str>,
    pub new_b: Option<&'a str>,
    pub boots: &'a [String],
    pub mac: Option<&'a str>,
    pub pair: Option<(&'a str, &'a str)>,
}

pub fn judge_report(report: &Report, expect: &Expect, known: &Known) -> Outcome<()> {
    if known.mac.is_some_and(|mac| report.mac != mac) {
        return refuse("This report came from another Echo.");
    }
    if known.boots.contains(&report.boot) {
        return refuse(
            "This is a start that was already reported. Restart the Echo as described and run the command again.",
        );
    }
    if expect.fit_required
        && known
            .pair
            .is_some_and(|(_, b)| report.uboot.as_deref() == Some(b))
    {
        return Err(Stop::new("E_COPY_B", COPY_B));
    }
    let upper = |slot: Slot| slot.letter().to_uppercase();
    if report.slot != expect.slot {
        return refuse(format!(
            "The Echo started slot {}, expected was slot {}.",
            upper(report.slot),
            upper(expect.slot)
        ));
    }
    if report.trial != u32::from(expect.trial) {
        return refuse(if expect.trial == 1 {
            "This was no trial start."
        } else {
            "The Echo is still in a trial start. Wait until it has restarted."
        });
    }
    if !expect.reasons.contains(&report.reason) {
        return refuse(format!(
            "The start reason is \"{}\", expected was \"{}\".",
            report.reason,
            expect.reasons.join("\" or \"")
        ));
    }
    if let Some(seq) = known.seq {
        let wanted = u64::from(seq) + u64::from(expect.seq);
        if u64::from(report.seq) != wanted {
            return refuse(format!(
                "The Echo used start record {}, expected was {wanted}.",
                report.seq
            ));
        }
    }
    let fit = match expect.fit {
        FitKind::OldA => known.old_a,
        FitKind::NewA => known.new_a,
        FitKind::NewB => known.new_b,
    };
    match &report.fit {
        None => {
            if expect.fit_required {
                return refuse(
                    "The report has no fit-sha256, so the new U-Boot did not start the Echo. Do not write the second copy.",
                );
            }
        }
        Some(have) => match fit {
            None => {
                if expect.fit_required {
                    return refuse(
                        "This session does not know which boot image was written, so the report proves nothing. Use the way back.",
                    );
                }
            }
            Some(fit) => {
                if have != fit {
                    return refuse(
                        "The Echo started another boot image than the one that was written.",
                    );
                }
            }
        },
    }
    let own = known.pair.map(|(a, _)| a);
    if !expect.fit_required || report.uboot.as_deref() == own {
        return Ok(());
    }
    refuse(if known.pair.is_some() {
        "The report does not name the new U-Boot of copy A, so another U-Boot started the Echo. Use the way back."
    } else {
        "The report names a stamped U-Boot, but this session wrote one without a stamp. Use the way back."
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(clippy::too_many_arguments)]
    fn make_report_line(
        nonce: &str,
        slot: &str,
        reason: &str,
        trial: u32,
        seq: u32,
        fit: Option<&str>,
        uboot: Option<&str>,
        boot: &str,
        up: u32,
        mac: &str,
    ) -> String {
        let word = |text: &str| crate::core::bytes::hex(format!("{text}\0").as_bytes());
        let body = format!(
            "{nonce} slot={} reason={} trial={trial:08x} seq={seq:08x} fit={} uboot={} boot={boot} up={up} mac={mac}",
            word(slot),
            word(reason),
            fit.unwrap_or("none"),
            uboot.map_or("none".to_owned(), word)
        );
        format!("OPENDOT-REPORT 1 {body} sum={}", &sha(body.as_bytes())[..8])
    }

    const BOOT: &str = "0123abcd-0123-abcd-0123-0123456789ab";

    fn line_of(nonce: &str, fit: Option<&str>, uboot: Option<&str>) -> String {
        let mac = "c".repeat(64);
        make_report_line(nonce, "a", "normal", 0, 1, fit, uboot, BOOT, 42, &mac)
    }

    fn line(nonce: &str, fit: Option<&str>) -> String {
        line_of(nonce, fit, None)
    }

    #[test]
    fn parses_what_the_helper_prints() {
        let nonce = "00112233445566ff";
        let report = parse_report(&line(nonce, None), nonce).unwrap();
        assert_eq!(report.slot, Slot::A);
        assert_eq!(report.reason, "normal");
        assert_eq!(report.seq, 1);
        assert_eq!(report.fit, None);
        assert_eq!(report.up, 42);
        let wrapped = line(nonce, Some(&"d".repeat(64))).replace("slot=", "\r\nslot=");
        assert!(parse_report(&format!("noise {wrapped} more"), nonce).is_ok());
    }

    #[test]
    fn refuses_changed_foreign_and_partial_reports() {
        let nonce = "00112233445566ff";
        let good = line(nonce, None);
        assert_eq!(
            parse_report(&good.replace("up=42", "up=43"), nonce)
                .unwrap_err()
                .code,
            "E_REPORT"
        );
        assert!(parse_report(&good, "ffffffffffffffff").is_err());
        assert!(parse_report(&good[..good.len() - 12], nonce).is_err());
        assert!(parse_report("", nonce).is_err());
    }

    #[test]
    fn judges_against_the_plan_step() {
        let nonce = "00112233445566ff";
        let report = parse_report(&line(nonce, None), nonce).unwrap();
        let expect = Expect {
            slot: Slot::A,
            trial: 0,
            seq: 1,
            reasons: vec!["normal".to_owned()],
            fit: FitKind::OldA,
            fit_required: false,
        };
        let boots: Vec<String> = Vec::new();
        let known = Known {
            seq: Some(0),
            old_a: None,
            new_a: None,
            new_b: None,
            boots: &boots,
            mac: Some(&"c".repeat(64)),
            pair: None,
        };
        judge_report(&report, &expect, &known).unwrap();
        let mut other = Expect {
            slot: Slot::B,
            ..expect.clone()
        };
        assert!(judge_report(&report, &other, &known).is_err());
        other = Expect {
            fit_required: true,
            ..expect.clone()
        };
        assert!(judge_report(&report, &other, &known).is_err());
        let late = Known {
            seq: Some(u32::MAX),
            ..known
        };
        assert!(judge_report(&report, &expect, &late).is_err());
        let seen = vec![BOOT.to_owned()];
        let again = Known {
            boots: &seen,
            ..known
        };
        assert!(judge_report(&report, &expect, &again).is_err());
    }
    #[test]
    fn the_first_start_of_a_new_uboot_names_its_build() {
        let nonce = "00112233445566ff";
        let (fit, a, b, other) = (
            "d".repeat(64),
            "a".repeat(64),
            "b".repeat(64),
            "e".repeat(64),
        );
        let boots: Vec<String> = Vec::new();
        let judge = |uboot: Option<&str>, pair: Option<(&str, &str)>, fit_required: bool| {
            let report = parse_report(&line_of(nonce, Some(&fit), uboot), nonce).unwrap();
            assert_eq!(report.uboot.as_deref(), uboot);
            let expect = Expect {
                slot: Slot::A,
                trial: 0,
                seq: 0,
                reasons: vec!["normal".to_owned()],
                fit: FitKind::NewA,
                fit_required,
            };
            let known = Known {
                seq: Some(1),
                old_a: None,
                new_a: Some(&fit),
                new_b: None,
                boots: &boots,
                mac: None,
                pair,
            };
            match judge_report(&report, &expect, &known) {
                Ok(()) => String::new(),
                Err(stop) => stop.text,
            }
        };
        let pair = Some((a.as_str(), b.as_str()));
        assert_eq!(judge(Some(&a), pair, true), "");
        assert_eq!(judge(None, None, true), "");
        assert!(judge(Some(&b), pair, true).contains("copy B of the new U-Boot"));
        assert!(judge(Some(&other), pair, true).contains("another U-Boot started"));
        assert!(judge(None, pair, true).contains("another U-Boot started"));
        assert!(judge(Some(&a), None, true).contains("names a stamped U-Boot"));
        let mixed = Expect {
            slot: Slot::B,
            trial: 1,
            seq: 5,
            reasons: vec!["cold".to_owned()],
            fit: FitKind::NewB,
            fit_required: true,
        };
        let mac = "c".repeat(64);
        let seen = vec![BOOT.to_owned()];
        let known = Known {
            seq: Some(1),
            old_a: None,
            new_a: None,
            new_b: None,
            boots: &boots,
            mac: Some(&mac),
            pair,
        };
        let mixed_up = |uboot: &str, known: &Known| {
            let report = parse_report(&line_of(nonce, None, Some(uboot)), nonce).unwrap();
            judge_report(&report, &mixed, known).unwrap_err().code
        };
        assert_eq!(mixed_up(&b, &known), "E_COPY_B");
        assert_eq!(mixed_up(&a, &known), "E_REPORT");
        let again = Known {
            boots: &seen,
            ..known
        };
        assert_eq!(mixed_up(&b, &again), "E_REPORT");
        let foreign = Known {
            mac: Some(&a),
            ..known
        };
        assert_eq!(mixed_up(&b, &foreign), "E_REPORT");
        for uboot in [None, Some(a.as_str()), Some(b.as_str())] {
            assert_eq!(judge(uboot, pair, false), "");
            assert_eq!(judge(uboot, None, false), "");
        }
    }
}
