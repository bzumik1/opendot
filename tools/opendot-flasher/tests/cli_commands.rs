mod server;

use opendot_flasher::cli::{self, Command, Io, RecordArgs};
use server::*;
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::PathBuf;

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn capture(
    work: impl FnOnce(&mut Io) -> Result<(), opendot_flasher::api::Stop>,
) -> (String, Result<(), opendot_flasher::api::Stop>) {
    let mut input = Cursor::new(Vec::new());
    let mut out: Vec<u8> = Vec::new();
    let result = {
        let mut io = Io {
            input: &mut input,
            out: &mut out,
            tty: false,
            live: false,
        };
        work(&mut io)
    };
    (String::from_utf8(out).unwrap(), result)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn squashfs(blocks: usize, fill: u8) -> Vec<u8> {
    let used = blocks * 4096;
    let mut data = vec![fill; used + 8192];
    data[..4].copy_from_slice(b"hsqs");
    data[40..48].copy_from_slice(&(used as u64 - 17).to_le_bytes());
    for byte in &mut data[used..] {
        *byte = 0xff;
    }
    data
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn parse_accepts_the_documented_forms() {
    assert!(matches!(cli::parse(&[]).unwrap(), Command::Serve(_)));
    assert!(
        matches!(cli::parse(&words("--port 4000")).unwrap(), Command::Serve(options) if options.port == 4000)
    );
    assert!(
        matches!(cli::parse(&words("--no-open")).unwrap(), Command::Serve(options) if options.no_open)
    );
    assert!(
        matches!(cli::parse(&words("--demo --no-open --port 4000")).unwrap(), Command::Demo(options) if options.no_open && options.port == 4000)
    );
    assert!(matches!(
        cli::parse(&words("--cli")).unwrap(),
        Command::Guided(_)
    ));
    assert!(
        matches!(cli::parse(&words("cli --session /x --copy-to /y")).unwrap(), Command::Guided(options) if options.session == Some("/x".into()) && options.copy_to == Some("/y".into()))
    );
    let full = words("--cli --flasher f --package p --approved a --uboot u --keys k");
    let Command::Guided(options) = cli::parse(&full).unwrap() else {
        panic!()
    };
    assert_eq!(options.flasher, Some(PathBuf::from("f")));
    assert_eq!(options.package, Some(PathBuf::from("p")));
    assert_eq!(options.approved, Some(PathBuf::from("a")));
    assert_eq!(options.uboot, Some(PathBuf::from("u")));
    assert_eq!(options.keys, Some(PathBuf::from("k")));
    let Command::Guided(options) = cli::parse(&words("--cli --uboot-a a --uboot-b b")).unwrap()
    else {
        panic!()
    };
    assert_eq!(options.uboot, None);
    assert_eq!(options.uboot_a, Some(PathBuf::from("a")));
    assert_eq!(options.uboot_b, Some(PathBuf::from("b")));
    assert!(matches!(
        cli::parse(&words("status --session s")).unwrap(),
        Command::Status(_)
    ));
    assert!(matches!(
        cli::parse(&words("verify-backup")).unwrap(),
        Command::VerifyBackup(_)
    ));
    assert!(matches!(cli::parse(&words("wifi")).unwrap(), Command::Wifi));
    assert!(matches!(
        cli::parse(&words("rollback")).unwrap(),
        Command::Rollback(_)
    ));
    assert!(matches!(
        cli::parse(&words("serve --help")).unwrap(),
        Command::Help
    ));
    assert!(matches!(
        cli::parse(&words("--help")).unwrap(),
        Command::Help
    ));
}

#[test]
fn parse_refuses_bad_input() {
    for bad in [
        "--yes",
        "--cli --yes",
        "--port",
        "--port x",
        "--port 70000",
        "serve extra",
        "status extra",
        "record --active a out",
        "record --seq 1 out",
        "record --seq 1 --active c out",
        "record --seq 1 --active a",
        "record --seq 1 --active a one two",
        "--session",
        "--session --demo",
        "--session --no-open",
        "--cli --package --keys k",
        "--demo --seq 1",
        "--demo --active a",
        "--demo --system-a f",
        "--demo --system-b f",
        "--demo --session s",
        "--demo --copy-to s",
        "--demo --flasher f",
        "--demo --cli",
        "--cli --demo",
        "rollback --demo",
        "--cli --no-open",
        "status --no-open",
    ] {
        assert!(cli::parse(&words(bad)).is_err(), "{bad}");
    }
    let record = cli::parse(&words("record --seq 3 --active b --system-b s.img out.img")).unwrap();
    let Command::Record(RecordArgs {
        seq,
        active,
        system_a,
        system_b,
        out,
    }) = record
    else {
        panic!()
    };
    assert_eq!(
        (seq, active, system_a, system_b, out),
        (3, 'b', None, Some("s.img".into()), "out.img".into())
    );
    assert!(cli::HELP.contains("--help"));
}

#[test]
fn record_has_the_reference_layout() {
    let temp = Temp::new();
    let a = squashfs(3, 0x11);
    let b = squashfs(5, 0x22);
    let args = RecordArgs {
        seq: 7,
        active: 'b',
        system_a: Some(temp.write("a.sqfs", &a)),
        system_b: Some(temp.write("b.sqfs", &b)),
        out: temp.path("record.img"),
    };
    let (out, result) = capture(|io| cli::record(&args, io));
    result.unwrap();
    let image = std::fs::read(&args.out).unwrap();
    assert_eq!(image.len(), 2 * 258_048);
    let (first, second) = image.split_at(258_048);
    assert_eq!(first, second);
    assert!(first[64..].iter().all(|byte| *byte == 0xff));
    assert_eq!(&first[0..4], &0x5242_444Fu32.to_le_bytes());
    assert_eq!(&first[4..6], &1u16.to_le_bytes());
    assert_eq!(&first[6..8], &64u16.to_le_bytes());
    assert_eq!(&first[8..12], &7u32.to_le_bytes());
    assert_eq!((first[12], first[13], first[14], first[15]), (1, 7, 3, 0));
    assert_eq!(&first[16..24], &[0u8; 8]);
    let build_a = &Sha256::digest(&a[..3 * 4096])[..8];
    let build_b = &Sha256::digest(&b[..5 * 4096])[..8];
    assert_eq!(&first[24..32], build_a);
    assert_eq!(&first[32..40], build_b);
    assert_eq!(&first[40..60], &[0u8; 20]);
    assert_eq!(&first[60..64], &crc32(&first[..60]).to_le_bytes());
    let digest = hex(&Sha256::digest(&image));
    assert_eq!(
        out,
        format!(
            "sequence 7, active b, bootable ab\nbuild a {}\nbuild b {}\n{digest}  {}\n",
            hex(build_a),
            hex(build_b),
            args.out.display()
        )
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&args.out).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn record_one_slot() {
    let temp = Temp::new();
    let b = squashfs(2, 0x33);
    let args = RecordArgs {
        seq: 1,
        active: 'b',
        system_a: None,
        system_b: Some(temp.write("b.sqfs", &b)),
        out: temp.path("r.img"),
    };
    let (out, result) = capture(|io| cli::record(&args, io));
    result.unwrap();
    assert!(out.starts_with("sequence 1, active b, bootable b\nbuild b "));
    assert!(!out.contains("build a"));
    let image = std::fs::read(&args.out).unwrap();
    assert_eq!(image[13], 6);
    assert_eq!(&image[24..32], &[0u8; 8]);
}

#[test]
fn record_refuses_what_the_reference_refuses() {
    let temp = Temp::new();
    let good = temp.write("good.sqfs", &squashfs(2, 0x44));
    let short = temp.write("short.sqfs", b"hsqs");
    let wrong = temp.write("wrong.sqfs", &[0u8; 200]);
    let mut dirty = squashfs(2, 0x44);
    let end = dirty.len();
    dirty[end - 1] = 0;
    let dirty = temp.write("dirty.sqfs", &dirty);
    let mut cut = squashfs(2, 0x44);
    cut.truncate(4096);
    let cut = temp.write("cut.sqfs", &cut);
    let args =
        |seq: u32, active: char, a: Option<&PathBuf>, b: Option<&PathBuf>, name: &str| RecordArgs {
            seq,
            active,
            system_a: a.cloned(),
            system_b: b.cloned(),
            out: temp.path(name),
        };
    let cases = [
        args(0, 'a', Some(&good), None, "o1"),
        args(0xFFFF_FFFF, 'a', Some(&good), None, "o2"),
        args(1, 'b', Some(&good), None, "o3"),
        args(1, 'a', None, None, "o4"),
        args(1, 'a', Some(&short), None, "o5"),
        args(1, 'a', Some(&wrong), None, "o6"),
        args(1, 'a', Some(&dirty), None, "o7"),
        args(1, 'a', Some(&cut), None, "o8"),
        args(1, 'a', Some(&temp.path("missing")), None, "o9"),
    ];
    for case in cases {
        let (_, result) = capture(|io| cli::record(&case, io));
        assert!(result.is_err(), "{}", case.out.display());
        assert!(!case.out.exists());
    }
    let ok = args(1, 'a', Some(&good), None, "again");
    capture(|io| cli::record(&ok, io)).1.unwrap();
    assert!(capture(|io| cli::record(&ok, io)).1.is_err());
}

const PAGE: u64 = 4096;
const OOB: u64 = 256;
const ERASE: u64 = PAGE * 64;

fn backup(temp: &Temp) {
    let raw = (ERASE + ERASE / PAGE * OOB) as usize;
    let mut parts = Vec::new();
    for mtd in 0..8u32 {
        let data = vec![mtd as u8; raw];
        temp.write(&format!("backup/mtd{mtd}/0000"), &data);
        parts.push(serde_json::json!({
            "mtd": mtd, "index": 0, "offset": 0, "length": ERASE, "bytes": raw,
            "sha256": hex(&Sha256::digest(&data)), "ecc": [], "boot": "x"
        }));
    }
    let mtds: Vec<_> = (0..8)
        .map(|index| {
            serde_json::json!({
                "index": index, "size": ERASE, "erase": ERASE, "write": PAGE, "oob": OOB,
                "name": format!("part{index}")
            })
        })
        .collect();
    let manifest =
        serde_json::json!({ "version": 1, "mtds": mtds, "parts": parts, "complete": true });
    temp.write("backup/manifest.json", manifest.to_string().as_bytes());
}

#[test]
fn verify_backup_checks_every_part() {
    let temp = Temp::new();
    backup(&temp);
    let (out, result) = capture(|io| cli::verify_backup(&temp.0, io));
    result.unwrap();
    assert!(out.contains("8 parts checked"));
    let good = std::fs::read(temp.path("backup/mtd3/0000")).unwrap();
    temp.write("backup/mtd3/0000", &vec![9u8; good.len()]);
    assert_eq!(
        capture(|io| cli::verify_backup(&temp.0, io))
            .1
            .unwrap_err()
            .code,
        "E_BACKUP"
    );
    temp.write("backup/mtd3/0000", &good);
    capture(|io| cli::verify_backup(&temp.0, io)).1.unwrap();
    std::fs::remove_file(temp.path("backup/mtd5/0000")).unwrap();
    assert_eq!(
        capture(|io| cli::verify_backup(&temp.0, io))
            .1
            .unwrap_err()
            .code,
        "E_BACKUP"
    );
}

#[test]
fn verify_backup_refuses_an_incomplete_list() {
    let temp = Temp::new();
    assert!(capture(|io| cli::verify_backup(&temp.0, io)).1.is_err());
    backup(&temp);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(temp.path("backup/manifest.json")).unwrap()).unwrap();
    manifest["complete"] = false.into();
    temp.write("backup/manifest.json", manifest.to_string().as_bytes());
    assert!(capture(|io| cli::verify_backup(&temp.0, io)).1.is_err());
    manifest["complete"] = true.into();
    let parts = manifest["parts"].clone();
    manifest["parts"].as_array_mut().unwrap().pop();
    temp.write("backup/manifest.json", manifest.to_string().as_bytes());
    assert!(capture(|io| cli::verify_backup(&temp.0, io)).1.is_err());
    manifest["parts"] = parts;
    manifest["mtds"] = serde_json::json!([]);
    temp.write("backup/manifest.json", manifest.to_string().as_bytes());
    assert!(capture(|io| cli::verify_backup(&temp.0, io)).1.is_err());
}

#[test]
fn status_reads_the_session_without_a_device() {
    let temp = Temp::new();
    let (out, result) = capture(|io| cli::status(&temp.0, io));
    result.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out).unwrap()["session"],
        "none"
    );
    temp.write(
        "session.json",
        br#"{"mode":"forward","position":2,"rollback":null,"mac":"secret"}"#,
    );
    backup(&temp);
    let (out, _) = capture(|io| cli::status(&temp.0, io));
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["session"], "present");
    assert_eq!(value["step"], "backup");
    assert_eq!(value["position"], 2);
    assert_eq!(value["backup"], true);
    assert!(!out.contains("secret"));
}
