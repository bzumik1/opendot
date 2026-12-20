use opendot_peripherals::improv::store::Store;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::ExitCode,
};

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn country(path: &Path) -> io::Result<Option<[u8; 2]>> {
    let source = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(source) => source,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !source.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    source.take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err(invalid());
    }
    let mut result = None;
    for line in bytes.split(|&b| b == b'\n') {
        let line = line.split(|&b| b == b'#').next().unwrap().trim_ascii();
        if let Some(value) = line.strip_prefix(b"country=") {
            let code: [u8; 2] = value.trim_ascii().try_into().map_err(|_| invalid())?;
            if !code.iter().all(u8::is_ascii_uppercase) || result.replace(code).is_some() {
                return Err(invalid());
            }
        }
    }
    Ok(result)
}

fn publish(source: &Path, destination: &Path) -> io::Result<()> {
    let profile = Store::open(source)?.load()?;
    let dir = destination.symlink_metadata()?;
    if !dir.is_dir() || dir.uid() != unsafe { libc::geteuid() } || dir.mode() & 0o022 != 0 {
        return Err(invalid());
    }
    let active = destination.join("wpa_supplicant.conf");
    let region = country(&active)?;
    let stage = destination.join(".opendot-wifi.new");
    let mut output = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&stage)?;
    let result = (|| {
        if let Some(code) = region {
            output.write_all(b"country=")?;
            output.write_all(&code)?;
            output.write_all(b"\n")?;
        }
        output.write_all(&profile)?;
        output.sync_all()?;
        fs::rename(&stage, active)
    })();
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result
}

pub(super) fn run() -> ExitCode {
    if unsafe { libc::getppid() } == 1
        && publish(
            Path::new("/mnt/data/opendot"),
            Path::new("/newroot/etc/wpa_supplicant"),
        )
        .is_ok()
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
