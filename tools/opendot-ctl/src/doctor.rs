// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{Failure, Finding, Level, Outcome, args::Args, has_problem};
use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub const UDEV_FILE: &str = "/etc/udev/rules.d/70-opendot.rules";
pub const UDEV_RULES: &str = include_str!("70-opendot.rules");

const RULE_DIRS: [&str; 4] = [
    "etc/udev/rules.d",
    "run/udev/rules.d",
    "usr/lib/udev/rules.d",
    "lib/udev/rules.d",
];
const RULE_LIMIT: u64 = 4 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Macos,
    Windows,
    Other,
}

impl Os {
    pub fn current() -> Self {
        match env::consts::OS {
            "linux" => Os::Linux,
            "macos" => Os::Macos,
            "windows" => Os::Windows,
            _ => Os::Other,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Os::Linux => "linux",
            Os::Macos => "macos",
            Os::Windows => "windows",
            Os::Other => "other",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbId {
    pub vendor: u16,
    pub product: u16,
}

pub struct Known {
    pub id: UsbId,
    pub name: &'static str,
    pub meaning: &'static str,
}

pub const KNOWN: [Known; 4] = [
    Known {
        id: UsbId {
            vendor: 0x18d1,
            product: 0x4ee0,
        },
        name: "fastboot",
        meaning: "a fastboot device, which is how OpenDot's U-Boot in RAM shows up",
    },
    Known {
        id: UsbId {
            vendor: 0x0525,
            product: 0xa4a7,
        },
        name: "serial",
        meaning: "a Linux USB serial gadget, which is how the OpenDot flasher, an installed OpenDot and many other devices show up",
    },
    Known {
        id: UsbId {
            vendor: 0x1209,
            product: 0x0002,
        },
        name: "installer",
        meaning: "probably the OpenDot installer system; the numbers alone do not prove it",
    },
    Known {
        id: UsbId {
            vendor: 0x0e8d,
            product: 0x2000,
        },
        name: "bl2",
        meaning: "the MediaTek boot loader window, open for about 0.6 s at a cold power-on",
    },
];

pub trait Host {
    fn os(&self) -> Os;
    fn program(&self, name: &str) -> Option<PathBuf>;
    fn browser(&self) -> Option<PathBuf>;
    fn usb_devices(&self) -> Option<Vec<UsbId>>;
    fn serial_ports(&self) -> Option<Vec<String>>;
    fn udev_rules(&self) -> Option<Vec<String>>;
}

pub struct Computer;

impl Host for Computer {
    fn os(&self) -> Os {
        Os::current()
    }

    fn program(&self, name: &str) -> Option<PathBuf> {
        find_program(env::split_paths(&env::var_os("PATH")?), name)
    }

    fn browser(&self) -> Option<PathBuf> {
        let on_path = [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "microsoft-edge-stable",
            "brave-browser",
        ];
        let mac = [
            "/Applications/Google Chrome.app",
            "/Applications/Chromium.app",
            "/Applications/Microsoft Edge.app",
            "/Applications/Brave Browser.app",
        ];
        let windows = [
            ("ProgramFiles", "Google/Chrome/Application/chrome.exe"),
            ("ProgramFiles(x86)", "Google/Chrome/Application/chrome.exe"),
            ("LOCALAPPDATA", "Google/Chrome/Application/chrome.exe"),
            ("ProgramFiles(x86)", "Microsoft/Edge/Application/msedge.exe"),
            ("ProgramFiles", "Microsoft/Edge/Application/msedge.exe"),
        ];
        match self.os() {
            Os::Macos => mac.iter().map(PathBuf::from).find(|p| p.exists()),
            Os::Windows => windows
                .iter()
                .filter_map(|(base, rest)| Some(Path::new(&env::var_os(base)?).join(rest)))
                .find(|p| p.exists()),
            _ => on_path.iter().find_map(|name| self.program(name)),
        }
    }

    fn usb_devices(&self) -> Option<Vec<UsbId>> {
        (self.os() == Os::Linux)
            .then(|| linux_usb(Path::new("/")).ok())
            .flatten()
    }

    fn serial_ports(&self) -> Option<Vec<String>> {
        let prefixes: &[&str] = match self.os() {
            Os::Linux => &["ttyACM"],
            Os::Macos => &["cu.usbmodem"],
            _ => return None,
        };
        let mut found: Vec<_> = fs::read_dir("/dev")
            .ok()?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|name| prefixes.iter().any(|p| name.starts_with(p)))
            .map(|name| format!("/dev/{name}"))
            .collect();
        found.sort();
        Some(found)
    }

    fn udev_rules(&self) -> Option<Vec<String>> {
        (self.os() == Os::Linux).then(|| linux_rules(Path::new("/")))
    }
}

pub fn find_program(dirs: impl Iterator<Item = PathBuf>, name: &str) -> Option<PathBuf> {
    let name = format!("{name}{}", env::consts::EXE_SUFFIX);
    dirs.filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&name))
        .find(|path| is_program(path))
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

pub fn linux_usb(root: &Path) -> io::Result<Vec<UsbId>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root.join("sys/bus/usb/devices"))? {
        let dir = entry?.path();
        let id = |name| {
            let text = fs::read_to_string(dir.join(name)).ok()?;
            u16::from_str_radix(text.trim(), 16).ok()
        };
        if let (Some(vendor), Some(product)) = (id("idVendor"), id("idProduct")) {
            found.push(UsbId { vendor, product });
        }
    }
    Ok(found)
}

