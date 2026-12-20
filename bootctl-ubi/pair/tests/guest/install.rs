use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use bootctl::RunningSystem;
use bootctl::record::Record;
use bootctl::slot::Slot;
use bootctl_ubi::UbiStore;
use bootctl_ubi::install::Install;
use bootctl_ubi::maintenance::Approvals;
use otactl::approved::Package;
use otactl::measure::{fit_path, system_path};

use crate::groups::smalls;
use crate::lab::{
    BUILDS, Held, LAYOUT, Outcome, Rig, cache_copies, configure, outage, records, running,
};
use crate::nand;
use crate::trust::{keys, signed_at};
use crate::volumes::Part;

struct Feed {
    data: Vec<u8>,
    at: usize,
    end: usize,
    fail_at: Option<usize>,
    flip: Option<usize>,
    swap: Option<(usize, PathBuf, Vec<u8>)>,
    target: Slot,
    reads: usize,
    eof: bool,
}

impl Feed {
    fn new(target: Slot, package: &Package) -> Feed {
        let builds = Path::new(BUILDS);
        let mut data = fs::read(system_path(builds, package)).unwrap();
        assert_eq!(data.len(), package.identity.system.bytes as usize);
        data.extend(fs::read(fit_path(builds, package)).unwrap());
        assert_eq!(data.len(), total(package));
        Feed {
            end: data.len(),
            data,
            at: 0,
            fail_at: None,
            flip: None,
            swap: None,
            target,
            reads: 0,
            eof: false,
        }
    }

    fn failing_at(mut self, at: usize) -> Feed {
        self.fail_at = Some(at);
        self
    }

    fn flipped_at(mut self, at: usize) -> Feed {
        self.flip = Some(at);
        self
    }

    fn short_by(mut self, missing: usize) -> Feed {
        self.end -= missing;
        self
    }

    fn trailing(mut self) -> Feed {
        self.data.push(0);
        self.end = self.data.len();
        self
    }

    fn swapping_at(mut self, at: usize, list: PathBuf, bytes: Vec<u8>) -> Feed {
        self.swap = Some((at, list, bytes));
        self
    }
}

impl Read for Feed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.reads == 0 {
            target_disabled(self.target);
        }
        self.reads += 1;
        if self.swap.as_ref().is_some_and(|(at, _, _)| self.at >= *at) {
            let (_, list, bytes) = self.swap.take().unwrap();
            let next = list.with_extension("new");
            fs::write(&next, bytes)?;
            fs::rename(&next, &list)?;
        }
        if self.fail_at.is_some_and(|at| self.at >= at) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "transfer interrupted",
            ));
        }
        let limit = self.fail_at.map_or(self.end, |at| at.min(self.end));
        let n = buf.len().min(limit - self.at);
        if n == 0 {
            self.eof = true;
            return Ok(0);
        }
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        if let Some(i) = self.flip.and_then(|f| f.checked_sub(self.at))
            && i < n
        {
            buf[i] ^= 0x40;
        }
        self.at += n;
        Ok(n)
    }
}

fn total(package: &Package) -> usize {
    package.identity.system.bytes as usize + package.fit_bytes as usize
}

fn target_disabled(target: Slot) {
    let all = records();
    assert_eq!(all.len(), 2, "W1: a record copy is missing");
    assert_eq!(all[0], all[1], "W1: the record copies differ");
    assert_eq!(all[0].active, target.other());
    assert!(all[0].is_bootable(target.other()));
    assert!(
        !all[0].is_bootable(target),
        "W1: {target} is still bootable"
    );
}

fn newest() -> Record {
    let all = records();
    let index = bootctl::seq::select(all.first().map(|r| r.seq), all.get(1).map(|r| r.seq))
        .expect("no valid record is left");
    all[index]
}

fn approve(rig: &Rig, sequence: u64, packages: &[Package]) {
    configure(&rig.dir, packages);
    if sequence != 1 {
        fs::write(rig.dir.join("approved"), signed_at(sequence, packages)).unwrap();
    }
}

