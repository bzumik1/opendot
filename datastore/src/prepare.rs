use crate::sys;
use std::{
    fs::{File, Permissions},
    io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};

const DIRECTORY: &str = "opendot";

pub fn prepare(data: &Path) -> io::Result<()> {
    let parent = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(data)?;
    let created = sys::mkdirat(parent.as_raw_fd(), DIRECTORY, 0o700)?;
    let fd: OwnedFd = sys::openat(
        parent.as_raw_fd(),
        DIRECTORY,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        0,
    )?;
    let dir = File::from(fd);
    if created {
        dir.set_permissions(Permissions::from_mode(0o700))?;
    }
    let meta = dir.metadata()?;
    if meta.uid() != sys::euid() || meta.mode() & 0o7777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the data directory is not owned by this user with mode 0700",
        ));
    }
    dir.sync_all()?;
    parent.sync_all()
}

#[cfg(test)]
mod tests {
    use super::prepare;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
        path::PathBuf,
    };

    struct Temp(PathBuf);

    impl Temp {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("opendot-prepare-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn creates_a_private_directory_and_is_repeatable() {
        let temp = Temp::new("create");
        prepare(&temp.0).unwrap();
        let meta = fs::symlink_metadata(temp.0.join("opendot")).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.mode() & 0o7777, 0o700);
        prepare(&temp.0).unwrap();
        assert_eq!(fs::read_dir(temp.0.join("opendot")).unwrap().count(), 0);
    }

    #[test]
    fn refuses_a_wrong_mode_and_a_symlink() {
        let temp = Temp::new("refuse");
        let dir = temp.0.join("opendot");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(prepare(&temp.0).is_err());
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o7777, 0o755);
        fs::remove_dir(&dir).unwrap();
        let elsewhere = temp.0.join("elsewhere");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&elsewhere)
            .unwrap();
        symlink(&elsewhere, &dir).unwrap();
        assert!(prepare(&temp.0).is_err());
    }

    #[test]
    fn refuses_a_file_a_symlinked_data_directory_and_a_missing_one() {
        let temp = Temp::new("data");
        fs::write(temp.0.join("opendot"), b"x").unwrap();
        assert!(prepare(&temp.0).is_err());
        let real = temp.0.join("real");
        fs::DirBuilder::new().mode(0o700).create(&real).unwrap();
        let link = temp.0.join("link");
        symlink(&real, &link).unwrap();
        assert!(prepare(&link).is_err());
        assert!(fs::read_dir(&real).unwrap().next().is_none());
        assert!(prepare(&temp.0.join("missing")).is_err());
    }
}
