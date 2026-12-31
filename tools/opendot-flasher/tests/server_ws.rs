mod server;

use opendot_flasher::api::{Simple, Snapshot, Stop};
use serde_json::json;
use server::*;
use std::sync::Arc;
use std::time::Duration;

const LONG: Duration = Duration::from_secs(5);

#[test]
fn upgrade_rules() {
    let fixture = start();
    let port = fixture.server.port();
    assert_eq!(upgrade(port, &[]).0, 403);
    assert_eq!(
        upgrade(port, &[pair("Origin", "http://evil.example")]).0,
        403
    );
    assert_eq!(
        upgrade(port, &[origin(port), pair("Sec-Fetch-Site", "cross-site")]).0,
        403
    );
    assert_eq!(
        upgrade(port, &[origin(port), pair("Sec-Fetch-Site", "same-origin")]).0,
        101
    );
    let plain = request(
        port,
        "GET",
        "/api/session",
        &[host(port), origin(port)],
        b"",
    );
    assert_eq!(plain.status, 426);
    let bad = upgrade(port, &[origin(port), pair("Sec-WebSocket-Version", "8")]).0;
    assert_eq!(bad, 400);
}

#[test]
fn accept_key_is_right() {
    let fixture = start();
    let port = fixture.server.port();
    let (status, stream) = upgrade(port, &[origin(port)]);
    assert_eq!(status, 101);
    drop(stream);
}

#[test]
fn good_token_gets_a_snapshot() {
    let fixture = start();
    let mut wanted = blank();
    wanted.folder = "a \"quoted\" \\ name\n\u{1}\u{159}".into();
    wanted.log = vec!["first".into(), String::new(), "last".into()];
    wanted.error = Some(Stop::new("E_LINK", "The Echo did not answer."));
    wanted.simple = Some(Simple::default());
    fixture.mock.edit(|snapshot| {
        *snapshot = Snapshot {
            host: "hidden",
            unconfirmed: vec!["private/path".into()],
            ..wanted.clone()
        }
    });
    let mut client = authed(&fixture);
    let first = next_of(&mut client, "snapshot", LONG);
    assert_eq!(
        first.to_string(),
        json!({ "type": "snapshot", "snapshot": wanted }).to_string()
    );
    assert_eq!(first["snapshot"]["host"], "companion");
    assert_eq!(first["snapshot"]["unconfirmed"], json!([]));
    assert_eq!(first["snapshot"]["at"], "forward/preflight");
    assert!(first["snapshot"]["canRollback"].is_boolean());
}

#[test]
fn wrong_token_is_closed() {
    let fixture = start();
    let mut client = connect(fixture.server.port());
    say(
        &mut client,
        json!({ "type": "auth", "token": pair_token() }),
    );
    assert!(matches!(next(&mut client, LONG), Got::Closed(4401)));
}

#[test]
fn first_message_must_be_auth() {
    let fixture = start();
    let mut client = connect(fixture.server.port());
    say(
        &mut client,
        json!({ "type": "act", "id": 1, "action": { "type": "unlink" } }),
    );
    assert!(matches!(next(&mut client, LONG), Got::Closed(4401)));
    assert!(fixture.mock.acts.lock().unwrap().is_empty());
}

#[test]
fn silence_is_closed() {
    let fixture = start();
    let mut client = connect(fixture.server.port());
    assert!(matches!(next(&mut client, LONG), Got::Closed(4401)));
}

#[test]
fn authenticated_session_survives_the_auth_time() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    assert!(matches!(
        next(&mut client, Duration::from_millis(900)),
        Got::Nothing
    ));
}

#[test]
fn second_client_takes_over() {
    let fixture = start();
    let mut first = authed(&fixture);
    next_of(&mut first, "snapshot", LONG);
    let mut second = authed(&fixture);
    next_of(&mut second, "snapshot", LONG);
    assert!(matches!(next(&mut first, LONG), Got::Closed(4409)));
    say(
        &mut second,
        json!({ "type": "act", "id": 5, "action": { "type": "unlink" } }),
    );
    let result = next_of(&mut second, "result", LONG);
    assert_eq!(result["id"], 5);
}

