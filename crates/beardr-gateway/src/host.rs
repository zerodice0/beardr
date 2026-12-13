use std::{
    collections::HashMap,
    ffi::OsString,
    fs::File,
    io::{self, Read},
    net::IpAddr,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use axum::{
    body::Bytes,
    http::{HeaderMap, Request, StatusCode},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::TokioIo;
use nix::{
    fcntl::{open, openat, OFlag},
    sys::stat::Mode,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};

use crate::machines::{self, MachineError, Remote};

const API_TIMEOUT: Duration = Duration::from_secs(3);
const SELF_TTL: Duration = Duration::from_secs(2);
const BINDINGS_MAX: u64 = 256 * 1024;

#[derive(Clone)]
pub struct LocalApi(pub PathBuf);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Node {
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    primary_routes: Option<Vec<String>>,
    #[serde(rename = "StableID")]
    stable_id: String,
    user: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct NodeIdentity {
    pub stable_id: String,
    pub user: u64,
}

#[derive(Deserialize)]
struct Whois {
    #[serde(rename = "Node")]
    node: Node,
    #[serde(rename = "UserProfile")]
    profile: Option<Profile>,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(rename = "ID")]
    id: u64,
}

#[derive(Deserialize)]
pub struct Status {
    #[serde(rename = "Self")]
    pub local: Option<SelfNode>,
    #[serde(rename = "BackendState")]
    pub backend_state: String,
    #[serde(rename = "CertDomains", default)]
    pub cert_domains: Option<Vec<String>>,
}

#[derive(Deserialize)]
pub struct SelfNode {
    #[serde(rename = "UserID", default)]
    user: u64,
    #[serde(rename = "Tags", default)]
    tags: Option<Vec<String>>,
    #[serde(rename = "ID", default)]
    stable_id: String,
    #[serde(rename = "TailscaleIPs", default)]
    pub ips: Option<Vec<IpAddr>>,
    #[serde(rename = "DNSName")]
    pub dns_name: String,
}

#[derive(Default)]
pub struct SelfCache(Mutex<Option<(Instant, Arc<SelfNode>)>>);

impl SelfCache {
    fn get(&self) -> Option<Arc<SelfNode>> {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(since, _)| since.elapsed() < SELF_TTL)
            .map(|(_, node)| node.clone())
    }
}

impl SelfNode {
    fn is_owner(&self, peer: &Whois, ip: IpAddr) -> bool {
        peer.node.tags.as_ref().is_none_or(Vec::is_empty)
            && peer.node.primary_routes.as_ref().is_none_or(Vec::is_empty)
            && self.tags.as_ref().is_none_or(Vec::is_empty)
            && !self.stable_id.is_empty()
            && peer.node.stable_id != self.stable_id
            && self
                .ips
                .as_ref()
                .is_some_and(|ips| !ips.is_empty() && !ips.contains(&ip))
            && peer.node.user == self.user
            && peer
                .profile
                .as_ref()
                .is_some_and(|profile| profile.id == self.user)
    }
}

impl LocalApi {
    pub async fn call(
        &self,
        path: &str,
        update: Option<(Vec<u8>, Option<&str>)>,
    ) -> Result<(StatusCode, HeaderMap, Bytes)> {
        timeout(API_TIMEOUT, async {
            let stream = UnixStream::connect(&self.0).await?;
            let (mut client, conn) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
            struct AbortDriver(tokio::task::JoinHandle<Result<(), hyper::Error>>);
            impl Drop for AbortDriver {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            let _driver = AbortDriver(tokio::spawn(conn));
            let mut request = Request::builder()
                .uri(path)
                .header("host", "local-tailscaled.sock")
                .header("connection", "close");
            let body = if let Some((body, etag)) = update {
                request = request
                    .method("POST")
                    .header("content-type", "application/json");
                if let Some(etag) = etag {
                    request = request.header("if-match", etag);
                }
                Bytes::from(body)
            } else {
                Bytes::new()
            };
            let response = client.send_request(request.body(Full::new(body))?).await?;
            let (parts, body) = response.into_parts();
            let body = Limited::new(body, 8 * 1024 * 1024)
                .collect()
                .await
                .map_err(|err| anyhow::anyhow!(err))?;
            Ok((parts.status, parts.headers, body.to_bytes()))
        })
        .await
        .context("tailscaled LocalAPI timeout")?
    }

    pub async fn status(&self) -> Result<Status> {
        let (status, _, body) = self.call("/localapi/v0/status?peers=false", None).await?;
        ensure!(status.is_success(), "tailscaled status unavailable");
        Ok(serde_json::from_slice(&body)?)
    }

    async fn refresh_self(&self, cache: &SelfCache) -> Result<Arc<SelfNode>> {
        let checked_at = Instant::now();
        let result = self.status().await.and_then(|status| {
            ensure!(
                status.backend_state == "Running",
                "Tailscale is not running"
            );
            status.local.context("no Tailscale Self node").map(Arc::new)
        });
        let mut cached = cache.0.lock().unwrap();
        match &result {
            Ok(local)
                if cached
                    .as_ref()
                    .is_none_or(|(since, _)| *since <= checked_at) =>
            {
                *cached = Some((checked_at, local.clone()));
            }
            Err(_) => *cached = None,
            _ => {}
        }
        result
    }

    /// The address must have been overwritten by Serve on a separately authenticated Unix peer.
    pub async fn identify(
        &self,
        ip: IpAddr,
        owner_cache: Option<&SelfCache>,
    ) -> Result<(NodeIdentity, bool)> {
        let addr = std::net::SocketAddr::new(ip, 0);
        let (status, _, body) = self
            .call(&format!("/localapi/v0/whois?addr={addr}"), None)
            .await?;
        ensure!(status.is_success(), "unknown Tailscale peer");
        let peer: Whois = serde_json::from_slice(&body)?;
        ensure!(
            !peer.node.stable_id.is_empty() && peer.node.user != 0,
            "missing Tailscale peer identity"
        );
        // Stale Self data can deny automatic authentication, but never grant it.
        // In particular, a newly assigned Self IP or ID must not become an owner.
        let owner = match owner_cache {
            Some(cache) if !cache.get().is_some_and(|local| !local.is_owner(&peer, ip)) => {
                self.refresh_self(cache).await?.is_owner(&peer, ip)
            }
            _ => false,
        };
        Ok((
            NodeIdentity {
                stable_id: peer.node.stable_id,
                user: peer.node.user,
            },
            owner,
        ))
    }
}

#[derive(Clone)]
pub struct Herdr {
    pub socket: PathBuf,
    pub binary: OsString,
    pub label: String,
    pub remote: Option<Arc<Remote>>,
    pub tab_focus: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Deserialize)]
pub struct Pane {
    pub pane_id: String,
    pub terminal_id: String,
    workspace_id: String,
    tab_id: String,
    label: Option<String>,
    title: Option<String>,
    cwd: Option<String>,
    foreground_cwd: Option<String>,
    display_agent: Option<String>,
    terminal_title_stripped: Option<String>,
    agent: Option<String>,
    agent_status: Option<String>,
    // Agents and pane output can write these maps; keep values untyped so one
    // odd entry cannot fail the whole list.
    #[serde(default)]
    state_labels: HashMap<String, Value>,
    #[serde(default)]
    tokens: HashMap<String, Value>,
}

impl Pane {
    fn display_label(&self, max: usize) -> Option<String> {
        [
            &self.label,
            &self.title,
            &self.terminal_title_stripped,
            &self.display_agent,
        ]
        .into_iter()
        .find_map(|text| text.as_deref().and_then(|text| display_text(text, max)))
    }

    pub fn notification_title(&self) -> String {
        self.display_label(LABEL_MAX)
            .unwrap_or_else(|| self.pane_id.clone())
    }

    fn cwd_name(&self) -> Option<String> {
        [self.foreground_cwd.as_deref(), self.cwd.as_deref()]
            .into_iter()
            .flatten()
            .find_map(|cwd| {
                // Only a display name is needed: don't export the whole path.
                let path = Path::new(cwd);
                let name = path.file_name().and_then(|name| name.to_str());
                name.or_else(|| (path.has_root() && path.parent().is_none()).then_some("/"))
                    .and_then(|name| display_text(name, LABEL_MAX))
            })
    }

    pub fn activity(&self) -> PaneActivity<'_> {
        PaneActivity {
            status: self.agent_status.as_deref(),
            is_pi: self.agent.as_deref() == Some("pi"),
            active_team_token: matches!(
                self.tokens.get("team_state").and_then(Value::as_str),
                Some("working" | "waiting" | "needs-you")
            ),
        }
    }
}