pub fn linux_rules(root: &Path) -> Vec<String> {
    RULE_DIRS
        .iter()
        .filter_map(|dir| fs::read_dir(root.join(dir)).ok())
        .flatten()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            path.extension()
                .is_some_and(|e| e == "rules")
                .then_some(())?;
            let bytes = crate::read_limited(fs::File::open(path).ok()?, RULE_LIMIT).ok()?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        })
        .collect()
}

pub fn rule_names(rules: &[String], id: UsbId) -> bool {
    let vendor = format!("\"{:04x}\"", id.vendor);
    let product = format!("\"{:04x}\"", id.product);
    rules.iter().any(|text| {
        text.replace("\\\n", " ")
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .any(|line| {
                let line = line.to_ascii_lowercase();
                let matches = |key: &str, value: &str| {
                    line.split(',').any(|part| {
                        let part = part.trim();
                        part.contains(key) && part.contains("==") && part.ends_with(value)
                    })
                };
                matches("idvendor", &vendor)
                    && (matches("idproduct", &product) || !line.contains("idproduct"))
            })
    })
}

fn fastboot_hint(os: Os) -> &'static str {
    match os {
        Os::Linux => {
            "Debian and Ubuntu: sudo apt install fastboot\nFedora: sudo dnf install android-tools\nArch: sudo pacman -S android-tools"
        }
        Os::Macos => "Homebrew: brew install --cask android-platform-tools",
        Os::Windows => {
            "winget install Google.PlatformTools\nthen open a new terminal, so that PATH is read again"
        }
        Os::Other => "Install Google's Android SDK Platform Tools and add them to PATH",
    }
}

