mod auth;
mod host;
mod plugin;
mod pty;
mod terminal;
mod web;

use std::{
    env,
    fs::{self, DirBuilder},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{bail, ensure, Context, Result};
use nix::{
    fcntl::{Flock, FlockArg},
    unistd::geteuid,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    signal::unix::{signal, SignalKind},
    sync::watch,
    time::timeout,
};

use crate::{
    auth::Auth,
    host::{Herdr, LocalApi},
    terminal::Terminals,
    web::App,
};

const PLUGIN: &str = "io.github.zerodice0.beardr";

struct Config {
    state: PathBuf,
    devices: PathBuf,
    local: LocalApi,
    daemon_uid: u32,
    port: u16,
    dist: PathBuf,
    pi_dir: PathBuf,
    home: PathBuf,
    herdr: Herdr,
}

impl Config {
    fn load() -> Result<Self> {
        let home = absolute(env::var_os("HOME").context("missing HOME")?, "HOME")?;
        let root = match env::var_os("HERDR_PLUGIN_ROOT") {
            Some(value) => PathBuf::from(value),
            None => env::current_dir()?,
        };
        let values = plugin::settings()?;
        let get = |key| env::var_os(key).or_else(|| values.get(key).cloned().map(Into::into));
        let path =
            |key, fallback: PathBuf| absolute(get(key).unwrap_or_else(|| fallback.into()), key);
        let uid = geteuid().as_raw();
        // Keep the runtime directory short enough for Unix sockets, even for long checkout paths.
        let state = if let Some(state) = get("BEARDR_STATE_DIR") {
            absolute(state, "BEARDR_STATE_DIR")?
        } else {
            let id = env::var_os("HERDR_PLUGIN_STATE_DIR")
                .or_else(|| env::var_os("HERDR_SOCKET_PATH"))
                .unwrap_or_else(|| root.clone().into());
            let hash = <sha2::Sha256 as sha2::Digest>::digest(id.as_encoded_bytes());
            PathBuf::from(format!("/tmp/beardr-{uid}-{}", hex::encode(&hash[..6])))
        };
        let devices_dir = if get("BEARDR_STATE_DIR").is_some() {
            state.clone()
        } else if let Some(path) =
            env::var_os("HERDR_PLUGIN_STATE_DIR").or_else(|| env::var_os("HERDR_PLUGIN_CONFIG_DIR"))
        {
            absolute(path, "herdr plugin state directory")?.join("beardr-private")
        } else {
            state.clone()
        };
        let devices = devices_dir.join("devices.json");
        let default_local = if cfg!(target_os = "macos") {
            "/var/run/tailscaled.socket"
        } else {
            "/run/tailscale/tailscaled.sock"
        };
        let local = LocalApi(path("BEARDR_TAILSCALED_SOCKET", default_local.into())?);
        // A missing daemon socket does not prevent plugin startup; whois still fails closed.
        let daemon_uid = match get("BEARDR_TAILSCALED_UID") {
            Some(value) => value
                .to_str()
                .context("invalid BEARDR_TAILSCALED_UID")?
                .parse()?,
            None => 0,
        };
        let port = match get("BEARDR_HTTPS_PORT") {
            Some(value) => value
                .to_str()
                .context("invalid BEARDR_HTTPS_PORT")?
                .parse()?,
            None => 443,
        };
        ensure!(port != 0, "BEARDR_HTTPS_PORT must not be zero");
        let herdr_path = get("BEARDR_HERDR_SOCKET")
            .or_else(|| env::var_os("HERDR_SOCKET_PATH"))
            .unwrap_or_else(|| "/tmp/herdr.sock".into());
        let herdr = Herdr {
            socket: absolute(herdr_path, "herdr socket")?,
            binary: get("BEARDR_HERDR_BIN")
                .or_else(|| env::var_os("HERDR_BIN_PATH"))
                .unwrap_or_else(|| "herdr".into()),
            label: get("BEARDR_HOST_LABEL")
                .and_then(|value| value.into_string().ok())
                .unwrap_or_else(|| "This PC".into()),
        };
        let dist = path("BEARDR_DIST_DIR", root.join("frontend/dist"))?;
        let pi_dir = path("PI_CODING_AGENT_DIR", home.join(".pi/agent"))?;
        Ok(Self {
            state,
            devices,
            local,
            daemon_uid,
            port,
            dist,
            pi_dir,
            home,
            herdr,
        })
    }

    fn control(&self) -> PathBuf {
        self.state.join("ctl.sock")
    }
    fn backend(&self) -> PathBuf {
        self.state.join("http.sock")
    }
}

fn absolute(value: std::ffi::OsString, name: &str) -> Result<PathBuf> {
    let value = PathBuf::from(value);
    ensure!(value.is_absolute(), "{name} must be absolute");
    Ok(value)
}

fn private_directory(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err).context("create beardr state directory"),
    }
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir()
            && metadata.uid() == geteuid().as_raw()
            && metadata.mode() & 0o777 == 0o700,
        "beardr state directory must be owned by this user with mode 0700"
    );
    Ok(())
}

