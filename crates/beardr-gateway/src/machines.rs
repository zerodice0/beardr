use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{atomic::Ordering, Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use serde::Deserialize;

mod sharing;
use serde_json::{json, Value};
pub use sharing::{Readiness, ShareRow, Sharing};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::{watch, Semaphore},
    task::JoinSet,
    time::{interval, sleep, timeout, MissedTickBehavior},
};

use crate::{
    host::Herdr,
    image::{ImageError, Kind, Upload, VIDEO_LIMIT},
    plugin,
    push::{Notifications, RemoteStatuses},
};

pub const ALLOW: &str = "BEARDR_ALLOWED_MACHINES";
const REFRESH: Duration = Duration::from_secs(5);
/// How often the saved-machine catalog is read while nothing is shared and no
/// management list is being viewed. Policy checks keep the `REFRESH` cadence.
const IDLE_REFRESH: Duration = Duration::from_secs(60);
const COMMAND_LIMIT: Duration = Duration::from_secs(6);
const PROTOCOL: u64 = 22;
const HOST_PREFIX: &str = "ssh:";
const GENERATION_PREFIX: &str = "s";
const FAILURE_LIMIT: u8 = 2;
const POLICY_SIZE: u64 = 1024 * 1024;
pub const SHARE_WARNING: &str = "Sharing gives every paired device shell access to this machine.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineError {
    Unknown,
    Unavailable,
    Authentication,
    HostKey,
    SshVersion,
    HerdrMissing,
    TargetChanged,
    SessionRefused,
    Incompatible,
    HerdrVersion,
    NamedSession,
    StreamLocal,
    Disabled,
    Ambiguous,
    Catalog,
    Policy,
    Legacy,
    CheckBusy,
    CheckTimeout,
    PolicyChanged,
    AdminRequired,
}

impl MachineError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unknown => "unknown_host",
            Self::Unavailable => "machine_unavailable",
            Self::Authentication => "machine_auth_required",
            Self::HostKey => "machine_host_key_error",
            Self::SshVersion => "machine_ssh_unsupported",
            Self::HerdrMissing => "machine_herdr_missing",
            Self::TargetChanged => "machine_target_changed",
            Self::SessionRefused => "machine_session_refused",
            Self::Incompatible => "machine_incompatible",
            Self::HerdrVersion => "machine_herdr_unsupported",
            Self::NamedSession => "machine_named_session_required",
            Self::StreamLocal => "machine_streamlocal_unavailable",
            Self::Disabled => "machine_profile_disabled",
            Self::Ambiguous => "machine_name_ambiguous",
            Self::Catalog => "machine_catalog_unavailable",
            Self::Policy => "machine_policy_invalid",
            Self::Legacy => "machine_shared_by_env",
            Self::CheckBusy => "machine_check_busy",
            Self::CheckTimeout => "machine_check_timeout",
            Self::PolicyChanged => "machine_policy_changed",
            Self::AdminRequired => "machine_admin_required",
        }
    }
}

impl MachineError {
    pub fn help(self) -> &'static str {
        match self {
            Self::Unknown => "Check the saved profile ID or name in herdr machine list.",
            Self::Unavailable | Self::CheckTimeout => "Check that the SSH target is reachable, then retry.",
            Self::Authentication => "Configure a key or SSH agent that works with BatchMode=yes for the gateway account.",
            Self::HostKey => "Verify the SSH host key and register it in known_hosts for the gateway account.",
            Self::SshVersion => "Install OpenSSH 8.7 or later on the gateway host.",
            Self::HerdrMissing | Self::HerdrVersion => "Install herdr 0.9.5 on the remote host and restart the named session with it.",
            Self::NamedSession => "Start a named herdr session on the remote host and select that session in the saved profile.",
            Self::StreamLocal => "Allow local Unix-socket forwarding in sshd (AllowStreamLocalForwarding and key restrictions) and check the herdr socket.",
            Self::TargetChanged => "The SSH target or named session is not approved. Review it and confirm sharing again.",
            Self::SessionRefused | Self::Incompatible => "Check that the saved target and named session match a supported herdr server.",
            Self::Disabled => "Enable the saved profile in herdr first.",
            Self::Ambiguous => "More than one profile has this name. Use its profile ID.",
            Self::Catalog => "Check that herdr machine list --json works on the gateway host.",
            Self::Policy => "Check machines.json (mode 0600), BEARDR_ALLOWED_MACHINES and the gateway state directory.",
            Self::Legacy => "Remove this profile ID from BEARDR_ALLOWED_MACHINES before unsharing it here.",
            Self::CheckBusy => "Wait for the other machine checks to finish and retry.",
            Self::PolicyChanged => "The sharing policy changed during the check. Review the current policy and retry.",
            Self::AdminRequired => "Promote this paired device with beardr-gateway devices promote on the host.",
        }
    }

    pub fn report(self) -> Value {
        json!({"code": self.code(), "help": self.help()})
    }
}

impl std::fmt::Display for MachineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for MachineError {}

type MachineResult<T> = std::result::Result<T, MachineError>;

#[derive(Clone, Default)]
pub struct Policy {
    pub file: Option<PathBuf>,
    pub env_override: Option<OsString>,
    pub saved: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    pub target: String,
    pub session: String,
}

impl Destination {
    fn valid(&self) -> bool {
        safe_target(&self.target) && safe_session(&self.session) && self.session != "default"
    }
}

type SavedShares = BTreeMap<String, Option<Destination>>;

#[derive(Default, PartialEq, Eq)]
struct SharePolicy {
    legacy: BTreeSet<String>,
    saved: SavedShares,
}

impl SharePolicy {
    fn allowed(&self) -> BTreeSet<String> {
        self.legacy
            .iter()
            .cloned()
            .chain(
                self.saved
                    .iter()
                    .filter_map(|(id, dest)| dest.as_ref().map(|_| id.clone())),
            )
            .collect()
    }

    fn pin(&self, id: &str) -> Option<&Destination> {
        self.saved.get(id).and_then(Option::as_ref)
    }
}

