use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    File::open(parent)?.sync_all()
}

pub fn stage(path: &Path, data: &[u8]) -> io::Result<PathBuf> {
    let mut name = path.as_os_str().to_owned();
    name.push(".new");
    let new = PathBuf::from(name);
    match fs::remove_file(&new) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&new)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(new)
}

pub fn publish(new: &Path, path: &Path) -> io::Result<()> {
    fs::rename(new, path)?;
    sync_parent(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};

    #[test]
    fn staging_replaces_a_stale_file_and_publishing_is_private() {
        let dir = std::env::temp_dir().join(format!("listfile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("approved");
        fs::write(&path, b"old").unwrap();
        fs::write(dir.join("approved.new"), b"stale and longer").unwrap();
        let new = stage(&path, b"new").unwrap();
        assert_eq!(fs::read(&new).unwrap(), b"new");
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(new.metadata().unwrap().mode() & 0o7777, 0o600);
        publish(&new, &path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!new.exists());
        symlink(dir.join("elsewhere"), dir.join("approved.new")).unwrap();
        let new = stage(&path, b"again").unwrap();
        assert!(!new.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(!dir.join("elsewhere").exists());
    }
}