#[derive(Clone, Copy)]
pub struct PaneActivity<'a> {
    pub status: Option<&'a str>,
    pub is_pi: bool,
    pub active_team_token: bool,
}

impl<'a> PaneActivity<'a> {
    pub fn has_active_team(self) -> bool {
        self.is_pi && self.active_team_token
    }

    pub fn effective(self) -> Option<&'a str> {
        if matches!(self.status, Some("idle" | "done")) && self.has_active_team() {
            Some("working")
        } else {
            self.status
        }
    }
}

const LABEL_MAX: usize = 80;
const SUMMARY_MAX: usize = 160;
const PANE_COLORS: [&str; 8] = [
    "red", "orange", "yellow", "green", "blue", "purple", "cyan", "magenta",
];

/// Names, titles and summaries can come from pane output, so they are
/// untrusted: control and bidi-override characters are dropped, whitespace
/// runs collapse to one space and the result is cut to `max` characters.
pub fn display_text(text: &str, max: usize) -> Option<String> {
    let mut chars = Vec::new();
    for ch in text.chars() {
        if matches!(ch, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{feff}'
            | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            continue;
        }
        if ch.is_whitespace() || ch.is_control() {
            if chars.last().is_some_and(|last| *last != ' ') {
                chars.push(' ');
            }
        } else {
            chars.push(ch);
        }
    }
    while chars.last() == Some(&' ') {
        chars.pop();
    }
    if chars.len() > max {
        chars.truncate(max - 1);
        while chars.last() == Some(&' ') {
            chars.pop();
        }
        chars.push('…');
    }
    (!chars.is_empty()).then(|| chars.into_iter().collect())
}

/// herdr reports `unknown` for panes without an agent; omit it.
fn agent_status(status: Option<&str>) -> Option<&'static str> {
    match status? {
        "working" => Some("working"),
        "blocked" => Some("blocked"),
        "done" => Some("done"),
        "idle" => Some("idle"),
        _ => None,
    }
}

