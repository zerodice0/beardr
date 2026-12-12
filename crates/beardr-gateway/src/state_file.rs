//! Guarded reads of private gateway state files.

use std::{
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

/// Reads a private state file.
///
/// Returns `Ok(None)` only when the file does not exist. The file must be a
/// regular file (not a symlink) owned by the current user with mode 0600.
/// Any other state is an error; the file is never rewritten or repaired.
pub(crate) fn read_private(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.raw_os_error() == Some(nix::libc::ELOOP) => {
            return Err(refused(path, "is a symbolic link"));
        }
        Err(error) => {
            return Err(io::Error::new(
                error.kind(),
                format!("cannot open {}: {error}", path.display()),
            ));
        }
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(refused(path, "is not a regular file"));
    }
    if metadata.uid() != nix::unistd::geteuid().as_raw() {
        return Err(refused(path, "is not owned by this user"));
    }
    let mode = metadata.mode() & 0o777;
    if mode != 0o600 {
        return Err(refused(
            path,
            &format!("has mode {mode:04o}, expected 0600"),
        ));
    }
    let mut data = Vec::new();
    let mut file = file;
    file.read_to_end(&mut data)?;
    Ok(Some(data))
}

fn refused(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "refusing to read {}: it {reason}. Check the file, then run `chmod 600 {}` if it is yours",
            path.display(),
            path.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use super::*;

    fn write(path: &Path, mode: u32) {
        fs::write(path, b"[]").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn missing_file_is_none_and_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        assert_eq!(read_private(&path).unwrap(), None);
        assert!(!path.exists());
    }

    #[test]
    fn private_regular_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        write(&path, 0o600);
        assert_eq!(read_private(&path).unwrap().unwrap(), b"[]");
    }

    #[test]
    fn broad_modes_are_refused_without_changing_the_file() {
        let dir = tempfile::tempdir().unwrap();
        for mode in [0o644, 0o640, 0o660, 0o666, 0o400, 0o700] {
            let path = dir.path().join(format!("state-{mode:o}.json"));
            write(&path, mode);
            let error = read_private(&path).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{mode:o}");
            assert!(error.to_string().contains("chmod 600"), "{error}");
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, mode);
        }
    }

    #[test]
    fn unreadable_mode_is_refused_as_permission_denied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        write(&path, 0o000);
        let result = read_private(&path);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        if !nix::unistd::geteuid().is_root() {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn symlinks_are_refused_even_to_private_files_or_dangling() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.json");
        write(&target, 0o600);
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let error = read_private(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("symbolic link"), "{error}");
        let dangling = dir.path().join("dangling.json");
        std::os::unix::fs::symlink(dir.path().join("gone.json"), &dangling).unwrap();
        assert_eq!(
            read_private(&dangling).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(fs::symlink_metadata(&dangling).unwrap().is_symlink());
    }

    #[test]
    fn directories_and_fifos_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        assert!(read_private(&sub).is_err());
        let fifo = dir.path().join("fifo");
        nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
        assert!(read_private(&fifo)
            .unwrap_err()
            .to_string()
            .contains("regular file"));
    }

    #[test]
    fn other_open_errors_are_not_reported_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("locked");
        fs::create_dir(&parent).unwrap();
        let path = parent.join("state.json");
        write(&path, 0o600);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o000)).unwrap();
        let result = read_private(&path);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        if nix::unistd::geteuid().is_root() {
            assert!(result.is_ok());
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        let not_dir = dir.path().join("file");
        fs::write(&not_dir, b"").unwrap();
        assert!(read_private(&not_dir.join("state.json")).is_err());
    }
}
