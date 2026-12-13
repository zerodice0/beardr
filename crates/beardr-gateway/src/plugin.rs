use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    fs,
    io::{self, BufRead, IsTerminal, Read, Write},
    net::{IpAddr, SocketAddr},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use axum::http::HeaderMap;
use qrcode::{render::unicode, QrCode};
use serde_json::{json, Value};

use crate::{
    absolute, ask,
    diagnostic::*,
    fingerprint,
    host::{LocalApi, Status},
    private_directory, proxy, state_path, Config, PLUGIN,
};

const SERVE_CONFIG_PATH: &str = "/localapi/v0/serve-config";
const ADDRESS_LOOKUP_TIMEOUT: Duration = Duration::from_millis(1250);
const STATUS_SETUP_HINT: &str = "Open beardr: Phone setup in herdr to see the address and QR code.";

fn herdr_directory(home: &Path, xdg_var: &str, default: &str) -> PathBuf {
    env::var(xdg_var)
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join(default))
        .join("herdr")
}

pub fn default_plugin_state_dir(home: &Path) -> PathBuf {
    herdr_directory(home, "XDG_STATE_HOME", ".local/state")
        .join("plugins")
        .join(PLUGIN)
}

fn bundle_dir(executable: &Path) -> Option<&Path> {
    let bundle = executable.parent()?;
    let installs = bundle.parent()?;
    installs
        .ends_with("target/beardr-install")
        .then_some(bundle)
}

pub fn bundled_dist(executable: &Path) -> Option<PathBuf> {
    // Use the same resolved bundle for the executable and its assets, even if
    // an installer changes the current symlink while this gateway is running.
    Some(bundle_dir(executable)?.join("frontend/dist"))
}

pub fn installed_root(executable: &Path) -> Option<PathBuf> {
    let root = if let Some(bundle) = bundle_dir(executable) {
        bundle.ancestors().nth(3)?
    } else {
        let profile = executable.parent()?;
        let target = profile.parent().filter(|path| path.ends_with("target"))?;
        target.parent()?
    };
    root.join("herdr-plugin.toml")
        .is_file()
        .then(|| root.into())
}

pub async fn herdr_server_socket(binary: &std::ffi::OsStr) -> Result<OsString> {
    let output = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::process::Command::new(binary)
            .args(["status", "server", "--json"])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("herdr server status timed out")?
    .context("run herdr server status")?;
    ensure!(
        output.status.success(),
        "could not read herdr server status"
    );
    let status: Value = serde_json::from_slice(&output.stdout)?;
    ensure!(
        status["running"].as_bool() == Some(true),
        "start herdr before running Phone setup"
    );
    Ok(status["socket"]
        .as_str()
        .context("missing herdr socket path")?
        .into())
}

pub fn plugin_env_path(home: &Path) -> PathBuf {
    // Unlike `herdr plugin config-dir`, computing the release path creates no directories.
    env::var_os("HERDR_PLUGIN_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            herdr_directory(home, "XDG_CONFIG_HOME", ".config")
                .join("plugins/config")
                .join(PLUGIN)
        })
        .join("env")
}

pub fn state_override(get: &impl Fn(&str) -> Option<OsString>) -> Result<Option<PathBuf>> {
    get("BEARDR_STATE_DIR")
        .map(|value| absolute(value, "BEARDR_STATE_DIR"))
        .transpose()
}

#[derive(Clone)]
pub struct ServeAddressConfig {
    pub local: LocalApi,
    pub(crate) port: Option<u16>,
    pub(crate) explicit_socket: bool,
}

impl ServeAddressConfig {
    pub fn load(get: &impl Fn(&str) -> Option<OsString>) -> Result<Self> {
        let default_local = if cfg!(target_os = "macos") {
            "/var/run/tailscaled.socket"
        } else {
            "/run/tailscale/tailscaled.sock"
        };
        let socket = get("BEARDR_TAILSCALED_SOCKET");
        let explicit_socket = socket.is_some();
        let local = LocalApi(absolute(
            socket.unwrap_or_else(|| default_local.into()),
            "BEARDR_TAILSCALED_SOCKET",
        )?);
        let port = get("BEARDR_HTTPS_PORT")
            .map(|value| -> Result<u16> {
                let port = value
                    .to_str()
                    .context("invalid BEARDR_HTTPS_PORT")?
                    .parse()?;
                ensure!(port != 0, "BEARDR_HTTPS_PORT must not be zero");
                Ok(port)
            })
            .transpose()?;
        Ok(Self {
            local,
            port,
            explicit_socket,
        })
    }
}

pub fn settings_path() -> Option<PathBuf> {
    env::var_os("HERDR_PLUGIN_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            let output =
                Command::new(env::var_os("HERDR_BIN_PATH").unwrap_or_else(|| "herdr".into()))
                    .args(["plugin", "config-dir", PLUGIN])
                    .output()
                    .ok()?;
            if !output.status.success() {
                return None;
            }
            Some(PathBuf::from(String::from_utf8(output.stdout).ok()?.trim()))
        })
        .map(|dir| dir.join("env"))
}

pub fn settings(path: Option<&Path>) -> Result<HashMap<String, String>> {
    let Some(path) = path else {
        return Ok(HashMap::new());
    };
    ensure!(path.is_absolute(), "beardr env path must be absolute");
    let parent = path.parent().context("missing beardr config directory")?;
    let name = path.file_name().context("missing beardr env file name")?;
    let uid = nix::unistd::geteuid().as_raw();
    let dir = match fs::symlink_metadata(parent) {
        Ok(dir) => dir,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(err) => return Err(err).context("inspect beardr config directory"),
    };
    ensure!(
        dir.is_dir() && dir.uid() == uid && dir.mode() & 0o022 == 0,
        "beardr config directory must be owned by the gateway user and not writable by others"
    );
    let parent = parent
        .canonicalize()
        .context("resolve beardr config directory")?;
    crate::protected_ancestor(&parent).context("untrusted beardr config path")?;
    let checked = fs::metadata(&parent).context("verify beardr config directory")?;
    ensure!(
        checked.dev() == dir.dev() && checked.ino() == dir.ino(),
        "beardr config directory changed while opening it"
    );
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(parent.join(name))
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(err) => return Err(err).context("open beardr env file (symlinks are not allowed)"),
    };
    let metadata = file.metadata().context("inspect beardr env file")?;
    ensure!(
        metadata.is_file() && metadata.uid() == uid && metadata.mode() & 0o777 == 0o600,
        "beardr env must be a regular file owned by the gateway user with mode 0600"
    );
    let mut contents = String::new();
    file.read_to_string(&mut contents)
        .context("read beardr env file")?;
    let mut values = HashMap::new();
    for (i, line) in contents.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, raw) = line
            .split_once('=')
            .with_context(|| format!("expected KEY=value on env line {}", i + 1))?;
        let key = key.trim();
        ensure!(
            !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
            "invalid key on env line {}",
            i + 1
        );
        let raw = raw.trim();
        let value = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(raw);
        values.insert(key.to_owned(), value.to_owned());
    }
    Ok(values)
}

fn startup_address_config() -> Result<(ServeAddressConfig, PathBuf)> {
    let home = absolute(env::var_os("HOME").context("missing HOME")?, "HOME")?;
    let values = settings(Some(&plugin_env_path(&home)))?;
    let get = |key: &str| env::var_os(key).or_else(|| values.get(key).cloned().map(Into::into));
    let key = env::var_os("HERDR_PLUGIN_STATE_DIR")
        .or_else(|| env::var_os("HERDR_PLUGIN_CONFIG_DIR"))
        .or_else(|| {
            env::var_os("HERDR_SOCKET_PATH").map(|path| get("BEARDR_HERDR_SOCKET").unwrap_or(path))
        })
        .unwrap_or_else(|| default_plugin_state_dir(&home).into());
    let state = state_path(&home, &key, state_override(&get)?.as_deref())?;
    Ok((ServeAddressConfig::load(&get)?, state.join("http.sock")))
}

pub async fn report_address(serve: &ServeAddressConfig, backend: &Path) {
    match configured_address_line(serve, backend).await {
        Some(address) => println!("{address}"),
        None => println!("{STATUS_SETUP_HINT}"),
    }
    println!("{}", phone_command_hint());
}

pub fn phone_command_hint() -> String {
    let command = match env::current_exe() {
        Ok(path) => {
            let path = if let Some(installs) = bundle_dir(&path).and_then(Path::parent) {
                installs.join("current/beardr-gateway")
            } else {
                path
            };
            format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
        }
        Err(_) => "beardr-gateway".to_string(),
    };
    format!("For Phone setup from a terminal, run: {command} phone")
}