pub fn profile_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Policy {
    fn legacy(&self) -> Result<BTreeSet<String>> {
        let values = match &self.env_override {
            Some(value) => value
                .to_str()
                .context("allowlist must be UTF-8")?
                .to_owned(),
            None => plugin::settings(self.file.as_deref())?
                .remove(ALLOW)
                .unwrap_or_default(),
        };
        if values.trim().is_empty() {
            return Ok(BTreeSet::new());
        }
        values
            .split(',')
            .map(|value| {
                let id = value.trim();
                ensure!(
                    profile_id(id),
                    "expected comma-separated herdr profile IDs in {ALLOW}"
                );
                Ok(id.to_owned())
            })
            .collect()
    }

    pub(crate) fn read(&self) -> Result<BTreeSet<String>> {
        self.snapshot().map(|policy| policy.allowed())
    }

    fn snapshot(&self) -> Result<SharePolicy> {
        Ok(SharePolicy {
            legacy: self.legacy()?,
            saved: self.saved()?,
        })
    }

    fn saved(&self) -> Result<SavedShares> {
        let Some(path) = &self.saved else {
            return Ok(BTreeMap::new());
        };
        use std::os::unix::fs::OpenOptionsExt;
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => return Err(error).context("open machines.json"),
        };
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.uid() == nix::unistd::geteuid().as_raw()
                && meta.mode() & 0o777 == 0o600,
            "machines.json must be a regular file owned by the gateway account with mode 0600"
        );
        let mut bytes = Vec::new();
        file.take(POLICY_SIZE + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= POLICY_SIZE,
            "machines.json is too large"
        );
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum FileFormat {
            Bound(SavedShares),
            Older(BTreeSet<String>),
        }
        let shares = match serde_json::from_slice(&bytes).context("decode machines.json")? {
            FileFormat::Bound(shares) => shares,
            FileFormat::Older(ids) => ids.into_iter().map(|id| (id, None)).collect(),
        };
        ensure!(
            shares
                .iter()
                .all(|(id, dest)| profile_id(id) && dest.as_ref().is_none_or(Destination::valid)),
            "invalid profile ID or destination in machines.json"
        );
        Ok(shares)
    }

    fn prepare(&self, shares: &SavedShares) -> Result<(tempfile::NamedTempFile, fs::File)> {
        let path = self.saved.as_ref().context("missing machines.json path")?;
        let parent = path.parent().context("missing machine state directory")?;
        let directory = fs::File::open(parent)?;
        let bytes = serde_json::to_vec(shares)?;
        ensure!(
            bytes.len() as u64 <= POLICY_SIZE,
            "machines.json is too large"
        );
        let mut file = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o600))
            .tempfile_in(parent)?;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        Ok((file, directory))
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
struct Profile {
    id: String,
    label: String,
    target: String,
    session: String,
    enabled: bool,
}

impl Profile {
    fn destination(&self) -> Destination {
        Destination {
            target: self.target.clone(),
            session: self.session.clone(),
        }
    }

    fn matches(&self, dest: &Destination) -> bool {
        self.target == dest.target && self.session == dest.session
    }
}

fn safe_target(target: &str) -> bool {
    // Permit the ssh:// scheme, but not path components or percent expansion
    // in user-configured ProxyCommand.
    let authority = target.strip_prefix("ssh://").unwrap_or(target);
    !authority.is_empty()
        && !authority.starts_with('-')
        && target.len() <= 255
        && authority
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@:[]".contains(&b))
}

fn safe_session(session: &str) -> bool {
    !session.is_empty()
        && session.len() <= 64
        && !matches!(session, "." | "..")
        && session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn safe_terminal(terminal: &str) -> bool {
    terminal.strip_prefix("term_").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.len() <= 64 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

fn socket_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b':' | b'%'))
}

async fn collect(mut pipe: impl AsyncRead + Unpin, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    (&mut pipe)
        .take(limit as u64 + 1)
        .read_to_end(&mut buf)
        .await?;
    tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
    Ok(buf)
}

struct CommandResult {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn command(cmd: Command, limit: usize) -> MachineResult<CommandResult> {
    command_io(cmd, limit, COMMAND_LIMIT, None).await
}

struct CommandInput {
    file: tokio::fs::File,
    idle: Option<Duration>,
    finish: Option<Duration>,
}

fn video_finish_limit(len: usize) -> Duration {
    // Allow for buffered data and a final sync on storage as slow as 2 MiB/s.
    // This allowance still shares the outer SSH deadline.
    Duration::from_secs(30 + len.div_ceil(2 * 1024 * 1024) as u64)
}

async fn command_io(
    mut cmd: Command,
    limit: usize,
    deadline: Duration,
    input: Option<CommandInput>,
) -> MachineResult<CommandResult> {
    let mut child = cmd
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| MachineError::Unavailable)?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdin = child.stdin.take();
    let finish = input.as_ref().and_then(|input| input.finish);
    let send = async move {
        match (stdin, input) {
            (Some(stdin), Some(input)) => transfer_file(input.file, stdin, input.idle).await,
            _ => Ok(()),
        }
    };
    let output =
        async { tokio::try_join!(child.wait(), collect(stdout, limit), collect(stderr, 8192)) };
    let (status, stdout, stderr, sent) = timeout(deadline, async {
        tokio::pin!(send, output);
        // Keep an early BrokenPipe as data so it cannot hide a remote exit status.
        let (result, sent) = tokio::select! {
            result = &mut output => (result?, send.await),
            sent = &mut send => {
                if sent.as_ref().is_err_and(|err| err.kind() == io::ErrorKind::TimedOut) {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                let result = match finish {
                    Some(finish) => timeout(finish, output).await?,
                    None => output.await,
                };
                (result?, sent)
            },
        };
        Ok::<_, io::Error>((result.0, result.1, result.2, sent))
    })
    .await
    .map_err(|_| MachineError::CheckTimeout)?
    .map_err(|_| MachineError::Unavailable)?;
    if stdout.len() > limit || (status.success() && sent.is_err()) {
        return Err(MachineError::Unavailable);
    }
    Ok(CommandResult {
        status,
        stdout,
        stderr,
    })
}

async fn transfer_file(
    mut input: impl AsyncRead + Unpin,
    mut output: impl tokio::io::AsyncWrite + Unpin,
    idle: Option<Duration>,
) -> io::Result<()> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = input.read(&mut buffer).await?;
        if count == 0 {
            return Ok(());
        }
        let mut remaining = &buffer[..count];
        while !remaining.is_empty() {
            let write = output.write(remaining);
            let count = match idle {
                Some(idle) => timeout(idle, write)
                    .await
                    .map_err(|_| io::ErrorKind::TimedOut)??,
                None => write.await?,
            };
            if count == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            remaining = &remaining[count..];
        }
    }
}

async fn catalog(binary: &OsStr) -> MachineResult<Vec<Profile>> {
    let mut cmd = Command::new(binary);
    cmd.args(["machine", "list", "--json"]);
    let output = command(cmd, 1024 * 1024).await?;
    if !output.status.success() {
        return Err(MachineError::Unavailable);
    }
    serde_json::from_slice(&output.stdout).map_err(|_| MachineError::Unavailable)
}

