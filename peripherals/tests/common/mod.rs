#![allow(dead_code)]

use opendot_peripherals::{
    files::{Files, Tree},
    indicator::{Change, Leds},
    ring::{self, ModuleState},
};
use std::{
    cell::Cell,
    fs, io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

pub const BENCH_KEYS: &str = if cfg!(target_pointer_width = "64") {
    "400 e000000000000 0"
} else {
    "400 e0000 0 0 0"
};

static NEXT: AtomicU32 = AtomicU32::new(0);

pub struct Sysfs(pub PathBuf);

impl Sysfs {
    pub fn new() -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "sysfs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Sysfs(root)
    }

    pub fn tree(&self) -> Tree {
        Tree::new(&self.0)
    }

    pub fn put(&self, path: &str, value: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{value}\n")).unwrap();
    }

    pub fn get(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }

    pub fn remove(&self, path: &str) {
        let path = self.0.join(path);
        if path.is_dir() {
            fs::remove_dir_all(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }

    pub fn link(&self, path: &str, target: &str) {
        let target = self.0.join(target);
        fs::create_dir_all(&target).unwrap();
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = fs::remove_file(&path);
        symlink(target, path).unwrap();
    }

    pub fn module(&self, name: &str, index: &str, brightness: &str, client: &str) {
        let base = format!("class/leds/{name}");
        self.put(&format!("{base}/multi_index"), index);
        self.put(&format!("{base}/multi_intensity"), "0 0 0");
        self.put(&format!("{base}/max_brightness"), "255");
        self.put(&format!("{base}/brightness"), brightness);
        self.link(&format!("{base}/device"), client);
    }

    pub fn lp5036(&self) {
        self.link("devices/i2c/0-0031/driver", "bus/i2c/drivers/lp50xx");
        for i in 0..12 {
            let name = format!("lp5036:ledmod_{i}");
            self.module(&name, "green red blue", "0", "devices/i2c/0-0031");
        }
    }

    pub fn is31fl3246(&self) {
        self.link(
            "devices/i2c/0-0031/driver",
            "bus/i2c/drivers/is31fl3246_led",
        );
        for i in 0..12 {
            let name = format!("is31fl3246:ledmod_{i}");
            self.module(&name, "red green blue", "255", "devices/i2c/0-0031");
        }
        self.put("class/leds/is31fl3246:frame/brightness", "255");
    }

    pub fn light(&self, index: u32) {
        let base = format!("bus/iio/devices/iio:device{index}");
        for (name, value) in [
            ("name", "tsl2540"),
            ("in_intensity0_raw", "321"),
            ("in_intensity1_raw", "45"),
            ("in_intensity_calibscale", "256"),
            ("in_intensity_calibscale_available", "1 2 8 32 128 256"),
            ("in_intensity_integration_time", "0.721000"),
            (
                "in_intensity_integration_time_available",
                "[0.003000 0.001000 0.721000]",
            ),
        ] {
            self.put(&format!("{base}/{name}"), value);
        }
    }

    pub fn zone(&self, index: u32, kind: &str, temp: &str) {
        self.put(&format!("class/thermal/thermal_zone{index}/type"), kind);
        self.put(&format!("class/thermal/thermal_zone{index}/temp"), temp);
    }

    pub fn telemetry(&self) {
        let trip = "sys/class/thermal/thermal_zone0/trip_point";
        let policy = "sys/devices/system/cpu/cpufreq/policy0";
        for (path, value) in [
            ("sys/class/thermal/thermal_zone0/type", "cpu-thermal"),
            ("sys/class/thermal/thermal_zone0/temp", "33391"),
            (
                "sys/class/thermal/thermal_zone0/opendot_temperatures",
                "30123 32100 33789 32456 31500 31222",
            ),
            (&format!("{trip}_0_type"), "passive"),
            (&format!("{trip}_0_temp"), "85000"),
            (&format!("{trip}_1_type"), "critical"),
            (&format!("{trip}_1_temp"), "105000"),
            ("sys/class/thermal/thermal_zone1/type", "ap-ntc1"),
            ("sys/class/thermal/cooling_device0/type", "cpufreq-cpu0"),
            ("sys/class/thermal/cooling_device0/cur_state", "0"),
            (&format!("{policy}/scaling_cur_freq"), "1100000"),
            (&format!("{policy}/scaling_min_freq"), "500000"),
            (&format!("{policy}/scaling_max_freq"), "2000000"),
            (&format!("{policy}/cpuinfo_min_freq"), "500000"),
            (&format!("{policy}/cpuinfo_max_freq"), "2000000"),
            (&format!("{policy}/scaling_governor"), "schedutil"),
            ("sys/class/net/wlan0/device/power/runtime_status", "active"),
            ("proc/loadavg", "0.07 1.23 12.00 1/83 412"),
            (
                "proc/meminfo",
                "MemTotal:         500000 kB\nMemFree:          200000 kB\nMemAvailable:     320000 kB",
            ),
            ("proc/uptime", "4321.98 17000.10"),
            (
                "proc/net/wireless",
                &wireless("wlan0: 0000   58.  -52.  -256"),
            ),
        ] {
            self.put(path, value);
        }
    }

    pub fn input(&self, index: u32, phys: &str, keys: &str, switches: &str) {
        let base = format!("class/input/event{index}");
        self.put(&format!("{base}/dev"), &format!("13:{}", 64 + index));
        self.put(&format!("{base}/device/name"), "gpio-keys");
        self.put(&format!("{base}/device/phys"), phys);
        for (name, value) in [
            ("bustype", "0019"),
            ("vendor", "0001"),
            ("product", "0001"),
            ("version", "0100"),
        ] {
            self.put(&format!("{base}/device/id/{name}"), value);
        }
        self.put(&format!("{base}/device/capabilities/key"), keys);
        self.put(&format!("{base}/device/capabilities/sw"), switches);
    }

    pub fn bench_input(&self, index: u32) {
        self.input(index, "gpio-keys/input0", BENCH_KEYS, "4000");
    }
}

impl Drop for Sysfs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn wireless(row: &str) -> String {
    format!(
        "Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE\n \
         face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22\n \
         {row}        0      0      0      0      0        0"
    )
}

pub struct Faulty {
    pub tree: Tree,
    pub path: &'static str,
    pub errno: i32,
}

impl Files for Faulty {
    fn read(&self, path: &str) -> io::Result<String> {
        if path.ends_with(self.path) {
            return Err(io::Error::from_raw_os_error(self.errno));
        }
        self.tree.read(path)
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        self.tree.list(path)
    }

    fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        self.tree.resolve(path)
    }
}

pub struct Swapping<'a> {
    pub sysfs: &'a Sysfs,
    pub trigger: &'static str,
    pub change: (&'static str, &'static str),
    pub done: Cell<bool>,
}

impl Files for Swapping<'_> {
    fn read(&self, path: &str) -> io::Result<String> {
        let text = self.sysfs.tree().read(path);
        if path.ends_with(self.trigger) && !self.done.replace(true) {
            self.sysfs.put(self.change.0, self.change.1);
        }
        text
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        self.sysfs.tree().list(path)
    }

    fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        self.sysfs.tree().resolve(path)
    }
}

pub struct SyntheticLeds<'a>(pub &'a Sysfs);

impl Leds for SyntheticLeds<'_> {
    fn state(&self, module: &str) -> io::Result<ModuleState> {
        ring::read_state(&self.0.tree(), module).map_err(|e| io::Error::other(e.to_string()))
    }

    fn write(&mut self, module: &str, change: Change) -> io::Result<()> {
        let path = format!("class/leds/{module}/{}", change.attribute());
        self.0.put(&path, &change.to_string());
        Ok(())
    }
}
