//! Shared runtime / exclusive package ownership for one desktop Manager data directory.
//! The lock file is permanent; only the open OS lock confers ownership.
//! Older binaries and arbitrary external DLL loaders do not participate.
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

pub(super) struct LibraryLease {
    root: PathBuf,
    _file: File,
}

impl LibraryLease {
    pub(super) fn acquire(root: &Path) -> Result<Self, String> {
        Self::open(root, false)
    }

    pub(super) fn shared(root: &Path) -> Result<Self, String> {
        Self::open(root, true)
    }

    fn open(root: &Path, read_only_packages: bool) -> Result<Self, String> {
        fs::create_dir_all(root).map_err(|e| format!("SHINKI_EMU_LIBRARY_LEASE: {e}"))?;
        let root = root
            .canonicalize()
            .map_err(|e| format!("SHINKI_EMU_LIBRARY_LEASE: {e}"))?;
        let path = root.join(".manager-library.lock");
        // Never remove or truncate the lock file: all processes must lock the
        // same inode / file object, including after an abnormal exit.
        let options = || {
            let mut options = OpenOptions::new();
            options.read(true).write(true);
            #[cfg(windows)]
            {
                // FILE_FLAG_OPEN_REPARSE_POINT: never follow a replaced link.
                use std::os::windows::fs::OpenOptionsExt;
                // Deny FILE_SHARE_DELETE while any owner has this file open.
                // Otherwise the locked object could be renamed/unlinked and
                // another process could lock a newly created pathname.
                options.custom_flags(0x00200000).share_mode(0x1 | 0x2);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW);
            }
            options
        };
        let file = match options().create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let metadata = fs::symlink_metadata(&path)
                    .map_err(|e| format!("SHINKI_EMU_LIBRARY_LEASE: {e}"))?;
                if !ordinary_file(&metadata) {
                    return Err("SHINKI_EMU_LIBRARY_LEASE: not an ordinary lock file".into());
                }
                options()
                    .open(&path)
                    .map_err(|e| format!("SHINKI_EMU_LIBRARY_LEASE: {e}"))?
            }
            Err(e) => return Err(format!("SHINKI_EMU_LIBRARY_LEASE: {e}")),
        };
        if !ordinary_file(&file.metadata().map_err(|e| e.to_string())?) {
            return Err("SHINKI_EMU_LIBRARY_LEASE: not an ordinary lock file".into());
        }
        let locked = if read_only_packages {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        locked.map_err(|e| {
            format!(
                "SHINKI_EMU_LIBRARY_LEASE: close other Manager processes using this library ({e})"
            )
        })?;
        Ok(Self { root, _file: file })
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }
}

fn ordinary_file(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.is_file() && metadata.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_file() && !metadata.file_type().is_symlink()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_blocks_second_owner_and_survives_release_without_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let lease = LibraryLease::acquire(dir.path()).unwrap();
        assert!(LibraryLease::acquire(dir.path()).is_err());
        assert!(lease.root().join(".manager-library.lock").is_file());
        let independent = tempfile::tempdir().unwrap();
        assert!(LibraryLease::acquire(independent.path()).is_ok());
        drop(lease);
        let reader = LibraryLease::shared(dir.path()).unwrap();
        let static_alias = dir.path().join(".");
        let second_reader = LibraryLease::shared(&static_alias).unwrap();
        assert_eq!(reader.root(), second_reader.root());
        assert!(LibraryLease::acquire(&static_alias).is_err());
        drop(reader);
        assert!(LibraryLease::acquire(dir.path()).is_err());
        drop(second_reader);
        assert!(LibraryLease::acquire(dir.path()).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn windows_live_lock_cannot_be_unlinked_or_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let writer = LibraryLease::acquire(dir.path()).unwrap();
        let path = writer.root().join(".manager-library.lock");
        let renamed = writer.root().join("renamed.lock");
        assert!(fs::remove_file(&path).is_err());
        assert!(fs::rename(&path, &renamed).is_err());
        drop(writer);
        let reader = LibraryLease::shared(dir.path()).unwrap();
        let second_reader = LibraryLease::shared(dir.path()).unwrap();
        assert!(fs::remove_file(&path).is_err());
        assert!(fs::rename(&path, &renamed).is_err());
        drop(reader);
        assert!(fs::remove_file(&path).is_err());
        drop(second_reader);
        // Only this disposable test fixture ever deletes the lock file;
        // the real Manager does not unlink it even after release.
        fs::remove_file(&path).unwrap();
        assert!(LibraryLease::acquire(dir.path()).is_ok());
    }
}