#[test]
fn actions_return_results() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    say(
        &mut client,
        json!({ "type": "act", "id": 1, "action": { "type": "reveal" } }),
    );
    let result = next_of(&mut client, "result", LONG);
    assert_eq!(result["id"], 1);
    assert_eq!(result["value"], "answer-text");
    say(
        &mut client,
        json!({ "type": "act", "id": 2, "action": { "type": "boot" } }),
    );
    let failed = next_of(&mut client, "result", LONG);
    assert_eq!(failed["id"], 2);
    assert_eq!(failed["error"]["code"], "E_LINK");
    assert!(failed.get("value").is_none());
    say(
        &mut client,
        json!({ "type": "act", "id": 3, "action": { "type": "unlink" } }),
    );
    let none = next_of(&mut client, "result", LONG);
    assert_eq!(none["id"], 3);
    assert!(none["value"].is_null());
    let acts = fixture.mock.acts.lock().unwrap().clone();
    assert_eq!(acts, vec!["Reveal", "Boot", "Unlink"]);
}

#[test]
fn bad_messages_get_an_error_not_a_crash() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    say(
        &mut client,
        json!({ "type": "act", "id": 1, "action": { "type": "nope" } }),
    );
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_ARGS"
    );
    say(&mut client, json!({ "type": "act", "id": 2 }));
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_ARGS"
    );
    say(
        &mut client,
        json!({ "type": "act", "id": 3, "action": { "type": "step", "at": "x", "input": { "bogus": 1 } } }),
    );
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_ARGS"
    );
    say(&mut client, json!({ "type": "other", "id": 4 }));
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_ARGS"
    );
    assert!(fixture.mock.acts.lock().unwrap().is_empty());
}

#[test]
fn snapshots_are_throttled_and_the_newest_wins() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    let mock = Arc::clone(&fixture.mock);
    let started = std::time::Instant::now();
    let pusher = std::thread::spawn(move || {
        for index in 0..200 {
            mock.edit(|snapshot| snapshot.log = vec![format!("n{index}")]);
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let mut count = 0;
    let mut last = String::new();
    while started.elapsed() < Duration::from_millis(2200) {
        if let Got::Json(value) = next(&mut client, Duration::from_millis(100))
            && value["type"] == "snapshot"
        {
            count += 1;
            last = value["snapshot"]["log"][0]
                .as_str()
                .unwrap_or("")
                .to_owned();
        }
    }
    pusher.join().unwrap();
    assert!(count >= 3, "{count}");
    assert!(count <= 16, "{count}");
    assert_eq!(last, "n199");
}

#[test]
fn a_result_comes_after_its_snapshot() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    *fixture.mock.act_delay.lock().unwrap() = Duration::from_millis(100);
    let mock = Arc::clone(&fixture.mock);
    say(
        &mut client,
        json!({ "type": "act", "id": 9, "action": { "type": "unlink" } }),
    );
    std::thread::sleep(Duration::from_millis(20));
    mock.edit(|snapshot| snapshot.log = vec!["after".into()]);
    let mut seen_snapshot = false;
    loop {
        match next(&mut client, LONG) {
            Got::Json(value) if value["type"] == "snapshot" => {
                seen_snapshot = seen_snapshot || value["snapshot"]["log"][0] == "after"
            }
            Got::Json(value) if value["type"] == "result" => break,
            Got::Json(_) => {}
            _ => panic!("no result"),
        }
    }
    assert!(seen_snapshot);
}

#[test]
fn jobs_finish_when_the_client_leaves() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    *fixture.mock.act_delay.lock().unwrap() = Duration::from_millis(300);
    say(
        &mut client,
        json!({ "type": "act", "id": 1, "action": { "type": "unlink" } }),
    );
    drop(client);
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(fixture.mock.acts.lock().unwrap().len(), 1);
    assert_eq!(get(fixture.server.port(), "/").status, 200);
}

