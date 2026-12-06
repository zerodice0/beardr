use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, OwnedFd},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use anyhow::{ensure, Result};
use chrono::{DateTime, Utc};
use nix::{
    errno::Errno,
    fcntl::{open, openat, AtFlags, OFlag},
    sys::stat::{fchmod, fstat, fstatat, mkdirat, Mode, SFlag},
    unistd::{geteuid, linkat, unlinkat, UnlinkatFlags},
};
use rand::{rngs::OsRng, RngCore};

pub const MAX_BYTES: usize = 32 * 1024 * 1024;
const DIRECTORY: &str = ".beardr";
const IGNORE: &str = ".gitignore";
const MAX_UPLOADS: usize = 3;

use crate::{
    auth::Access,
    machines::{MachineError, Remote},
};

pub struct Uploads {
    active: Arc<Mutex<HashSet<Access>>>,
    pub body_timeout: Duration,
}

impl Default for Uploads {
    fn default() -> Self {
        Self {
            active: Arc::default(),
            body_timeout: Duration::from_secs(90),
        }
    }
}

impl Uploads {
    pub fn admit(&self, access: &Access) -> Option<UploadPermit> {
        let mut active = self.active.lock().unwrap();
        if active.len() >= MAX_UPLOADS || !active.insert(access.clone()) {
            return None;
        }
        Some(UploadPermit(self.active.clone(), access.clone()))
    }
}

pub struct UploadPermit(Arc<Mutex<HashSet<Access>>>, Access);

impl Drop for UploadPermit {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

#[derive(Debug)]
pub enum ImageError {
    TooLarge,
    InvalidFormat,
    NotReady,
    PrefixPending,
    PaneGone,
    Storage,
    RemoteStorage,
    RemoteHelper,
    Machine(MachineError),
    Input,
    AppAuth(crate::app_auth::Failure),
}

#[derive(Clone, Copy, Debug)]
pub enum Format {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl Format {
    pub fn detect(data: &[u8]) -> Result<Self, ImageError> {
        if data.len() > MAX_BYTES {
            Err(ImageError::TooLarge)
        } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            Ok(Self::Png)
        } else if data.starts_with(b"\xff\xd8\xff") {
            Ok(Self::Jpeg)
        } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
            Ok(Self::Gif)
        } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
            Ok(Self::Webp)
        } else {
            Err(ImageError::InvalidFormat)
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }
}

pub struct StoredImage {
    pub path: String,
    pub used_fallback: bool,
}

pub fn random_hex<const N: usize>() -> String {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn name(format: Format, time: SystemTime) -> String {
    let stamp = DateTime::<Utc>::from(time).format("%Y%m%d-%H%M%S");
    format!("paste-{stamp}-{}.{}", random_hex::<6>(), format.extension())
}

const DIR_FLAGS: OFlag = OFlag::O_DIRECTORY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_RDONLY)
    .union(OFlag::O_CLOEXEC);
const PRIVATE: Mode = Mode::S_IRWXU;
const FILE_MODE: Mode = Mode::S_IRUSR.union(Mode::S_IWUSR);

fn trusted_ancestor(fd: impl AsFd, uid: u32) -> Result<()> {
    let stat = fstat(fd)?;
    // A sticky directory such as /tmp cannot have our next component replaced
    // by a different user; the next open checks that component's owner too.
    ensure!(
        (stat.st_uid == uid || stat.st_uid == 0)
            && (stat.st_mode & 0o022 == 0 || stat.st_mode & 0o1000 != 0),
        "untrusted image directory ancestor"
    );
    Ok(())
}

fn open_base(path: &Path, uid: u32) -> Result<OwnedFd> {
    ensure!(path.is_absolute(), "image base must be absolute");
    let mut fd = open("/", DIR_FLAGS, Mode::empty())?;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(part) => {
                fd = openat(&fd, part, DIR_FLAGS, Mode::empty())?;
                trusted_ancestor(&fd, uid)?;
            }
            _ => anyhow::bail!("invalid image directory ancestor"),
        }
    }
    // Sticky directories can protect children but are not upload destinations.
    ensure!(fstat(&fd)?.st_mode & 0o022 == 0, "untrusted image base");
    Ok(fd)
}