fn request(
    running: &RunningSystem,
    slot: Slot,
    package: Package,
    approval_sequence: u64,
) -> Install {
    Install {
        boot_id: *running.boot_id(),
        slot,
        seq: newest().seq,
        approval_sequence,
        package,
    }
}

fn attempt(
    rig: &Rig,
    running: &RunningSystem,
    request: &Install,
    feed: &mut Feed,
) -> io::Result<Record> {
    let keys = keys();
    let list = rig.dir.join("approved");
    let approvals = Approvals {
        approver: &keys.1,
        list: &list,
    };
    nand::settle();
    nand::ctl("logreset");
    let result = UbiStore::open()
        .unwrap()
        .install(running, request, approvals, &mut *feed);
    nand::settle();
    result
}

fn refused(rig: &Rig, running: &RunningSystem, request: &Install, what: &str) {
    let before = cache_copies();
    let mut feed = Feed::new(rig.target, &request.package);
    let error = attempt(rig, running, request, &mut feed);
    assert!(error.is_err(), "{what}: accepted");
    assert_eq!(
        feed.reads, 0,
        "{what}: the input was read before the refusal"
    );
    assert!(
        nand::log().iter().all(|op| op.class == "read"),
        "{what}: the flash changed before the refusal"
    );
    assert!(cache_copies() == before, "{what}: a record copy changed");
}

pub(super) fn unmarked(rig: &Rig, new: &Package, what: &str) -> Outcome {
    let outcome = rig.check(new);
    assert!(!outcome.marked, "{what}: {}", outcome.name());
    assert_eq!(outcome.copies_lost, 0, "{what}");
    assert!(!outcome.diverged, "{what}");
    target_disabled(rig.target);
    outcome
}

fn failed(rig: &Rig, package: Package, feed: Feed, what: &str) -> Outcome {
    let running = rig.power_on().running().unwrap();
    let request = request(&running, rig.target, package, 1);
    let mut feed = feed;
    let error = attempt(rig, &running, &request, &mut feed);
    assert!(error.is_err(), "{what}: accepted");
    unmarked(rig, &package, what)
}

pub(super) fn ordered(target: Slot, w1_writes: bool) {
    let ids = Part::ALL.map(|p| i64::from(p.id(target)));
    let cache = i64::from(nand::CACHE);
    let layout = i64::from(LAYOUT);
    let log = nand::log();
    let headers: Vec<(usize, &nand::Op)> = log
        .iter()
        .enumerate()
        .filter(|(_, op)| op.class == "vid")
        .collect();
    let copies: Vec<usize> = headers
        .iter()
        .filter(|(_, op)| op.volume == cache && op.lnum < 2)
        .map(|(i, _)| *i)
        .collect();
    let slot: Vec<usize> = headers
        .iter()
        .filter(|(_, op)| ids.contains(&op.volume) || op.volume == layout)
        .map(|(i, _)| *i)
        .collect();
    let first = *slot
        .iter()
        .min()
        .expect("nothing was written to the target");
    let last = *slot.iter().max().unwrap();
    if w1_writes {
        assert_eq!(copies.len(), 4, "{copies:?}");
        assert!(
            copies[1] < first,
            "W1: the target changed before both copies"
        );
    } else {
        assert_eq!(copies.len(), 2, "{copies:?}");
    }
    let mark = copies.len() - 2;
    assert!(
        last < copies[mark],
        "the target was marked before its last write"
    );
}

