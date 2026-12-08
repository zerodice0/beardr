use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::fd::{AsFd, OwnedFd},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use anyhow::{ensure, Result};
use axum::body::{Body, Bytes};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{open, openat, AtFlags, OFlag},
    sys::stat::{fchmod, fstat, fstatat, mkdirat, FileStat, Mode, SFlag},
    unistd::{geteuid, linkat, unlinkat, UnlinkatFlags},
};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncSeekExt, AsyncWriteExt},
    time::{timeout, timeout_at, Instant},
};

pub const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_VIDEO_BYTES: usize = 200 * 1024 * 1024;
pub const VIDEO_LIMIT: Duration = Duration::from_secs(900);
pub const VIDEO_IDLE: Duration = Duration::from_secs(30);
// Far below the ~228 KiB/s needed for a full-size upload, but stops trickle traffic.
const VIDEO_MIN_BYTES_PER_SEC: usize = 32 * 1024;
const PROBE_BYTES: usize = 4096;
const DIRECTORY: &str = ".beardr";
const IGNORE: &str = ".gitignore";
const MAX_UPLOADS: usize = 3;
const RECEIVE_PREFIX: &str = ".receive-";
const STAGING_PREFIX: &str = ".upload-";
const SPOOL_RANDOM_BYTES: usize = 16;
// Allow twice the sum of the video body and SSH storage limits (900s each).
const SPOOL_MAX_AGE: Duration = VIDEO_LIMIT.saturating_mul(4);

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    #[serde(skip_deserializing)]
    Image,
    Video,
}

impl Kind {
    pub fn max_bytes(self) -> usize {
        match self {
            Self::Image => MAX_BYTES,
            Self::Video => MAX_VIDEO_BYTES,
        }
    }
    pub fn idle(self) -> Option<Duration> {
        (self == Self::Video).then_some(VIDEO_IDLE)
    }
    pub fn too_large(self) -> &'static str {
        match self {
            Self::Image => "image_too_large",
            Self::Video => "video_too_large",
        }
    }
    pub fn invalid_format(self) -> &'static str {
        match self {
            Self::Image => "invalid_image_format",
            Self::Video => "invalid_video_format",
        }
    }
}

#[derive(Debug)]
pub enum ImageError {
    TooLarge(Kind),
    InvalidFormat(Kind),
    ReadFailed,
    Timeout,
    LowUploadRate,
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
    Mp4,
    Mov,
    Webm,
}

impl Format {
    fn detect(kind: Kind, data: &[u8]) -> Result<Self, ImageError> {
        if kind == Kind::Video {
            return video(data).ok_or(ImageError::InvalidFormat(kind));
        }
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            Ok(Self::Png)
        } else if data.starts_with(b"\xff\xd8\xff") {
            Ok(Self::Jpeg)
        } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
            Ok(Self::Gif)
        } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
            Ok(Self::Webp)
        } else {
            Err(ImageError::InvalidFormat(kind))
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Webm => "webm",
        }
    }
}

fn video(mut data: &[u8]) -> Option<Format> {
    if let Some(ebml) = data.strip_prefix(b"\x1a\x45\xdf\xa3") {
        return webm(ebml).then_some(Format::Webm);
    }
    // Require a complete, structurally valid ftyp within the probe. Some MOV files start
    // with a small padding box. The major brand distinguishes these containers from HEIF.
    loop {
        let short = u32::from_be_bytes(data.get(..4)?.try_into().ok()?);
        let kind = data.get(4..8)?;
        let (size, start) = match short {
            0 => return None,
            1 => (u64::from_be_bytes(data.get(8..16)?.try_into().ok()?), 16),
            _ => (u64::from(short), 8),
        };
        let size = usize::try_from(size).ok()?;
        let contents = data.get(start..size)?;
        match kind {
            b"ftyp" if contents.len() >= 8 && contents.len() % 4 == 0 => {
                return match &contents[..4] {
                    b"qt  " => Some(Format::Mov),
                    b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5" | b"iso6" | b"iso7"
                    | b"iso8" | b"iso9" | b"mp41" | b"mp42" | b"avc1" | b"dash" | b"M4V "
                    | b"MSNV" => Some(Format::Mp4),
                    _ => None,
                };
            }
            b"free" | b"skip" | b"wide" => data = data.get(size..)?,
            _ => return None,
        }
    }
}

