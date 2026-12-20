use crate::{
    Error, Result,
    files::Tree,
    indicator::{Change, Indicator, Leds, Outcome},
    ring::{self, Chip, Color, MAX, ModuleState, Ring},
    scene::{Order, State},
};
use std::{
    fs::{self, File},
    io,
    num::NonZeroU8,
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

struct Module {
    name: String,
    brightness: File,
    intensity: File,
}

fn attribute(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut stat = std::mem::MaybeUninit::uninit();
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { stat.assume_init() }.f_type != libc::SYSFS_MAGIC as _ || !file.metadata()?.is_file()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    file.try_lock()?;
    Ok(file)
}

impl Module {
    fn open(name: &str) -> io::Result<Self> {
        let path = Path::new("/sys/class/leds").join(name);
        Ok(Self {
            name: name.into(),
            brightness: attribute(&path.join("brightness"))?,
            intensity: attribute(&path.join("multi_intensity"))?,
        })
    }

    fn verify(&self) -> io::Result<()> {
        for (attr, file) in [
            ("brightness", &self.brightness),
            ("multi_intensity", &self.intensity),
        ] {
            let at =
                fs::symlink_metadata(Path::new("/sys/class/leds").join(&self.name).join(attr))?;
            let held = file.metadata()?;
            if (at.dev(), at.ino()) != (held.dev(), held.ino()) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(())
    }
}

fn values<const N: usize>(file: &File) -> io::Result<[u32; N]> {
    let mut buf = [0; 32];
    let len = file.read_at(&mut buf, 0)?;
    parse(&buf[..len])
}

fn parse<const N: usize>(bytes: &[u8]) -> io::Result<[u32; N]> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let line = bytes.strip_suffix(b"\n").ok_or_else(invalid)?;
    let mut fields = line.split(|c| *c == b' ');
    let mut out = [0; N];
    for value in &mut out {
        let field = fields.next().ok_or_else(invalid)?;
        if field.len() > 3
            || (field.len() > 1 && field[0] == b'0')
            || !field.iter().all(u8::is_ascii_digit)
        {
            return Err(invalid());
        }
        *value = u32::from(
            std::str::from_utf8(field)
                .map_err(|_| invalid())?
                .parse::<u8>()
                .map_err(|_| invalid())?,
        );
    }
    if fields.next().is_some() {
        return Err(invalid());
    }
    Ok(out)
}

struct Devices {
    modules: Vec<Module>,
    limit: NonZeroU8,
}

impl Devices {
    fn get(&self, name: &str) -> io::Result<&Module> {
        self.modules
            .iter()
            .find(|m| m.name == name)
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

impl Leds for Devices {
    fn available(&self, baseline: ModuleState, now: ModuleState) -> bool {
        baseline == now && now.dark()
    }

    fn state(&self, name: &str) -> io::Result<ModuleState> {
        let module = self.get(name)?;
        Ok(ModuleState {
            brightness: values::<1>(&module.brightness)?[0],
            intensity: values(&module.intensity)?,
        })
    }

    fn write(&mut self, name: &str, change: Change) -> io::Result<()> {
        let module = self.get(name)?;
        let file = match change {
            Change::Brightness(v) if v <= MAX => &module.brightness,
            Change::Intensity(rgb) if rgb.iter().all(|v| *v <= u32::from(self.limit.get())) => {
                &module.intensity
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        let request = change.to_string();
        if file.write_at(request.as_bytes(), 0)? != request.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}

pub fn resting(sys: &Tree, chip: Chip) -> Result<Ring> {
    let ring = ring::discover(sys)?;
    if ring.chip != chip || !ring::synchronous(sys, &ring)? {
        return Err(Error::Changed("LED controller"));
    }
    let (channels, brightness) = match chip {
        Chip::Lp5036 => ([Color::Green, Color::Red, Color::Blue], 0),
        Chip::Is31fl3246 => ([Color::Red, Color::Green, Color::Blue], MAX),
    };
    for module in &ring.modules {
        if module.channels != channels
            || module.state.brightness != brightness
            || module.state.intensity != [0; 3]
        {
            return Err(Error::Busy(module.name.clone()));
        }
    }
    Ok(ring)
}

pub struct PanelRing(Indicator<Devices>);

impl PanelRing {
    pub fn open(chip: Chip, ceiling: NonZeroU8) -> Result<Self> {
        let sys = Tree::new("/sys");
        let ring = resting(&sys, chip)?;
        let mut modules = Vec::new();
        for m in &ring.modules {
            modules.push(Module::open(&m.name).map_err(|e| Error::Io(m.name.clone(), e))?);
        }
        if resting(&sys, chip)? != ring {
            return Err(Error::Changed("LED ring"));
        }
        for module in &modules {
            module
                .verify()
                .map_err(|e| Error::Io(module.name.clone(), e))?;
        }
        let leds = Devices {
            modules,
            limit: ceiling,
        };
        Ok(Self(Indicator::new(ring, leds, ceiling, Order::Unknown)))
    }

    pub fn show(&mut self, state: &State) -> Result<Outcome> {
        self.0.show(state)
    }
    pub fn release(&mut self) -> Result<()> {
        self.0.release()
    }
    pub fn probe(&mut self) -> Result<()> {
        self.0.probe()
    }
    pub fn refresh(&mut self) -> Result<()> {
        self.0.refresh()
    }
}

impl Drop for PanelRing {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_kernel_readings_are_accepted() {
        assert_eq!(parse::<3>(b"0 1 255\n").unwrap(), [0, 1, 255]);
        assert_eq!(parse::<1>(b"255\n").unwrap(), [255]);
        for bad in [
            "", "\n", "256\n", "1", "1\n\n", " 1\n", "1 \n", "00\n", "+1\n", "-1\n", "1\0\n",
        ] {
            assert!(parse::<1>(bad.as_bytes()).is_err());
        }
        for bad in [
            "0 1\n",
            "1 2 3 4\n",
            "0 0 256\n",
            "0 1 2",
            "0  1 2\n",
            "0\n1 2\n",
        ] {
            assert!(parse::<3>(bad.as_bytes()).is_err());
        }
    }
}
