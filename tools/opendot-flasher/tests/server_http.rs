mod server;

use opendot_flasher::serve::Limits;
use opendot_flasher::serve::security::{constant_eq, random_secret};
use server::*;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::time::Duration;

fn expected_csp(port: u16) -> String {
    format!(
        "default-src 'self'; connect-src 'self' ws://127.0.0.1:{port}; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'; require-trusted-types-for 'script'"
    )
}

fn assert_hardened(answer: &Answer, port: u16) {
    assert_eq!(
        answer.header("Content-Security-Policy"),
        Some(expected_csp(port).as_str())
    );
    assert_eq!(answer.header("X-Content-Type-Options"), Some("nosniff"));
    assert_eq!(answer.header("Referrer-Policy"), Some("no-referrer"));
    assert_eq!(answer.header("Cache-Control"), Some("no-store"));
    assert_eq!(
        answer.header("Cross-Origin-Resource-Policy"),
        Some("same-origin")
    );
    assert_eq!(
        answer.header("Cross-Origin-Opener-Policy"),
        Some("same-origin")
    );
    assert_eq!(answer.header("X-Frame-Options"), Some("DENY"));
    assert!(answer.header("Set-Cookie").is_none());
    assert!(
        answer
            .headers
            .iter()
            .all(|(name, _)| !name.to_ascii_lowercase().starts_with("access-control-"))
    );
}

#[test]
fn static_page_has_every_header() {
    let fixture = start();
    let port = fixture.server.port();
    let answer = get(port, "/");
    assert_eq!(answer.status, 200);
    assert!(answer.text().contains("<title>ok</title>"));
    assert_hardened(&answer, port);
    assert_eq!(get(port, "/missing.js").status, 404);
}

#[test]
fn every_error_has_every_header() {
    let fixture = start();
    let port = fixture.server.port();
    let cases = vec![
        request(port, "GET", "/", &[pair("Host", "localhost")], b""),
        request(port, "GET", "/?x=1", &[host(port)], b""),
        request(port, "PUT", "/", &[host(port)], b""),
        request(port, "GET", "/api/nothing", &[host(port)], b""),
        request(port, "POST", "/api/token", &[host(port)], b""),
        request(port, "POST", "/api/file", &[host(port), origin(port)], b""),
        raw(port, b"nonsense\r\n\r\n"),
    ];
    for answer in cases {
        assert!(answer.status >= 400, "{}", answer.status);
        assert_hardened(&answer, port);
        assert!(
            answer.json()["error"]["code"].is_string(),
            "{}",
            answer.text()
        );
    }
}

#[test]
fn wrong_host_is_refused() {
    let fixture = start();
    let port = fixture.server.port();
    let other = port.wrapping_add(1);
    for value in [
        "localhost".to_owned(),
        format!("localhost:{port}"),
        format!("127.0.0.1:{other}"),
        "127.0.0.1".to_owned(),
        format!("[::1]:{port}"),
        format!("evil.example:{port}"),
        format!("127.0.0.1:{port}.evil.example"),
        format!("127.0.0.1:{port} "),
    ] {
        let answer = request(port, "GET", "/", &[pair("Host", value.trim_end())], b"");
        if value.ends_with(' ') {
            assert_eq!(answer.status, 200);
            continue;
        }
        assert_eq!(answer.status, 421, "{value}");
    }
    assert_eq!(raw(port, b"GET / HTTP/1.1\r\n\r\n").status, 400);
    let twice = request(port, "GET", "/", &[host(port), host(port)], b"");
    assert_eq!(twice.status, 400);
}

