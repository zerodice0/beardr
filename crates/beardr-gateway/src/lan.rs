mod network;
mod restart;
#[cfg(test)]
pub(crate) mod tests;
mod tls;

use std::{
    collections::HashMap,
    future::Future,
    io::{self, BufRead, Write},
    net::{IpAddr, Ipv4Addr, SocketAddrV4},
    panic::AssertUnwindSafe,
    path::Path,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use anyhow::{bail, ensure, Context, Result};
use axum::{extract::ConnectInfo, Extension, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::FutureExt;
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::{oneshot, watch, OwnedSemaphorePermit, Semaphore},
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

use crate::{auth::PathKind, proxy, web, App, Config};
use restart::{Blocked, Saved};

pub const DEFAULT_PORT: u16 = 8443;
pub const RISK: &str = "Other devices on this LAN can reach the port. The phone must be on the same network, and the host firewall or Wi-Fi client isolation can block the connection. Devices using many LAN addresses can fill the shared connection limit and prevent the phone from connecting or reconnecting.";
const MAX_CONNECTIONS_PER_IP: usize = 8;
const RENEW_INTERVAL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const USAGE: &str =
    "usage: beardr-gateway lan enable <private IPv4> [--port <port>] | lan disable | lan status";

#[derive(Clone)]
pub struct Peer {
    pub listener: Endpoint,
    pub ip: IpAddr,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Endpoint {
    pub address: SocketAddrV4,
    pub spki: String,
}

impl Endpoint {
    pub fn authority(&self) -> String {
        if self.address.port() == 443 {
            self.address.ip().to_string()
        } else {
            self.address.to_string()
        }
    }

    pub fn origin(&self) -> String {
        format!("https://{}", self.authority())
    }

    pub fn qr(&self, secret: &str) -> String {
        #[derive(Serialize)]
        struct Payload<'a> {
            u: String,
            c: &'a str,
            fp: &'a str,
        }
        let payload = Payload {
            u: self.origin(),
            c: secret,
            fp: &self.spki,
        };
        format!(
            "BEARDR-LAN1 {}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap())
        )
    }

    pub async fn probe(&self) -> Result<()> {
        tls::probe(self).await
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OffReason {
    #[default]
    GatewayStarted,
    Disabled,
    NetworkChanged,
    NetworkUnknown,
    ListenerFailed,
    RenewalFailed,
    RestartBlocked(Blocked),
    ConsentRemovalFailed,
}

impl OffReason {
    fn description(self) -> &'static str {
        match self {
            Self::GatewayStarted => "off by default after gateway start or restart",
            Self::Disabled => "disabled on the host",
            Self::NetworkChanged => "network interface or IPv4 default route changed",
            Self::NetworkUnknown => "could not verify current network",
            Self::ListenerFailed => "listener failed",
            Self::RenewalFailed => "could not renew the TLS certificate",
            Self::RestartBlocked(reason) => reason.description(),
            Self::ConsentRemovalFailed => {
                "could not remove saved LAN consent; retry lan disable before restarting"
            }
        }
    }
}

#[derive(Deserialize, Serialize)]
pub enum Status {
    On(Endpoint),
    Restored(Endpoint),
    Off(OffReason),
}

impl Status {
    pub fn endpoint(&self) -> Option<&Endpoint> {
        match self {
            Self::On(endpoint) | Self::Restored(endpoint) => Some(endpoint),
            Self::Off(_) => None,
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::On(endpoint) | Self::Restored(endpoint) => {
                write!(
                    f,
                    "enabled at {} (SPKI SHA-256: {})",
                    endpoint.origin(),
                    endpoint.spki
                )?;
                if matches!(self, Self::Restored(_)) {
                    write!(
                        f,
                        "; automatically enabled after restart on the same network"
                    )?;
                }
                Ok(())
            }
            Self::Off(OffReason::RestartBlocked(reason)) => {
                write!(f, "left disabled at startup: {}", reason.description())
            }
            Self::Off(reason) => write!(f, "disabled: {}", reason.description()),
        }
    }
}

struct Running {
    endpoint: Endpoint,
    restored: bool,
    stop: watch::Sender<()>,
    finished: Option<oneshot::Receiver<()>>,
    task: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.send_replace(());
        self.task.abort();
    }
}

struct TaskStop(watch::Sender<()>);

impl Drop for TaskStop {
    fn drop(&mut self) {
        self.0.send_replace(());
    }
}

#[derive(Default)]
pub struct Runtime {
    running: Option<Running>,
    reason: OffReason,
    generation: u64,
}

impl Runtime {
    fn status(&self) -> Status {
        self.running
            .as_ref()
            .map_or(Status::Off(self.reason), |running| {
                if running.task.is_finished() {
                    Status::Off(OffReason::ListenerFailed)
                } else if running.restored {
                    Status::Restored(running.endpoint.clone())
                } else {
                    Status::On(running.endpoint.clone())
                }
            })
    }

    fn reap(&mut self, app: &App) {
        if self
            .running
            .as_ref()
            .is_some_and(|running| running.task.is_finished())
        {
            self.disable_and_warn(app, OffReason::ListenerFailed);
        }
    }

    fn stop(&mut self, app: &App, reason: OffReason) {
        self.running = None;
        self.reason = reason;
        self.generation = self.generation.wrapping_add(1);
        app.auth.lock().unwrap().reset_pairing(PathKind::Lan);
    }

    fn disable(&mut self, app: &App, reason: OffReason) -> Result<()> {
        self.stop(app, reason);
        restart::clear(&app.state_dir).inspect_err(|_| {
            self.reason = OffReason::ConsentRemovalFailed;
        })
    }

    fn disable_and_warn(&mut self, app: &App, reason: OffReason) {
        if let Err(error) = self.disable(app, reason) {
            eprintln!("Warning: {error:#}; {}", self.reason.description());
        }
    }

    fn finish(&mut self, app: &App, stopped: &watch::Receiver<()>, reason: Option<OffReason>) {
        if self
            .running
            .as_ref()
            .is_some_and(|running| stopped.same_channel(&running.stop.subscribe()))
        {
            if let Some(reason) = reason {
                self.disable_and_warn(app, reason);
            } else {
                self.stop(app, OffReason::GatewayStarted);
            }
        }
    }
}

pub async fn shutdown(app: &App) {
    let finished = {
        let mut runtime = app.lan.lock().unwrap();
        runtime.reap(app);
        runtime.running.as_mut().and_then(|running| {
            running.stop.send_replace(());
            running.finished.take()
        })
    };
    // Wait for the monitor to finish any network check and revoke consent before exit.
    if let Some(finished) = finished {
        let _ = finished.await;
    }
    let retry = {
        let runtime = app.lan.lock().unwrap();
        matches!(runtime.reason, OffReason::ConsentRemovalFailed).then_some(runtime.generation)
    };
    if let Some(generation) = retry {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut runtime = app.lan.lock().unwrap();
        if runtime.generation == generation {
            runtime.disable_and_warn(app, OffReason::Disabled);
        }
    }
}

pub fn private_address(value: &str, port: u16) -> Result<SocketAddrV4> {
    let ip: Ipv4Addr = value.parse().context("expected a private IPv4 literal")?;
    ensure!(
        ip.is_private(),
        "LAN requires an RFC 1918 private IPv4 address"
    );
    ensure!(port != 0, "LAN port must be between 1 and 65535");
    Ok(SocketAddrV4::new(ip, port))
}

async fn start(app: &Arc<App>, address: SocketAddrV4) -> Result<Endpoint> {
    let address = private_address(&address.ip().to_string(), address.port())?;
    let generation = app.lan.lock().unwrap().generation;
    let events = network::Events::subscribe().context(crate::diagnostic::LAN_NETWORK)?;
    let (initial, network) = network::identify(*address.ip())
        .await
        .context(crate::diagnostic::LAN_NETWORK)?
        .context("LAN address is not assigned to an active interface")?;
    let saved = Saved { address, network };
    launch(
        app,
        address,
        |stop| monitor(events, initial, *address.ip(), stop),
        Activation::Manual {
            saved: &saved,
            generation,
        },
    )
}

async fn monitor(
    events: network::Events,
    initial: network::Snapshot,
    ip: Ipv4Addr,
    stop: watch::Receiver<()>,
) -> Option<OffReason> {
    let watched = initial.watched(ip);
    let events = Arc::new(events);
    network::monitor(
        initial,
        move || {
            let events = events.clone();
            async move { events.changed(watched).await }
        },
        move || network::snapshot(ip),
        stop,
    )
    .await
}

pub async fn restore_at_start(app: &Arc<App>) {
    restore_with(
        app,
        async |ip| {
            let events = network::Events::subscribe()?;
            Ok(network::identify(ip).await?.map(|(initial, current)| {
                (current, move |stop| monitor(events, initial, ip, stop))
            }))
        },
        |address, monitor| launch(app, address, monitor, Activation::Restore),
    )
    .await;
}

async fn restore_with<M>(
    app: &App,
    observe: impl AsyncFnOnce(Ipv4Addr) -> Result<Option<(restart::Identity, M)>>,
    boot: impl FnOnce(SocketAddrV4, M) -> Result<Endpoint>,
) {
    let outcome = async {
        let Some(saved) = restart::load(&app.state_dir).map_err(|_| Blocked::State)? else {
            return Ok(());
        };
        let (current, monitor) = observe(*saved.address.ip())
            .await
            .map_err(|_| Blocked::NetworkUnknown)?
            .ok_or(Blocked::Address)?;
        saved.network.compare(&current)?;
        boot(saved.address, monitor).map_err(restore_error)?;
        Ok(())
    }
    .await;
    if let Err(reason) = outcome {
        let status = OffReason::RestartBlocked(reason);
        app.lan.lock().unwrap().reason = status;
        eprintln!("LAN left disabled at startup: {}", status.description());
    }
}

fn restore_error(error: anyhow::Error) -> Blocked {
    if error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::AddrInUse)
    {
        Blocked::PortInUse
    } else {
        Blocked::Listener
    }
}

#[cfg(test)]
async fn start_monitored<E, S>(
    app: &Arc<App>,
    address: SocketAddrV4,
    mut event: impl FnMut(network::Watched) -> E + Send + 'static,
    mut snapshot: impl FnMut() -> S + Send + 'static,
) -> Result<Endpoint>
where
    E: Future<Output = Result<network::Event>> + Send + 'static,
    S: Future<Output = Result<Option<network::Snapshot>>> + Send + 'static,
{
    let initial = snapshot()
        .await
        .context(crate::diagnostic::LAN_NETWORK)?
        .context("LAN address is not assigned to an active interface")?;
    let watched = initial.watched(*address.ip());
    launch(
        app,
        address,
        |stop| network::monitor(initial, move || event(watched), snapshot, stop),
        Activation::Fixture,
    )
}

fn bind_error(address: SocketAddrV4, kind: io::ErrorKind) -> String {
    let mut message = format!("could not bind {address}");
    if kind == io::ErrorKind::AddrInUse {
        #[cfg(target_os = "macos")]
        message.push_str(
            "; if you just disabled LAN, wait a short while and try again on the same port",
        );
        message.push_str(&format!(
            "; if the port remains in use, run `beardr-gateway lan enable {} --port <unused-port>`",
            address.ip()
        ));
    }
    message
}

enum Activation<'a> {
    Manual {
        saved: &'a Saved,
        generation: u64,
    },
    Restore,
    #[cfg(test)]
    Fixture,
}

