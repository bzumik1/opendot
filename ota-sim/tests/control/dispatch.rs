use std::io::{self, Read};
use std::os::unix::net::UnixListener;
use std::sync::mpsc;
use std::sync::{Mutex, atomic::AtomicBool};

use super::*;

const DISPATCHES: [&str; 4] = ["try", "try-retained", "confirm", "reboot"];
const LONGEST_HOLD: Duration = Duration::from_secs(15);

enum Verdict {
    Pass,
    Lose,
}

struct Hold {
    op: &'static str,
    reply: bool,
    arrived: mpsc::Sender<()>,
    verdict: mpsc::Receiver<Verdict>,
}

struct Gate {
    arrived: mpsc::Receiver<()>,
    verdict: mpsc::Sender<Verdict>,
}

impl Gate {
    fn wait(&self) {
        self.arrived
            .recv_timeout(Duration::from_secs(30))
            .expect("the request never reached the wire");
    }

    fn pass(&self) {
        self.verdict.send(Verdict::Pass).unwrap();
    }

    fn lose(&self) {
        self.verdict.send(Verdict::Lose).unwrap();
    }

    fn pass_after(&self, delay: Duration) -> JoinHandle<()> {
        let verdict = self.verdict.clone();
        thread::spawn(move || {
            thread::sleep(delay);
            verdict.send(Verdict::Pass).unwrap();
        })
    }
}

struct Wire {
    path: PathBuf,
    arrivals: Arc<Mutex<Vec<String>>>,
    holds: Arc<Mutex<Vec<Hold>>>,
    stop: Arc<AtomicBool>,
    acceptor: Option<JoinHandle<()>>,
}

fn line_from(mut stream: &UnixStream) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0; 1];
    while line.len() < 2048 {
        stream.read_exact(&mut byte)?;
        line.push(byte[0]);
        if byte[0] == b'\n' {
            return Ok(line);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

fn park(holds: &Mutex<Vec<Hold>>, op: &str, reply: bool, accepted: bool) -> bool {
    if reply && !accepted {
        return true;
    }
    let hold = {
        let mut all = holds.lock().unwrap();
        let at = all.iter().position(|h| h.op == op && h.reply == reply);
        at.map(|i| all.remove(i))
    };
    let Some(hold) = hold else {
        return true;
    };
    let _seen = hold.arrived.send(());
    matches!(hold.verdict.recv_timeout(LONGEST_HOLD), Ok(Verdict::Pass))
}

fn relay(
    client: UnixStream,
    device: &Path,
    arrivals: &Mutex<Vec<String>>,
    holds: &Mutex<Vec<Hold>>,
) -> io::Result<()> {
    client.set_nonblocking(false)?;
    let request = line_from(&client)?;
    let op = String::from_utf8_lossy(&request)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned();
    arrivals.lock().unwrap().push(op.clone());
    if !park(holds, &op, false, true) {
        return client.shutdown(Shutdown::Both);
    }
    let mut to_device = UnixStream::connect(device)?;
    to_device.write_all(&request)?;
    let mut from_client = client.try_clone()?;
    let mut onward = to_device.try_clone()?;
    thread::spawn(move || {
        let _copied = io::copy(&mut from_client, &mut onward);
        let _closed = onward.shutdown(Shutdown::Write);
    });
    let first = line_from(&to_device)?;
    if !park(holds, &op, true, first.starts_with(b"ok")) {
        return client.shutdown(Shutdown::Both);
    }
    let mut back = client.try_clone()?;
    back.write_all(&first)?;
    io::copy(&mut to_device, &mut back).map(drop)
}

impl Wire {
    fn new(b: &Bench, name: &str) -> Wire {
        let device = server::socket(&fs::canonicalize(b.dir.join(name)).unwrap());
        let path = b.dir.join(format!("{name}.wire"));
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let arrivals = Arc::new(Mutex::new(Vec::new()));
        let holds = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let acceptor = {
            let (arrivals, holds, stop) = (arrivals.clone(), holds.clone(), stop.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((client, _)) => {
                            let (device, arrivals, holds) =
                                (device.clone(), arrivals.clone(), holds.clone());
                            thread::spawn(move || {
                                let _closed = relay(client, &device, &arrivals, &holds);
                            });
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => return,
                    }
                }
            })
        };
        Wire {
            path,
            arrivals,
            holds,
            stop,
            acceptor: Some(acceptor),
        }
    }

    fn hold(&self, op: &'static str, reply: bool) -> Gate {
        let (arrived_tx, arrived) = mpsc::channel();
        let (verdict, verdict_rx) = mpsc::channel();
        self.holds.lock().unwrap().push(Hold {
            op,
            reply,
            arrived: arrived_tx,
            verdict: verdict_rx,
        });
        Gate { arrived, verdict }
    }

    fn arrivals(&self, ops: &[&str]) -> usize {
        let all = self.arrivals.lock().unwrap();
        all.iter().filter(|o| ops.contains(&o.as_str())).count()
    }

    fn dispatches(&self) -> usize {
        self.arrivals(&DISPATCHES)
    }

    fn quiet(&self, seen: usize) {
        thread::sleep(Duration::from_millis(500));
        assert_eq!(self.dispatches(), seen);
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(acceptor) = self.acceptor.take() {
            let _joined = acceptor.join();
        }
    }
}

