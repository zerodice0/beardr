use std::{
    fs::{self, DirBuilder},
    future::Future,
    io::{self, BufRead, IsTerminal, Write},
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context as TaskContext, Poll},
};

use anyhow::{bail, ensure, Context, Result};
use axum::extract::{connect_info::Connected, Extension};
use nix::unistd::{geteuid, Uid, User};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, UnixListener},
    sync::watch,
    task::JoinHandle,
};

use crate::{auth::PathKind, web, App, BoundPath, Config};

pub const RISKS: &str = "Anyone on the public internet can reach the configured HTTPS route. Only enable it if you intend to expose it. The reverse proxy that terminates TLS, including a third-party service, can read and alter keystrokes and terminal output.";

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
        writeln!(out, "    ssl_certificate /path/to/fullchain.pem;\n    ssl_certificate_key /path/to/privkey.pem;")?;
        writeln!(out, "    location / {{\n        proxy_pass {};\n        proxy_http_version 1.1;\n        proxy_set_header Host $http_host;\n        proxy_set_header Upgrade $http_upgrade;\n        proxy_set_header Connection $beardr_connection;\n    }}\n}}", quoted(&nginx))?;
        writeln!(
            out,
            "Keep proxy_pass without a URI suffix. See docs/user-domain.ko.md for details."
        )?;
        Ok(())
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
                let name = std::ffi::CString::new(user.name.as_str())?;
                nix::unistd::getgrouplist(&name, user.gid).map_err(anyhow::Error::from)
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
                return Ok(Some(format!("proxy UID {uid} may not traverse {}. Use a protected BEARDR_STATE_DIR whose parent the proxy can traverse, or explicitly opt in to loopback TCP.", parent.display())));
            }
        }
        Ok(None)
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
            let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
            listener.set_nonblocking(true)?;
            (Socket::Tcp(TcpListener::from_std(listener)?), None)
        }
    };
    Ok(Bound {
        listener: Listener { socket, stop: None },
        path,
    })
}

enum Socket {
    Unix(UnixListener, u32),
    Tcp(TcpListener),
}

struct Listener {
    socket: Socket,
    stop: Option<watch::Receiver<()>>,
}

impl axum::serve::Listener for Listener {
    type Io = Connection;
    type Addr = ();

    async fn accept(&mut self) -> (Self::Io, ()) {
        loop {
            let result: io::Result<Option<Box<dyn Stream>>> = match &self.socket {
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
                Ok(Some(stream)) => {
                    return (Connection::new(stream, self.stop.as_ref().unwrap()), ())
                }
                Ok(None) => {}
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
    }

    fn local_addr(&self) -> io::Result<()> {
        Ok(())
    }
}

impl Connected<axum::serve::IncomingStream<'_, Listener>> for web::Ingress {
    fn connect_info(_: axum::serve::IncomingStream<'_, Listener>) -> Self {
        Self::Proxy
    }
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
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

struct Connection {
    stream: Box<dyn Stream>,
    read_closed: Closed,
    write_closed: Closed,
}

impl Connection {
    fn new(stream: Box<dyn Stream>, stop: &watch::Receiver<()>) -> Self {
        fn closed(mut stop: watch::Receiver<()>) -> Closed {
            Some(Box::pin(async move {
                let _ = stop.changed().await;
            }))
        }
        Self {
            stream,
            read_closed: closed(stop.clone()),
            write_closed: closed(stop.clone()),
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
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if is_closed(&mut self.write_closed, cx) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        if is_closed(&mut self.write_closed, cx) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

struct Running {
    setup: Setup,
    _stop: watch::Sender<()>,
    task: JoinHandle<io::Result<()>>,
    path: Option<BoundPath>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Running {
    fn start(app: &std::sync::Arc<App>, setup: Setup, mut bound: Bound) -> Result<Self> {
        let endpoint = setup.endpoint()?;
        let (stop, rx) = watch::channel(());
        bound.listener.stop = Some(rx);
        let service = web::router(app.clone())
            .layer(Extension(endpoint))
            .into_make_service_with_connect_info::<web::Ingress>();
        let task = tokio::spawn(async move { axum::serve(bound.listener, service).await });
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

    fn active(&self) -> Option<&Setup> {
        self.0
            .as_ref()
            .filter(|running| running.ready())
            .map(|r| &r.setup)
    }

    fn apply(&mut self, app: &std::sync::Arc<App>, setup: Option<Setup>) -> Result<()> {
        ensure!(!*app.stop.borrow(), "gateway is stopping");
        if setup.as_ref() == self.active() && (setup.is_some() || self.0.is_none()) {
            if setup.is_none() {
                save(&app.state_dir, None)?;
            }
            return Ok(());
        }
        if let Some(setup) = &setup {
            setup.endpoint()?;
            // Do not tear down a healthy listener to replace its own address.
            ensure!(self.0.as_ref().is_none_or(|r| !matches!((&r.setup.upstream, &setup.upstream), (Upstream::Unix { .. }, Upstream::Unix { .. }))
                && r.setup.upstream != setup.upstream), "disable the existing proxy listener before changing its origin or UID on the same upstream");
        }
        let bound = setup
            .as_ref()
            .map(|setup| bind(&app.state_dir, setup))
            .transpose()?;
        save(&app.state_dir, setup.as_ref())?;
        app.auth.lock().unwrap().reset_proxy_pairing();
        self.0 = setup
            .zip(bound)
            .map(|(setup, bound)| Running::start(app, setup, bound))
            .transpose()?;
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
            let active = status(config).await?;
            if let Some(setup) = &active {
                println!(
                    "Proxy enabled: {} via {}",
                    setup.origin,
                    setup.target(&config.state)?
                );
            } else if let Some(setup) = load(&config.state)? {
                println!(
                    "Proxy configured but not listening: {} via {}. Check the gateway log.",
                    setup.origin,
                    setup.target(&config.state)?
                );
            } else {
                println!("Proxy disabled.");
            }
            if let Some(setup) = active.or(load(&config.state)?) {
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
    use axum::serve::Listener as _;
    use std::time::Duration;
    use tokio::{io::AsyncReadExt, net::UnixStream, time::timeout};

    #[tokio::test]
    async fn proxy_unix_accepts_only_configured_kernel_uid() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let mut setup = Setup::unix("https://example.test".into());
        let mut bound = bind(&state, &setup).unwrap();
        let (_stop, receiver) = watch::channel(());
        bound.listener.stop = Some(receiver.clone());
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
        let mut bound = bind(&state, &setup).unwrap();
        bound.listener.stop = Some(receiver);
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