#[test]
fn query_strings_and_odd_paths_are_refused() {
    let fixture = start();
    let port = fixture.server.port();
    assert_eq!(
        request(port, "GET", "/?a=b", &[host(port)], b"").status,
        400
    );
    assert_eq!(
        request(port, "GET", "/api/session?x=1", &[host(port)], b"").status,
        400
    );
    for path in [
        "/../secret",
        "/a/../index.html",
        "/%2e%2e/secret",
        "/a\\b",
        "//etc/passwd",
    ] {
        let answer = request(port, "GET", path, &[host(port)], b"");
        assert!(
            answer.status == 400 || answer.status == 404,
            "{path} {}",
            answer.status
        );
    }
    assert_eq!(raw(port, b"GET / HTTP/1.0\r\nHost: x\r\n\r\n").status, 400);
}

#[test]
fn only_get_and_post_are_served() {
    let fixture = start();
    let port = fixture.server.port();
    for method in [
        "PUT", "DELETE", "PATCH", "OPTIONS", "HEAD", "TRACE", "CONNECT",
    ] {
        let answer = request(port, method, "/", &[host(port), origin(port)], b"");
        assert_eq!(answer.status, 405, "{method}");
        assert!(answer.header("Access-Control-Allow-Origin").is_none());
    }
    let answer = request(port, "GET", "/api/token", &[host(port)], b"");
    assert_eq!(answer.status, 405);
}

#[test]
fn origin_rules() {
    let fixture = start();
    let port = fixture.server.port();
    let code = fixture.server.new_code();
    let body = serde_json::json!({ "code": code }).to_string();
    let with = |headers: Vec<(String, String)>| {
        request(port, "POST", "/api/token", &headers, body.as_bytes())
    };
    let base = |origin_value: Option<&str>| {
        let mut headers = vec![
            host(port),
            pair("Content-Type", "application/json"),
            pair("Content-Length", &body.len().to_string()),
        ];
        if let Some(value) = origin_value {
            headers.push(pair("Origin", value));
        }
        headers
    };
    assert_eq!(with(base(None)).status, 403);
    assert_eq!(with(base(Some("http://evil.example"))).status, 403);
    assert_eq!(with(base(Some("null"))).status, 403);
    assert_eq!(
        with(base(Some(&format!(
            "http://127.0.0.1:{}",
            port.wrapping_add(1)
        ))))
        .status,
        403
    );
    assert_eq!(
        with(base(Some(&format!("http://localhost:{port}")))).status,
        403
    );
    assert_eq!(
        with(base(Some(&format!("https://127.0.0.1:{port}")))).status,
        403
    );
    assert_eq!(
        with(base(Some(&format!("http://127.0.0.1:{port}")))).status,
        200
    );
}

#[test]
fn origin_is_checked_on_get_when_sent() {
    let fixture = start();
    let port = fixture.server.port();
    let answer = request(
        port,
        "GET",
        "/",
        &[host(port), pair("Origin", "http://evil.example")],
        b"",
    );
    assert_eq!(answer.status, 403);
    assert_eq!(
        request(port, "GET", "/", &[host(port), origin(port)], b"").status,
        200
    );
}

#[test]
fn fetch_metadata_rules() {
    let fixture = start();
    let port = fixture.server.port();
    for site in ["cross-site", "same-site", "other"] {
        let post = {
            let mut headers = json_headers(port, 2);
            headers.push(pair("Sec-Fetch-Site", site));
            request(port, "POST", "/api/token", &headers, b"{}")
        };
        assert_eq!(post.status, 403, "{site}");
        let api = request(
            port,
            "GET",
            "/api/nothing",
            &[host(port), pair("Sec-Fetch-Site", site)],
            b"",
        );
        assert_eq!(api.status, 403, "{site}");
        let script = request(
            port,
            "GET",
            "/",
            &[host(port), pair("Sec-Fetch-Site", site)],
            b"",
        );
        assert_eq!(script.status, 403, "{site}");
    }
    for site in ["same-origin", "none"] {
        let page = request(
            port,
            "GET",
            "/",
            &[host(port), pair("Sec-Fetch-Site", site)],
            b"",
        );
        assert_eq!(page.status, 200, "{site}");
    }
    let navigation = request(
        port,
        "GET",
        "/",
        &[
            host(port),
            pair("Sec-Fetch-Site", "cross-site"),
            pair("Sec-Fetch-Mode", "navigate"),
            pair("Sec-Fetch-Dest", "document"),
        ],
        b"",
    );
    assert_eq!(navigation.status, 200);
    let api_navigation = request(
        port,
        "GET",
        "/api/nothing",
        &[
            host(port),
            pair("Sec-Fetch-Site", "cross-site"),
            pair("Sec-Fetch-Mode", "navigate"),
            pair("Sec-Fetch-Dest", "document"),
        ],
        b"",
    );
    assert_eq!(api_navigation.status, 403);
}