pub fn examine(host: &dyn Host) -> Vec<Finding> {
    let os = host.os();
    let mut out = vec![match host.program("fastboot") {
        Some(path) => Finding::new(
            Level::Ok,
            "fastboot",
            format!("fastboot is installed: {}", path.display()),
        ),
        None => Finding::new(
            Level::Problem,
            "fastboot",
            "fastboot is missing; the one USB session needs it",
        )
        .fix(fastboot_hint(os)),
    }];
    out.push(match host.program("ssh") {
        Some(path) => Finding::new(
            Level::Ok,
            "ssh",
            format!("ssh is installed: {}", path.display()),
        ),
        None => Finding::new(
            Level::Warning,
            "ssh",
            "ssh is missing; status --ssh and the Wi-Fi updates need an SSH client",
        )
        .fix("Install the OpenSSH client of your system"),
    });
    out.push(match host.browser() {
        Some(path) => Finding::new(
            Level::Ok,
            "browser",
            format!("a Chromium browser is installed: {}", path.display()),
        ),
        None => Finding::new(
            Level::Warning,
            "browser",
            "no Chromium browser found; only the web flasher needs one",
        )
        .fix("Install Chrome, Chromium or Edge. Firefox and Safari have no WebUSB"),
    });
    if let Some(rules) = host.udev_rules() {
        out.push(udev(&rules));
    }
    if os == Os::Linux && host.program("ModemManager").is_some() {
        out.push(Finding::new(
            Level::Info,
            "modem-manager",
            "ModemManager is installed and probes new serial ports; the rules below tell it to leave the Echo alone",
        ));
    }
    if os == Os::Windows {
        out.push(
            Finding::new(
                Level::Info,
                "winusb",
                "Windows needs the WinUSB driver for the fastboot device; the serial port works without an extra driver",
            )
            .fix("Device Manager shows an unknown device in fastboot mode: bind WinUSB to 18d1:4ee0 only"),
        );
    }
    out.push(usb(host.usb_devices(), os));
    if let Some(ports) = host.serial_ports()
        && !ports.is_empty()
    {
        out.push(Finding::new(
            Level::Info,
            "serial-ports",
            format!("USB serial ports: {}", ports.join(", ")),
        ));
    }
    out
}

fn udev(rules: &[String]) -> Finding {
    let missing: Vec<_> = KNOWN
        .iter()
        .filter(|k| !rule_names(rules, k.id))
        .map(|k| format!("{:04x}:{:04x}", k.id.vendor, k.id.product))
        .collect();
    if missing.is_empty() {
        return Finding::new(
            Level::Ok,
            "udev",
            "udev rules name all USB devices that these programs use",
        );
    }
    Finding::new(
        Level::Warning,
        "udev",
        format!(
            "no udev rule names {}; without one only root can open the device",
            missing.join(", ")
        ),
    )
    .fix(format!(
        "opendot-ctl doctor --udev-rules | sudo tee {UDEV_FILE}\nsudo udevadm control --reload\nthen plug the cable in again"
    ))
}

fn usb_hint(os: Os) -> String {
    let pairs: Vec<_> = KNOWN
        .iter()
        .filter(|k| k.name != "bl2")
        .map(|k| {
            let UsbId { vendor, product } = k.id;
            match os {
                Os::Macos => format!(
                    "idVendor {vendor} with idProduct {product} ({vendor:04x}:{product:04x})"
                ),
                Os::Windows => format!("VID_{vendor:04X}&PID_{product:04X}"),
                _ => format!("{vendor:04x}:{product:04x}"),
            }
        })
        .collect();
    let place = match os {
        Os::Macos => "in: ioreg -p IOService -r -c IOUSBHostDevice -l",
        Os::Windows => "in Device Manager",
        _ => "in the output of lsusb",
    };
    format!("Look for {} {place}", pairs.join(" or "))
}

fn usb(devices: Option<Vec<UsbId>>, os: Os) -> Finding {
    let Some(devices) = devices else {
        return Finding::new(
            Level::Info,
            "usb",
            "this tool cannot list USB devices on this system",
        )
        .fix(usb_hint(os));
    };
    let seen: Vec<_> = KNOWN
        .iter()
        .filter(|k| devices.contains(&k.id))
        .map(|k| format!("{:04x}:{:04x} is {}", k.id.vendor, k.id.product, k.meaning))
        .collect();
    if seen.is_empty() {
        return Finding::new(
            Level::Info,
            "usb",
            "no Echo in a service mode is connected; that is normal before the USB session",
        );
    }
    Finding::new(Level::Ok, "usb", seen.join("; "))
}