fn private_directory(base: &OwnedFd, uid: u32) -> Result<OwnedFd> {
    match mkdirat(base, DIRECTORY, PRIVATE) {
        Ok(()) | Err(Errno::EEXIST) => {}
        Err(err) => return Err(err.into()),
    }
    let dir = openat(base, DIRECTORY, DIR_FLAGS, Mode::empty())?;
    let stat = fstat(&dir)?;
    ensure!(
        stat.st_uid == uid && stat.st_mode & 0o7777 == 0o700,
        "image directory must be owned by this user with mode 0700"
    );
    Ok(dir)
}

const EXCLUSIVE: OFlag = OFlag::O_WRONLY
    .union(OFlag::O_CREAT)
    .union(OFlag::O_EXCL)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

fn write_new(dir: &OwnedFd, name: &str, fd: OwnedFd, data: &[u8]) -> Result<()> {
    let mut file = File::from(fd);
    let result = (|| {
        fchmod(&file, FILE_MODE)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = unlinkat(dir, name, UnlinkatFlags::NoRemoveDir);
    }
    result
}

fn ensure_ignore(dir: &OwnedFd, uid: u32) -> Result<()> {
    // Serialize publication and validation within a gateway: the temporary
    // second hard link must not be mistaken for an existing unsafe file.
    static IGNORE_LOCK: Mutex<()> = Mutex::new(());
    let _guard = IGNORE_LOCK.lock().unwrap();
    let entry = match fstatat(dir, IGNORE, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(entry) => entry,
        Err(Errno::ENOENT) => {
            // Publish the complete file atomically, without replacing an existing one.
            // Two writers in different panes may share the same working directory.
            let temp = format!(".ignore-{}", random_hex::<16>());
            let fd = openat(dir, temp.as_str(), EXCLUSIVE, FILE_MODE)?;
            write_new(dir, &temp, fd, b"*\n")?;
            let linked = linkat(dir, temp.as_str(), dir, IGNORE, AtFlags::empty());
            unlinkat(dir, temp.as_str(), UnlinkatFlags::NoRemoveDir)?;
            match linked {
                Ok(()) => return Ok(()),
                Err(Errno::EEXIST) => fstatat(dir, IGNORE, AtFlags::AT_SYMLINK_NOFOLLOW)?,
                Err(err) => return Err(err.into()),
            }
        }
        Err(err) => return Err(err.into()),
    };
    ensure!(
        SFlag::from_bits_truncate(entry.st_mode) == SFlag::S_IFREG
            && entry.st_uid == uid
            && entry.st_mode & 0o022 == 0
            && entry.st_nlink == 1,
        "untrusted image .gitignore"
    );
    let fd = openat(
        dir,
        IGNORE,
        OFlag::O_RDONLY | OFlag::O_NONBLOCK | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    let opened = fstat(&fd)?;
    ensure!(
        (entry.st_dev, entry.st_ino) == (opened.st_dev, opened.st_ino),
        "image .gitignore changed"
    );
    let mut contents = Vec::new();
    File::from(fd).take(3).read_to_end(&mut contents)?;
    ensure!(
        contents == b"*\n" || contents == b"*",
        "unexpected image .gitignore contents"
    );
    Ok(())
}

fn path_text(path: &Path) -> Option<&str> {
    // Keep the path literal both for pi's @ reference and in a POSIX shell's
    // input line. Reject syntax, control/format characters, and lossy RPC text.
    path.to_str().filter(|text| {
        path.is_absolute()
            && text.chars().all(|ch| {
                matches!(ch, '/' | '.' | '_' | '-' | ' ')
                    // These default-ignorable Hangul fillers are alphabetic in Unicode.
                    || (ch.is_alphanumeric() && !matches!(ch, '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'))
            })
    })
}

impl StoredImage {
    pub fn reference(&self) -> String {
        if self.path.contains(' ') {
            format!("@\"{}\" ", self.path)
        } else {
            format!("@{} ", self.path)
        }
    }
}

pub fn store(
    cwd: Option<PathBuf>,
    state: &Path,
    format: Format,
    data: &[u8],
) -> Result<StoredImage> {
    if let Some(cwd) = cwd {
        match store_in(&cwd, false, format, data) {
            Ok(stored) => return Ok(stored),
            Err(err) => log_storage_error("pane directory", &err),
        }
    }
    store_in(state, true, format, data).inspect_err(|err| log_storage_error("state directory", err))
}

pub async fn store_remote(
    remote: &Remote,
    cwd: Option<&Path>,
    format: Format,
    data: &[u8],
) -> Result<StoredImage, ImageError> {
    let cwd = cwd.and_then(path_text).ok_or(ImageError::RemoteStorage)?;
    let name = name(format, SystemTime::now());
    remote.store_image(cwd, &name, data).await?;
    Ok(StoredImage {
        path: format!("{}/{DIRECTORY}/{name}", cwd.trim_end_matches('/')),
        used_fallback: false,
    })
}

fn log_storage_error(location: &str, err: &anyhow::Error) {
    if let Some(errno) = err.downcast_ref::<Errno>() {
        eprintln!("image storage: {location}: {errno}");
    } else if let Some(io) = err.downcast_ref::<std::io::Error>() {
        eprintln!("image storage: {location}: {:?}", io.kind());
    } else {
        // The remaining errors are fixed validation messages, never file paths.
        eprintln!("image storage: {location}: {err}");
    }
}

fn store_in(base: &Path, used_fallback: bool, format: Format, data: &[u8]) -> Result<StoredImage> {
    anyhow::ensure!(path_text(base).is_some(), "unusable image base path");
    let uid = geteuid().as_raw();
    let base_fd = open_base(base, uid)?;
    if used_fallback {
        let stat = fstat(&base_fd)?;
        ensure!(
            stat.st_uid == uid && stat.st_mode & 0o7777 == 0o700,
            "untrusted gateway state directory"
        );
    }
    let dir = private_directory(&base_fd, uid)?;
    ensure_ignore(&dir, uid)?;
    let name = name(format, SystemTime::now());
    let path = base.join(DIRECTORY).join(&name);
    let path = path_text(&path).expect("validated base and ASCII file name");
    let file = openat(&dir, name.as_str(), EXCLUSIVE, FILE_MODE)?;
    write_new(&dir, &name, file, data)?;
    Ok(StoredImage {
        path: path.into(),
        used_fallback,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::{symlink, MetadataExt, PermissionsExt},
        time::UNIX_EPOCH,
    };

    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

    #[test]
    fn format_uses_magic_and_has_an_exact_size_limit() {
        for (bytes, ext) in [
            (PNG, "png"),
            (b"\xff\xd8\xff", "jpg"),
            (b"GIF87a", "gif"),
            (b"GIF89a", "gif"),
            (b"RIFF0000WEBP", "webp"),
        ] {
            assert_eq!(Format::detect(bytes).unwrap().extension(), ext);
        }
        for bytes in [b"".as_slice(), b"<svg/>", b"RIFF0000WAVE", &PNG[..7]] {
            assert!(matches!(
                Format::detect(bytes),
                Err(ImageError::InvalidFormat)
            ));
        }
        let mut bytes = PNG.to_vec();
        bytes.resize(MAX_BYTES, 0);
        assert!(Format::detect(&bytes).is_ok());
        bytes.push(0);
        assert!(matches!(Format::detect(&bytes), Err(ImageError::TooLarge)));
    }

    #[test]
    fn private_storage_uses_server_names_and_can_fall_back() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().canonicalize().unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let cwd = state.join("한글 work");
        fs::create_dir(&cwd).unwrap();
        let local = store(Some(cwd.clone()), &state, Format::Png, PNG).unwrap();
        let fallback = store(None, &state, Format::Png, PNG).unwrap();
        assert!(!local.used_fallback);
        assert_eq!(local.reference(), format!("@\"{}\" ", local.path));
        assert!(fallback.used_fallback);
        for (stored, base) in [(local, cwd), (fallback, state)] {
            let dir = base.join(DIRECTORY);
            let path = Path::new(&stored.path);
            assert_eq!(path.parent(), Some(dir.as_path()));
            assert_eq!(fs::read(path).unwrap(), PNG);
            assert_eq!(fs::read(dir.join(IGNORE)).unwrap(), b"*\n");
            assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
            let metadata = fs::metadata(path).unwrap();
            assert_eq!(metadata.mode() & 0o777, 0o600);
            assert_eq!(metadata.uid(), geteuid().as_raw());
            assert_eq!(metadata.nlink(), 1);
        }
        let one = name(Format::Png, UNIX_EPOCH);
        let two = name(Format::Png, UNIX_EPOCH);
        let hex = one
            .strip_prefix("paste-19700101-000000-")
            .unwrap()
            .strip_suffix(".png")
            .unwrap();
        assert_eq!(hex.len(), 12);
        assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(one, two);
    }

    #[test]
    fn rejects_links_foreign_ownership_and_permissive_directories() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().canonicalize().unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let private = state.join(DIRECTORY);
        let destination = state.join("untouched");
        fs::create_dir(&destination).unwrap();
        symlink(&destination, &private).unwrap();
        assert!(store(None, &state, Format::Png, PNG).is_err());
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
        fs::remove_file(&private).unwrap();
        fs::create_dir(&private).unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(store(None, &state, Format::Png, PNG).is_err());
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        let uid = geteuid().as_raw();
        assert!(private_directory(&open_base(&state, uid).unwrap(), uid ^ 1).is_err());
        let alias = state.join("alias");
        symlink(&destination, &alias).unwrap();
        assert!(store_in(&alias, false, Format::Png, PNG).is_err());
        let sentinel = state.join("sentinel");
        fs::write(&sentinel, b"unchanged").unwrap();
        symlink(&sentinel, private.join(IGNORE)).unwrap();
        assert!(store(None, &state, Format::Png, PNG).is_err());
        fs::remove_file(private.join(IGNORE)).unwrap();
        fs::hard_link(&sentinel, private.join(IGNORE)).unwrap();
        assert!(store(None, &state, Format::Png, PNG).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"unchanged");
    }

    #[test]
    fn unsafe_or_unwritable_workspaces_use_the_private_state_directory() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().canonicalize().unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let shared = state.join("shared");
        let nested = shared.join("repo");
        fs::create_dir_all(&nested).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o775)).unwrap();
        let read_only = state.join("read-only");
        fs::create_dir(&read_only).unwrap();
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o500)).unwrap();
        let mut paths = vec![nested, state.join("missing")];
        if !geteuid().is_root() {
            paths.push(read_only.clone());
        }
        for component in [
            "new\nline",
            "bidi\u{202e}",
            "invisible\u{200b}",
            "$(meta)",
            "semi;colon",
            "quote\"",
            "lossy\u{fffd}",
            "filler\u{3164}",
        ] {
            let path = state.join(component);
            fs::create_dir(&path).unwrap();
            paths.push(path);
        }
        for path in paths {
            let stored = store(Some(path.clone()), &state, Format::Png, PNG).unwrap();
            assert!(stored.used_fallback, "unexpected workspace save: {path:?}");
            assert!(Path::new(&stored.path).starts_with(state.join(DIRECTORY)));
            assert!(!path.join(DIRECTORY).exists());
        }
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn upload_capacity_limits_each_principal_and_the_gateway() {
        let uploads = Uploads::default();
        let devices = [
            Access::Device("a".into()),
            Access::Device("b".into()),
            Access::Device("c".into()),
        ];
        let owner = uploads.admit(&Access::Owner(0)).unwrap();
        assert!(uploads.admit(&Access::Owner(0)).is_none());
        let first = uploads.admit(&devices[0]).unwrap();
        let _second = uploads.admit(&devices[1]).unwrap();
        assert!(uploads.admit(&devices[2]).is_none());
        drop(first);
        let _third = uploads.admit(&devices[2]).unwrap();
        drop(owner);
        assert!(uploads.admit(&Access::Owner(0)).is_some());
    }
}
