#![allow(dead_code)]

#[path = "../server/mod.rs"]
pub mod server;

use opendot_flasher::api::Backend;
use opendot_flasher::demo::Demo;
use opendot_flasher::serve::{Config, Limits, Server};
use serde_json::{Value, json};
use server::{Client, Fixture, Got, Mock, assets, next, paged, say};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(150);
pub const KEPT: [&str; 7] = [
    "boot_a", "boot_b", "system_a", "system_b", "cache", "uboot_a", "uboot_b",
];

pub struct Way {
    pub demo: Arc<Demo>,
    fixture: Fixture,
    client: Client,
    pub snapshot: Value,
    id: u64,
    waiting: Option<(u64, String)>,
    clicked: Option<u64>,
    bar: (u64, u64),
    pub stops: Vec<(String, String)>,
    pub errors: Vec<(String, String)>,
}

impl Way {
    pub fn open(fault: &str) -> Way {
        let demo = Arc::new(Demo::open(&std::env::temp_dir(), Duration::ZERO).unwrap());
        let backend: Arc<dyn Backend> = demo.clone();
        let server = Server::start(Config {
            port: 0,
            backend,
            assets: assets(),
            wifi: None,
            limits: Limits {
                snapshot_gap: Duration::from_millis(5),
                ..Limits::default()
            },
        })
        .unwrap();
        let fixture = Fixture {
            server,
            mock: Mock::new(),
        };
        let (client, _, _) = paged(&fixture);
        let mut way = Way {
            demo,
            fixture,
            client,
            snapshot: Value::Null,
            id: 0,
            waiting: None,
            clicked: None,
            bar: (0, 0),
            stops: Vec::new(),
            errors: Vec::new(),
        };
        way.send(json!({"type": "demo", "play":
            {"do": "restart", "scenario": "ready", "fault": fault, "speed": 60}}));
        way.until("the new demo", |way| {
            way.waiting.is_none()
                && way.simple()["screen"] == "check"
                && way.snapshot["demo"]["fault"] == fault
                && way.simple()["release"]["state"] == "ready"
        });
        way
    }

    pub fn simple(&self) -> &Value {
        &self.snapshot["simple"]
    }

    pub fn screen(&self) -> &str {
        self.simple()["screen"].as_str().unwrap_or("")
    }

    pub fn send(&mut self, action: Value) {
        self.id += 1;
        let what = action["do"]["go"]
            .as_str()
            .or(action["type"].as_str())
            .unwrap_or("")
            .to_owned();
        say(
            &mut self.client,
            json!({"type": "act", "id": self.id, "action": action}),
        );
        self.waiting = Some((self.id, what));
    }

    pub fn go(&mut self, mut run: Value) {
        run["go"] = run["do"].take();
        run.as_object_mut().unwrap().remove("do");
        let rev = self.simple()["rev"].clone();
        self.send(json!({"type": "simple", "rev": rev, "do": run}));
    }

    fn receive(&mut self) {
        let Got::Json(message) = next(&mut self.client, Duration::from_millis(100)) else {
            return;
        };
        if message["type"] == "snapshot" {
            self.snapshot = message["snapshot"].clone();
            self.watch_bar();
        } else if message["type"] == "result"
            && let Some((id, what)) = &self.waiting
            && message["id"] == *id
        {
            if let Some(code) = message["error"]["code"].as_str() {
                self.errors.push((what.clone(), code.to_owned()));
            }
            self.waiting = None;
        }
    }

    fn watch_bar(&mut self) {
        let simple = &self.snapshot["simple"];
        let Some(overall) = simple["work"]["overall"].as_u64() else {
            return;
        };
        let stage = simple["stage"].as_u64().unwrap();
        if self.bar.0 == stage {
            assert!(
                overall >= self.bar.1,
                "the bar went back from {} to {overall} in stage {stage}",
                self.bar.1
            );
        }
        self.bar = (stage, overall);
    }