pub fn phone_interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn report_noninteractive_phone() {
    println!("Phone setup requires an interactive terminal. No Serve settings changed.");
    println!("{}", phone_command_hint());
}

pub fn running_status(status: &str) -> Option<(&str, Option<&str>)> {
    let status = status.lines().next()?;
    if status == "running" {
        return Some(("-", None));
    }
    let rest = status.strip_prefix("running ")?;
    let (hash, warning) = match rest.split_once(' ') {
        Some((hash, warning)) if warning.starts_with("Warning: ") => (hash, Some(warning)),
        Some(_) => return None,
        None => (rest, None),
    };
    (hash == "-" || (hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())))
        .then_some((hash, warning))
}

pub fn is_running(status: &str) -> bool {
    running_status(status).is_some()
}

fn build_note(status: &str, fingerprint: Option<&str>) -> &'static str {
    match (running_status(status), fingerprint) {
        (_, None) => "; could not compare gateway builds",
        (Some((hash, _)), Some(fingerprint)) if hash == fingerprint => "",
        _ => " with a different or unknown build; run stop, then start to load this build",
    }
}

pub async fn report_running(status: &str, message: &str) {
    let build = fingerprint().await;
    println!("{message}{}", build_note(status, build.as_deref().ok()));
    if let Some((_, Some(warning))) = running_status(status) {
        println!("{warning}");
    }
}

fn phone_open_command() -> Result<Command> {
    let binary = phone_binary(env::var_os("HERDR_BIN_PATH"))?;
    let mut command = Command::new(binary);
    command.args([
        "plugin",
        "pane",
        "open",
        "--plugin",
        PLUGIN,
        "--entrypoint",
        "phone",
        "--placement",
        "zoomed",
        "--focus",
    ]);
    Ok(command)
}

pub fn phone_open() -> Result<()> {
    let err = phone_open_command()?.exec();
    Err(err).context("open Phone setup pane with herdr")
}