fn launch<M: Future<Output = Option<OffReason>> + Send + 'static>(
    app: &Arc<App>,
    address: SocketAddrV4,
    monitor: impl FnOnce(watch::Receiver<()>) -> M,
    activation: Activation<'_>,
) -> Result<Endpoint> {
    let restored = matches!(activation, Activation::Restore);
    let key = if restored {
        tls::load_existing_key(&app.state_dir)?
    } else {
        tls::load_key(&app.state_dir)?
    };
    let mut runtime = app.lan.lock().unwrap();
    runtime.reap(app);
    ensure!(!*app.stop.borrow(), "gateway is stopping");
    ensure!(
        runtime.running.is_none(),
        "LAN is already enabled; disable it before changing the address or port"
    );
    let socket = tokio::net::TcpSocket::new_v4()?;
    // On BSD, SO_REUSEADDR can overlap another process's wildcard listener.
    #[cfg(target_os = "linux")]
    socket.set_reuseaddr(true)?;
    socket.bind(address.into()).map_err(|error| {
        let message = bind_error(address, error.kind());
        anyhow::Error::new(error).context(message)
    })?;
    let listener = socket.listen(proxy::MAX_CONNECTIONS as u32)?;
    let std::net::SocketAddr::V4(address) = listener.local_addr()? else {
        unreachable!()
    };
    let (endpoint, tls) = tls::server(address, &key)?;
    if let Activation::Manual { saved, generation } = activation {
        ensure!(
            runtime.generation == generation,
            "LAN was disabled during enable; run lan enable again"
        );
        if let Err(error) = restart::save(&app.state_dir, saved) {
            runtime.disable_and_warn(app, OffReason::Disabled);
            return Err(error.context("save LAN consent"));
        }
    }
    let (stop, stopped) = watch::channel(());
    let (done, finished) = oneshot::channel();
    let monitor = monitor(stopped.clone());
    // Capture before spawn so even abort before the task's first poll signals stop.
    let guard = TaskStop(stop.clone());
    let app = app.clone();
    let live = endpoint.clone();
    let task = tokio::spawn(async move {
        let reason = run(
            listener,
            live,
            key,
            tls,
            stopped.clone(),
            web::router(app.clone()),
            monitor,
        );
        let reason = AssertUnwindSafe(reason)
            .catch_unwind()
            .await
            .unwrap_or(Some(OffReason::ListenerFailed));
        drop(guard);
        app.lan.lock().unwrap().finish(&app, &stopped, reason);
        let _ = done.send(());
    });
    runtime.running = Some(Running {
        endpoint: endpoint.clone(),
        restored,
        stop,
        finished: Some(finished),
        task,
    });
    Ok(endpoint)
}

