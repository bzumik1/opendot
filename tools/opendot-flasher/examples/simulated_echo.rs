#[path = "../tests/common/mod.rs"]
mod common;

use common::{Hw, Mock, MockPipe, Wire};
use opendot_flasher::api::{Hardware, Outcome, Port, Stop, UsbPipe};
use opendot_flasher::core::engine::Engine;
use opendot_flasher::core::od1::Tuning;
use opendot_flasher::core::plan::Plan;
use opendot_flasher::serve::assets::{Asset, Assets};
use opendot_flasher::serve::{Config, Limits, Server, Wifi, console};
use std::borrow::Cow;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Simulated(Hw);

impl Hardware for Simulated {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        self.0.serial()
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        let mut mock = Mock::new();
        mock.dry = fs::read_to_string(self.0.base.join("dry"))
            .unwrap_or_default()
            .trim()
            .to_owned();
        Ok(Box::new(MockPipe(Arc::new(Mutex::new(mock)))))
    }
}

struct SimulatedWifi;

impl Wifi for SimulatedWifi {
    fn provision(
        &self,
        ssid: &str,
        _password: &str,
        on_state: &mut dyn FnMut(&str),
    ) -> Outcome<()> {
        on_state("device:OpenDot test");
        on_state("authorized");
        on_state("provisioning");
        if ssid == "broken" {
            return Err(Stop::new("E_WIFI", "The Echo could not join this Wi-Fi."));
        }
        on_state("provisioned");
        Ok(())
    }
}

fn collect(base: &Path, dir: &Path, list: &mut Vec<Asset>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(base, &path, list);
            continue;
        }
        list.push(Asset {
            path: path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            bytes: Cow::Owned(fs::read(&path).unwrap()),
            content_type: match path.extension().and_then(|end| end.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("js") => "text/javascript; charset=utf-8",
                Some("css") => "text/css; charset=utf-8",
                Some("svg") => "image/svg+xml",
                _ => "application/octet-stream",
            },
        });
    }
}

fn main() {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [base, page, session, second @ ..] = args.as_slice() else {
        panic!("simulated_echo DEVICE_DIR PAGE_DIR SESSION_DIR [SECOND_DIR]");
    };
    let plan = Plan::parse(&fs::read_to_string(base.join("plan.json")).unwrap()).unwrap();
    let hardware = Simulated(Hw {
        base: base.clone(),
        wire: Arc::new(Mutex::new(Wire::default())),
        usb: Mutex::new(Arc::new(Mutex::new(Mock::new()))),
    });
    let engine = Engine::open(
        session.clone(),
        second.first().cloned(),
        Arc::new(hardware),
        Arc::new(plan),
        Tuning {
            root: base.join("root").to_string_lossy().into_owned(),
            idle: Duration::from_secs(15),
            poll: Duration::from_millis(50),
            ..Tuning::default()
        },
    )
    .unwrap();
    let mut files = Vec::new();
    collect(page, page, &mut files);
    let mut server = Server::start(Config {
        port: 0,
        backend: Arc::new(engine),
        assets: Assets::new(files),
        wifi: Some(Arc::new(SimulatedWifi)),
        limits: Limits::default(),
    })
    .unwrap();
    let mut lines = io::stdin().lock().lines();
    loop {
        println!("{}", console::link(&server, &server.new_code()));
        io::stdout().flush().unwrap();
        if !matches!(lines.next(), Some(Ok(_))) {
            break;
        }
    }
    server.stop();
}