fn startup_with_pane(plugin_id: Option<&str>, context: Option<&str>) -> bool {
    if plugin_id != Some(PLUGIN) {
        return false;
    }
    let Some(context) = context.and_then(|value| serde_json::from_str::<Value>(value).ok()) else {
        return false;
    };
    context["invocation_source"].as_str() == Some("startup")
        && context["focused_pane_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
}

fn in_startup_with_pane() -> bool {
    startup_with_pane(
        env::var("HERDR_PLUGIN_ID").ok().as_deref(),
        env::var("HERDR_PLUGIN_CONTEXT_JSON").ok().as_deref(),
    )
}

pub fn launch_auto_phone_setup(config: &Config) {
    if !in_startup_with_pane() {
        return;
    }
    if let Some(binary) = config.executable.as_deref() {
        let _ = Command::new(binary)
            .arg("phone-auto-open")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

pub async fn auto_phone_setup() -> Result<()> {
    if !in_startup_with_pane() {
        return Ok(());
    }
    let dir = absolute(
        env::var_os("HERDR_PLUGIN_STATE_DIR").context("missing herdr plugin state directory")?,
        "HERDR_PLUGIN_STATE_DIR",
    )?;
    let dir = crate::secure_child(&dir.join("beardr-private"))?;
    private_directory(&dir)?;
    let marker = dir.join("phone-auto-opened");
    if marker.try_exists()? {
        return Ok(());
    }
    let (serve, backend) = startup_address_config()?;
    let cli = crate::serve_cli::Cli::select_for_setup(&serve, backend.parent());
    if !should_auto_open(&serve, &backend, cli).await? {
        return Ok(());
    }
    let mut command = tokio::process::Command::from(phone_open_command()?);
    command.kill_on_drop(true);
    open_phone_once(&marker, async move || {
        matches!(tokio::time::timeout(Duration::from_secs(3), command.status()).await, Ok(Ok(status)) if status.success())
    }).await
}

async fn open_phone_once(marker: &Path, open: impl AsyncFnOnce() -> bool) -> Result<()> {
    // Reserve the one-time prompt atomically, in case two startup hooks race.
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(marker)
    {
        Ok(_) => (),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(err) => return Err(err).context("record Phone setup prompt"),
    }
    if !open().await {
        fs::remove_file(marker).context("release the unused Phone setup prompt")?;
    }
    Ok(())
}

fn phone_binary(path: Option<std::ffi::OsString>) -> Result<PathBuf> {
    crate::absolute(
        path.context("herdr did not provide HERDR_BIN_PATH")?,
        "HERDR_BIN_PATH",
    )
}

pub async fn start(config: &Config) -> Result<()> {
    if let Ok(status) = ask(config, "status").await {
        if is_running(&status) {
            report_running(&status, "beardr gateway already running").await;
            return Ok(());
        }
    }
    config.herdr.check_socket()?;
    private_directory(&config.state)?;
    let log = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(config.state.join("gateway.log"))?;
    let executable = config
        .executable
        .as_deref()
        .context("resolve the gateway executable")?;
    let mut command = Command::new(executable);
    command
        .arg("run")
        .env("HERDR_SOCKET_PATH", &config.herdr.socket)
        .env("BEARDR_DIST_DIR", &config.dist)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    if let Some(dir) = &config.plugin_state_dir {
        command.env("HERDR_PLUGIN_STATE_DIR", dir);
    }
    // Detach only the long-lived service, not its short-lived herdr startup action.
    unsafe {
        command.pre_exec(|| {
            nix::unistd::setsid()?;
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    for _ in 0..50 {
        if let Ok(status) = ask(config, "status").await {
            if is_running(&status) {
                report_running(&status, "beardr gateway started").await;
                return Ok(());
            }
        }
        if child.try_wait()?.is_some() {
            // A concurrent startup may still be binding the control socket.
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Ok(status) = ask(config, "status").await {
                if is_running(&status) {
                    report_running(&status, "beardr gateway already running").await;
                    return Ok(());
                }
            }
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!(
        "gateway failed to start; see {}",
        config.state.join("gateway.log").display()
    );
}

#[derive(Debug)]
struct PortOccupied(&'static str);

impl std::fmt::Display for PortOccupied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for PortOccupied {}

fn serve_map<'a>(cfg: &'a Value, key: &str) -> Result<Option<&'a serde_json::Map<String, Value>>> {
    cfg.get(key)
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_object()
                .with_context(|| format!("unexpected Serve {key} map"))
                .context(TS_CONFIG)
        })
        .transpose()
}

fn listener_port(key: &str) -> Option<u16> {
    key.rsplit_once(':')?.1.parse().ok()
}

fn root_proxy(web: &Value) -> Option<&str> {
    web.pointer("/Handlers/~1/Proxy")?.as_str()
}

pub(crate) fn has_serve_listener(
    cfg: &Value,
    host_port: &str,
    port: u16,
    target: &str,
    allow_exact: bool,
) -> Result<bool> {
    ensure!(cfg.is_null() || cfg.is_object(), TS_CONFIG);
    let tcp = serve_map(cfg, "TCP")?.and_then(|map| map.get(&port.to_string()));
    let web = serve_map(cfg, "Web")?;
    let proxy = web.and_then(|map| map.get(host_port)).and_then(root_proxy);
    let exact = allow_exact && tcp == Some(&json!({"HTTPS":true})) && proxy == Some(target);
    ensure!(
        !serve_map(cfg, "AllowFunnel")?.is_some_and(|map| map
            .iter()
            .any(|(key, enabled)| enabled != &json!(false) && listener_port(key) == Some(port))),
        PortOccupied("Funnel is configured on this port")
    );
    ensure!(
        !web.is_some_and(|map| map
            .keys()
            .any(|key| listener_port(key) == Some(port) && (!exact || key != host_port))),
        PortOccupied("a Serve web handler already uses this port")
    );
    ensure!(
        exact || tcp.is_none(),
        PortOccupied("a Serve listener already uses this port")
    );
    if let Some(foreground) = serve_map(cfg, "Foreground")? {
        for config in foreground.values() {
            has_serve_listener(config, host_port, port, target, false)?;
        }
    }
    Ok(exact)
}

// Work on a complete JSON snapshot to retain unrelated and future Serve settings.
// Apply only with the original ETag; do not retry or overwrite concurrent changes.
fn configure_free_port(mut value: Value, host_port: &str, port: u16, target: &str) -> Value {
    if value.is_null() {
        value = json!({});
    }
    value["TCP"][port.to_string()] = json!({"HTTPS":true});
    value["Web"][host_port] = json!({"Handlers":{"/":{"Proxy":target}}});
    value
}

pub async fn phone_setup(config: Result<Config>) -> Result<()> {
    let result = match config {
        Ok(config) => phone(&config, false, true, None).await,
        Err(error) => Err(error),
    };
    if let Err(err) = &result {
        eprintln!("Phone setup did not complete: {err:#}");
        if io::stdin().is_terminal() {
            wait_to_close()?;
        }
    }
    result
}

fn wait_to_close() -> Result<()> {
    print!("Press Enter to close. ");
    io::stdout().flush()?;
    io::stdin().read_line(&mut String::new())?;
    Ok(())
}

const AUTO_PORTS: [u16; 3] = [443, 8443, 10000];

pub async fn tailscale_status(local: &LocalApi) -> Result<Status> {
    match local.status().await {
        Ok(status) => Ok(status),
        Err(err) => {
            if !local.0.exists()
                && !env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|dir| {
                    ["tailscale", "tailscaled"]
                        .iter()
                        .any(|name| dir.join(name).is_file())
                })
            {
                return Err(TS_INSTALL.into());
            }
            Err(err.context(TS_LOCAL))
        }
    }
}

pub fn tailscale_host(status: &Status) -> Result<String> {
    ensure!(status.backend_state == "Running", TS_LOGIN);
    let node = status.local.as_ref().context(TS_LOGIN)?;
    let host = node.dns_name.trim_end_matches('.').to_ascii_lowercase();
    ensure!(
        host.ends_with(".ts.net")
            && host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            }),
        TS_HTTPS
    );
    Ok(host)
}

pub fn check_https(status: &Status, host: &str) -> Result<()> {
    ensure!(
        status.cert_domains.as_ref().is_some_and(|domains| domains
            .iter()
            .any(|domain| { domain.trim_end_matches('.').eq_ignore_ascii_case(host) })),
        TS_HTTPS
    );
    Ok(())
}

fn backend_target(backend: &Path) -> Result<String> {
    Ok(format!("unix:{}", backend.to_str().context(STATE)?))
}

pub(crate) fn https_url(host: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{host}")
    } else {
        format!("https://{host}:{port}")
    }
}

fn candidate_ports(port: Option<u16>) -> Vec<u16> {
    port.map_or_else(|| AUTO_PORTS.to_vec(), |port| vec![port])
}

fn guard_funnel(cfg: &Value, port: Option<u16>, target: &str) -> Result<()> {
    ensure!(cfg.is_object() || cfg.is_null(), TS_CONFIG);
    let web = serve_map(cfg, "Web")?;
    serve_map(cfg, "TCP")?;
    if let Some(funnels) = serve_map(cfg, "AllowFunnel")? {
        for (key, enabled) in funnels {
            if enabled != &json!(false) {
                let matches_explicit = port.is_some_and(|port| listener_port(key) == Some(port));
                let points_to_gateway =
                    web.and_then(|web| web.get(key)).and_then(root_proxy) == Some(target);
                ensure!(!(matches_explicit || points_to_gateway), TS_FUNNEL);
            }
        }
    }
    if let Some(foreground) = serve_map(cfg, "Foreground")? {
        for config in foreground.values() {
            guard_funnel(config, port, target)?;
        }
    }
    Ok(())
}

// A different default state directory can be recognized even after the old
// gateway has removed its socket. Arbitrary state overrides have no such marker.
fn is_default_beardr_target(target: &str) -> bool {
    let Some(path) = target.strip_prefix("unix:").map(Path::new) else {
        return false;
    };
    path.is_absolute()
        && path.file_name().is_some_and(|name| name == "http.sock")
        && path
            .parent()
            .and_then(Path::file_name)
            .and_then(|dir| dir.to_str())
            .and_then(|dir| dir.strip_prefix(".beardr-"))
            .is_some_and(|hash| {
                hash.len() == 12 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
}

fn scan_ports(
    cfg: &Value,
    host: &str,
    explicit: Option<u16>,
    target: &str,
) -> Result<(Option<u16>, Option<u16>)> {
    guard_funnel(cfg, explicit, target)?;
    let web = serve_map(cfg, "Web")?;
    let (mut free, mut stale) = (None, None);
    for port in candidate_ports(explicit) {
        let host_port = format!("{host}:{port}");
        match has_serve_listener(cfg, &host_port, port, target, true) {
            Ok(true) => return Ok((Some(port), None)),
            Ok(false) => {
                free.get_or_insert(port);
            }
            Err(err) if err.is::<PortOccupied>() => {
                if let Some(previous) = web
                    .and_then(|web| web.get(&host_port))
                    .and_then(root_proxy)
                    .filter(|path| *path != target && is_default_beardr_target(path))
                {
                    stale.get_or_insert((port, previous));
                } else if explicit.is_some() {
                    return Err(err.context(TS_PORT));
                }
            }
            Err(err) => return Err(err),
        }
    }
    if let Some((port, previous)) = stale {
        return Err(anyhow::anyhow!("Serve port {port} points to {previous:?}, not the current gateway socket {target:?}. No settings changed. If this is an older beardr setup, stop that gateway and review or remove its old Serve handler manually before rerunning Phone setup. To keep the existing handler, set BEARDR_HTTPS_PORT to an unused port instead").context(TS_PORT));
    }
    Ok((None, free))
}

pub(crate) fn plan_serve(
    cfg: Value,
    host: &str,
    explicit: Option<u16>,
    target: &str,
) -> Result<(u16, Option<Value>)> {
    let (existing, free) = scan_ports(&cfg, host, explicit, target)?;
    if let Some(port) = existing {
        return Ok((port, None));
    }
    let port = free.context(TS_PORT)?;
    let update = configure_free_port(cfg, &format!("{host}:{port}"), port, target);
    Ok((port, Some(update)))
}

fn has_current_https_route(cfg: &Value, target: &str) -> Result<bool> {
    ensure!(cfg.is_null() || cfg.is_object(), TS_CONFIG);
    let tcp = serve_map(cfg, "TCP")?;
    let funnels = serve_map(cfg, "AllowFunnel")?;
    if serve_map(cfg, "Web")?.is_some_and(|web| {
        web.iter().any(|(key, handler)| {
            root_proxy(handler) == Some(target)
                && listener_port(key).is_some_and(|port| {
                    tcp.and_then(|tcp| tcp.get(&port.to_string())) == Some(&json!({"HTTPS":true}))
                })
                && !funnels
                    .and_then(|map| map.get(key))
                    .is_some_and(|enabled| enabled != &json!(false))
        })
    }) {
        return Ok(true);
    }
    if let Some(foreground) = serve_map(cfg, "Foreground")? {
        for config in foreground.values() {
            if has_current_https_route(config, target)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) async fn should_auto_open(
    serve: &ServeAddressConfig,
    backend: &Path,
    cli: Result<Option<crate::serve_cli::Cli>>,
) -> Result<bool> {
    match cli {
        // A failed CLI lookup is not proof that Phone setup is needed.
        Ok(Some(cli)) => {
            return Ok(matches!(
                cli.configured(backend.parent().context(STATE)?, serve.port)
                    .await,
                Ok(None)
            ))
        }
        Err(_) => return Ok(false),
        Ok(None) => {}
    }
    let target = backend_target(backend)?;
    // A configured route can still be recognized without status or certificates.
    // Otherwise open the wizard once so it can explain why setup is incomplete.
    let result =
        tokio::time::timeout(ADDRESS_LOOKUP_TIMEOUT, read_serve_config(&serve.local)).await;
    let Ok(Ok((_, cfg))) = result else {
        return Ok(true);
    };
    Ok(!has_current_https_route(&cfg, &target).unwrap_or(false))
}

async fn read_serve_config(local: &LocalApi) -> Result<(HeaderMap, Value)> {
    let (status, headers, bytes) = local
        .call(SERVE_CONFIG_PATH, None)
        .await
        .context(TS_CONFIG)?;
    ensure!(status.is_success(), TS_CONFIG);
    let previous: Value = serde_json::from_slice(&bytes).context(TS_CONFIG)?;
    ensure!(previous.is_null() || previous.is_object(), TS_CONFIG);
    Ok((headers, previous))
}

// A subpath on the same origin could serve a different application, read the
// one-use fragment, or receive cookies. Require a dedicated root handler on
// each HTTPS port, from one consistent snapshot of Serve's configuration.
pub(crate) async fn page_origins(
    local: &LocalApi,
    state: &Path,
    terminal: &str,
    page: &str,
) -> bool {
    let Ok((_, config)) = read_serve_config(local).await else {
        return false;
    };
    [(terminal, "http.sock"), (page, "pages.sock")]
        .into_iter()
        .all(|(authority, socket)| {
            let Ok(parsed) = authority.parse::<axum::http::uri::Authority>() else {
                return false;
            };
            let port = parsed.port_u16().unwrap_or(443);
            let key = format!("{}:{port}", parsed.host());
            let Ok(target) = backend_target(&state.join(socket)) else {
                return false;
            };
            has_serve_listener(&config, &key, port, &target, true).unwrap_or(false)
                && config["Web"][&key]["Handlers"] == json!({"/":{"Proxy":target}})
        })
}

pub async fn app_origin(local: &LocalApi, backend: &Path, authority: &str) -> bool {
    let Ok(parsed) = authority.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let port = parsed.port_u16().unwrap_or(443);
    let host_port = format!("{}:{port}", parsed.host());
    let Ok(target) = backend_target(backend) else {
        return false;
    };
    let Ok((_, config)) = read_serve_config(local).await else {
        return false;
    };
    has_serve_listener(&config, &host_port, port, &target, true).unwrap_or(false)
}

pub async fn configured_url(
    serve: &ServeAddressConfig,
    backend: &Path,
    host: &str,
) -> Result<Option<String>> {
    let (_, previous) = read_serve_config(&serve.local).await?;
    Ok(
        scan_ports(&previous, host, serve.port, &backend_target(backend)?)?
            .0
            .map(|port| https_url(host, port)),
    )
}

pub async fn lookup_listener(serve: &ServeAddressConfig, backend: &Path) -> Result<Option<String>> {
    if let Some(cli) = crate::serve_cli::Cli::select_for_setup(serve, backend.parent())? {
        // Bound the CLI status/Serve lookup separately from the Unix deadline.
        return cli
            .configured(backend.parent().context(STATE)?, serve.port)
            .await;
    }
    tokio::time::timeout(ADDRESS_LOOKUP_TIMEOUT, async {
        let host = tailscale_host(&tailscale_status(&serve.local).await?)?;
        configured_url(serve, backend, &host).await
    })
    .await
    .context("timed out looking up Tailscale Serve")?
}

pub async fn check_serve_write(local: &LocalApi) -> Result<()> {
    // check-prefs requires LocalAPI write permission, but does not change prefs or Serve.
    let (status, _, body) = local
        .call("/localapi/v0/check-prefs", Some((b"{}".to_vec(), None)))
        .await
        .context(TS_WRITE)?;
    let check: Value = serde_json::from_slice(&body).context(TS_WRITE)?;
    ensure!(
        status.is_success() && check.is_object() && check.get("Error").is_none(),
        TS_WRITE
    );
    Ok(())
}

async fn apply_serve(local: &LocalApi, config: &Value, etag: &str) -> Result<()> {
    let (status, _, _) = local
        .call(
            SERVE_CONFIG_PATH,
            Some((serde_json::to_vec(config)?, Some(etag))),
        )
        .await
        .context(TS_APPLY)?;
    match status.as_u16() {
        200..=299 => Ok(()),
        401 | 403 => Err(TS_WRITE.into()),
        412 => Err(TS_CHANGED.into()),
        _ => Err(TS_APPLY.into()),
    }
}

fn check_phone_gateway_build(config: &Config, running: &str, current: &str) -> Result<()> {
    if running == current {
        return Ok(());
    }
    let (stop, start) = if config.plugin_state_dir.is_some() {
        (
            format!("herdr plugin action invoke stop --plugin {PLUGIN}"),
            format!("herdr plugin action invoke start --plugin {PLUGIN}"),
        )
    } else {
        let binary = config.executable.as_ref().map_or_else(
            || "beardr-gateway".to_string(),
            |path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''")),
        );
        (format!("{binary} stop"), format!("{binary} start"))
    };
    Err(BUILD.with_fix("The running gateway uses a different or unknown build.")).with_context(
        || format!("Restart the gateway: run `{stop}`, wait for it to stop, then run `{start}`."),
    )
}

async fn start_phone_gateway(config: &Config) -> Result<()> {
    let failed = || {
        GATEWAY.with_fix("The gateway could not be started or did not answer after startup. Check gateway.log and the herdr socket, then retry.")
    };
    start(config).await.with_context(failed)?;
    let status = ask(config, "status").await.with_context(failed)?;
    let (running, _) = running_status(&status).with_context(failed)?;
    check_phone_gateway_build(config, running, &fingerprint().await.context(BUILD)?)
}

pub struct PhoneEndpoint {
    host: String,
    port: u16,
    ips: Vec<IpAddr>,
}

pub struct ServePlan {
    pub endpoint: PhoneEndpoint,
    pub update: Option<(Value, String)>,
}

impl PhoneEndpoint {
    pub(crate) fn from_status(host: String, port: u16, status: &Status) -> Self {
        Self {
            host,
            port,
            ips: status
                .local
                .as_ref()
                .and_then(|node| node.ips.clone())
                .unwrap_or_default(),
        }
    }

    fn url(&self) -> String {
        https_url(&self.host, self.port)
    }

    fn check_ips(&self, via_cli: bool) -> Result<()> {
        let fix = if via_cli {
            "The Tailscale CLI did not report any address for this node. Check that Tailscale is connected, then retry."
        } else {
            "LocalAPI did not report any address for this node. Check that Tailscale is connected, then retry."
        };
        ensure!(!self.ips.is_empty(), TS_VERIFY.with_fix(fix));
        Ok(())
    }

    fn client(&self, builder: reqwest::ClientBuilder, via_cli: bool) -> Result<reqwest::Client> {
        self.check_ips(via_cli)?;
        let addresses: Vec<_> = self
            .ips
            .iter()
            .map(|ip| SocketAddr::new(*ip, self.port))
            .collect();
        builder
            .resolve_to_addrs(&self.host, &addresses)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(18))
            .timeout(Duration::from_secs(20))
            .build()
            .context(TS_VERIFY)
    }
}

pub async fn serve_plan(
    serve: &ServeAddressConfig,
    backend: &Path,
    status: &Status,
    host: String,
) -> Result<ServePlan> {
    let (headers, previous) = read_serve_config(&serve.local).await?;
    let target = backend_target(backend)?;
    let (port, update) = plan_serve(previous, &host, serve.port, &target)?;
    let update = update
        .map(|value| {
            let etag = headers
                .get("etag")
                .and_then(|etag| etag.to_str().ok())
                .filter(|etag| !etag.trim().is_empty())
                .context(TS_CONFIG)?;
            Ok::<_, anyhow::Error>((value, etag.to_owned()))
        })
        .transpose()?;
    Ok(ServePlan {
        endpoint: PhoneEndpoint::from_status(host, port, status),
        update,
    })
}

pub async fn verify_phone_url(endpoint: &PhoneEndpoint, dist: &Path, control: &Path) -> Result<()> {
    verify_phone_url_with_client(endpoint, dist, control, reqwest::Client::builder(), 3).await
}

async fn verify_phone_url_with_client(
    endpoint: &PhoneEndpoint,
    dist: &Path,
    control: &Path,
    builder: reqwest::ClientBuilder,
    attempts: usize,
) -> Result<()> {
    let client = endpoint.client(builder, false)?;
    verify_https(
        &client,
        &endpoint.url(),
        dist,
        control,
        attempts,
        crate::auth::PathKind::Tailscale,
    )
    .await
}

pub async fn verify_proxy_url(origin: &str, dist: &Path, control: &Path) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(18))
        .timeout(Duration::from_secs(20))
        .build()
        .context(PROXY_VERIFY)?;
    verify_https(
        &client,
        origin,
        dist,
        control,
        3,
        crate::auth::PathKind::Proxy,
    )
    .await
}

pub(crate) async fn verify_serve_cli_url(
    endpoint: &PhoneEndpoint,
    dist: &Path,
    control: &Path,
) -> Result<()> {
    let client = endpoint.client(reqwest::Client::builder(), true)?;
    verify_https(
        &client,
        &endpoint.url(),
        dist,
        control,
        3,
        crate::auth::PathKind::ServeCli,
    )
    .await
}

async fn verify_https(
    client: &reqwest::Client,
    origin: &str,
    dist: &Path,
    control: &Path,
    attempts: usize,
    path: crate::auth::PathKind,
) -> Result<()> {
    use crate::auth::PathKind;
    use sha2::{Digest, Sha256};

    let index = tokio::fs::read(dist.join("index.html"))
        .await
        .context(FRONTEND)?;
    let expected_id = hex::encode(Sha256::digest(&index));
    let url = format!("{origin}/api/build");
    let issue = if path == PathKind::Proxy {
        PROXY_VERIFY
    } else {
        TS_VERIFY
    };
    let command = match path {
        PathKind::Proxy => "proxy-probe".into(),
        PathKind::ServeCli => format!("serve-cli-probe {origin}"),
        _ => "probe".into(),
    };
    for attempt in 0..attempts {
        let challenge = crate::ask_at(control, &command).await.context(GATEWAY)?;
        let (key, expected_nonce) = challenge.split_once(' ').filter(|(key, nonce)| {
            [*key, *nonce].into_iter().all(|part| part.len() == 32 && part.bytes().all(|byte| byte.is_ascii_hexdigit())) && key != nonce
        }).context(issue.with_fix("The gateway did not issue an HTTPS probe. Check for concurrent setup attempts or restart the gateway with this build."))?;
        match request_probe_with_path(client, &url, key, &expected_id, expected_nonce, path).await {
            Ok(()) => return Ok(()),
            Err(error) if error.is::<RetryProbe>() && attempt + 1 < attempts => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(error) => return Err(error),
        }
    }
    Err(issue.into())
}

#[derive(Debug)]
struct RetryProbe;

impl std::fmt::Display for RetryProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the HTTPS request did not complete")
    }
}