#[test]
fn token_needs_a_good_body() {
    let fixture = start();
    let port = fixture.server.port();
    let code = fixture.server.new_code();
    let mut headers = json_headers(port, 2);
    headers.retain(|(name, _)| name != "Content-Type");
    assert_eq!(
        request(port, "POST", "/api/token", &headers, b"{}").status,
        415
    );
    assert_eq!(
        request(port, "POST", "/api/token", &json_headers(port, 3), b"abc").status,
        400
    );
    assert_eq!(
        request(port, "POST", "/api/token", &json_headers(port, 2), b"{}").status,
        400
    );
    assert_eq!(
        request(port, "POST", "/api/token", &json_headers(port, 5000), b"x").status,
        413
    );
    let mut no_length = json_headers(port, 0);
    no_length.retain(|(name, _)| name != "Content-Length");
    assert_eq!(
        request(port, "POST", "/api/token", &no_length, b"{}").status,
        411
    );
    let mut chunked = no_length.clone();
    chunked.push(pair("Transfer-Encoding", "chunked"));
    assert_eq!(
        request(
            port,
            "POST",
            "/api/token",
            &chunked,
            b"2\r\n{}\r\n0\r\n\r\n"
        )
        .status,
        411
    );
    let body = serde_json::json!({ "code": code }).to_string();
    let good = request(
        port,
        "POST",
        "/api/token",
        &json_headers(port, body.len()),
        body.as_bytes(),
    );
    assert_eq!(
        good.status,
        200,
        "an earlier bad body must not use up the code: {}",
        good.text()
    );
}

#[test]
fn code_is_single_use_and_locks() {
    let fixture = start();
    let port = fixture.server.port();
    let post = |code: &str| {
        let body = serde_json::json!({ "code": code }).to_string();
        request(
            port,
            "POST",
            "/api/token",
            &json_headers(port, body.len()),
            body.as_bytes(),
        )
    };
    let first = fixture.server.new_code();
    let guess = random_secret();
    assert_eq!(post(&guess).status, 403);
    assert_eq!(post(&first).status, 403);
    let second = fixture.server.new_code();
    let token = post(&second);
    assert_eq!(token.status, 200);
    assert_eq!(token.json()["token"].as_str().unwrap().len(), 43);
    assert_eq!(post(&second).status, 403);
    let third = fixture.server.new_code();
    assert_eq!(post(&third).status, 200);
}

#[test]
fn reused_code_locks_until_new_code() {
    let fixture = start();
    let port = fixture.server.port();
    let post = |code: &str| {
        let body = serde_json::json!({ "code": code }).to_string();
        request(
            port,
            "POST",
            "/api/token",
            &json_headers(port, body.len()),
            body.as_bytes(),
        )
    };
    let code = fixture.server.new_code();
    assert_eq!(post(&code).status, 200);
    assert_eq!(post(&code).status, 403);
    let fresh = fixture.server.new_code();
    assert_eq!(post(&fresh).status, 200);
    assert_eq!(post("").status, 403);
    assert_eq!(post(&fixture.server.new_code()).status, 200);
}

