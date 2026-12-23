mod server;

use opendot_flasher::serve::Limits;
use server::*;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(5);

#[test]
fn upload_reaches_the_backend() {
    let fixture = start();
    let port = fixture.server.port();
    let (_client, token, page) = paged(&fixture);
    let data = vec![7u8; 5000];
    let answer = request(
        port,
        "POST",
        "/api/file",
        &file_headers(port, (&token, &page), "package/v1/ORIGIN", data.len()),
        &data,
    );
    assert_eq!(answer.status, 204, "{}", answer.text());
    assert!(answer.body.is_empty());
    let files = fixture.mock.files.lock().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "package/v1/ORIGIN");
    assert_eq!(files[0].1, data);
}

#[test]
fn upload_needs_the_token() {
    let fixture = start();
    let port = fixture.server.port();
    let (_client, token, page) = paged(&fixture);
    let data = [1u8; 10];
    let mut headers = file_headers(port, (&token, &page), "uboot", data.len());
    headers.retain(|(name, _)| name != "Authorization");
    assert_eq!(
        request(port, "POST", "/api/file", &headers, &data).status,
        401
    );
    let wrong = file_headers(port, (&server::pair_token(), &page), "uboot", data.len());
    assert_eq!(
        request(port, "POST", "/api/file", &wrong, &data).status,
        403
    );
    let mut basic = file_headers(port, (&token, &page), "uboot", data.len());
    basic.retain(|(name, _)| name != "Authorization");
    basic.push(pair("Authorization", &format!("Basic {token}")));
    assert!(request(port, "POST", "/api/file", &basic, &data).status >= 401);
    assert!(fixture.mock.files.lock().unwrap().is_empty());
}

#[test]
fn upload_rules() {
    let fixture = start();
    let port = fixture.server.port();
    let (_client, token, page) = paged(&fixture);
    let data = vec![1u8; 300];
    assert_eq!(
        request(
            port,
            "POST",
            "/api/file",
            &file_headers(port, (&token, &page), "public/approver.pub", 300),
            &data
        )
        .status,
        413
    );
    assert_eq!(
        request(
            port,
            "POST",
            "/api/file",
            &file_headers(port, (&token, &page), "nowhere", 300),
            &data
        )
        .status,
        400
    );
    assert_eq!(
        request(
            port,
            "POST",
            "/api/file",
            &file_headers(port, (&token, &page), "package/../x/y", 300),
            &data
        )
        .status,
        400
    );
    assert_eq!(
        request(
            port,
            "POST",
            "/api/file",
            &file_headers(port, (&token, &page), "package/v1/a b", 300),
            &data
        )
        .status,
        400
    );
    assert_eq!(
        request(
            port,
            "POST",
            "/api/file",
            &file_headers(port, (&token, &page), "approved", 0),
            b""
        )
        .status,
        400
    );
    let mut no_origin = file_headers(port, (&token, &page), "approved", 300);
    no_origin.retain(|(name, _)| name != "Origin");
    assert_eq!(
        request(port, "POST", "/api/file", &no_origin, &data).status,
        403
    );
    let mut wrong_type = file_headers(port, (&token, &page), "approved", 300);
    wrong_type.retain(|(name, _)| name != "Content-Type");
    wrong_type.push(pair("Content-Type", "text/plain"));
    assert_eq!(
        request(port, "POST", "/api/file", &wrong_type, &data).status,
        415
    );
    let mut no_length = file_headers(port, (&token, &page), "approved", 300);
    no_length.retain(|(name, _)| name != "Content-Length");
    assert_eq!(
        request(port, "POST", "/api/file", &no_length, &data).status,
        411
    );
    let mut chunked = no_length.clone();
    chunked.push(pair("Transfer-Encoding", "chunked"));
    assert_eq!(
        request(port, "POST", "/api/file", &chunked, b"1\r\nx\r\n0\r\n\r\n").status,
        411
    );
    let mut twice = file_headers(port, (&token, &page), "approved", 300);
    twice.push(pair("X-Opendot-Role", "uboot"));
    assert_eq!(
        request(port, "POST", "/api/file", &twice, &data).status,
        400
    );
    let mut sums = file_headers(port, (&token, &page), "package/SHA256SUMS", 300);
    sums.retain(|(name, _)| name != "Content-Length");
    sums.push(pair("Content-Length", "2000000"));
    assert_eq!(request(port, "POST", "/api/file", &sums, b"x").status, 413);
    assert!(fixture.mock.files.lock().unwrap().is_empty());
}

#[test]
fn backend_refusal_is_a_conflict() {
    let fixture = start();
    let port = fixture.server.port();
    let (_client, token, page) = paged(&fixture);
    fixture.mock.refuse_files.store(true, Ordering::SeqCst);
    let data = vec![1u8; 20];
    let answer = request(
        port,
        "POST",
        "/api/file",
        &file_headers(port, (&token, &page), "uboot", 20),
        &data,
    );
    assert_eq!(answer.status, 409);
    assert_eq!(answer.json()["error"]["code"], "E_STATE");
    assert!(answer.json()["error"]["text"].is_string());
}