pub struct Remote {
    ssh: OsString,
    control: PathBuf,
    session: String,
    binary: String,
    pub graphics_socket: Option<PathBuf>,
    pub platform: &'static str,
    pub retired: watch::Receiver<Option<MachineError>>,
}

impl Remote {
    #[cfg(test)]
    pub(crate) fn test_attach(ssh: OsString) -> (Arc<Self>, watch::Sender<Option<MachineError>>) {
        let (retire, retired) = watch::channel(None);
        let remote = Self {
            ssh,
            control: PathBuf::from("unused-test-control"),
            session: "test".into(),
            binary: "herdr".into(),
            graphics_socket: None,
            platform: "linux",
            retired,
        };
        (Arc::new(remote), retire)
    }

    pub fn generation(&self) -> &Path {
        &self.control
    }

    pub async fn closed(&self) -> MachineError {
        let mut rx = self.retired.clone();
        let error = rx.wait_for(Option::is_some).await;
        error
            .ok()
            .and_then(|state| *state)
            .unwrap_or(MachineError::Unavailable)
    }

    pub fn error(&self) -> Option<MachineError> {
        self.retired.borrow().or_else(|| {
            self.retired
                .has_changed()
                .is_err()
                .then_some(MachineError::Unavailable)
        })
    }

    pub async fn store_image(
        &self,
        cwd: &str,
        name: &str,
        upload: Upload,
    ) -> Result<(), ImageError> {
        let mut cmd = mux(&self.ssh, &self.control);
        cmd.args(["-T", "--", "beardr.invalid"]).arg(format!(
            "/bin/sh -c 'exec python3 -I -S -c \"$@\"' beardr {} {} {} {}",
            shell_quote(include_str!("remote_image.py")),
            shell_quote(cwd),
            shell_quote(name),
            upload.len,
        ));
        let limit = match upload.kind {
            Kind::Image => Duration::from_secs(90),
            Kind::Video => VIDEO_LIMIT,
        };
        let input = CommandInput {
            file: tokio::fs::File::from_std(upload.file),
            idle: upload.kind.idle(),
            finish: (upload.kind == Kind::Video).then(|| video_finish_limit(upload.len)),
        };
        let result = tokio::select! {
            biased;
            error = self.closed() => return Err(ImageError::Machine(error)),
            result = command_io(cmd, 128, limit, Some(input)) => result,
        };
        if let Some(error) = self.error() {
            return Err(ImageError::Machine(error));
        }
        let output = result.map_err(|_| ImageError::RemoteStorage)?;
        match output.status.code() {
            Some(0) if output.stdout.strip_suffix(b"\n") == Some(name.as_bytes()) => Ok(()),
            Some(126 | 127) => Err(ImageError::RemoteHelper),
            Some(255) => Err(ImageError::Machine(classify_stderr(&output.stderr))),
            _ => Err(ImageError::RemoteStorage),
        }
    }

    pub fn attach(&self, terminal: &str, takeover: bool) -> Result<Command> {
        ensure!(safe_terminal(terminal), "invalid remote terminal ID");
        let mut cmd = mux(&self.ssh, &self.control);
        // These arguments come from the saved profile and a fresh RPC response,
        // not from the browser. Both use a restricted shell-safe alphabet.
        cmd.args(["-tt", "-e", "none", "--", "beardr.invalid"])
            .arg(format!(
                "/bin/sh -c 'exec \"$@\"' beardr {} --session {} terminal attach {}{}",
                shell_quote(&self.binary),
                shell_quote(&self.session),
                shell_quote(terminal),
                if takeover { " --takeover" } else { "" }
            ));
        Ok(cmd)
    }
}

fn mux(binary: &OsStr, control: &Path) -> Command {
    let mut cmd = Command::new(binary);
    // Mux commands have no reason to read user config or know the SSH target.
    // If the socket disappears, ProxyCommand prevents a direct connection.
    cmd.env("LC_ALL", "C")
        .args([
            "-F",
            "/dev/null",
            "-oBatchMode=yes",
            "-oControlMaster=no",
            "-oProxyCommand=false",
            "-oForwardAgent=no",
            "-oForwardX11=no",
            "-S",
        ])
        .arg(control);
    cmd
}

