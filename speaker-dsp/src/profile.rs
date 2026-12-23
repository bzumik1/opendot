use sha2::{Digest, Sha256};
use std::{f64::consts::FRAC_1_SQRT_2, fmt, ops::RangeInclusive};

pub const MAX_BYTES: usize = 16 * 1024;
pub const MAX_FILTERS: usize = 32;
pub const MAX_STEPS: usize = 10;
const TITLE: &str = "opendot-speaker-profile";
const VERSION: &str = "1";
const AMPLIFIER: &str = "max98396";
const LOWEST_LIMIT: f64 = -40.0;
const NUMBER_BYTES: usize = 12;
const HERTZ: RangeInclusive<f64> = 20.0..=20_000.0;
const GAIN: RangeInclusive<f64> = -24.0..=0.0;
const PEAK_Q: RangeInclusive<f64> = 0.1..=10.0;
const SHELF_Q: RangeInclusive<f64> = 0.1..=FRAC_1_SQRT_2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Measured,
    DeviceLocal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Peak,
    LowShelf,
    HighShelf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Filter {
    pub shape: Shape,
    pub hz: f64,
    pub db: f64,
    pub q: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub up_to: u8,
    pub filters: Vec<Filter>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Low,
    LowMid,
    HighMid,
    High,
    Full,
    Average,
}

impl Limit {
    pub const ALL: [Limit; 6] = [
        Limit::Low,
        Limit::LowMid,
        Limit::HighMid,
        Limit::High,
        Limit::Full,
        Limit::Average,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Limit::Low => "low",
            Limit::LowMid => "low-mid",
            Limit::HighMid => "high-mid",
            Limit::High => "high",
            Limit::Full => "full",
            Limit::Average => "average",
        }
    }

    pub fn highest(self) -> f64 {
        match self {
            Limit::Low => -9.0,
            Limit::LowMid | Limit::HighMid | Limit::High => -6.0,
            Limit::Full => -3.0,
            Limit::Average => -15.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Limits {
    lowered: [Option<f64>; 6],
}

impl Limits {
    fn position(limit: Limit) -> usize {
        Limit::ALL
            .iter()
            .position(|known| *known == limit)
            .unwrap_or(0)
    }

    pub fn decibels(&self, limit: Limit) -> f64 {
        self.lowered
            .get(Self::position(limit))
            .copied()
            .flatten()
            .map_or(limit.highest(), |db| db.min(limit.highest()))
    }

    fn lower(&mut self, limit: Limit, db: f64) -> Result<(), Refusal> {
        if !(LOWEST_LIMIT..=limit.highest()).contains(&db) {
            return Err(Refusal::Range);
        }
        match self.lowered.get_mut(Self::position(limit)) {
            Some(slot @ None) => {
                *slot = Some(db);
                Ok(())
            }
            _ => Err(Refusal::Syntax),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub source: Source,
    pub limits: Limits,
    pub steps: Vec<Step>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Missing,
    Crashed,
    Unreadable,
    Unprotected,
    Size,
    Text,
    Title,
    Version,
    Checksum,
    Amplifier,
    Syntax,
    Range,
    Steps,
    Filters,
    Unstable,
    Span,
    Trial,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::Missing => "there is no profile",
            Refusal::Crashed => "the last run with the speaker did not stop cleanly",
            Refusal::Unreadable => "the profile cannot be read",
            Refusal::Unprotected => "the profile is not a private regular file of its owner",
            Refusal::Size => "the profile is empty or larger than 16 KiB",
            Refusal::Text => "the profile is not plain ASCII text",
            Refusal::Title => "the file is not a speaker profile",
            Refusal::Version => "the profile has another format version",
            Refusal::Checksum => "the profile is damaged",
            Refusal::Amplifier => "the profile is for another amplifier",
            Refusal::Syntax => "the profile has an unknown, repeated or misplaced line",
            Refusal::Range => "a value in the profile is out of range",
            Refusal::Steps => "the volume steps do not rise to 100",
            Refusal::Filters => "a volume step has too many filters",
            Refusal::Unstable => "a filter is not stable enough",
            Refusal::Span => "a volume step varies by more than 45 dB",
            Refusal::Trial => "a filter failed its trial run",
        })
    }
}

impl std::error::Error for Refusal {}

pub fn checksum_line(body: &str) -> String {
    use fmt::Write;
    let mut line = String::from("sha256 ");
    for byte in Sha256::digest(body.as_bytes()) {
        let _ = write!(line, "{byte:02x}");
    }
    line.push('\n');
    line
}

fn number(text: &str) -> Result<f64, Refusal> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
    let plain = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if text.len() > NUMBER_BYTES || !plain(whole) || !plain(part) {
        return Err(Refusal::Syntax);
    }
    text.parse().map_err(|_| Refusal::Syntax)
}

