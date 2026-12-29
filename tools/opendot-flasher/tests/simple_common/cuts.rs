use super::*;
use serde_json::json;
use std::sync::Arc;

pub struct Write {
    pub phase: Phase,
    pub next: Phase,
    pub command: &'static str,
    pub tear: &'static str,
}

fn open_write(write: &Write, cut: Cut) -> (Bench, Arc<SimpleEngine>) {
    let bench = Bench::at(write.phase);
    match cut {
        Cut::Power => match write.tear {
            "access" => bench.fault(json!({"access": true})),
            "provision" => bench.fault(json!({"provision": true})),
            volume => bench.fault(json!({"tear": {"volume": volume}})),
        },
        _ => bench.world().cuts = vec![(write.command, cut)],
    }
    let engine = bench.engine();
    let result = go(&engine, Go::Retry);
    assert_eq!(code(result), "E_LINK");
    assert_eq!(stopped(&engine), ("E_LINK".into(), ProblemKind::Retry));
    assert_eq!(bench.journal().write.unwrap().step, write.phase);
    (bench, engine)
}

fn find_it_gone(engine: &SimpleEngine) {
    assert_eq!(code(go(engine, Go::Retry)), "E_LINK");
    assert_eq!(stopped(engine), ("E_LINK".into(), ProblemKind::Plug));
    assert_eq!(code(go(engine, Go::Retry)), "E_SILENT");
    assert_eq!(stopped(engine), ("E_LINK".into(), ProblemKind::Plug));
    assert_eq!(code(go(engine, Go::Unplugged { sure: false })), "E_CONFIRM");
    assert_eq!(stopped(engine).1, ProblemKind::Plug);
}

pub fn goes_on(write: Write, cut: Cut) {
    let (bench, engine) = open_write(&write, cut);
    bench.kill(write.next);
    if cut == Cut::Power {
        find_it_gone(&engine);
        let _ = go(&engine, Go::Unplugged { sure: true });
    } else {
        go(&engine, Go::Retry).unwrap_err();
    }
    let state = bench.journal();
    assert_eq!(state.phase, write.next, "{:?}", view(&engine));
    assert!(state.write.is_none());
    if cut == Cut::Power {
        assert!(bench.session.join("later-1/backup/manifest.json").is_file());
    } else {
        assert!(!bench.session.join("later-1").exists());
        assert_eq!(bench.world().bl2_calls, 0);
    }
    check_written(&bench, write.phase);
}

fn check_written(bench: &Bench, phase: Phase) {
    let release = bench.server.files.lock().unwrap().clone();
    let holds = |volume: &str, file: &str| {
        assert!(bench.volume(volume).starts_with(&release[file]), "{volume}")
    };
    let user = bench.base.join("userdata");
    match phase {
        Phase::Access => assert!(user.join("techo5-linux/wlan-mac").is_file()),
        Phase::Provision => assert!(user.join("opendot/api.key").is_file()),
        Phase::SystemB => holds("system_b", "system-cannoli-base.sqfs"),
        Phase::BootB => holds("boot_b", "cannoli-612.itb"),
        Phase::SystemA => holds("system_a", "system-cannoli-base.sqfs"),
        Phase::BootA => holds("boot_a", "cannoli-612.itb"),
        Phase::Record1 | Phase::Record2 => assert!(bench.volume("cache").starts_with(b"ODBR")),
        _ => {
            holds("uboot_a", "file-uboot_a");
            holds("uboot_b", "file-uboot_b");
        }
    }
}

pub fn goes_back(write: Write, cut: Cut) {
    let (bench, engine) = open_write(&write, cut);
    go(&engine, Go::RestoreAsk).unwrap();
    assert_eq!(view(&engine).screen, Screen::Restore);
    let result = go(&engine, Go::Restore { sure: true });
    if cut == Cut::Power {
        assert_eq!(code(result), "E_LINK");
        assert_eq!(stopped(&engine).1, ProblemKind::Plug);
        power_cycle(&engine).unwrap();
    } else {
        result.unwrap();
    }
    let now = view(&engine);
    assert_eq!(now.screen, Screen::Restored, "{now:?}");
    assert!(!now.can_restore);
    bench.is_factory();
}
