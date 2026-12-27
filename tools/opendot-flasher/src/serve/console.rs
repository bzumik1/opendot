use super::Server;
use super::browser::Launcher;
use super::signal;
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

pub fn link(server: &Server, code: &str) -> String {
    format!("http://127.0.0.1:{}/#code={}", server.port(), code)
}

pub fn present_code(
    server: &Server,
    launcher: &dyn Launcher,
    out: &mut dyn Write,
) -> io::Result<()> {
    let code = server.new_code();
    let url = link(server, &code);
    match launcher.open(&url) {
        Ok(()) => writeln!(
            out,
            "The page is open in your browser at http://127.0.0.1:{}. If it is not, press Enter to see a link.",
            server.port()
        ),
        Err(_) => print_link(&url, out),
    }
}

fn print_link(url: &str, out: &mut dyn Write) -> io::Result<()> {
    writeln!(
        out,
        "Open this link in your browser. It works once and for one minute:"
    )?;
    writeln!(out, "{url}")?;
    writeln!(out, "Press Enter for a new link.")
}

pub fn new_link(server: &Server, out: &mut dyn Write) -> io::Result<()> {
    let code = server.new_code();
    print_link(&link(server, &code), out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Idle,
    Forced,
}

pub fn enter_keys() -> Receiver<()> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let stdin = io::stdin();
        let mut line = String::new();
        while let Ok(count) = stdin.lock().read_line(&mut line) {
            if count == 0 || tx.send(()).is_err() {
                break;
            }
            line.clear();
        }
    });
    rx
}

pub fn run(
    server: &Server,
    launcher: &dyn Launcher,
    enter: &Receiver<()>,
    out: &mut dyn Write,
) -> io::Result<End> {
    signal::install();
    if signal::count() > 0 {
        return Ok(End::Idle);
    }
    present_code(server, launcher, out)?;
    writeln!(out, "Keep this window open. Press Ctrl-C to end.")?;
    let mut warned = false;
    loop {
        match enter.recv_timeout(Duration::from_millis(200)) {
            Ok(()) => new_link(server, out)?,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                thread::sleep(Duration::from_millis(200));
            }
        }
        let count = signal::count();
        if count == 0 {
            continue;
        }
        if count >= 2 {
            let _ = writeln!(out, "Stopping now.");
            return Ok(if server.busy() {
                End::Forced
            } else {
                End::Idle
            });
        }
        if server.busy() {
            if !warned {
                warned = true;
                writeln!(
                    out,
                    "A device step is running. The program ends when it is done. Press Ctrl-C again to stop now."
                )?;
            }
            continue;
        }
        return Ok(End::Idle);
    }
}