struct ConnectionLimits {
    total: Arc<Semaphore>,
    peers: HashMap<IpAddr, Weak<Semaphore>>,
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        Self {
            total: Arc::new(Semaphore::new(proxy::MAX_CONNECTIONS)),
            peers: HashMap::new(),
        }
    }
}

impl ConnectionLimits {
    fn admit(&mut self, ip: IpAddr) -> Option<(OwnedSemaphorePermit, OwnedSemaphorePermit)> {
        let total = self.total.clone().try_acquire_owned().ok()?;
        let peer = self
            .peers
            .get(&ip)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                self.peers.retain(|_, peer| peer.strong_count() != 0);
                let peer = Arc::new(Semaphore::new(MAX_CONNECTIONS_PER_IP));
                self.peers.insert(ip, Arc::downgrade(&peer));
                peer
            });
        Some((total, peer.try_acquire_owned().ok()?))
    }
}

fn transient_accept_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    ) || matches!(
        error.raw_os_error(),
        Some(
            nix::libc::EMFILE
                | nix::libc::ENFILE
                | nix::libc::ENOBUFS
                | nix::libc::ENOMEM
                | nix::libc::EPROTO
        )
    )
}

async fn run(
    listener: TcpListener,
    endpoint: Endpoint,
    key: rcgen::KeyPair,
    mut tls: TlsAcceptor,
    mut stopped: watch::Receiver<()>,
    router: Router,
    monitor: impl Future<Output = Option<OffReason>>,
) -> Option<OffReason> {
    // Each connection adds only the listener-owned endpoint and the kernel peer address.
    let router = router.layer(Extension(ConnectInfo(web::Ingress::Lan)));
    let mut connections = ConnectionLimits::default();
    let renewal = tokio::time::sleep(RENEW_INTERVAL);
    tokio::pin!(monitor, renewal);
    loop {
        let accepted = tokio::select! {
            biased;
            reason = &mut monitor => return reason,
            _ = stopped.changed() => {
                drop(listener);
                return monitor.await;
            }
            _ = &mut renewal => {
                match tls::server(endpoint.address, &key) {
                    Ok((renewed, acceptor)) if renewed == endpoint => tls = acceptor,
                    _ => return Some(OffReason::RenewalFailed),
                }
                renewal.as_mut().reset(tokio::time::Instant::now() + RENEW_INTERVAL);
                continue;
            }
            accepted = listener.accept() => accepted,
        };
        let (stream, peer) = match accepted {
            Ok(connection) => connection,
            Err(error) if transient_accept_error(&error) => {
                tokio::select! {
                    biased;
                    reason = &mut monitor => return reason,
                    _ = stopped.changed() => {
                        drop(listener);
                        return monitor.await;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(100)) => continue,
                }
            }
            Err(_) => return Some(OffReason::ListenerFailed),
        };
        let Some(permit) = connections.admit(peer.ip()) else {
            continue;
        };
        let tls = tls.clone();
        let mut stopped = stopped.clone();
        let service = TowerToHyperService::new(router.clone().layer(Extension(Peer {
            listener: endpoint.clone(),
            ip: peer.ip(),
        })));
        tokio::spawn(async move {
            let stream = tokio::select! {
                biased;
                _ = stopped.changed() => return,
                accepted = timeout(proxy::HEADER_TIMEOUT, tls.accept(stream)) => {
                    let Ok(Ok(stream)) = accepted else { return };
                    stream
                }
            };
            let stream = proxy::Connection::new(Box::new(stream), &stopped, permit);
            tokio::select! {
                biased;
                _ = stopped.changed() => (),
                _ = proxy::serve_http(stream, service) => (),
            }
        });
    }
}

