mod network;
#[cfg(test)]
pub(crate) mod tests;
mod tls;

use std::{
    future::Future,
    io::{self, BufRead, Write},
    net::{IpAddr, Ipv4Addr, SocketAddrV4},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{bail, ensure, Context, Result};
use axum::{extract::ConnectInfo, middleware, Extension, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::{watch, Semaphore},
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

use crate::{auth::PathKind, proxy, web, App, Config};

pub const DEFAULT_PORT: u16 = 8443;
pub const RISK: &str = "Other devices on this LAN can reach the port. The phone must be on the same network, and the host firewall or Wi-Fi client isolation can block the connection.";
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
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
        }
    }
}

#[derive(Deserialize, Serialize)]
pub enum Status {
    On(Endpoint),
    Off(OffReason),
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::On(endpoint) => write!(
                f,
                "enabled at {} (SPKI SHA-256: {})",
                endpoint.origin(),
                endpoint.spki
            ),
            Self::Off(reason) => write!(f, "disabled: {}", reason.description()),
        }
    }
}

struct Running {
    endpoint: Endpoint,
    stop: watch::Sender<()>,
    task: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.send_replace(());
        self.task.abort();
    }
}

// The runtime never persists the enabled bit; only the TLS key survives restart.
#[derive(Default)]
pub struct Runtime {
    running: Option<Running>,
    reason: OffReason,
}

impl Runtime {
    fn status(&self) -> Status {
        self.running
            .as_ref()
            .map_or(Status::Off(self.reason), |running| {
                if running.task.is_finished() {
                    Status::Off(OffReason::ListenerFailed)
                } else {
                    Status::On(running.endpoint.clone())
                }
            })
    }

    fn disable(&mut self, app: &App, reason: OffReason) {
        self.running = None;
        self.reason = reason;
        app.auth.lock().unwrap().reset_pairing(PathKind::Lan);
    }

    fn finish(&mut self, app: &App, stopped: &watch::Receiver<()>, reason: OffReason) {
        if self
            .running
            .as_ref()
            .is_some_and(|running| stopped.same_channel(&running.stop.subscribe()))
        {
            self.disable(app, reason);
        }
    }

    pub fn shutdown(&mut self, app: &App) {
        self.disable(app, OffReason::GatewayStarted);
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
    let events = network::Events::subscribe().context(crate::diagnostic::LAN_NETWORK)?;
    let initial = network::snapshot()
        .await
        .context(crate::diagnostic::LAN_NETWORK)?;
    ensure!(
        initial.private_addresses().contains(address.ip()),
        "LAN address is not assigned to an active interface"
    );
    let key = tls::load_key(&app.state_dir)?;
    let (endpoint, tls) = tls::server(address, &key)?;
    let mut runtime = app.lan.lock().unwrap();
    ensure!(!*app.stop.borrow(), "gateway is stopping");
    ensure!(
        runtime.running.is_none(),
        "LAN is already enabled; disable it before changing the address or port"
    );
    let socket = tokio::net::TcpSocket::new_v4()?;
    socket.set_reuseaddr(true)?;
    socket.bind(address.into()).with_context(|| {
        format!(
            "could not bind {address}; if the port is in use, select an unused port with --port"
        )
    })?;
    let listener = socket.listen(proxy::MAX_CONNECTIONS as u32)?;
    let (stop, stopped) = watch::channel(());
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
            async move {
                tokio::select! {
                    biased;
                    event = events.changed() => match event {
                        Ok(()) => OffReason::NetworkChanged,
                        Err(_) => OffReason::NetworkUnknown,
                    },
                    reason = async {
                        let mut checks = tokio::time::interval(CHECK_INTERVAL);
                        checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        loop {
                            checks.tick().await;
                            match network::snapshot().await {
                                Ok(current) if current == initial => (),
                                Ok(_) => return OffReason::NetworkChanged,
                                Err(_) => return OffReason::NetworkUnknown,
                            }
                        }
                    } => reason,
                }
            },
        )
        .await;
        let mut runtime = app.lan.lock().unwrap();
        runtime.finish(&app, &stopped, reason);
    });
    runtime.running = Some(Running {
        endpoint: endpoint.clone(),
        stop,
        task,
    });
    Ok(endpoint)
}

async fn run(
    listener: TcpListener,
    endpoint: Endpoint,
    key: rcgen::KeyPair,
    mut tls: TlsAcceptor,
    stopped: watch::Receiver<()>,
    router: Router,
    monitor: impl Future<Output = OffReason>,
) -> OffReason {
    // Each connection adds only the listener-owned endpoint and the kernel peer address.
    let router = router
        .layer(Extension(ConnectInfo(web::Ingress::Lan)))
        .layer(middleware::from_fn_with_state(
            Arc::new(Semaphore::new(proxy::MAX_PENDING_UPGRADES)),
            proxy::limit_pending_upgrades,
        ));
    let connections = Arc::new(Semaphore::new(proxy::MAX_CONNECTIONS));
    let renewal = tokio::time::sleep(RENEW_INTERVAL);
    tokio::pin!(monitor, renewal);
    loop {
        let accepted = tokio::select! {
            biased;
            reason = &mut monitor => return reason,
            _ = &mut renewal => {
                match tls::server(endpoint.address, &key) {
                    Ok((renewed, acceptor)) if renewed == endpoint => tls = acceptor,
                    _ => return OffReason::RenewalFailed,
                }
                renewal.as_mut().reset(tokio::time::Instant::now() + RENEW_INTERVAL);
                continue;
            }
            accepted = listener.accept() => accepted,
        };
        let Ok((stream, peer)) = accepted else {
            return OffReason::ListenerFailed;
        };
        let Ok(permit) = connections.clone().try_acquire_owned() else {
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
            serde_json::to_string(&app.lan.lock().unwrap().status()).map_err(Into::into)
        }
        "lan-disable" => {
            app.lan.lock().unwrap().disable(app, OffReason::Disabled);
            Ok("ok".into())
        }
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
                    let runtime = app.lan.lock().unwrap();
                    let Status::On(endpoint) = runtime.status() else {
                        bail!("LAN is disabled")
                    };
                    ensure!(
                        argument == format!("{} {}", endpoint.origin(), endpoint.spki),
                        "LAN endpoint changed; reopen Phone setup"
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
    Ok(network::interfaces()?.private_addresses())
}

pub fn confirm(
    address: SocketAddrV4,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool> {
    writeln!(output, "Warning: {RISK}")?;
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
            ensure!(
                crate::ask(config, "lan-disable").await? == "ok",
                "could not disable LAN"
            );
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
                "LAN: {}\nRun beardr-gateway phone --path lan to pair an app.",
                Status::On(endpoint)
            );
        }
        _ => bail!(USAGE),
    }
    Ok(())
}
