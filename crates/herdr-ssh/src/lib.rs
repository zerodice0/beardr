//! Blocking SSH exec streams backed by a private, single-threaded Tokio runtime.
//!
//! No PTY, SSH agent, subprocess, key file, or trust-on-first-use is involved.
//! The initial channel owns the connection; additional exec channels close independently.
//! Dropping the final stream/control closes its channel (and the initial connection).

pub mod mobile;

use bytes::Bytes;
use russh::client;
use russh::keys::{
    self, Algorithm, EcdsaCurve, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey,
};
use russh::{ChannelMsg, Disconnect};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc as async_mpsc, watch, Notify};

const STDOUT_CAPACITY: usize = 256 * 1024;
const STDERR_CAPACITY: usize = 16 * 1024;
const WRITE_CHUNK: usize = 32 * 1024;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// Maximum connection/banner, key exchange, authentication, and exec setup time.
/// Parsing/decrypting the caller's in-memory private key precedes this deadline.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(30);

pub struct SshConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub private_key_openssh: String,
    pub passphrase: Option<String>,
    pub host_key: HostKeyCheck,
}

#[derive(Clone, Debug)]
pub enum HostKeyCheck {
    KnownHostsFile(PathBuf),
    /// Exact OpenSSH SHA256 fingerprint, including the `SHA256:` prefix.
    Sha256Fingerprint(String),
    Sha256Fingerprints(Vec<String>),
}

#[derive(Clone, Debug)]
pub struct SshError(String);

impl SshError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SshError {}