fn installed(rig: &mut Rig, package: Package, approval_sequence: u64, w1_writes: bool) {
    let running = rig.power_on().running().unwrap();
    assert_eq!(running.boot().slot, rig.target.other());
    let request = request(&running, rig.target, package, approval_sequence);
    let mut feed = Feed::new(rig.target, &package);
    let record = attempt(rig, &running, &request, &mut feed).unwrap();
    assert_eq!(feed.at, total(&package));
    assert!(feed.eof, "the input was not read to its end");
    ordered(rig.target, w1_writes);
    assert_eq!(records(), [record; 2]);
    assert_ne!(record.seq, request.seq);
    assert_eq!(record.active, rig.target.other());
    assert!(record.is_bootable(rig.target.other()));
    assert!(record.is_bootable(rig.target));
    assert_eq!(
        record.build_id[usize::from(rig.target.index())],
        package.identity.system.build_id()
    );
    let outcome = rig.check(&package);
    assert_eq!(outcome.name(), "New/New/bootable");
    assert_eq!(outcome.copies_lost, 0);
    assert!(!outcome.diverged);
    rig.old = package;
    configure(&rig.dir, &[rig.active, rig.old]);
    nand::settle();
    nand::ctl("logreset");
}

fn refusals(rig: &Rig, new: Package) -> usize {
    let target = rig.target;
    approve(rig, 1, &[rig.active, rig.old, new]);
    let running = rig.power_on().running().unwrap();
    let good = request(&running, target, new, 1);
    let mut stale_boot = good;
    stale_boot.boot_id[0] ^= 1;
    let mut stale_seq = good;
    stale_seq.seq = bootctl::seq::next(good.seq);
    let mut wrong_approval = good;
    wrong_approval.approval_sequence = 2;
    let mut active_target = good;
    active_target.slot = target.other();
    let cases = [
        (stale_boot, "stale boot"),
        (stale_seq, "stale seq"),
        (wrong_approval, "wrong approval sequence"),
        (active_target, "active target"),
    ];
    for (request, what) in cases {
        refused(rig, &running, &request, what);
    }
    approve(rig, 1, &[rig.active, rig.old]);
    refused(rig, &running, &good, "unlisted build");
    approve(rig, 1, &[rig.active, rig.old, new]);
    assert_eq!(rig.check(&new).name(), "Old/Old/bootable");
    cases.len() + 1
}

fn run_into(target: Slot, [active, old, new]: [Package; 3]) -> [usize; 5] {
    let mut rig = Rig::new(active, old, target);
    let refusals = refusals(&rig, new);
    let mut interrupted = 0;
    let mut damaged = 0;
    let mut installs = 0;

    let system = new.identity.system.bytes as usize;
    approve(&rig, 1, &[active, rig.old, new]);
    failed(
        &rig,
        new,
        Feed::new(target, &new).failing_at(system / 2),
        "system interrupted",
    );
    outage();
    unmarked(&rig, &new, "system interrupted after reattach");
    interrupted += 1;
    installed(&mut rig, new, 1, false);
    installs += 1;

    let back = old;
    let system = back.identity.system.bytes as usize;
    let fit = back.fit_bytes as usize;
    approve(&rig, 1, &[active, rig.old, back]);
    failed(
        &rig,
        back,
        Feed::new(target, &back).failing_at(system + fit / 2),
        "fit interrupted",
    );
    outage();
    unmarked(&rig, &back, "fit interrupted after reattach");
    interrupted += 1;
    let at_end = failed(
        &rig,
        back,
        Feed::new(target, &back).failing_at(system + fit),
        "no EOF",
    );
    assert_ne!(
        at_end.fit,
        Held::New,
        "the last FIT block was written before EOF"
    );
    outage();
    unmarked(&rig, &back, "no EOF after reattach");
    interrupted += 1;
    installed(&mut rig, back, 1, false);
    installs += 1;

    let next = new;
    let end = total(&next);
    let system = next.identity.system.bytes as usize;
    approve(&rig, 1, &[active, rig.old, next]);
    let extra = failed(
        &rig,
        next,
        Feed::new(target, &next).trailing(),
        "trailing byte",
    );
    assert_ne!(
        extra.fit,
        Held::New,
        "the last FIT block was written before the trailing byte"
    );
    damaged += 1;
    let flipped = Feed::new(target, &next).flipped_at(end - 1);
    let last = failed(&rig, next, flipped, "damaged last byte");
    assert_ne!(last.fit, Held::New);
    damaged += 1;
    failed(
        &rig,
        next,
        Feed::new(target, &next).flipped_at(system / 2),
        "damaged system",
    );
    damaged += 1;
    failed(
        &rig,
        next,
        Feed::new(target, &next).short_by(1),
        "short stream",
    );
    damaged += 1;

    let list = rig.dir.join("approved");
    let packages = [active, rig.old, next];
    let rotated = signed_at(2, &packages);
    let changed = Feed::new(target, &next).swapping_at(system / 2, list.clone(), rotated.clone());
    failed(&rig, next, changed, "approval changed during the transfer");
    assert_eq!(fs::read(&list).unwrap(), rotated);
    let current = rig.power_on().running().unwrap();
    refused(
        &rig,
        &current,
        &request(&current, target, next, 1),
        "superseded approval",
    );
    installed(&mut rig, next, 2, false);
    installs += 1;

    approve(&rig, 1, &[active, rig.old, back]);
    installed(&mut rig, back, 1, true);
    installs += 1;

    let dev = rig.power_on();
    assert_eq!(running(&dev), target.other());
    assert_eq!(*dev.running().unwrap().build(), active.identity);
    drop(dev);
    rig.finish();
    [refusals + 1, interrupted, damaged, 1, installs]
}