impl std::error::Error for RetryProbe {}

async fn request_probe_with_path(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    id: &str,
    nonce: &str,
    path: crate::auth::PathKind,
) -> Result<()> {
    let proxy = path == crate::auth::PathKind::Proxy;
    let issue = if proxy { PROXY_VERIFY } else { TS_VERIFY };
    let timeout = || {
        if proxy {
            return issue;
        }
        TS_VERIFY.with_fix("The HTTPS request timed out. First certificate issuance can take longer; wait and retry, and check Tailscale connectivity and policy. In userspace-networking mode, the host may not be able to reach its own Tailscale IP.")
    };
    let mut response = client.get(url).query(&[("probe", key)]).send().await.map_err(|error| {
        let issue = if proxy { issue } else if error.is_timeout() { timeout() } else {
            TS_VERIFY.with_fix("Could not connect with a valid HTTPS certificate. Check the local Tailscale listener, access policy and certificate status; first issuance can take time. In userspace-networking mode, the host may not be able to reach its own Tailscale IP.")
        };
        anyhow::Error::new(error.without_url()).context(RetryProbe).context(issue)
    })?;
    let status = response.status();
    let status_error = || anyhow::anyhow!("HTTPS responded with {status}");
    if status.is_server_error() {
        return Err(status_error().context(RetryProbe).context(if proxy {
            issue
        } else {
            TS_VERIFY.with_fix(
                "Serve could not reach the gateway. Check the route target and gateway.log.",
            )
        }));
    }
    if !status.is_success() {
        let issue = if proxy {
            issue
        } else if path == crate::auth::PathKind::ServeCli {
            TS_VERIFY.with_fix("Check that Serve maps this MagicDNS HTTPS origin to the saved 127.0.0.1 backend, without Funnel.")
        } else if matches!(status.as_u16(), 401 | 403) {
            TS_VERIFY.with_fix("The HTTPS request was refused. Check the tailnet access policy and Serve's forwarded identity.")
        } else {
            TS_VERIFY.with_fix("The HTTPS route did not return a build probe. Check that Serve points to this gateway's Unix socket.")
        };
        return Err(status_error().context(issue));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        anyhow::Error::new(error.without_url())
            .context(RetryProbe)
            .context(timeout())
    })? {
        ensure!(body.len().saturating_add(chunk.len()) <= 1024, issue);
        body.extend_from_slice(&chunk);
    }
    let result: Value = serde_json::from_slice(&body).context(issue)?;
    ensure!(result["id"].as_str() == Some(id) && result["nonce"].as_str() == Some(nonce),
        issue.with_fix("The response did not prove it came from this gateway instance and frontend build. Check the upstream target and restart the matching gateway build."));
    Ok(())
}

