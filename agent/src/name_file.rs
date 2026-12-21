use crate::api;
use std::{
    fs::OpenOptions,
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

pub const DEVICE_NAME_FILE: &str = "/etc/opendot/name";
const MAX: usize = 64;

pub fn read(path: &Path) -> Result<Option<String>, String> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot open the name file: {e}")),
    };
    let regular = file.metadata().map_err(|e| e.to_string())?.is_file();
    if !regular {
        return Err("the name file is not a regular file".into());
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read the name file: {e}"))?;
    if bytes.len() > MAX {
        return Err(format!("the name file is longer than {MAX} bytes"));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| "the name file is not UTF-8")?;
    let name = text.strip_suffix('\n').unwrap_or(text);
    if name.contains(['\n', '\r']) {
        return Err("the name file holds more than one line".into());
    }
    if !api::valid_name(name) {
        return Err("the name file does not hold a valid name".into());
    }
    Ok(Some(name.to_string()))
}

pub fn load(path: &Path) -> Option<String> {
    match read(path) {
        Ok(name) => name,
        Err(reason) => {
            eprintln!(
                "name file {}: {reason}; using the default name",
                path.display()
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, path::PathBuf};

    fn directory(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("opendot-name-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn put(tag: &str, bytes: &[u8]) -> PathBuf {
        let path = directory(tag).join("name");
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_valid_name_is_read_with_or_without_a_newline() {
        assert_eq!(read(&put("a", b"kitchen\n")), Ok(Some("kitchen".into())));
        assert_eq!(read(&put("b", b"kitchen")), Ok(Some("kitchen".into())));
        assert_eq!(load(&put("c", b"echo-1\n")), Some("echo-1".into()));
    }

    #[test]
    fn a_missing_file_is_the_default_name_without_a_message() {
        let path = directory("missing").join("none");
        assert_eq!(read(&path), Ok(None));
        assert_eq!(load(&path), None);
    }

    #[test]
    fn anything_invalid_is_an_error_and_loads_as_the_default() {
        let long = vec![b'a'; 65];
        let mut thirty_two = vec![b'a'; 32];
        thirty_two.push(b'\n');
        let cases: [(&str, &[u8]); 11] = [
            ("empty", b""),
            ("newline", b"\n"),
            ("two", b"a\nb\n"),
            ("double", b"a\n\n"),
            ("crlf", b"a\r\n"),
            ("upper", b"Kitchen\n"),
            ("hyphen", b"-a\n"),
            ("space", b"a b\n"),
            ("utf8", b"\xff\n"),
            ("long", &long),
            ("thirty-two", &thirty_two),
        ];
        for (tag, bytes) in cases {
            let path = put(tag, bytes);
            assert!(read(&path).is_err(), "{tag}");
            assert_eq!(load(&path), None, "{tag}");
        }
    }

    #[test]
    fn a_symlink_a_directory_and_a_fifo_are_refused() {
        let base = directory("links");
        let real = base.join("real");
        fs::write(&real, b"kitchen\n").unwrap();
        let link = base.join("link");
        symlink(&real, &link).unwrap();
        assert!(read(&link).is_err());
        assert!(read(&base).is_err());
        let fifo = base.join("fifo");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(read(&fifo).is_err());
    }

    #[test]
    fn the_fixed_path_is_the_one_check_uses() {
        assert_eq!(DEVICE_NAME_FILE, "/etc/opendot/name");
    }
}