fn percent(text: &str) -> Result<u8, Refusal> {
    let value = number(text)?;
    if text.contains('.') {
        return Err(Refusal::Syntax);
    }
    if !(1.0..=100.0).contains(&value) {
        return Err(Refusal::Range);
    }
    Ok(value as u8)
}

fn filter(shape: Shape, hz: &str, db: &str, q: &str) -> Result<Filter, Refusal> {
    let filter = Filter {
        shape,
        hz: number(hz)?,
        db: number(db)?,
        q: number(q)?,
    };
    filter.check()?;
    Ok(filter)
}

impl Filter {
    fn check(&self) -> Result<(), Refusal> {
        let widths = match self.shape {
            Shape::Peak => PEAK_Q,
            Shape::LowShelf | Shape::HighShelf => SHELF_Q,
        };
        if HERTZ.contains(&self.hz) && GAIN.contains(&self.db) && widths.contains(&self.q) {
            Ok(())
        } else {
            Err(Refusal::Range)
        }
    }
}

impl Profile {
    pub fn parse(bytes: &[u8]) -> Result<Self, Refusal> {
        if bytes.is_empty() || bytes.len() > MAX_BYTES {
            return Err(Refusal::Size);
        }
        let text = std::str::from_utf8(bytes)
            .ok()
            .filter(|text| text.bytes().all(|byte| matches!(byte, b' '..=b'~' | b'\n')))
            .ok_or(Refusal::Text)?;
        let title = text.lines().next().unwrap_or_default();
        match title.split_once(' ') {
            Some((TITLE, VERSION)) => {}
            Some((TITLE, _)) => return Err(Refusal::Version),
            _ => return Err(Refusal::Title),
        }
        let at = text.rfind("\nsha256 ").ok_or(Refusal::Checksum)? + 1;
        let (body, sealed) = text.split_at_checked(at).ok_or(Refusal::Checksum)?;
        if sealed != checksum_line(body) {
            return Err(Refusal::Checksum);
        }
        Self::read(body)
    }

    pub(crate) fn check(&self) -> Result<(), Refusal> {
        let rising = self
            .steps
            .iter()
            .zip(self.steps.iter().skip(1))
            .all(|(one, next)| one.up_to < next.up_to);
        if !rising
            || self.steps.len() > MAX_STEPS
            || self.steps.last().is_none_or(|last| last.up_to != 100)
        {
            return Err(Refusal::Steps);
        }
        for step in &self.steps {
            if step.filters.len() > MAX_FILTERS {
                return Err(Refusal::Filters);
            }
            step.filters.iter().try_for_each(Filter::check)?;
        }
        Ok(())
    }

    fn read(body: &str) -> Result<Self, Refusal> {
        let mut lines = body.lines().skip(1);
        match lines
            .next()
            .and_then(|line| line.strip_prefix("amplifier "))
        {
            Some(AMPLIFIER) => {}
            Some(_) => return Err(Refusal::Amplifier),
            None => return Err(Refusal::Syntax),
        }
        let source = match lines.next() {
            Some("source measured") => Source::Measured,
            Some("source device-local") => Source::DeviceLocal,
            _ => return Err(Refusal::Syntax),
        };
        let mut limits = Limits::default();
        let mut steps: Vec<Step> = Vec::new();
        for line in lines {
            let mut words = line.split(' ');
            let words: [Option<&str>; 5] = std::array::from_fn(|_| words.next());
            let shape = match words {
                [Some("limit"), Some(name), Some(db), None, None] if steps.is_empty() => {
                    let limit = Limit::ALL
                        .into_iter()
                        .find(|limit| limit.name() == name)
                        .ok_or(Refusal::Syntax)?;
                    limits.lower(limit, number(db)?)?;
                    continue;
                }
                [Some("step"), Some(up_to), None, None, None] => {
                    let up_to = percent(up_to)?;
                    if steps.len() >= MAX_STEPS
                        || steps.last().is_some_and(|last| last.up_to >= up_to)
                    {
                        return Err(Refusal::Steps);
                    }
                    steps.push(Step {
                        up_to,
                        filters: Vec::new(),
                    });
                    continue;
                }
                [Some("peak"), ..] => Shape::Peak,
                [Some("low-shelf"), ..] => Shape::LowShelf,
                [Some("high-shelf"), ..] => Shape::HighShelf,
                _ => return Err(Refusal::Syntax),
            };
            let (Some(step), [_, Some(hz), Some(db), Some(q), None]) = (steps.last_mut(), words)
            else {
                return Err(Refusal::Syntax);
            };
            if step.filters.len() >= MAX_FILTERS {
                return Err(Refusal::Filters);
            }
            step.filters.push(filter(shape, hz, db, q)?);
        }
        let profile = Self {
            source,
            limits,
            steps,
        };
        profile.check()?;
        Ok(profile)
    }
}