async fn configured_address_line(serve: &ServeAddressConfig, backend: &Path) -> Option<String> {
    Some(format!(
        "Phone address: {}",
        lookup_listener(serve, backend).await.ok()??
    ))
}

#[derive(Clone, Copy)]
pub enum PhonePath {
    Tailscale,
    Proxy,
    Lan,
}

pub async fn phone(
    config: &Config,
    manual_code: bool,
    setup_pane: bool,
    path: Option<PhonePath>,
) -> Result<()> {
    if !phone_interactive() {
        report_noninteractive_phone();
        return Ok(());
    }
    let mut input = io::stdin().lock();
    let mut output = io::stdout();
    let configured_proxy = if matches!(path, Some(PhonePath::Tailscale | PhonePath::Lan)) {
        None
    } else {
        match proxy::load(&config.state) {
            Ok(setup) => setup,
            Err(error) if matches!(path, Some(PhonePath::Proxy)) => return Err(error),
            Err(error) => {
                writeln!(
                    output,
                    "Warning: ignoring invalid proxy settings: {error:#}"
                )?;
                None
            }
        }
    };
    let configured_lan = if path.is_none() {
        crate::lan::status_at(&config.control())
            .await
            .is_ok_and(|status| status.endpoint().is_some())
    } else {
        false
    };
    let path = match path {
        Some(path) => path,
        None if setup_pane || configured_proxy.is_some() || configured_lan => {
            let tailscale = lookup_listener(&config.serve, &config.backend())
                .await
                .ok()
                .flatten();
            match (tailscale, &configured_proxy, configured_lan, setup_pane) {
                (None, Some(_), false, false) => PhonePath::Proxy,
                (None, None, true, false) => PhonePath::Lan,
                _ => {
                    let answer = prompt(
                        &mut input,
                        &mut output,
                        "Connection path: 1) Tailscale Serve  2) Same LAN (app only)  3) Custom domain (advanced)  [1/2/3, Enter cancels]: ",
                    )?;
                    match answer.trim() {
                        "1" => PhonePath::Tailscale,
                        "2" => PhonePath::Lan,
                        "3" => PhonePath::Proxy,
                        "" => return Ok(()),
                        _ => bail!("select 1, 2 or 3"),
                    }
                }
            }
        }
        None => PhonePath::Tailscale,
    };
    if matches!(path, PhonePath::Proxy) {
        return phone_proxy(
            config,
            manual_code,
            setup_pane,
            configured_proxy,
            &mut input,
            &mut output,
        )
        .await;
    }
    if matches!(path, PhonePath::Lan) {
        return phone_lan(config, manual_code, setup_pane, &mut input, &mut output).await;
    }
    phone_with_io(
        config,
        manual_code,
        setup_pane,
        &mut input,
        &mut output,
        start_phone_gateway,
        verify_phone_url,
    )
    .await
}

fn prompt(input: &mut impl BufRead, output: &mut impl Write, message: &str) -> Result<String> {
    write!(output, "{message}")?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(answer)
}

async fn phone_with_io(
    config: &Config,
    manual_code: bool,
    setup_pane: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
    start_gateway: impl AsyncFnOnce(&Config) -> Result<()>,
    verify: impl AsyncFnOnce(&PhoneEndpoint, &Path, &Path) -> Result<()>,
) -> Result<()> {
    if let Ok(status) = ask(config, "status").await {
        if let Some((running, _)) = running_status(&status) {
            check_phone_gateway_build(config, running, &fingerprint().await.context(BUILD)?)?;
        }
    }
    let serve = &config.serve;
    if let Some(cli) = crate::serve_cli::Cli::select_for_setup(serve, Some(&config.state))? {
        let plan = cli.plan(&config.state, serve.port).await?;
        ensure!(config.dist.join("index.html").is_file(), FRONTEND);
        plan.endpoint.check_ips(true)?;
        if !confirm_serve_cli(&plan, setup_pane, input, output)? {
            return Ok(());
        }
        start_gateway(config).await?;
        let answer = ask(
            config,
            &format!("serve-cli-enable {}", plan.setup.payload()?),
        )
        .await?;
        ensure!(answer == "ok", "Serve CLI listener did not start: {answer}");
        if let Err(error) = cli.apply(&plan).await {
            writeln!(
                output,
                "Serve CLI setup did not complete. Review `tailscale serve status` before retrying; beardr will not reset any mapping."
            )?;
            return Err(error);
        }
        writeln!(
            output,
            "Checking the HTTPS route. First certificate issuance can take up to a minute."
        )?;
        output.flush()?;
        verify_serve_cli_url(&plan.endpoint, &config.dist, &config.control()).await?;
        let url = &plan.setup.origin;
        writeln!(
            output,
            "\nOpen {url} on a device connected to Tailscale. All devices must pair; owner auto-auth does not apply."
        )?;
        return show_pairing(
            config,
            manual_code,
            setup_pane,
            input,
            output,
            url,
            "serve-cli-",
        )
        .await;
    }
    let status = tailscale_status(&serve.local).await?;
    let host = tailscale_host(&status)?;
    check_https(&status, &host)?;
    let backend = config.backend();
    let plan = serve_plan(serve, &backend, &status, host).await?;
    let url = plan.endpoint.url();
    ensure!(config.dist.join("index.html").is_file(), FRONTEND);
    plan.endpoint.check_ips(false)?;
    let changed = if let Some((new, etag)) = plan.update {
        check_serve_write(&serve.local).await?;
        let target = backend_target(&backend)?;
        writeln!(
            output,
            "Add a tailnet-only HTTPS listener at {url} for beardr ({target})?"
        )?;
        let answer = prompt(
            input,
            output,
            "Existing listeners will not be changed. Type yes to confirm: ",
        )?;
        if answer.trim() != "yes" {
            writeln!(output, "No Serve settings changed.")?;
            if setup_pane {
                prompt(input, output, "Press Enter to close. ")?;
            }
            return Ok(());
        }
        start_gateway(config).await?;
        apply_serve(&serve.local, &new, &etag).await?;
        true
    } else {
        start_gateway(config).await?;
        false
    };
    writeln!(
        output,
        "Checking the HTTPS route. First certificate issuance can take up to a minute."
    )?;
    output.flush()?;
    if let Err(err) = verify(&plan.endpoint, &config.dist, &config.control()).await {
        if changed {
            writeln!(
                output,
                "The new Serve listener is still configured at {url}. To remove only this listener, review `tailscale serve status` and use `tailscale serve --https={} off` for that port. Do not reset other listeners.",
                plan.endpoint.port
            )?;
        }
        return Err(err);
    }
    writeln!(
        output,
        "\nOpen {url} on a device connected to Tailscale. New devices need to pair unless you explicitly enabled Tailscale owner auto-auth."
    )?;
    show_pairing(config, manual_code, setup_pane, input, output, &url, "").await
}

