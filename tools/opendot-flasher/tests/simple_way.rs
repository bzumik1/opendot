mod simple_common;

use simple_common::*;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

struct Bar {
    over: Arc<AtomicBool>,
    thread: JoinHandle<Vec<(u32, u32)>>,
}

impl Bar {
    fn watch(engine: &Arc<SimpleEngine>) -> Bar {
        let over = Arc::new(AtomicBool::new(false));
        let (engine, done) = (engine.clone(), over.clone());
        let thread = std::thread::spawn(move || {
            let (mut seen, mut samples) = (0, Vec::new());
            while !done.load(Ordering::SeqCst) {
                seen = engine.wait(seen, Duration::from_millis(20));
                let simple = view(&engine);
                if let Some(work) = simple.work {
                    samples.push((simple.stage, work.overall));
                }
            }
            samples
        });
        Bar { over, thread }
    }

    fn never_went_back(self, stage: u32) {
        self.over.store(true, Ordering::SeqCst);
        let samples = self.thread.join().unwrap();
        let shown: Vec<u32> = samples
            .into_iter()
            .filter(|sample| sample.0 == stage)
            .map(|sample| sample.1)
            .collect();
        assert!(shown.len() > 5, "{shown:?}");
        assert!(shown.windows(2).all(|two| two[0] <= two[1]), "{shown:?}");
        assert!(*shown.last().unwrap() >= 500, "{shown:?}");
    }
}

#[test]
fn the_way_to_the_wifi_form() {
    let bench = Bench::new();
    let engine = bench.engine();
    assert_eq!(view(&engine).screen, Screen::Check);
    let bar = Bar::watch(&engine);
    to_backup(&engine);
    go(&engine, Go::Backup).unwrap();
    assert_eq!(view(&engine).screen, Screen::Second);
    assert_eq!(view(&engine).disks.len(), 1);
    go(
        &engine,
        Go::Second {
            disk: "stick".into(),
        },
    )
    .unwrap();
    let now = view(&engine);
    assert_eq!(now.screen, Screen::Install);
    assert!(!now.can_restore);
    assert!(now.untouched);
    bar.never_went_back(3);
    bench.untouched();
    let journal = bench.journal();
    assert_eq!(journal.phase, Phase::Form);
    assert!(journal.acceptance.is_none() && !journal.attached);
    assert_eq!(bench.world().cycles, 1);
    assert!(!bench.sent().contains("flash "));
    let mut list = String::new();
    for name in VOLUMES {
        let saved = fs::read(bench.session.join(format!("factory/{name}.bin"))).unwrap();
        assert!(saved == bench.factory(name), "{name} differs");
        assert_eq!(
            journal.volumes[name],
            opendot_flasher::core::bytes::sha(&saved)
        );
        list.push_str(&format!("{}  {name}.bin\n", journal.volumes[name]));
    }
    let saved = fs::read_to_string(bench.session.join("factory/SHA256SUMS")).unwrap();
    assert!(saved.starts_with(&list));
    assert_eq!(saved.lines().count(), 8);
    let unit =
        opendot_flasher::core::bytes::sha(&fs::read(bench.base.join("vol/idme_nand")).unwrap());
    assert_eq!(journal.unit.as_deref(), Some(unit.as_str()));
    let copy = fs::read_dir(&bench.echo.disk)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    for path in [
        "factory/uboot_a.bin",
        "factory/SHA256SUMS",
        "dump-1/backup/manifest.json",
        "release.json",
        "release.sig",
        "release/flasher",
    ] {
        assert!(copy.join(path).is_file(), "{path}");
    }
}

#[test]
fn from_the_wifi_form_to_done() {
    let bench = Bench::at(Phase::Form);
    let engine = bench.engine();
    assert_eq!(view(&engine).screen, Screen::Install);
    assert!(view(&engine).resumed);
    let bar = Bar::watch(&engine);
    install_form(&engine).unwrap();
    bar.never_went_back(4);
    let done = view(&engine);
    assert_eq!(done.screen, Screen::Done, "{done:?}");
    let result = done.result.unwrap();
    assert!(result.started);
    assert_eq!(format!("{:?}", result.reserve), "Checked");
    assert!(result.name.starts_with("opendot-"));
    assert!(done.can_restore);
    bench.is_installed();
    assert_eq!(bench.world().cycles, 3);
    assert_eq!(bench.world().tried, 1);

    let sent = bench.sent();
    let pair = sent.find("flash write-pair").unwrap();
    assert!(!sent[pair..].contains(" reboot"), "rebooted after the pair");
    assert!(sent[..pair].contains(" reboot"));

    let journal = bench.journal();
    let mac = journal.mac.clone().unwrap();
    let stored = fs::read_to_string(bench.base.join("userdata/techo5-linux/wlan-mac")).unwrap();
    assert_eq!(stored, format!("{}\n", mac.to_lowercase()));
    let key = fs::read_to_string(bench.base.join("userdata/opendot/api.key")).unwrap();
    assert!(key.starts_with(&format!("{} ", mac.to_uppercase())));

    let secret = engine.act(Action::Reveal).unwrap().unwrap();
    assert!(key.contains(&secret));
    let shown = format!("{:?}", engine.snapshot());
    for private in [journal.unit.unwrap(), mac, secret, SSID.to_owned()] {
        assert!(!shown.contains(&private), "a private value is shown");
    }
}
