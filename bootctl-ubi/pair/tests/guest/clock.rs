use super::*;
use std::os::fd::AsRawFd;

fn loopback() {
    assert_eq!(std::process::id(), 1);
    crate::net::require_only_loopback(Path::new("/sys")).unwrap();
    let socket = std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    req.ifr_name[0] = b'l' as _;
    req.ifr_name[1] = b'o' as _;
    let set = |op, req: &mut libc::ifreq| {
        let rc = unsafe { libc::ioctl(socket.as_raw_fd(), op, req) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
    };
    set(libc::SIOCGIFFLAGS as _, &mut req);
    unsafe { req.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short };
    set(libc::SIOCSIFFLAGS as _, &mut req);
}

fn exchange(id: &[u8; 16], seconds: u64, epoch: &str) -> Option<TimeSample> {
    let out = Command::new("/clock")
        .args([
            "--exact",
            "api::tests::maintenance_guest_clock",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("OPENDOT_LAB_BOOT", hex(id))
        .env("OPENDOT_LAB_UPTIME", seconds.to_string())
        .env("OPENDOT_LAB_EPOCH", epoch)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("test result: ok. 1 passed; 0 failed;"));
    let mut lines = text.lines().filter_map(|s| s.strip_prefix("LAB sample "));
    let line = lines.next().unwrap();
    assert!(lines.next().is_none());
    match epoch {
        "disconnect" => assert_eq!(line, "disconnected"),
        "0" => assert_eq!(line, "invalid"),
        _ => {
            let mut fields = line.split_whitespace();
            let boot_id = bootctl::identity::unhex(fields.next().unwrap()).unwrap();
            let uptime = Duration::from_secs(fields.next().unwrap().parse().unwrap());
            let epoch_seconds = fields.next().unwrap().parse().unwrap();
            assert!(fields.next().is_none());
            assert_eq!(boot_id, *id);
            assert_eq!(uptime.as_secs(), seconds);
            assert_eq!(epoch_seconds, epoch.parse::<u32>().unwrap());
            return Some(TimeSample {
                boot_id,
                uptime,
                epoch_seconds,
            });
        }
    }
    None
}

fn agent_scan(rig: &Rig, current: &bootctl::RunningSystem, before: &Flash) {
    use crate::common::{chosen, stage1, uuid};
    let slot = current.boot().slot;
    let root = Path::new("/dev/shm").join(format!("scan-{slot:?}"));
    fs::create_dir(&root).unwrap();
    let props = root.join("chosen");
    fs::create_dir(&props).unwrap();
    for (name, value) in chosen(current.boot(), &current.build().fit_sha256) {
        fs::write(props.join(name), value).unwrap();
    }
    fs::write(root.join("uuid"), uuid(current.boot_id())).unwrap();
    fs::write(
        root.join("stage1"),
        stage1(slot, current.boot_id(), &current.build().system),
    )
    .unwrap();
    let mut extra = rig.old;
    extra.identity.fit_sha256[31] ^= 1;
    let mut wrong = rig.active;
    wrong.identity.fit_sha256[31] ^= 1;
    fs::write(root.join("missing"), signed(&[rig.active])).unwrap();
    fs::write(
        root.join("ambiguous"),
        signed(&[rig.active, rig.old, extra]),
    )
    .unwrap();
    fs::write(root.join("wrong"), signed(&[wrong, rig.old])).unwrap();
    let run = |phase: &str| {
        let out = Command::new("/clock")
            .args([
                "--exact",
                "api::tests::maintenance_guest_scan",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("OPENDOT_SCAN", &root)
            .env("OPENDOT_SCAN_PHASE", phase)
            .env("OPENDOT_APPROVED", rig.dir.join("approved"))
            .env("OPENDOT_APPROVER", hex(&keys().1.to_bytes()))
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success(),
            "{text} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("test result: ok. 1 passed; 0 failed;"));
        assert_eq!(
            text.matches(&format!("LAB scan {slot:?} {phase}")).count(),
            1
        );
    };
    fs::create_dir(root.join("service")).unwrap();
    fs::write(root.join("approver"), hex(&keys().1.to_bytes())).unwrap();
    fs::copy(rig.dir.join("approved"), root.join("approved")).unwrap();
    run("service");
    assert!(checkpoint(&root.join("service")).is_some());
    let schedule = root.join("schedule");
    run("initial");
    let success = checkpoint(&schedule).unwrap();
    let blocks = fit_blocks(before);
    let fallback = &blocks[&(Part::Fit.id(slot.other()), 0)];
    assert_eq!(fallback.len(), 1);
    let bad = fallback[0].0 + 13;
    nand::ctl(&format!("mark {bad} 1 127"));
    run("unreadable");
    let attempt = checkpoint(&schedule).unwrap();
    assert_ne!(attempt.1, success.1);
    run("early");
    assert_eq!(checkpoint(&schedule).unwrap(), attempt);
    nand::ctl(&format!("mark {bad} 1 0"));
    run("retry");
    assert_ne!(checkpoint(&schedule).unwrap().1, attempt.1);
}

pub(super) fn run() -> String {
    loopback();
    let [old, new] = ["old", "new"].map(real);
    let mut rig = Rig::new(old, small(7, LEB + PAGE, 5000, Shape::Sparse), Slot::B);
    rewrite(&mut rig, new);
    let list = rig.dir.join("approved");
    let approver = keys().1;
    let fits = Plan {
        packages: [old, new],
        approver: &approver,
        list: &list,
    };
    let dir = Path::new("/dev/shm/network-weekly");
    fs::create_dir(dir).unwrap();
    let state = || checkpoint(dir).unwrap();
    let base = 1_800_000_000u64;
    let week = WEEK.as_secs();
    let mut previous = None;
    for slot in Slot::ALL {
        if slot == Slot::B {
            switch(&mut rig);
        }
        let current = rig.power_on().running().unwrap();
        assert_eq!(current.boot().slot, slot);
        let id = current.boot_id();
        rig.freeze();
        let before = Flash::scan();
        agent_scan(&rig, &current, &before);
        let check = |sample, seconds, due| {
            let mut opened = false;
            let result = poll(
                dir,
                sample,
                Duration::from_secs(seconds),
                &current,
                fits,
                || {
                    opened = true;
                    Ok(())
                },
            );
            assert_eq!(opened, due, "FIT open at {seconds} s: {result:?}");
            result
        };
        let request = |seconds, epoch: u64| exchange(id, seconds, &epoch.to_string()).unwrap();
        let saved = checkpoint(dir);
        for (seconds, bad) in [(5, "0"), (6, "disconnect")] {
            let error = check(exchange(id, seconds, bad), seconds, false).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::NotConnected);
        }
        let epoch = if let Some(stale) = previous {
            assert_eq!(
                check(Some(stale), 7, false).unwrap_err().kind(),
                std::io::ErrorKind::InvalidInput
            );
            assert_eq!(checkpoint(dir), saved);
            let deadline = base + 2 * week;
            assert!(!check(Some(request(8, deadline - 2)), 8, false).unwrap());
            let anchored = checkpoint(dir);
            let jumped = request(9, deadline - 1 + 100 * week);
            assert!(!check(Some(jumped), 9, false).unwrap());
            assert_ne!(anchored, saved);
            assert_eq!(checkpoint(dir), anchored);
            deadline
        } else {
            assert_eq!(checkpoint(dir), None);
            base
        };
        let start = request(10, epoch);
        assert!(check(Some(start), 10, true).unwrap());
        let scanned = state();
        let future = request(11, epoch + 100 * week);
        assert!(!check(Some(future), 11, false).unwrap());
        assert!(!check(Some(future), 9 + week, false).unwrap());
        assert_eq!(state(), scanned);
        assert!(check(Some(future), 10 + week, true).unwrap());
        assert_ne!(state(), scanned);
        let real = request(11 + week, epoch + week + 1);
        assert!(!check(Some(real), 11 + week, false).unwrap());
        previous = Some(real);
        untouched(&before, "clock checks changed the flash");
        rig.finish();
    }
    "slots=2 verified_pairs=4 jumps=2 disconnects=2 invalid=2 stale=1 reboot_checkpoints=1 reboot_jumps=1 agent_scans=6 agent_list_refusals=6 agent_read_errors=2 agent_retry_skips=2 agent_retries=2 service_scans=2 service_skips=2 service_stops=2".into()
}
