mod server;

use server::*;
use std::sync::atomic::Ordering;

#[test]
fn upload_reaches_the_backend() {
    let fixture = start();
    let port = fixture.server.port();
    let token = redeem(&fixture);
    let data = vec![7u8; 5000];
    let answer = request(
        port,
        "POST",
        "/api/file",
        &file_headers(port, &token, "package/v1/ORIGIN", data.len()),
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
    let token = redeem(&fixture);
    let data = [1u8; 10];
    let mut headers = file_headers(port, &token, "uboot", data.len());
    headers.retain(|(name, _)| name != "Authorization");
    assert_eq!(
        request(port, "POST", "/api/file", &headers, &data).status,
        401
    );
    let wrong = file_headers(port, &server::pair_token(), "uboot", data.len());
    assert_eq!(
        request(port, "POST", "/api/file", &wrong, &data).status,
        403
    );
    let mut basic = file_headers(port, &token, "uboot", data.len());
    basic.retain(|(name, _)| name != "Authorization");
    basic.push(pair("Authorization", &format!("Basic {token}")));
    assert!(request(port, "POST", "/api/file", &basic, &data).status >= 401);
    assert!(fixture.mock.files.lock().unwrap().is_empty());
}

#[test]
fn upload_rules() {
    let fixture = start();
    let port = fixture.server.port();
    let token = redeem(&fixture);
    let data = vec![1u8; 300];
    assert_eq!(
        request(
            port,
            "POST",
            "/api/file",
            &file_headers(port, &token, "public/approver.pub", 300),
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
            &file_headers(port, &token, "nowhere", 300),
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
            &file_headers(port, &token, "package/../x/y", 300),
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
            &file_headers(port, &token, "package/v1/a b", 300),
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
            &file_headers(port, &token, "approved", 0),
            b""
        )
        .status,
        400
    );
    let mut no_origin = file_headers(port, &token, "approved", 300);
    no_origin.retain(|(name, _)| name != "Origin");
    assert_eq!(
        request(port, "POST", "/api/file", &no_origin, &data).status,
        403
    );
    let mut wrong_type = file_headers(port, &token, "approved", 300);
    wrong_type.retain(|(name, _)| name != "Content-Type");
    wrong_type.push(pair("Content-Type", "text/plain"));
    assert_eq!(
        request(port, "POST", "/api/file", &wrong_type, &data).status,
        415
    );
    let mut no_length = file_headers(port, &token, "approved", 300);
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
    let mut twice = file_headers(port, &token, "approved", 300);
    twice.push(pair("X-Opendot-Role", "uboot"));
    assert_eq!(
        request(port, "POST", "/api/file", &twice, &data).status,
        400
    );
    let mut sums = file_headers(port, &token, "package/SHA256SUMS", 300);
    sums.retain(|(name, _)| name != "Content-Length");
    sums.push(pair("Content-Length", "2000000"));
    assert_eq!(request(port, "POST", "/api/file", &sums, b"x").status, 413);
    assert!(fixture.mock.files.lock().unwrap().is_empty());
}

#[test]
fn backend_refusal_is_a_conflict() {
    let fixture = start();
    let port = fixture.server.port();
    let token = redeem(&fixture);
    fixture.mock.refuse_files.store(true, Ordering::SeqCst);
    let data = vec![1u8; 20];
    let answer = request(
        port,
        "POST",
        "/api/file",
        &file_headers(port, &token, "uboot", 20),
        &data,
    );
    assert_eq!(answer.status, 409);
    assert_eq!(answer.json()["error"]["code"], "E_STATE");
    assert!(answer.json()["error"]["text"].is_string());
}

#[test]
fn cut_upload_does_not_hurt_the_server() {
    use std::io::Write;
    use std::net::{Shutdown, TcpStream};
    let fixture = start();
    let port = fixture.server.port();
    let token = redeem(&fixture);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut head = String::from("POST /api/file HTTP/1.1\r\n");
    for (name, value) in file_headers(port, &token, "uboot", 1000) {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\nshort");
    stream.write_all(head.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Both).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(fixture.mock.files.lock().unwrap().is_empty());
    assert_eq!(get(port, "/").status, 200);
}
