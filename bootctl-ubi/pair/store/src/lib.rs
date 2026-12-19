#![forbid(unsafe_code)]

pub use compat::*;

pub mod file {
    use std::io;
    use std::path::Path;

    use bootctl_ubi::{UbiError, UbiStore};
    pub use compat::file::{MIN_IO_BYTES, VOLUME_LEB_BYTES, VOLUME_LEBS};
    use compat::record::PAD_BYTE;
    use compat::store::{COPIES, IoError, RecordStore};

    #[derive(Debug)]
    pub struct FileStore(UbiStore);

    impl FileStore {
        pub fn create(_: &Path) -> Result<FileStore, UbiError> {
            let mut store = UbiStore::open()?;
            for lnum in 0..COPIES {
                let blank = store
                    .read(lnum)
                    .is_ok_and(|data| data.iter().all(|b| *b == PAD_BYTE));
                if !blank {
                    return Err(UbiError::Io(io::ErrorKind::AlreadyExists.into()));
                }
            }
            Ok(FileStore(store))
        }

        pub fn open(_: &Path) -> Result<FileStore, UbiError> {
            UbiStore::open().map(FileStore)
        }
    }

    impl RecordStore for FileStore {
        fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
            self.0.read(lnum)
        }

        fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
            self.0.change(lnum, data)
        }
    }
}
