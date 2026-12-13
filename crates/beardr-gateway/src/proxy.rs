use std::{
    ffi::{CStr, CString},
    fs::{self, DirBuilder},
    future::Future,
    io::{self, BufRead, IsTerminal, Write},
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context as TaskContext, Poll},
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Extension, Router,
};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use nix::unistd::{geteuid, Gid, Uid, User};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpSocket, UnixListener},
    sync::{watch, Semaphore},
    task::JoinHandle,
};

use crate::{auth::PathKind, web, App, BoundPath, Config};

pub const RISKS: &str = "Anyone on the public internet can reach the configured HTTPS route. Only enable it if you intend to expose it. The reverse proxy that terminates TLS, including a third-party service, can read and alter keystrokes and terminal output.";

pub const TCP_RISK: &str = "Use TCP only on a host with no other local users. Another user can bind this port while the gateway is down and intercept session cookies. Disable the reverse proxy route before stopping the gateway, or use a Unix socket with --proxy-user.";
pub(crate) const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const MAX_CONNECTIONS: usize = 128;
pub(crate) const MAX_PENDING_UPGRADES: usize = 16;

#[derive(Clone)]
pub struct Endpoint {
    pub origin: String,
    pub authority: String,
}

impl Endpoint {
    pub fn parse(input: &str) -> Result<Self> {
        let authority = input
            .strip_prefix("https://")
            .and_then(|value| canonical_authority(value.strip_suffix('/').unwrap_or(value)))
            .context(
                "enter an HTTPS origin, with an optional port and no path, query, or fragment",
            )?;
        Ok(Self {
            origin: format!("https://{authority}"),
            authority,
        })
    }
}