impl From<russh::Error> for SshError {
    fn from(error: russh::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<io::Error> for SshError {
    fn from(error: io::Error) -> Self {
        Self::new(error.to_string())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn parse_private_key(openssh: &str, passphrase: Option<&str>) -> Result<PrivateKey, SshError> {
    let key = PrivateKey::from_openssh(openssh)
        .map_err(|error| SshError::new(format!("invalid OpenSSH private key: {error}")))?;
    let key = if key.is_encrypted() {
        let password =
            passphrase.ok_or_else(|| SshError::new("private key requires a passphrase"))?;
        key.decrypt(password).map_err(|error| {
            SshError::new(format!("cannot decrypt OpenSSH private key: {error}"))
        })?
    } else {
        key
    };
    match key.algorithm() {
        Algorithm::Ed25519
        | Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        } => Ok(key),
        algorithm => Err(SshError::new(format!(
            "unsupported private key algorithm: {algorithm}; use ed25519 or ecdsa-sha2-nistp256"
        ))),
    }
}

fn verify_host_key(
    check: &HostKeyCheck,
    host: &str,
    port: u16,
    key: &PublicKey,
) -> Result<(), SshError> {
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    let reject = |reason: String| {
        SshError::new(format!(
            "SSH host key rejected for {host}:{port}: {reason}; presented {fingerprint}"
        ))
    };
    match check {
        HostKeyCheck::Sha256Fingerprint(expected) if expected == &fingerprint => Ok(()),
        HostKeyCheck::Sha256Fingerprint(expected) => Err(reject(format!("expected {expected}"))),
        HostKeyCheck::Sha256Fingerprints(expected)
            if expected.iter().any(|pin| pin == &fingerprint) =>
        {
            Ok(())
        }
        HostKeyCheck::Sha256Fingerprints(expected) if expected.is_empty() => {
            Err(reject("no SHA256 fingerprints configured".into()))
        }
        HostKeyCheck::Sha256Fingerprints(expected) => {
            Err(reject(format!("expected one of {}", expected.join(", "))))
        }
        HostKeyCheck::KnownHostsFile(path) => {
            match keys::check_known_hosts_path(host, port, key, path) {
                Ok(true) => Ok(()),
                Ok(false) => Err(reject(
                    "host is not in the configured known_hosts file".into(),
                )),
                Err(error) => Err(reject(error.to_string())),
            }
        }
    }
}

struct HostVerifier {
    host: String,
    port: u16,
    check: HostKeyCheck,
}

impl client::Handler for HostVerifier {
    type Error = SshError;

    async fn check_server_key(
        &mut self,
        key: &keys::PublicKeyOrCertificate,
    ) -> Result<bool, SshError> {
        match key {
            keys::PublicKeyOrCertificate::PublicKey { key, .. } => {
                verify_host_key(&self.check, &self.host, self.port, key)?;
                Ok(true)
            }
            keys::PublicKeyOrCertificate::Certificate(_) => Err(SshError::new(format!(
                "SSH host certificates are not supported; presented {}",
                key.public_key().fingerprint(HashAlg::Sha256)
            ))),
        }
    }
}

#[derive(Default)]
struct State {
    stdout: VecDeque<Bytes>,
    stdout_bytes: usize,
    stdout_eof: bool,
    stderr: VecDeque<u8>,
    closed: bool,
    finished: bool,
    error: Option<SshError>,
    write_result: Option<Result<(), SshError>>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    stdout_space: Notify,
}

impl Shared {
    async fn push_stdout(&self, mut data: Bytes) -> Result<(), SshError> {
        while !data.is_empty() {
            // One producer only: Notify retains a permit if the reader wins this race.
            let space = self.stdout_space.notified();
            {
                let mut state = lock(&self.state);
                if state.closed {
                    return Err(SshError::new("SSH connection closed"));
                }
                let available = STDOUT_CAPACITY - state.stdout_bytes;
                if available > 0 {
                    let chunk = data.split_to(available.min(data.len()));
                    state.stdout_bytes += chunk.len();
                    state.stdout.push_back(chunk);
                    self.changed.notify_all();
                    continue;
                }
            }
            space.await;
        }
        Ok(())
    }

    fn push_stderr(&self, data: &[u8]) {
        let mut state = lock(&self.state);
        let data = &data[data.len().saturating_sub(STDERR_CAPACITY)..];
        let remove = (state.stderr.len() + data.len()).saturating_sub(STDERR_CAPACITY);
        state.stderr.drain(..remove);
        state.stderr.extend(data);
    }

    fn stdout_eof(&self) {
        lock(&self.state).stdout_eof = true;
        self.changed.notify_all();
    }

    fn finish(&self, result: &Result<(), SshError>) {
        let mut state = lock(&self.state);
        state.finished = true;
        state.stdout_eof = true;
        if let Err(error) = result {
            state.error = Some(error.clone());
        }
        self.changed.notify_all();
    }

    fn interrupt(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.stdout.clear();
        state.stdout_bytes = 0;
        self.changed.notify_all();
        self.stdout_space.notify_one();
    }

    fn acknowledge_write(&self, result: Result<(), SshError>) {
        lock(&self.state).write_result = Some(result);
        self.changed.notify_all();
    }
}

// Ensures a panicking worker also wakes blocked callers.
struct CompletionGuard(Arc<Shared>);

impl Drop for CompletionGuard {
    fn drop(&mut self) {
        if !lock(&self.0.state).finished {
            self.0
                .finish(&Err(SshError::new("SSH worker terminated unexpectedly")));
        }
    }
}

#[derive(Default)]
struct Worker {
    handle: Option<JoinHandle<Result<(), SshError>>>,
    result: Option<Result<(), SshError>>,
}

struct ControlInner {
    shared: Arc<Shared>,
    cancel: watch::Sender<bool>,
    worker: Mutex<Worker>,
    requests: Option<async_mpsc::UnboundedSender<OpenRequest>>,
    // A helper keeps its parent's connection worker alive without owning its shutdown.
    parent: Option<ExecControl>,
}

impl ControlInner {
    fn close(&self) -> Result<(), SshError> {
        self.shared.interrupt();
        let _ = self.cancel.send(true);
        // Keep the lock through join so concurrent close calls all wait for shutdown.
        let mut worker = lock(&self.worker);
        if let Some(handle) = worker.handle.take() {
            worker.result = Some(
                handle
                    .join()
                    .unwrap_or_else(|_| Err(SshError::new("SSH worker panicked"))),
            );
        }
        if self.parent.is_some() {
            let mut state = lock(&self.shared.state);
            while !state.finished {
                state = self
                    .shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner());
            }
            return state.error.clone().map_or(Ok(()), Err);
        }
        worker.result.clone().unwrap_or(Ok(()))
    }
}

impl Drop for ControlInner {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[derive(Clone)]
pub struct ExecControl {
    inner: Arc<ControlInner>,
}

impl ExecControl {
    /// Open another exec channel on this already authenticated SSH connection.
    ///
    /// No authentication or TCP connection is repeated. The returned streams and stderr
    /// buffer are independent; closing them does not disconnect the initial channel.
    /// The helper retains this control, but explicitly closing the initial connection
    /// closes every helper too. Opening and exec acceptance share [`SETUP_TIMEOUT`].
    pub fn exec(&self, command: &str) -> Result<ExecChannel, SshError> {
        self.exec_with_setup_timeout(command, SETUP_TIMEOUT)
    }

    fn exec_with_setup_timeout(
        &self,
        command: &str,
        timeout: Duration,
    ) -> Result<ExecChannel, SshError> {
        {
            let state = lock(&self.inner.shared.state);
            if state.closed || state.finished {
                return Err(SshError::new("SSH channel closed"));
            }
        }
        let requests = self
            .inner
            .requests
            .as_ref()
            .ok_or_else(|| SshError::new("SSH connection unavailable"))?;
        let shared = Arc::new(Shared::default());
        let (cancel, cancellation) = watch::channel(false);
        let (input, incoming) = async_mpsc::unbounded_channel();
        let (ready, accepted) = mpsc::sync_channel(1);
        let control = ExecControl {
            inner: Arc::new(ControlInner {
                shared: shared.clone(),
                cancel,
                worker: Mutex::new(Worker::default()),
                requests: Some(requests.clone()),
                parent: Some(self.clone()),
            }),
        };
        let request = OpenRequest {
            command: command.to_owned(),
            completion: CompletionGuard(shared),
            incoming,
            cancellation,
            ready,
            timeout,
        };
        // A dropped/undelivered request owns a completion guard, so close can always wait.
        if let Err(error) = requests.send(request) {
            drop(error);
            let _ = control.close();
            return Err(SshError::new("SSH connection closed"));
        }
        match accepted.recv_timeout(timeout + CLOSE_TIMEOUT) {
            Ok(Ok(())) => Ok(ExecChannel::new(control, input)),
            Ok(Err(error)) => {
                let _ = control.close();
                Err(error)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = control.close();
                Err(setup_timeout_error(timeout))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let error = control.close().err().unwrap_or_else(|| {
                    SshError::new("SSH worker stopped before exec was accepted")
                });
                Err(error)
            }
        }
    }

    /// Last 16 KiB of stderr, decoded lossily (the first code point can be truncated).
    pub fn stderr_tail(&self) -> String {
        let mut state = lock(&self.inner.shared.state);
        String::from_utf8_lossy(state.stderr.make_contiguous()).into_owned()
    }

    /// Interrupt pending reads/writes and wait for shutdown. On the initial control
    /// this disconnects and joins the connection worker; on helpers only their channel
    /// is closed. Idempotent and safe through another clone while streams are blocked.
    pub fn close(&self) -> Result<(), SshError> {
        self.inner.close()
    }
}

/// Cancellation shared with a logical host before SSH setup has completed.
#[derive(Clone, Default)]
pub struct ExecCancellation {
    inner: Arc<Mutex<(bool, Option<ExecControl>)>>,
}

impl ExecCancellation {
    pub fn cancel(&self) {
        let control = {
            let mut state = lock(&self.inner);
            state.0 = true;
            state.1.take()
        };
        if let Some(control) = control {
            let _ = control.close();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        lock(&self.inner).0
    }

    fn register(&self, control: &ExecControl) -> Result<(), SshError> {
        let mut state = lock(&self.inner);
        if state.0 {
            drop(state);
            let _ = control.close();
            return Err(SshError::new("SSH setup cancelled"));
        }
        state.1 = Some(control.clone());
        Ok(())
    }
}

pub struct ExecReader {
    control: ExecControl,
    read_timeout: Option<Duration>,
}

impl ExecReader {
    /// Bound each blocking read independently; `None` restores unlimited waiting.
    /// Expiry returns [`io::ErrorKind::TimedOut`] without closing the SSH channel.
    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) {
        self.read_timeout = timeout;
    }
}

impl Read for ExecReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let shared = &self.control.inner.shared;
        let deadline = self
            .read_timeout
            .and_then(|timeout| Instant::now().checked_add(timeout));
        let mut state = lock(&shared.state);
        loop {
            if state.closed {
                // Interrupted is retried by Read::read_exact, so cancellation must be terminal.
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "SSH connection closed",
                ));
            }
            if let Some(front) = state.stdout.front_mut() {
                let count = buffer.len().min(front.len());
                buffer[..count].copy_from_slice(&front[..count]);
                let _ = front.split_to(count);
                if front.is_empty() {
                    state.stdout.pop_front();
                }
                state.stdout_bytes -= count;
                shared.stdout_space.notify_one();
                return Ok(count);
            }
            if let Some(error) = &state.error {
                return Err(io::Error::other(error.clone()));
            }
            if state.stdout_eof {
                return Ok(0);
            }
            state = if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "SSH read timed out",
                    ));
                }
                shared
                    .changed
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|poison| poison.into_inner())
                    .0
            } else {
                shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner())
            };
        }
    }
}

