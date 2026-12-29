use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

pub trait Launcher: Send + Sync {
    fn open(&self, url: &str) -> io::Result<()>;

    fn close(&self) {}
}

pub struct NoBrowser;

impl Launcher for NoBrowser {
    fn open(&self, _url: &str) -> io::Result<()> {
        Err(io::Error::other("the browser is not wanted"))
    }
}

#[derive(Default)]
pub struct SystemBrowser {
    opened: Mutex<Vec<Redirect>>,
}

#[derive(Clone)]
pub struct Redirect {
    dir: PathBuf,
    file: PathBuf,
}

fn escape(url: &str) -> String {
    url.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
}

pub fn write_redirect(parent: &Path, url: &str) -> io::Result<Redirect> {
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|_| io::Error::other("no random numbers"))?;
    let name: String = suffix.iter().map(|byte| format!("{byte:02x}")).collect();
    let dir = parent.join(format!("opendot-flasher-{name}"));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let file = dir.join("open.html");
    let page = format!(
        "<!DOCTYPE html><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><meta http-equiv=\"refresh\" content=\"0;url={0}\"><title>OpenDot flasher</title><a href=\"{0}\">Continue</a>",
        escape(url)
    );
    let mut handle = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)?;
    handle.write_all(page.as_bytes())?;
    Ok(Redirect { dir, file })
}

impl Redirect {
    pub fn path(&self) -> &Path {
        &self.file
    }

    pub fn remove(&self) {
        let _ = fs::remove_file(&self.file);
        let _ = fs::remove_dir(&self.dir);
    }
}

fn desktop() -> bool {
    cfg!(target_os = "macos")
        || std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

impl Launcher for SystemBrowser {
    fn open(&self, url: &str) -> io::Result<()> {
        if !desktop() {
            return Err(io::Error::other("no desktop session"));
        }
        let redirect = write_redirect(&std::env::temp_dir(), url)?;
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let started = Command::new(program)
            .arg(redirect.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match started {
            Ok(status) if status.success() => {
                if let Ok(mut opened) = self.opened.lock() {
                    opened.push(redirect.clone());
                }
                thread::spawn(move || {
                    thread::sleep(Duration::from_secs(60));
                    redirect.remove();
                });
                Ok(())
            }
            Ok(_) => {
                redirect.remove();
                Err(io::Error::other("the browser did not start"))
            }
            Err(error) => {
                redirect.remove();
                Err(error)
            }
        }
    }

    fn close(&self) {
        if let Ok(mut opened) = self.opened.lock() {
            for redirect in opened.drain(..) {
                redirect.remove();
            }
        }
    }
}