impl Bench {
    fn reroute(&mut self, via: &[(&str, &Wire)]) {
        self.stop();
        let path = self.dir.join("registry");
        let mut text = fs::read_to_string(&path).unwrap();
        for (name, wire) in via {
            let device = server::socket(&fs::canonicalize(self.dir.join(name)).unwrap());
            let from = format!("simulation:{}", device.display());
            assert!(text.contains(&from));
            text = text.replace(&from, &format!("simulation:{}", wire.path.display()));
        }
        fs::write(&path, text).unwrap();
        self.start();
        for (name, _) in via {
            self.wait(name, "an observation through the wire", |s| {
                s.seen.is_some()
            });
        }
    }

    fn landed(&self, name: &str) -> bool {
        self.record(name).active == Slot::B
    }
}

fn abandon(b: &Bench, request: &str, job: &str) -> Result<(), Denied> {
    b.service().abandon(request, "one", job)
}

#[test]
fn abandon_waits_out_a_confirmation_on_its_way_and_no_dispatch_follows_it() {
    let mut b = Bench::new(&["one"]);
    let wire = Wire::new(&b, "one");
    b.reroute(&[("one", &wire)]);
    let confirm = wire.hold("confirm", false);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    confirm.wait();
    assert_eq!(wire.arrivals(&["confirm"]), 1);

    let give_up = id();
    let started = Instant::now();
    assert_eq!(abandon(&b, &give_up, &r), Err(Denied::Busy));
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(b.outcomes(), [Outcome::Started]);
    assert_eq!(b.service().progress(&r), Some(Progress::Open));
    assert_eq!(b.service().progress(&give_up), None);
    assert_eq!(wire.arrivals(&["confirm"]), 1);

    let statement = wire.hold("statement", false);
    let release = confirm.pass_after(Duration::from_millis(300));
    assert_eq!(abandon(&b, &give_up, &r), Ok(()));
    release.join().unwrap();
    assert_eq!(b.outcomes(), [Outcome::Failed]);
    let seen = wire.dispatches();
    assert_eq!(wire.arrivals(&["confirm"]), 1);
    statement.pass();

    assert_eq!(b.finish(&r), some("abandoned"));
    wire.quiet(seen);
    assert_eq!(abandon(&b, &give_up, &r), Ok(()));
    assert_eq!(abandon(&b, &id(), &r), Err(Denied::NotInTrial));
    assert_eq!(b.status("one").blocked, ["1.1"]);
    assert_eq!(b.outcomes(), [Outcome::Failed]);
    wire.quiet(seen);
}

