use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::{watch, Semaphore},
    task::JoinSet,
    time::{interval, sleep, timeout, MissedTickBehavior},
};

use crate::{host::Herdr, plugin};

pub const ALLOW: &str = "BEARDR_ALLOWED_MACHINES";
const REFRESH: Duration = Duration::from_secs(5);
const COMMAND_LIMIT: Duration = Duration::from_secs(6);
const PROTOCOL: u64 = 22;
const HOST_PREFIX: &str = "ssh:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineError {
    Unknown,
    Unavailable,
    Authentication,
    Incompatible,
}

impl MachineError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unknown => "unknown_host",
            Self::Unavailable => "machine_unavailable",
            Self::Authentication => "machine_auth_required",
            Self::Incompatible => "machine_incompatible",
        }
    }
}

impl std::fmt::Display for MachineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for MachineError {}

type MachineResult<T> = std::result::Result<T, MachineError>;

#[derive(Clone)]
pub struct Policy {
    pub file: Option<PathBuf>,
    pub env_override: Option<OsString>,
}

fn profile_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Policy {
    fn read(&self) -> Result<BTreeSet<String>> {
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
}

#[derive(Clone, Deserialize)]
struct Profile {
    id: String,
    label: String,
    target: String,
    session: String,
    enabled: bool,
}

fn safe_target(target: &str) -> bool {
    // Saved SSH aliases and user@host (including IPv6) are sufficient. In
    // particular, prevent percent expansion in user-configured ProxyCommand.
    !target.is_empty()
        && !target.starts_with('-')
        && target.len() <= 255
        && target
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

async fn command(mut cmd: Command, limit: usize) -> MachineResult<CommandResult> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| MachineError::Unavailable)?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (status, stdout, stderr) = timeout(COMMAND_LIMIT, async {
        tokio::try_join!(child.wait(), collect(stdout, limit), collect(stderr, 8192))
    })
    .await
    .map_err(|_| MachineError::Unavailable)?
    .map_err(|_| MachineError::Unavailable)?;
    if stdout.len() > limit {
        return Err(MachineError::Unavailable);
    }
    Ok(CommandResult {
        status,
        stdout,
        stderr,
    })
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

pub async fn report_profiles(binary: &OsStr, policy: &Policy) {
    let Ok(rows) = catalog(binary).await else {
        println!("Could not read saved herdr machines.");
        return;
    };
    if rows.is_empty() {
        return;
    }
    println!(
        "Saved herdr machines (set {ALLOW} in the beardr env file to share enabled profiles):"
    );
    let allowed = policy.read().unwrap_or_default();
    for profile in rows.iter().filter(|row| profile_id(&row.id)) {
        let state = if !profile.enabled {
            "disabled"
        } else if allowed.contains(&profile.id) {
            "allowed"
        } else {
            "not shared"
        };
        println!("  {}  {:?}  ({state})", profile.id, profile.label);
    }
}

pub struct Remote {
    ssh: OsString,
    control: PathBuf,
    session: String,
    pub platform: &'static str,
    pub retired: watch::Receiver<Option<MachineError>>,
}

impl Remote {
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

    pub fn attach(&self, terminal: &str, takeover: bool) -> Result<Command> {
        ensure!(safe_terminal(terminal), "invalid remote terminal ID");
        let mut cmd = mux(&self.ssh, &self.control);
        // These arguments come from the saved profile and a fresh RPC response,
        // not from the browser. Both use a restricted shell-safe alphabet.
        cmd.args(["-tt", "-e", "none", "--", "beardr.invalid"])
            .arg(format!(
                "exec herdr --session '{}' terminal attach '{}'{}",
                self.session,
                terminal,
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

fn classify_stderr(stderr: &[u8]) -> MachineError {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if text.contains("permission denied (")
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
        let mut child = Command::new(ssh)
            .env("LC_ALL", "C")
            .args([
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oUpdateHostKeys=no",
                "-oAddKeysToAgent=no",
                "-oForwardAgent=no",
                "-oForwardX11=no",
                "-oClearAllForwardings=yes",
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

async fn discover(
    profile: &Profile,
    ssh: &OsStr,
    control: &Path,
    socket: &Path,
) -> MachineResult<&'static str> {
    while !std::fs::symlink_metadata(control).is_ok_and(|meta| meta.file_type().is_socket()) {
        sleep(Duration::from_millis(50)).await;
    }
    let mut info = mux(ssh, control);
    info.args(["-T", "--", "beardr.invalid"]).arg(format!(
        "uname -sr && exec herdr --session '{}' status server --json",
        profile.session
    ));
    let output = command(info, 65536).await?;
    if !output.status.success() {
        return Err(if matches!(output.status.code(), Some(126 | 127)) {
            MachineError::Incompatible
        } else {
            classify_stderr(&output.stderr)
        });
    }
    let split = output
        .stdout
        .iter()
        .position(|b| *b == b'\n')
        .ok_or(MachineError::Incompatible)?;
    let (os, status) = output.stdout.split_at(split);
    let os = String::from_utf8_lossy(os).to_ascii_lowercase();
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
    if status["running"] == false {
        return Err(MachineError::Unavailable);
    }
    if status["running"] != true
        || status["compatible"] != true
        || status["session"] != profile.session
        || !supported(&status)
    {
        return Err(MachineError::Incompatible);
    }
    let remote = status["socket"]
        .as_str()
        .filter(|p| p.len() <= 107 && socket_path(Path::new(p)))
        .ok_or(MachineError::Incompatible)?;
    let mut spec = socket.as_os_str().to_os_string();
    spec.push(":");
    spec.push(remote);
    let mut forward = mux(ssh, control);
    forward
        .args(["-O", "forward", "-L"])
        .arg(spec)
        .args(["--", "beardr.invalid"]);
    let output = command(forward, 8192).await?;
    if !output.status.success() {
        return Err(MachineError::Unavailable);
    }
    Ok(platform)
}

pub fn supported(reply: &Value) -> bool {
    reply["protocol"] == PROTOCOL && reply["version"].as_str().is_some_and(|v| v == "0.9.5")
}

#[derive(Default)]
struct Cache {
    state: Option<MachineError>,
    last_list: Option<u64>,
    panes: Vec<Value>,
    herdr: Option<Herdr>,
    retire: Option<watch::Sender<Option<MachineError>>>,
    platform: Option<&'static str>,
}

struct Entry {
    profile: Profile,
    label: Mutex<String>,
    cache: Mutex<Cache>,
    stop: watch::Sender<bool>,
}

impl Entry {
    fn stop(&self) {
        self.stop.send_replace(true);
        self.disconnected(MachineError::Unknown);
    }

    fn disconnected(&self, error: MachineError) {
        let mut cache = self.cache.lock().unwrap();
        if let Some(retire) = cache.retire.take() {
            retire.send_replace(Some(error));
        }
        cache.herdr = None;
        cache.state = Some(error);
    }
}

#[derive(Default)]
pub struct Machines(Mutex<BTreeMap<String, Arc<Entry>>>);

impl Machines {
    pub fn route(&self, host: &str) -> MachineResult<Herdr> {
        let id = host
            .strip_prefix(HOST_PREFIX)
            .filter(|id| profile_id(id))
            .ok_or(MachineError::Unknown)?;
        let entries = self.0.lock().unwrap();
        let entry = entries.get(id).ok_or(MachineError::Unknown)?;
        let cache = entry.cache.lock().unwrap();
        cache
            .herdr
            .clone()
            .ok_or(cache.state.unwrap_or(MachineError::Unavailable))
    }

    pub fn hosts(&self) -> Vec<Value> {
        self.0.lock().unwrap().values().map(|entry| {
            let state = entry.cache.lock().unwrap();
            let status = match state.state {
                Some(MachineError::Authentication) => "auth_required",
                Some(MachineError::Incompatible) => "incompatible",
                Some(_) => "unavailable",
                None if state.herdr.is_some() => "connected",
                None => "connecting",
            };
            json!({"id":format!("{HOST_PREFIX}{}", entry.profile.id), "label":*entry.label.lock().unwrap(),
                "platform":state.platform, "status":status, "updatedAt":state.last_list,
                "stale":state.last_list.is_some() && state.herdr.is_none()})
        }).collect()
    }

    pub fn panes(&self) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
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

    fn reconcile(&self, profiles: Vec<Profile>, allowed: &BTreeSet<String>) -> Vec<Arc<Entry>> {
        let mut desired = BTreeMap::new();
        for profile in profiles
            .into_iter()
            .filter(|row| row.enabled && allowed.contains(&row.id))
        {
            desired.insert(profile.id.clone(), profile);
        }
        let mut entries = self.0.lock().unwrap();
        entries.retain(|id, entry| {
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
            .map(|profile| {
                let (stop, _) = watch::channel(false);
                let entry = Arc::new(Entry {
                    label: Mutex::new(profile.label.clone()),
                    profile,
                    cache: Mutex::default(),
                    stop,
                });
                entries.insert(entry.profile.id.clone(), entry.clone());
                entry
            })
            .collect()
    }

    pub async fn run(
        &self,
        policy: Policy,
        herdr: OsString,
        ssh: OsString,
        state: PathBuf,
        mut stop: watch::Receiver<bool>,
    ) {
        let mut workers = JoinSet::new();
        let mut tick = interval(REFRESH);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let permits = Arc::new(Semaphore::new(4));
        loop {
            tokio::select! {
                _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => break,
                _ = workers.join_next(), if !workers.is_empty() => {},
                _ = tick.tick() => {
                    let allowed = policy.read().unwrap_or_default();
                    // Revoke removed IDs before waiting on the catalog command.
                    self.0.lock().unwrap().retain(|id, entry| {
                        let keep = allowed.contains(id);
                        if !keep { entry.stop(); }
                        keep
                    });
                    let rows = if allowed.is_empty() { Vec::new() } else {
                        tokio::select! {
                            _ = stop.wait_for(|stopped| *stopped) => break,
                            rows = catalog(&herdr) => rows.unwrap_or_default(),
                        }
                    };
                    for entry in self.reconcile(rows, &allowed) {
                        workers.spawn(worker(entry, state.clone(), ssh.clone(), permits.clone()));
                    }
                }
            }
        }
        self.reconcile(Vec::new(), &BTreeSet::new());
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
        .prefix("s")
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
        let platform = tokio::select! {
            biased;
            _ = async { let _ = stop.wait_for(|s| *s).await; } => return Err(MachineError::Unknown),
            _ = master.child.wait() => return Err(master.failure().await),
            result = timeout(COMMAND_LIMIT, discover(&entry.profile, ssh, &control, &socket)) => {
                result.map_err(|_| MachineError::Unavailable)??
            }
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
                platform,
                retired,
            })),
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
        loop {
            let panes = tokio::select! {
                biased;
                _ = stop.wait_for(|s| *s) => return Err(MachineError::Unknown),
                _ = master.child.wait() => return Err(MachineError::Unavailable),
                result = herdr.remote_list(&host) => result?,
            };
            {
                let mut cache = entry.cache.lock().unwrap();
                if *stop.borrow() {
                    return Err(MachineError::Unknown);
                }
                cache.state = None;
                cache.last_list = Some(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs(),
                );
                cache.panes = panes;
                cache.platform = Some(platform);
                cache.herdr = Some(herdr.clone());
                cache.retire = Some(retire.clone());
            }
            *was_ready = true;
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
    fn reconcile_changes_labels_without_preserving_disabled_or_removed_profiles() {
        let machines = Machines::default();
        let id = "1234567890abcdef1234567890abcdef";
        let allowed = BTreeSet::from([id.to_owned()]);
        let mut profile = Profile {
            id: id.into(),
            label: "Before".into(),
            target: "saved-host".into(),
            session: "saved-session".into(),
            enabled: true,
        };
        let mut new_entries = machines.reconcile(vec![profile.clone()], &allowed);
        let entry = new_entries.pop().unwrap();
        profile.label = "After".into();
        assert!(machines
            .reconcile(vec![profile.clone()], &allowed)
            .is_empty());
        assert_eq!(machines.hosts()[0]["label"], "After");
        assert!(!*entry.stop.borrow());
        profile.enabled = false;
        assert!(machines
            .reconcile(vec![profile.clone()], &allowed)
            .is_empty());
        assert!(*entry.stop.borrow());
        assert!(machines.hosts().is_empty());
        profile.enabled = true;
        let entry = machines.reconcile(vec![profile], &allowed).pop().unwrap();
        assert!(machines.reconcile(Vec::new(), &allowed).is_empty());
        assert!(*entry.stop.borrow());
        assert!(machines.hosts().is_empty());
    }
}