pub fn run() -> String {
    let packages = smalls();
    let mut sums = [0; 5];
    for target in Slot::ALL {
        let counts = run_into(target, packages);
        stream(target, packages);
        for (sum, n) in sums.iter_mut().zip(counts) {
            *sum += n;
        }
    }
    assert_eq!(sums, [12, 6, 8, 2, 8]);
    with_identity(|slot| receiver(slot, packages));
    let [refusals, interrupted, damaged, approval_changes, installs] = sums;
    format!(
        "refusals={refusals} interrupted={interrupted} damaged={damaged} approval_changes={approval_changes} installs={installs} streamed=6 disconnects=6 lost_receipts=2 replays=6 receiver=2 receiver_refusals=4 idle_timeout=1"
    )
}

#[derive(Clone, Copy)]
enum Channel {
    Normal,
    Disconnect(usize),
    LostReceipt,
}

fn exchange(
    rig: &Rig,
    running: &RunningSystem,
    request: Install,
    channel: Channel,
) -> (io::Result<u32>, io::Result<Record>) {
    use std::io::{BufReader, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let (client, server) = UnixStream::pair().unwrap();
    for socket in [&client, &server] {
        let timeout = Some(Duration::from_secs(30));
        socket.set_read_timeout(timeout).unwrap();
        socket.set_write_timeout(timeout).unwrap();
    }
    let sender = std::thread::spawn(move || {
        if let Channel::Disconnect(n) = channel {
            let mut socket = &client;
            socket.write_all(request.header().as_bytes())?;
            let mut ready = [0; 6];
            socket.read_exact(&mut ready)?;
            assert_eq!(&ready, b"ready\n");
            let feed = Feed::new(request.slot, &request.package);
            socket.write_all(&feed.data[..n])?;
            client.shutdown(Shutdown::Write)?;
            assert_eq!(socket.read(&mut [0])?, 0);
            return Err(io::Error::other("disconnected"));
        }
        otactl::install_stream::send(&request, Path::new(BUILDS), &client, &client, || {
            client.shutdown(Shutdown::Write)
        })
    });
    let list = rig.dir.join("approved");
    let keys = keys();
    let approvals = Approvals {
        approver: &keys.1,
        list: &list,
    };
    nand::settle();
    nand::ctl("logreset");
    struct Replies<'a> {
        socket: &'a UnixStream,
        channel: Channel,
    }
    impl Write for Replies<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if matches!(self.channel, Channel::LostReceipt) && data.starts_with(b"installed ") {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.socket.write(data)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.socket.flush()
        }
    }
    let result = UbiStore::open().unwrap().receive_install(
        running,
        approvals,
        BufReader::new(&server),
        Replies {
            socket: &server,
            channel,
        },
    );
    drop(server);
    let response = sender.join().unwrap();
    nand::settle();
    (response, result)
}