enum Input {
    Data(Bytes),
    Eof,
}

pub struct ExecWriter {
    control: ExecControl,
    input: async_mpsc::UnboundedSender<Input>,
}

impl Write for ExecWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let shared = &self.control.inner.shared;
        let mut state = lock(&shared.state);
        if state.closed || state.finished {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "SSH connection closed",
            ));
        }
        state.write_result = None;
        let count = buffer.len().min(WRITE_CHUNK);
        // There is exactly one non-clonable writer, and it waits for each acknowledgement:
        // at most one 32 KiB input request can be queued, despite the channel API's name.
        self.input
            .send(Input::Data(Bytes::copy_from_slice(&buffer[..count])))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "SSH worker stopped"))?;
        loop {
            if state.closed {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "SSH connection closed",
                ));
            }
            if let Some(result) = state.write_result.take() {
                return result.map(|()| count).map_err(io::Error::other);
            }
            if state.finished {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "SSH worker stopped",
                ));
            }
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Writes already wait for acceptance by russh; there is no additional local buffer.
    fn flush(&mut self) -> io::Result<()> {
        let state = lock(&self.control.inner.shared.state);
        if state.closed || state.finished {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "SSH connection closed",
            ))
        } else {
            Ok(())
        }
    }
}

impl Drop for ExecWriter {
    fn drop(&mut self) {
        let _ = self.input.send(Input::Eof);
    }
}