pub fn canonical_authority(value: &str) -> Option<String> {
    if value.contains('@') || !value.is_ascii() {
        return None;
    }
    let parsed = value.parse::<axum::http::uri::Authority>().ok()?;
    let hostname = parsed.host();
    let suffix = value.strip_prefix(hostname)?;
    let port = if suffix.is_empty() {
        443
    } else {
        let digits = suffix.strip_prefix(':')?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u16>().ok().filter(|&port| port > 0)?
    };
    let host = if let Some(ip) = hostname
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        format!("[{}]", ip.parse::<std::net::Ipv6Addr>().ok()?)
    } else {
        if hostname.len() > 253
            || !hostname.split('.').all(|part| {
                !part.is_empty()
                    && part.len() <= 63
                    && !part.starts_with('-')
                    && !part.ends_with('-')
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        {
            return None;
        }
        hostname.to_ascii_lowercase()
    };
    // Reject URL spellings whose host a browser would reinterpret (e.g. hex/short IPv4).
    let url = reqwest::Url::parse(&format!("https://{host}/")).ok()?;
    if url.host_str() != Some(&host) {
        return None;
    }
    Some(if port == 443 {
        host
    } else {
        format!("{host}:{port}")
    })
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Upstream {
    Unix { uid: u32 },
    Tcp { port: u16 },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub origin: String,
    upstream: Upstream,
}

impl Setup {
    pub fn unix(origin: String) -> Self {
        Self {
            origin,
            upstream: Upstream::Unix {
                uid: geteuid().as_raw(),
            },
        }
    }

    fn endpoint(&self) -> Result<Endpoint> {
        let endpoint = Endpoint::parse(&self.origin)?;
        ensure!(
            endpoint.origin == self.origin,
            "proxy origin is not canonical"
        );
        ensure!(
            !matches!(self.upstream, Upstream::Tcp { port: 0 }),
            "proxy TCP port must not be zero"
        );
        Ok(endpoint)
    }

    pub fn target(&self, state: &Path) -> Result<String> {
        Ok(match self.upstream {
            Upstream::Unix { uid } => format!(
                "Unix socket {} (peer UID {uid})",
                socket_path(state)?.display()
            ),
            Upstream::Tcp { port } => {
                format!("HTTP 127.0.0.1:{port} (any local process can connect)")
            }
        })
    }

    pub fn write_examples(&self, state: &Path, out: &mut impl Write) -> Result<()> {
        let (caddy, nginx) = match self.upstream {
            Upstream::Unix { .. } => {
                let path = socket_path(state)?;
                let path = path.to_str().context("proxy socket path is not UTF-8")?;
                (format!("unix/{path}"), format!("http://unix:{path}"))
            }
            Upstream::Tcp { port } => (
                format!("127.0.0.1:{port}"),
                format!("http://127.0.0.1:{port}"),
            ),
        };
        fn quoted(value: &str) -> String {
            format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
        }
        let endpoint = self.endpoint()?;
        let authority: axum::http::uri::Authority = endpoint.authority.parse()?;
        writeln!(
            out,
            "\nCaddy (WebSocket works without extra headers):\n{} {{\n    reverse_proxy {}\n}}",
            endpoint.origin,
            quoted(&caddy)
        )?;
        writeln!(
            out,
            "\nnginx (inside http; replace the TLS certificate paths):"
        )?;
        writeln!(
            out,
            "map $http_upgrade $beardr_connection {{\n    default upgrade;\n    '' close;\n}}"
        )?;
        writeln!(
            out,
            "server {{\n    listen {} ssl;\n    server_name {};",
            authority.port_u16().unwrap_or(443),
            authority.host()
        )?;
        writeln!(
            out,
            "    ssl_certificate /path/to/fullchain.pem;\n    ssl_certificate_key /path/to/privkey.pem;"
        )?;
        writeln!(
            out,
            "    location / {{\n        client_max_body_size 32m;\n        proxy_pass {};\n        proxy_http_version 1.1;\n        proxy_set_header Host $http_host;\n        proxy_set_header Upgrade $http_upgrade;\n        proxy_set_header Connection $beardr_connection;\n    }}\n}}",
            quoted(&nginx)
        )?;
        writeln!(
            out,
            "The 32m limit matches the gateway's 32 MiB upload limit. Keep proxy_pass without a URI suffix. See docs/user-domain.ko.md for details."
        )?;
        Ok(())
    }

    pub fn uses_tcp(&self) -> bool {
        matches!(self.upstream, Upstream::Tcp { .. })
    }

    pub fn access_warning(&self, state: &Path) -> Result<Option<String>> {
        let Upstream::Unix { uid } = self.upstream else {
            return Ok(None);
        };
        if uid == geteuid().as_raw() || uid == 0 {
            return Ok(None);
        }
        let path = socket_path(state)?;
        let user = User::from_uid(Uid::from_raw(uid))?;
        let groups = user
            .as_ref()
            .map(|user| {
                let name = CString::new(user.name.as_str())?;
                user_groups(&name, user.gid)
            })
            .transpose()?
            .unwrap_or_default();
        for parent in path.ancestors().skip(2) {
            let metadata = fs::metadata(parent)?;
            let mode = metadata.mode();
            let bit = if metadata.uid() == uid {
                0o100
            } else if groups.iter().any(|group| group.as_raw() == metadata.gid()) {
                0o010
            } else {
                0o001
            };
            if mode & bit == 0 {
                return Ok(Some(format!(
                    "proxy UID {uid} may not traverse {}. Use a protected BEARDR_STATE_DIR whose parent the proxy can traverse, or explicitly opt in to loopback TCP.",
                    parent.display()
                )));
            }
        }
        Ok(None)
    }
}

#[cfg(not(target_os = "macos"))]
fn user_groups(name: &CStr, primary: Gid) -> Result<Vec<Gid>> {
    Ok(nix::unistd::getgrouplist(name, primary)?)
}

#[cfg(target_os = "macos")]
fn user_groups(name: &CStr, primary: Gid) -> Result<Vec<Gid>> {
    use nix::libc;

    const MAX_GROUPS: usize = 65_536;
    let mut groups = vec![0; 16];
    loop {
        let mut count = libc::c_int::try_from(groups.len())?;
        // Darwin takes an int buffer and its element count, not a gid_t buffer.
        let status = unsafe {
            libc::getgrouplist(
                name.as_ptr(),
                primary.as_raw() as libc::c_int,
                groups.as_mut_ptr(),
                &mut count,
            )
        };
        let count = usize::try_from(count)?;
        if status == 0 {
            ensure!(count <= groups.len(), "invalid macOS group list size");
            groups.truncate(count);
            return Ok(groups
                .into_iter()
                .map(|gid| Gid::from_raw(gid as libc::gid_t))
                .collect());
        }
        // Darwin can report only the size of the partial list on failure.
        let next = (groups.len() * 2).max(count);
        ensure!(
            status == -1 && count >= groups.len() && next <= MAX_GROUPS,
            "could not retrieve a complete macOS group list"
        );
        groups.resize(next, 0);
    }
}

fn socket_path(state: &Path) -> Result<PathBuf> {
    let name = state
        .file_name()
        .context("missing gateway state directory name")?;
    let mut proxy = name.to_os_string();
    proxy.push("-proxy");
    Ok(state.with_file_name(proxy).join("http.sock"))
}

pub fn load(state: &Path) -> Result<Option<Setup>> {
    let path = state.join("proxy.json");
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let setup: Option<Setup> = serde_json::from_reader(file).context("read proxy settings")?;
    if let Some(setup) = &setup {
        setup.endpoint()?;
    }
    Ok(setup)
}

fn save(state: &Path, setup: Option<&Setup>) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(state)?;
    serde_json::to_writer(&mut temp, &setup)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(state.join("proxy.json"))?;
    Ok(())
}

struct Bound {
    listener: Listener,
    path: Option<BoundPath>,
}

fn bind(state: &Path, setup: &Setup) -> Result<Bound> {
    let (socket, path) = match setup.upstream {
        Upstream::Unix { uid } => {
            let path = socket_path(state)?;
            let dir = path.parent().context("missing proxy socket directory")?;
            let wanted = if uid == geteuid().as_raw() {
                0o700
            } else {
                0o711
            };
            match DirBuilder::new().mode(0o700).create(dir) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
            let metadata = fs::symlink_metadata(dir)?;
            ensure!(
                metadata.is_dir()
                    && metadata.uid() == geteuid().as_raw()
                    && metadata.mode() & 0o066 == 0,
                "refusing to use an untrusted proxy socket directory"
            );
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            let (listener, bound) = crate::bind(path.clone())?;
            if wanted == 0o711 {
                // Linux requires write permission to connect; the kernel peer UID is
                // checked before accepting HTTP on Linux and macOS.
                fs::set_permissions(&bound.path, fs::Permissions::from_mode(0o622))?;
                fs::set_permissions(dir, fs::Permissions::from_mode(wanted))?;
            }
            (Socket::Unix(listener, uid), Some(bound))
        }
        Upstream::Tcp { port } => {
            let socket = TcpSocket::new_v4()?;
            // Permit rebinding after TIME_WAIT, but never share a live listening port.
            socket.set_reuseaddr(true)?;
            socket.bind((Ipv4Addr::LOCALHOST, port).into()).with_context(|| {
                format!("cannot bind proxy TCP port 127.0.0.1:{port}; another process may already own it. Disable the reverse proxy route until this is resolved")
            })?;
            (Socket::Tcp(socket.listen(MAX_CONNECTIONS as u32)?), None)
        }
    };
    Ok(Bound {
        listener: Listener(socket),
        path,
    })
}

enum Socket {
    Unix(UnixListener, u32),
    Tcp(TcpListener),
}

struct Listener(Socket);

impl Listener {
    async fn accept(&self) -> Box<dyn Stream> {
        loop {
            let result: io::Result<Option<Box<dyn Stream>>> = match &self.0 {
                Socket::Unix(listener, uid) => listener.accept().await.map(|(stream, _)| {
                    stream
                        .peer_cred()
                        .is_ok_and(|cred| cred.uid() == *uid)
                        .then(|| Box::new(stream) as Box<dyn Stream>)
                }),
                Socket::Tcp(listener) => listener
                    .accept()
                    .await
                    .map(|(stream, _)| Some(Box::new(stream) as Box<dyn Stream>)),
            };
            match result {
                Ok(Some(stream)) => return stream,
                Ok(None) => {}
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
}

pub(crate) async fn limit_pending_upgrades(
    State(limit): State<Arc<Semaphore>>,
    req: Request,
    next: Next,
) -> Response {
    if req.method() != Method::GET
        || !matches!(req.uri().path(), "/api/ws" | "/api/graphics")
        || !req.headers().contains_key(header::UPGRADE)
    {
        return next.run(req).await;
    }
    // Keep upgrades bounded until routing has accepted or rejected authentication.
    // An accepted WebSocket keeps its connection permit, not this handshake permit.
    let Ok(_permit) = limit.try_acquire() else {
        return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "1")]).into_response();
    };
    next.run(req).await
}

pub(crate) async fn serve_tcp(listener: TcpListener, stop: watch::Receiver<()>, router: Router) {
    let router = router.layer(middleware::from_fn_with_state(
        Arc::new(Semaphore::new(MAX_PENDING_UPGRADES)),
        limit_pending_upgrades,
    ));
    serve(Listener(Socket::Tcp(listener)), stop, router).await;
}

async fn serve(listener: Listener, stop: watch::Receiver<()>, router: Router) {
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let service = TowerToHyperService::new(router);
    loop {
        let stream = listener.accept().await;
        let Ok(permit) = Arc::clone(&connections).try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let stream = Connection::new(stream, &stop, permit);
        let service = service.clone();
        tokio::spawn(async move {
            // The connection owns the permit through HTTP keep-alive and upgrades.
            let _ = serve_http(stream, service).await;
        });
    }
}

pub(crate) async fn serve_http(
    stream: Connection,
    service: TowerToHyperService<Router>,
) -> hyper::Result<()> {
    hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await
}

pub(crate) trait Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Stream for T {}

type Closed = Option<Pin<Box<dyn Future<Output = ()> + Send>>>;

fn is_closed(future: &mut Closed, cx: &mut TaskContext<'_>) -> bool {
    if future
        .as_mut()
        .is_some_and(|future| future.as_mut().poll(cx).is_pending())
    {
        return false;
    }
    *future = None;
    true
}

pub(crate) struct Connection {
    stream: Option<Box<dyn Stream>>,
    read_closed: Closed,
    write_closed: Closed,
    _permit: Box<dyn Send>,
}

impl Connection {
    pub(crate) fn new(
        stream: Box<dyn Stream>,
        stop: &watch::Receiver<()>,
        permit: impl Send + 'static,
    ) -> Self {
        fn closed(mut stop: watch::Receiver<()>) -> Closed {
            Some(Box::pin(async move {
                let _ = stop.changed().await;
            }))
        }
        Self {
            stream: Some(stream),
            read_closed: closed(stop.clone()),
            write_closed: closed(stop.clone()),
            _permit: Box::new(permit),
        }
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if is_closed(&mut self.read_closed, cx) {
            self.stream.take();
        }
        match &mut self.stream {
            Some(stream) => Pin::new(stream).poll_read(cx, buf),
            None => Poll::Ready(Ok(())),
        }
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if is_closed(&mut self.write_closed, cx) {
            self.stream.take();
        }
        match &mut self.stream {
            Some(stream) => Pin::new(stream).poll_write(cx, buf),
            None => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        }
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        if is_closed(&mut self.write_closed, cx) {
            self.stream.take();
        }
        match &mut self.stream {
            Some(stream) => Pin::new(stream).poll_flush(cx),
            None => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        }
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        match &mut self.stream {
            Some(stream) => Pin::new(stream).poll_shutdown(cx),
            None => Poll::Ready(Ok(())),
        }
    }
}

struct Running {
    setup: Setup,
    _stop: watch::Sender<()>,
    task: JoinHandle<()>,
    path: Option<BoundPath>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Running {
    fn start(app: &std::sync::Arc<App>, setup: Setup, bound: Bound) -> Result<Self> {
        let endpoint = setup.endpoint()?;
        let (stop, rx) = watch::channel(());
        let service = web::router(app.clone())
            .layer(Extension(endpoint))
            .layer(Extension(ConnectInfo(web::Ingress::Proxy)))
            .layer(middleware::from_fn_with_state(
                Arc::new(Semaphore::new(MAX_PENDING_UPGRADES)),
                limit_pending_upgrades,
            ));
        let task = tokio::spawn(serve(bound.listener, rx, service));
        Ok(Self {
            setup,
            _stop: stop,
            task,
            path: bound.path,
        })
    }

    fn ready(&self) -> bool {
        !self.task.is_finished() && self.path.as_ref().is_none_or(BoundPath::unchanged)
    }
}

#[derive(Default)]
pub struct Runtime(Option<Running>);

impl Runtime {
    pub fn start(&mut self, app: &std::sync::Arc<App>) -> Result<()> {
        if let Some(setup) = load(&app.state_dir)? {
            let bound = bind(&app.state_dir, &setup)?;
            self.0 = Some(Running::start(app, setup, bound)?);
        }
        Ok(())
    }

    pub fn shutdown(&mut self) {
        self.0 = None;
    }

    pub(crate) fn listens_on(&self, port: u16) -> bool {
        self.0
            .as_ref()
            .is_some_and(|r| r.setup.upstream == Upstream::Tcp { port })
    }

    fn active(&self) -> Option<&Setup> {
        self.0
            .as_ref()
            .filter(|running| running.ready())
            .map(|r| &r.setup)
    }

    fn apply(&mut self, app: &std::sync::Arc<App>, setup: Option<Setup>) -> Result<()> {
        ensure!(!*app.stop.borrow(), "gateway is stopping");
        let Some(setup) = setup else {
            self.shutdown();
            app.auth.lock().unwrap().reset_pairing(PathKind::Proxy);
            return save(&app.state_dir, None).context(
                "the live proxy listener is closed, but it may be enabled again on restart; could not save the disabled state",
            );
        };
        if Some(&setup) == self.active() {
            return Ok(());
        }
        setup.endpoint()?;
        // Do not tear down a healthy listener to replace its own address.
        ensure!(
            self.active().is_none_or(|current| !matches!(
                (&current.upstream, &setup.upstream),
                (Upstream::Unix { .. }, Upstream::Unix { .. })
            ) && current.upstream != setup.upstream),
            "disable the existing proxy listener before changing its origin or UID on the same upstream"
        );
        if self.active().is_none() {
            self.shutdown();
        }
        let bound = bind(&app.state_dir, &setup)?;
        save(&app.state_dir, Some(&setup))?;
        app.auth.lock().unwrap().reset_pairing(PathKind::Proxy);
        self.0 = Some(Running::start(app, setup, bound)?);
        Ok(())
    }
}

pub fn control(app: &std::sync::Arc<App>, command: &str) -> Option<String> {
    let command = command.strip_suffix('\n')?;
    let result = match command {
        "proxy-status" => {
            let runtime = app.proxy.lock().unwrap();
            serde_json::to_string(&runtime.active()).map_err(anyhow::Error::from)
        }
        "proxy-disable" => app
            .proxy
            .lock()
            .unwrap()
            .apply(app, None)
            .map(|()| "ok".into()),
        "proxy-probe" => {
            let runtime = app.proxy.lock().unwrap();
            runtime.active()?;
            Ok(app
                .auth
                .lock()
                .unwrap()
                .issue_probe_for(PathKind::Proxy, std::time::Instant::now())
                .unwrap_or_else(|| "busy".into()))
        }
        _ => {
            if let Some(json) = command.strip_prefix("proxy-enable ") {
                serde_json::from_str(json)
                    .map_err(anyhow::Error::from)
                    .and_then(|setup| {
                        app.proxy
                            .lock()
                            .unwrap()
                            .apply(app, Some(setup))
                            .map(|()| "ok".into())
                    })
            } else if let Some((action, origin)) =
                command.split_once(' ').and_then(|(action, origin)| {
                    matches!(action, "proxy-code" | "proxy-qr").then_some((action, origin))
                })
            {
                let runtime = app.proxy.lock().unwrap();
                if !runtime.active().is_some_and(|setup| setup.origin == origin) {
                    return Some("invalid".into());
                }
                let mut auth = app.auth.lock().unwrap();
                let now = std::time::Instant::now();
                let origin = Some(origin.to_owned());
                Ok(if action == "proxy-code" {
                    auth.issue_for(PathKind::Proxy, now, origin)
                } else {
                    auth.issue_qr_for(PathKind::Proxy, now, origin)
                })
            } else {
                return None;
            }
        }
    };
    Some(result.unwrap_or_else(|error| format!("error: {error:#}")))
}

pub async fn status_at(control: &Path) -> Result<Option<Setup>> {
    serde_json::from_str(&crate::ask_at(control, "proxy-status").await?)
        .context("gateway did not report a proxy status")
}

pub async fn status(config: &Config) -> Result<Option<Setup>> {
    status_at(&config.control()).await
}

pub fn confirm(
    state: &Path,
    setup: &Setup,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool> {
    writeln!(
        output,
        "Enable HTTPS origin {} with upstream {}?",
        setup.origin,
        setup.target(state)?
    )?;
    writeln!(output, "Warning: {RISKS}")?;
    if setup.uses_tcp() {
        writeln!(output, "Warning: {TCP_RISK}")?;
    }
    if let Some(message) = setup.access_warning(state)? {
        writeln!(output, "Warning: {message}")?;
    }
    write!(output, "Type yes to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(answer.trim() == "yes")
}

pub async fn enable(config: &Config, setup: &Setup) -> Result<()> {
    let response = crate::ask(
        config,
        &format!("proxy-enable {}", serde_json::to_string(setup)?),
    )
    .await?;
    ensure!(
        response == "ok",
        "could not enable proxy listener: {response}"
    );
    Ok(())
}

pub async fn cli(config: &Config, mut args: impl Iterator<Item = String>) -> Result<()> {
    match args.next().as_deref() {
        Some("status") if args.next().is_none() => {
            let active = status(config).await;
            let saved = load(&config.state)?;
            let active = match active {
                Ok(active) => active,
                Err(error) => {
                    eprintln!("Warning: could not query the live proxy listener: {error:#}");
                    if saved.is_none() {
                        return Err(error);
                    }
                    None
                }
            };
            if let Some(setup) = &active {
                println!(
                    "Proxy enabled: {} via {}",
                    setup.origin,
                    setup.target(&config.state)?
                );
            } else if let Some(setup) = &saved {
                println!(
                    "Proxy configured but not listening: {} via {}. Check the gateway log.",
                    setup.origin,
                    setup.target(&config.state)?
                );
            } else {
                println!("Proxy disabled.");
            }
            if let Some(setup) = active.or(saved) {
                if setup.uses_tcp() {
                    println!("Warning: {TCP_RISK}");
                }
                if let Some(message) = setup.access_warning(&config.state)? {
                    println!("Warning: {message}");
                }
            }
        }
        Some("disable") if args.next().is_none() => {
            let response = crate::ask(config, "proxy-disable").await?;
            ensure!(
                response == "ok",
                "could not disable proxy listener: {response}"
            );
            println!("Proxy disabled.");
        }
        Some("enable") => {
            let origin = Endpoint::parse(&args.next().context(USAGE)?)?.origin;
            let mut setup = Setup::unix(origin);
            if let Some(option) = args.next() {
                let value = args.next().context(USAGE)?;
                ensure!(args.next().is_none(), USAGE);
                setup.upstream = match option.as_str() {
                    "--tcp" => Upstream::Tcp {
                        port: value.parse().context("invalid TCP port")?,
                    },
                    "--proxy-user" => Upstream::Unix {
                        uid: if value.bytes().all(|byte| byte.is_ascii_digit()) {
                            value.parse().context("invalid proxy UID")?
                        } else {
                            User::from_name(&value)?
                                .context("proxy user not found")?
                                .uid
                                .as_raw()
                        },
                    },
                    _ => bail!(USAGE),
                };
            }
            setup.endpoint()?;
            ensure!(
                io::stdin().is_terminal(),
                "enabling the proxy requires an interactive terminal"
            );
            status(config)
                .await
                .context("start the gateway before enabling the proxy listener")?;
            if confirm(
                &config.state,
                &setup,
                &mut io::stdin().lock(),
                &mut io::stdout().lock(),
            )? {
                enable(config, &setup).await?;
                println!(
                    "Proxy enabled: {} via {}",
                    setup.origin,
                    setup.target(&config.state)?
                );
            } else {
                println!("Proxy settings were not changed.");
            }
        }
        _ => bail!(USAGE),
    }
    Ok(())
}

const USAGE: &str = "usage: beardr-gateway proxy [status|disable|enable <https-origin> [--tcp <port>|--proxy-user <name|uid>]]";

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::UnixStream, time::timeout};

    use crate::auth::{Credential, WebBinding, COOKIE_NAME};
    use axum::body::Body;
    use futures_util::StreamExt;
    use tokio::{io::AsyncWriteExt, net::TcpStream};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tower::ServiceExt;

    const TEST_ORIGIN: &str = "https://example.test";
    const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: example.test\r\n\r\n";

    #[test]
    fn user_groups_include_the_primary_group() {
        let user = User::from_uid(geteuid()).unwrap().unwrap();
        let name = CString::new(user.name).unwrap();
        assert!(user_groups(&name, user.gid).unwrap().contains(&user.gid));
    }

    fn fixture(tcp: bool) -> (tempfile::TempDir, Arc<App>, Setup) {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::write(state.join("index.html"), "<head></head>").unwrap();
        let app = web::tests::default_app(&state, state.join("no-herdr.sock"));
        let mut setup = Setup::unix(TEST_ORIGIN.into());
        if tcp {
            let socket = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            setup.upstream = Upstream::Tcp {
                port: socket.local_addr().unwrap().port(),
            };
        }
        (dir, app, setup)
    }

    async fn dial(setup: &Setup, state: &Path) -> Box<dyn Stream> {
        match setup.upstream {
            Upstream::Unix { .. } => Box::new(
                UnixStream::connect(socket_path(state).unwrap())
                    .await
                    .unwrap(),
            ),
            Upstream::Tcp { port } => Box::new(
                TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                    .await
                    .unwrap(),
            ),
        }
    }

    async fn get_ok(stream: &mut dyn Stream) {
        stream.write_all(REQUEST).await.unwrap();
        let mut status = [0; 12];
        timeout(Duration::from_secs(2), stream.read_exact(&mut status))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&status, b"HTTP/1.1 200");
    }

    async fn assert_disconnect(stream: &mut dyn Stream) {
        let mut bytes = Vec::new();
        let result = timeout(Duration::from_secs(2), stream.read_to_end(&mut bytes))
            .await
            .unwrap();
        assert!(result.is_ok() || result.unwrap_err().kind() == io::ErrorKind::ConnectionReset);
    }

    #[tokio::test]
    async fn proxy_restore_and_disable_close_keepalive_and_upgraded_connections() {
        for tcp in [false, true] {
            let (_dir, app, setup) = fixture(tcp);
            save(&app.state_dir, Some(&setup)).unwrap();
            app.proxy.lock().unwrap().start(&app).unwrap();
            assert_eq!(app.proxy.lock().unwrap().active(), Some(&setup));
            let mut stream = dial(&setup, &app.state_dir).await;
            get_ok(&mut *stream).await;
            let token = {
                let mut auth = app.auth.lock().unwrap();
                let now = std::time::Instant::now();
                let qr = auth.issue_qr_for(PathKind::Proxy, now, Some(TEST_ORIGIN.into()));
                auth.pair_web(
                    WebBinding::Proxy(TEST_ORIGIN.into()),
                    Credential::Qr(&qr),
                    "",
                    TEST_ORIGIN,
                    now,
                )
                .unwrap()
            };
            let mut request = "ws://example.test/api/ws".into_client_request().unwrap();
            request
                .headers_mut()
                .insert(header::ORIGIN, TEST_ORIGIN.parse().unwrap());
            request.headers_mut().insert(
                header::COOKIE,
                format!("{COOKIE_NAME}={token}").parse().unwrap(),
            );
            let (mut ws, _) =
                tokio_tungstenite::client_async(request, dial(&setup, &app.state_dir).await)
                    .await
                    .unwrap();
            assert_eq!(control(&app, "proxy-disable\n").as_deref(), Some("ok"));
            assert!(load(&app.state_dir).unwrap().is_none());
            assert_disconnect(&mut *stream).await;
            assert!(!timeout(Duration::from_secs(2), ws.next())
                .await
                .unwrap()
                .is_some_and(|item| item.is_ok_and(|msg| !msg.is_close())));
            app.proxy.lock().unwrap().start(&app).unwrap();
            assert!(app.proxy.lock().unwrap().active().is_none());
        }
    }

    #[tokio::test]
    async fn proxy_disable_closes_connections_even_when_saving_fails() {
        let (_dir, app, setup) = fixture(false);
        app.proxy
            .lock()
            .unwrap()
            .apply(&app, Some(setup.clone()))
            .unwrap();
        let mut stream = dial(&setup, &app.state_dir).await;
        get_ok(&mut *stream).await;
        let path = app.state_dir.join("proxy.json");
        fs::remove_file(&path).unwrap();
        fs::create_dir(path).unwrap();
        let message = control(&app, "proxy-disable\n").unwrap();
        assert!(message.contains("may be enabled again on restart"));
        assert!(app.proxy.lock().unwrap().active().is_none());
        assert_disconnect(&mut *stream).await;
    }

    #[tokio::test]
    async fn proxy_tcp_startup_detects_an_occupied_port() {
        let (_dir, app, mut setup) = fixture(true);
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        setup.upstream = Upstream::Tcp {
            port: occupied.local_addr().unwrap().port(),
        };
        save(&app.state_dir, Some(&setup)).unwrap();
        let mut runtime = app.proxy.lock().unwrap();
        let error = runtime.start(&app).unwrap_err();
        assert!(error
            .to_string()
            .contains("another process may already own it"));
        assert!(runtime.active().is_none());
    }

    #[tokio::test]
    async fn proxy_caps_live_connections_and_expires_partial_headers() {
        async fn check(tcp: bool) {
            let (_dir, app, setup) = fixture(tcp);
            app.proxy
                .lock()
                .unwrap()
                .apply(&app, Some(setup.clone()))
                .unwrap();
            // Observe the actual HTTP deadline after sending an incomplete header.
            let mut incomplete = dial(&setup, &app.state_dir).await;
            incomplete
                .write_all(b"GET / HTTP/1.1\r\nHost: ")
                .await
                .unwrap();
            let mut byte = [0; 1];
            assert!(
                timeout(Duration::from_millis(100), incomplete.read(&mut byte))
                    .await
                    .is_err()
            );
            assert_eq!(
                timeout(HEADER_TIMEOUT, incomplete.read(&mut byte))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
            let mut connections = Vec::new();
            for _ in 0..MAX_CONNECTIONS {
                let mut stream = dial(&setup, &app.state_dir).await;
                get_ok(&mut *stream).await;
                connections.push(stream);
            }
            assert_disconnect(&mut *dial(&setup, &app.state_dir).await).await;
            drop(connections);
            app.proxy.lock().unwrap().shutdown();
        }
        tokio::join!(check(false), check(true));
    }

    #[tokio::test]
    async fn proxy_closes_incomplete_pairing_body_after_deadline() {
        let (_dir, app, setup) = fixture(false);
        app.proxy
            .lock()
            .unwrap()
            .apply(&app, Some(setup.clone()))
            .unwrap();
        let mut stream = dial(&setup, &app.state_dir).await;
        stream.write_all(b"POST /api/devices/pair HTTP/1.1\r\nHost: example.test\r\nOrigin: https://example.test\r\nContent-Type: application/json\r\nContent-Length: 18\r\n\r\n{").await.unwrap();
        let mut response = Vec::new();
        timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 408 "));
        assert!(response.contains("request_body_timeout"));
        app.proxy.lock().unwrap().shutdown();
    }

    #[tokio::test]
    async fn proxy_limits_pending_upgrades_but_not_plain_requests() {
        let permits = Arc::new(Semaphore::new(MAX_PENDING_UPGRADES));
        let router = Router::new()
            .fallback(|| async { StatusCode::NO_CONTENT })
            .layer(middleware::from_fn_with_state(
                permits.clone(),
                limit_pending_upgrades,
            ));
        let pending = permits
            .try_acquire_many(MAX_PENDING_UPGRADES as u32)
            .unwrap();
        let upgrade = |method, path| {
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::UPGRADE, "websocket")
                .body(Body::empty())
                .unwrap()
        };
        for (method, path, status) in [
            (Method::GET, "/api/ws", 429),
            (Method::GET, "/api/graphics", 429),
            (Method::POST, "/api/devices/pair", 204),
            (Method::POST, "/api/ws", 204),
            (Method::GET, "/", 204),
        ] {
            assert_eq!(
                router
                    .clone()
                    .oneshot(upgrade(method, path))
                    .await
                    .unwrap()
                    .status(),
                status
            );
        }
        assert_eq!(
            router
                .clone()
                .oneshot(Request::new(Body::empty()))
                .await
                .unwrap()
                .status(),
            204
        );
        drop(pending);
        assert_eq!(
            router
                .oneshot(upgrade(Method::GET, "/api/ws"))
                .await
                .unwrap()
                .status(),
            204
        );
    }

    #[test]
    fn proxy_authority_and_examples() {
        assert_eq!(
            Endpoint::parse("https://EXAMPLE.TEST:0443/")
                .unwrap()
                .origin,
            TEST_ORIGIN
        );
        for input in [
            "https://user@example.test",
            "https://example.test/path",
            "https://0x7f000001",
            "https://127.1",
        ] {
            assert!(Endpoint::parse(input).is_err(), "{input}");
        }
        let mut out = Vec::new();
        let setup = Setup::unix(TEST_ORIGIN.into());
        setup
            .write_examples(Path::new("/tmp/state"), &mut out)
            .unwrap();
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("client_max_body_size 32m;"));
    }

    #[tokio::test]
    async fn proxy_unix_accepts_only_configured_kernel_uid() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let mut setup = Setup::unix("https://example.test".into());
        let bound = bind(&state, &setup).unwrap();
        let path = socket_path(&state).unwrap();
        let _client = UnixStream::connect(&path).await.unwrap();
        assert!(timeout(Duration::from_secs(1), bound.listener.accept())
            .await
            .is_ok());
        drop(bound);
        assert!(!path.exists());
        setup.upstream = Upstream::Unix {
            uid: geteuid().as_raw() ^ 1,
        };
        let bound = bind(&state, &setup).unwrap();
        let mut client = UnixStream::connect(&path).await.unwrap();
        assert!(timeout(Duration::from_millis(75), bound.listener.accept())
            .await
            .is_err());
        assert_eq!(
            timeout(Duration::from_secs(1), client.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }
}
