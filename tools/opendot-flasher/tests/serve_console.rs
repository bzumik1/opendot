mod server;

use opendot_flasher::serve::browser::{Launcher, write_redirect};
use opendot_flasher::serve::console;
use server::*;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

struct Recorder {
    urls: Mutex<Vec<String>>,
    works: bool,
}

impl Launcher for Recorder {
    fn open(&self, url: &str) -> io::Result<()> {
        self.urls.lock().unwrap().push(url.to_owned());
        if self.works {
            Ok(())
        } else {
            Err(io::Error::other("no desktop"))
        }
    }
}

fn code_of(url: &str) -> String {
    url.split("#code=").nth(1).unwrap().to_owned()
}

fn exchange(port: u16, code: &str) -> u16 {
    let body = serde_json::json!({ "code": code }).to_string();
    request(
        port,
        "POST",
        "/api/token",
        &json_headers(port, body.len()),
        body.as_bytes(),
    )
    .status
}

#[test]
fn browser_launch_keeps_the_code_out_of_the_output() {
    let fixture = start();
    let launcher = Recorder {
        urls: Mutex::new(Vec::new()),
        works: true,
    };
    let mut out: Vec<u8> = Vec::new();
    console::present_code(&fixture.server, &launcher, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let url = launcher.urls.lock().unwrap()[0].clone();
    let code = code_of(&url);
    assert!(url.starts_with(&format!("http://127.0.0.1:{}/", fixture.server.port())));
    assert!(!text.contains(&code));
    assert_eq!(exchange(fixture.server.port(), &code), 200);
}

#[test]
fn without_a_browser_the_link_is_printed_once() {
    let fixture = start();
    let launcher = Recorder {
        urls: Mutex::new(Vec::new()),
        works: false,
    };
    let mut out: Vec<u8> = Vec::new();
    console::present_code(&fixture.server, &launcher, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let url = launcher.urls.lock().unwrap()[0].clone();
    assert!(text.contains(&url));
    assert_eq!(text.matches(&code_of(&url)).count(), 1);
}

#[test]
fn enter_makes_a_new_code_and_the_old_one_dies() {
    let fixture = start();
    let launcher = Recorder {
        urls: Mutex::new(Vec::new()),
        works: false,
    };
    let mut out: Vec<u8> = Vec::new();
    console::present_code(&fixture.server, &launcher, &mut out).unwrap();
    console::present_code(&fixture.server, &launcher, &mut out).unwrap();
    let urls = launcher.urls.lock().unwrap().clone();
    let (old, new) = (code_of(&urls[0]), code_of(&urls[1]));
    assert_ne!(old, new);
    assert_eq!(exchange(fixture.server.port(), &old), 403);
    console::present_code(&fixture.server, &launcher, &mut out).unwrap();
    let newest = code_of(&launcher.urls.lock().unwrap()[2]);
    assert_eq!(exchange(fixture.server.port(), &newest), 200);
}

#[test]
fn redirect_file_is_private() {
    let temp = Temp::new();
    let url = "http://127.0.0.1:4000/#code=abc&x=\"y\"";
    let redirect = write_redirect(&temp.0, url).unwrap();
    let file = redirect.path().to_owned();
    let dir = file.parent().unwrap().to_owned();
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let page = std::fs::read_to_string(&file).unwrap();
    assert!(page.contains("http://127.0.0.1:4000/#code=abc&amp;x=&quot;y&quot;"));
    assert!(!page.contains("<script"));
    let other = write_redirect(&temp.0, url).unwrap();
    assert_ne!(other.path().parent(), file.parent());
    redirect.remove();
    assert!(!file.exists());
    assert!(!dir.exists());
    other.remove();
}

#[test]
fn enter_shows_a_link_even_when_a_browser_was_started() {
    let fixture = start();
    let mut out: Vec<u8> = Vec::new();
    console::new_link(&fixture.server, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let url = text
        .lines()
        .find(|line| line.starts_with("http://"))
        .unwrap();
    assert_eq!(exchange(fixture.server.port(), &code_of(url)), 200);
}
