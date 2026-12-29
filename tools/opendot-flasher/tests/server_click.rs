mod server;

use opendot_flasher::api::Simple;
use serde_json::{Value, json};
use server::{Fixture, next_of, paged, quick, say, start_with};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const STEP: Duration = Duration::from_secs(3);
const AT_ONCE: Duration = Duration::from_secs(2);

fn running() -> Fixture {
    let fixture = start_with(quick(), None);
    *fixture.mock.act_delay.lock().unwrap() = STEP;
    fixture.mock.edit(|snapshot| {
        snapshot.simple = Some(Simple::default());
    });
    fixture
}

fn started(fixture: &Fixture) {
    let end = Instant::now() + Duration::from_secs(5);
    while !fixture.mock.started.load(Ordering::SeqCst) {
        assert!(Instant::now() < end, "the step did not start");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn act(id: u64, action: Value) -> Value {
    json!({"type": "act", "id": id, "action": action})
}

fn simple(id: u64, go: &str) -> Value {
    act(id, json!({"type": "simple", "rev": 0, "do": {"go": go}}))
}

#[test]
fn a_press_that_the_running_step_takes_is_answered_at_once() {
    let fixture = running();
    let (mut client, _, _) = paged(&fixture);
    say(&mut client, simple(1, "backup"));
    started(&fixture);
    fixture.mock.takes.store(true, Ordering::SeqCst);
    say(&mut client, simple(2, "unplugged"));
    let answer = next_of(&mut client, "result", AT_ONCE);
    assert_eq!(answer["id"], 2);
    assert!(answer["error"].is_null());
    assert_eq!(next_of(&mut client, "result", STEP * 3)["id"], 1);
    assert_eq!(fixture.mock.acts.lock().unwrap().len(), 1);
}

#[test]
fn a_press_that_nothing_takes_is_refused_and_never_runs_later() {
    let fixture = running();
    let (mut client, _, _) = paged(&fixture);
    say(&mut client, simple(1, "backup"));
    started(&fixture);
    say(&mut client, simple(2, "unplugged"));
    let answer = next_of(&mut client, "result", AT_ONCE);
    assert_eq!(answer["id"], 2);
    assert_eq!(answer["error"]["code"], "E_BUSY");
    assert_eq!(next_of(&mut client, "result", STEP * 3)["id"], 1);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fixture.mock.acts.lock().unwrap().len(), 1);
}

#[test]
fn the_key_and_the_language_are_answered_while_a_step_runs() {
    let fixture = running();
    let (mut client, _, _) = paged(&fixture);
    say(&mut client, simple(1, "backup"));
    started(&fixture);
    say(&mut client, act(2, json!({"type": "reveal"})));
    let key = next_of(&mut client, "result", AT_ONCE);
    assert_eq!(key["id"], 2);
    assert_eq!(key["value"], "answer-text");
    say(
        &mut client,
        act(3, json!({"type": "language", "code": "cs"})),
    );
    let language = next_of(&mut client, "result", AT_ONCE);
    assert_eq!(language["id"], 3);
    assert!(language["error"].is_null());
    assert_eq!(next_of(&mut client, "result", STEP * 3)["id"], 1);
}