pub struct ExecChannel {
    reader: ExecReader,
    writer: ExecWriter,
    control: ExecControl,
}

impl ExecChannel {
    fn new(control: ExecControl, input: async_mpsc::UnboundedSender<Input>) -> Self {
        Self {
            reader: ExecReader {
                control: control.clone(),
                read_timeout: None,
            },
            writer: ExecWriter {
                control: control.clone(),
                input,
            },
            control,
        }
    }

    pub fn split(self) -> (ExecReader, ExecWriter, ExecControl) {
        (self.reader, self.writer, self.control)
    }

    pub fn stderr_tail(&self) -> String {
        self.control.stderr_tail()
    }

    pub fn close(&self) -> Result<(), SshError> {
        self.control.close()
    }
}

impl Read for ExecChannel {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buffer)
    }
}

impl Write for ExecChannel {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.writer.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

/// Authenticate and start an exec request without a PTY. Returns only after the
/// server accepts the request. Key material stays in memory; no files are written.
/// Connection through exec acceptance has a fixed [`SETUP_TIMEOUT`] deadline.
/// Deadline expiry cancels setup and joins the worker before returning an error.
pub fn exec(config: &SshConfig, command: &str) -> Result<ExecChannel, SshError> {
    exec_with_setup_timeout(config, command, SETUP_TIMEOUT)
}

/// Like [`exec`], but permits cancellation before setup returns a channel.
pub fn exec_cancellable(
    config: &SshConfig,
    command: &str,
    cancellation: &ExecCancellation,
) -> Result<ExecChannel, SshError> {
    exec_setup(config, command, SETUP_TIMEOUT, Some(cancellation))
}

fn setup_timeout_error(timeout: Duration) -> SshError {
    SshError::new(format!("SSH setup timed out after {timeout:?}"))
}

fn exec_with_setup_timeout(
    config: &SshConfig,
    command: &str,
    setup_timeout: Duration,
) -> Result<ExecChannel, SshError> {
    exec_setup(config, command, setup_timeout, None)
}

fn exec_setup(
    config: &SshConfig,
    command: &str,
    setup_timeout: Duration,
    cancellation: Option<&ExecCancellation>,
) -> Result<ExecChannel, SshError> {
    if cancellation.is_some_and(ExecCancellation::is_cancelled) {
        return Err(SshError::new("SSH setup cancelled"));
    }
    let key = parse_private_key(&config.private_key_openssh, config.passphrase.as_deref())?;
    let verifier = HostVerifier {
        host: config.host.clone(),
        port: config.port,
        check: config.host_key.clone(),
    };
    let user = config.user.clone();
    let command = command.to_owned();
    let shared = Arc::new(Shared::default());
    let worker_shared = shared.clone();
    let (cancel, cancellation_rx) = watch::channel(false);
    let (input, incoming) = async_mpsc::unbounded_channel();
    let (requests, openings) = async_mpsc::unbounded_channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let handle = thread::Builder::new()
        .name("herdr-ssh".into())
        .spawn(move || {
            let _guard = CompletionGuard(worker_shared.clone());
            let result = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    let result = runtime.block_on(run(
                        verifier,
                        user,
                        key,
                        command,
                        &worker_shared,
                        incoming,
                        cancellation_rx,
                        ready_tx,
                        setup_timeout,
                        openings,
                    ));
                    runtime.shutdown_timeout(CLOSE_TIMEOUT);
                    result
                }
                Err(error) => Err(SshError::from(error)),
            };
            worker_shared.finish(&result);
            result
        })?;
    let control = ExecControl {
        inner: Arc::new(ControlInner {
            shared,
            cancel,
            worker: Mutex::new(Worker {
                handle: Some(handle),
                result: None,
            }),
            requests: Some(requests),
            parent: None,
        }),
    };
    if let Some(cancellation) = cancellation {
        cancellation.register(&control)?;
    }
    // Backstop the runtime timer too: cancellation covers all asynchronous setup.
    match ready_rx.recv_timeout(setup_timeout + CLOSE_TIMEOUT) {
        Ok(()) => Ok(ExecChannel::new(control, input)),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let _ = control.close();
            Err(setup_timeout_error(setup_timeout))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let error = control
                .close()
                .err()
                .unwrap_or_else(|| SshError::new("SSH worker stopped before exec was accepted"));
            Err(error)
        }
    }
}

