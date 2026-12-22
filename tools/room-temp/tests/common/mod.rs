#![allow(dead_code)]

use opendot_room_temp::{
    Error, Result,
    files::{Files, Tree},
    sensors::{Reading, Sensor, Snapshot},
};
use std::{
    cell::Cell,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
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

    pub fn zone(&self, index: usize, kind: &str, millidegrees: i64) {
        self.put(&format!("class/thermal/thermal_zone{index}/type"), kind);
        self.put(
            &format!("class/thermal/thermal_zone{index}/temp"),
            &millidegrees.to_string(),
        );
    }

    pub fn ntc(&self, index: usize, millidegrees: i64) {
        self.zone(index + 3, &format!("ap-ntc{index}-thermal"), millidegrees);
    }

    pub fn board(&self, readings: [i64; 5]) {
        self.zone(0, "cpu-thermal", 45_000);
        for (index, millidegrees) in readings.into_iter().enumerate() {
            self.ntc(index, millidegrees);
        }
        self.put("class/hwmon/hwmon0/name", "mt8519");
        self.put("bus/iio/devices/iio:device0/name", "mt8519-auxadc");
    }

    pub fn remove(&self, path: &str) {
        let path = self.0.join(path);
        if path.is_dir() {
            fs::remove_dir_all(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }
}

impl Drop for Sysfs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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

pub fn reading(millidegrees: i32) -> Result<Reading> {
    Ok(Reading {
        device: "synthetic".into(),
        millidegrees,
    })
}

pub fn snapshot(values: [Option<i32>; 5]) -> Snapshot {
    Snapshot {
        sensors: values.map(|v| v.map(reading).unwrap_or(Err(Error::Absent("sensor")))),
        cpu: None,
    }
}

pub fn only(sensor: Sensor, millidegrees: i32) -> Snapshot {
    let mut values = [None; 5];
    values[sensor.index()] = Some(millidegrees);
    snapshot(values)
}

pub fn all(millidegrees: [i32; 5]) -> Snapshot {
    snapshot(millidegrees.map(Some))
}

pub fn snapshot_of(files: &Sysfs) -> Snapshot {
    Snapshot::take(&files.tree())
}