fn vint(data: &mut &[u8], id: bool) -> Option<u64> {
    let lead = *data.first()?;
    let width = lead.leading_zeros() as usize + 1;
    if width > if id { 4 } else { 8 } {
        return None;
    }
    let (field, rest) = data.split_at_checked(width)?;
    *data = rest;
    let value = field[1..].iter().fold(
        u64::from(if id {
            lead
        } else {
            lead & (0xffu16 >> width) as u8
        }),
        |value, &byte| (value << 8) | u64::from(byte),
    );
    // An unknown-size EBML Header or child is not a complete format marker.
    (id || value != (1 << (width * 7)) - 1).then_some(value)
}

fn webm(data: &[u8]) -> bool {
    fn check(mut data: &[u8]) -> Option<()> {
        let length = usize::try_from(vint(&mut data, false)?).ok()?;
        let mut header = data.get(..length)?;
        let mut doc_type = false;
        while !header.is_empty() {
            let id = vint(&mut header, true)?;
            let length = usize::try_from(vint(&mut header, false)?).ok()?;
            let (element, rest) = header.split_at_checked(length)?;
            if id == 0x4282 {
                if doc_type
                    || !element
                        .strip_prefix(b"webm")
                        .is_some_and(|padding| padding.iter().all(|&byte| byte == 0))
                {
                    return None;
                }
                doc_type = true;
            }
            header = rest;
        }
        doc_type.then_some(())
    }
    check(data).is_some()
}

pub struct Upload {
    pub kind: Kind,
    pub len: usize,
    pub format: Format,
    pub file: File,
    source: SpoolSource,
}

async fn next_data(body: &mut Body, signed: bool) -> Result<Option<Bytes>, ImageError> {
    let invalid = || {
        if signed {
            ImageError::AppAuth(crate::app_auth::Failure::Invalid)
        } else {
            ImageError::ReadFailed
        }
    };
    while let Some(frame) = body.frame().await {
        match frame.map_err(|_| invalid())?.into_data() {
            Ok(data) if !data.is_empty() => return Ok(Some(data)),
            Ok(_) => (),
            Err(_) if !signed => (),
            Err(_) => return Err(invalid()),
        }
    }
    Ok(None)
}

pub async fn receive(
    state: &Path,
    body: Body,
    kind: Kind,
    expected: Option<[u8; 32]>,
    limit: Duration,
    idle: Option<Duration>,
) -> Result<Upload, ImageError> {
    timeout(limit, collect(state, body, kind, expected, idle))
        .await
        .map_err(|_| ImageError::Timeout)?
}

