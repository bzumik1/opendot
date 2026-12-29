use opendot_flasher::api::{
    Action, Backend, Go, Hardware, LinkKind, Outcome, Port, Screen, Stop, UsbPipe,
};
use opendot_flasher::core::switch::Switch;
use opendot_flasher::real::{self, View};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Counted(AtomicUsize);

impl Counted {
    fn access<T>(&self) -> Outcome<T> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(Stop::new("E_LINK", "nothing is connected"))
    }

    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl Hardware for Counted {
    fn serial(&self) -> Outcome<Box<dyn Port>> {
        self.access()
    }

    fn usb(&self) -> Outcome<Box<dyn UsbPipe>> {
        self.access()
    }

    fn seen(&self) -> Option<LinkKind> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }

    fn bl2(&self, _limit: Duration, _stop: &AtomicBool) -> Outcome<Box<dyn Port>> {
        self.access()
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("opendot-real-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn within(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < end, "{what} did not come");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn go(switch: &Switch, run: Go) {
    let rev = switch.snapshot().simple.map_or(0, |simple| simple.rev);
    switch.act(Action::Simple { rev, run }).unwrap();
}

#[test]
fn the_background_watch_leaves_the_hardware_alone_in_the_simple_flow() {
    let folder = Folder::new("watch");
    let hardware = Arc::new(Counted::default());
    let data = folder.0.join("data");
    let setup = real::simple_setup(
        folder.0.join("named").join("simple"),
        &data,
        hardware.clone(),
    );
    assert_eq!(setup.floor, data.join("floor"));
    assert!(setup.plan.release_keys.is_empty());
    let switch = Arc::new(Switch::open(setup, folder.0.join("session"), None).unwrap());
    real::watch_every(&switch, Duration::from_millis(1));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(switch.snapshot().simple.unwrap().screen, Screen::Check);
    assert_eq!(hardware.count(), 0);
    go(&switch, Go::Expert);
    let before = hardware.count();
    within("a look at the hardware", || hardware.count() > before);
    go(&switch, Go::Home);
    std::thread::sleep(Duration::from_millis(50));
    let after = hardware.count();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(hardware.count(), after);
}

#[test]
fn the_view_at_the_start_follows_the_folders_and_the_options() {
    let data = Folder::new("view");
    let view = |named: Option<PathBuf>, files| real::choose(named, &data.0, files).0;
    assert_eq!(view(None, false), View::Simple);
    assert_eq!(view(None, true), View::Expert);
    data.write("session/session.json", r#"{"position":0,"rollback":null}"#);
    assert_eq!(view(None, false), View::Simple);
    data.write("session/session.json", r#"{"position":3,"rollback":null}"#);
    assert_eq!(view(None, false), View::Expert);
    data.write("simple/simple.json", r#"{"written":true}"#);
    assert_eq!(view(None, false), View::Simple);
    data.write("simple/simple.json", "torn");
    assert_eq!(view(None, false), View::Simple);
    fs::remove_file(data.0.join("simple/simple.json")).unwrap();
    fs::create_dir(data.0.join("simple/simple.json")).unwrap();
    assert_eq!(view(None, false), View::Simple);
    fs::remove_dir(data.0.join("simple/simple.json")).unwrap();
    fs::remove_file(data.0.join("session/session.json")).unwrap();
    fs::create_dir(data.0.join("session/session.json")).unwrap();
    assert_eq!(view(None, false), View::Expert);
    fs::remove_dir(data.0.join("session/session.json")).unwrap();
    data.write("session/session.json", "torn");
    assert_eq!(view(None, false), View::Expert);
    data.write("simple/simple.json", r#"{"written":true}"#);
    let named = data.0.join("named");
    assert_eq!(view(Some(named.clone()), false), View::Simple);
    assert_eq!(view(Some(named.clone()), true), View::Expert);
    data.write("named/session.json", "{}");
    let (chosen, folders) = real::choose(Some(named.clone()), &data.0, false);
    assert_eq!((chosen, folders.expert), (View::Expert, named.clone()));
    data.write("named/simple.json", "{}");
    let (chosen, folders) = real::choose(Some(named.clone()), &data.0, false);
    assert_eq!((chosen, folders.simple), (View::Simple, named));
}