fn bind(path: PathBuf) -> Result<UnixListener> {
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).context("remove stale gateway socket"),
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    std::fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

struct TrustedListener {
    listener: UnixListener,
    uid: u32,
}

impl axum::serve::Listener for TrustedListener {
    type Io = UnixStream;
    type Addr = tokio::net::unix::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.listener.accept().await {
                Ok((socket, addr))
                    if socket.peer_cred().is_ok_and(|cred| cred.uid() == self.uid) =>
                {
                    return (socket, addr)
                }
                Ok(_) => {}
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

async fn control(listener: UnixListener, app: Arc<App>) {
    loop {
        let Ok((mut socket, _)) = listener.accept().await else {
            break;
        };
        if !socket
            .peer_cred()
            .is_ok_and(|cred| cred.uid() == geteuid().as_raw())
        {
            continue;
        }
        let app = app.clone();
        tokio::spawn(async move {
            let _ = timeout(Duration::from_secs(2), async {
                let mut command = String::new();
                use tokio::io::AsyncReadExt;
                BufReader::new(&mut socket)
                    .take(32)
                    .read_line(&mut command)
                    .await?;
                let response = match command.as_str() {
                    "status\n" => "running".into(),
                    "stop\n" => "stopping".into(),
                    "code\n" => app.auth.lock().unwrap().issue(Instant::now()),
                    _ => "invalid".into(),
                };
                let write = socket.write_all(format!("{response}\n").as_bytes()).await;
                if command == "stop\n" {
                    app.stop.send_replace(true);
                }
                write
            })
            .await;
        });
    }
}

async fn run(config: Config) -> Result<()> {
    private_directory(&config.state)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(config.state.join("gateway.lock"))?;
    let _lock = Flock::lock(lock, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, err)| err)
        .context("gateway already running or lock unavailable")?;
    let backend_path = config.backend();
    let control_path = config.control();
    let device_dir = config
        .devices
        .parent()
        .context("missing device storage directory")?;
    if let Some(parent) = device_dir.parent() {
        fs::create_dir_all(parent)?;
    }
    private_directory(device_dir)?;
    let auth = Auth::load(config.devices)?;
    let listener = TrustedListener {
        listener: bind(backend_path.clone())?,
        uid: config.daemon_uid,
    };
    let ctl = bind(control_path.clone())?;
    let (stop, mut shutdown) = watch::channel(false);
    let (revocations, _) = watch::channel(0);
    let app = Arc::new(App {
        auth: Mutex::new(auth),
        local: config.local,
        herdr: config.herdr,
        home: config.home,
        pi_dir: config.pi_dir,
        dist: config.dist,
        terminals: Terminals::new(shutdown.clone()),
        stop,
        revocations,
    });
    let ctl_task = tokio::spawn(control(ctl, app.clone()));
    let mut sigterm = signal(SignalKind::terminate())?;
    let request_stop = app.stop.clone();
    let router = web::router(app.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let mut server = server;
    let outcome = tokio::select! {
        result = &mut server => result.context("join gateway server").and_then(|value| value.context("serve gateway")),
        _ = sigterm.recv() => Ok(()),
        _ = tokio::signal::ctrl_c() => Ok(()),
        _ = shutdown.changed() => Ok(()),
    };
    request_stop.send_replace(true);
    server.abort();
    ctl_task.abort();
    // The terminal workers observe stop, close their PTYs and reap all attach children.
    app.terminals.wait_for_exit().await;
    let _ = fs::remove_file(control_path);
    let _ = fs::remove_file(backend_path);
    outcome
}

async fn ask(config: &Config, command: &str) -> Result<String> {
    timeout(Duration::from_secs(2), async {
        let mut stream = UnixStream::connect(config.control()).await?;
        ensure!(
            stream.peer_cred()?.uid() == geteuid().as_raw(),
            "untrusted gateway control socket"
        );
        stream.write_all(format!("{command}\n").as_bytes()).await?;
        let mut response = String::new();
        BufReader::new(stream).read_line(&mut response).await?;
        Ok(response.trim_end().to_owned())
    })
    .await
    .context("gateway control timeout")?
}

#[tokio::main]
async fn main() -> Result<()> {
    let command = env::args().nth(1).unwrap_or_else(|| "run".into());
    if command == "frontend-build" {
        return plugin::frontend_build();
    }
    let config = Config::load()?;
    match command.as_str() {
        "run" => run(config).await,
        "start" => plugin::start(&config).await,
        "stop" => {
            ensure!(
                ask(&config, "stop").await? == "stopping",
                "could not stop gateway"
            );
            for _ in 0..40 {
                if !config.control().exists() {
                    println!("beardr gateway stopped");
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            bail!("gateway did not stop in time")
        }
        "status" => {
            ensure!(
                ask(&config, "status").await? == "running",
                "gateway not running"
            );
            println!("beardr gateway running");
            Ok(())
        }
        "phone-setup" => plugin::phone_setup(&config).await,
        _ => bail!("usage: beardr-gateway [run|start|stop|status|phone-setup]"),
    }
}