fn supported_herdr_version(version: &str) -> bool {
    version.strip_prefix("herdr 0.9.").is_some_and(|patch| {
        let patch = patch.split(['-', '+']).next().unwrap_or("");
        !patch.is_empty() && patch.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn check_herdr_socket(path: &Path) -> Result<()> {
    let stat = std::fs::symlink_metadata(path).context("stat herdr socket")?;
    ensure!(
        stat.file_type().is_socket() && stat.uid() == nix::unistd::geteuid().as_raw(),
        "herdr socket must be owned by the current user"
    );
    Ok(())
}

/// What one non-blocking `connect()` attempt on the herdr socket means.
#[derive(Debug, PartialEq, Eq)]
enum ConnectOutcome {
    Connected,
    /// The connection is being set up; wait until the socket is writable.
    /// Linux completes a unix connect at once, but mio also accepts
    /// `EINPROGRESS` for unix sockets, so other systems may report it.
    InProgress,
    /// The listen queue is full (`EAGAIN` on Linux). No connection exists yet.
    QueueFull,
}

fn classify_connect(result: io::Result<()>) -> io::Result<ConnectOutcome> {
    match result {
        Ok(()) => Ok(ConnectOutcome::Connected),
        Err(error) if error.raw_os_error() == Some(nix::errno::Errno::EINPROGRESS as i32) => {
            Ok(ConnectOutcome::InProgress)
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(ConnectOutcome::QueueFull),
        Err(error) => Err(error),
    }
}

/// Connects to herdr's socket after checking that the current user owns it,
/// and returns the stream only if the peer runs as the current user.
///
/// When herdr's listen queue is full, a non-blocking connect fails with
/// `WouldBlock` (EAGAIN) and creates no connection. tokio's own connect does
/// not wait for that, so retry with a short, growing pause. The failed
/// descriptor is closed before each pause and the owner check runs again, and
/// nothing is sent while connecting, so a retry never repeats data. The
/// caller's timeout or cancellation ends the wait.
///
/// There is no await between a successful connect and the return, so a caller
/// can write its first bytes at once. tokio's own connect waits for a
/// writable event first, which gives herdr time to find an empty connection
/// and sleep before the request arrives.
pub async fn connect_herdr_socket(path: &Path) -> Result<UnixStream> {
    let mut pause = Duration::from_millis(1);
    let (socket, in_progress) = loop {
        check_herdr_socket(path)?;
        let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)
            .context("create herdr socket")?;
        socket
            .set_nonblocking(true)
            .context("create herdr socket")?;
        let address = socket2::SockAddr::unix(path).context("connect to herdr")?;
        match classify_connect(socket.connect(&address)).context("connect to herdr")? {
            ConnectOutcome::Connected => break (socket, false),
            ConnectOutcome::InProgress => break (socket, true),
            ConnectOutcome::QueueFull => {
                drop(socket);
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_millis(20));
            }
        }
    };
    let sock = UnixStream::from_std(std::os::unix::net::UnixStream::from(socket))
        .context("register herdr socket")?;
    if in_progress {
        sock.writable().await.context("connect to herdr")?;
        if let Some(error) = sock.take_error().context("connect to herdr")? {
            return Err(anyhow::Error::new(error).context("connect to herdr"));
        }
    }
    ensure!(
        sock.peer_cred()?.uid() == nix::unistd::geteuid().as_raw(),
        "untrusted herdr peer"
    );
    Ok(sock)
}

/// Connects like `connect_herdr_socket` and sends `request` with no await
/// between the connect and the first write. The owner and peer checks still
/// run before any byte is written; a partial or blocked first write continues
/// through tokio's `write_all`.
async fn connect_and_send_herdr_socket(path: &Path, request: &[u8]) -> Result<UnixStream> {
    let mut sock = connect_herdr_socket(path).await?;
    // tokio reports writable only after its reactor ran, so write once
    // directly; the rest, if any, goes through the async path.
    let sent = match nix::unistd::write(&sock, request) {
        Ok(sent) => sent,
        Err(nix::errno::Errno::EAGAIN | nix::errno::Errno::EINTR) => 0,
        Err(errno) => return Err(io::Error::from(errno).into()),
    };
    sock.write_all(&request[sent..]).await?;
    Ok(sock)
}

impl Herdr {
    pub async fn version_warning(&self) -> Option<String> {
        Self::binary_version_warning(&self.binary).await
    }

    pub async fn binary_version_warning(binary: &std::ffi::OsStr) -> Option<String> {
        let detected = timeout(
            Duration::from_secs(1),
            tokio::process::Command::new(binary)
                .arg("--version")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());
        let version = detected
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if version.is_some_and(supported_herdr_version) {
            return None;
        }
        let found = version.map_or_else(
            || "could not detect the herdr version".to_owned(),
            |value| format!("found {:?}", value.chars().take(100).collect::<String>()),
        );
        Some(format!(
            "Warning: attach readiness and takeover diagnostics expect herdr 0.9.x; {found}"
        ))
    }
    pub fn check_socket(&self) -> Result<()> {
        check_herdr_socket(&self.socket)
    }

    pub async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let result = self.rpc_on_socket(method, params);
        if let Some(remote) = &self.remote {
            tokio::select! {
                biased;
                error = remote.closed() => Err(error.into()),
                result = result => result,
            }
        } else {
            result.await
        }
    }

    async fn rpc_on_socket(&self, method: &str, params: Value) -> Result<Value> {
        timeout(API_TIMEOUT, async {
            // Build the request before connecting: herdr 0.9.5 reads a new
            // connection once and then sleeps 100 ms when nothing has arrived,
            // so work between connect and write can cost a full poll interval.
            let mut request =
                serde_json::to_vec(&json!({"id":"beardr", "method":method, "params":params}))?;
            request.push(b'\n');
            let sock = connect_and_send_herdr_socket(&self.socket, &request).await?;
            let mut response = Vec::new();
            BufReader::new(sock)
                .take(4 * 1024 * 1024)
                .read_until(b'\n', &mut response)
                .await?;
            ensure!(response.last() == Some(&b'\n'), "incomplete herdr reply");
            let mut reply: Value = serde_json::from_slice(&response)?;
            ensure!(reply["id"] == "beardr", "unexpected herdr reply ID");
            if let Some(error) = reply.get("error").filter(|error| !error.is_null()) {
                let code = error["code"].as_str().unwrap_or("unknown");
                return Err(HerdrRejected {
                    method: method.into(),
                    code: code.into(),
                    unknown_method: names_unknown_method(code, error["message"].as_str(), method),
                }
                .into());
            }
            reply
                .get_mut("result")
                .map(Value::take)
                .context("missing herdr reply result")
        })
        .await
        .context("herdr API timeout")?
    }

    pub async fn panes(&self) -> Result<Vec<Pane>> {
        let mut reply = self.rpc("pane.list", json!({})).await?;
        Ok(serde_json::from_value(reply["panes"].take())?)
    }

    pub async fn pane_for_terminal(&self, terminal: &str) -> Result<Option<Pane>> {
        Ok(self
            .panes()
            .await?
            .into_iter()
            .find(|pane| pane.terminal_id == terminal))
    }

    pub async fn focus_viewed_tab(&self, terminal: &str, allowed: impl Fn() -> bool) -> Result<()> {
        // Serialize the check and change across views of the same herdr session.
        let _focus = self.tab_focus.lock().await;
        if !allowed() {
            return Ok(());
        }
        let reply = self.rpc("session.snapshot", json!({})).await?;
        let snapshot = &reply["snapshot"];
        let panes = snapshot["panes"]
            .as_array()
            .context("missing herdr panes")?;
        let tab = panes
            .iter()
            .find(|pane| pane["terminal_id"].as_str() == Some(terminal))
            .and_then(|pane| pane["tab_id"].as_str())
            .filter(|tab| !tab.is_empty())
            .context("missing tab for viewed terminal")?;
        if snapshot["focused_tab_id"].as_str() != Some(tab) && allowed() {
            self.rpc("tab.focus", json!({"tab_id":tab})).await?;
        }
        Ok(())
    }

    pub fn local_platform() -> &'static str {
        if cfg!(target_os = "macos") {
            "macos"
        } else if std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .is_ok_and(|version| version.to_ascii_lowercase().contains("microsoft"))
        {
            "wsl"
        } else {
            "linux"
        }
    }

    pub async fn remote_list(&self, host: &str) -> Result<(Vec<Pane>, Vec<Value>), MachineError> {
        let mut reply = self
            .rpc("session.snapshot", json!({}))
            .await
            .map_err(|err| {
                if err.is::<HerdrRejected>() {
                    MachineError::Incompatible
                } else {
                    MachineError::Unavailable
                }
            })?;
        let snapshot = &mut reply["snapshot"];
        if !machines::supported(snapshot) {
            return Err(MachineError::Incompatible);
        }
        let panes: Vec<Pane> = serde_json::from_value(snapshot["panes"].take())
            .map_err(|_| MachineError::Incompatible)?;
        let display = self
            .project_list(
                &panes,
                &snapshot["workspaces"],
                &snapshot["tabs"],
                &snapshot["agents"],
                host,
                self.remote.as_ref().unwrap().platform,
            )
            .map_err(|_| MachineError::Incompatible)?;
        Ok((panes, display))
    }

    pub async fn list(&self) -> Result<Value> {
        let (panes, workspaces, tabs, agents) = tokio::try_join!(
            self.panes(),
            self.rpc("workspace.list", json!({})),
            self.rpc("tab.list", json!({})),
            // Older servers can still provide the pane list without agent ordering metadata.
            async {
                Ok(self
                    .rpc("agent.list", json!({}))
                    .await
                    .unwrap_or(Value::Null))
            }
        )?;
        Ok(Value::Array(self.project_list(
            &panes,
            &workspaces["workspaces"],
            &tabs["tabs"],
            &agents["agents"],
            "local",
            Self::local_platform(),
        )?))
    }

    fn project_list(
        &self,
        panes: &[Pane],
        workspaces: &Value,
        tabs: &Value,
        agents: &Value,
        host: &str,
        platform: &str,
    ) -> Result<Vec<Value>> {
        project_list(panes, workspaces, tabs, agents, host, &self.label, platform)
    }

    pub async fn input_pane(&self, pane: &str, terminal: &str) -> Result<Option<Value>> {
        let mut reply = self.rpc("pane.get", json!({"pane_id":pane})).await?;
        let info = reply["pane"].take();
        Ok((info["terminal_id"]
            .as_str()
            .context("missing terminal ID")?
            == terminal)
            .then_some(info))
    }

    pub async fn scroll_to_bottom(&self, pane: &str) -> Result<()> {
        self.rpc(
            "pane.scroll",
            json!({"pane_id":pane,"offset_from_bottom":0}),
        )
        .await?;
        Ok(())
    }

    /// Scrolls the pane's shared viewport and returns the offset herdr settled on.
    pub async fn scroll_to(&self, pane: &str, offset: u64) -> Result<u64> {
        let reply = self
            .rpc(
                "pane.scroll",
                json!({"pane_id":pane,"offset_from_bottom":offset}),
            )
            .await?;
        Self::scroll_offset(&reply["pane"])
    }

    /// Read-only view of the pane's output: no scrolling, no input.
    pub async fn read_screen(&self, pane: &str, source: ReadSource) -> Result<ScreenRead> {
        let info = self.rpc("pane.get", json!({"pane_id":pane})).await?;
        let scroll = ScrollMetrics::parse(&info["pane"])?;
        let terminal_id = info["pane"]["terminal_id"].as_str().map(str::to_owned);
        let params = match source {
            ReadSource::Viewport => json!({"pane_id":pane,"source":"visible"}),
            ReadSource::Scrollback => json!({
                "pane_id":pane,"source":"recent","lines":MAX_READ_LINES,
            }),
        };
        let reply = self.rpc("pane.read", params).await?;
        let read = &reply["read"];
        let text = read["text"].as_str().context("missing herdr pane text")?;
        let mut rows: Vec<String> = text
            .split('\n')
            .map(|row| row.trim_end_matches('\r').to_owned())
            .collect();
        // The text ends with a newline, which is not a row of its own.
        if rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        let truncated = read["truncated"].as_bool().unwrap_or(false);
        // herdr drops blank rows below the last line of text. Count them so that rows can be
        // measured from the bottom of the buffer, which stays put while output streams in.
        let total = scroll.max_offset + scroll.viewport_rows;
        let blank_below = match source {
            ReadSource::Viewport => 0,
            ReadSource::Scrollback if !truncated => total.saturating_sub(rows.len() as u64),
            // The oldest rows are cut off, so the arithmetic above is unavailable. At the bottom
            // of the buffer the visible rows reveal the blank tail; elsewhere assume none.
            ReadSource::Scrollback if scroll.offset == 0 => {
                let visible = self
                    .rpc("pane.read", json!({"pane_id":pane,"source":"visible"}))
                    .await?;
                let text = visible["read"]["text"].as_str().unwrap_or_default();
                let shown = text.trim_end_matches('\n').split('\n').count() as u64;
                scroll
                    .viewport_rows
                    .saturating_sub(shown.min(scroll.viewport_rows))
            }
            ReadSource::Scrollback => 0,
        };
        Ok(ScreenRead {
            terminal_id,
            rows,
            truncated,
            blank_below,
            scroll,
        })
    }

    pub fn scroll_offset(info: &Value) -> Result<u64> {
        match info.get("scroll").filter(|scroll| !scroll.is_null()) {
            Some(scroll) => scroll["offset_from_bottom"]
                .as_u64()
                .context("invalid herdr scroll offset"),
            None => Ok(0),
        }
    }

    // A fresh read avoids stale scroll events after PTY input or pane moves.
    // The ID can also be stale: verify that it still names our terminal.
    pub async fn prepare_input(&self, pane: &str, terminal: &str) -> Result<bool> {
        let Some(info) = self.input_pane(pane, terminal).await? else {
            return Ok(false);
        };
        if Self::scroll_offset(&info)? != 0 {
            self.scroll_to_bottom(pane).await?;
        }
        Ok(true)
    }

    pub async fn text(&self, pane: &str, text: &str, paste: bool) -> Result<()> {
        let method = if paste {
            "pane.send_input"
        } else {
            "pane.send_text"
        };
        self.rpc(method, json!({"pane_id":pane,"text":text}))
            .await?;
        Ok(())
    }

    pub async fn keys(&self, pane: &str, keys: &[String]) -> Result<()> {
        self.rpc("pane.send_keys", json!({"pane_id":pane,"keys":keys}))
            .await?;
        Ok(())
    }
}

