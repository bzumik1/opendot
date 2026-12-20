use crate::{
    Error, Result,
    files::{self, Files},
};
use std::{fmt, io};

pub const MODULES: usize = 12;
pub const MAX: u32 = 255;

const WHAT: &str = "LED ring";
const CLASS: &str = "class/leds";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Lp5036,
    Is31fl3246,
}

impl Chip {
    pub const ALL: [Chip; 2] = [Chip::Lp5036, Chip::Is31fl3246];

    pub fn name(self) -> &'static str {
        match self {
            Chip::Lp5036 => "lp5036",
            Chip::Is31fl3246 => "is31fl3246",
        }
    }

    pub fn driver(self) -> &'static str {
        match self {
            Chip::Lp5036 => "lp50xx",
            Chip::Is31fl3246 => "is31fl3246_led",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Red,
    Green,
    Blue,
}

impl Color {
    pub fn name(self) -> &'static str {
        match self {
            Color::Red => "red",
            Color::Green => "green",
            Color::Blue => "blue",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Rgb {
    pub const OFF: Rgb = Rgb::new(0, 0, 0);

    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Rgb { red, green, blue }
    }

    pub fn get(self, color: Color) -> u8 {
        match color {
            Color::Red => self.red,
            Color::Green => self.green,
            Color::Blue => self.blue,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModuleState {
    pub brightness: u32,
    pub intensity: [u32; 3],
}

impl ModuleState {
    pub fn dark(&self) -> bool {
        self.brightness == 0 || self.intensity == [0; 3]
    }
}

impl fmt::Display for ModuleState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.intensity;
        write!(f, "{} x [{a} {b} {c}]", self.brightness)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub name: String,
    pub channels: [Color; 3],
    pub state: ModuleState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ring {
    pub chip: Chip,
    pub modules: Vec<Module>,
}

fn channels(text: &str) -> Option<[Color; 3]> {
    let mut found = Vec::new();
    for word in text.split_whitespace() {
        let color = [Color::Red, Color::Green, Color::Blue]
            .into_iter()
            .find(|c| c.name() == word)?;
        if found.contains(&color) {
            return None;
        }
        found.push(color);
    }
    found.try_into().ok()
}

fn intensity(text: &str) -> Option<[u32; 3]> {
    let values: Option<Vec<u32>> = text.split_whitespace().map(|v| v.parse().ok()).collect();
    let values: [u32; 3] = values?.try_into().ok()?;
    values.iter().all(|v| *v <= MAX).then_some(values)
}

pub fn read_state(files: &dyn Files, name: &str) -> Result<ModuleState> {
    let path = format!("{CLASS}/{name}/multi_intensity");
    let text = files::text(files, &path)?;
    let intensity = intensity(&text).ok_or_else(|| {
        Error::invalid(path, format!("expected three values 0-255, got {text:?}"))
    })?;
    let path = format!("{CLASS}/{name}/brightness");
    let brightness = files::number(files, &path)?;
    if brightness > MAX {
        return Err(Error::invalid(path, format!("{brightness} is above {MAX}")));
    }
    Ok(ModuleState {
        brightness,
        intensity,
    })
}

fn module(files: &dyn Files, name: String) -> Result<Module> {
    let path = format!("{CLASS}/{name}/multi_index");
    let text = files::text(files, &path)?;
    let channels = channels(&text).ok_or_else(|| {
        Error::invalid(
            path,
            format!("expected red, green and blue once, got {text:?}"),
        )
    })?;
    let path = format!("{CLASS}/{name}/max_brightness");
    let max: u32 = files::number(files, &path)?;
    if max != MAX {
        return Err(Error::invalid(path, format!("expected {MAX}, got {max}")));
    }
    let path = format!("{CLASS}/{name}/trigger");
    match files.read(&path) {
        Ok(text) if text.split_whitespace().any(|t| t == "[none]") => {}
        Ok(_) => return Err(Error::Busy(format!("{name} (LED trigger)"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::Io(path, e)),
    }
    let state = read_state(files, &name)?;
    Ok(Module {
        name,
        channels,
        state,
    })
}

fn same_controller(files: &dyn Files, chip: Chip, modules: &[Module]) -> Result<()> {
    let mut parent = None;
    for module in modules {
        let path = format!("{CLASS}/{}/device", module.name);
        let device = files
            .resolve(&path)
            .map_err(|e| Error::Io(path.clone(), e))?;
        if *parent.get_or_insert_with(|| device.clone()) != device {
            return Err(Error::invalid(path, "belongs to another LED controller"));
        }
        let path = format!("{path}/driver");
        let driver = files
            .resolve(&path)
            .map_err(|e| Error::Io(path.clone(), e))?;
        if driver.file_name().and_then(|n| n.to_str()) != Some(chip.driver()) {
            return Err(Error::invalid(
                path,
                format!("expected the driver {}", chip.driver()),
            ));
        }
    }
    Ok(())
}

pub fn discover(files: &dyn Files) -> Result<Ring> {
    let names = files::entries(files, CLASS, WHAT)?;
    let mut found = Vec::new();
    for chip in Chip::ALL {
        let prefix = format!("{}:ledmod_", chip.name());
        let mut present = [false; MODULES];
        for suffix in names.iter().filter_map(|n| n.strip_prefix(&prefix)) {
            let slot = (0..MODULES)
                .find(|i| i.to_string() == suffix)
                .ok_or_else(|| {
                    Error::invalid(format!("{CLASS}/{prefix}{suffix}"), "unexpected module")
                })?;
            present[slot] = true;
        }
        if present.contains(&true) {
            found.push((chip, prefix, present));
        }
    }
    if found.len() > 1 {
        let chips = found.iter().map(|(c, ..)| c.name().into()).collect();
        return Err(Error::Ambiguous(WHAT, chips));
    }
    let (chip, prefix, present) = found.pop().ok_or(Error::Absent(WHAT))?;
    if let Some(missing) = present.iter().position(|p| !p) {
        return Err(Error::invalid(
            format!("{CLASS}/{prefix}{missing}"),
            "module missing from the ring",
        ));
    }
    let modules = (0..MODULES)
        .map(|i| module(files, format!("{prefix}{i}")))
        .collect::<Result<Vec<_>>>()?;
    same_controller(files, chip, &modules)?;
    Ok(Ring { chip, modules })
}

pub fn synchronous(files: &dyn Files, ring: &Ring) -> Result<bool> {
    let mut supported = 0;
    for module in &ring.modules {
        let path = format!("class/leds/{}/opendot_sync", module.name);
        match files.read(&path) {
            Ok(value) if value == "1\n" => supported += 1,
            Ok(_) => return Err(Error::invalid(path, "unexpected transfer capability")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Io(path, e)),
        }
    }
    match supported {
        0 => Ok(false),
        MODULES => Ok(true),
        _ => Err(Error::invalid(
            "opendot_sync",
            "inconsistent ring capabilities",
        )),
    }
}