#[test]
fn actions_run_one_at_a_time_in_order() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    for id in 1..=3 {
        say(
            &mut client,
            json!({ "type": "act", "id": id, "action": { "type": "unlink" } }),
        );
    }
    let mut ids = Vec::new();
    while ids.len() < 3 {
        let value = next_of(&mut client, "result", LONG);
        ids.push(value["id"].as_u64().unwrap());
    }
    assert_eq!(ids, vec![1, 2, 3]);
}

#[test]
fn busy_follows_the_backend() {
    let mut fixture = start();
    assert!(!fixture.server.busy());
    fixture.mock.edit(|snapshot| {
        snapshot.busy = Some(opendot_flasher::api::Busy {
            label: "Writing".into(),
            done: 1,
            total: 2,
            danger: true,
        })
    });
    assert!(fixture.server.busy());
    fixture.mock.edit(|snapshot| snapshot.busy = None);
    assert!(!fixture.server.busy());
    fixture.server.stop();
}

#[test]
fn wifi_runs_and_reports_states() {
    let fixture = start_with(quick(), Some(Arc::new(MockWifi)));
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    say(
        &mut client,
        json!({ "type": "wifi", "id": 11, "ssid": "home", "password": "secret-value" }),
    );
    let mut states = Vec::new();
    loop {
        match next(&mut client, LONG) {
            Got::Json(value) if value["type"] == "wifi" => {
                assert_eq!(value["id"], 11);
                states.push(value["state"].as_str().unwrap().to_owned());
            }
            Got::Json(value) if value["type"] == "result" => {
                assert_eq!(value["id"], 11);
                assert!(value.get("error").is_none());
                break;
            }
            Got::Json(_) => {}
            _ => panic!("no result"),
        }
    }
    assert_eq!(
        states,
        vec!["authorization", "authorized", "provisioning", "provisioned"]
    );
}

#[test]
fn wifi_errors() {
    let fixture = start_with(quick(), Some(Arc::new(MockWifi)));
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    say(
        &mut client,
        json!({ "type": "wifi", "id": 1, "ssid": "broken", "password": "x" }),
    );
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_WIFI"
    );
    say(
        &mut client,
        json!({ "type": "wifi", "id": 2, "ssid": "", "password": "x" }),
    );
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_WIFI"
    );
    say(
        &mut client,
        json!({ "type": "wifi", "id": 3, "ssid": "a".repeat(33), "password": "x" }),
    );
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_WIFI"
    );
    say(
        &mut client,
        json!({ "type": "wifi", "id": 4, "ssid": "ok", "password": "p".repeat(65) }),
    );
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_WIFI"
    );
}

#[test]
fn wifi_without_a_provider() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    say(
        &mut client,
        json!({ "type": "wifi", "id": 1, "ssid": "home", "password": "x" }),
    );
    assert_eq!(
        next_of(&mut client, "result", LONG)["error"]["code"],
        "E_WIFI"
    );
}

#[test]
fn stopping_closes_the_page() {
    let mut fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    fixture.server.stop();
    assert!(matches!(next(&mut client, LONG), Got::Closed(1001)));
}

#[test]
fn large_messages_are_refused() {
    let fixture = start();
    let mut client = authed(&fixture);
    next_of(&mut client, "snapshot", LONG);
    let big = "x".repeat(200_000);
    let _ = client.send(tungstenite::Message::text(
        json!({ "type": "act", "id": 1, "pad": big }).to_string(),
    ));
    let outcome = next(&mut client, LONG);
    assert!(matches!(outcome, Got::Closed(_) | Got::Nothing));
    assert_eq!(get(fixture.server.port(), "/").status, 200);
}