#[test]
fn a_confirmation_that_landed_with_its_reply_hung_holds_the_abandon_back_until_it_ends() {
    let mut b = Bench::new(&["one"]);
    let wire = Wire::new(&b, "one");
    b.reroute(&[("one", &wire)]);
    let reply = wire.hold("confirm", true);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    reply.wait();
    assert!(b.landed("one"));
    let confirmed = wire.arrivals(&["confirm"]);

    let give_up = id();
    assert_eq!(abandon(&b, &give_up, &r), Err(Denied::Busy));
    assert_eq!(b.outcomes(), [Outcome::Started]);
    assert_eq!(b.service().progress(&give_up), None);

    let statement = wire.hold("statement", false);
    reply.lose();
    assert_eq!(abandon(&b, &give_up, &r), Ok(()));
    assert_eq!(b.outcomes(), [Outcome::Failed]);
    assert_eq!(wire.arrivals(&["confirm"]), confirmed);
    let seen = wire.dispatches();
    statement.pass();

    assert_eq!(b.finish(&r), some("abandoned"));
    wire.quiet(seen);
    assert_eq!(abandon(&b, &give_up, &r), Ok(()));
    assert_eq!(b.status("one").blocked, ["1.1"]);
    b.wait("one", "the landed copy", |s| {
        s.running.as_deref() == Some("1.1") && s.seen.is_some_and(|s| s.committed)
    });
    assert!(b.landed("one"));
    wire.quiet(seen);
}

#[test]
fn the_first_trial_request_after_the_attempt_began_also_holds_the_abandon_back() {
    let mut b = Bench::new(&["one"]);
    let wire = Wire::new(&b, "one");
    b.reroute(&[("one", &wire)]);
    let trial = wire.hold("try", false);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    trial.wait();
    assert_eq!(b.outcomes(), [Outcome::Started]);
    let give_up = id();
    assert_eq!(abandon(&b, &give_up, &r), Err(Denied::Busy));
    assert_eq!(wire.arrivals(&["try"]), 1);

    let statement = wire.hold("statement", false);
    let release = trial.pass_after(Duration::from_millis(300));
    assert_eq!(abandon(&b, &give_up, &r), Ok(()));
    release.join().unwrap();
    let seen = wire.dispatches();
    statement.pass();

    assert_eq!(b.finish(&r), some("abandoned"));
    wire.quiet(seen);
    assert_eq!(wire.arrivals(&["confirm", "reboot"]), 0);
    assert_eq!(b.outcomes(), [Outcome::Failed]);
    assert_eq!(b.status("one").blocked, ["1.1"]);
    b.wait("one", "the old build back", |s| {
        s.running.as_deref() == Some("1.0") && s.seen.is_some_and(|s| s.committed)
    });
    assert_eq!(wire.arrivals(&["confirm", "reboot"]), 0);
}

#[test]
fn the_restart_into_a_committed_slot_holds_the_abandon_back_and_is_not_sent_after_it() {
    let mut b = Bench::new(&["one"]);
    let wire = Wire::new(&b, "one");
    b.reroute(&[("one", &wire)]);
    b.record_faults("one", "commit 1 4 cut-before\n");
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    b.lost_power("one");
    let newest = b
        .named("one")
        .iter()
        .position(|n| *n == Some(Slot::B))
        .unwrap();
    b.record_faults("one", &format!("boot 1 {newest} read-fails\n"));
    let reboot = wire.hold("reboot", false);
    b.power_on("one");
    reboot.wait();
    assert_eq!(wire.arrivals(&["reboot"]), 1);
    assert_eq!(b.outcomes(), [Outcome::Started]);

    let give_up = id();
    assert_eq!(abandon(&b, &give_up, &r), Err(Denied::Busy));
    assert_eq!(b.outcomes(), [Outcome::Started]);
    assert_eq!(b.service().progress(&give_up), None);

    let statement = wire.hold("statement", false);
    reboot.lose();
    assert_eq!(abandon(&b, &give_up, &r), Ok(()));
    assert_eq!(b.outcomes(), [Outcome::Failed]);
    let seen = wire.dispatches();
    statement.pass();

    assert_eq!(b.finish(&r), some("abandoned"));
    wire.quiet(seen);
    assert_eq!(wire.arrivals(&["reboot"]), 1);
    assert_eq!(b.status("one").blocked, ["1.1"]);
    assert_eq!(b.status("one").running.as_deref(), Some("1.0"));
}

