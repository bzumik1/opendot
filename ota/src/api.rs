use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use bootctl::identity::hex;

use crate::link::read_line;
use crate::service::{Denied, DeviceStatus, LoaderStatus, Progress, Service};

const CLIENTS: usize = 16;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn optional(text: Option<&str>) -> String {
    text.map_or_else(|| "null".to_owned(), quoted)
}

fn list(items: &[String]) -> String {
    let items: Vec<String> = items.iter().map(|i| quoted(i)).collect();
    format!("[{}]", items.join(","))
}

fn loader_json(s: &LoaderStatus) -> String {
    let job = s.job.as_ref().map_or_else(
        || "null".to_owned(),
        |j| {
            format!(
                "{{\"request\":{},\"version\":{},\"trial\":{}}}",
                quoted(&j.request),
                quoted(&j.version),
                j.sent.is_some()
            )
        },
    );
    let last = s.last.as_ref().map_or_else(
        || "null".to_owned(),
        |l| {
            format!(
                "{{\"request\":{},\"version\":{},\"error\":{}}}",
                quoted(&l.request),
                quoted(&l.version),
                optional(l.error.as_deref())
            )
        },
    );
    let slot = s.slot.map(String::from);
    format!(
        "{{\"running\":{},\"slot\":{},\"state\":{},\"offer\":{},\"versions\":{},\"blocked\":{},\"job\":{job},\"last\":{last},\"note\":{}}}",
        optional(s.running.as_deref()),
        optional(slot.as_deref()),
        optional(s.state.as_deref()),
        optional(s.offer.as_deref()),
        list(&s.versions),
        list(&s.blocked),
        optional(s.note.as_deref()),
    )
}

fn device_json(d: &DeviceStatus) -> String {
    let running = d.seen.map_or_else(
        || "null".to_owned(),
        |s| {
            let boot = s.running.boot();
            format!(
                "{{\"version\":{},\"fit_sha256\":\"{}\",\"slot\":\"{}\",\"reason\":\"{}\",\"committed\":{},\"undecided\":{}}}",
                optional(d.running.as_deref()),
                hex(&s.running.build().fit_sha256),
                boot.slot,
                boot.reason.name(),
                s.committed,
                s.undecided
            )
        },
    );
    let job = d.job.as_ref().map_or_else(
        || "null".to_owned(),
        |j| {
            format!(
                "{{\"request\":{},\"op\":\"{}\",\"version\":{},\"trial\":{}}}",
                quoted(&j.request),
                j.op.name(),
                quoted(&j.version),
                d.trial_open
            )
        },
    );
    let last = d.last.as_ref().map_or_else(
        || "null".to_owned(),
        |l| {
            format!(
                "{{\"request\":{},\"op\":\"{}\",\"version\":{},\"error\":{}}}",
                quoted(&l.request),
                l.op.name(),
                quoted(&l.version),
                optional(l.error.as_deref())
            )
        },
    );
    let loader = d
        .loader
        .as_ref()
        .map_or_else(|| "null".to_owned(), loader_json);
    format!(
        "{{\"id\":{},\"evidence\":{},\"reachable\":{},\"running\":{running},\"offer\":{},\"versions\":{},\"blocked\":{},\"previous\":{},\"job\":{job},\"last\":{last},\"reverted\":{},\"last_trial_refusal\":{},\"note\":{},\"uboot\":{loader}}}",
        quoted(&d.id),
        quoted(d.evidence),
        d.reachable,
        quoted(&d.offer),
        list(&d.versions),
        list(&d.blocked),
        optional(d.previous.as_deref()),
        d.reverted,
        optional(d.last_trial_refusal),
        optional(d.note.as_deref()),
    )
}

pub fn answer(service: &Service, line: &str) -> String {
    let fields: Vec<&str> = line.split(' ').collect();
    let done = match fields[..] {
        ["status"] => {
            let devices: Vec<String> = service.status().iter().map(device_json).collect();
            return format!("{{\"ok\":true,\"devices\":[{}]}}", devices.join(","));
        }
        ["result", request] => {
            let (state, error) = match service.progress(request) {
                None => ("unknown", None),
                Some(Progress::Open) => ("open", None),
                Some(Progress::Finished(None)) => ("done", None),
                Some(Progress::Finished(Some(e))) => ("failed", Some(e)),
            };
            return format!(
                "{{\"ok\":true,\"state\":\"{state}\",\"error\":{}}}",
                optional(error.as_deref())
            );
        }
        ["install", request, device, version] => service.install(request, device, version),
        ["rollback", request, device] => service.rollback(request, device),
        ["rollback", request, device, expected] => {
            service.rollback_expecting(request, device, expected)
        }
        ["abandon", request, device, job] => service.abandon(request, device, job),
        ["allow-retry", request, device, version] => service.allow_retry(request, device, version),
        ["uboot-install", request, device, version] => {
            service.install_loader(request, device, version)
        }
        ["uboot-allow-retry", request, device, version] => {
            service.allow_loader_retry(request, device, version)
        }
        _ => Err(Denied::Malformed),
    };
    match done {
        Ok(()) => "{\"ok\":true}".to_owned(),
        Err(e) => format!("{{\"ok\":false,\"error\":\"{}\"}}", e.code()),
    }
}

fn client(service: &Service, mut stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let line = read_line(&stream)?;
    stream.write_all(format!("{}\n", answer(service, &line)).as_bytes())
}

pub fn bind(socket: &Path) -> io::Result<UnixListener> {
    if let Ok(meta) = fs::symlink_metadata(socket) {
        if !meta.file_type().is_socket() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if UnixStream::connect(socket).is_ok() {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub fn serve(service: &Arc<Service>, listener: UnixListener) {
    let service = Arc::clone(service);
    thread::spawn(move || {
        let clients = Arc::new(AtomicUsize::new(0));
        for stream in listener.incoming().flatten() {
            if clients.fetch_add(1, Ordering::SeqCst) >= CLIENTS {
                clients.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (service, clients) = (Arc::clone(&service), Arc::clone(&clients));
            thread::spawn(move || {
                let _closed = client(&service, stream);
                clients.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
}

#[cfg(test)]
mod evidence_tests {
    use super::*;

    fn status(evidence: &'static str) -> DeviceStatus {
        DeviceStatus {
            id: "one".to_owned(),
            evidence,
            reachable: true,
            seen: None,
            running: None,
            offer: "1.1".to_owned(),
            versions: vec!["1.1".to_owned()],
            blocked: Vec::new(),
            previous: None,
            job: None,
            trial_open: false,
            last_trial_refusal: None,
            note: None,
            last: None,
            reverted: false,
            loader: None,
        }
    }

    #[test]
    fn the_evidence_follows_the_status() {
        assert!(device_json(&status("simulated")).contains("\"evidence\":\"simulated\""));
        assert!(device_json(&status("device")).contains("\"evidence\":\"device\""));
    }
}
