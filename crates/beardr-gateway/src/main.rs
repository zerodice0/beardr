mod app_auth;
mod approval;
mod auth;
mod diagnostic;
mod graphics;
mod herdr_keys;
mod host;
mod image;
mod lan;
mod machine_cli;
mod machines;
mod omp_alert;
mod omp_control;
mod owner_auth;
mod pi_reply;
mod plugin;
mod proxy;
mod pty;
mod push;
mod serve_cli;
mod state_file;
mod terminal;
mod web;

use std::{
    env,
    fs::{self, DirBuilder},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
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
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    signal::unix::{signal, SignalKind},
    sync::watch,
    time::timeout,
};

use crate::{auth::Auth, host::Herdr, terminal::Terminals, web::App};

const PLUGIN: &str = "io.github.zerodice0.beardr";
const TERMINAL_SHUTDOWN: Duration = Duration::from_secs(3);
const STOP_WAIT: Duration = TERMINAL_SHUTDOWN.saturating_add(Duration::from_secs(1));

struct Config {
    state: PathBuf,
    plugin_state_dir: Option<PathBuf>,
    devices: PathBuf,
    serve: plugin::ServeAddressConfig,
    daemon_uid: u32,
    local_pages: Option<std::ffi::OsString>,
    dist: PathBuf,
    executable: Option<PathBuf>,
    pi_dir: PathBuf,
    home: PathBuf,
    herdr_config: herdr_keys::Location,
    herdr: Herdr,
    machines: machines::Policy,
}

fn resolved_executable() -> Option<PathBuf> {
    env::current_exe().ok()?.canonicalize().ok()
}

impl Config {
    async fn load(command: &str) -> Result<Self> {
        let status_only = command == "status";
        let read_only = status_only || command == "omp-alert";
        let home = absolute(env::var_os("HOME").context("missing HOME")?, "HOME")?;
        let executable = resolved_executable();
        let maintenance = matches!(
            command,
            "machines" | "devices" | "owner-auth" | "proxy" | "lan" | "serve-cli" | "omp-alert"
        );
        let installed_root = (command == "phone" || maintenance)
            .then(|| executable.as_deref().and_then(plugin::installed_root))
            .flatten();
        let root = match env::var_os("HERDR_PLUGIN_ROOT")
            .map(PathBuf::from)
            .or_else(|| installed_root.clone())
        {
            Some(value) => value,
            None => env::current_dir()?,
        };
        let settings_file = if read_only {
            Some(plugin::plugin_env_path(&home))
        } else {
            plugin::settings_path()
        };
        let values = match plugin::settings(settings_file.as_deref()) {
            Ok(values) => values,
            Err(err) if status_only => {
                eprintln!(
                    "Warning: ignoring invalid beardr env while locating the control socket: {err:#}"
                );
                Default::default()
            }
            Err(err) => return Err(err),
        };
        let get = |key: &str| env::var_os(key).or_else(|| values.get(key).cloned().map(Into::into));
        let path =
            |key, fallback: PathBuf| absolute(get(key).unwrap_or_else(|| fallback.into()), key);
        let plugin_dir = env::var_os("HERDR_PLUGIN_STATE_DIR")
            .or_else(|| env::var_os("HERDR_PLUGIN_CONFIG_DIR"))
            .or_else(|| installed_root.map(|_| plugin::default_plugin_state_dir(&home).into()));
        let herdr_binary = get("BEARDR_HERDR_BIN")
            .or_else(|| env::var_os("HERDR_BIN_PATH"))
            .unwrap_or_else(|| "herdr".into());
        let override_path = plugin::state_override(&get)?;
        let herdr_path =
            match get("BEARDR_HERDR_SOCKET").or_else(|| env::var_os("HERDR_SOCKET_PATH")) {
                None if command == "phone"
                    || (maintenance && plugin_dir.is_none() && override_path.is_none()) =>
                {
                    Some(plugin::herdr_server_socket(&herdr_binary).await?)
                }
                path => path,
            };
        let key = plugin_dir
            .clone()
            .or_else(|| herdr_path.clone())
            .unwrap_or_else(|| root.clone().into());
        let state = state_path(&home, &key, override_path.as_deref())?;
        let devices_dir = if let Some(path) = plugin_dir
            .as_ref()
            .filter(|_| !read_only && override_path.is_none())
        {
            let dir = absolute(path.clone(), "herdr plugin state directory")?;
            // herdr's state directory may not yet exist on first start.
            protected_ancestor(&dir)?;
            fs::create_dir_all(&dir)?;
            secure_child(&dir.join("beardr-private"))?
        } else {
            state.clone()
        };
        let devices = devices_dir.join("devices.json");
        let serve = plugin::ServeAddressConfig::load(&get)?;
        // A missing daemon socket does not prevent plugin startup; whois still fails closed.
        let daemon_uid = match get("BEARDR_TAILSCALED_UID") {
            Some(value) => value
                .to_str()
                .context("invalid BEARDR_TAILSCALED_UID")?
                .parse()?,
            None => 0,
        };
        let herdr_path = if maintenance {
            // Commands only use the existing server's control socket.
            herdr_path.unwrap_or_else(|| state.join("unused").into())
        } else {
            herdr_path.context("set BEARDR_HERDR_SOCKET or run from a herdr plugin")?
        };
        let herdr = Herdr {
            socket: absolute(herdr_path, "herdr socket")?,
            binary: herdr_binary,
            label: host_label(get("BEARDR_HOST_LABEL")),
            remote: None,
            tab_focus: Default::default(),
        };
        let machines = machines::Policy {
            file: settings_file,
            env_override: env::var_os(machines::ALLOW),
            saved: Some(state.join("machines.json")),
        };
        let default_dist = executable
            .as_deref()
            .and_then(plugin::bundled_dist)
            .unwrap_or_else(|| root.join("frontend/dist"));
        let dist = path("BEARDR_DIST_DIR", default_dist)?;
        let pi_dir = path("PI_CODING_AGENT_DIR", home.join(".pi/agent"))?;
        let herdr_config = herdr_keys::locate(|name| env::var_os(name), &home);
        Ok(Self {
            state,
            plugin_state_dir: plugin_dir.map(PathBuf::from),
            devices,
            serve,
            daemon_uid,
            local_pages: get("BEARDR_LOCAL_PAGES"),
            dist,
            executable,
            pi_dir,
            home,
            herdr_config,
            herdr,
            machines,
        })
    }