/// Groups follow herdr's sidebar: number, label and aggregate agent state.
fn named(list: &HashMap<&str, &Value>, id: &str) -> Value {
    let item = list.get(id).copied().unwrap_or(&Value::Null);
    let mut named = json!({"id": id, "label": item["label"].as_str()
        .and_then(|label| display_text(label, LABEL_MAX))
        .unwrap_or_else(|| id.into())});
    if let Some(number) = item["number"]
        .as_u64()
        .filter(|number| (1..=9999).contains(number))
    {
        named["number"] = json!(number);
    }
    if let Some(status) = agent_status(item["agent_status"].as_str()) {
        named["agentStatus"] = json!(status);
    }
    named
}

fn project_list(
    panes: &[Pane],
    workspaces: &Value,
    tabs: &Value,
    agents: &Value,
    host: &str,
    host_label: &str,
    platform: &str,
) -> Result<Vec<Value>> {
    fn index<'a>(list: &'a Value, key: &str) -> Result<HashMap<&'a str, &'a Value>> {
        Ok(list
            .as_array()
            .context("invalid herdr list")?
            .iter()
            .filter_map(|item| Some((item[key].as_str()?, item)))
            .collect())
    }
    let workspace_index = index(workspaces, "workspace_id")?;
    let listed_workspaces = workspaces
        .as_array()
        .context("invalid herdr workspace list")?;
    let with_panes: std::collections::HashSet<_> = panes
        .iter()
        .map(|pane| pane.workspace_id.as_str())
        .collect();
    let mut workspace_info = HashMap::new();
    let mut empty_parents = HashMap::<&str, Vec<Value>>::new();
    let mut linked = Vec::new();
    for (order, workspace) in listed_workspaces.iter().enumerate() {
        let Some(id) = workspace["workspace_id"].as_str() else {
            continue;
        };
        let mut item = named(&workspace_index, id);
        item["order"] = json!(order);
        let worktree = &workspace["worktree"];
        if let Some(repo) = worktree["repo_name"]
            .as_str()
            .and_then(|repo| display_text(repo, SUMMARY_MAX))
        {
            item["repoName"] = json!(repo);
        }
        if let (Some(repo_key), Some(is_linked)) = (
            worktree["repo_key"].as_str().filter(|key| !key.is_empty()),
            worktree["is_linked_worktree"].as_bool(),
        ) {
            // A repository key can be a filesystem path; export only an opaque grouping ID.
            let repo = <sha2::Sha256 as sha2::Digest>::digest(repo_key.as_bytes());
            item["worktree"] =
                json!({ "repoKey": hex::encode(repo), "isLinkedWorktree": is_linked });
            if is_linked {
                linked.push((id, repo_key));
            } else if !with_panes.contains(id) {
                empty_parents
                    .entry(repo_key)
                    .or_default()
                    .push(item.clone());
            }
        }
        workspace_info.insert(id, item);
    }
    for (id, repo_key) in linked {
        if let Some(parents) = empty_parents.get(repo_key) {
            workspace_info.get_mut(id).unwrap()["worktree"]["emptyParents"] = json!(parents);
        }
    }
    let tabs = index(tabs, "tab_id")?;
    let agents = index(agents, "pane_id").unwrap_or_default();
    Ok(panes
        .iter()
        .map(|pane| {
            // An explicit rename wins, then the reported or terminal title, then the agent display name.
            let label = pane.notification_title();
            let mut item = json!({"paneId":pane.pane_id, "terminalId":pane.terminal_id, "label":label,
                "host":{"id":host, "label":host_label, "platform":platform},
                "workspace":workspace_info.get(pane.workspace_id.as_str()).cloned()
                    .unwrap_or_else(|| named(&workspace_index, &pane.workspace_id)),
                "tab":named(&tabs, &pane.tab_id)});
            item["tab"].as_object_mut().unwrap().remove("agentStatus");
            let agent = pane.agent.as_deref().and_then(|agent| display_text(agent, LABEL_MAX));
            if let Some(agent) = &agent {
                item["agent"] = json!(agent);
            }
            let agent_info = agents.get(pane.pane_id.as_str())
                .filter(|info| info["terminal_id"].as_str() == Some(pane.terminal_id.as_str()));
            if agent.is_some() || agent_info.is_some() {
                let info = agent_info.copied().unwrap_or(&Value::Null);
                let name = [pane.display_agent.as_deref(), info["display_agent"].as_str(), info["name"].as_str()]
                    .into_iter()
                    .find_map(|name| name.and_then(|name| display_text(name, LABEL_MAX)))
                    .or(agent)
                    .unwrap_or_else(|| pane.pane_id.clone());
                item["agentName"] = json!(name);
                // The local pane and agent queries can straddle a state change.
                if info["agent_status"].as_str() == pane.agent_status.as_deref() {
                    if let Some(seq) = info["state_change_seq"].as_u64().filter(|seq| *seq < (1 << 53)) {
                        item["stateChangeSeq"] = json!(seq);
                    }
                }
            }
            let status = agent_status(pane.activity().effective());
            if let Some(status) = status {
                item["agentStatus"] = json!(status);
            } else if item.get("agentName").is_none() {
                // Retain the original title for the drawer without lengthening the shared label.
                if let Some(full_label) = pane.display_label(usize::MAX) {
                    item["fullLabel"] = json!(full_label);
                }
                if let Some(cwd_name) = pane.cwd_name() {
                    item["cwdName"] = json!(cwd_name);
                }
            }
            // The state label for the current state is the agent's own one-line summary.
            let summary = status
                .and_then(|status| pane.state_labels.get(status))
                .or_else(|| pane.tokens.get("summary"))
                .and_then(Value::as_str)
                .and_then(|text| display_text(text, SUMMARY_MAX));
            if let Some(summary) = summary {
                item["summary"] = json!(summary);
            }
            if let Some(color) = pane.tokens.get("color").and_then(Value::as_str)
                .filter(|color| PANE_COLORS.contains(color))
            {
                item["color"] = json!(color);
            }
            item
        })
        .collect())
}