fn stream(target: Slot, [active, old, new]: [Package; 3]) {
    let mut rig = Rig::new(active, old, target);
    let running = rig.power_on().running().unwrap();
    approve(&rig, 1, &[active, old, new]);
    let first = request(&running, target, new, 1);
    let before = cache_copies();
    for n in [0, 4095] {
        let (sent, received) = exchange(&rig, &running, first, Channel::Disconnect(n));
        assert_eq!(sent.unwrap_err().to_string(), "disconnected");
        assert_eq!(received.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert!(nand::log().iter().all(|op| op.class == "read"));
        assert!(cache_copies() == before);
    }
    assert_eq!(rig.check(&new).name(), "Old/Old/bootable");
    let (sent, received) = exchange(&rig, &running, first, Channel::Disconnect(65537));
    assert_eq!(sent.unwrap_err().to_string(), "disconnected");
    assert_eq!(received.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    outage();
    unmarked(&rig, &new, "socket closed during system");
    for (package, w1, channel) in [
        (new, false, Channel::Normal),
        (old, true, Channel::LostReceipt),
        (new, true, Channel::Normal),
    ] {
        let current = rig.power_on().running().unwrap();
        let order = request(&current, target, package, 1);
        let (sent, received) = exchange(&rig, &current, order, channel);
        ordered(target, w1);
        let record = if matches!(channel, Channel::LostReceipt) {
            assert!(sent.is_err());
            assert_eq!(received.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
            outage();
            let recovered = newest();
            assert_eq!(
                recovered.seq,
                bootctl::seq::next(bootctl::seq::next(order.seq))
            );
            recovered
        } else {
            let committed = received.unwrap();
            assert_eq!(sent.unwrap(), committed.seq);
            committed
        };
        assert_eq!(records(), [record; 2]);
        assert_eq!(record.active, target.other());
        assert_eq!(rig.check(&package).name(), "New/New/bootable");
        rig.old = package;
        let before = cache_copies();
        let (sent, received) = exchange(&rig, &current, order, Channel::Normal);
        assert!(sent.is_err());
        assert_eq!(received.unwrap_err().to_string(), "install record mismatch");
        assert!(nand::log().iter().all(|op| op.class == "read"));
        assert!(cache_copies() == before);
    }
    rig.finish();
}

pub(super) fn with_identity(test: impl Fn(Slot)) {
    let chosen = c"/sys/firmware/devicetree/base/chosen";
    crate::mount(c"tmpfs", chosen);
    fs::create_dir_all("/etc/opendot").unwrap();
    fs::create_dir_all("/run/opendot").unwrap();
    for slot in Slot::ALL {
        test(slot);
    }
    assert_eq!(unsafe { libc::umount(chosen.as_ptr()) }, 0);
}

pub(super) fn identity(rig: &Rig) -> RunningSystem {
    publish(&rig.power_on().running().unwrap())
}

pub(super) fn publish(simulated: &RunningSystem) -> RunningSystem {
    use bootctl::identity::{BOOT_ID_FILE, CHOSEN_DIR, RUNNING_SYSTEM_FILE, hex};
    let active = simulated.build();
    let boot = simulated.boot();
    let chosen = Path::new(CHOSEN_DIR);
    let write = |field: &str, data: &[u8]| {
        fs::write(chosen.join(format!("opendot,{field}")), data).unwrap()
    };
    write("slot", format!("{}\0", boot.slot).as_bytes());
    write(
        "boot-reason",
        format!("{}\0", boot.reason.name()).as_bytes(),
    );
    write("trial", &u32::from(boot.trial).to_be_bytes());
    write("fail-count", &boot.fail_count.to_be_bytes());
    write("record-seq", &boot.record_seq.to_be_bytes());
    write("fit-sha256", &active.fit_sha256);
    let id = fs::read_to_string(BOOT_ID_FILE).unwrap();
    let system = active.system;
    fs::write(
        RUNNING_SYSTEM_FILE,
        format!(
            "format 1\nboot-id {}\nslot {}\nslot-policy uboot\nbytes {}\nsha256 {}\n",
            id.trim_end(),
            boot.slot,
            system.bytes,
            hex(&system.sha256)
        ),
    )
    .unwrap();
    let running = RunningSystem::read().unwrap();
    assert_eq!(running.boot(), boot);
    assert_eq!(running.build(), simulated.build());
    running
}

#[path = "install_reset.rs"]
pub(crate) mod reset;

fn launch() -> std::process::Child {
    use std::process::{Command, Stdio};
    nand::settle();
    nand::ctl("logreset");
    Command::new("/usr/bin/opendot-ubi-install")
        .arg("--receive")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn invoke(order: &Install) -> (io::Result<u32>, std::process::Output) {
    let mut child = launch();
    let reply = otactl::install_stream::send(
        order,
        Path::new(BUILDS),
        child.stdout.take().unwrap(),
        child.stdin.take().unwrap(),
        || Ok(()),
    );
    let result = child.wait_with_output().unwrap();
    nand::settle();
    (reply, result)
}

fn receiver(target: Slot, [active, old, new]: [Package; 3]) {
    use bootctl::identity::{RUNNING_SYSTEM_FILE, hex};

    let rig = Rig::new(active, old, target);
    let running = identity(&rig);
    let boot = running.boot();
    let order = request(&running, target, new, 1);
    let before = cache_copies();
    let pin = "/etc/opendot/approver.pub";
    let (other, approver) = keys();
    fs::write("/run/opendot/approved", signed_at(1, &[active, old, new])).unwrap();
    fs::write(pin, format!("{}\n", hex(&other.to_bytes()))).unwrap();
    let (reply, result) = invoke(&order);
    assert!(reply.is_err());
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("bad-signature"),
        "{result:?}"
    );
    assert!(nand::log().iter().all(|op| op.class == "read"));
    assert!(before == cache_copies());
    fs::write(pin, format!("{}\n", hex(&approver.to_bytes()))).unwrap();
    let mut stale = order;
    stale.boot_id[0] ^= 1;
    let (reply, result) = invoke(&stale);
    assert!(reply.is_err());
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("wrong install boot or slot"));
    assert!(nand::log().iter().all(|op| op.class == "read"));
    assert!(before == cache_copies());
    if target == Slot::A {
        use std::io::Write;
        use std::time::{Duration, Instant};
        let mut child = launch();
        let mut pipe = child.stdin.take().unwrap();
        pipe.write_all(order.header().as_bytes()).unwrap();
        let mut ready = [0; 6];
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert_eq!(&ready, b"ready\n");
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(45) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("installer stayed open without a payload");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let result = child.wait_with_output().unwrap();
        drop(pipe);
        assert!(start.elapsed() >= Duration::from_secs(29));
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("timed out"),
            "{result:?}"
        );
        nand::settle();
        assert!(nand::log().iter().all(|op| op.class == "read"));
        assert!(before == cache_copies());
    }
    let (reply, result) = invoke(&order);
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{result:?}"
    );
    ordered(target, true);
    let record = newest();
    assert_eq!(reply.unwrap(), record.seq);
    assert_eq!(records(), [record; 2]);
    assert_eq!(record.active, boot.slot);
    assert_eq!(rig.check(&new).name(), "New/New/bootable");
    rig.finish();
    for file in [RUNNING_SYSTEM_FILE, pin, "/run/opendot/approved"] {
        fs::remove_file(file).unwrap();
    }
}
