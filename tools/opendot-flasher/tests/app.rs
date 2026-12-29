mod server;

use opendot_flasher::api::{Backend, Part, Plug, PlugPhase, PlugWhy, Screen, Simple, SimpleWork};
use opendot_flasher::app::{self, Awake, Idle, Running};
use opendot_flasher::cli::{self, Command as Parsed};
use opendot_flasher::core::bytes::nonce;
use opendot_flasher::serve::browser::Launcher;
use opendot_flasher::serve::console;
use server::*;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        let path = std::env::temp_dir().join(format!("app-{}", nonce()));
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn program(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Opened(Mutex<Vec<String>>);

impl Launcher for Opened {
    fn open(&self, url: &str) -> io::Result<()> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(())
    }
}

impl Opened {
    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

fn until(what: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !what() {
        assert!(Instant::now() < end, "it did not happen");
        thread::sleep(Duration::from_millis(20));
    }
}

fn lease(port: u16, token: &str) -> (server::Client, String) {
    let mut client = server::connect(port);
    server::say(
        &mut client,
        serde_json::json!({ "type": "auth", "token": token }),
    );
    let page = server::next_of(&mut client, "page", Duration::from_secs(5));
    let id = page["id"].as_str().unwrap().to_owned();
    (client, id)
}

fn quit(port: u16, token: Option<&str>, page: &str, origin: bool) -> u16 {
    let mut headers = vec![
        host(port),
        ("Content-Length".into(), "0".into()),
        ("X-Opendot-Page".into(), page.to_owned()),
    ];
    if origin {
        headers.push(("Origin".into(), format!("http://127.0.0.1:{port}")));
    }
    if let Some(token) = token {
        headers.push(("Authorization".into(), format!("Bearer {token}")));
    }
    request(port, "POST", "/api/quit", &headers, b"").status
}

fn token(port: u16, url: &str) -> String {
    let code = url
        .split("#code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let body = serde_json::json!({ "code": code }).to_string();
    let answer = request(
        port,
        "POST",
        "/api/token",
        &json_headers(port, body.len()),
        body.as_bytes(),
    );
    answer.json()["token"].as_str().unwrap().to_owned()
}

fn working(mock: &Mock, writing: Option<bool>) {
    mock.edit(|snapshot| {
        snapshot.simple = writing.map(|writing| Simple {
            work: Some(SimpleWork {
                part: Part::System,
                done: 0,
                total: 0,
                overall: 0,
                writing,
            }),
            ..Simple::default()
        });
    });
}

#[test]
fn a_second_start_only_leaves_a_request() {
    let folder = Folder::new();
    let data = folder.0.join("data");
    let started = folder.0.join("started");
    let program = folder.program(
        "program",
        &format!("echo \"$@\" >> '{}'", started.display()),
    );
    let args = ["--lang".to_owned(), "cs".to_owned()];
    let mut child = app::launch(&data, &program, &args).unwrap().unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(
        fs::read_to_string(&started).unwrap(),
        "--app-run --lang cs\n"
    );
    assert_eq!(
        fs::metadata(&data).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(!app::take_request(&data));
    let held = app::lock(&data).unwrap().unwrap();
    assert!(app::lock(&data).unwrap().is_none());
    assert!(app::launch(&data, &program, &args).unwrap().is_none());
    let request = data.join("open.request");
    assert_eq!(
        fs::metadata(&request).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::read(&request).unwrap(), b"");
    assert!(app::take_request(&data));
    assert!(!app::take_request(&data));
    assert_eq!(fs::read_to_string(&started).unwrap().lines().count(), 1);
    drop(held);
    assert!(app::lock(&data).unwrap().is_some());
}

#[test]
fn the_running_program_opens_the_page_again_and_quits_only_when_free() {
    let folder = Folder::new();
    let fixture = start();
    let launcher = Opened::default();
    let backend: Arc<dyn Backend> = fixture.mock.clone();
    let running = Running {
        server: &fixture.server,
        backend,
        launcher: &launcher,
        data: &folder.0,
        session: &folder.0,
        idle: Duration::from_secs(600),
    };
    let port = fixture.server.port();
    thread::scope(|scope| {
        let served = scope.spawn(|| running.serve());
        until(|| launcher.count() == 1);
        let first = launcher.0.lock().unwrap()[0].clone();
        app::request_open(&folder.0).unwrap();
        until(|| launcher.count() == 2);
        let second = launcher.0.lock().unwrap()[1].clone();
        assert_ne!(first, second);
        let token = token(port, &second);
        let (_client, page) = lease(port, &token);
        assert_eq!(quit(port, Some(&token), "another", true), 409);
        assert_eq!(quit(port, None, &page, true), 401);
        assert_eq!(quit(port, Some("wrong"), &page, true), 403);
        assert_eq!(quit(port, Some(&token), &page, false), 403);
        working(&fixture.mock, Some(true));
        assert_eq!(quit(port, Some(&token), &page, true), 409);
        working(&fixture.mock, None);
        fixture.mock.edit(|snapshot| snapshot.started = true);
        assert_eq!(quit(port, Some(&token), &page, true), 409);
        fixture.mock.edit(|snapshot| snapshot.started = false);
        fs::write(
            folder.0.join("simple.json"),
            r#"{"write":{"step":"boot_b"}}"#,
        )
        .unwrap();
        assert_eq!(quit(port, Some(&token), &page, true), 409);
        fs::write(folder.0.join("simple.json"), "torn").unwrap();
        assert_eq!(quit(port, Some(&token), &page, true), 409);
        fs::write(folder.0.join("simple.json"), r#"{"write":null}"#).unwrap();
        assert!(!served.is_finished());
        assert_eq!(quit(port, Some(&token), &page, true), 204);
        served.join().unwrap();
    });
}

#[test]
fn it_ends_by_itself_only_without_page_work_and_open_write() {
    let folder = Folder::new();
    let fixture = start();
    let launcher = Opened::default();
    let backend: Arc<dyn Backend> = fixture.mock.clone();
    let running = Running {
        server: &fixture.server,
        backend,
        launcher: &launcher,
        data: &folder.0,
        session: &folder.0,
        idle: Duration::from_millis(600),
    };
    fs::write(
        folder.0.join("simple.json"),
        r#"{"write":{"step":"boot_b"}}"#,
    )
    .unwrap();
    thread::scope(|scope| {
        let served = scope.spawn(|| running.serve());
        thread::sleep(Duration::from_millis(1500));
        assert!(!served.is_finished());
        working(&fixture.mock, Some(true));
        fs::remove_file(folder.0.join("simple.json")).unwrap();
        thread::sleep(Duration::from_millis(1500));
        assert!(!served.is_finished());
        working(&fixture.mock, None);
        let freed = Instant::now();
        served.join().unwrap();
        assert!(freed.elapsed() >= Duration::from_millis(300));
    });
}

#[test]
fn a_connected_page_is_seen() {
    let fixture = start();
    assert!(!fixture.server.connected());
    let port = fixture.server.port();
    let code = fixture.server.new_code();
    let token = token(port, &console::link(&fixture.server, &code));
    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let url = format!("ws://127.0.0.1:{port}/api/session");
    let mut request = tungstenite::client::IntoClientRequest::into_client_request(url).unwrap();
    request.headers_mut().insert(
        "Origin",
        format!("http://127.0.0.1:{port}").parse().unwrap(),
    );
    let (mut socket, _) = tungstenite::client(request, stream).unwrap();
    socket
        .send(tungstenite::Message::text(
            serde_json::json!({ "type": "auth", "token": token }).to_string(),
        ))
        .unwrap();
    socket.read().unwrap();
    until(|| fixture.server.connected());
    socket.close(None).unwrap();
    let _ = socket.read();
    drop(socket);
    until(|| !fixture.server.connected());
}

#[test]
fn idle_time_counts_from_the_last_use() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut idle = Idle::new(app::IDLE_LIMIT, start);
    assert_eq!(app::IDLE_LIMIT, Duration::from_secs(1800));
    assert!(!idle.over(false, at(1799)));
    assert!(!idle.over(true, at(5000)));
    assert!(!idle.over(false, at(6799)));
    assert!(idle.over(false, at(6800)));
}

#[test]
fn caffeinate_watches_the_program_and_ends_with_it() {
    let folder = Folder::new();
    let seen = folder.0.join("seen");
    let program = folder.program(
        "caffeinate",
        &format!("echo \"$@\" > '{}'; exec sleep 30", seen.display()),
    );
    let awake = Awake::with(&program, 4242);
    until(|| fs::read_to_string(&seen).is_ok_and(|text| text.ends_with('\n')));
    assert_eq!(fs::read_to_string(&seen).unwrap(), "-i -w 4242\n");
    let started = Instant::now();
    drop(awake);
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn the_alert_gets_its_text_as_an_argument() {
    let folder = Folder::new();
    let seen = folder.0.join("seen");
    let program = folder.program(
        "osascript",
        &format!("printf '%s\\n' \"$@\" > '{}'", seen.display()),
    );
    app::alert_with(&program, "a \"quoted\" text");
    let text = fs::read_to_string(&seen).unwrap();
    assert!(text.ends_with("--\na \"quoted\" text\n"), "{text}");
}

fn parse(args: &[&str]) -> Result<Parsed, String> {
    cli::parse(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
}

#[test]
fn the_options_app_and_lang() {
    assert!(matches!(parse(&["--app"]), Ok(Parsed::App(_))));
    assert!(
        matches!(parse(&["--app-run", "--lang", "en"]), Ok(Parsed::AppRun(o)) if o.lang.as_deref() == Some("en"))
    );
    assert!(
        matches!(parse(&["--lang", "cs"]), Ok(Parsed::Serve(o)) if o.lang.as_deref() == Some("cs"))
    );
    assert!(matches!(
        parse(&["--demo", "--lang", "cs"]),
        Ok(Parsed::Demo(_))
    ));
    for bad in [
        &["--app", "--demo"][..],
        &["--app", "--no-open"],
        &["status", "--app"],
        &["--lang", "de"],
        &["--lang"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_language_goes_into_the_link_only_when_named() {
    let fixture = start();
    let plain = console::link(&fixture.server, "c");
    assert!(plain.ends_with("/#code=c"));
    fixture.server.set_language(Some("cs"));
    assert_eq!(
        console::link(&fixture.server, "c"),
        format!("{plain}&lang=cs")
    );
}

fn script() -> (Folder, PathBuf) {
    let folder = Folder::new();
    let here = folder.0.join("tools/opendot-flasher");
    fs::create_dir_all(here.join("target/release")).unwrap();
    fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/install.sh"),
        here.join("install.sh"),
    )
    .unwrap();
    let binary = here.join("target/release/opendot-flasher");
    fs::write(&binary, "#!/bin/sh\necho \"$@\"\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir_all(folder.0.join("fake")).unwrap();
    folder.program("fake/codesign", "echo \"$4\" >> \"$SIGNED\"");
    folder.program("fake/uname", "echo \"$SYSTEM\"");
    let script = here.join("install.sh");
    (folder, script)
}

fn install(folder: &Folder, script: &Path, system: &str, args: &[&str]) -> std::process::Output {
    let path = format!(
        "{}:{}",
        folder.0.join("fake").display(),
        std::env::var("PATH").unwrap()
    );
    Command::new("sh")
        .arg(script)
        .args(args)
        .env("PATH", path)
        .env("HOME", folder.0.join("home"))
        .env("SYSTEM", system)
        .env("SIGNED", folder.0.join("signed"))
        .output()
        .unwrap()
}

#[test]
fn the_script_makes_the_app_in_the_named_folder() {
    let (folder, script) = script();
    for _ in 0..2 {
        let done = install(&folder, &script, "Darwin", &["--app"]);
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
    }
    let apps = folder.0.join("home/Applications");
    let contents = apps.join("OpenDot.app/Contents");
    let plist = fs::read_to_string(contents.join("Info.plist")).unwrap();
    for key in [
        "NSBluetoothAlwaysUsageDescription",
        "NSLocalNetworkUsageDescription",
        "LSUIElement",
    ] {
        assert!(plist.contains(key), "{key}");
    }
    let started = Command::new(contents.join("MacOS/OpenDot"))
        .output()
        .unwrap();
    assert_eq!(started.stdout, b"--app\n");
    let signed = fs::read_to_string(folder.0.join("signed")).unwrap();
    assert!(
        signed.lines().count() == 4
            && signed.contains("OpenDot.app/Contents/MacOS/opendot-flasher")
    );
    assert_eq!(fs::read_dir(&apps).unwrap().count(), 1);
    if cfg!(target_os = "macos") {
        let checked = Command::new("plutil")
            .arg("-lint")
            .arg(contents.join("Info.plist"))
            .status();
        assert!(checked.unwrap().success());
    }
}

#[test]
fn the_script_leaves_a_foreign_app_and_other_systems_alone() {
    let (folder, script) = script();
    let target = folder.0.join("elsewhere");
    let foreign = target.join("OpenDot.app/Contents");
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join("Info.plist"), "another").unwrap();
    let done = install(
        &folder,
        &script,
        "Darwin",
        &["--app", target.to_str().unwrap()],
    );
    assert!(!done.status.success());
    assert_eq!(
        fs::read_to_string(foreign.join("Info.plist")).unwrap(),
        "another"
    );
    let done = install(
        &folder,
        &script,
        "Linux",
        &["--app", target.to_str().unwrap()],
    );
    assert!(!done.status.success());
    assert!(String::from_utf8_lossy(&done.stderr).contains("only for macOS"));
}

#[test]
fn the_rules_cover_the_loader_like_the_running_system() {
    let rules = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/70-opendot-flasher.rules"
    ))
    .unwrap();
    let of = |vendor: &str, product: &str| -> Vec<String> {
        rules
            .lines()
            .filter(|line| line.contains(vendor) && line.contains(product))
            .map(|line| line.replace(vendor, "V").replace(product, "P"))
            .collect()
    };
    assert_eq!(of("0e8d", "2000"), of("0525", "a4a7"));
    assert_eq!(of("0e8d", "2000").len(), 2);
}

#[test]
fn quit_is_taken_while_only_the_person_is_waited_for() {
    let folder = Folder::new();
    let fixture = start();
    let launcher = Opened::default();
    let backend: Arc<dyn Backend> = fixture.mock.clone();
    let running = Running {
        server: &fixture.server,
        backend,
        launcher: &launcher,
        data: &folder.0,
        session: &folder.0,
        idle: Duration::from_secs(600),
    };
    let port = fixture.server.port();
    *fixture.mock.act_delay.lock().unwrap() = Duration::from_secs(60);
    thread::scope(|scope| {
        let served = scope.spawn(|| running.serve());
        until(|| launcher.count() == 1);
        let url = launcher.0.lock().unwrap()[0].clone();
        let token = token(port, &url);
        let (mut client, page) = lease(port, &token);
        say(
            &mut client,
            serde_json::json!({"type": "act", "id": 1, "action": {"type": "unlink"}}),
        );
        until(|| fixture.server.busy());
        assert_eq!(quit(port, Some(&token), &page, true), 409);
        fixture.mock.edit(|snapshot| {
            snapshot.simple = Some(Simple {
                screen: Screen::Plug,
                plug: Some(Plug {
                    why: PlugWhy::Start,
                    phase: PlugPhase::Unplug,
                    seconds: 0,
                }),
                ..Simple::default()
            });
        });
        assert_eq!(quit(port, Some(&token), &page, true), 204);
        served.join().unwrap();
    });
    assert!(
        fixture
            .mock
            .stopped
            .load(std::sync::atomic::Ordering::SeqCst)
    );
}
