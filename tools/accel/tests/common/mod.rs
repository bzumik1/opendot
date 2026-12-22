#![allow(dead_code)]

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

static NEXT: AtomicU32 = AtomicU32::new(0);

pub struct Sys {
    pub root: PathBuf,
}

pub struct Spec {
    pub raw: [&'static str; 3],
    pub scale: [&'static str; 3],
    pub scale_available: &'static str,
    pub frequency: &'static str,
    pub frequency_available: &'static str,
    pub matrix: &'static str,
}

impl Default for Spec {
    fn default() -> Self {
        Spec {
            raw: ["0", "0", "1000"],
            scale: ["0.009806"; 3],
            scale_available: "0.009806 0.019613 0.039226 0.117679",
            frequency: "1",
            frequency_available: "1 10 25 50 100 200 400",
            matrix: "1, 0, 0; 0, 1, 0; 0, 0, 1",
        }
    }
}

impl Sys {
    pub fn new() -> Sys {
        let root = std::env::temp_dir().join(format!(
            "opendot-accel-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sys")).unwrap();
        fs::create_dir_all(root.join("dev")).unwrap();
        Sys { root }
    }

    pub fn sys(&self) -> PathBuf {
        self.root.join("sys")
    }

    pub fn put(&self, relative: &str, text: &str) {
        let path = self.sys().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{text}\n")).unwrap();
    }

    pub fn get(&self, relative: &str) -> String {
        fs::read_to_string(self.sys().join(relative))
            .unwrap()
            .trim_end()
            .to_string()
    }

    pub fn iio(&self, number: u32, name: &str) -> String {
        let device = format!("iio:device{number}");
        self.put(&format!("bus/iio/devices/{device}/name"), name);
        device
    }

    pub fn sensor(&self, number: u32, name: &str, spec: &Spec) -> String {
        let device = self.iio(number, name);
        let base = format!("bus/iio/devices/{device}");
        for (i, axis) in ["x", "y", "z"].into_iter().enumerate() {
            self.put(&format!("{base}/in_accel_{axis}_raw"), spec.raw[i]);
            self.put(&format!("{base}/in_accel_{axis}_scale"), spec.scale[i]);
        }
        self.put(
            &format!("{base}/in_accel_scale_available"),
            spec.scale_available,
        );
        self.put(&format!("{base}/sampling_frequency"), spec.frequency);
        self.put(
            &format!("{base}/sampling_frequency_available"),
            spec.frequency_available,
        );
        self.put(&format!("{base}/mount_matrix"), spec.matrix);
        device
    }

    pub fn taps(&self, device: &str, single: Option<&str>, double: Option<&str>) {
        let base = format!("bus/iio/devices/{device}/events");
        if let Some(v) = single {
            self.put(&format!("{base}/in_accel_gesture_singletap_en"), v);
        }
        if let Some(v) = double {
            self.put(&format!("{base}/in_accel_gesture_doubletap_en"), v);
        }
    }

    pub fn client(&self, address: &str, name: &str, bound: bool) {
        let base = format!("bus/i2c/devices/{address}");
        self.put(&format!("{base}/name"), name);
        if bound {
            let drivers = self.sys().join("bus/i2c/drivers/some-driver");
            fs::create_dir_all(&drivers).unwrap();
            std::os::unix::fs::symlink(&drivers, self.sys().join(&base).join("driver")).unwrap();
        }
    }
}

impl Drop for Sys {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
