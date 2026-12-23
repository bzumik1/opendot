use crate::json::Json;

pub const MAX_TEXT: u64 = 64 * 1024;

pub struct Limit {
    pub control: &'static str,
    pub key: &'static str,
    pub from: i64,
    pub to: i64,
}

pub const LIMITS: [Limit; 5] = [
    Limit {
        control: "Safe Mode Switch",
        key: "safe_mode",
        from: 1,
        to: 1,
    },
    Limit {
        control: "Digital Volume",
        key: "digital_volume",
        from: 0,
        to: 67,
    },
    Limit {
        control: "Speaker Volume",
        key: "speaker_volume",
        from: 0,
        to: 1,
    },
    Limit {
        control: "Ramp Up Switch",
        key: "ramp_up",
        from: 1,
        to: 1,
    },
    Limit {
        control: "Ramp Down Switch",
        key: "ramp_down",
        from: 1,
        to: 1,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    WithinLimits,
    OutsideLimits,
    Incomplete,
    NotSupplied,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Self::WithinLimits => "within limits",
            Self::OutsideLimits => "outside limits",
            Self::Incomplete => "incomplete",
            Self::NotSupplied => "not supplied",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Controls(pub [Option<i64>; LIMITS.len()]);

impl Controls {
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        if !text.is_empty() && !text.ends_with('\n') {
            return Err("the last control line is cut");
        }
        let mut found = Self::default();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let (name, rest) = line
                .split_once(" min=")
                .ok_or("a control line has no range")?;
            let (range, value) = rest
                .split_once(" values=")
                .ok_or("a control line has no value")?;
            let (low, high) = range
                .split_once(" max=")
                .ok_or("a control line has no range")?;
            let Some(index) = LIMITS.iter().position(|limit| limit.control == name) else {
                continue;
            };
            let number = |text: &str| text.parse::<i64>().map_err(|_| "a control has no number");
            let (low, high, value) = (number(low)?, number(high)?, number(value.trim_end())?);
            if !(low..=high).contains(&value) {
                return Err("a control has a value outside its own range");
            }
            if found.0[index].replace(value).is_some() {
                return Err("a control is there twice");
            }
        }
        Ok(found)
    }

    pub fn ok(&self, index: usize) -> Option<bool> {
        self.0[index].map(|value| (LIMITS[index].from..=LIMITS[index].to).contains(&value))
    }
}

pub fn verdict(controls: Option<&Controls>) -> Verdict {
    let Some(controls) = controls else {
        return Verdict::NotSupplied;
    };
    let states: Vec<Option<bool>> = (0..LIMITS.len()).map(|index| controls.ok(index)).collect();
    if states.contains(&Some(false)) {
        Verdict::OutsideLimits
    } else if states.contains(&None) {
        Verdict::Incomplete
    } else {
        Verdict::WithinLimits
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heat {
    pub headroom: Option<f64>,
    pub throttled: Option<bool>,
}

impl Heat {
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let json = Json::parse(text).ok_or("the telemetry is not valid JSON")?;
        let cpu = json.get("cpu").ok_or("the telemetry has no CPU part")?;
        Ok(Self {
            headroom: cpu
                .get("headroom_millidegrees")
                .and_then(Json::number)
                .map(|millidegrees| millidegrees / 1000.0),
            throttled: cpu.get("throttled").and_then(Json::bool),
        })
    }
}