    fn control(&self) -> PathBuf {
        self.state.join("ctl.sock")
    }
    fn backend(&self) -> PathBuf {
        self.state.join("http.sock")
    }
}

/// The local machine's name as herdr shows it: the configured label, or the
/// short system host name.
fn host_label(configured: Option<std::ffi::OsString>) -> String {
    let short = |name: std::ffi::OsString| {
        let name = name.into_string().ok()?;
        host::display_text(name.split('.').next().unwrap_or_default(), 80)
    };
    configured
        .and_then(|name| name.into_string().ok())
        .and_then(|name| host::display_text(&name, 80))
        .or_else(|| nix::unistd::gethostname().ok().and_then(short))
        .unwrap_or_else(|| "localhost".into())
}

fn absolute(value: std::ffi::OsString, name: &str) -> Result<PathBuf> {
    let value = PathBuf::from(value);
    ensure!(value.is_absolute(), "{name} must be absolute");
    Ok(value)
}

// Reject any replaceable path component. A sticky shared ancestor protects an
// already-existing entry owned by this user or root, but is never a valid parent
// for a new, predictable service socket directory.
fn protected_ancestor(path: &Path) -> Result<()> {
    let uid = geteuid().as_raw();
    let existing = path
        .ancestors()
        .find(|ancestor| ancestor.exists())
        .context("missing absolute state parent")?;
    let resolved = existing.canonicalize()?;
    let mut child = None;
    for parent in resolved.ancestors() {
        let stat = fs::metadata(parent)?;
        ensure!(
            stat.is_dir() && (stat.uid() == 0 || stat.uid() == uid),
            "untrusted gateway state ancestor"
        );
        ensure!(
            stat.mode() & 0o022 == 0 || (stat.mode() & 0o1000 != 0 && child.is_some()),
            "gateway state parent is writable by other users"
        );
        child = Some(stat.uid());
    }
    Ok(())
}

fn secure_child(path: &Path) -> Result<PathBuf> {
    let parent = path
        .parent()
        .context("missing gateway state parent")?
        .canonicalize()?;
    protected_ancestor(&parent)?;
    Ok(parent.join(path.file_name().context("missing gateway state name")?))
}