pub fn pane_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<HerdrRejected>()
        .is_some_and(|reply| reply.code == "pane_not_found")
}

#[derive(Debug)]
pub struct HerdrRejected {
    method: String,
    pub code: String,
    /// herdr could not decode the request's method name, so it ran nothing.
    pub unknown_method: bool,
}

/// herdr 0.9.5 answers a method it does not know with the generic `invalid_request` code and
/// a message that begins "invalid request: unknown variant `<method>`, expected one of …".
/// The code alone also covers malformed parameters, so the method name in the message is the
/// evidence; a bare code or a different message is not treated as an unsupported method.
fn names_unknown_method(code: &str, message: Option<&str>, method: &str) -> bool {
    code == "invalid_request"
        && message.is_some_and(|message| {
            message.starts_with(&format!(
                "invalid request: unknown variant `{method}`, expected one of "
            ))
        })
}

impl std::fmt::Display for HerdrRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "herdr rejected {}: {}", self.method, self.code)
    }
}

impl std::error::Error for HerdrRejected {}

/// Open path components relative to already-open directories, never following a symlink.
/// A concurrent rename therefore cannot redirect a checked path outside the directory.
pub fn keybindings(
    root: &Path,
    home: &Path,
    requested: Option<&str>,
) -> io::Result<Option<String>> {
    use nix::errno::Errno;
    let flags = OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW;
    let dir_flags = flags | OFlag::O_DIRECTORY;
    let path = match requested {
        None => PathBuf::from("keybindings.json"),
        Some(value) => {
            let expanded = value
                .strip_prefix("~/")
                .map(|relative| home.join(relative))
                .unwrap_or_else(|| PathBuf::from(value));
            if expanded.is_absolute() {
                expanded
                    .strip_prefix(root)
                    .map_err(|_| io::ErrorKind::PermissionDenied)?
                    .to_owned()
            } else {
                expanded
            }
        }
    };
    let components: Vec<_> = path
        .components()
        .map(|component| match component {
            Component::Normal(name) => Ok(name),
            _ => Err(io::ErrorKind::PermissionDenied),
        })
        .collect::<std::result::Result<_, _>>()?;
    let (name, dirs) = components
        .split_last()
        .ok_or(io::ErrorKind::PermissionDenied)?;
    // The pi agent directory can also contain credentials; it is not a public file tree.
    if *name != "keybindings.json" {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // Only the configured agent root may be a symlink; user input never selects it.
    let root = match std::fs::symlink_metadata(root) {
        Ok(meta) if meta.is_symlink() => {
            let uid = nix::unistd::geteuid().as_raw();
            if meta.uid() != uid
                || root
                    .parent()
                    .is_none_or(|parent| crate::protected_ancestor(parent).is_err())
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let target = root.canonicalize()?;
            if std::fs::metadata(&target)?.uid() != uid
                || crate::protected_ancestor(&target).is_err()
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            target
        }
        Ok(_) => root.to_path_buf(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let opened = (|| {
        let mut handle = open(&root, dir_flags, Mode::empty())?;
        for dir in dirs {
            handle = openat(&handle, *dir, dir_flags, Mode::empty())?;
        }
        openat(&handle, *name, flags | OFlag::O_NONBLOCK, Mode::empty())
    })();
    let file = match opened {
        Ok(handle) => File::from(handle),
        Err(Errno::ENOENT) => return Ok(None),
        Err(Errno::ELOOP | Errno::ENOTDIR) => return Err(io::ErrorKind::PermissionDenied.into()),
        Err(other) => return Err(other.into()),
    };
    if !file.metadata()?.is_file() || file.metadata()?.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut text = String::new();
    file.take(BINDINGS_MAX + 1).read_to_string(&mut text)?;
    if text.len() as u64 > BINDINGS_MAX {
        return Err(io::Error::other("keybindings file is too large"));
    }
    Ok(Some(text))
}

/// Test fixture shared by the tests of every module that connects to herdr.
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod full_queue_fixture {
    use std::io;
    use std::path::Path;

    /// Binds a non-blocking listener whose listen queue is already full
    /// and returns the clients that fill it. Never loops unboundedly: if
    /// the queue does not report `WouldBlock` quickly, it fails the test.
    pub(crate) fn full_backlog_socket(
        path: &Path,
    ) -> (std::os::unix::net::UnixListener, Vec<socket2::Socket>) {
        let listener =
            socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None).unwrap();
        listener
            .bind(&socket2::SockAddr::unix(path).unwrap())
            .unwrap();
        listener.listen(0).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut queued = Vec::new();
        for _ in 0..64 {
            let client =
                socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None).unwrap();
            client.set_nonblocking(true).unwrap();
            match client.connect(&socket2::SockAddr::unix(path).unwrap()) {
                Ok(()) => queued.push(client),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    assert!(!queued.is_empty());
                    return (std::os::unix::net::UnixListener::from(listener), queued);
                }
                Err(error) => panic!("unexpected error while filling the queue: {error}"),
            }
        }
        panic!("the listen queue never reported full");
    }
}