    pub fn until(&mut self, what: &str, mut done: impl FnMut(&Way) -> bool) {
        let end = Instant::now() + LIMIT;
        while !done(self) {
            assert!(
                Instant::now() < end,
                "{what} did not come: {}, stops {:?}, errors {:?}",
                self.snapshot["simple"],
                self.stops,
                self.errors
            );
            self.receive();
            self.click();
        }
    }

    pub fn wait_only(&mut self, what: &str, mut done: impl FnMut(&Way) -> bool) {
        let end = Instant::now() + LIMIT;
        while !done(self) {
            assert!(
                Instant::now() < end,
                "{what} did not come: {}",
                self.snapshot
            );
            self.receive();
        }
    }

    fn click(&mut self) {
        let simple = &self.snapshot["simple"];
        if simple["screen"] == "plug"
            && simple["plug"]["phase"] == "unplug"
            && self.clicked != simple["rev"].as_u64()
        {
            self.clicked = simple["rev"].as_u64();
            let rev = simple["rev"].clone();
            let pending = self.waiting.clone();
            self.send(json!({"type": "simple", "rev": rev, "do": {"go": "unplugged"}}));
            let click = self.id;
            let before = self.errors.len();
            let end = Instant::now() + LIMIT;
            while self.waiting.as_ref().is_some_and(|(id, _)| *id == click) {
                assert!(Instant::now() < end, "the click was not answered");
                self.receive();
            }
            assert_eq!(self.errors.len(), before, "{:?}", self.errors);
            self.waiting = pending;
        }
    }

    pub fn settle(&mut self) {
        self.until("the answer", |way| {
            way.waiting.is_none() && !matches!(way.screen(), "plug" | "working")
        });
    }

    pub fn step(&mut self) {
        match self.screen() {
            "check" => self.go(json!({"do": "check",
                "confirm": ["unit", "cable", "only", "power", "stay", "loss"]})),
            "backup" => self.go(json!({"do": "backup"})),
            "second" => self.go(json!({"do": "second", "disk": "demo"})),
            "install" => self.go(json!({"do": "install",
                "ssid": "Demo Network", "password": "a long passphrase"})),
            "stopped" => {
                let problem = self.simple()["problem"].clone();
                let kind = problem["kind"].as_str().unwrap().to_owned();
                let code = problem["code"].as_str().unwrap().to_owned();
                self.stops.push((kind.clone(), code));
                match kind.as_str() {
                    "retry" => self.go(json!({"do": "retry"})),
                    "plug" => self.go(json!({"do": "unplugged", "sure": true})),
                    _ => panic!("no way on: {}", self.simple()),
                }
            }
            other => panic!("no step on screen {other}: {}", self.simple()),
        }
    }

    pub fn finish(&mut self) {
        for _ in 0..40 {
            self.settle();
            if matches!(self.screen(), "done" | "restored") {
                return;
            }
            self.step();
        }
        panic!("no end: {} {:?}", self.simple(), self.errors);
    }

    pub fn until_stopped(&mut self) {
        for _ in 0..12 {
            self.settle();
            if self.screen() == "stopped" {
                return;
            }
            self.step();
        }
        panic!("no stop: {}", self.simple());
    }

    pub fn back(&mut self) {
        assert_eq!(self.simple()["canRestore"], true, "{}", self.simple());
        self.go(json!({"do": "restore-ask"}));
        self.settle();
        assert_eq!(self.screen(), "restore");
        self.stops.clear();
        self.bar = (0, 0);
        self.go(json!({"do": "restore", "sure": true}));
        self.finish();
        assert_eq!(self.screen(), "restored");
        self.is_factory();
    }

    pub fn is_factory(&self) {
        let echo = self.demo.echo();
        for name in KEPT {
            assert!(
                echo.volume(name).as_ref() == echo.samples().volumes.get(name),
                "{name} differs from the factory"
            );
        }
        assert!(echo.settings().is_empty(), "settings are left");
    }

    pub fn close(self) {
        let dir = self.demo.dir().to_path_buf();
        let Way {
            demo,
            mut fixture,
            client,
            ..
        } = self;
        drop(client);
        demo.close();
        fixture.server.stop();
        assert!(!dir.exists(), "the folder is left");
    }
}