pub async fn control(app: &Arc<App>, command: &str) -> Option<String> {
    let line = command.strip_suffix('\n')?;
    let result = match line {
        "lan-status" => {
            let mut runtime = app.lan.lock().unwrap();
            runtime.reap(app);
            serde_json::to_string(&runtime.status()).map_err(Into::into)
        }
        "lan-disable" => app
            .lan
            .lock()
            .unwrap()
            .disable(app, OffReason::Disabled)
            .map(|()| "ok".into())
            .context(OffReason::ConsentRemovalFailed.description()),
        _ => {
            let (action, argument) = line.split_once(' ')?;
            match action {
                "lan-enable" => {
                    async {
                        let address: SocketAddrV4 =
                            argument.parse().context("invalid LAN address and port")?;
                        let address = private_address(&address.ip().to_string(), address.port())?;
                        serde_json::to_string(&start(app, address).await?).map_err(Into::into)
                    }
                    .await
                }
                "lan-code" | "lan-qr" => (|| {
                    let mut runtime = app.lan.lock().unwrap();
                    runtime.reap(app);
                    let status = runtime.status();
                    let endpoint = status.endpoint().context("LAN is disabled")?;
                    ensure!(
                        argument == format!("{} {}", endpoint.origin(), endpoint.spki),
                        "LAN endpoint changed; reopen beardr: Phone setup in herdr on your PC"
                    );
                    let mut auth = app.auth.lock().unwrap();
                    let now = Instant::now();
                    let origin = Some(endpoint.origin());
                    Ok(if action == "lan-code" {
                        auth.issue_for(PathKind::Lan, now, origin)
                    } else {
                        auth.issue_qr_for(PathKind::Lan, now, origin)
                    })
                })(),
                _ => return None,
            }
        }
    };
    Some(result.unwrap_or_else(|error| format!("error {error:#}")))
}

