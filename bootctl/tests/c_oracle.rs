use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use bootctl::chosen::{BootInfo, BootReason};
use bootctl::crc::crc32;
use bootctl::record::{self, LEB_SIZE, Record};
use bootctl::seq;
use bootctl::slot::Slot;
use bootctl::uboot::{self, Action, Decision, Inputs, Key, RawRecord, Reason};

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 32) as u32
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

fn uboot_board_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../bootloader/u-boot/src/board/opendot/cannoli")
}

fn build_oracle() -> PathBuf {
    let out =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("od_oracle_{}", std::process::id()));
    let board = uboot_board_dir();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let status = Command::new(cc)
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&board)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle/driver.c"))
        .arg(board.join("opendot_ab.c"))
        .arg("-o")
        .arg(&out)
        .status()
        .expect("a host C compiler (cc or $CC) is required for the U-Boot oracle");
    assert!(status.success(), "compiling the U-Boot oracle failed");
    out
}

fn run_oracle(input: &str) -> Vec<String> {
    static ORACLE: OnceLock<PathBuf> = OnceLock::new();
    let bin = ORACLE.get_or_init(build_oracle);
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("oracle runs");
    let mut stdin = child.stdin.take().unwrap();
    let data = input.to_owned();
    let writer = std::thread::spawn(move || stdin.write_all(data.as_bytes()).unwrap());
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn compare(name: &str, inputs: &[String], expected: &[String]) {
    let mut input = String::new();
    for line in inputs {
        input.push_str(line);
        input.push('\n');
    }
    let got = run_oracle(&input);
    assert_eq!(got.len(), expected.len(), "{name}: line count");
    let mismatches: Vec<_> = got
        .iter()
        .zip(expected)
        .zip(inputs)
        .filter(|((g, e), _)| g != e)
        .take(10)
        .map(|((g, e), i)| format!("in `{i}`: C `{g}` Rust `{e}`"))
        .collect();
    assert!(
        mismatches.is_empty(),
        "{name}: {} vectors, mismatches:\n{}",
        inputs.len(),
        mismatches.join("\n")
    );
    eprintln!("{name}: {} vectors identical in C and Rust", inputs.len());
}

fn hex(buf: &[u8]) -> String {
    let mut s = String::with_capacity(buf.len() * 2);
    for b in buf {
        write!(s, "{b:02x}").unwrap();
    }
    s
}

fn action_index(a: Action) -> u8 {
    match a {
        Action::Diagnostics => 0,
        Action::Manual => 1,
        Action::BothFailing => 2,
        Action::Boot => 3,
        Action::Stop => 4,
    }
}

fn reason_index(r: Reason) -> usize {
    match r {
        Reason::Boot(b) => BootReason::ALL.iter().position(|x| *x == b).unwrap(),
        Reason::Diagnostics => 10,
    }
}

fn fmt_decision(d: &Decision) -> String {
    format!(
        "{} {} {} {} {} {} {} {} {} {} {} {}",
        action_index(d.action),
        reason_index(d.reason),
        d.slot.index(),
        d.committed.index(),
        u8::from(d.trial),
        u8::from(d.record_valid),
        d.flags,
        d.tried,
        d.state,
        d.fail_count,
        d.seq,
        d.reg
    )
}

fn rust_parse_line(buf: &[u8]) -> String {
    match record::parse(buf) {
        Ok(r) => format!(
            "1 {} {} {} {}",
            r.seq,
            r.active.index(),
            r.flags,
            r.max_fail
        ),
        Err(_) => "0".into(),
    }
}

fn golden() -> [u8; 64] {
    let rec = Record {
        seq: 7,
        active: Slot::B,
        flags: 0x07,
        max_fail: 3,
        commit_time: 0x6766_e400,
        build_id: [
            [0x67, 0x45, 0x23, 0x01, 0, 0, 0, 0],
            [0xef, 0xcd, 0xab, 0x89, 0, 0, 0, 0],
        ],
    };
    let enc = rec.encode().unwrap();
    let mut g = [0u8; 64];
    g.copy_from_slice(&enc[..64]);
    g
}

fn with_crc(mut buf: [u8; 64]) -> [u8; 64] {
    let crc = crc32(&buf[..60]);
    buf[60..64].copy_from_slice(&crc.to_le_bytes());
    buf
}

#[test]
fn crc_matches_uboot() {
    let mut rng = Lcg(1);
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    for len in (0..200).chain([4095, 4096]) {
        let buf: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        inputs.push(format!("C {}", hex(&buf)));
        expected.push(format!("{:08x}", crc32(&buf)));
    }
    compare("crc32", &inputs, &expected);
}

#[test]
fn reason_names_match_uboot() {
    let inputs: Vec<String> = (0..12).map(|i| format!("N {i}")).collect();
    let mut expected: Vec<String> = BootReason::ALL
        .iter()
        .map(|r| r.name().to_owned())
        .collect();
    expected.push("diagnostics".into());
    expected.push("unknown".into());
    compare("reason names", &inputs, &expected);
}

#[test]
fn record_parse_matches_uboot() {
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    let mut push = |buf: &[u8]| {
        inputs.push(format!("P {}", hex(buf)));
        expected.push(rust_parse_line(buf));
    };
    let g = golden();
    push(&g);
    for len in [0usize, 1, 59, 63] {
        push(&g[..len]);
    }
    let mut leb = vec![0xffu8; LEB_SIZE];
    leb[..64].copy_from_slice(&g);
    push(&leb);
    push(&[0xff; LEB_SIZE]);
    push(&[0x00; LEB_SIZE]);
    for bit in 0..512 {
        let mut b = g;
        b[bit / 8] ^= 1 << (bit % 8);
        push(&b);
    }
    for off in [4usize, 5, 6, 7, 12, 13, 14, 15] {
        for v in 0..=255u8 {
            let mut b = g;
            b[off] = v;
            push(&with_crc(b));
        }
    }
    for s in [
        0u32,
        1,
        2,
        0x7fff_ffff,
        0x8000_0000,
        0xffff_fffe,
        0xffff_ffff,
    ] {
        let mut b = g;
        b[8..12].copy_from_slice(&s.to_le_bytes());
        push(&with_crc(b));
    }
    let mut rng = Lcg(2);
    for _ in 0..20_000 {
        let mut b = g;
        for x in b.iter_mut().take(60).skip(8) {
            *x = rng.byte();
        }
        b[12] = rng.byte() % 3;
        b[13] = rng.byte() % 9;
        b[14] = rng.byte() % 9;
        push(&with_crc(b));
    }
    for _ in 0..2_000 {
        let b: Vec<u8> = (0..64).map(|_| rng.byte()).collect();
        push(&b);
    }
    compare("record parse", &inputs, &expected);
}

#[test]
fn linux_encoded_records_parse_identically_in_uboot() {
    let mut rng = Lcg(3);
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    for i in 0..5_000u32 {
        let active = if rng.next() & 1 == 0 {
            Slot::A
        } else {
            Slot::B
        };
        let rec = Record {
            seq: match i % 5 {
                0 => 1,
                1 => 0xffff_fffe,
                2 => 0x8000_0000,
                _ => (rng.next() % 0xffff_fffe) + 1,
            },
            active,
            flags: active.bootable_flag() | (rng.byte() & 0x07),
            max_fail: (rng.byte() % 7) + 1,
            commit_time: u64::from(rng.next()) << 16,
            build_id: [
                core::array::from_fn(|_| rng.byte()),
                core::array::from_fn(|_| rng.byte()),
            ],
        };
        let enc = rec.encode().unwrap();
        inputs.push(format!("P {}", hex(&enc)));
        expected.push(format!(
            "1 {} {} {} {}",
            rec.seq,
            rec.active.index(),
            rec.flags,
            rec.max_fail
        ));
        assert_eq!(record::parse(&enc).unwrap(), rec);
    }
    compare("Linux encode -> U-Boot parse", &inputs, &expected);
}

#[test]
fn copy_selection_matches_uboot() {
    let edges = [
        1u32,
        2,
        3,
        0x7fff_fffe,
        0x7fff_ffff,
        0x8000_0000,
        0x8000_0001,
        0x8000_0002,
        0xffff_fffd,
        0xffff_fffe,
    ];
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    let mut push = |v0: bool, s0: u32, v1: bool, s1: u32| {
        inputs.push(format!("S {} {s0:x} {} {s1:x}", u8::from(v0), u8::from(v1)));
        let chosen = seq::select(v0.then_some(s0), v1.then_some(s1));
        expected.push(match chosen {
            None => "-1 0".into(),
            Some(0) => format!("0 {s0}"),
            Some(_) => format!("1 {s1}"),
        });
    };
    for &a in &edges {
        for &b in &edges {
            for v in 0..4u8 {
                push(v & 1 != 0, a, v & 2 != 0, b);
            }
        }
        push(true, a, true, seq::next(a));
        push(true, seq::next(a), true, a);
    }
    let mut rng = Lcg(4);
    for _ in 0..50_000 {
        let a = rng.next();
        let b = if rng.next() & 1 == 0 {
            rng.next()
        } else {
            a.wrapping_add(rng.next() % 4)
        };
        push(true, a, true, b);
    }
    compare("copy selection", &inputs, &expected);
}

fn decide_line(input: &Inputs) -> String {
    let key = match input.key {
        Key::None => 0,
        Key::Short => 1,
        Key::Long => 2,
    };
    format!(
        "D {} {:x} {} {} {:x} {} {} {}",
        input.el,
        input.reg,
        key,
        u8::from(input.record_valid),
        input.record.seq,
        input.record.active_slot,
        input.record.flags,
        input.record.max_fail
    )
}

fn rust_chain(input: &Inputs) -> (String, Vec<Decision>) {
    let mut d = uboot::decide(input);
    let mut all = vec![d];
    for _ in 0..3 {
        uboot::load_failed(&mut d);
        all.push(d);
    }
    let line = all.iter().map(fmt_decision).collect::<Vec<_>>().join("|");
    (line, all)
}

fn chosen_round_trip(d: &Decision) {
    if !matches!(
        d.action,
        Action::Boot | Action::Manual | Action::BothFailing
    ) {
        return;
    }
    let Reason::Boot(reason) = d.reason else {
        panic!("boot without a boot reason");
    };
    let slot = format!("{}\0", d.slot.letter());
    let reason_s = format!("{}\0", reason.name());
    let trial = u32::from(d.trial).to_be_bytes();
    let fc = u32::from(d.fail_count).to_be_bytes();
    let seq = d.seq.to_be_bytes();
    let info = BootInfo::from_chosen(|k| match k {
        "opendot,slot" => Some(slot.as_bytes()),
        "opendot,boot-reason" => Some(reason_s.as_bytes()),
        "opendot,trial" => Some(&trial[..]),
        "opendot,fail-count" => Some(&fc[..]),
        "opendot,record-seq" => Some(&seq[..]),
        _ => None,
    })
    .unwrap_or_else(|e| panic!("U-Boot output {d:?} rejected by Linux: {e:?}"));
    assert_eq!(info.slot, d.slot);
    assert_eq!(info.reason, reason);
    assert_eq!(info.trial, d.trial);
    assert_eq!(info.fail_count, u32::from(d.fail_count));
    assert_eq!(info.record_seq, d.seq);
}

#[test]
fn boot_decision_matches_uboot() {
    let mut states: Vec<u8> = vec![
        0x00, 0xc0, 0xc1, 0xe0, 0xe1, 0x01, 0x03, 0xff, 0xa0, 0xa5, 0xaf, 0xb0, 0xb5, 0xbf, 0x12,
    ];
    states.extend(0xa1..=0xa4);
    states.extend(0xb1..=0xb4);
    let seqs = [1u32, 7, 0, 0xffff_ffff, 0xffff_fffe, 0x8000_0000];
    let mut records = vec![(false, RawRecord::default())];
    for active in 0..3u8 {
        for flags in 0..8u8 {
            for max_fail in 0..9u8 {
                records.push((
                    true,
                    RawRecord {
                        seq: 0,
                        active_slot: active,
                        flags,
                        max_fail,
                    },
                ));
            }
        }
    }
    let mut rng = Lcg(5);
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    let mut push = |input: Inputs| {
        let (line, chain) = rust_chain(&input);
        for d in &chain {
            chosen_round_trip(d);
        }
        inputs.push(decide_line(&input));
        expected.push(line);
    };
    let mut n = 0usize;
    for &st in &states {
        for fc in 0..16u32 {
            for key in [Key::None, Key::Short, Key::Long] {
                for &(rv, rec) in &records {
                    let foreign = rng.next() & 0xfff0_00ff;
                    let mut rec = rec;
                    rec.seq = seqs[n % seqs.len()];
                    n += 1;
                    push(Inputs {
                        el: if n.is_multiple_of(97) { 3 } else { 2 },
                        reg: foreign | (u32::from(st) << 8) | (fc << 16),
                        key,
                        record_valid: rv,
                        record: rec,
                    });
                }
            }
        }
    }
    for st in 0..=255u32 {
        for fc in 0..16u32 {
            for key in [Key::None, Key::Short, Key::Long] {
                for active in 0..2u8 {
                    push(Inputs {
                        el: 2,
                        reg: (rng.next() & 0xfff0_00ff) | (st << 8) | (fc << 16),
                        key,
                        record_valid: true,
                        record: RawRecord {
                            seq: 9,
                            active_slot: active,
                            flags: 0x07,
                            max_fail: 3,
                        },
                    });
                }
            }
        }
    }
    compare("od_decide + od_load_failed chain", &inputs, &expected);
}