struct OpenRequest {
    command: String,
    completion: CompletionGuard,
    incoming: async_mpsc::UnboundedReceiver<Input>,
    cancellation: watch::Receiver<bool>,
    ready: mpsc::SyncSender<Result<(), SshError>>,
    timeout: Duration,
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let already_cancelled = *cancel.borrow_and_update();
    if !already_cancelled {
        let _ = cancel.changed().await;
    }
}

async fn accept_exec(
    channel: &mut russh::Channel<client::Msg>,
    command: &str,
    shared: &Shared,
) -> Result<(), SshError> {
    channel.exec(true, command).await?;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure | ChannelMsg::Close) | None => {
                return Err(SshError::new("SSH exec request rejected or channel closed"));
            }
            Some(ChannelMsg::Data { data }) => shared.push_stdout(data).await?,
            Some(ChannelMsg::ExtendedData { data, ext: 1 }) => shared.push_stderr(&data),
            _ => {}
        }
    }
}

async fn run_helper(session: Arc<client::Handle<HostVerifier>>, request: OpenRequest) {
    let OpenRequest {
        command,
        completion,
        incoming,
        mut cancellation,
        ready,
        timeout,
    } = request;
    let shared = &completion.0;
    let mut channel = None;
    let setup = async {
        channel = Some(session.channel_open_session().await?);
        accept_exec(channel.as_mut().unwrap(), &command, shared).await
    };
    let accepted = tokio::select! {
        _ = cancelled(&mut cancellation) => Err(SshError::new("SSH setup cancelled")),
        result = tokio::time::timeout(timeout, setup) => {
            result.unwrap_or_else(|_| Err(setup_timeout_error(timeout)))
        }
    };
    let result = match accepted {
        Ok(()) => {
            if ready.send(Ok(())).is_ok() {
                run_channel(channel.take().unwrap(), shared, incoming, cancellation).await
            } else {
                Err(SshError::new("SSH exec caller disconnected"))
            }
        }
        Err(error) => {
            let _ = ready.send(Err(error.clone()));
            Err(error)
        }
    };
    // Setup can fail after channel-open; closing that channel must not disconnect
    // the authenticated connection or affect the primary bridge.
    if let Some(channel) = channel {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, channel.close()).await;
    }
    shared.finish(&result);
}

