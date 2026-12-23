use opendot_peripherals::telemetry::{Snapshot, Value};

struct Object {
    text: String,
    complete: bool,
}

impl Object {
    fn new() -> Self {
        Self {
            text: "{".into(),
            complete: true,
        }
    }

    fn put<T>(&mut self, name: &str, value: Value<T>, show: impl Fn(T) -> String) {
        self.complete &= value.is_ok();
        let shown = value.map_or_else(|fault| format!(r#"{{"error":"{fault}"}}"#), show);
        self.raw(name, &shown);
    }

    fn raw(&mut self, name: &str, value: &str) {
        let comma = if self.text.len() > 1 { "," } else { "" };
        self.text.push_str(&format!(r#"{comma}"{name}":{value}"#));
    }

    fn end(mut self) -> (String, bool) {
        self.text.push('}');
        (self.text, self.complete)
    }
}

fn hundredths(value: u32) -> String {
    format!("{}.{:02}", value / 100, value % 100)
}

pub fn render(snapshot: &Snapshot) -> (String, bool) {
    let frequency = &snapshot.frequency;
    let mut cpu = Object::new();
    cpu.put("millidegrees", snapshot.temperature, |v| v.to_string());
    cpu.put("passive_trip_millidegrees", snapshot.passive_trip, |v| {
        v.to_string()
    });
    cpu.put("headroom_millidegrees", snapshot.headroom(), |v| {
        v.to_string()
    });
    for (name, value) in [
        ("current_khz", frequency.current),
        ("minimum_khz", frequency.minimum),
        ("maximum_khz", frequency.maximum),
        ("hardware_minimum_khz", frequency.hardware_minimum),
        ("hardware_maximum_khz", frequency.hardware_maximum),
        ("cooling_state", snapshot.cooling),
    ] {
        cpu.put(name, value, |v| v.to_string());
    }
    cpu.put("governor", frequency.governor, |v| {
        format!(r#""{}""#, v.name())
    });
    cpu.put("throttled", snapshot.throttled(), |v| v.to_string());
    let (cpu, cpu_complete) = cpu.end();

    let mut wifi = Object::new();
    wifi.put("signal_dbm", snapshot.signal.map(|s| s.dbm), |v| {
        v.to_string()
    });
    wifi.put("link_quality", snapshot.signal.map(|s| s.link), |v| {
        v.to_string()
    });
    wifi.raw("link_quality_maximum", "70");
    wifi.put("runtime_status", snapshot.runtime_status, |v| {
        format!(r#""{}""#, v.name())
    });
    wifi.raw("power_save", "null");
    let (wifi, wifi_complete) = wifi.end();

    let mut all = Object::new();
    all.raw("cpu", &cpu);
    all.put("load", snapshot.load, |l| {
        format!(
            "[{},{},{}]",
            hundredths(l.one),
            hundredths(l.five),
            hundredths(l.fifteen)
        )
    });
    all.put("memory", snapshot.memory, |m| {
        format!(
            r#"{{"total_kib":{},"free_kib":{},"available_kib":{}}}"#,
            m.total_kib, m.free_kib, m.available_kib
        )
    });
    all.put("uptime_seconds", snapshot.uptime, |u| {
        u.as_secs().to_string()
    });
    all.raw("wifi", &wifi);
    let (text, complete) = all.end();
    (text, complete && cpu_complete && wifi_complete)
}
