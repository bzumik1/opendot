use opendot_flasher::api::{
    Action, Backend, Outcome, Part, Plug, PlugPhase, PlugWhy, Screen, Simple, SimpleWork, Snapshot,
    Stop,
};
use opendot_flasher::demo::Demo;
use opendot_flasher::serve::browser::NoBrowser;
use opendot_flasher::serve::{Config, Limits, Server, assets::Assets, console};
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

mod server;

struct Fake {
    snapshot: Mutex<Snapshot>,
    stops: AtomicUsize,
    stopped: AtomicBool,
}

impl Backend for Fake {
    fn snapshot(&self) -> Snapshot {
        self.snapshot.lock().unwrap().clone()
    }

    fn wait(&self, seen: u64, limit: Duration) -> u64 {
        std::thread::sleep(limit);
        seen.max(1)
    }

    fn act(&self, _action: Action) -> Outcome<Option<String>> {
        within("the end of the wait", || {
            self.stopped.load(Ordering::SeqCst)
        });
        Ok(None)
    }

    fn put_file(&self, _role: &str, _size: u64, _body: &mut dyn Read) -> Outcome<()> {
        Err(Stop::new("E_STATE", "no files"))
    }

    fn stop_waiting(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.stopped.store(true, Ordering::SeqCst);
    }
}

fn within(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "{what} did not come");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn ctrl_c_waits_for_a_write_and_ends_the_wait_for_the_person() {
    let demo = Demo::open(&std::env::temp_dir(), Duration::ZERO).unwrap();
    let mut snapshot = demo.snapshot();
    demo.close();
    snapshot.simple = Some(Simple {
        screen: Screen::Working,
        work: Some(SimpleWork {
            part: Part::System,
            done: 1,
            total: 2,
            overall: 1,
            writing: true,
        }),
        ..Simple::default()
    });
    let fake = Arc::new(Fake {
        snapshot: Mutex::new(snapshot),
        stops: AtomicUsize::new(0),
        stopped: AtomicBool::new(false),
    });
    let server = Server::start(Config {
        port: 0,
        backend: fake.clone(),
        assets: Assets::new(Vec::new()),
        wifi: None,
        limits: Limits::default(),
    })
    .unwrap();
    let fixture = server::Fixture {
        server,
        mock: server::Mock::new(),
    };
    let (mut client, _, _) = server::paged(&fixture);
    server::say(
        &mut client,
        serde_json::json!({"type": "act", "id": 1, "action": {"type": "unlink"}}),
    );
    within("the write", || fixture.server.busy());
    let (_enter, keys) = mpsc::channel();
    std::thread::scope(|scope| {
        let server = &fixture.server;
        let ran =
            scope.spawn(move || console::run(server, &NoBrowser, &keys, &mut io::sink()).unwrap());
        std::thread::sleep(Duration::from_millis(300));
        unsafe { libc::raise(libc::SIGINT) };
        std::thread::sleep(Duration::from_millis(800));
        assert!(!ran.is_finished());
        assert_eq!(fake.stops.load(Ordering::SeqCst), 0);
        if let Some(simple) = &mut fake.snapshot.lock().unwrap().simple {
            simple.screen = Screen::Plug;
            simple.work = None;
            simple.plug = Some(Plug {
                why: PlugWhy::Start,
                phase: PlugPhase::Unplug,
                seconds: 0,
            });
        }
        assert_eq!(ran.join().unwrap(), console::End::Idle);
    });
    assert!(fake.stops.load(Ordering::SeqCst) > 0);
}
