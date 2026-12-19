use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

const MARKER: &str = "opendot.player_loop=1";
const MARKER_KEY: &str = "opendot.player_loop";
const CMDLINE_LIMIT: u64 = 4_096;
const COMPATIBLE: &str = "proc/device-tree/compatible";
const NET: &str = "sys/class/net";
const MACHINE: &[u8] = b"linux,dummy-virt";
const LOOPBACK_NET: &str = "lo";
const FILE_LIMIT: u64 = 4_096;
const NET_LIMIT: usize = 64;

pub fn marked(cmdline: &str) -> bool {
    let mut words = cmdline
        .split_whitespace()
        .filter(|word| word.starts_with(MARKER_KEY));
    words.next() == Some(MARKER) && words.next().is_none()
}

pub fn require_marker() -> Result<(), String> {
    let mut text = String::new();
    File::open("/proc/cmdline")
        .and_then(|file| file.take(CMDLINE_LIMIT + 1).read_to_string(&mut text))
        .map_err(|error| format!("cannot read /proc/cmdline: {error}"))?;
    if text.len() as u64 > CMDLINE_LIMIT || !marked(&text) {
        return Err(format!("the kernel command line lacks {MARKER}"));
    }
    Ok(())
}

fn read_small(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(FILE_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(format!("{} is too long", path.display()));
    }
    Ok(bytes)
}

pub fn virtual_machine(compatible: &[u8]) -> bool {
    compatible
        .split(|byte| *byte == 0)
        .any(|entry| entry == MACHINE)
}

pub fn only_loopback_net(names: &[std::ffi::OsString]) -> bool {
    matches!(names, [name] if name == LOOPBACK_NET)
}

pub fn require_virtual(root: &Path) -> Result<(), String> {
    let compatible = read_small(&root.join(COMPATIBLE))?;
    if !virtual_machine(&compatible) {
        return Err("the machine is not compatible with linux,dummy-virt".into());
    }
    let net = root.join(NET);
    let mut names = Vec::new();
    for entry in
        fs::read_dir(&net).map_err(|error| format!("cannot list {}: {error}", net.display()))?
    {
        names.push(entry.map_err(|error| error.to_string())?.file_name());
        if names.len() > NET_LIMIT {
            return Err("there are too many network interfaces".into());
        }
    }
    if !only_loopback_net(&names) {
        return Err(format!("the network is not only {LOOPBACK_NET}"));
    }
    Ok(())
}