// Called under the gateway's state lock, before starting any new master.
pub async fn reap_orphans(state: &Path, ssh: &OsStr) -> Result<()> {
    for item in fs::read_dir(state)? {
        let item = item?;
        let name = item.file_name();
        let Some(suffix) = name
            .as_encoded_bytes()
            .strip_prefix(GENERATION_PREFIX.as_bytes())
        else {
            continue;
        };
        if suffix.len() != 6 || !suffix.iter().all(u8::is_ascii_alphanumeric) {
            continue;
        }
        let dir = item.path();
        let metadata = fs::symlink_metadata(&dir)?;
        if !metadata.is_dir()
            || metadata.uid() != nix::unistd::geteuid().as_raw()
            || metadata.mode() & 0o777 != 0o700
        {
            continue;
        }
        let control = dir.join("c");
        match fs::symlink_metadata(&control) {
            Ok(meta) if meta.file_type().is_socket() && meta.uid() == metadata.uid() => {
                let mut exit = mux(ssh, &control);
                exit.args(["-O", "exit", "--", "beardr.invalid"]);
                if !command(exit, 8192)
                    .await
                    .is_ok_and(|reply| reply.status.success())
                {
                    // A dead master can leave its socket behind (e.g. SIGKILL).
                    // Do not unlink a live control socket if the exit request failed.
                    let check = timeout(
                        Duration::from_millis(500),
                        tokio::net::UnixStream::connect(&control),
                    )
                    .await;
                    ensure!(
                        matches!(check, Ok(Err(err)) if matches!(err.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound)),
                        "could not close an orphaned gateway SSH master"
                    );
                }
            }
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

fn classify_stderr(stderr: &[u8]) -> MachineError {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if text.contains("host key verification failed")
        || text.contains("remote host identification has changed")
        || text.contains("no matching host key type found")
    {
        MachineError::HostKey
    } else if text.contains("bad configuration option: forkafterauthentication") {
        MachineError::SshVersion
    } else if text.contains("permission denied (")
        || text.contains("agent refused operation")
        || text.contains("too many authentication failures")
        || text.contains("authentication failed")
    {
        MachineError::Authentication
    } else {
        MachineError::Unavailable
    }
}

struct Master {
    child: Child,
    diagnostic: tokio::task::JoinHandle<std::io::Result<Vec<u8>>>,
}

impl Master {
    fn spawn(ssh: &OsStr, target: &str, control: &Path) -> MachineResult<Self> {
        let mut cmd = Command::new(ssh);
        #[cfg(target_os = "linux")]
        {
            let parent = unsafe { nix::libc::getpid() };
            // Also check for death between fork and installing the signal.
            unsafe {
                cmd.pre_exec(move || {
                    if nix::libc::prctl(nix::libc::PR_SET_PDEATHSIG, nix::libc::SIGTERM) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    if nix::libc::getppid() != parent {
                        return Err(io::Error::from_raw_os_error(nix::libc::ESRCH));
                    }
                    Ok(())
                });
            }
        }
        let mut child = cmd
            .env("LC_ALL", "C")
            .args([
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oUpdateHostKeys=no",
                "-oVerifyHostKeyDNS=no",
                "-oAddKeysToAgent=no",
                "-oForwardAgent=no",
                "-oForwardX11=no",
                "-oClearAllForwardings=yes",
                "-oTunnel=no",
                "-oStreamLocalBindMask=0177",
                "-oRemoteCommand=none",
                "-oPermitLocalCommand=no",
                "-oControlPersist=no",
                "-oForkAfterAuthentication=no",
                "-oConnectTimeout=5",
                "-oServerAliveInterval=5",
                "-oServerAliveCountMax=2",
                "-M",
                "-N",
                "-S",
            ])
            .arg(control)
            .args(["--", target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| MachineError::Unavailable)?;
        let stderr = child.stderr.take().unwrap();
        Ok(Self {
            child,
            diagnostic: tokio::spawn(collect(stderr, 8192)),
        })
    }

    async fn failure(&mut self) -> MachineError {
        match timeout(Duration::from_millis(250), &mut self.diagnostic).await {
            Ok(Ok(Ok(stderr))) => classify_stderr(&stderr),
            _ => MachineError::Unavailable,
        }
    }

    async fn close(&mut self) {
        // SIGTERM gives OpenSSH a chance to clean up configured proxy children.
        if let Some(pid) = self.child.id() {
            unsafe {
                nix::libc::kill(pid as i32, nix::libc::SIGTERM);
            }
        }
        if timeout(Duration::from_millis(500), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }
}

impl Drop for Master {
    fn drop(&mut self) {
        self.diagnostic.abort();
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

// The login shell parses only the /bin/sh invocation and quoted arguments.
// Include the fixed installation locations used by herdr's own SSH discovery.
const DISCOVER: &str = r#"
usable() { case "$1" in /*) [ -f "$1" ] && [ -x "$1" ]; ;; *) return 1;; esac; }
binary=$(command -v herdr)
if ! usable "$binary"; then
    home=${HOME:-}
    user=${USER:-}
    version=0.9.5
    binary=
    for candidate in \
        "${home:+$home/.local/bin/herdr}" \
        "${home:+$home/.linuxbrew/bin/herdr}" \
        /opt/homebrew/bin/herdr /usr/local/bin/herdr /usr/bin/herdr \
        /home/linuxbrew/.linuxbrew/bin/herdr \
        "${home:+$home/.local/share/mise/installs/herdr/$version/bin/herdr}" \
        "${home:+$home/.local/share/mise/installs/herdr/$version/herdr}" \
        "${home:+$home/.local/share/mise/installs/github-ogulcancelik-herdr/$version/herdr}" \
        "${home:+$home/.nix-profile/bin/herdr}" \
        "${user:+/etc/profiles/per-user/$user/bin/herdr}" \
        /nix/var/nix/profiles/default/bin/herdr /run/current-system/sw/bin/herdr
    do
        if usable "$candidate"; then binary=$candidate; break; fi
    done
    [ -n "$binary" ] || exit 127
fi
printf '%s\n' "$binary" && uname -sr && "$binary" --version && exec "$binary" --session "$1" status server --json
"#;

async fn discover(
    profile: &Profile,
    ssh: &OsStr,
    control: &Path,
    socket: &Path,
) -> MachineResult<(&'static str, String, PathBuf)> {
    while !std::fs::symlink_metadata(control).is_ok_and(|meta| meta.file_type().is_socket()) {
        sleep(Duration::from_millis(50)).await;
    }
    let mut info = mux(ssh, control);
    info.args(["-T", "--", "beardr.invalid"]).arg(format!(
        "/bin/sh -c {} beardr {}",
        shell_quote(DISCOVER),
        shell_quote(&profile.session)
    ));
    let output = command(info, 65536).await?;
    if !output.status.success() {
        return Err(match output.status.code() {
            Some(127) => MachineError::HerdrMissing,
            Some(126) => MachineError::Incompatible,
            _ => classify_stderr(&output.stderr),
        });
    }
    let mut lines = output.stdout.splitn(4, |b| *b == b'\n');
    let binary = lines
        .next()
        .and_then(|line| std::str::from_utf8(line).ok())
        .filter(|line| {
            line.starts_with('/')
                && line.len() <= 4096
                && !line.chars().any(|c| c.is_control() || c == '\\')
        })
        .ok_or(MachineError::Incompatible)?;
    let os = String::from_utf8_lossy(lines.next().ok_or(MachineError::Incompatible)?)
        .to_ascii_lowercase();
    if lines.next() != Some(b"herdr 0.9.5") {
        return Err(MachineError::HerdrVersion);
    }
    let status = lines.next().ok_or(MachineError::Incompatible)?;
    let platform = if os.starts_with("darwin ") {
        "macos"
    } else if os.starts_with("linux ") && os.contains("microsoft") {
        "wsl"
    } else if os.starts_with("linux ") {
        "linux"
    } else {
        return Err(MachineError::Incompatible);
    };
    let status: Value = serde_json::from_slice(status).map_err(|_| MachineError::Incompatible)?;
    if status["running"] == false || !same_session(&status["session"], &profile.session) {
        return Err(MachineError::NamedSession);
    }
    if status["running"] != true || status["compatible"] != true || !supported(&status) {
        return Err(MachineError::HerdrVersion);
    }
    let remote = status["socket"]
        .as_str()
        .map(PathBuf::from)
        .filter(|p| p.as_os_str().len() <= 107 && socket_path(p))
        .ok_or(MachineError::Incompatible)?;
    forward_socket(ssh, control, socket, &remote).await?;
    Ok((platform, binary.into(), remote))
}

async fn forward_socket(
    ssh: &OsStr,
    control: &Path,
    local: &Path,
    remote: &Path,
) -> MachineResult<()> {
    let mut spec = local.as_os_str().to_os_string();
    spec.push(":");
    spec.push(remote.as_os_str());
    let mut forward = mux(ssh, control);
    forward
        .args(["-O", "forward", "-L"])
        .arg(spec)
        .args(["--", "beardr.invalid"]);
    let output = command(forward, 8192).await?;
    if !output.status.success() {
        return Err(MachineError::StreamLocal);
    }
    Ok(())
}

/// herdr reports its default session as `"session": null`, while saved
/// machine profiles name it `default`.
fn same_session(reported: &Value, profile: &str) -> bool {
    match reported {
        Value::Null => profile == "default",
        Value::String(name) => name == profile,
        _ => false,
    }
}

pub fn supported(reply: &Value) -> bool {
    reply["protocol"] == PROTOCOL && reply["version"].as_str().is_some_and(|v| v == "0.9.5")
}

#[derive(Default)]
struct Cache {
    state: Option<MachineError>,
    last_list: Option<u64>,
    close_revision: u64,
    panes: Vec<Value>,
    herdr: Option<Herdr>,
    retire: Option<watch::Sender<Option<MachineError>>>,
    platform: Option<&'static str>,
    stale: bool,
}

struct Entry {
    profile: Profile,
    label: Mutex<String>,
    cache: Mutex<Cache>,
    stop: watch::Sender<bool>,
    notifications: Arc<Notifications>,
}

impl Entry {
    fn stop(&self) {
        self.stop.send_replace(true);
        let mut cache = self.cache.lock().unwrap();
        self.notifications
            .forget(&format!("{HOST_PREFIX}{}", self.profile.id));
        self.disconnect(&mut cache, MachineError::Unknown);
    }

    fn disconnected(&self, error: MachineError) {
        let mut cache = self.cache.lock().unwrap();
        if !*self.stop.borrow() {
            self.disconnect(&mut cache, error);
        }
    }

    fn disconnect(&self, cache: &mut Cache, error: MachineError) {
        self.notifications
            .clear_blocked(&format!("{HOST_PREFIX}{}", self.profile.id), None);
        if let Some(retire) = cache.retire.take() {
            retire.send_replace(Some(error));
        }
        cache.herdr = None;
        cache.stale = cache.last_list.is_some();
        cache.state = Some(error);
    }
}

#[derive(Default)]
struct Registry {
    entries: BTreeMap<String, Arc<Entry>>,
    legacy_pins: BTreeMap<String, Destination>,
    policy: SharePolicy,
    revision: u64,
    allowed: BTreeSet<String>,
    known: Vec<Profile>,
    policy_error: Option<String>,
    catalog_failures: u8,
    /// When the catalog command last finished, whether or not it succeeded.
    catalog_at: Option<Instant>,
}

impl Registry {
    /// With no allowed ID and no running entry the catalog only feeds the
    /// management list and the status report; it cannot revoke anything.
    fn idle(&self) -> bool {
        self.allowed.is_empty() && self.entries.is_empty()
    }

    fn catalog_age(&self) -> Option<Duration> {
        self.catalog_at.map(|at| at.elapsed())
    }
}

/// Catalog polling intervals of the registry loop.
#[derive(Clone, Copy)]
struct Cadence {
    tick: Duration,
    idle: Duration,
}

impl Cadence {
    const DEFAULT: Self = Self {
        tick: REFRESH,
        idle: IDLE_REFRESH,
    };
}

#[derive(Default)]
pub struct Machines(Mutex<Registry>, Arc<Notifications>);

impl Cache {
    fn status(&self) -> &'static str {
        match self.state {
            Some(MachineError::Authentication) => "auth_required",
            Some(MachineError::HostKey) => "host_key_error",
            Some(MachineError::SshVersion) => "ssh_unsupported",
            Some(MachineError::HerdrMissing) => "herdr_missing",
            Some(MachineError::TargetChanged) => "target_changed",
            Some(MachineError::Incompatible | MachineError::HerdrVersion) => "incompatible",
            Some(_) => "unavailable",
            None if self.herdr.is_some() => "connected",
            None => "connecting",
        }
    }
}

impl Machines {
    pub fn new(notifications: Arc<Notifications>) -> Self {
        Self(Mutex::default(), notifications)
    }

    #[cfg(test)]
    pub(crate) fn add_test_route(&self, id: &str, herdr: Herdr, panes: Vec<Value>) {
        let mut registry = self.0.lock().unwrap();
        registry.entries.insert(
            id.into(),
            Arc::new(Entry {
                profile: Profile {
                    id: id.into(),
                    label: id.into(),
                    target: "test.invalid".into(),
                    session: "test".into(),
                    enabled: true,
                },
                label: Mutex::new(id.into()),
                cache: Mutex::new(Cache {
                    herdr: Some(herdr),
                    panes,
                    ..Default::default()
                }),
                stop: watch::channel(false).0,
                notifications: self.1.clone(),
            }),
        );
    }

    pub fn route(&self, host: &str) -> MachineResult<Herdr> {
        let id = host
            .strip_prefix(HOST_PREFIX)
            .filter(|id| profile_id(id))
            .ok_or(MachineError::Unknown)?;
        let entries = self.0.lock().unwrap();
        let entry = entries.entries.get(id).ok_or(MachineError::Unknown)?;
        let cache = entry.cache.lock().unwrap();
        if cache.stale {
            return Err(cache.state.unwrap_or(MachineError::Unavailable));
        }
        cache
            .herdr
            .clone()
            .ok_or(cache.state.unwrap_or(MachineError::Unavailable))
    }

    pub fn remove_closed_panes(&self, host: &str, route: &Herdr, terminal_ids: &[&str]) {
        let Some(id) = host.strip_prefix(HOST_PREFIX) else {
            return;
        };
        let registry = self.0.lock().unwrap();
        if let Some(entry) = registry.entries.get(id) {
            let mut cache = entry.cache.lock().unwrap();
            if cache
                .herdr
                .as_ref()
                .is_some_and(|herdr| herdr.socket == route.socket)
            {
                cache.close_revision = cache.close_revision.wrapping_add(1);
                cache.panes.retain(|pane| {
                    !pane["terminalId"]
                        .as_str()
                        .is_some_and(|id| terminal_ids.contains(&id))
                });
            }
        }
    }

    /// Replaces the cached pane list with a fresh read after a change made through `route`.
    /// A failed read keeps the cache; the regular poll corrects it within seconds.
    pub async fn refresh_panes(&self, host: &str, route: &Herdr) {
        let Some(id) = host
            .strip_prefix(HOST_PREFIX)
            .filter(|_| route.remote.is_some())
        else {
            return;
        };
        let Ok((_, display)) = route.remote_list(host).await else {
            return;
        };
        let registry = self.0.lock().unwrap();
        if let Some(entry) = registry.entries.get(id) {
            let mut cache = entry.cache.lock().unwrap();
            if !cache.stale
                && cache
                    .herdr
                    .as_ref()
                    .is_some_and(|herdr| herdr.socket == route.socket)
            {
                // An in-flight poll may hold a list from before the change; make it read again.
                cache.close_revision = cache.close_revision.wrapping_add(1);
                cache.panes = display;
            }
        }
    }

    pub fn status(&self) -> String {
        use std::fmt::Write;

        let registry = self.0.lock().unwrap();
        let mut output = String::new();
        if let Some(error) = &registry.policy_error {
            let _ = writeln!(output, "Machine policy error: {error}");
        }
        if registry.catalog_failures > 0 {
            let effect = if registry.catalog_failures < FAILURE_LIMIT {
                "retaining previous profiles"
            } else {
                "remote connections closed"
            };
            let _ = writeln!(
                output,
                "Saved herdr machine catalog unavailable ({effect})."
            );
        }
        for row in registry.known.iter().filter(|row| profile_id(&row.id)) {
            let state = if !row.enabled {
                "disabled".into()
            } else if let Some(entry) = registry.entries.get(&row.id) {
                let cache = entry.cache.lock().unwrap();
                format!(
                    "allowed; {}{}",
                    cache.status(),
                    if cache.stale { "; stale" } else { "" }
                )
            } else if registry.allowed.contains(&row.id) {
                "allowed; unavailable".into()
            } else if registry.policy.saved.get(&row.id) == Some(&None) {
                "approval required; run machines share".into()
            } else {
                "not shared".into()
            };
            let _ = writeln!(output, "  {}  {:?}  ({state})", row.id, row.label);
        }
        for id in &registry.allowed {
            if !registry.known.iter().any(|row| &row.id == id) {
                let _ = writeln!(output, "  {id}  (allowed; not found in catalog)");
            }
        }
        output
    }

    pub fn hosts(&self) -> Vec<Value> {
        self.0.lock().unwrap().entries.values().map(|entry| {
            let state = entry.cache.lock().unwrap();
            json!({"id":format!("{HOST_PREFIX}{}", entry.profile.id), "label":*entry.label.lock().unwrap(),
                "platform":state.platform, "status":state.status(), "updatedAt":state.last_list,
                "stale":state.stale})
        }).collect()
    }

    pub fn panes(&self) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .entries
            .values()
            .flat_map(|entry| {
                let label = entry.label.lock().unwrap().clone();
                let mut panes = entry.cache.lock().unwrap().panes.clone();
                for pane in &mut panes {
                    pane["host"]["label"] = json!(label);
                }
                panes
            })
            .collect()
    }

    /// Remote panes and host rows from one pass over the registry, taking each
    /// entry's cache once so a pane never disagrees with its host's status.
    pub fn catalog(&self) -> (Vec<Value>, Vec<Value>) {
        let registry = self.0.lock().unwrap();
        let mut panes = Vec::new();
        let mut hosts = Vec::new();
        for entry in registry.entries.values() {
            let label = entry.label.lock().unwrap().clone();
            let state = entry.cache.lock().unwrap();
            hosts.push(
                json!({"id":format!("{HOST_PREFIX}{}", entry.profile.id), "label":label,
                "platform":state.platform, "status":state.status(), "updatedAt":state.last_list,
                "stale":state.stale}),
            );
            for mut pane in state.panes.clone() {
                pane["host"]["label"] = json!(label);
                panes.push(pane);
            }
        }
        (panes, hosts)
    }

    fn reconcile(&self, profiles: Vec<Profile>) -> Vec<Arc<Entry>> {
        let mut registry = self.0.lock().unwrap();
        let mut desired = BTreeMap::new();
        for profile in profiles
            .into_iter()
            .filter(|row| row.enabled && profile_id(&row.id) && registry.allowed.contains(&row.id))
        {
            desired.insert(profile.id.clone(), profile);
        }
        registry.entries.retain(|id, entry| {
            let same = desired.get(id).is_some_and(|profile| {
                profile.target == entry.profile.target && profile.session == entry.profile.session
            });
            if same {
                *entry.label.lock().unwrap() = desired.remove(id).unwrap().label;
            } else {
                entry.stop();
            }
            same
        });
        desired
            .into_values()
            .filter_map(|profile| {
                let changed = if let Some(pin) = registry.pin(&profile.id) {
                    !profile.matches(pin)
                } else {
                    registry
                        .legacy_pins
                        .insert(profile.id.clone(), profile.destination());
                    false
                };
                let (stop, _) = watch::channel(false);
                let entry = Arc::new(Entry {
                    label: Mutex::new(profile.label.clone()),
                    profile,
                    cache: Mutex::default(),
                    stop,
                    notifications: self.1.clone(),
                });
                registry
                    .entries
                    .insert(entry.profile.id.clone(), entry.clone());
                if changed {
                    entry.disconnected(MachineError::TargetChanged);
                    None
                } else {
                    Some(entry)
                }
            })
            .collect()
    }

    /// Stores a catalog result. Returns the profiles to reconcile, or `None`
    /// while a failure is still within the tolerated count.
    fn record_catalog(&self, result: MachineResult<Vec<Profile>>) -> Option<Vec<Profile>> {
        let mut registry = self.0.lock().unwrap();
        registry.catalog_at = Some(Instant::now());
        match result {
            Ok(rows) => {
                registry.catalog_failures = 0;
                registry.known.clone_from(&rows);
                Some(rows)
            }
            Err(_) => {
                registry.catalog_failures = registry.catalog_failures.saturating_add(1);
                (registry.catalog_failures >= FAILURE_LIMIT).then(Vec::new)
            }
        }
    }

    /// True when nothing depends on the catalog and the last read is recent
    /// enough for the idle cadence.
    fn idle_catalog_fresh(&self, limit: Duration) -> bool {
        let registry = self.0.lock().unwrap();
        registry.idle() && registry.catalog_age().is_some_and(|age| age < limit)
    }

    /// True when the gateway is idle and a viewer would see a catalog older
    /// than `max_age`. A busy gateway keeps the catalog fresh on its own.
    fn idle_catalog_stale(&self, max_age: Duration) -> bool {
        let registry = self.0.lock().unwrap();
        registry.idle() && registry.catalog_age().is_none_or(|age| age >= max_age)
    }

    /// Makes the last catalog read look `age` old.
    #[cfg(test)]
    pub(crate) fn age_catalog(&self, age: Duration) {
        self.0.lock().unwrap().catalog_at = Some(Instant::now() - age);
    }

    pub async fn run(&self, sharing: Arc<Sharing>, stop: watch::Receiver<bool>) {
        self.run_with(sharing, stop, Cadence::DEFAULT).await
    }

    async fn run_with(
        &self,
        sharing: Arc<Sharing>,
        mut stop: watch::Receiver<bool>,
        cadence: Cadence,
    ) {
        enum Trigger {
            Tick,
            Changed,
            Demand,
        }
        let mut workers = JoinSet::new();
        let mut changed = sharing.changed.subscribe();
        let mut tick = interval(cadence.tick);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let permits = Arc::new(Semaphore::new(4));
        sharing.loop_active.store(true, Ordering::Release);
        loop {
            tokio::select! {
                _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => break,
                _ = workers.join_next(), if !workers.is_empty() => {},
                trigger = async { tokio::select! {
                    _ = tick.tick() => Trigger::Tick,
                    _ = changed.changed() => Trigger::Changed,
                    _ = sharing.demand.notified() => Trigger::Demand,
                } } => {
                    // Revoke removed IDs before waiting on the catalog command.
                    sharing.refresh_policy(self).await;
                    // The policy check above stays on every tick. Only the catalog
                    // read is skipped, and only while it cannot affect any access.
                    let skip = match trigger {
                        Trigger::Tick => self.idle_catalog_fresh(cadence.idle),
                        Trigger::Changed => false,
                        // A request found the idle catalog stale; it may have been
                        // refreshed since, in which case the waiter can proceed.
                        Trigger::Demand => !self.idle_catalog_stale(cadence.tick),
                    };
                    if skip {
                        if matches!(trigger, Trigger::Demand) {
                            sharing.catalog_done.send_modify(|count| *count += 1);
                        }
                        continue;
                    }
                    let result = tokio::select! {
                        _ = stop.wait_for(|stopped| *stopped) => break,
                        _ = changed.changed() => { tick.reset_immediately(); continue; }
                        rows = catalog(&sharing.herdr) => rows,
                    };
                    let rows = self.record_catalog(result);
                    sharing.catalog_done.send_modify(|count| *count += 1);
                    let Some(rows) = rows else { continue };
                    for entry in self.reconcile(rows) {
                        workers.spawn(worker(entry, sharing.state.clone(), sharing.ssh.clone(), permits.clone()));
                    }
                }
            }
        }
        sharing.loop_active.store(false, Ordering::Release);
        self.reconcile(Vec::new());
        while workers.join_next().await.is_some() {}
    }
}

async fn worker(entry: Arc<Entry>, state: PathBuf, ssh: OsString, permits: Arc<Semaphore>) {
    let mut stop = entry.stop.subscribe();
    if !safe_target(&entry.profile.target) || !safe_session(&entry.profile.session) {
        entry.disconnected(MachineError::Incompatible);
        return;
    }
    let mut retry = 0u32;
    loop {
        let mut was_ready = false;
        let error = generation(&entry, &state, &ssh, &permits, &mut stop, &mut was_ready).await;
        entry.disconnected(error);
        // Authentication and host-key errors require an operator, not repeated
        // attempts that can trip upstream lockouts. Old clients cannot recover
        // without an upgrade. Replacing the entry or restarting enables a retry.
        if matches!(
            error,
            MachineError::Authentication | MachineError::HostKey | MachineError::SshVersion
        ) {
            return;
        }
        if was_ready {
            retry = 0;
        }
        let delay = (2u64 << retry.min(5)).min(60);
        retry = retry.saturating_add(1);
        let jitter = Duration::from_millis(u64::from(rand::random::<u8>()));
        tokio::select! {
            _ = stop.wait_for(|s| *s) => return,
            _ = sleep(Duration::from_secs(delay) + jitter) => {},
        }
    }
}

async fn generation(
    entry: &Entry,
    state: &Path,
    ssh: &OsStr,
    permits: &Semaphore,
    stop: &mut watch::Receiver<bool>,
    was_ready: &mut bool,
) -> MachineError {
    let permit = tokio::select! {
        biased;
        _ = stop.wait_for(|s| *s) => return MachineError::Unknown,
        permit = permits.acquire() => permit.unwrap(),
    };
    let Ok(dir) = tempfile::Builder::new()
        .prefix(GENERATION_PREFIX)
        .rand_bytes(6)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(state)
    else {
        return MachineError::Unavailable;
    };
    let control = dir.path().join("c");
    let socket = dir.path().join("a");
    if !socket_path(&control) || control.as_os_str().len() > 90 {
        return MachineError::Unavailable;
    }
    let mut master = match Master::spawn(ssh, &entry.profile.target, &control) {
        Ok(master) => master,
        Err(error) => return error,
    };
    let outcome: MachineResult<()> = async {
        let (platform, binary, remote_api) = tokio::select! {
            biased;
            _ = async { let _ = stop.wait_for(|s| *s).await; } => return Err(MachineError::Unknown),
            _ = master.child.wait() => return Err(master.failure().await),
            result = timeout(COMMAND_LIMIT, discover(&entry.profile, ssh, &control, &socket)) => {
                result.map_err(|_| MachineError::Unavailable)?.map_err(|error| match error {
                    MachineError::HerdrVersion => MachineError::Incompatible,
                    MachineError::NamedSession | MachineError::StreamLocal | MachineError::CheckTimeout => MachineError::Unavailable,
                    other => other,
                })?
            }
        };
        // Use the sibling of the verified session's API socket. An optional
        // graphics forward must never make the API or terminal attach fail.
        let graphics_socket = async {
            let remote = crate::graphics::client_socket(&remote_api).ok()?;
            if remote.as_os_str().len() > 107 || !socket_path(&remote) {
                return None;
            }
            let local = dir.path().join("g");
            timeout(
                Duration::from_secs(1),
                forward_socket(ssh, &control, &local, &remote),
            )
            .await
            .ok()?
            .ok()?;
            Some(local)
        };
        let graphics_socket = tokio::select! {
            biased;
            _ = stop.wait_for(|s| *s) => return Err(MachineError::Unknown),
            _ = master.child.wait() => return Err(MachineError::Unavailable),
            socket = graphics_socket => socket,
        };
        let (retire, retired) = watch::channel(None);
        let herdr = Herdr {
            binary: OsString::new(),
            socket,
            label: entry.profile.label.clone(),
            remote: Some(Arc::new(Remote {
                ssh: ssh.into(),
                control,
                session: entry.profile.session.clone(),
                binary,
                graphics_socket,
                platform,
                retired,
            })),
            tab_focus: Default::default(),
        };
        let ping = tokio::select! {
            biased;
            _ = stop.wait_for(|s| *s) => return Err(MachineError::Unknown),
            _ = master.child.wait() => return Err(MachineError::Unavailable),
            reply = herdr.rpc("ping", json!({})) => reply.map_err(|_| MachineError::Unavailable)?,
        };
        if !supported(&ping) {
            return Err(MachineError::Incompatible);
        }
        let mut current_permit = Some(permit);
        let host = format!("{HOST_PREFIX}{}", entry.profile.id);
        let mut failures = 0u8;
        let mut statuses = RemoteStatuses::default();
        loop {
            let revision = entry.cache.lock().unwrap().close_revision;
            let panes = tokio::select! {
                biased;
                _ = stop.wait_for(|s| *s) => return Err(MachineError::Unknown),
                _ = master.child.wait() => return Err(MachineError::Unavailable),
                result = herdr.remote_list(&host) => result,
            };
            {
                let mut cache = entry.cache.lock().unwrap();
                if *stop.borrow() {
                    return Err(MachineError::Unknown);
                }
                match panes {
                    // An in-flight poll may have read the list just before the close.
                    Ok(_) if cache.close_revision != revision => continue,
                    Ok((panes, display)) => {
                        failures = 0;
                        cache.state = None;
                        cache.stale = false;
                        cache.last_list = Some(
                            SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs(),
                        );
                        statuses.update(&entry.notifications, &host, &panes);
                        cache.panes = display;
                        cache.platform = Some(platform);
                        cache.herdr = Some(herdr.clone());
                        cache.retire = Some(retire.clone());
                        *was_ready = true;
                    }
                    Err(error) if *was_ready && failures == 0 => {
                        failures += 1;
                        cache.stale = true;
                        cache.state = Some(error);
                    }
                    Err(error) => return Err(error),
                }
            }
            drop(current_permit.take());
            current_permit = Some(tokio::select! {
                biased;
                _ = stop.wait_for(|s| *s) => return Err(MachineError::Unknown),
                _ = master.child.wait() => return Err(MachineError::Unavailable),
                permit = async { sleep(REFRESH).await; permits.acquire().await } => permit.unwrap(),
            });
        }
    }
    .await;
    let error = outcome.unwrap_err();
    entry.disconnected(error);
    master.close().await;
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_finish_time_grows_with_the_upload() {
        assert_eq!(video_finish_limit(1), Duration::from_secs(31));
        assert_eq!(
            video_finish_limit(200 * 1024 * 1024),
            Duration::from_secs(130)
        );
    }

    #[test]
    fn default_profile_matches_the_unnamed_server_session() {
        assert!(same_session(&Value::Null, "default"));
        assert!(!same_session(&Value::Null, "work"));
        assert!(same_session(&json!("work"), "work"));
        assert!(!same_session(&json!("work"), "default"));
        assert!(!same_session(&json!(1), "default"));
    }

    #[test]
    fn reconcile_changes_labels_without_preserving_disabled_or_removed_profiles() {
        let machines = Machines::default();
        let id = "1234567890abcdef1234567890abcdef";
        machines.0.lock().unwrap().allowed.insert(id.into());
        let mut profile = Profile {
            id: id.into(),
            label: "Before".into(),
            target: "saved-host".into(),
            session: "saved-session".into(),
            enabled: true,
        };
        let mut new_entries = machines.reconcile(vec![profile.clone()]);
        let entry = new_entries.pop().unwrap();
        profile.label = "After".into();
        assert!(machines.reconcile(vec![profile.clone()]).is_empty());
        assert_eq!(machines.hosts()[0]["label"], "After");
        assert!(!*entry.stop.borrow());
        profile.enabled = false;
        assert!(machines.reconcile(vec![profile.clone()]).is_empty());
        assert!(*entry.stop.borrow());
        assert!(machines.hosts().is_empty());
        profile.enabled = true;
        let entry = machines.reconcile(vec![profile]).pop().unwrap();
        assert!(machines.reconcile(Vec::new()).is_empty());
        assert!(*entry.stop.borrow());
        assert!(machines.hosts().is_empty());
    }

    #[test]
    fn targets_allow_ssh_uris_but_not_percent_or_shell_syntax() {
        for target in [
            "host",
            "user@host:22",
            "ssh://user@host:2222",
            "ssh://[::1]:22",
        ] {
            assert!(safe_target(target), "{target}");
        }
        for target in [
            "",
            "-oProxyCommand=x",
            "ssh://",
            "ssh://host/path",
            "host%h",
            "a;b",
            "a b",
            "$(x)",
        ] {
            assert!(!safe_target(target), "{target}");
        }
        assert!(safe_session("machine-1") && !safe_session("../x") && !safe_session("a b"));
    }

    #[test]
    fn remote_commands_work_under_fish_zsh_and_bash_login_shells() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".linuxbrew/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let herdr = bin.join("herdr");
        std::fs::write(&herdr, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        std::fs::set_permissions(&herdr, std::fs::Permissions::from_mode(0o700)).unwrap();
        let command = format!(
            "/bin/sh -c {} beardr {}",
            shell_quote(DISCOVER),
            shell_quote("s1")
        );
        let attach = format!(
            "/bin/sh -c 'exec \"$@\"' beardr {} --session s1 terminal attach term_ab",
            shell_quote(&herdr.to_string_lossy())
        );
        let mut tested = 0;
        for shell in [
            "/bin/bash",
            "/usr/bin/bash",
            "/usr/bin/zsh",
            "/usr/bin/fish",
        ] {
            if !Path::new(shell).exists() {
                continue;
            }
            tested += 1;
            let run = |text: &str| {
                std::process::Command::new(shell)
                    .args(["-c", text])
                    .env_clear()
                    .env("HOME", home.path())
                    .env("PATH", "/usr/bin:/bin")
                    .output()
                    .unwrap()
            };
            let found = run(&command);
            let text = String::from_utf8_lossy(&found.stdout);
            assert!(
                found.status.success(),
                "{shell}: {}",
                String::from_utf8_lossy(&found.stderr)
            );
            assert!(
                text.starts_with(&format!("{}\n", herdr.display())),
                "{shell}: {text}"
            );
            let attached = run(&attach);
            assert!(attached.status.success(), "{shell}");
            assert!(
                String::from_utf8_lossy(&attached.stdout).contains("terminal"),
                "{shell}"
            );
        }
        assert!(tested >= 1);
    }
}
