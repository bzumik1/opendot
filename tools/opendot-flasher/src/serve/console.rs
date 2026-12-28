use super::Server;
use super::browser::Launcher;
use super::signal;
use crate::cli::{StartTexts, start_texts};
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_secs(3);

pub fn link(server: &Server, code: &str) -> String {
    let language = server
        .language()
        .map_or_else(String::new, |language| format!("&lang={language}"));
    format!(
        "http://127.0.0.1:{}/#code={}{}",
        server.port(),
        code,
        language
    )
}

fn texts(server: &Server) -> &'static StartTexts {
    start_texts(server.language().as_deref())
}

pub fn present_code(
    server: &Server,
    launcher: &dyn Launcher,
    out: &mut dyn Write,
) -> io::Result<()> {
    let code = server.new_code();
    let url = link(server, &code);
    let texts = texts(server);
    match launcher.open(&url) {
        Ok(()) => writeln!(
            out,
            "{} http://127.0.0.1:{}. {}",
            texts.opened,
            server.port(),
            texts.not_opened
        ),
        Err(_) => print_link(texts, &url, out),
    }
}

fn print_link(texts: &StartTexts, url: &str, out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "{}", texts.open_link)?;
    writeln!(out, "{url}")?;
    writeln!(out, "{}", texts.new_link)
}

pub fn new_link(server: &Server, out: &mut dyn Write) -> io::Result<()> {
    let code = server.new_code();
    print_link(texts(server), &link(server, &code), out)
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
    writeln!(out, "{}", texts(server).keep_open)?;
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
        let waiting = server.stop_waiting_for_person();
        if count >= 2 {
            let _ = writeln!(out, "Stopping now.");
            let end = Instant::now() + SETTLE;
            while waiting && server.busy() && Instant::now() < end {
                thread::sleep(Duration::from_millis(20));
            }
            return Ok(if server.busy() {
                End::Forced
            } else {
                End::Idle
            });
        }
        if server.busy() {
            if !warned && !waiting {
                warned = true;
                let _ = writeln!(
                    out,
                    "A device step is running. The program ends when it is done. Press Ctrl-C again to stop now."
                );
            }
            continue;
        }
        return Ok(End::Idle);
    }
}