pub(crate) fn confirm_serve_cli(
    plan: &crate::serve_cli::Plan,
    setup_pane: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool> {
    writeln!(
        output,
        "{}; CLI: {:?}",
        crate::serve_cli::MODE,
        plan.cli_path
    )?;
    writeln!(output, "Local programs can connect to the TCP backend too. Beardr requires pairing or a device credential and does not use forwarded identity.")?;
    writeln!(output, "Warning: {}", crate::serve_cli::RISK)?;
    writeln!(
        output,
        "Before stopping beardr, verify this is its Serve route and turn it off with `tailscale serve --https={} off`.",
        plan.setup.https_port()?
    )?;
    let url = &plan.setup.origin;
    let target = plan.setup.target();
    if plan.update.is_none() {
        writeln!(
            output,
            "Reusing the tailnet-only HTTPS listener at {url} for beardr ({target})."
        )?;
        return Ok(true);
    }
    writeln!(
        output,
        "Add a tailnet-only HTTPS listener at {url} for beardr ({target})?"
    )?;
    let answer = prompt(
        input,
        output,
        "Existing listeners will not be changed. Type yes to confirm: ",
    )?;
    if answer.trim() != "yes" {
        writeln!(output, "No Serve settings changed.")?;
        if setup_pane {
            prompt(input, output, "Press Enter to close. ")?;
        }
        return Ok(false);
    }
    Ok(true)
}

async fn phone_lan(
    config: &Config,
    manual_code: bool,
    setup_pane: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    use crate::lan::{self, Status};
    let running = ask(config, "status")
        .await
        .is_ok_and(|status| is_running(&status));
    let status = if running {
        lan::status_at(&config.control()).await?
    } else if setup_pane && lan::may_restore(&config.state) {
        start_phone_gateway(config).await?;
        lan::status_at(&config.control()).await?
    } else {
        Status::Off(lan::OffReason::GatewayStarted)
    };
    writeln!(output, "LAN: {status}")?;
    let endpoint = match status {
        Status::On(endpoint) | Status::Restored(endpoint) => endpoint,
        Status::Off(_) if !setup_pane => {
            bail!("Open beardr: Phone setup in herdr on your PC and select Same LAN (app only).")
        }
        Status::Off(_) => {
            let addresses = lan::addresses().context(crate::diagnostic::LAN_NETWORK)?;
            ensure!(!addresses.is_empty(), crate::diagnostic::LAN_ADDRESS);
            let choices = addresses
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(output, "Detected private IPv4 addresses: {choices}")?;
            let answer = prompt(
                input,
                output,
                "Choose a private IPv4 address (Enter cancels): ",
            )?;
            if answer.trim().is_empty() {
                return Ok(());
            }
            let address = lan::private_address(answer.trim(), lan::DEFAULT_PORT)?;
            ensure!(
                addresses.contains(address.ip()),
                "choose one of the detected private IPv4 addresses"
            );
            if !lan::confirm(address, input, output)? {
                writeln!(output, "LAN settings were not changed.")?;
                prompt(input, output, "Press Enter to close. ")?;
                return Ok(());
            }
            start_phone_gateway(config).await?;
            lan::enable(config, address).await?
        }
    };
    start_phone_gateway(config).await?;
    writeln!(output, "Warning: {}", lan::RISK)?;
    endpoint.probe().await?;
    let origin = endpoint.origin();
    writeln!(
        output,
        "\nPhone address: {origin}\nTLS SPKI SHA-256 fingerprint: {}",
        endpoint.spki
    )?;
    let scope = format!("{origin} {}", endpoint.spki);
    if manual_code {
        return print_manual_code(config, output, &scope, "lan-").await;
    }
    let secret = ask(config, &format!("lan-qr {scope}")).await?;
    ensure!(
        crate::auth::qr_secret_well_formed(&secret),
        "gateway did not provide a LAN QR secret"
    );
    let shown = async {
        write_pairing_qr(output, endpoint.qr(&secret))?;
        writeln!(
            output,
            "Scan with the beardr app within 10 minutes. The QR code can only be used once."
        )?;
        if setup_pane {
            offer_manual_code(config, input, output, &scope, "lan-").await?;
        } else {
            writeln!(
                output,
                "For manual entry, run beardr-gateway phone --path lan --code."
            )?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if setup_pane || shown.is_err() {
        let revoke = ask(config, &format!("qr-revoke {secret}")).await;
        shown?;
        ensure!(revoke? == "ok", "could not revoke the unused LAN QR secret");
    } else {
        shown?;
    }
    Ok(())
}

async fn phone_proxy(
    config: &Config,
    manual_code: bool,
    setup_pane: bool,
    configured: Option<proxy::Setup>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    ensure!(config.dist.join("index.html").is_file(), FRONTEND);
    let setup = match configured {
        Some(setup) => setup,
        None if !setup_pane => bail!(
            "No proxy path is configured. Open beardr: Phone setup in herdr on your PC and select Custom domain (advanced)."
        ),
        None => {
            writeln!(output, "Warning: {}", proxy::RISKS)?;
            let value = prompt(input, output, "Public HTTPS origin (Enter cancels): ")?;
            if value.trim().is_empty() {
                return Ok(());
            }
            let setup = proxy::Setup::unix(proxy::Endpoint::parse(value.trim())?.origin);
            writeln!(
                output,
                "Phone setup uses the gateway's user for the Unix socket. If the proxy runs as another user, cancel and run `beardr-gateway proxy enable {} --proxy-user <name|uid>` instead.",
                setup.origin
            )?;
            if !proxy::confirm(&config.state, &setup, input, output)? {
                writeln!(output, "Proxy settings were not changed.")?;
                prompt(input, output, "Press Enter to close. ")?;
                return Ok(());
            }
            start_phone_gateway(config).await?;
            proxy::enable(config, &setup).await?;
            setup
        }
    };
    start_phone_gateway(config).await?;
    ensure!(
        proxy::status(config).await?.as_ref() == Some(&setup),
        PROXY_LISTENER
    );
    writeln!(
        output,
        "Point your HTTPS reverse proxy at {} and preserve the public Host, request path and query. WebSocket upgrades must pass through.",
        setup.target(&config.state)?
    )?;
    if let Some(message) = setup.access_warning(&config.state)? {
        writeln!(output, "Warning: {message}")?;
    }
    if setup.uses_tcp() {
        writeln!(output, "Warning: {}", proxy::TCP_RISK)?;
    }
    if setup_pane {
        setup.write_examples(&config.state, output)?;
        prompt(
            input,
            output,
            "Press Enter when the upstream is configured to check the HTTPS route. ",
        )?;
    }
    writeln!(output, "Checking the HTTPS route at {}.", setup.origin)?;
    output.flush()?;
    if let Err(error) = verify_proxy_url(&setup.origin, &config.dist, &config.control()).await {
        writeln!(
            output,
            "The proxy listener remains configured. To turn it off, run beardr-gateway proxy disable."
        )?;
        return Err(error);
    }
    writeln!(
        output,
        "\nOpen {}. Every device needs to pair. Prefer QR pairing: public requests can exhaust the shared manual-code limit.",
        setup.origin
    )?;
    show_pairing(
        config,
        manual_code,
        setup_pane,
        input,
        output,
        &setup.origin,
        "proxy-",
    )
    .await
}

async fn show_pairing(
    config: &Config,
    manual_code: bool,
    setup_pane: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
    url: &str,
    prefix: &str,
) -> Result<()> {
    if manual_code {
        return print_manual_code(config, output, url, prefix).await;
    }
    let secret = ask(config, &format!("{prefix}qr {url}")).await?;
    ensure!(
        crate::auth::qr_secret_well_formed(&secret),
        "gateway did not provide a QR secret"
    );
    let shown = async {
        write_pairing_qr(output, format!("{url}/#pair={secret}"))?;
        writeln!(
            output,
            "Scan this QR code within 10 minutes. It can only be used once."
        )?;
        if setup_pane {
            offer_manual_code(config, input, output, url, prefix).await?;
        } else {
            writeln!(
                output,
                "For manual entry, run this command again with --code."
            )?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if setup_pane || shown.is_err() {
        let revoke = ask(config, &format!("qr-revoke {secret}")).await;
        shown?;
        ensure!(
            revoke.context("could not revoke the unused QR secret")? == "ok",
            "could not revoke the unused QR secret"
        );
    } else {
        shown?;
    }
    Ok(())
}

fn write_pairing_qr(output: &mut impl Write, payload: impl AsRef<[u8]>) -> Result<()> {
    let qr = QrCode::new(payload)?;
    // Phone setup already requires a TTY. These colors are part of the symbol,
    // not decoration: keep them even under NO_COLOR and bypass the theme palette.
    for row in qr
        .render::<unicode::Dense1x2>()
        .quiet_zone(true)
        .build()
        .lines()
    {
        writeln!(output, "\x1b[0;38;2;0;0;0;48;2;255;255;255m{row}\x1b[0m")?;
    }
    Ok(())
}

async fn offer_manual_code(
    config: &Config,
    input: &mut impl BufRead,
    output: &mut impl Write,
    scope: &str,
    prefix: &str,
) -> Result<()> {
    loop {
        let answer = prompt(
            input,
            output,
            "Type code for manual entry, or press Enter to close and revoke this QR: ",
        )?;
        let answer = answer.trim();
        if answer.is_empty() {
            return Ok(());
        }
        if answer.eq_ignore_ascii_case("code") {
            print_manual_code(config, output, scope, prefix).await?;
            prompt(input, output, "Press Enter to close. ")?;
            return Ok(());
        }
        writeln!(output, "Unrecognized input. Type code or press Enter.")?;
    }
}

async fn print_manual_code(
    config: &Config,
    output: &mut impl Write,
    origin: &str,
    prefix: &str,
) -> Result<()> {
    let code = ask(config, &format!("{prefix}code {origin}")).await?;
    ensure!(
        code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()),
        "gateway did not provide a manual entry code"
    );
    writeln!(
        output,
        "Manual entry code: {code} (valid for 10 minutes; single use)\n"
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_qr_colors_every_row_without_changing_modules_or_quiet_zone() {
        let payload = "https://pair.example.invalid/#pair=fixture";
        let qr = QrCode::new(payload).unwrap();
        let plain = qr.render::<unicode::Dense1x2>().build();
        let mut output = Vec::new();
        write_pairing_qr(&mut output, payload).unwrap();
        let colored = String::from_utf8(output).unwrap();
        let rows: Vec<_> = colored
            .split_terminator('\n')
            .map(|row| {
                row.strip_prefix("\x1b[0;38;2;0;0;0;48;2;255;255;255m")
                    .unwrap()
                    .strip_suffix("\x1b[0m")
                    .unwrap()
            })
            .collect();
        assert_eq!(rows.join("\n"), plain);
        assert!(colored.ends_with("\x1b[0m\n"));
        assert_eq!(rows.len(), (qr.width() + 8).div_ceil(2));
        for row in &rows {
            assert_eq!(row.chars().count(), qr.width() + 8);
            assert!(row.starts_with("    ") && row.ends_with("    "));
        }
        for row in rows.iter().take(2).chain(rows.iter().rev().take(2)) {
            assert!(row.chars().all(|cell| cell == ' '));
        }
    }

    #[test]
    fn bundled_gateway_uses_assets_from_its_own_installation() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::write(root.join("herdr-plugin.toml"), "").unwrap();
        let bundle = root.join("target/beardr-install/bundle.example");
        let binary = bundle.join("beardr-gateway");
        assert_eq!(installed_root(&binary).as_deref(), Some(root));
        assert_eq!(bundled_dist(&binary), Some(bundle.join("frontend/dist")));
        let direct_build = root.join("target/release/beardr-gateway");
        assert_eq!(installed_root(&direct_build).as_deref(), Some(root));
        assert_eq!(bundled_dist(&direct_build), None);
    }

    #[test]
    fn identifies_an_older_build_and_never_resolves_phone_action_on_path() {
        let hash = "ab".repeat(32);
        let status = format!("running {hash}");
        assert!(is_running(&status));
        assert!(is_running("running"));
        assert!(!is_running("running malformed"));
        assert_eq!(build_note(&status, Some(&hash)), "");
        assert!(build_note(&status, Some(&"ff".repeat(32))).contains("stop"));
        assert!(build_note("running", Some(&hash)).contains("stop"));
        assert!(build_note(&status, None).contains("could not compare"));
        let warning = "Warning: unsupported herdr version";
        assert_eq!(
            running_status(&format!("running {hash} {warning}")),
            Some((hash.as_str(), Some(warning)))
        );
        assert!(is_running(&format!("running - {warning}")));
        assert!(phone_binary(None).is_err());
        assert!(phone_binary(Some("herdr".into())).is_err());
        assert_eq!(
            phone_binary(Some("/custom/herdr".into())).unwrap(),
            PathBuf::from("/custom/herdr")
        );
    }

    #[test]
    fn auto_phone_prompt_requires_startup_with_a_target_pane() {
        let context = r#"{"invocation_source":"startup","focused_pane_id":"pane-1"}"#;
        assert!(startup_with_pane(Some(PLUGIN), Some(context)));
        assert!(!startup_with_pane(None, Some(context)));
        for context in [
            None,
            Some("not JSON"),
            Some(r#"{"invocation_source":"startup"}"#),
            Some(r#"{"invocation_source":"cli","focused_pane_id":"pane-1"}"#),
        ] {
            assert!(!startup_with_pane(Some(PLUGIN), context));
        }
    }

    #[tokio::test]
    async fn auto_phone_prompt_is_reserved_once_and_retried_only_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("phone-auto-opened");
        open_phone_once(&marker, async || false).await.unwrap();
        assert!(!marker.exists());
        open_phone_once(&marker, async || {
            assert!(marker.exists());
            open_phone_once(&marker, async || panic!("second open while reserved"))
                .await
                .unwrap();
            true
        })
        .await
        .unwrap();
        assert!(marker.exists());
        open_phone_once(&marker, async || panic!("second open after success"))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn address_queries_only_existing_gateway_https_routes() {
        use axum::{routing::get, Json, Router};
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let backend = dir.path().join("http.sock");
        let target = format!("unix:{}", backend.display());
        let listener_config = |port: u16, target: &str| {
            configure_free_port(
                Value::Null,
                &format!("pc.example.ts.net:{port}"),
                port,
                target,
            )
        };
        for (state, port, serve_config, expected) in [
            (
                "Running",
                443,
                listener_config(443, &target),
                Some("Phone address: https://pc.example.ts.net"),
            ),
            (
                "Running",
                8443,
                listener_config(8443, &target),
                Some("Phone address: https://pc.example.ts.net:8443"),
            ),
            ("Stopped", 443, listener_config(443, &target), None),
            ("Running", 443, Value::Null, None),
            ("Running", 443, listener_config(8443, &target), None),
            (
                "Running",
                443,
                listener_config(443, "unix:/other.sock"),
                None,
            ),
        ] {
            let socket = dir.path().join("local.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let serve = ServeAddressConfig {
                explicit_socket: true,
                local: LocalApi(socket.clone()),
                port: Some(port),
            };
            let routes = Router::new()
                .route(
                    "/localapi/v0/status",
                    get(move || async move {
                        Json(json!({"BackendState":state, "Self":{"DNSName":"PC.Example.ts.net."}}))
                    }),
                )
                .route(SERVE_CONFIG_PATH, get(move || async { Json(serve_config) }));
            let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
            let address = configured_address_line(&serve, &backend).await;
            server.abort();
            let _ = server.await;
            fs::remove_file(socket).unwrap();
            assert_eq!(address.as_deref(), expected, "{state} on port {port}");
        }
        let missing = ServeAddressConfig {
            explicit_socket: true,
            local: LocalApi(dir.path().join("missing.sock")),
            port: Some(443),
        };
        assert_eq!(configured_address_line(&missing, &backend).await, None);
    }

    #[tokio::test]
    async fn address_requests_share_one_deadline() {
        use axum::{routing::get, Json, Router};
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("local.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let backend = dir.path().join("http.sock");
        let target = format!("unix:{}", backend.display());
        let config = configure_free_port(Value::Null, "pc.example.ts.net:443", 443, &target);
        let second_requested = Arc::new(AtomicBool::new(false));
        let second = second_requested.clone();
        let delay = ADDRESS_LOOKUP_TIMEOUT * 2 / 3;
        let routes = Router::new()
            .route(
                "/localapi/v0/status",
                get(move || async move {
                    tokio::time::sleep(delay).await;
                    Json(json!({"BackendState":"Running", "Self":{"DNSName":"pc.example.ts.net"}}))
                }),
            )
            .route(
                SERVE_CONFIG_PATH,
                get(move || async move {
                    second.store(true, Ordering::Relaxed);
                    tokio::time::sleep(delay).await;
                    Json(config)
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let serve = ServeAddressConfig {
            explicit_socket: true,
            local: LocalApi(socket),
            port: Some(443),
        };
        assert!(lookup_listener(&serve, &backend)
            .await
            .unwrap_err()
            .to_string()
            .contains("timed out"));
        assert!(second_requested.load(Ordering::Relaxed));
        server.abort();
        let _ = server.await;
    }

    #[test]
    fn wizard_selects_first_unoccupied_port_and_reuses_its_route() {
        let host = "pc.example.ts.net";
        let target = "unix:/tmp/example/http.sock";
        let cfg = json!({"TCP":{"443":{"HTTPS":true}},"Foreground":{"temp":{"TCP":{"8443":{"HTTPS":true}}}}});
        let (port, updated) = plan_serve(cfg.clone(), host, None, target).unwrap();
        assert_eq!(port, 10000);
        let updated = updated.unwrap();
        assert_eq!(updated["TCP"]["443"], cfg["TCP"]["443"]);
        assert_eq!(updated["Foreground"], cfg["Foreground"]);
        assert_eq!(
            plan_serve(updated.clone(), host, None, target).unwrap(),
            (10000, None)
        );
        assert!(plan_serve(updated, host, Some(8443), target)
            .unwrap_err()
            .is::<Issue>());
        assert_eq!(
            plan_serve(Value::Null, host, Some(8443), target).unwrap().0,
            8443
        );
        let unsafe_route = json!({"Web":{ "pc.example.ts.net:443":{"Handlers":{"/":{"Proxy":target}}}}, "AllowFunnel":{"pc.example.ts.net:443":true}});
        assert_eq!(
            plan_serve(unsafe_route, host, None, target)
                .unwrap_err()
                .downcast_ref::<Issue>()
                .unwrap()
                .code,
            TS_FUNNEL.code
        );
    }

    #[test]
    fn wizard_distinguishes_login_and_certificate_settings() {
        let status: Status = serde_json::from_value(json!({"BackendState":"NeedsLogin"})).unwrap();
        assert_eq!(
            tailscale_host(&status)
                .unwrap_err()
                .downcast_ref::<Issue>()
                .unwrap()
                .code,
            TS_LOGIN.code
        );
        for (domains, expected) in [
            (Value::Null, false),
            (json!(["other.example.ts.net"]), false),
            (json!(["PC.example.ts.net"]), true),
        ] {
            let status: Status = serde_json::from_value(json!({"BackendState":"Running", "Self":{"DNSName":"pc.example.ts.net."}, "CertDomains":domains})).unwrap();
            let host = tailscale_host(&status).unwrap();
            assert_eq!(check_https(&status, &host).is_ok(), expected);
        }
    }

    #[tokio::test]
    async fn wizard_preflights_permissions_and_applies_only_with_etag() {
        use axum::{http::StatusCode, routing::post, Json, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let local = LocalApi(dir.path().join("local.sock"));
        let listener = UnixListener::bind(&local.0).unwrap();
        let writes = Arc::new(AtomicUsize::new(0));
        let seen = writes.clone();
        let app = Router::new()
            .route(
                "/localapi/v0/check-prefs",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert!(!headers.contains_key("if-match"));
                    assert_eq!(body, json!({}));
                    Json(json!({}))
                }),
            )
            .route(
                SERVE_CONFIG_PATH,
                post(
                    move |headers: HeaderMap, Json(body): Json<Value>| async move {
                        seen.fetch_add(1, Ordering::Relaxed);
                        assert_eq!(body, json!({"TCP":{}}));
                        match headers
                            .get("if-match")
                            .and_then(|value| value.to_str().ok())
                        {
                            Some("current") => StatusCode::OK,
                            Some("denied") => StatusCode::FORBIDDEN,
                            _ => StatusCode::PRECONDITION_FAILED,
                        }
                    },
                ),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        check_serve_write(&local).await.unwrap();
        assert_eq!(writes.load(Ordering::Relaxed), 0);
        for (etag, code) in [("old", TS_CHANGED.code), ("denied", TS_WRITE.code)] {
            let error = apply_serve(&local, &json!({"TCP":{}}), etag)
                .await
                .unwrap_err();
            assert_eq!(error.downcast_ref::<Issue>().unwrap().code, code);
        }
        apply_serve(&local, &json!({"TCP":{}}), "current")
            .await
            .unwrap();
        assert_eq!(writes.load(Ordering::Relaxed), 3);
        server.abort();
        let _ = server.await;
    }

    #[test]
    fn candidate_scan_reuses_current_route_before_reporting_stale_beardr_target() {
        let host = "host.tail.ts.net";
        let target = "unix:/tmp/.beardr-0123456789ab/http.sock";
        let stale = "unix:/tmp/.beardr-123456789abc/http.sock";
        let old_config = configure_free_port(Value::Null, &format!("{host}:443"), 443, stale);
        let current =
            configure_free_port(old_config.clone(), &format!("{host}:10000"), 10000, target);
        assert_eq!(
            plan_serve(current, host, None, target).unwrap(),
            (10000, None)
        );
        let err = plan_serve(old_config, host, None, target).unwrap_err();
        let detail = format!("{err:#}");
        assert!(
            detail.contains(stale) && detail.contains(target),
            "{detail}"
        );
    }

    #[test]
    fn candidate_scan_skips_an_unrelated_unix_service() {
        let host = "host.tail.ts.net";
        let target = "unix:/tmp/.beardr-0123456789ab/http.sock";
        // The generic socket name alone does not identify a beardr instance.
        let original = configure_free_port(
            Value::Null,
            &format!("{host}:443"),
            443,
            "unix:/tmp/other-service/http.sock",
        );
        let (port, update) = plan_serve(original.clone(), host, None, target).unwrap();
        assert_eq!(port, 8443);
        assert_eq!(
            update.unwrap()["Web"][format!("{host}:443")],
            original["Web"][format!("{host}:443")]
        );
        let explicit = plan_serve(original, host, Some(443), target).unwrap_err();
        assert!(format!("{explicit:#}").contains("a Serve web handler already uses this port"));
    }

    #[test]
    fn serve_preserves_other_routes_and_refuses_stale_routes_or_explicit_collisions() {
        let original = json!({"TCP":{"8443":{"HTTPS":true}},"Unknown":42});
        let host = "host.tail.ts.net";
        let target = "unix:/tmp/.beardr-0123456789ab/http.sock";
        let next = plan_serve(original.clone(), host, Some(443), target)
            .unwrap()
            .1
            .unwrap();
        assert_eq!(next["TCP"]["8443"], original["TCP"]["8443"]);
        assert_eq!(next["Unknown"], 42);
        assert_eq!(
            next["Web"][format!("{host}:443")]["Handlers"]["/"]["Proxy"],
            target
        );
        assert_eq!(
            plan_serve(next.clone(), host, None, target).unwrap(),
            (443, None)
        );
        let err = format!(
            "{:#}",
            plan_serve(next.clone(), host, None, "unix:/other").unwrap_err()
        );
        assert!(
            err.contains(target)
                && err.contains("unix:/other")
                && err.contains("No settings changed"),
            "{err}"
        );
        let collision = plan_serve(next, host, Some(8443), target).unwrap_err();
        assert!(collision.is::<PortOccupied>() && collision.is::<Issue>());
        let malformed = plan_serve(json!({"Web":42}), host, None, target).unwrap_err();
        assert_eq!(
            malformed.downcast_ref::<Issue>().unwrap().code,
            TS_CONFIG.code
        );
    }
}

#[cfg(test)]
#[path = "plugin_setup_tests.rs"]
mod setup_tests;
