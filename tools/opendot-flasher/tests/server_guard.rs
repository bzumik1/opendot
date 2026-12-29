mod server;

use opendot_flasher::api::{Action, Backend, Go, Hardware, Outcome, Play, Port, Scenario, UsbPipe};
use opendot_flasher::core::switch::Switch;
use opendot_flasher::demo::Demo;
use opendot_flasher::real;
use opendot_flasher::serve::{Config, Server, Wifi};
use serde_json::{Value, json};
use server::{
    Client, Fixture, Mock, Temp, assets, file_headers, host, next_of, origin, paged, pair, quick,
    request, say, start_with,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(20);

struct Forbidden(AtomicUsize);

impl Wifi for Forbidden {
    fn provision(&self, _: &str, _: &str, _: &mut dyn FnMut(&str)) -> Outcome<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("Bluetooth was reached")
    }
}

struct Nothing;

impl Hardware for Nothing {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        panic!("the serial port was reached")
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        panic!("USB was reached")
    }
}

#[derive(Default)]
struct Held {
    started: AtomicBool,
    release: AtomicBool,
}

impl Wifi for Held {
    fn provision(&self, _: &str, _: &str, _: &mut dyn FnMut(&str)) -> Outcome<()> {
        self.started.store(true, Ordering::SeqCst);
        within("the release", || self.release.load(Ordering::SeqCst));
        Ok(())
    }
}

fn within(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + LONG;
    while !done() {
        assert!(Instant::now() < end, "{what} did not come");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn serve(backend: Arc<dyn Backend>, wifi: Arc<dyn Wifi>) -> Fixture {
    let server = Server::start(Config {
        port: 0,
        backend,
        assets: assets(),
        wifi: Some(wifi),
        limits: quick(),
    })
    .unwrap();
    Fixture {
        server,
        mock: Mock::new(),
    }
}

fn answer(client: &mut Client, message: Value) -> Value {
    let id = message["id"].clone();
    say(client, message);
    loop {
        let result = next_of(client, "result", LONG);
        if result["id"] == id {
            return result;
        }
    }
}

fn wifi(id: u64) -> Value {
    json!({"type": "wifi", "id": id, "ssid": "home", "password": "secret-value"})
}

fn act(id: u64, action: Value) -> Value {
    json!({"type": "act", "id": id, "action": action})
}

fn view(id: u64, go: &str) -> Value {
    act(id, json!({"type": "simple", "rev": 0, "do": {"go": go}}))
}

fn refused_in_the_simple_view(backend: Arc<dyn Backend>) {
    let provider = Arc::new(Forbidden(AtomicUsize::new(0)));
    let fixture = serve(backend, provider.clone());
    let (mut client, _, _) = paged(&fixture);
    assert_eq!(answer(&mut client, wifi(1))["error"]["code"], "E_STATE");
    assert_eq!(provider.0.load(Ordering::SeqCst), 0);
}

#[test]
fn the_simple_page_of_the_program_and_of_the_app_has_no_wifi_setup() {
    let folder = Temp::new();
    let hardware = Arc::new(Nothing);
    let setup = real::simple_setup(folder.path("simple"), &folder.path("data"), hardware);
    let switch = Switch::open(setup, folder.path("expert"), None).unwrap();
    assert!(!switch.wifi_allowed());
    refused_in_the_simple_view(Arc::new(switch));
}

#[test]
fn the_view_does_not_change_while_the_wifi_is_set_up() {
    let demo = Arc::new(Demo::open(&std::env::temp_dir(), Duration::ZERO).unwrap());
    assert!(!demo.wifi_allowed());
    refused_in_the_simple_view(demo.clone());
    demo.act(Action::Demo {
        play: Play::Restart {
            scenario: Scenario::Ready,
            fault: Default::default(),
            speed: Some(60),
        },
    })
    .unwrap();
    demo.act(Action::Simple {
        rev: 0,
        run: Go::Expert,
    })
    .unwrap();
    assert!(demo.wifi_allowed());
    let provider = Arc::new(Held::default());
    let fixture = serve(demo.clone(), provider.clone());
    let (mut client, _, _) = paged(&fixture);
    say(&mut client, wifi(1));
    within("the setup", || provider.started.load(Ordering::SeqCst));
    assert_eq!(
        answer(&mut client, view(2, "home"))["error"]["code"],
        "E_BUSY"
    );
    assert!(demo.wifi_allowed());
    provider.release.store(true, Ordering::SeqCst);
    assert!(next_of(&mut client, "result", LONG)["error"].is_null());
    assert!(answer(&mut client, view(3, "home"))["error"].is_null());
    assert!(!demo.wifi_allowed());
    drop(client);
    demo.close();
}

fn quit(fixture: &Fixture, token: &str, page: Option<&str>) -> u16 {
    let port = fixture.server.port();
    let mut headers = vec![
        host(port),
        origin(port),
        pair("Authorization", &format!("Bearer {token}")),
        pair("Content-Length", "0"),
    ];
    headers.extend(page.map(|page| pair("X-Opendot-Page", page)));
    request(port, "POST", "/api/quit", &headers, b"").status
}

fn quittable(fixture: &Fixture) {
    fixture.server.set_on_quit(Box::new(|working| !working));
}

#[test]
fn quitting_needs_the_current_page_and_counts_work_that_was_taken() {
    let fixture = start_with(quick(), Some(Arc::new(Held::default())));
    quittable(&fixture);
    *fixture.mock.act_delay.lock().unwrap() = Duration::from_millis(600);
    let (mut client, token, page) = paged(&fixture);
    assert_eq!(quit(&fixture, &token, None), 409);
    assert_eq!(quit(&fixture, &token, Some("another")), 409);
    for id in 1..=2 {
        say(&mut client, act(id, json!({"type": "unlink"})));
    }
    within("the work", || fixture.mock.started.load(Ordering::SeqCst));
    assert_eq!(quit(&fixture, &token, Some(&page)), 409);
    for _ in 0..2 {
        next_of(&mut client, "result", LONG);
    }
    assert_eq!(quit(&fixture, &token, Some(&page)), 204);
    assert_eq!(fixture.mock.acts.lock().unwrap().len(), 2);
    assert_eq!(
        answer(&mut client, act(3, json!({"type": "unlink"})))["error"]["code"],
        "E_STATE"
    );
    assert_eq!(answer(&mut client, wifi(4))["error"]["code"], "E_STATE");
    let headers = file_headers(fixture.server.port(), (&token, &page), "flasher", 4);
    let upload = request(
        fixture.server.port(),
        "POST",
        "/api/file",
        &headers,
        b"data",
    );
    assert_eq!(upload.status, 409);
    assert_eq!(fixture.mock.acts.lock().unwrap().len(), 2);
    assert!(fixture.mock.files.lock().unwrap().is_empty());
}

#[test]
fn work_that_arrives_while_quitting_is_decided_is_refused() {
    let fixture = start_with(quick(), None);
    let asked = Arc::new(AtomicBool::new(false));
    let tell = asked.clone();
    fixture.server.set_on_quit(Box::new(move |working| {
        tell.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(500));
        !working
    }));
    let (mut client, token, page) = paged(&fixture);
    std::thread::scope(|scope| {
        let quitting = scope.spawn(|| quit(&fixture, &token, Some(&page)));
        within("the question", || asked.load(Ordering::SeqCst));
        let result = answer(&mut client, act(1, json!({"type": "unlink"})));
        assert_eq!(result["error"]["code"], "E_STATE");
        assert_eq!(quitting.join().unwrap(), 204);
    });
    assert!(fixture.mock.acts.lock().unwrap().is_empty());
}