#[test]
fn code_expires() {
    let limits = Limits {
        code_life: Duration::from_millis(200),
        ..quick()
    };
    let fixture = start_with(limits, None);
    let port = fixture.server.port();
    let code = fixture.server.new_code();
    std::thread::sleep(Duration::from_millis(400));
    let body = serde_json::json!({ "code": code }).to_string();
    assert_eq!(
        request(
            port,
            "POST",
            "/api/token",
            &json_headers(port, body.len()),
            body.as_bytes()
        )
        .status,
        403
    );
}

#[test]
fn token_is_not_in_any_other_answer() {
    let fixture = start();
    let port = fixture.server.port();
    let token = redeem(&fixture);
    let answers = [
        get(port, "/"),
        get(port, "/missing"),
        request(port, "GET", "/api/token", &[host(port)], b""),
    ];
    for answer in answers {
        assert!(!answer.text().contains(&token));
        assert!(
            answer
                .headers
                .iter()
                .all(|(_, value)| !value.contains(&token))
        );
    }
}

#[test]
fn big_headers_are_refused() {
    let fixture = start();
    let port = fixture.server.port();
    let big = "a".repeat(20 * 1024);
    let answer = request(port, "GET", "/", &[host(port), pair("X-Big", &big)], b"");
    assert_eq!(answer.status, 431);
    let mut many = vec![host(port)];
    for index in 0..100 {
        many.push(pair(&format!("X-{index}"), "1"));
    }
    let answer = request(port, "GET", "/", &many, b"");
    assert!(
        answer.status == 400 || answer.status == 431,
        "{}",
        answer.status
    );
    assert_eq!(get(port, "/").status, 200);
}

#[test]
fn slow_header_gets_a_timeout() {
    let limits = Limits {
        header_time: Duration::from_millis(300),
        ..quick()
    };
    let fixture = start_with(limits, None);
    let port = fixture.server.port();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1")
        .unwrap();
    let mut data = Vec::new();
    let _ = stream.read_to_end(&mut data);
    assert_eq!(parse_answer(&data).status, 408);
    assert_eq!(get(port, "/").status, 200);
}

#[test]
fn connections_are_capped() {
    let limits = Limits {
        connections: 3,
        header_time: Duration::from_secs(3),
        ..quick()
    };
    let fixture = start_with(limits, None);
    let port = fixture.server.port();
    let idle: Vec<TcpStream> = (0..3)
        .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    let mut extra = TcpStream::connect(("127.0.0.1", port)).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let _ = extra.write_all(b"GET / HTTP/1.1\r\n\r\n");
    let mut data = Vec::new();
    let _ = extra.read_to_end(&mut data);
    assert_eq!(parse_answer(&data).status, 503);
    drop(idle);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(get(port, "/").status, 200);
}

#[test]
fn listener_is_on_loopback_only() {
    let fixture = start();
    let addr = fixture.server.addr();
    assert!(addr.ip().is_loopback() && addr.is_ipv4());
    let port = addr.port();
    assert!(
        TcpStream::connect_timeout(
            &SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
            Duration::from_secs(1)
        )
        .is_err()
    );
    if let Ok(probe) = UdpSocket::bind("0.0.0.0:0")
        && probe.connect("203.0.113.1:9").is_ok()
        && let Ok(local) = probe.local_addr()
        && !local.ip().is_loopback()
        && !local.ip().is_unspecified()
    {
        let other = SocketAddr::new(local.ip(), port);
        assert!(TcpStream::connect_timeout(&other, Duration::from_secs(1)).is_err());
    }
}

#[test]
fn constant_compare_and_secrets() {
    assert!(constant_eq(b"abc", b"abc"));
    assert!(!constant_eq(b"abc", b"abd"));
    assert!(!constant_eq(b"abc", b"abcd"));
    assert!(!constant_eq(b"", b"a"));
    assert!(constant_eq(b"", b""));
    let first = random_secret();
    assert_eq!(first.len(), 43);
    assert!(
        first
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    );
    assert_ne!(first, random_secret());
}
