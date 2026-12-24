use crate::api::{Outcome, Stop, UsbPipe};
use crate::core::plan::Plan;
use crate::core::stop::link_lost;
use crate::core::store::{Source, plain_digest};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

const BLOCK: u64 = 262_144;
const MAX_INFO: usize = 1024;

#[derive(Clone, Debug)]
pub struct FastbootInfo {
    pub product: String,
    pub build: String,
    pub level: String,
    pub max_download: u64,
}

pub struct Fastboot {
    pipe: Box<dyn UsbPipe>,
    plan: Arc<Plan>,
}

fn pipe_error(error: io::Error) -> Stop {
    match error.kind() {
        io::ErrorKind::TimedOut => Stop::new("E_LINK", "U-Boot did not answer."),
        _ => link_lost(),
    }
}

fn number(text: &str) -> Option<u64> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

impl Fastboot {
    pub fn new(pipe: Box<dyn UsbPipe>, plan: Arc<Plan>) -> Self {
        Self { pipe, plan }
    }

    fn reply(&mut self, limit: Duration) -> Outcome<(String, String)> {
        for _ in 0..=MAX_INFO {
            let data = self.pipe.receive(64, limit).map_err(pipe_error)?;
            if data.is_empty() {
                return Err(Stop::new("E_LINK", "U-Boot did not answer."));
            }
            let end = data.len().min(64);
            let line: String = data[..end].iter().map(|byte| *byte as char).collect();
            let kind: String = line.chars().take(4).collect();
            let value: String = line
                .chars()
                .skip(4)
                .collect::<String>()
                .trim_end_matches('\0')
                .to_owned();
            if kind == "INFO" {
                continue;
            }
            if kind != "OKAY" && kind != "FAIL" && kind != "DATA" {
                return Err(Stop::new("E_FASTBOOT", "U-Boot sent an unknown answer."));
            }
            return Ok((kind, value));
        }
        Err(Stop::new("E_FASTBOOT", "U-Boot sent too many messages."))
    }

    pub fn command(&mut self, line: &str, limit: Option<Duration>) -> Outcome<String> {
        if line.len() > 64 {
            return Err(Stop::new("E_LINE", "A fastboot command is too long."));
        }
        self.pipe.send(line.as_bytes()).map_err(pipe_error)?;
        let (kind, value) = self.reply(limit.unwrap_or(Duration::from_secs(60)))?;
        if kind != "OKAY" {
            let name = line.split(':').next().unwrap_or(line);
            return Err(Stop::new(
                "E_FASTBOOT",
                format!("U-Boot refused {name}: {value}"),
            ));
        }
        Ok(value)
    }

    pub fn variable(&mut self, name: &str) -> Outcome<String> {
        self.command(&format!("getvar:{name}"), None)
    }

    pub fn gate(&mut self) -> Outcome<FastbootInfo> {
        let gate = self.plan.device.gate.clone();
        let want = |key: &str| gate.get(key).cloned().unwrap_or_default();
        let product = self.variable("product")?;
        if product != want("product") {
            return Err(Stop::new(
                "E_DEVICE",
                "This device is not an Echo Dot 5th generation in OpenDot U-Boot.",
            ));
        }
        let build = self.variable("opendot-build")?;
        if !build.starts_with(&want("opendot-build")) {
            return Err(Stop::new(
                "E_DEVICE",
                "This U-Boot is not the RAM build that can load the flasher.",
            ));
        }
        let level = self.variable("opendot-el")?;
        if level != want("opendot-el") {
            return Err(Stop::new(
                "E_DEVICE",
                "U-Boot runs at another exception level than the flasher needs.",
            ));
        }
        let max_download = number(&self.variable("max-download-size")?)
            .filter(|value| *value > 0)
            .ok_or_else(|| Stop::new("E_DEVICE", "U-Boot gave no download limit."))?;
        Ok(FastbootInfo {
            product,
            build,
            level,
            max_download,
        })
    }

    fn download(
        &mut self,
        image: &dyn Source,
        max_download: u64,
        progress: &mut dyn FnMut(u64),
    ) -> Outcome<()> {
        let size = image.size();
        if size > max_download || size > self.plan.limits.max_fit as u64 {
            return Err(Stop::new(
                "E_SIZE",
                "The flasher image is larger than U-Boot accepts.",
            ));
        }
        let name = format!("{size:08x}");
        self.pipe
            .send(format!("download:{name}").as_bytes())
            .map_err(pipe_error)?;
        let (kind, value) = self.reply(Duration::from_secs(60))?;
        if kind != "DATA" || value != name {
            return Err(Stop::new(
                "E_FASTBOOT",
                format!("U-Boot refused the image: {value}"),
            ));
        }
        let mut at = 0;
        while at < size {
            let data = image.read(at, BLOCK.min(size - at) as usize)?;
            self.pipe.send(&data).map_err(pipe_error)?;
            at += data.len() as u64;
            progress(at);
        }
        let (kind, value) = self.reply(Duration::from_secs(60))?;
        if kind != "OKAY" {
            return Err(Stop::new(
                "E_FASTBOOT",
                format!("U-Boot did not take the image: {value}"),
            ));
        }
        Ok(())
    }

    pub fn boot(&mut self, image: &dyn Source, progress: &mut dyn FnMut(u64)) -> Outcome<()> {
        let info = self.gate()?;
        for name in ["opendot-ab", "opendot-oem"] {
            let value = match self.variable(name) {
                Ok(value) => value,
                Err(stop) if stop.code == "E_LINK" => return Err(stop),
                Err(_) => String::new(),
            };
            if !value.is_empty() && value != "-" {
                return Err(Stop::new(
                    "E_POWER",
                    "This U-Boot has already looked at the flash. Cut the power for 10 seconds and load U-Boot again.",
                ));
            }
        }
        let digest = plain_digest(image)?;
        if !self.plan.flasher_fits.contains(&digest.sha256) {
            return Err(Stop::new(
                "E_PACKAGE",
                "This is not a flasher image that this version knows.",
            ));
        }
        self.download(image, info.max_download, progress)?;
        self.command("boot", None)?;
        Ok(())
    }

    pub fn dry_run(&mut self, seq: u32) -> Outcome<String> {
        self.gate()?;
        self.command("oem board:ab-dryrun", Some(Duration::from_secs(120)))?;
        let value = self.variable("opendot-ab")?;
        let words: HashMap<&str, &str> = value
            .split(' ')
            .map(|word| word.split_once('=').unwrap_or((word, "")))
            .collect();
        let want = seq.to_string();
        let good = words.get("slot") == Some(&"b")
            && words.get("act") == Some(&"BOOT")
            && words.get("fit") == Some(&"ok")
            && words.get("rec").copied() == Some(want.as_str())
            && words.get("fc") == Some(&"0");
        if !good {
            return Err(Stop::new(
                "E_DRYRUN",
                format!("The dry run did not choose slot B from record {seq}: {value}"),
            ));
        }
        Ok(value)
    }
}