pub(crate) fn command(mut args: Args, host: &dyn Host) -> Result<Outcome, Failure> {
    let rules_only = args.flag(&["--udev-rules"]);
    args.finish()?;
    if rules_only {
        return Ok(Outcome {
            ok: true,
            json: json!({ "file": UDEV_FILE, "rules": UDEV_RULES }),
            human: UDEV_RULES.to_owned(),
        });
    }
    let findings = examine(host);
    let ok = !has_problem(&findings);
    let mut human = String::from("OpenDot host check\n\n");
    for finding in &findings {
        human += &finding.line();
    }
    human += if ok {
        "\nThis computer has the tools for the USB session.\n"
    } else {
        "\nFix the problems above, then run this command again.\n"
    };
    human += "This says nothing about the Echo. No supported installation exists yet:\nread docs/getting-started.md first.\n";
    Ok(Outcome {
        ok,
        json: json!({
            "os": host.os().name(),
            "findings": findings.iter().map(Finding::json).collect::<Vec<_>>(),
            "udev": if host.os() == Os::Linux {
                json!({ "file": UDEV_FILE, "rules": UDEV_RULES })
            } else {
                Value::Null
            },
        }),
        human,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        os: Os,
        programs: Vec<&'static str>,
        usb: Option<Vec<UsbId>>,
        rules: Option<Vec<String>>,
    }

    impl Host for Fake {
        fn os(&self) -> Os {
            self.os
        }
        fn program(&self, name: &str) -> Option<PathBuf> {
            self.programs
                .contains(&name)
                .then(|| PathBuf::from("/bin").join(name))
        }
        fn browser(&self) -> Option<PathBuf> {
            self.program("chromium")
        }
        fn usb_devices(&self) -> Option<Vec<UsbId>> {
            self.usb.clone()
        }
        fn serial_ports(&self) -> Option<Vec<String>> {
            None
        }
        fn udev_rules(&self) -> Option<Vec<String>> {
            self.rules.clone()
        }
    }

    fn level(findings: &[Finding], id: &str) -> Option<Level> {
        findings.iter().find(|f| f.id == id).map(|f| f.level)
    }

    #[test]
    fn a_complete_linux_host_passes() {
        let found = examine(&Fake {
            os: Os::Linux,
            programs: vec!["fastboot", "ssh", "chromium", "ModemManager"],
            usb: Some(vec![KNOWN[0].id]),
            rules: Some(vec![UDEV_RULES.into()]),
        });
        for id in ["fastboot", "ssh", "browser", "udev", "usb"] {
            assert_eq!(level(&found, id), Some(Level::Ok), "{id}");
        }
        assert_eq!(level(&found, "modem-manager"), Some(Level::Info));
        assert!(!has_problem(&found));
    }

    #[test]
    fn an_empty_host_gets_hints_for_its_system() {
        for (os, hint) in [
            (Os::Linux, "apt install fastboot"),
            (Os::Macos, "brew"),
            (Os::Windows, "winget"),
            (Os::Other, "PATH"),
        ] {
            let found = examine(&Fake {
                os,
                programs: vec![],
                usb: None,
                rules: (os == Os::Linux).then(Vec::new),
            });
            assert!(has_problem(&found));
            assert!(found[0].fix.as_ref().unwrap().contains(hint));
            assert_eq!(level(&found, "udev").is_some(), os == Os::Linux);
            assert_eq!(level(&found, "winusb").is_some(), os == Os::Windows);
            assert_eq!(level(&found, "usb"), Some(Level::Info));
        }
    }

    #[test]
    fn a_rule_counts_only_for_its_device() {
        let rules = |text: &str| vec![text.to_owned()];
        let fastboot = KNOWN[0].id;
        for (text, expected) in [
            (
                r#"ATTR{idVendor}=="18d1", ATTR{idProduct}=="4ee0", TAG+="uaccess""#,
                true,
            ),
            (r#"ATTR{idVendor}=="18D1", ATTR{idProduct}=="4EE0""#, true),
            (r#"ATTR{idVendor}=="18d1", TAG+="uaccess""#, true),
            (
                "ATTR{idVendor}==\"18d1\", \\\n ATTR{idProduct}==\"4ee0\"",
                true,
            ),
            (r#"ATTR{idVendor}=="18d1", ATTR{idProduct}=="4ee7""#, false),
            (r#"ATTR{idVendor}!="18d1", GOTO="end""#, false),
            (
                r##"# ATTR{idVendor}=="18d1", ATTR{idProduct}=="4ee0""##,
                false,
            ),
        ] {
            assert_eq!(rule_names(&rules(text), fastboot), expected, "{text}");
        }
    }

    #[test]
    fn the_printed_rules_cover_every_known_device() {
        for known in &KNOWN {
            assert!(rule_names(&[UDEV_RULES.into()], known.id), "{}", known.name);
        }
        assert!(UDEV_RULES.lines().all(|l| l.contains("uaccess")));
    }

    #[test]
    fn the_rules_of_an_older_version_get_a_warning_with_the_missing_numbers() {
        let all = udev(&[UDEV_RULES.into()]);
        assert_eq!(all.level, Level::Ok);
        for known in &KNOWN {
            let id = format!("{:04x}:{:04x}", known.id.vendor, known.id.product);
            let product = format!("\"{:04x}\"", known.id.product);
            let older: Vec<_> = UDEV_RULES
                .lines()
                .filter(|line| !line.contains(&product))
                .collect();
            let found = udev(&[older.join("\n")]);
            assert_eq!(found.level, Level::Warning);
            assert_eq!(
                found.message,
                format!("no udev rule names {id}; without one only root can open the device")
            );
            assert!(found.fix.unwrap().contains("doctor --udev-rules"));
        }
    }

    #[test]
    fn the_known_devices_and_the_hints_follow_the_plan() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../web-flasher/shared/plan.json"
        );
        let plan: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let id = |place: &str, vendor: &str, product: &str| {
            let number = |name: &str| {
                let value = plan.pointer(&format!("{place}/{name}")).unwrap();
                u16::try_from(value.as_u64().unwrap()).unwrap()
            };
            UsbId {
                vendor: number(vendor),
                product: number(product),
            }
        };
        let planned = [
            id("/device/fastboot", "vendor", "product"),
            id("/device/serial", "vendor", "product"),
            id("/usb/installer", "vendorId", "productId"),
        ];
        let known: Vec<_> = KNOWN.iter().map(|k| k.id).collect();
        assert_eq!(known[..3], planned);
        assert_eq!(KNOWN[3].name, "bl2");
        for os in [Os::Linux, Os::Macos, Os::Windows] {
            let hint = usb(None, os).fix.unwrap().to_lowercase();
            for id in planned {
                let text = match os {
                    Os::Windows => format!("vid_{:04x}&pid_{:04x}", id.vendor, id.product),
                    _ => format!("{:04x}:{:04x}", id.vendor, id.product),
                };
                assert!(hint.contains(&text), "{hint}");
                let decimal = format!("idvendor {} with idproduct {} (", id.vendor, id.product);
                assert_eq!(hint.contains(&decimal), os == Os::Macos, "{hint}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn reads_a_linux_tree() {
        use std::os::unix::fs::PermissionsExt;
        let root = env::temp_dir().join(format!("opendot-ctl-doctor-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let device = root.join("sys/bus/usb/devices/1-1");
        fs::create_dir_all(&device).unwrap();
        fs::create_dir_all(root.join("sys/bus/usb/devices/1-1:1.0")).unwrap();
        fs::write(device.join("idVendor"), "18d1\n").unwrap();
        fs::write(device.join("idProduct"), "4ee0\n").unwrap();
        assert_eq!(linux_usb(&root).unwrap(), [KNOWN[0].id]);

        let rules = root.join("etc/udev/rules.d");
        fs::create_dir_all(&rules).unwrap();
        fs::write(rules.join("70-opendot.rules"), UDEV_RULES).unwrap();
        fs::write(rules.join("notes.txt"), "nothing").unwrap();
        assert_eq!(linux_rules(&root), [UDEV_RULES]);

        let tool = root.join("fastboot");
        fs::write(&tool, "").unwrap();
        let find = || find_program([root.clone()].into_iter(), "fastboot");
        assert_eq!(find(), None);
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find(), Some(tool));
        fs::remove_dir_all(&root).unwrap();
    }
}