#[test]
fn a_dispatch_in_flight_on_one_device_does_not_hold_back_another_device() {
    let mut b = Bench::new(&["one", "two"]);
    let wire = Wire::new(&b, "one");
    b.reroute(&[("one", &wire)]);
    let confirm = wire.hold("confirm", false);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    confirm.wait();

    b.fault("two", "lose-request confirm 1000");
    let other = id();
    b.service().install(&other, "two", "1.1").unwrap();
    b.wait("two", "a trial", |s| s.trial_open);
    let begun = Instant::now();
    assert_eq!(b.service().abandon(&id(), "two", &other), Ok(()));
    assert_eq!(b.finish(&other), some("abandoned"));
    assert!(begun.elapsed() < Duration::from_secs(1));
    assert_eq!(b.outcomes(), [Outcome::Started, Outcome::Failed]);

    let give_up = id();
    assert_eq!(abandon(&b, &give_up, &r), Err(Denied::Busy));
    let statement = wire.hold("statement", false);
    let release = confirm.pass_after(Duration::from_millis(300));
    assert_eq!(abandon(&b, &give_up, &r), Ok(()));
    release.join().unwrap();
    let seen = wire.dispatches();
    statement.pass();
    assert_eq!(b.finish(&r), some("abandoned"));
    wire.quiet(seen);
}

#[test]
fn a_device_that_stops_answering_statements_cannot_hold_the_abandon_back() {
    let mut b = Bench::new(&["one"]);
    let wire = Wire::new(&b, "one");
    b.reroute(&[("one", &wire)]);
    b.fault("one", "lose-request confirm 1000");
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    b.wait("one", "a trial", |s| s.trial_open);
    let end = Instant::now() + Duration::from_secs(30);
    while wire.arrivals(&["confirm"]) == 0 && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    let statement = wire.hold("statement", false);
    statement.wait();

    let begun = Instant::now();
    let give_up = id();
    assert_eq!(abandon(&b, &give_up, &r), Ok(()));
    assert!(begun.elapsed() < Duration::from_secs(1));
    let seen = wire.dispatches();
    statement.pass();
    b.release("one");
    assert_eq!(b.finish(&r), some("abandoned"));
    wire.quiet(seen);
    assert_eq!(b.status("one").blocked, ["1.1"]);
    b.wait("one", "the old build", |s| {
        s.running.as_deref() == Some("1.0") && s.seen.is_some_and(|s| s.committed)
    });
}

#[test]
fn a_proven_new_build_is_reported_and_its_repeat_refused_while_the_closing_observation_is_silent() {
    let mut b = Bench::new(&["one"]);
    let wire = Wire::new(&b, "one");
    b.reroute(&[("one", &wire)]);
    let reply = wire.hold("confirm", true);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    reply.wait();
    assert!(b.landed("one"));
    let proof = wire.hold("statement", false);
    let closing = wire.hold("statement", false);
    reply.pass();
    proof.wait();
    proof.pass();
    closing.wait();
    b.fault("one", "lose-request statement 100000");
    closing.pass();

    assert_eq!(b.finish(&r), None);
    assert_eq!(b.outcomes(), [Outcome::Committed]);
    assert_eq!(b.record("one").active, Slot::B);
    let silent = b.wait("one", "a silent device", |s| !s.reachable);
    let again = b.service().install(&id(), "one", "1.1");
    b.release("one");
    let healed = b.wait("one", "the device heard again", |s| {
        s.reachable && s.note.is_none()
    });

    assert_eq!(silent.note.as_deref(), Some("device_silent"));
    assert_eq!(silent.running.as_deref(), Some("1.1"));
    assert_eq!(silent.seen.map(|s| s.committed), Some(true));
    assert_eq!(silent.previous.as_deref(), Some("1.0"));
    assert_eq!(again, Err(Denied::AlreadyRunning));
    assert_eq!(healed.running.as_deref(), Some("1.1"));
    assert_eq!(healed.seen.map(|s| s.committed), Some(true));
    assert_eq!(healed.previous.as_deref(), Some("1.0"));
}

#[test]
fn an_open_trial_shows_the_verified_trial_build_not_the_one_before_it() {
    let mut b = Bench::new(&["one"]);
    let wire = Wire::new(&b, "one");
    b.reroute(&[("one", &wire)]);
    let confirm = wire.hold("confirm", false);
    let r = id();
    b.service().install(&r, "one", "1.1").unwrap();
    confirm.wait();
    let status = b.status("one");
    let shown = (
        status.running.clone(),
        status.seen.map(|s| (s.committed, s.undecided)),
        status.trial_open,
    );
    confirm.pass();

    assert_eq!(shown, (some("1.1"), Some((false, false)), true));
    assert_eq!(b.finish(&r), None);
    b.runs("one", "1.1");
}
