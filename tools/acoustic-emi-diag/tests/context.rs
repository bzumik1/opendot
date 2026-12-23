mod common;

use acoustic_emi_diag::{
    amp::{Controls, Heat, LIMITS, Verdict, verdict},
    json::Json,
};
use common::Random;

const SAFE: &str = "\
Safe Mode Switch min=0 max=1 values=1
Digital Volume min=0 max=67 values=67
Speaker Volume min=0 max=1 values=1
Ramp Up Switch min=0 max=1 values=1
Ramp Down Switch min=0 max=1 values=1
";

fn judge(text: &str) -> Verdict {
    verdict(Some(&Controls::parse(text).unwrap()))
}

#[test]
fn the_locked_profile_is_within_limits() {
    assert_eq!(judge(SAFE), Verdict::WithinLimits);
    let zero = SAFE.replace("values=67", "values=0");
    assert_eq!(judge(&zero), Verdict::WithinLimits);
    let more = format!("O04 I40 Switch min=0 max=1 values=0\n\n{SAFE}");
    assert_eq!(judge(&more), Verdict::WithinLimits);
}

#[test]
fn every_setting_outside_its_limit_is_found() {
    for (old, new) in [
        (
            "Safe Mode Switch min=0 max=1 values=1",
            "Safe Mode Switch min=0 max=1 values=0",
        ),
        ("max=67 values=67", "max=127 values=68"),
        (
            "Speaker Volume min=0 max=1 values=1",
            "Speaker Volume min=0 max=17 values=2",
        ),
        (
            "Ramp Up Switch min=0 max=1 values=1",
            "Ramp Up Switch min=0 max=1 values=0",
        ),
        (
            "Ramp Down Switch min=0 max=1 values=1",
            "Ramp Down Switch min=0 max=1 values=0",
        ),
    ] {
        assert!(SAFE.contains(old));
        assert_eq!(judge(&SAFE.replace(old, new)), Verdict::OutsideLimits);
    }
}

#[test]
fn missing_settings_are_never_called_safe() {
    assert_eq!(verdict(None), Verdict::NotSupplied);
    assert_eq!(judge(""), Verdict::Incomplete);
    for limit in &LIMITS {
        let rest: Vec<&str> = SAFE
            .lines()
            .filter(|line| !line.starts_with(limit.control))
            .collect();
        assert_eq!(rest.len(), 4);
        assert_eq!(judge(&(rest.join("\n") + "\n")), Verdict::Incomplete);
    }
    assert_eq!(
        judge("Digital Volume min=0 max=127 values=100\n"),
        Verdict::OutsideLimits
    );
}

#[test]
fn wrong_control_lines_are_refused() {
    for text in [
        "Digital Volume",
        "Digital Volume min=0 max=67",
        "Digital Volume min=0 values=3",
        "Digital Volume min=0 max=67 values=",
        "Digital Volume min=0 max=67 values=1,2",
        "Digital Volume min=0 max=67 values=68",
        "Digital Volume min=0 max=67 values=1\nDigital Volume min=0 max=67 values=1",
        "Digital Volume min=0 max=67 values=99999999999999999999",
    ] {
        assert!(Controls::parse(&format!("{text}\n")).is_err(), "{text}");
    }
    for cut in 1..SAFE.len() {
        let whole = SAFE[..cut].ends_with('\n');
        assert_eq!(Controls::parse(&SAFE[..cut]).is_ok(), whole, "{cut}");
    }
}

#[test]
fn heat_comes_from_the_telemetry() {
    let heat = Heat::parse(
        r#"{"cpu":{"headroom_millidegrees":51200,"throttled":false},"load":[0.1, 1e-2]}"#,
    );
    assert_eq!(
        heat,
        Ok(Heat {
            headroom: Some(51.2),
            throttled: Some(false)
        })
    );
    let heat = Heat::parse(
        r#"{"cpu":{"headroom_millidegrees":{"error":"absent"},"throttled":{"error":"unreadable"}}}"#,
    );
    assert_eq!(heat, Ok(Heat::default()));
    assert_eq!(Heat::parse(r#"{"cpu":{}}"#), Ok(Heat::default()));
    for text in ["", "{}", "[]", r#"{"cpu":"#, r#"{"cpu":{}} x"#] {
        assert!(Heat::parse(text).is_err(), "{text}");
    }
}

#[test]
fn json_is_strict() {
    let value = Json::parse(" {\"a\": [1, -2.5e1, null, true, \"x\"], \"b\": {} }\n").unwrap();
    let list = vec![
        Json::Number(1.0),
        Json::Number(-25.0),
        Json::Null,
        Json::Bool(true),
        Json::Text("x".into()),
    ];
    assert_eq!(value.get("a"), Some(&Json::List(list)));
    assert_eq!(value.get("b"), Some(&Json::Map(Vec::new())));
    assert_eq!(value.get("c"), None);
    for text in [
        "",
        "{",
        "[1,]",
        "{\"a\" 1}",
        "{\"a\":1,}",
        "{\"a\":1,\"a\":2}",
        "nul",
        "1 2",
        "1e999",
        "NaN",
        "\"\\u0041\"",
        "\"open",
        "[1 2]",
    ] {
        assert_eq!(Json::parse(text), None, "{text}");
    }
    let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    assert!(Json::parse(&nested(9)).is_some());
    assert!(Json::parse(&nested(10)).is_none());
    assert!(Json::parse(&"[".repeat(60_000)).is_none());
}

#[test]
fn damaged_text_never_panics() {
    let telemetry = r#"{"cpu":{"headroom_millidegrees":51200,"throttled":false},"é":[1,2]}"#;
    let mut random = Random(3);
    for _ in 0..20_000 {
        for text in [SAFE, telemetry] {
            let mut bytes = text.as_bytes().to_vec();
            for _ in 0..=random.below(4) {
                let at = random.below(bytes.len());
                match random.below(3) {
                    0 => bytes[at] = random.next() as u8,
                    1 => bytes.truncate(at.max(1)),
                    _ => bytes.insert(at, b"{}[]\",:=-9"[random.below(10)]),
                }
            }
            let text = String::from_utf8_lossy(&bytes);
            let _ = Controls::parse(&text).map(|controls| verdict(Some(&controls)));
            let _ = Heat::parse(&text);
        }
    }
}