async fn collect(
    state: &Path,
    mut body: Body,
    kind: Kind,
    expected: Option<[u8; 32]>,
    idle: Option<Duration>,
) -> Result<Upload, ImageError> {
    let state = state.to_owned();
    let (file, source) = tokio::task::spawn_blocking(move || open_spool(&state))
        .await
        .map_err(|_| ImageError::Storage)?
        .map_err(|_| ImageError::Storage)?;
    let mut file = tokio::fs::File::from_std(file);
    let mut prefix = Vec::with_capacity(PROBE_BYTES);
    let mut hash = expected.map(|_| Sha256::new());
    let mut len = 0;
    let started = Instant::now();
    loop {
        let next = next_data(&mut body, expected.is_some());
        let chunk = match idle {
            Some(idle) => {
                // Allow an initial idle interval, then earn time by transferring bytes.
                // An individual chunk cannot reset the cumulative deadline.
                let earned = Duration::from_secs_f64(len as f64 / VIDEO_MIN_BYTES_PER_SEC as f64);
                let idle_at = Instant::now() + idle;
                let rate_at = started + idle + earned;
                let (deadline, error) = if rate_at < idle_at {
                    (rate_at, ImageError::LowUploadRate)
                } else {
                    (idle_at, ImageError::Timeout)
                };
                if deadline <= Instant::now() {
                    return Err(error);
                }
                timeout_at(deadline, next).await.map_err(|_| error)??
            }
            None => next.await?,
        };
        let Some(chunk) = chunk else {
            break;
        };
        if chunk.len() > kind.max_bytes() - len {
            return Err(ImageError::TooLarge(kind));
        }
        len += chunk.len();
        prefix.extend_from_slice(&chunk[..chunk.len().min(PROBE_BYTES - prefix.len())]);
        if let Some(hash) = &mut hash {
            hash.update(&chunk);
        }
        file.write_all(&chunk)
            .await
            .map_err(|_| ImageError::Storage)?;
    }
    if let Some((hash, expected)) = hash.zip(expected) {
        crate::app_auth::profile::digest_matches(&expected, &hash.finalize().into())
            .map_err(ImageError::AppAuth)?;
    }
    let format = Format::detect(kind, &prefix)?;
    file.flush().await.map_err(|_| ImageError::Storage)?;
    file.rewind().await.map_err(|_| ImageError::Storage)?;
    Ok(Upload {
        kind,
        len,
        format,
        file: file.into_std().await,
        source,
    })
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

enum SpoolSource {
    #[cfg(target_os = "linux")]
    Anonymous,
    Named(NamedSpool),
}

struct NamedSpool {
    dir: OwnedFd,
    name: String,
}

impl Drop for NamedSpool {
    fn drop(&mut self) {
        let _ = unlinkat(&self.dir, self.name.as_str(), UnlinkatFlags::NoRemoveDir);
    }
}

#[cfg(target_os = "linux")]
fn proc_fd(file: &impl std::os::fd::AsRawFd) -> String {
    format!("/proc/self/fd/{}", file.as_raw_fd())
}

impl SpoolSource {
    fn link(&self, file: &File, dir: &OwnedFd, name: &str) -> nix::Result<()> {
        match self {
            #[cfg(target_os = "linux")]
            SpoolSource::Anonymous => linkat(
                nix::fcntl::AT_FDCWD,
                proc_fd(file).as_str(),
                dir,
                name,
                AtFlags::AT_SYMLINK_FOLLOW,
            ),
            SpoolSource::Named(source) => {
                let stat = fstat(file)?;
                let entry = fstatat(
                    &source.dir,
                    source.name.as_str(),
                    AtFlags::AT_SYMLINK_NOFOLLOW,
                )?;
                if (stat.st_dev, stat.st_ino) != (entry.st_dev, entry.st_ino) || entry.st_nlink != 1
                {
                    return Err(Errno::ESTALE);
                }
                linkat(
                    &source.dir,
                    source.name.as_str(),
                    dir,
                    name,
                    AtFlags::empty(),
                )
            }
        }
    }
}

fn check_state(dir: &OwnedFd, uid: u32) -> Result<()> {
    let stat = fstat(dir)?;
    ensure!(
        stat.st_uid == uid && stat.st_mode & 0o7777 == 0o700,
        "untrusted gateway state directory"
    );
    Ok(())
}

pub fn reap_orphans(state: &Path) -> usize {
    reap_spool_files(state, SystemTime::now())
}

fn reap_spool_files(state: &Path, now: SystemTime) -> usize {
    let uid = geteuid().as_raw();
    let Ok(dir) = open(state, DIR_FLAGS, Mode::empty()) else {
        return 0;
    };
    if check_state(&dir, uid).is_err() {
        return 0;
    }
    let mut removed = reap_spool_dir(&dir, &[RECEIVE_PREFIX, STAGING_PREFIX], uid, now);
    // Only the state directory's fallback storage is under gateway control.
    if let Ok(fallback) = openat(&dir, DIRECTORY, DIR_FLAGS, Mode::empty()) {
        if check_state(&fallback, uid).is_ok() {
            removed += reap_spool_dir(&fallback, &[STAGING_PREFIX], uid, now);
        }
    }
    removed
}

fn reap_spool_dir(dir: &OwnedFd, prefixes: &[&str], uid: u32, now: SystemTime) -> usize {
    let Ok(entries) = Dir::openat(dir, ".", DIR_FLAGS, Mode::empty()) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries {
        let Ok(entry) = entry else { break };
        let name = entry.file_name();
        if !prefixes.iter().any(|prefix| {
            name.to_bytes()
                .strip_prefix(prefix.as_bytes())
                .is_some_and(|suffix| {
                    suffix.len() == SPOOL_RANDOM_BYTES * 2
                        && suffix
                            .iter()
                            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                })
        }) {
            continue;
        }
        let owned_entry = || {
            fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)
                .ok()
                .filter(|stat| {
                    stat.st_uid == uid
                        && SFlag::from_bits_truncate(stat.st_mode) & SFlag::S_IFMT == SFlag::S_IFREG
                })
        };
        let Some(original) = owned_entry() else {
            continue;
        };
        let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK;
        let Ok(fd) = openat(dir, name, flags, Mode::empty()) else {
            continue;
        };
        let file = File::from(fd);
        let same_inode =
            |stat: FileStat| (stat.st_dev, stat.st_ino) == (original.st_dev, original.st_ino);
        if !fstat(&file).is_ok_and(same_inode) || !spool_expired(&file, now) {
            continue;
        }
        if owned_entry().is_some_and(same_inode)
            && unlinkat(dir, name, UnlinkatFlags::NoRemoveDir).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

fn spool_expired(file: &File, now: SystemTime) -> bool {
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    let expired = |time| {
        now.duration_since(time)
            .is_ok_and(|elapsed| elapsed > SPOOL_MAX_AGE)
    };
    metadata.modified().is_ok_and(expired) && metadata.created().map_or(true, expired)
}

fn open_spool(state: &Path) -> Result<(File, SpoolSource)> {
    // The configured state directory is private. Pin it before opening a spool file.
    let dir = open(state, DIR_FLAGS, Mode::empty())?;
    check_state(&dir, geteuid().as_raw())?;
    #[cfg(target_os = "linux")]
    if let Ok(fd) = openat(
        &dir,
        ".",
        OFlag::O_TMPFILE | OFlag::O_RDWR | OFlag::O_CLOEXEC,
        FILE_MODE,
    ) {
        // O_TMPFILE already creates a new inode. Adding O_EXCL would forbid linking it.
        // Following this procfs link does not require the capability used by AT_EMPTY_PATH.
        let stat = fstat(&fd)?;
        if fstatat(
            nix::fcntl::AT_FDCWD,
            proc_fd(&fd).as_str(),
            AtFlags::empty(),
        )
        .is_ok_and(|via_proc| (via_proc.st_dev, via_proc.st_ino) == (stat.st_dev, stat.st_ino))
        {
            fchmod(&fd, FILE_MODE)?;
            return Ok((File::from(fd), SpoolSource::Anonymous));
        }
    }
    open_named_spool(dir)
}

fn open_named_spool(dir: OwnedFd) -> Result<(File, SpoolSource)> {
    let name = format!("{RECEIVE_PREFIX}{}", random_hex::<SPOOL_RANDOM_BYTES>());
    let flags = (EXCLUSIVE - OFlag::O_WRONLY) | OFlag::O_RDWR;
    let fd = openat(&dir, name.as_str(), flags, FILE_MODE)?;
    let source = NamedSpool { dir, name };
    fchmod(&fd, FILE_MODE)?;
    Ok((File::from(fd), SpoolSource::Named(source)))
}

fn write_new(dir: &OwnedFd, name: &str, fd: OwnedFd, mut data: impl Read) -> Result<()> {
    let mut file = File::from(fd);
    let result = (|| {
        fchmod(&file, FILE_MODE)?;
        std::io::copy(&mut data, &mut file)?;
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
            write_new(dir, &temp, fd, b"*\n".as_slice())?;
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

pub fn store(cwd: Option<PathBuf>, state: &Path, mut upload: Upload) -> Result<StoredImage> {
    upload.file.sync_all()?;
    if let Some(cwd) = cwd {
        match store_in(&cwd, false, &mut upload) {
            Ok(stored) => return Ok(stored),
            Err(err) => log_storage_error("pane directory", &err),
        }
    }
    store_in(state, true, &mut upload).inspect_err(|err| log_storage_error("state directory", err))
}

pub async fn store_remote(
    remote: &Remote,
    cwd: Option<&Path>,
    upload: Upload,
) -> Result<StoredImage, ImageError> {
    let cwd = cwd.and_then(path_text).ok_or(ImageError::RemoteStorage)?;
    let name = name(upload.format, SystemTime::now());
    remote.store_image(cwd, &name, upload).await?;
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

fn store_in(base: &Path, used_fallback: bool, upload: &mut Upload) -> Result<StoredImage> {
    anyhow::ensure!(path_text(base).is_some(), "unusable image base path");
    let uid = geteuid().as_raw();
    let base_fd = open_base(base, uid)?;
    if used_fallback {
        check_state(&base_fd, uid)?;
    }
    let dir = private_directory(&base_fd, uid)?;
    ensure_ignore(&dir, uid)?;
    let name = name(upload.format, SystemTime::now());
    let path = base.join(DIRECTORY).join(&name);
    let path = path_text(&path).expect("validated base and ASCII file name");
    publish(&dir, &name, upload)?;
    Ok(StoredImage {
        path: path.into(),
        used_fallback,
    })
}

fn publish(dir: &OwnedFd, name: &str, upload: &mut Upload) -> Result<()> {
    match upload.source.link(&upload.file, dir, name) {
        Ok(()) => return Ok(()),
        Err(Errno::EXDEV) => (),
        Err(err) => return Err(err.into()),
    }
    upload.file.seek(SeekFrom::Start(0))?;
    let temp = format!("{STAGING_PREFIX}{}", random_hex::<SPOOL_RANDOM_BYTES>());
    let file = openat(dir, temp.as_str(), EXCLUSIVE, FILE_MODE)?;
    write_new(dir, &temp, file, &mut upload.file)?;
    let published = linkat(dir, temp.as_str(), dir, name, AtFlags::empty());
    unlinkat(dir, temp.as_str(), UnlinkatFlags::NoRemoveDir)?;
    published?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::Write,
        os::unix::fs::{symlink, DirBuilderExt, MetadataExt, PermissionsExt},
        time::UNIX_EPOCH,
    };

    use super::*;
    use futures_util::StreamExt;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

    fn state_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    fn png_upload((mut file, source): (File, SpoolSource)) -> Upload {
        file.write_all(PNG).unwrap();
        Upload {
            kind: Kind::Image,
            len: PNG.len(),
            format: Format::Png,
            file,
            source,
        }
    }

    fn spool_png(state: &Path) -> Upload {
        png_upload(open_spool(state).unwrap())
    }

    fn orphan_path(dir: &Path, prefix: &str, byte: u8) -> PathBuf {
        dir.join(format!(
            "{prefix}{}",
            hex::encode([byte; SPOOL_RANDOM_BYTES])
        ))
    }

    fn after_spool_max_age() -> SystemTime {
        SystemTime::now() + SPOOL_MAX_AGE + Duration::from_secs(1)
    }

    #[test]
    fn reaps_old_spools_in_state_and_fallback_directories() {
        let state = state_dir();
        let fallback = state.path().join(DIRECTORY);
        fs::DirBuilder::new().mode(0o700).create(&fallback).unwrap();
        let files = [
            orphan_path(state.path(), RECEIVE_PREFIX, 1),
            orphan_path(state.path(), STAGING_PREFIX, 2),
            orphan_path(&fallback, STAGING_PREFIX, 3),
        ];
        for file in &files {
            fs::write(file, PNG).unwrap();
        }
        assert_eq!(reap_spool_files(state.path(), after_spool_max_age()), 3);
        assert!(files.iter().all(|file| !file.exists()));
        assert_eq!(reap_spool_files(state.path(), after_spool_max_age()), 0);
    }

    #[test]
    fn keeps_recent_and_recently_modified_spools() {
        let state = state_dir();
        let received = orphan_path(state.path(), RECEIVE_PREFIX, 1);
        let staged = orphan_path(state.path(), STAGING_PREFIX, 2);
        fs::write(&received, PNG).unwrap();
        let file = File::create(&staged).unwrap();
        assert_eq!(reap_spool_files(state.path(), SystemTime::now()), 0);
        assert!(received.exists() && staged.exists());

        let next_start = after_spool_max_age();
        file.set_modified(next_start - Duration::from_secs(60))
            .unwrap();
        assert_eq!(reap_spool_files(state.path(), next_start), 1);
        assert!(!received.exists() && staged.exists());
    }

    #[test]
    fn reaping_ignores_symlinks_nonfiles_and_unrelated_names() {
        let state = state_dir();
        let unrelated = state.path().join(".receive-not-a-spool");
        fs::write(&unrelated, PNG).unwrap();
        let link = orphan_path(state.path(), RECEIVE_PREFIX, 1);
        symlink(&unrelated, &link).unwrap();
        let directory = orphan_path(state.path(), RECEIVE_PREFIX, 2);
        fs::create_dir(&directory).unwrap();
        let external = state_dir();
        let outside = orphan_path(external.path(), STAGING_PREFIX, 3);
        fs::write(&outside, PNG).unwrap();
        symlink(external.path(), state.path().join(DIRECTORY)).unwrap();
        assert_eq!(reap_spool_files(state.path(), after_spool_max_age()), 0);
        assert_eq!(fs::read_link(&link).unwrap(), unrelated);
        assert_eq!(fs::read(&unrelated).unwrap(), PNG);
        assert_eq!(fs::read(&outside).unwrap(), PNG);
        assert!(directory.is_dir());

        let owned = orphan_path(state.path(), RECEIVE_PREFIX, 4);
        fs::write(&owned, PNG).unwrap();
        let dir = open(state.path(), DIR_FLAGS, Mode::empty()).unwrap();
        assert_eq!(
            reap_spool_dir(
                &dir,
                &[RECEIVE_PREFIX],
                geteuid().as_raw() ^ 1,
                after_spool_max_age()
            ),
            0
        );
        assert!(owned.is_file());
    }

    #[test]
    fn image_format_uses_magic() {
        for (bytes, ext) in [
            (PNG, "png"),
            (b"\xff\xd8\xff", "jpg"),
            (b"GIF87a", "gif"),
            (b"GIF89a", "gif"),
            (b"RIFF0000WEBP", "webp"),
        ] {
            assert_eq!(Format::detect(Kind::Image, bytes).unwrap().extension(), ext);
        }
        for bytes in [b"".as_slice(), b"<svg/>", b"RIFF0000WAVE", &PNG[..7]] {
            assert!(matches!(
                Format::detect(Kind::Image, bytes),
                Err(ImageError::InvalidFormat(Kind::Image))
            ));
        }
    }

    fn ftyp(brand: &[u8; 4]) -> Vec<u8> {
        let mut out = 24u32.to_be_bytes().to_vec();
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(brand);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(brand);
        out.extend_from_slice(b"mp41");
        out
    }

    fn webm_head(doc: &[u8]) -> Vec<u8> {
        let mut header = vec![0x42, 0x82, 0x80 | doc.len() as u8];
        header.extend_from_slice(doc);
        let mut out = vec![0x1a, 0x45, 0xdf, 0xa3, 0x80 | header.len() as u8];
        out.extend(header);
        out
    }

    #[test]
    fn video_format_uses_container_markers() {
        for (bytes, ext) in [
            (ftyp(b"isom"), "mp4"),
            (ftyp(b"mp42"), "mp4"),
            (ftyp(b"qt  "), "mov"),
            (webm_head(b"webm"), "webm"),
            (webm_head(b"webm\0\0"), "webm"),
        ] {
            assert_eq!(
                Format::detect(Kind::Video, &bytes).unwrap().extension(),
                ext
            );
        }
        let mut padded = 8u32.to_be_bytes().to_vec();
        padded.extend_from_slice(b"free");
        padded.extend(ftyp(b"qt  "));
        assert_eq!(
            Format::detect(Kind::Video, &padded).unwrap().extension(),
            "mov"
        );
        for bytes in [
            webm_head(b"matroska"),
            ftyp(b"heic"),
            b"RIFF0000AVI LIST".to_vec(),
            PNG.to_vec(),
            ftyp(b"isom")[..12].to_vec(),
            Vec::new(),
        ] {
            assert!(matches!(
                Format::detect(Kind::Video, &bytes),
                Err(ImageError::InvalidFormat(Kind::Video))
            ));
        }
        assert!(matches!(
            Format::detect(Kind::Image, &ftyp(b"isom")),
            Err(ImageError::InvalidFormat(Kind::Image))
        ));
    }

    #[tokio::test]
    async fn receive_streams_limits_and_times_out() {
        let dir = state_dir();
        let chunk = Bytes::from(vec![0; 1024 * 1024]);
        let mut head = PNG.to_vec();
        head.resize(1024 * 1024, 0);
        let body = |tail: usize| {
            let items = std::iter::once(Ok::<_, std::io::Error>(Bytes::from(head.clone())))
                .chain(std::iter::repeat_n(chunk.clone(), tail).map(Ok));
            Body::from_stream(futures_util::stream::iter(items))
        };
        let upload = receive(
            dir.path(),
            body(31),
            Kind::Image,
            None,
            Duration::from_secs(5),
            None,
        )
        .await
        .unwrap();
        assert_eq!((upload.len, upload.format.extension()), (MAX_BYTES, "png"));
        let over = receive(
            dir.path(),
            body(32),
            Kind::Image,
            None,
            Duration::from_secs(5),
            None,
        )
        .await;
        assert!(matches!(over, Err(ImageError::TooLarge(Kind::Image))));
        let wrong = receive(
            dir.path(),
            body(1),
            Kind::Video,
            None,
            Duration::from_secs(5),
            None,
        )
        .await;
        assert!(matches!(wrong, Err(ImageError::InvalidFormat(Kind::Video))));
        let mut mp4 = ftyp(b"isom");
        mp4.resize(1024 * 1024, 0);
        let items = std::iter::once(Ok::<_, std::io::Error>(Bytes::from(mp4)))
            .chain(std::iter::repeat_n(chunk.clone(), 199).map(Ok));
        let big = receive(
            dir.path(),
            Body::from_stream(futures_util::stream::iter(items)),
            Kind::Video,
            None,
            Duration::from_secs(30),
            Some(Duration::from_secs(5)),
        )
        .await
        .unwrap();
        assert_eq!((big.len, big.format.extension()), (MAX_VIDEO_BYTES, "mp4"));
        drop((upload, big));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_video_stops_after_the_idle_limit() {
        let dir = state_dir();
        let mut video = ftyp(b"isom");
        video.resize(VIDEO_MIN_BYTES_PER_SEC, 0);
        let first = Ok::<_, std::io::Error>(Bytes::from(video));
        let stalled = futures_util::stream::iter([first]).chain(futures_util::stream::pending());
        let result = receive(
            dir.path(),
            Body::from_stream(stalled),
            Kind::Video,
            None,
            VIDEO_LIMIT,
            Some(VIDEO_IDLE),
        )
        .await;
        assert!(matches!(result, Err(ImageError::Timeout)));
    }

    #[tokio::test(start_paused = true)]
    async fn trickle_upload_does_not_reset_the_video_rate_deadline() {
        let dir = state_dir();
        let chunks = futures_util::stream::unfold(false, |started| async move {
            let data = if started {
                tokio::time::sleep(Duration::from_secs(29)).await;
                Bytes::from_static(b"x")
            } else {
                Bytes::from(ftyp(b"isom"))
            };
            Some((Ok::<_, std::io::Error>(data), true))
        });
        let started = Instant::now();
        let result = receive(
            dir.path(),
            Body::from_stream(chunks),
            Kind::Video,
            None,
            VIDEO_LIMIT,
            Some(VIDEO_IDLE),
        )
        .await;
        assert!(matches!(result, Err(ImageError::LowUploadRate)));
        assert!(started.elapsed() < Duration::from_secs(31));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn private_storage_uses_server_names_and_can_fall_back() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().canonicalize().unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        let cwd = state.join("한글 work");
        fs::create_dir(&cwd).unwrap();
        let local_upload = spool_png(&state);
        let local_inode = local_upload.file.metadata().unwrap().ino();
        let local = store(Some(cwd.clone()), &state, local_upload).unwrap();
        let fallback_upload = spool_png(&state);
        let fallback_inode = fallback_upload.file.metadata().unwrap().ino();
        let fallback = store(None, &state, fallback_upload).unwrap();
        assert!(!local.used_fallback);
        assert_eq!(local.reference(), format!("@\"{}\" ", local.path));
        assert!(fallback.used_fallback);
        for (stored, base, inode) in [(local, cwd, local_inode), (fallback, state, fallback_inode)]
        {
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
            assert_eq!(metadata.ino(), inode);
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
    fn named_spool_stays_private_and_links_without_overwriting() {
        let root = state_dir();
        let state = root.path().canonicalize().unwrap();
        let base = open_base(&state, geteuid().as_raw()).unwrap();
        let mut upload = png_upload(open_named_spool(base).unwrap());
        let source = match &upload.source {
            SpoolSource::Named(source) => state.join(&source.name),
            #[cfg(target_os = "linux")]
            _ => unreachable!(),
        };
        let original = fs::symlink_metadata(&source).unwrap();
        assert!(original.is_file());
        assert_eq!(original.mode() & 0o777, 0o600);
        assert_eq!(original.nlink(), 1);
        let base = open_base(&state, geteuid().as_raw()).unwrap();
        let dir = private_directory(&base, geteuid().as_raw()).unwrap();
        let dest = state.join(DIRECTORY).join("test.png");
        fs::write(&dest, b"untouched").unwrap();
        let err = publish(&dir, "test.png", &mut upload).unwrap_err();
        assert_eq!(err.downcast_ref::<Errno>(), Some(&Errno::EEXIST));
        assert_eq!(fs::read(&dest).unwrap(), b"untouched");
        fs::remove_file(&dest).unwrap();
        publish(&dir, "test.png", &mut upload).unwrap();
        drop(upload);
        assert!(!source.exists());
        let saved = fs::metadata(dest).unwrap();
        assert_eq!(
            (saved.dev(), saved.ino(), saved.nlink()),
            (original.dev(), original.ino(), 1)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cross_device_publication_copies_and_removes_staging_file() {
        let root = state_dir();
        let state = root.path().canonicalize().unwrap();
        let Some(target) = tempfile::tempdir_in("/dev/shm").ok() else {
            eprintln!("skipped: no writable /dev/shm available");
            return;
        };
        let cwd = target.path().canonicalize().unwrap();
        let upload = spool_png(&state);
        let original = upload.file.metadata().unwrap();
        if original.dev() == fs::metadata(&cwd).unwrap().dev() {
            eprintln!("skipped: /dev/shm and the state directory are on the same device");
            return;
        }
        let stored = store(Some(cwd.clone()), &state, upload).unwrap();
        assert!(!stored.used_fallback);
        let path = Path::new(&stored.path);
        assert_eq!(fs::read(path).unwrap(), PNG);
        let saved = fs::metadata(path).unwrap();
        assert_ne!(saved.dev(), original.dev());
        assert_eq!((saved.mode() & 0o777, saved.nlink()), (0o600, 1));
        assert_eq!(fs::read_dir(cwd.join(DIRECTORY)).unwrap().count(), 2);
        assert_eq!(fs::read_dir(state).unwrap().count(), 0);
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
        assert!(store(None, &state, spool_png(&state)).is_err());
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
        fs::remove_file(&private).unwrap();
        fs::create_dir(&private).unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(store(None, &state, spool_png(&state)).is_err());
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        let uid = geteuid().as_raw();
        assert!(private_directory(&open_base(&state, uid).unwrap(), uid ^ 1).is_err());
        let alias = state.join("alias");
        symlink(&destination, &alias).unwrap();
        assert!(store_in(&alias, false, &mut spool_png(&state)).is_err());
        let sentinel = state.join("sentinel");
        fs::write(&sentinel, b"unchanged").unwrap();
        symlink(&sentinel, private.join(IGNORE)).unwrap();
        assert!(store(None, &state, spool_png(&state)).is_err());
        fs::remove_file(private.join(IGNORE)).unwrap();
        fs::hard_link(&sentinel, private.join(IGNORE)).unwrap();
        assert!(store(None, &state, spool_png(&state)).is_err());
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
            let stored = store(Some(path.clone()), &state, spool_png(&state)).unwrap();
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
