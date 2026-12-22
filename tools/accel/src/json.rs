use crate::{
    accel::{MountMatrix, Reading, Settings, Status},
    error::Error,
    tap::TapEvent,
    watch::Summary,
};
use std::fmt::Write;

pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn float(value: f64) -> String {
    if value.is_finite() {
        format!("{}", value + 0.0)
    } else {
        "null".into()
    }
}

pub fn fixed(value: f64) -> String {
    if value.is_finite() {
        format!("{:.6}", value + 0.0)
    } else {
        "null".into()
    }
}

pub struct Object(String);

impl Object {
    pub fn new() -> Self {
        Object("{".into())
    }

    pub fn raw(mut self, key: &str, value: &str) -> Self {
        if self.0.len() > 1 {
            self.0.push(',');
        }
        self.0.push_str(&quote(key));
        self.0.push(':');
        self.0.push_str(value);
        self
    }

    pub fn text(self, key: &str, value: &str) -> Self {
        self.raw(key, &quote(value))
    }

    pub fn int(self, key: &str, value: impl std::fmt::Display) -> Self {
        self.raw(key, &value.to_string())
    }

    pub fn flag(self, key: &str, value: bool) -> Self {
        self.raw(key, if value { "true" } else { "false" })
    }

    pub fn finish(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

impl Default for Object {
    fn default() -> Self {
        Object::new()
    }
}

fn axes(values: [String; 3]) -> String {
    Object::new()
        .raw("x", &values[0])
        .raw("y", &values[1])
        .raw("z", &values[2])
        .finish()
}

fn matrix(matrix: &MountMatrix) -> String {
    let rows: Vec<String> = matrix
        .0
        .iter()
        .map(|row| format!("[{}]", row.map(float).join(",")))
        .collect();
    format!("[{}]", rows.join(","))
}

fn settings(object: Object, settings: &Settings) -> Object {
    object
        .raw("scale", &fixed(settings.scale()))
        .int("sampling_frequency", settings.sampling_frequency)
        .raw("mount_matrix", &matrix(&settings.mount_matrix))
}

pub fn reading(reading: &Reading) -> String {
    let object = Object::new()
        .text("device", &reading.device)
        .text("name", &reading.name)
        .raw("raw", &axes(reading.raw.map(|v| v.to_string())))
        .raw("acceleration", &axes(reading.acceleration.map(fixed)))
        .raw("magnitude", &fixed(reading.magnitude()))
        .text("unit", "m/s²")
        .flag("at_range_limit", reading.at_range_limit());
    settings(object, &reading.settings).finish()
}

pub fn status(status: &Status) -> String {
    let object = Object::new()
        .flag("present", true)
        .text("device", &status.device)
        .text("name", &status.name);
    settings(object, &status.settings)
        .raw(
            "tap_events",
            &Object::new()
                .flag("single", status.tap.single)
                .flag("double", status.tap.double)
                .finish(),
        )
        .finish()
}

pub fn not_present(reason: &str, message: &str) -> String {
    Object::new()
        .flag("present", false)
        .text("reason", reason)
        .text("message", message)
        .finish()
}

pub fn tap_event(event: &TapEvent) -> String {
    Object::new()
        .text("event", "tap")
        .text("kind", event.kind.as_str())
        .int("timestamp_ns", event.timestamp_ns)
        .finish()
}

pub fn summary(summary: &Summary) -> String {
    Object::new()
        .text("stopped", summary.stop.as_str())
        .int("events", summary.events)
        .int("ignored", summary.ignored)
        .int("debounced", summary.debounced)
        .finish()
}

pub fn error(kind: &str, message: &str) -> String {
    Object::new()
        .text("error", kind)
        .text("message", message)
        .finish()
}

pub fn failure(error: &Error) -> String {
    self::error(error.kind(), &error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_quotes_backslashes_and_controls() {
        assert_eq!(quote("a\"b\\c"), r#""a\"b\\c""#);
        assert_eq!(quote("l1\nl2\r\t"), r#""l1\nl2\r\t""#);
        assert_eq!(quote("\u{1}\u{1f}\u{7f}"), "\"\\u0001\\u001f\u{7f}\"");
        assert_eq!(quote("m/s²"), "\"m/s²\"");
    }

    #[test]
    fn non_finite_numbers_become_null() {
        assert_eq!(float(f64::NAN), "null");
        assert_eq!(float(f64::INFINITY), "null");
        assert_eq!(fixed(f64::NEG_INFINITY), "null");
        assert_eq!(float(1.0), "1");
        assert_eq!(float(-0.5), "-0.5");
        assert_eq!(fixed(9.806), "9.806000");
        assert_eq!(fixed(-0.0), "0.000000");
        assert_eq!(float(-0.0), "0");
    }

    #[test]
    fn object_joins_members_with_commas() {
        let text = Object::new()
            .text("a", "x\"y")
            .int("b", 3)
            .flag("c", false)
            .finish();
        assert_eq!(text, r#"{"a":"x\"y","b":3,"c":false}"#);
        assert_eq!(Object::new().finish(), "{}");
    }

    #[test]
    fn error_line_escapes_the_message() {
        assert_eq!(
            error("io", "bad \"path\"\n"),
            r#"{"error":"io","message":"bad \"path\"\n"}"#
        );
    }
}