#[test]
fn cut_upload_does_not_hurt_the_server() {
    let fixture = start();
    let port = fixture.server.port();
    let (_client, token, page) = paged(&fixture);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut head = String::from("POST /api/file HTTP/1.1\r\n");
    for (name, value) in file_headers(port, (&token, &page), "uboot", 1000) {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\nshort");
    stream.write_all(head.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Both).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(fixture.mock.files.lock().unwrap().is_empty());
    assert_eq!(get(port, "/").status, 200);
}

fn begin(port: u16, held: (&str, &str), role: &str, length: usize, part: &[u8]) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(LONG)).unwrap();
    let mut head = String::from("POST /api/file HTTP/1.1\r\n");
    for (name, value) in file_headers(port, held, role, length) {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(part).unwrap();
    stream
}

fn answer(mut stream: TcpStream) -> Answer {
    let mut data = Vec::new();
    let _ = stream.read_to_end(&mut data);
    parse_answer(&data)
}

fn receiving(fixture: &Fixture) {
    let until = Instant::now() + LONG;
    while !fixture.mock.receiving.load(Ordering::SeqCst) {
        assert!(Instant::now() < until, "the upload never started");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn upload_needs_the_page_that_holds_the_session() {
    let fixture = start();
    let port = fixture.server.port();
    let token = redeem(&fixture);
    let data = [1u8; 10];
    let send = |page: &str| {
        request(
            port,
            "POST",
            "/api/file",
            &file_headers(port, (&token, page), "uboot", data.len()),
            &data,
        )
    };
    assert_eq!(send("").status, 409);
    let (first, _, old) = paged(&fixture);
    let mut none = file_headers(port, (&token, &old), "uboot", data.len());
    none.retain(|(name, _)| name != "X-Opendot-Page");
    assert_eq!(request(port, "POST", "/api/file", &none, &data).status, 409);
    let mut twice = file_headers(port, (&token, &old), "uboot", data.len());
    twice.push(pair("X-Opendot-Page", &old));
    assert!(request(port, "POST", "/api/file", &twice, &data).status >= 400);
    let (_second, _, new) = paged(&fixture);
    assert_ne!(old, new);
    let refused = send(&old);
    assert_eq!(refused.status, 409);
    assert_eq!(refused.json()["error"]["code"], "E_STATE");
    assert!(fixture.mock.files.lock().unwrap().is_empty());
    assert_eq!(send(&new).status, 204);
    drop(first);
    assert_eq!(send(&new).status, 204);
    assert_eq!(fixture.mock.files.lock().unwrap().len(), 2);
}

#[test]
fn takeover_ends_an_upload_that_is_still_running() {
    let fixture = start_with(
        Limits {
            body_idle: Duration::from_secs(60),
            ..quick()
        },
        None,
    );
    let port = fixture.server.port();
    let (_first, token, old) = paged(&fixture);
    let mut stream = begin(port, (&token, &old), "uboot", 1000, &[1u8; 400]);
    receiving(&fixture);
    let (_second, _, _) = paged(&fixture);
    let _ = stream.write_all(&[1u8; 600]);
    let refused = answer(stream);
    assert!(refused.status >= 400, "{}", refused.status);
    assert!(fixture.mock.files.lock().unwrap().is_empty());
}

#[test]
fn a_new_page_sees_a_file_that_was_already_complete() {
    let fixture = start();
    *fixture.mock.file_delay.lock().unwrap() = Duration::from_millis(500);
    let port = fixture.server.port();
    let (_first, token, old) = paged(&fixture);
    let stream = begin(port, (&token, &old), "uboot", 100, &[1u8; 100]);
    receiving(&fixture);
    std::thread::sleep(Duration::from_millis(100));
    assert!(fixture.mock.files.lock().unwrap().is_empty());
    let (_second, _, _) = paged(&fixture);
    assert_eq!(fixture.mock.files.lock().unwrap().len(), 1);
    assert_eq!(answer(stream).status, 204);
}

#[test]
fn a_page_that_is_gone_takes_its_upload_with_it() {
    let fixture = start();
    let port = fixture.server.port();
    let (mut client, token, old) = paged(&fixture);
    let mut stream = begin(port, (&token, &old), "uboot", 1000, &[1u8; 400]);
    receiving(&fixture);
    closed(client.get_mut());
    std::thread::sleep(Duration::from_millis(300));
    let _ = stream.write_all(&[1u8; 600]);
    assert!(answer(stream).status >= 400);
    assert!(fixture.mock.files.lock().unwrap().is_empty());
}