/// herdr 0.9.5 returns at most this many rows from one `pane.read`, newest last.
pub const MAX_READ_LINES: u64 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadSource {
    /// Rows currently shown in the pane's viewport, wherever it is scrolled.
    Viewport,
    /// The most recent rows of the screen and scrollback, in display (wrapped) rows.
    Scrollback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollMetrics {
    pub offset: u64,
    pub max_offset: u64,
    pub viewport_rows: u64,
}

impl ScrollMetrics {
    fn parse(info: &Value) -> Result<Self> {
        let scroll = info
            .get("scroll")
            .filter(|scroll| !scroll.is_null())
            .context("missing herdr scroll metrics")?;
        let field = |name: &str| {
            scroll[name]
                .as_u64()
                .with_context(|| format!("invalid herdr scroll {name}"))
        };
        Ok(Self {
            offset: field("offset_from_bottom")?,
            max_offset: field("max_offset_from_bottom")?,
            viewport_rows: field("viewport_rows")?.max(1),
        })
    }
}

#[derive(Debug)]
pub struct ScreenRead {
    /// The terminal herdr reported for the pane when the read began.
    pub terminal_id: Option<String>,
    /// Oldest first. Without trailing blank rows.
    pub rows: Vec<String>,
    /// `true` when older rows exist that this read did not return.
    pub truncated: bool,
    /// Blank rows between the last returned row and the bottom of the buffer.
    pub blank_below: u64,
    pub scroll: ScrollMetrics,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn user_owned_agent_alias_does_not_allow_links_under_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let target = home.join("relocated");
        let alias = home.join("agent");
        std::fs::create_dir(&target).unwrap();
        symlink(&target, &alias).unwrap();
        std::fs::write(target.join("keybindings.json"), "{}").unwrap();
        assert_eq!(
            keybindings(&alias, home, Some("~/agent/keybindings.json"))
                .unwrap()
                .as_deref(),
            Some("{}")
        );
        std::fs::create_dir(target.join("sub")).unwrap();
        symlink(
            target.join("keybindings.json"),
            target.join("sub/keybindings.json"),
        )
        .unwrap();
        assert_eq!(
            keybindings(&alias, home, Some("sub/keybindings.json"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn display_text_strips_controls_and_limits_length() {
        assert_eq!(
            display_text("a\x1b[31m\tb\n\u{202e}c\u{200d}d  ", 80).as_deref(),
            Some("a [31m b c\u{200d}d")
        );
        assert_eq!(display_text(" \u{feff}\x07 ", 80), None);
        assert_eq!(display_text("abcdef", 4).as_deref(), Some("abc…"));
        assert_eq!(display_text("ab cdef", 4).as_deref(), Some("ab…"));
    }

    #[test]
    fn list_projects_herdr_sidebar_fields() {
        let panes: Vec<Pane> = serde_json::from_value(json!([
            {"pane_id":"w1:p1","terminal_id":"t1","workspace_id":"w1","tab_id":"w1:t1",
             "display_agent":"🟧 [main] orange-beaver","agent":"pi","agent_status":"working",
             "state_labels":{"working":"Running\ttests\u{1b}","done":7},"tokens":{"color":"orange","summary":"Other"},
             "title":"Test runner","terminal_title_stripped":"~/src - fish"},
            {"pane_id":"w1:p2","terminal_id":"t2","workspace_id":"w1","tab_id":"w1:t2",
             "agent_status":"unknown","terminal_title_stripped":"~/src - fish","display_agent":"Pi",
             "state_labels":{"idle":"x"},"tokens":{"color":"url(x)","summary":"Shell summary"}},
            {"pane_id":"w2:p1","terminal_id":"t3","workspace_id":"w2","tab_id":"w2:t1","label":"\u{1b}","agent":"pi"},
            {"pane_id":"w2:p2","terminal_id":"t4","workspace_id":"w2","tab_id":"w2:t1","display_agent":"Pi","agent_status":"unknown"},
            {"pane_id":"w2:p3","terminal_id":"t5","workspace_id":"w2","tab_id":"w2:t1",
             "label":"Renamed","title":"Reported title","terminal_title_stripped":"fish","display_agent":"Pi"}
        ]))
        .unwrap();
        let workspaces = json!([{"workspace_id":"w1","number":1,"label":"~","agent_status":"working",
            "worktree":{"repo_name":"beardr\u{202e}","repo_root":"/not-returned"}},
            {"workspace_id":"w2","number":0,"label":"","agent_status":"unknown"}]);
        let tabs = json!([{"tab_id":"w1:t1","number":1,"label":"1","agent_status":"working"},
            {"tab_id":"w1:t2","number":2,"label":"logs"}]);
        let agents = json!([
            {"pane_id":"w1:p1","terminal_id":"t1","agent_status":"working","state_change_seq":23},
            {"pane_id":"w1:p2","terminal_id":"different","agent_status":"unknown","state_change_seq":99},
            {"pane_id":"w2:p1","terminal_id":"t3","agent_status":"working","state_change_seq":71},
            {"pane_id":"w2:p2","terminal_id":"t4","agent_status":"unknown","state_change_seq":9007199254740992u64}
        ]);
        let list = project_list(
            &panes,
            &workspaces,
            &tabs,
            &agents,
            "local",
            "devbox",
            "linux",
        )
        .unwrap();
        assert_eq!(
            list[0],
            json!({"paneId":"w1:p1","terminalId":"t1","label":"Test runner",
            "host":{"id":"local","label":"devbox","platform":"linux"},
            "workspace":{"id":"w1","label":"~","number":1,"agentStatus":"working","order":0,"repoName":"beardr"},
            "tab":{"id":"w1:t1","label":"1","number":1},
            "agent":"pi","agentName":"🟧 [main] orange-beaver","agentStatus":"working","stateChangeSeq":23,
            "summary":"Running tests","color":"orange"})
        );
        assert_eq!(list[1]["label"], "~/src - fish");
        assert_eq!(list[1]["summary"], "Shell summary");
        assert!(list[1].get("agentStatus").is_none() && list[1].get("color").is_none());
        assert!(list[1].get("agentName").is_none());
        assert_eq!(list[2]["label"], "w2:p1");
        assert_eq!(list[2]["agentName"], "pi");
        assert!(list[2].get("stateChangeSeq").is_none());
        assert_eq!(
            list[2]["workspace"],
            json!({"id":"w2","label":"w2","order":1})
        );
        assert_eq!(list[2]["tab"], json!({"id":"w2:t1","label":"w2:t1"}));
        assert_eq!(list[3]["agentName"], "Pi");
        assert!(list[3].get("stateChangeSeq").is_none());
        assert_eq!(list[4]["label"], "Renamed");
        assert!(list[4].get("agentName").is_none());
    }

    #[test]
    fn pane_list_uses_effective_team_status_without_changing_herdr_group_status() {
        let cases = [
            (Some("pi"), "idle", json!("working"), Some("working")),
            (Some("pi"), "idle", json!("waiting"), Some("working")),
            (Some("pi"), "idle", json!("needs-you"), Some("working")),
            (Some("pi"), "idle", json!("done"), Some("idle")),
            (Some("pi"), "idle", Value::Null, Some("idle")),
            (Some("pi"), "idle", json!(true), Some("idle")),
            (Some("pi"), "blocked", json!("waiting"), Some("blocked")),
            (Some("pi"), "blocked", json!("needs-you"), Some("blocked")),
            (Some("pi"), "done", json!("waiting"), Some("working")),
            (Some("pi"), "done", json!("needs-you"), Some("working")),
            (Some("pi"), "done", json!("working"), Some("working")),
            (Some("pi"), "done", json!("done"), Some("done")),
            (Some("pi"), "done", Value::Null, Some("done")),
            (Some("codex"), "done", json!("waiting"), Some("done")),
            (Some("codex"), "done", json!("needs-you"), Some("done")),
            (Some("pi"), "unknown", json!("waiting"), None),
            (Some("claude"), "idle", json!("waiting"), Some("idle")),
            (Some("codex"), "idle", json!("working"), Some("idle")),
            (None, "idle", json!("waiting"), Some("idle")),
        ];
        let panes: Vec<Pane> = cases
            .iter()
            .enumerate()
            .map(|(id, (agent, raw, token, _))| {
                serde_json::from_value(json!({
                    "pane_id":format!("w1:p{id}"), "terminal_id":format!("t{id}"),
                    "workspace_id":"w1", "tab_id":"w1:t1", "agent":agent, "agent_status":raw,
                    "state_labels":{"working":"Running the team", "idle":"Idle"},
                    "tokens":{"team_state":token},
                }))
                .unwrap()
            })
            .collect();
        let workspaces = json!([{"workspace_id":"w1","agent_status":"idle"}]);
        for host in ["local", "ssh:remote"] {
            let list = project_list(
                &panes,
                &workspaces,
                &json!([]),
                &Value::Null,
                host,
                "Host",
                "linux",
            )
            .unwrap();
            for (pane, (_, _, _, expected)) in list.iter().zip(&cases) {
                assert_eq!(pane["agentStatus"].as_str(), *expected);
                assert_eq!(pane["workspace"]["agentStatus"], "idle");
                assert!(pane.get("tokens").is_none());
            }
            assert_eq!(list[0]["summary"], "Running the team");
        }
    }

    #[test]
    fn shell_display_metadata_preserves_full_label_and_exports_only_the_directory_name() {
        let title = format!("~/example/{}demo - fish", "parent/".repeat(16));
        let panes: Value = json!([
            {"pane_id":"p1","terminal_id":"t1","workspace_id":"w1","tab_id":"tab1",
             "terminal_title_stripped":title,"cwd":"/example/stale", "foreground_cwd":"/example/한글 work/"},
            {"pane_id":"p2","terminal_id":"t2","workspace_id":"w1","tab_id":"tab1",
             "cwd":"/example/demo/", "foreground_cwd":""},
            {"pane_id":"p3","terminal_id":"t3","workspace_id":"w1","tab_id":"tab1",
             "agent":"pi","title":"Agent title","cwd":"/example/agent"}
        ]);
        let panes: Vec<Pane> = serde_json::from_value(panes).unwrap();
        for host in ["local", "machine"] {
            let list = project_list(
                &panes,
                &json!([]),
                &json!([]),
                &Value::Null,
                host,
                "Test machine",
                "linux",
            )
            .unwrap();
            assert_ne!(list[0]["label"], title);
            assert_eq!(list[0]["fullLabel"], title);
            assert_eq!(list[0]["cwdName"], "한글 work");
            assert_eq!(list[1]["cwdName"], "demo");
            assert!(list[1].get("fullLabel").is_none());
            assert!(list[0].get("cwd").is_none());
            assert!(list[2].get("fullLabel").is_none());
            assert!(list[2].get("cwdName").is_none());
        }
    }

    #[test]
    fn worktree_projection_omits_paths_and_includes_an_empty_parent() {
        let panes: Vec<Pane> = serde_json::from_value(json!([
            {"pane_id":"child:p1","terminal_id":"t1","workspace_id":"child","tab_id":"child:t1"},
            {"pane_id":"second:p1","terminal_id":"t2","workspace_id":"second","tab_id":"second:t1"}
        ]))
        .unwrap();
        let worktree = |is_linked| {
            json!({"repo_key":"/local/sensitive/path", "repo_root":"/local/sensitive/path",
            "checkout_path":"/local/checkout/path", "is_linked_worktree":is_linked})
        };
        let workspaces = json!([
            {"workspace_id":"parent","label":"Main","worktree":worktree(false)},
            {"workspace_id":"second","label":"Also main","worktree":worktree(false)},
            {"workspace_id":"child","label":"Worktree","worktree":worktree(true)}
        ]);
        let list = project_list(
            &panes,
            &workspaces,
            &json!([]),
            &Value::Null,
            "machine",
            "Label",
            "linux",
        )
        .unwrap();
        let child = &list[0]["workspace"];
        let second = &list[1]["workspace"];
        assert_eq!(child["order"], 2);
        assert_eq!(second["order"], 1);
        assert_eq!(child["worktree"]["isLinkedWorktree"], true);
        assert_eq!(second["worktree"]["isLinkedWorktree"], false);
        let key = child["worktree"]["repoKey"].as_str().unwrap();
        assert_eq!(key.len(), 64);
        assert_eq!(second["worktree"]["repoKey"], key);
        assert_eq!(
            child["worktree"]["emptyParents"],
            json!([
                {"id":"parent","label":"Main","order":0,"worktree":{"repoKey":key,"isLinkedWorktree":false}}
            ])
        );
        assert!(!json!(list).to_string().contains("/local/"));
    }

    #[test]
    fn herdr_socket_must_exist_and_not_be_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("socket");
        let mut herdr = Herdr {
            socket: socket.clone(),
            binary: "unused".into(),
            label: "Test".into(),
            remote: None,
            tab_focus: Default::default(),
        };
        assert!(herdr.check_socket().is_err());
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        herdr.check_socket().unwrap();
        herdr.socket = dir.path().join("link");
        symlink(&socket, &herdr.socket).unwrap();
        assert!(herdr.check_socket().is_err());
    }

    #[test]
    fn keybindings_blocks_escape_and_handles_missing() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let root = home.join(".pi/agent");
        std::fs::create_dir_all(&root).unwrap();
        let secret = home.join("secret");
        std::fs::write(&secret, "no").unwrap();
        assert_eq!(keybindings(&root, home, None).unwrap(), None);
        std::fs::write(root.join("keybindings.json"), "{}").unwrap();
        assert_eq!(
            keybindings(&root, home, Some("~/.pi/agent/keybindings.json"))
                .unwrap()
                .as_deref(),
            Some("{}")
        );
        std::fs::write(root.join("auth.json"), "private").unwrap();
        std::fs::create_dir(root.join("symlink")).unwrap();
        symlink(&secret, root.join("symlink/keybindings.json")).unwrap();
        symlink(home, root.join("dirlink")).unwrap();
        std::fs::create_dir(root.join("hardlink")).unwrap();
        std::fs::hard_link(&secret, root.join("hardlink/keybindings.json")).unwrap();
        for path in [
            "../../keybindings.json",
            "auth.json",
            "symlink/keybindings.json",
            "hardlink/keybindings.json",
            "dirlink/keybindings.json",
            "~/keybindings.json",
        ] {
            assert_eq!(
                keybindings(&root, home, Some(path)).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }

    async fn fake_herdr(
        reply: &'static str,
    ) -> (tempfile::TempDir, Herdr, tokio::task::JoinHandle<String>) {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("herdr.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
            line
        });
        (dir, herdr_at(socket), server)
    }

    #[tokio::test]
    async fn rpc_sends_one_request_line_and_returns_the_result() {
        let (_dir, herdr, server) =
            fake_herdr("{\"id\":\"beardr\",\"result\":{\"ok\":true}}\n").await;
        let result = herdr
            .rpc("pane.get", json!({"pane_id":"p1"}))
            .await
            .unwrap();
        assert_eq!(result, json!({"ok":true}));
        let request: Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(
            request,
            json!({"id":"beardr","method":"pane.get","params":{"pane_id":"p1"}})
        );
    }

    #[tokio::test]
    async fn rpc_sends_a_request_larger_than_the_socket_buffer_once_and_in_order() {
        let (_dir, herdr, server) = fake_herdr("{\"id\":\"beardr\",\"result\":{}}\n").await;
        let text = "한".repeat(1 << 20);
        herdr
            .rpc("pane.send_text", json!({"pane_id":"p1","text":text}))
            .await
            .unwrap();
        let request: Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(request["params"]["text"].as_str(), Some(text.as_str()));
    }

    #[tokio::test]
    async fn rpc_keeps_herdr_rejection_codes() {
        let (_dir, herdr, _server) = fake_herdr(
            "{\"id\":\"beardr\",\"error\":{\"code\":\"pane_not_found\",\"message\":\"x\"}}\n",
        )
        .await;
        let error = herdr
            .rpc("pane.get", json!({"pane_id":"p1"}))
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<HerdrRejected>().unwrap().code,
            "pane_not_found"
        );
    }

    #[tokio::test]
    async fn rpc_recognises_only_an_unknown_method_as_one_herdr_did_not_run() {
        for (reply, unknown) in [
            (
                "{\"id\":\"beardr\",\"error\":{\"code\":\"invalid_request\",\"message\":\"invalid request: unknown variant `pane.get`, expected one of `ping`, `server.stop` at line 1 column 53\"}}\n",
                true,
            ),
            // The code alone, another method's name or another parse failure is not enough.
            ("{\"id\":\"beardr\",\"error\":{\"code\":\"invalid_request\"}}\n", false),
            (
                "{\"id\":\"beardr\",\"error\":{\"code\":\"invalid_request\",\"message\":\"invalid request: unknown variant `pane.list`, expected one of `ping`\"}}\n",
                false,
            ),
            (
                "{\"id\":\"beardr\",\"error\":{\"code\":\"invalid_request\",\"message\":\"invalid request: missing field `pane_id` at line 1 column 52\"}}\n",
                false,
            ),
            (
                "{\"id\":\"beardr\",\"error\":{\"code\":\"command_failed\",\"message\":\"invalid request: unknown variant `pane.get`, expected one of `ping`\"}}\n",
                false,
            ),
        ] {
            let (_dir, herdr, _server) = fake_herdr(reply).await;
            let error = herdr
                .rpc("pane.get", json!({"pane_id":"p1"}))
                .await
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<HerdrRejected>().unwrap().unknown_method,
                unknown,
                "{reply}"
            );
        }
    }

    #[tokio::test]
    async fn rpc_fails_when_herdr_closes_without_a_reply() {
        let (_dir, herdr, _server) = fake_herdr("").await;
        assert!(herdr
            .rpc("pane.get", json!({"pane_id":"p1"}))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn rpc_fails_when_the_socket_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let herdr = herdr_at(dir.path().join("missing.sock"));
        assert!(herdr
            .rpc("pane.get", json!({"pane_id":"p1"}))
            .await
            .is_err());
    }

    #[test]
    fn connect_outcomes_distinguish_a_full_queue_from_a_pending_connect() {
        use nix::errno::Errno;
        let error = |errno: Errno| Err(io::Error::from_raw_os_error(errno as i32));
        assert_eq!(classify_connect(Ok(())).unwrap(), ConnectOutcome::Connected);
        assert_eq!(
            classify_connect(error(Errno::EAGAIN)).unwrap(),
            ConnectOutcome::QueueFull
        );
        assert_eq!(
            classify_connect(error(Errno::EINPROGRESS)).unwrap(),
            ConnectOutcome::InProgress
        );
        for errno in [Errno::ECONNREFUSED, Errno::ENOENT] {
            assert_eq!(
                classify_connect(error(errno)).unwrap_err().raw_os_error(),
                Some(errno as i32)
            );
        }
    }

    fn herdr_at(socket: PathBuf) -> Herdr {
        Herdr {
            socket,
            binary: "herdr".into(),
            label: "test".into(),
            remote: None,
            tab_focus: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    // A full listen queue makes a non-blocking unix connect fail with EAGAIN
    // on Linux. Other systems report it differently (for example
    // ECONNREFUSED), so these tests only run where that behaviour is known.
    #[cfg(target_os = "linux")]
    mod full_listen_queue {
        use super::*;

        use super::super::full_queue_fixture::full_backlog_socket;

        #[tokio::test]
        async fn rpc_waits_for_a_full_listen_queue_and_sends_the_request_once() {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("herdr.sock");
            let (listener, queued) = full_backlog_socket(&socket);
            let listener = tokio::net::UnixListener::from_std(listener).unwrap();
            let herdr = herdr_at(socket);
            let call = herdr.rpc("pane.get", json!({"pane_id":"p1"}));
            tokio::pin!(call);
            // Poll once while the queue is still full, before any accept can free a slot.
            assert!(futures_util::poll!(&mut call).is_pending());
            let serve = async {
                for _ in &queued {
                    listener.accept().await.unwrap();
                }
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["method"], "pane.get");
                stream
                    .get_mut()
                    .write_all(b"{\"id\":\"beardr\",\"result\":{\"ok\":true}}\n")
                    .await
                    .unwrap();
                assert_eq!(stream.read_line(&mut line).await.unwrap(), 0);
            };
            let (result, ()) = timeout(Duration::from_secs(5), async { tokio::join!(call, serve) })
                .await
                .unwrap();
            assert_eq!(result.unwrap(), json!({"ok":true}));
        }

        #[tokio::test]
        async fn plain_connect_waits_for_a_full_listen_queue_and_cancels_cleanly() {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("herdr.sock");
            let (listener, queued) = full_backlog_socket(&socket);
            // A cancelled wait leaves nothing behind in the queue.
            let cancelled = timeout(Duration::from_millis(50), connect_herdr_socket(&socket)).await;
            assert!(cancelled.is_err());
            let mut accepted = 0;
            while listener.accept().is_ok() {
                accepted += 1;
            }
            assert_eq!(accepted, queued.len());
            // The queue has room again, so a new connect succeeds.
            let (stream, _) = tokio::join!(connect_herdr_socket(&socket), async {
                tokio::time::sleep(Duration::from_millis(20)).await;
            });
            stream.unwrap();
            assert!(listener.accept().is_ok());
        }

        #[tokio::test]
        async fn plain_connect_succeeds_once_the_queue_drains() {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("herdr.sock");
            let (listener, queued) = full_backlog_socket(&socket);
            let listener = tokio::net::UnixListener::from_std(listener).unwrap();
            let connect = connect_herdr_socket(&socket);
            tokio::pin!(connect);
            assert!(futures_util::poll!(&mut connect).is_pending());
            let drain = async {
                for _ in &queued {
                    listener.accept().await.unwrap();
                }
                listener.accept().await.unwrap();
            };
            let (stream, ()) = timeout(Duration::from_secs(5), async {
                tokio::join!(connect, drain)
            })
            .await
            .unwrap();
            stream.unwrap();
        }

        #[tokio::test(start_paused = true)]
        async fn rpc_gives_up_at_the_api_timeout_when_the_listen_queue_stays_full() {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("herdr.sock");
            let (listener, queued) = full_backlog_socket(&socket);
            let herdr = herdr_at(socket);
            let started = tokio::time::Instant::now();
            let error = herdr
                .rpc("pane.get", json!({"pane_id":"p1"}))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("herdr API timeout"), "{error:#}");
            assert!(started.elapsed() >= API_TIMEOUT);
            // Nothing but the queued clients ever connected. The listener is
            // non-blocking, so draining it cannot hang.
            let count = queued.len();
            let mut accepted = 0;
            while listener.accept().is_ok() {
                accepted += 1;
            }
            assert_eq!(accepted, count);
        }

        #[tokio::test(start_paused = true)]
        async fn rpc_cancelled_while_the_listen_queue_is_full_sends_nothing() {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("herdr.sock");
            let (listener, queued) = full_backlog_socket(&socket);
            let herdr = herdr_at(socket);
            let cancelled = timeout(
                Duration::from_millis(100),
                herdr.rpc("pane.get", json!({"pane_id":"p1"})),
            )
            .await;
            assert!(cancelled.is_err());
            // Every accept and read below is non-blocking, so none can hang.
            for _ in &queued {
                let (stream, _) = listener.accept().unwrap();
                stream.set_nonblocking(true).unwrap();
                let mut buffer = [0u8; 1];
                let read = io::Read::read(&mut &stream, &mut buffer);
                assert!(matches!(&read, Err(error) if error.kind() == io::ErrorKind::WouldBlock));
            }
            assert!(
                listener.accept().is_err(),
                "the cancelled rpc must not stay queued"
            );
        }
    }
}