fn state_path(home: &Path, key: &std::ffi::OsStr, override_path: Option<&Path>) -> Result<PathBuf> {
    let hash = <sha2::Sha256 as sha2::Digest>::digest(key.as_encoded_bytes());
    let default = home.join(format!(".beardr-{}", hex::encode(&hash[..6])));
    let state = secure_child(override_path.unwrap_or(&default))?;
    std::os::unix::net::SocketAddr::from_pathname(state.join("http.sock")).context(
        "gateway socket path is too long; set BEARDR_STATE_DIR to a shorter protected path",
    )?;
    Ok(state)
}

fn gateway_lock(home: &Path, state: &Path) -> Result<Flock<fs::File>> {
    // Keep the lock anchor out of the socket directory, even for a volatile override.
    // Lock a directory inode so there is no stale lock file for socket cleanup to unlink.
    let root = secure_child(&home.join(".beardr-locks"))?;
    ensure!(
        !root.starts_with(state),
        "gateway state must not contain its lock directory"
    );
    ensure!(
        !state.starts_with(&root),
        "gateway state must not be in its lock directory"
    );
    private_directory(&root)?;
    let hash = <sha2::Sha256 as sha2::Digest>::digest(state.as_os_str().as_encoded_bytes());
    let path = root.join(hex::encode(hash));
    private_directory(&path)?;
    let anchor = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY)
        .open(path)?;
    Flock::lock(anchor, FlockArg::LockExclusiveNonblock)
        .map_err(|(_, err)| err)
        .context("gateway already running or lock unavailable")
}

fn executable_fingerprint() -> Result<String> {
    use sha2::{Digest, Sha256};
    let path = if cfg!(target_os = "linux") {
        PathBuf::from("/proc/self/exe")
    } else {
        env::current_exe()?
    };
    let mut file = fs::File::open(path)?;
    let mut buffer = [0; 65536];
    let mut digest = Sha256::new();
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        digest.update(&buffer[..size]);
    }
    Ok(hex::encode(digest.finalize()))
}

async fn fingerprint() -> Result<String> {
    tokio::task::spawn_blocking(executable_fingerprint).await?
}

fn private_directory(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err).context("create beardr state directory"),
    }
    check_private_directory(path)
}

fn check_private_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir()
            && metadata.uid() == geteuid().as_raw()
            && metadata.mode() & 0o777 == 0o700,
        "beardr state directory must be owned by this user with mode 0700"
    );
    Ok(())
}

struct BoundPath {
    path: PathBuf,
    inode: (u64, u64),
}

impl BoundPath {
    fn inode(path: &Path) -> io::Result<(u64, u64)> {
        let stat = fs::symlink_metadata(path)?;
        if !stat.file_type().is_socket() || stat.uid() != geteuid().as_raw() {
            return Err(io::Error::other("not an owned Unix socket"));
        }
        Ok((stat.dev(), stat.ino()))
    }

    fn unchanged(&self) -> bool {
        Self::inode(&self.path).is_ok_and(|inode| inode == self.inode)
    }
}

