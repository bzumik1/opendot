use opendot_flasher::core::bytes::hex;
use opendot_flasher::core::plan::Slot;
use opendot_flasher::core::record::{SlotRecord, build_id, record_image};
use std::path::PathBuf;
use std::process::Command;

const LEB: usize = 258048;

fn kit() -> Option<PathBuf> {
    let from_env = std::env::var_os("OPENDOT_KIT_DIR").map(PathBuf::from);
    let beside = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../usb-flasher");
    [from_env, Some(beside)]
        .into_iter()
        .flatten()
        .find(|dir| dir.join("make_record.py").is_file())
}

fn squashfs(used: u64, total: usize, fill: u8) -> Vec<u8> {
    let mut data = vec![fill; total];
    for byte in &mut data[..used as usize] {
        *byte = fill ^ 0x5a;
    }
    data[..4].copy_from_slice(b"hsqs");
    data[40..48].copy_from_slice(&used.to_le_bytes());
    data
}

fn work(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("opendot-r1-rec-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_record_matches_the_python_tool_byte_for_byte() {
    let Some(kit) = kit() else {
        println!("skipped: no make_record.py (set OPENDOT_KIT_DIR)");
        return;
    };
    let dir = work("cross");
    let sys_a = squashfs(5000, 8192 * 2, 0xff);
    let sys_b = squashfs(4096, 4096 * 3, 0xff);
    std::fs::write(dir.join("a.sqsh"), &sys_a).unwrap();
    std::fs::write(dir.join("b.sqsh"), &sys_b).unwrap();
    let id_a = build_id(&sys_a).unwrap();
    let id_b = build_id(&sys_b).unwrap();
    let cases: [(u32, Slot, bool, bool); 5] = [
        (1, Slot::A, true, false),
        (7, Slot::B, false, true),
        (9, Slot::A, true, true),
        (300, Slot::B, true, true),
        (0xffff_fffe, Slot::A, true, true),
    ];
    for (index, (seq, active, has_a, has_b)) in cases.iter().enumerate() {
        let out = dir.join(format!("out{index}.bin"));
        let mut command = Command::new("python3");
        command
            .arg("-I")
            .arg(kit.join("make_record.py"))
            .args(["--seq", &seq.to_string(), "--active"])
            .arg(if *active == Slot::A { "a" } else { "b" });
        if *has_a {
            command.arg("--system-a").arg(dir.join("a.sqsh"));
        }
        if *has_b {
            command.arg("--system-b").arg(dir.join("b.sqsh"));
        }
        let status = command.arg(&out).output().unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let record = SlotRecord {
            seq: *seq,
            active: *active,
            flags: 4 | u8::from(*has_a) | (u8::from(*has_b) << 1),
            max_fail: 3,
            build_a: if *has_a {
                id_a.clone()
            } else {
                "0000000000000000".into()
            },
            build_b: if *has_b {
                id_b.clone()
            } else {
                "0000000000000000".into()
            },
        };
        let ours = record_image(&record, LEB).unwrap();
        let theirs = std::fs::read(&out).unwrap();
        assert_eq!(hex(&ours[..64]), hex(&theirs[..64]), "case {index}");
        assert!(ours == theirs, "case {index}: image differs");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_python_tool_and_the_engine_refuse_the_same_images() {
    let mut cut = squashfs(4096, 4096, 0xff);
    cut[40..48].copy_from_slice(&8192u64.to_le_bytes());
    assert!(build_id(&cut).is_err());
    let mut dirty = squashfs(4096, 8192, 0xff);
    dirty[5000] = 0;
    assert!(build_id(&dirty).is_err());
    assert!(build_id(b"nope").is_err());
    let Some(kit) = kit() else {
        println!("skipped: no make_record.py (set OPENDOT_KIT_DIR)");
        return;
    };
    let dir = work("refuse");
    for (name, data) in [("cut", cut), ("dirty", dirty)] {
        std::fs::write(dir.join(name), data).unwrap();
        let out = Command::new("python3")
            .arg("-I")
            .arg(kit.join("make_record.py"))
            .args(["--seq", "1", "--active", "a", "--system-a"])
            .arg(dir.join(name))
            .arg(dir.join(format!("{name}.out")))
            .output()
            .unwrap();
        assert!(!out.status.success(), "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
