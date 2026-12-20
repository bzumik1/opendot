#![forbid(unsafe_code)]

pub use compat::*;

pub mod file {
    use std::io;
    use std::path::Path;

    pub use bootctl_ubi::UbiError as FileError;
    use bootctl_ubi::{UbiError, UbiStore};
    pub use compat::file::{MIN_IO_BYTES, VOLUME_LEB_BYTES, VOLUME_LEBS};
    use compat::record::PAD_BYTE;
    use compat::store::{COPIES, IoError, RecordStore};

    #[derive(Debug)]
    pub struct FileStore {
        store: UbiStore,
        ops: u64,
    }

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
            Ok(FileStore { store, ops: 0 })
        }

        pub fn open(_: &Path) -> Result<FileStore, UbiError> {
            UbiStore::open().map(|store| FileStore { store, ops: 0 })
        }
    }

    impl RecordStore for FileStore {
        fn read(&mut self, lnum: usize) -> Result<Vec<u8>, IoError> {
            self.ops += 1;
            self.store.read(lnum)
        }

        fn change(&mut self, lnum: usize, data: &[u8]) -> Result<(), IoError> {
            self.ops += 1;
            self.store.change(lnum, data)
        }
    }

    impl FileStore {
        pub fn ubi(&mut self) -> &mut UbiStore {
            &mut self.store
        }

        pub fn ops(&self) -> u64 {
            self.ops
        }

        pub fn inject(&mut self, _: u64, _: compat::mem::Fault) {
            panic!("record faults are not available on the UBI store, use the NAND faults");
        }

        pub fn clear_faults(&mut self) {}

        pub fn reattach(&mut self) -> io::Result<()> {
            Ok(())
        }

        pub fn powered(&self) -> bool {
            true
        }
    }
}