impl Drop for BoundPath {
    fn drop(&mut self) {
        if self.unchanged() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn bind(path: PathBuf) -> Result<(UnixListener, BoundPath)> {
    match BoundPath::inode(&path) {
        Ok(_) => fs::remove_file(&path).context("remove stale gateway socket")?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).context("refusing to replace gateway socket path"),
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    let bound = BoundPath {
        inode: BoundPath::inode(&path)?,
        path,
    };
    fs::set_permissions(&bound.path, fs::Permissions::from_mode(0o600))?;
    Ok((listener, bound))
}

async fn check_bindings(bindings: &[&BoundPath]) -> Result<()> {
    loop {
        for binding in bindings {
            ensure!(
                binding.unchanged(),
                "gateway socket removed or replaced: {}",
                binding.path.display()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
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
                    return (socket, addr);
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

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, TrustedListener>>
    for web::Ingress
{
    fn connect_info(_: axum::serve::IncomingStream<'_, TrustedListener>) -> Self {
        Self::Tailscale
    }
}

async fn control(listener: UnixListener, app: Arc<App>, status: String) {
    let alerts = omp_control::Service::load(&app.state_dir);
    tokio::join!(
        alerts.flush(&app),
        accept_commands(listener, &app, status, &alerts),
    );
}

async fn accept_commands(
    listener: UnixListener,
    app: &Arc<App>,
    status: String,
    alerts: &Arc<omp_control::Service>,
) {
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
        let status = status.clone();
        let alerts = alerts.clone();
        tokio::spawn(async move {
            let mut command = String::new();
            if !matches!(
                timeout(
                    Duration::from_secs(2),
                    // The longest management request includes the approved SSH target and session.
                    BufReader::new(&mut socket)
                        .take(384)
                        .read_line(&mut command)
                )
                .await,
                Ok(Ok(_))
            ) {
                return;
            }
            let response = if let Some(request) = command.strip_prefix(omp_control::PREFIX) {
                alerts.receive(&app, request).await.to_owned()
            } else if let Some(response) = machine_cli::control(&app, &command).await {
                response
            } else if let Some(response) = lan::control(&app, &command).await {
                response
            } else if let Some(response) = proxy::control(&app, &command) {
                response
            } else if let Some(response) = serve_cli::control(&app, &command) {
                response
            } else {
                match command.as_str() {
                    "status\n" => {
                        let state = app.owner_auth.status();
                        let owner = format!("{}{state}", owner_auth::STATUS_PREFIX);
                        let warning = if state == "enabled" {
                            format!("\nWarning: {}", owner_auth::RISK)
                        } else {
                            String::new()
                        };
                        app.sharing.fresh_catalog(&app.machines).await;
                        let machines = app.machines.status();
                        let serve_cli = app
                            .serve_cli
                            .lock()
                            .unwrap()
                            .status()
                            .map(|status| format!("\nServe CLI: {status}"))
                            .unwrap_or_default();
                        format!(
                            "{status}\n{owner}{warning}{serve_cli}\n{}",
                            machines.trim_end()
                        )
                        .trim_end()
                        .to_owned()
                    }
                    "stop\n" => "stopping".into(),
                    "probe\n" => app
                        .auth
                        .lock()
                        .unwrap()
                        .issue_probe(Instant::now())
                        .unwrap_or_else(|| "busy".into()),
                    _ => match command
                        .strip_prefix("qr-revoke ")
                        .and_then(|s| s.strip_suffix('\n'))
                    {
                        Some(secret) if auth::qr_secret_well_formed(secret) => {
                            app.auth.lock().unwrap().revoke_qr(secret);
                            "ok".into()
                        }
                        _ => match command
                            .strip_suffix('\n')
                            .and_then(|line| line.split_once(' '))
                        {
                            Some((action @ ("code" | "qr"), origin))
                                if web::valid_pair_origin(origin) =>
                            {
                                let mut auth = app.auth.lock().unwrap();
                                let origin = Some(origin.to_owned());
                                if action == "code" {
                                    auth.issue_at(Instant::now(), origin)
                                } else {
                                    auth.issue_qr_at(Instant::now(), origin)
                                }
                            }
                            _ => "invalid".into(),
                        },
                    },
                }
            };
            let _ = timeout(
                Duration::from_secs(2),
                socket.write_all(format!("{response}\n").as_bytes()),
            )
            .await;
            if command == "stop\n" {
                app.stop.send_replace(true);
            }
        });
    }
}

async fn run(config: Config) -> Result<()> {
    config.herdr.check_socket()?;
    let _lock = gateway_lock(&config.home, &config.state)?;
    let build = fingerprint().await;
    if let Err(err) = &build {
        eprintln!("Warning: could not determine gateway build: {err:#}");
    }
    let mut status = format!("running {}", build.as_deref().unwrap_or("-"));
    if let Some(warning) = config.herdr.version_warning().await {
        eprintln!("{warning}");
        status.push(' ');
        status.push_str(&warning);
    }
    if !push::relay_http::configured() {
        status.push_str("\napp_push_relay: ");
        status.push_str(push::relay_http::ABSENT);
    }
    private_directory(&config.state)?;
    let removed = image::reap_orphans(&config.state);
    if removed > 0 {
        eprintln!("image storage: removed {removed} stale temporary files");
    }
    machines::reap_orphans(&config.state, "ssh".as_ref()).await?;
    let device_dir = config
        .devices
        .parent()
        .context("missing device storage directory")?;
    private_directory(device_dir)?;
    let backend_path = config.backend();
    let control_path = config.control();
    let auth = Auth::load(config.devices)?;
    let (backend, backend_path) = bind(backend_path)?;
    let (ctl, control_path) = bind(control_path)?;
    let pages = web::pages::Pages::load(config.local_pages)?;
    let pages_socket = pages
        .enabled()
        .then(|| bind(config.state.join("pages.sock")))
        .transpose()?;
    let listener = TrustedListener {
        listener: backend,
        uid: config.daemon_uid,
    };
    let (stop, mut shutdown) = watch::channel(false);
    let (revocations, _) = watch::channel(0);
    let owner_auth = owner_auth::OwnerAuth::load(&config.state);
    let push = push::Push::load_for_gateway(&config.state, owner_auth.enabled())
        .context("load Web Push state")?;
    let machines = Arc::new(machines::Machines::new(push.notifications.clone()));
    let sharing = Arc::new(machines::Sharing::new(
        config.machines,
        config.herdr.binary.clone(),
        "ssh".into(),
        config.state.clone(),
    ));
    let machine_task = {
        let machines = machines.clone();
        let sharing = sharing.clone();
        let stop = shutdown.clone();
        tokio::spawn(async move { machines.run(sharing, stop).await })
    };
    let app = Arc::new(App {
        pages,
        app_auth: Mutex::new(app_auth::Apps::load(&config.state)),
        app_admission: Default::default(),
        lan_app_admission: Default::default(),
        proxy_app_admission: Default::default(),
        serve_cli_app_admission: Default::default(),
        serve_cli: Default::default(),
        serve: config.serve.clone(),
        auth: Mutex::new(auth),
        lan: Default::default(),
        proxy: Default::default(),
        owner_auth,
        local: config.serve.local,
        identity_limit: Default::default(),
        self_cache: Default::default(),
        herdr: config.herdr,
        local_list_failed: Default::default(),
        machines,
        sharing,
        home: config.home,
        pi_dir: config.pi_dir,
        herdr_config: config.herdr_config,
        preview_slots: web::preview_slots(),
        dist: config.dist,
        app_push: push::relay::PushRelay::load(&config.state),
        state_dir: config.state,
        image_uploads: Default::default(),
        terminals: Terminals::new(shutdown.clone()),
        push,
        stop,
        sockets: watch::channel(()).0,
        revocations,
        graphics: Default::default(),
    });
    if let Err(error) = app.proxy.lock().unwrap().start(&app) {
        eprintln!("Warning: proxy listener did not start: {error:#}");
    }
    app.serve_cli.lock().unwrap().restore(&app);
    lan::restore_at_start(&app).await;
    let ctl_task = tokio::spawn(control(ctl, app.clone(), status));
    let push_task = {
        let app = app.clone();
        tokio::spawn(async move {
            tokio::join!(
                push::watch_local(&app.herdr, &app.push.notifications),
                app.push.run(|id| app.push_device_active(id)),
                app.app_push.run(&app.push.notifications, &app.app_auth),
            );
        })
    };
    let mut sigterm = signal(SignalKind::terminate())?;
    let request_stop = app.stop.clone();
    let router = web::router(app.clone()).into_make_service_with_connect_info::<web::Ingress>();
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let mut server = server;
    let mut bindings = vec![&backend_path, &control_path];
    let (pages_listener, pages_path) = pages_socket.unzip();
    if let Some(path) = &pages_path {
        bindings.push(path);
    }
    let serve_pages = async {
        if let Some(listener) = pages_listener {
            axum::serve(
                TrustedListener {
                    listener,
                    uid: config.daemon_uid,
                },
                web::pages::router(app.clone()),
            )
            .await
        } else {
            std::future::pending().await
        }
    };
    let monitor_app_clock = async {
        let mut observations = tokio::time::interval(app_auth::Apps::CLOCK_OBSERVE_INTERVAL);
        observations.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            observations.tick().await;
            app.app_auth.lock().unwrap().observe_clock();
            if app.app_push.reconcile(&app.app_auth).is_err() {
                eprintln!("Could not reconcile app push cleanup");
            }
        }
    };
    let outcome = tokio::select! {
        _ = monitor_app_clock => unreachable!(),
        result = &mut server => result.context("join gateway server").and_then(|value| value.context("serve gateway")),
        _ = sigterm.recv() => Ok(()),
        _ = tokio::signal::ctrl_c() => Ok(()),
        _ = shutdown.changed() => Ok(()),
        result = check_bindings(&bindings) => result,
        result = serve_pages => result.context("serve localhost pages"),
    };
    request_stop.send_replace(true);
    lan::shutdown(&app).await;
    app.proxy.lock().unwrap().shutdown();
    app.serve_cli.lock().unwrap().shutdown();
    server.abort();
    ctl_task.abort();
    push_task.abort();
    let _ = push_task.await;
    // The terminal workers observe stop, close their PTYs and reap all attach children.
    // Give upgraded sockets time to tell the browser that we are going away.
    let _ = tokio::join!(
        app.terminals.wait_for_exit(),
        machine_task,
        timeout(Duration::from_secs(1), app.sockets.closed()),
    );
    drop(backend_path);
    drop(control_path);
    outcome
}

async fn ask(config: &Config, command: &str) -> Result<String> {
    ask_at(&config.control(), command).await
}

async fn ask_at(socket: &Path, command: &str) -> Result<String> {
    let management = machine_cli::is_management(command);
    let deadline = Duration::from_secs(if management { 32 } else { 2 });
    timeout(deadline, async {
        let mut stream = UnixStream::connect(socket).await?;
        ensure!(
            stream.peer_cred()?.uid() == geteuid().as_raw(),
            "untrusted gateway control socket"
        );
        stream.write_all(format!("{command}\n").as_bytes()).await?;
        let mut response = String::new();
        if command.starts_with("lan-") {
            const LAN_LIMIT: u64 = 4096;
            stream
                .take(LAN_LIMIT + 1)
                .read_to_string(&mut response)
                .await?;
            ensure!(
                (response.len() as u64) <= LAN_LIMIT,
                "LAN response too large"
            );
        } else if matches!(command, "status" | "proxy-status" | "proxy-disable")
            || command.starts_with("proxy-enable ")
            || command.starts_with("serve-cli-enable ")
            || management
        {
            const STATUS_LIMIT: u64 = 8 * 1024 * 1024;
            stream
                .take(STATUS_LIMIT + 1)
                .read_to_string(&mut response)
                .await?;
            ensure!(
                (response.len() as u64) <= STATUS_LIMIT,
                "gateway status too large"
            );
        } else {
            BufReader::new(stream)
                .take(128)
                .read_line(&mut response)
                .await?;
        }
        Ok(response.trim_end().to_owned())
    })
    .await
    .context("gateway control timeout")?
}

async fn wait_stopped(socket: &Path, limit: Duration) -> Result<()> {
    timeout(limit, async {
        while socket.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("gateway did not stop in time")
}

#[tokio::main]
async fn main() -> Result<()> {
    let command = env::args().nth(1).unwrap_or_else(|| "run".into());
    let mut manual_code = false;
    let mut phone_path = None;
    if command == "phone" {
        const USAGE: &str = "usage: beardr-gateway phone [--code] [--path proxy|tailscale|lan]";
        let mut options = env::args().skip(2);
        while let Some(option) = options.next() {
            match option.as_str() {
                "--code" if !manual_code => manual_code = true,
                "--path" if phone_path.is_none() => {
                    phone_path = Some(match options.next().as_deref() {
                        Some("proxy") => plugin::PhonePath::Proxy,
                        Some("tailscale") => plugin::PhonePath::Tailscale,
                        Some("lan") => plugin::PhonePath::Lan,
                        _ => bail!(USAGE),
                    })
                }
                _ => bail!(USAGE),
            }
        }
    }
    if command == "phone-open" {
        return plugin::phone_open();
    }
    if command == "phone-auto-open" {
        return plugin::auto_phone_setup().await;
    }
    if command == "doctor" {
        let exit_code = diagnostic::doctor().await;
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
        return Ok(());
    }
    if command == "phone" && !plugin::phone_interactive() {
        plugin::report_noninteractive_phone();
        return Ok(());
    }
    if command == "omp-alert" {
        return async {
            let config = Config::load(&command).await?;
            omp_control::cli(&config).await
        }
        .await
        .map_err(|_| anyhow::anyhow!("OMP event refused"));
    }
    let config = Config::load(&command).await.map_err(|err| {
        if matches!(command.as_str(), "phone" | "phone-setup")
            && err.downcast_ref::<diagnostic::Issue>().is_none()
        {
            err.context(diagnostic::CONFIG)
        } else {
            err
        }
    });
    if command == "phone-setup" {
        return plugin::phone_setup(config).await;
    }
    let config = config?;
    match command.as_str() {
        "run" => run(config).await,
        "start" => {
            plugin::start(&config).await?;
            plugin::launch_auto_phone_setup(&config);
            Ok(())
        }
        "stop" => {
            ensure!(
                ask(&config, "stop").await? == "stopping",
                "could not stop gateway"
            );
            wait_stopped(&config.control(), STOP_WAIT).await?;
            println!("beardr gateway stopped");
            Ok(())
        }
        "status" => {
            let status = ask(&config, "status").await?;
            ensure!(plugin::is_running(&status), "gateway not running");
            plugin::report_running(&status, "beardr gateway running").await;
            if let Some((_, details)) = status.split_once('\n') {
                println!("{details}");
            }
            if let Ok(Some(setup)) = proxy::status(&config).await {
                println!("Proxy phone address: {}", setup.origin);
                if let Some(message) = setup.access_warning(&config.state)? {
                    println!("Warning: {message}");
                }
            }
            if let Ok(state) = lan::status_at(&config.control()).await {
                println!("LAN: {state}");
            }
            if status.lines().any(|line| line.starts_with("Serve CLI: disabled")) {
                println!("{}", plugin::phone_command_hint());
            } else {
                plugin::report_address(&config.serve, &config.backend()).await;
            }
            Ok(())
        }
        "phone" => plugin::phone(&config, manual_code, false, phone_path).await,
        "machines" => machine_cli::machines(&config, env::args().skip(2)).await,
        "devices" => machine_cli::devices(&config, env::args().skip(2)).await,
        "proxy" => proxy::cli(&config, env::args().skip(2)).await,
        "lan" => lan::cli(&config, env::args().skip(2)).await,
        "serve-cli" if cfg!(target_os = "macos") => {
            serve_cli::cli(&config, env::args().skip(2)).await
        }
        "owner-auth" => machine_cli::owner_auth(&config, env::args().skip(2)).await,
        "app-clock" => machine_cli::app_clock(&config, env::args().skip(2)).await,
        _ => bail!(
            "usage: beardr-gateway [run|start|stop|status|phone [--code] [--path proxy|tailscale|lan]|doctor|machines|devices|owner-auth|proxy|lan|app-clock|omp-alert]"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_label_prefers_configuration_then_short_host_name() {
        assert_eq!(host_label(Some("  Work\nPC ".into())), "Work PC");
        let system = host_label(None);
        assert!(!system.is_empty() && !system.contains('.'));
        assert_eq!(host_label(Some("\u{1b}".into())), system);
    }

    #[test]
    fn keeps_socket_out_of_shared_writable_parents() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let safe = dir.path().join("safe");
        let shared = dir.path().join("shared");
        private_directory(&safe).unwrap();
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(secure_child(&shared.join("beardr")).is_err());
        assert_eq!(
            secure_child(&safe.join("beardr")).unwrap(),
            safe.canonicalize().unwrap().join("beardr")
        );
        let alias = dir.path().join("alias");
        symlink(&safe, &alias).unwrap();
        assert_eq!(
            secure_child(&alias.join("beardr")).unwrap(),
            safe.canonicalize().unwrap().join("beardr")
        );
    }

    #[test]
    fn default_state_is_short_and_home_based_or_requires_an_explicit_override() {
        let dir = tempfile::tempdir().unwrap();
        let key = std::ffi::OsStr::new("/long/herdr/config/path/session.sock");
        let state = state_path(dir.path(), key, None).unwrap();
        assert_eq!(
            state.parent(),
            Some(dir.path().canonicalize().unwrap().as_path())
        );
        assert_eq!(state.file_name().unwrap().len(), ".beardr-".len() + 12);
        assert_ne!(
            state,
            state_path(dir.path(), std::ffi::OsStr::new("other"), None).unwrap()
        );
        let long_home = dir.path().join("a".repeat(108));
        private_directory(&long_home).unwrap();
        assert!(state_path(&long_home, key, None)
            .unwrap_err()
            .to_string()
            .contains("BEARDR_STATE_DIR"));
        assert_eq!(state_path(&long_home, key, Some(&state)).unwrap(), state);
    }

    #[tokio::test]
    async fn stop_waits_past_the_old_two_second_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("ctl.sock");
        fs::write(&socket, "test").unwrap();
        let remove = async {
            tokio::time::sleep(Duration::from_millis(2100)).await;
            fs::remove_file(&socket).unwrap();
        };
        tokio::join!(remove, async {
            wait_stopped(&socket, STOP_WAIT).await.unwrap()
        });
    }
}
