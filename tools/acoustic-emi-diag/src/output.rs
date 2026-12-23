use crate::{
    amp::{Controls, Heat, LIMITS, verdict},
    analysis::Channel,
    hum::Hum,
    input::Layout,
    level::{amplitude_dbfs, dbfs},
};
use std::fmt::Write;

pub struct Report {
    pub layout: Layout,
    pub frames: u64,
    pub sensitivity: Option<f64>,
    pub channels: Vec<Channel>,
    pub baseline: Option<Vec<Channel>>,
    pub controls: Option<Controls>,
    pub heat: Option<Heat>,
}

struct Change {
    noise_floor: Option<f64>,
    a_weighted: Option<f64>,
    impulses: f64,
}

fn difference(with: Option<f64>, without: Option<f64>) -> Option<f64> {
    Some(with? - without?)
}

fn number(value: Option<f64>, decimals: usize) -> String {
    value.map_or("null".into(), |value| {
        let text = format!("{value:.decimals$}");
        if text.trim_start_matches(['-', '0', '.']).is_empty() {
            text.trim_start_matches('-').into()
        } else {
            text
        }
    })
}

fn shown(value: Option<f64>, decimals: usize, unit: &str, missing: &str) -> String {
    value.map_or(missing.into(), |_| {
        format!("{} {unit}", number(value, decimals))
    })
}

fn integer(value: Option<i64>) -> String {
    value.map_or("null".into(), |value| value.to_string())
}

fn boolean(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "true",
        Some(false) => "false",
        None => "null",
    }
}

fn hum_json(hum: &Hum) -> String {
    let harmonics: Vec<String> = hum
        .harmonics
        .iter()
        .map(|line| number(dbfs(line.power).filter(|_| line.present), 2))
        .collect();
    format!(
        "{{\"mains_hz\":{},\"present\":{},\"frequency_hz\":{},\"total_dbfs\":{},\"harmonics_dbfs\":[{}]}}",
        hum.mains,
        hum.present,
        number(hum.frequency, 3),
        number(dbfs(hum.total), 2),
        harmonics.join(",")
    )
}