// Keep the worker's owned setup parameters and channel endpoints explicit at its single call site.
#[allow(clippy::too_many_arguments)]
async fn run(
    verifier: HostVerifier,
    user: String,
    key: PrivateKey,
    command: String,
    shared: &Shared,
    input: async_mpsc::UnboundedReceiver<Input>,
    mut cancel: watch::Receiver<bool>,
    ready: mpsc::SyncSender<()>,
    setup_timeout: Duration,
    mut openings: async_mpsc::UnboundedReceiver<OpenRequest>,
) -> Result<(), SshError> {
    let setup = async {
        let config = client::Config {
            // Bound russh's own queues as well as the blocking stdout queue.
            channel_buffer_size: 8,
            window_size: STDOUT_CAPACITY as u32,
            maximum_packet_size: WRITE_CHUNK as u32,
            nodelay: true,
            keepalive_interval: Some(Duration::from_secs(30)),
            keepalive_max: 3,
            ..Default::default()
        };
        let address = (verifier.host.clone(), verifier.port);
        let mut session = client::connect(Arc::new(config), address, verifier).await?;
        if !session
            .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), None))
            .await?
            .success()
        {
            return Err(SshError::new("SSH public-key authentication rejected"));
        }
        let mut channel = session.channel_open_session().await?;
        accept_exec(&mut channel, &command, shared).await?;
        Ok::<_, SshError>((session, channel))
    };
    let (session, channel) = tokio::select! {
        _ = cancelled(&mut cancel) => return Err(SshError::new("SSH setup cancelled")),
        result = tokio::time::timeout(setup_timeout, setup) => {
            result.map_err(|_| setup_timeout_error(setup_timeout))??
        }
    };
    let session = Arc::new(session);
    let mut helpers = tokio::task::JoinSet::new();
    let result = if ready.send(()).is_err() {
        Err(SshError::new("SSH exec caller disconnected"))
    } else {
        let primary = run_channel(channel, shared, input, cancel);
        tokio::pin!(primary);
        loop {
            tokio::select! {
                result = &mut primary => break result,
                Some(request) = openings.recv() => {
                    helpers.spawn(run_helper(session.clone(), request));
                }
                Some(_) = helpers.join_next(), if !helpers.is_empty() => {}
            }
        }
    };
    // Reject queued opens and wake every helper before joining the connection.
    // Aborting drops each helper's completion guard, including blocked setup or
    // stdout backpressure, so no secondary read/write can outlive this worker.
    drop(openings);
    helpers.abort_all();
    while helpers.join_next().await.is_some() {}
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
        let _ = session
            .disconnect(Disconnect::ByApplication, "client closed", "en")
            .await;
        if let Ok(mut session) = Arc::try_unwrap(session) {
            let _ = (&mut session).await;
        }
    })
    .await;
    result
}

async fn run_channel(
    channel: russh::Channel<client::Msg>,
    shared: &Shared,
    mut input: async_mpsc::UnboundedReceiver<Input>,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), SshError> {
    let (mut reader, writer) = channel.split();
    let output = async {
        loop {
            match reader.wait().await {
                Some(ChannelMsg::Data { data }) => shared.push_stdout(data).await?,
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => shared.push_stderr(&data),
                Some(ChannelMsg::Eof) => shared.stdout_eof(),
                Some(ChannelMsg::Close) | None => return Ok::<(), SshError>(()),
                _ => {}
            }
        }
    };
    let stdin = async {
        while let Some(request) = input.recv().await {
            match request {
                Input::Data(data) => {
                    let result = writer.data_bytes(data).await.map_err(SshError::from);
                    shared.acknowledge_write(result.clone());
                    result?;
                }
                Input::Eof => {
                    writer.eof().await?;
                    break;
                }
            }
        }
        std::future::pending::<Result<(), SshError>>().await
    };
    let result = tokio::select! {
        _ = cancelled(&mut cancel) => Ok(()),
        result = output => result,
        result = stdin => result,
    };
    // Bounded best effort: a peer that no longer reads cannot trap close().
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
        let _ = writer.eof().await;
        let _ = writer.close().await;
    })
    .await;
    result
}

#[cfg(test)]
mod tests;