pub async fn status_at(socket: &Path) -> Result<Status> {
    let response = crate::ask_at(socket, "lan-status")
        .await
        .context(crate::diagnostic::LAN_LISTENER)?;
    serde_json::from_str(&response).context(crate::diagnostic::LAN_LISTENER)
}

pub fn addresses() -> Result<Vec<Ipv4Addr>> {
    network::private_addresses()
}

pub fn may_restore(state: &Path) -> bool {
    !matches!(restart::load(state), Ok(None))
}

pub fn confirm(
    address: SocketAddrV4,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool> {
    writeln!(output, "Warning: {RISK}")?;
    writeln!(output, "LAN will automatically turn back on when the gateway restarts on the same network, if the gateway can verify it.")?;
    write!(
        output,
        "Enable app-only LAN access on {address}? Type yes to confirm: "
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(answer.trim() == "yes")
}

pub async fn enable(config: &Config, address: SocketAddrV4) -> Result<Endpoint> {
    let response = crate::ask(config, &format!("lan-enable {address}"))
        .await
        .context(crate::diagnostic::LAN_LISTENER)?;
    if let Some(error) = response.strip_prefix("error ") {
        bail!("{error}");
    }
    serde_json::from_str(&response).context(crate::diagnostic::LAN_LISTENER)
}

pub async fn cli(config: &Config, args: impl Iterator<Item = String>) -> Result<()> {
    use std::io::IsTerminal;

    let args: Vec<_> = args.collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["status"] => println!("LAN: {}", status_at(&config.control()).await?),
        ["disable"] => {
            let response = crate::ask(config, "lan-disable").await?;
            if let Some(error) = response.strip_prefix("error ") {
                bail!("{error}");
            }
            ensure!(response == "ok", "could not disable LAN");
            println!("LAN: disabled");
        }
        ["enable", ip] | ["enable", ip, "--port", _] => {
            let port = args
                .get(3)
                .map_or(Ok(DEFAULT_PORT), |value| value.parse::<u16>())
                .context(USAGE)?;
            let address = private_address(ip, port)?;
            ensure!(
                io::stdin().is_terminal() && io::stdout().is_terminal(),
                "LAN enable requires an interactive terminal"
            );
            if !confirm(address, &mut io::stdin().lock(), &mut io::stdout())? {
                println!("LAN settings were not changed.");
                return Ok(());
            }
            let endpoint = enable(config, address).await?;
            println!(
                "LAN: {}\nOpen beardr: Phone setup in herdr on your PC and select Same LAN (app only) to pair the app.",
                Status::On(endpoint)
            );
        }
        _ => bail!(USAGE),
    }
    Ok(())
}