impl Report {
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / f64::from(self.layout.rate)
    }

    fn change(&self, channel: &Channel) -> Option<Change> {
        let before = self
            .baseline
            .as_ref()?
            .iter()
            .find(|before| before.number == channel.number)?;
        Some(Change {
            noise_floor: difference(channel.noise_floor_dbfs(), before.noise_floor_dbfs()),
            a_weighted: difference(channel.a_weighted_dbfs(), before.a_weighted_dbfs()),
            impulses: channel.impulses.per_second - before.impulses.per_second,
        })
    }

    fn channel_json(&self, channel: &Channel) -> String {
        let impulses = &channel.impulses;
        let change = self.change(channel).map_or("null".into(), |change| {
            format!(
                "{{\"noise_floor_db\":{},\"a_weighted_db\":{},\"impulses_per_second\":{}}}",
                number(change.noise_floor, 2),
                number(change.a_weighted, 2),
                number(Some(change.impulses), 3)
            )
        });
        format!(
            concat!(
                "{{\"channel\":{},\"digital_silence\":{},\"noise_floor_dbfs\":{},\"a_weighted_dbfs\":{},",
                "\"estimated_dba\":{},\"level_dbfs\":{},\"peak_dbfs\":{},\"dc_offset\":{},\"dc_offset_dbfs\":{},",
                "\"clipping\":{{\"samples\":{},\"ratio\":{},\"longest_run\":{}}},\"hum\":[{}],",
                "\"impulses\":{{\"events\":{},\"long_events\":{},\"per_second\":{},\"duty\":{},\"peak_dbfs\":{},",
                "\"excess_db\":{},\"period_ms\":{},\"matches_beacon_interval\":{}}},\"change_from_baseline\":{}}}"
            ),
            channel.number,
            channel.silent,
            number(channel.noise_floor_dbfs(), 2),
            number(channel.a_weighted_dbfs(), 2),
            number(channel.estimated_dba(self.sensitivity), 1),
            number(dbfs(channel.level), 2),
            number(amplitude_dbfs(channel.peak), 2),
            number(Some(channel.dc), 8),
            number(amplitude_dbfs(channel.dc.abs()), 2),
            channel.clipping.samples,
            number(Some(channel.clipping.ratio), 9),
            channel.clipping.longest_run,
            channel
                .hum
                .iter()
                .map(hum_json)
                .collect::<Vec<_>>()
                .join(","),
            impulses.events,
            impulses.long_events,
            number(Some(impulses.per_second), 3),
            number(Some(impulses.duty), 6),
            number(amplitude_dbfs(impulses.peak), 2),
            number(impulses.excess, 2),
            number(impulses.period.map(|period| period * 1000.0), 3),
            impulses.beacon,
            change
        )
    }

    pub fn json(&self) -> String {
        let channels: Vec<String> = self
            .channels
            .iter()
            .map(|channel| self.channel_json(channel))
            .collect();
        let settings: Vec<String> = LIMITS
            .iter()
            .enumerate()
            .map(|(index, limit)| {
                format!(
                    "\"{}\":{}",
                    limit.key,
                    integer(self.controls.and_then(|controls| controls.0[index]))
                )
            })
            .collect();
        let heat = self.heat.unwrap_or_default();
        format!(
            concat!(
                "{{\"capture\":{{\"format\":\"{}\",\"rate_hz\":{},\"channels\":{},\"frames\":{},\"seconds\":{}}},",
                "\"channels\":[{}],\"max98396\":{{\"settings\":\"{}\",{},\"chip_temperature\":null}},",
                "\"soc\":{{\"thermal_headroom_celsius\":{},\"throttled\":{}}}}}\n"
            ),
            self.layout.format.name(),
            self.layout.rate,
            self.layout.channels,
            self.frames,
            number(Some(self.seconds()), 3),
            channels.join(","),
            verdict(self.controls.as_ref()).name(),
            settings.join(","),
            number(heat.headroom, 3),
            boolean(heat.throttled)
        )
    }

    fn channel_human(&self, channel: &Channel, text: &mut String) {
        let mut line = |name: &str, value: String| {
            let _ = writeln!(text, "  {name:<22}{value}");
        };
        if channel.silent {
            line(
                "digital silence",
                "every sample is 0, so nothing was measured".into(),
            );
            return;
        }
        let none = "none";
        line(
            "noise floor",
            shown(channel.noise_floor_dbfs(), 2, "dBFS", none),
        );
        line(
            "A-weighted",
            shown(channel.a_weighted_dbfs(), 2, "dBFS(A)", none),
        );
        line(
            "sound pressure",
            shown(
                channel.estimated_dba(self.sensitivity),
                1,
                "dBA (estimate)",
                "no estimate without --sensitivity",
            ),
        );
        line(
            "level, peak",
            format!(
                "{}, {}",
                shown(dbfs(channel.level), 2, "dBFS", none),
                shown(amplitude_dbfs(channel.peak), 2, "dBFS", none)
            ),
        );
        line(
            "DC offset",
            format!(
                "{} of full scale ({})",
                number(Some(channel.dc), 8),
                shown(amplitude_dbfs(channel.dc.abs()), 2, "dBFS", none)
            ),
        );
        line(
            "clipped",
            format!(
                "{} samples, ratio {}, longest run {}",
                channel.clipping.samples,
                number(Some(channel.clipping.ratio), 9),
                channel.clipping.longest_run
            ),
        );
        for hum in &channel.hum {
            let name = format!("{} Hz hum", hum.mains);
            if !hum.present {
                line(&name, "not found".into());
                continue;
            }
            let harmonics: Vec<String> = hum
                .harmonics
                .iter()
                .enumerate()
                .filter(|(_, line)| line.present)
                .map(|(index, line)| format!("{}× {}", index + 1, number(dbfs(line.power), 1)))
                .collect();
            line(
                &name,
                format!(
                    "{} at {}; {}",
                    shown(dbfs(hum.total), 2, "dBFS", none),
                    shown(hum.frequency, 3, "Hz", none),
                    harmonics.join(", ")
                ),
            );
        }
        let impulses = &channel.impulses;
        line(
            "impulses",
            format!(
                "{} ({} per second), {} longer than 50 ms",
                impulses.events,
                number(Some(impulses.per_second), 3),
                impulses.long_events
            ),
        );
        if impulses.events > 0 {
            line(
                "  strength",
                format!(
                    "{} over the floor, peak {}",
                    shown(impulses.excess, 2, "dB", none),
                    shown(amplitude_dbfs(impulses.peak), 2, "dBFS", none)
                ),
            );
            line(
                "  period",
                shown(
                    impulses.period.map(|period| period * 1000.0),
                    3,
                    if impulses.beacon {
                        "ms, like the Wi-Fi beacon interval of 102.4 ms"
                    } else {
                        "ms"
                    },
                    "not regular",
                ),
            );
        }
        if let Some(change) = self.change(channel) {
            line(
                "against the baseline",
                format!(
                    "noise floor {}, A-weighted {}, impulses {} per second",
                    shown(change.noise_floor, 2, "dB", "unknown"),
                    shown(change.a_weighted, 2, "dB", "unknown"),
                    number(Some(change.impulses), 3)
                ),
            );
        }
    }

    pub fn human(&self) -> String {
        let mut text = format!(
            "{} at {} Hz, {} channels, {} s\n",
            self.layout.format.name(),
            self.layout.rate,
            self.layout.channels,
            number(Some(self.seconds()), 3)
        );
        for channel in &self.channels {
            let _ = writeln!(text, "channel {}", channel.number);
            self.channel_human(channel, &mut text);
        }
        let _ = writeln!(
            text,
            "MAX98396 settings: {}",
            verdict(self.controls.as_ref()).name()
        );
        if let Some(controls) = &self.controls {
            for (index, limit) in LIMITS.iter().enumerate() {
                let value = controls.0[index].map_or("not supplied".into(), |v| v.to_string());
                let state = match controls.ok(index) {
                    Some(true) => "ok",
                    Some(false) => "OUTSIDE",
                    None => "",
                };
                let _ = writeln!(text, "  {:<22}{value} {state}", limit.control);
            }
        }
        text.push_str("MAX98396 temperature: not measured, the driver does not report it\n");
        let heat = self.heat.unwrap_or_default();
        let _ = writeln!(
            text,
            "SoC thermal headroom: {}, throttled: {}",
            shown(heat.headroom, 1, "°C", "not supplied"),
            heat.throttled
                .map_or("not supplied", |on| if on { "yes" } else { "no" })
        );
        text.lines().fold(String::new(), |mut all, line| {
            all.push_str(line.trim_end());
            all.push('\n');
            all
        })
    }

    pub fn agent_report(&self, measured_at: u64) -> Result<String, &'static str> {
        let [channel] = self.channels.as_slice() else {
            return Err("--report needs one channel, choose it with --channel");
        };
        let floor = channel
            .noise_floor_dbfs()
            .filter(|floor| (-200.0..=0.0).contains(floor))
            .ok_or("this channel has no noise floor to report")?;
        Ok(format!(
            "noise_floor_dbfs = {}\nmeasured_at = {measured_at}\n",
            number(Some(floor), 2)
        ))
    }
}
