use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    fs,
    io::{self, IsTerminal, Read, Write},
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
    private_directory, state_path, Config, PLUGIN,
};

const SERVE_CONFIG_PATH: &str = "/localapi/v0/serve-config";
const ADDRESS_LOOKUP_TIMEOUT: Duration = Duration::from_millis(1250);
const STATUS_SETUP_HINT: &str = "Open Phone setup in herdr to see the address and QR code.";
const BUILD_SETUP_HINT: &str =
    "On this PC, open the Phone setup plugin action in herdr to see the address and QR code.";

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

pub fn installed_root(executable: &Path) -> Option<PathBuf> {
    let profile = executable.parent()?;
    let target = profile.parent().filter(|path| path.ends_with("target"))?;
    let root = target.parent()?;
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

pub struct ServeAddressConfig {
    pub local: LocalApi,
    port: Option<u16>,
}

impl ServeAddressConfig {
    pub fn load(get: &impl Fn(&str) -> Option<OsString>) -> Result<Self> {
        let default_local = if cfg!(target_os = "macos") {
            "/var/run/tailscaled.socket"
        } else {
            "/run/tailscale/tailscaled.sock"
        };
        let local = LocalApi(absolute(
            get("BEARDR_TAILSCALED_SOCKET").unwrap_or_else(|| default_local.into()),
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
        Ok(Self { local, port })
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

pub fn frontend_build() -> Result<()> {
    for args in [&["ci"][..], &["run", "build"]] {
        let status = Command::new("npm")
            .args(args)
            .current_dir("frontend")
            .status()
            .context("run npm")?;
        ensure!(status.success(), "npm {} failed", args.join(" "));
    }
    Ok(())
}

fn build_address_config() -> Result<(ServeAddressConfig, PathBuf)> {
    let home = absolute(env::var_os("HOME").context("missing HOME")?, "HOME")?;
    let values = settings(Some(&plugin_env_path(&home)))?;
    let get = |key: &str| env::var_os(key).or_else(|| values.get(key).cloned().map(Into::into));
    // herdr strips runtime variables from managed builds. Use its stable plugin
    // state path as the key unless building with an explicit runtime context.
    let key = env::var_os("HERDR_PLUGIN_STATE_DIR")
        .or_else(|| env::var_os("HERDR_PLUGIN_CONFIG_DIR"))
        .or_else(|| {
            env::var_os("HERDR_SOCKET_PATH").map(|path| get("BEARDR_HERDR_SOCKET").unwrap_or(path))
        })
        .unwrap_or_else(|| default_plugin_state_dir(&home).into());
    let state = state_path(&home, &key, state_override(&get)?.as_deref())?;
    Ok((ServeAddressConfig::load(&get)?, state.join("http.sock")))
}

pub async fn report_frontend_build() {
    if let Ok((serve, backend)) = build_address_config() {
        if let Some(address) = configured_address_line(&serve, &backend).await {
            println!("{address}");
        }
    }
    println!("{BUILD_SETUP_HINT}");
    println!("{}", phone_command_hint());
}

pub async fn report_address(serve: &ServeAddressConfig, backend: &Path) {
    match configured_address_line(serve, backend).await {
        Some(address) => println!("{address}"),
        None => println!("{STATUS_SETUP_HINT}"),
    }
    println!("{}", phone_command_hint());
}

fn phone_command_hint() -> String {
    let command = match env::current_exe() {
        Ok(path) => format!("'{}'", path.to_string_lossy().replace('\'', "'\\''")),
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

pub fn launch_auto_phone_setup() {
    if !in_startup_with_pane() {
        return;
    }
    if let Ok(binary) = env::current_exe() {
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
    let (serve, backend) = build_address_config()?;
    match lookup_listener(&serve, &backend).await {
        Ok(Some(_)) => return Ok(()),
        Ok(None) => {}
        Err(err)
            if err
                .downcast_ref::<crate::diagnostic::Issue>()
                .is_some_and(|issue| {
                    matches!(
                        issue.code,
                        "tailscale_not_installed" | "tailscale_logged_out"
                    )
                }) => {}
        Err(err) => return Err(err),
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
    let mut command = Command::new(env::current_exe()?);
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

fn has_serve_listener(value: &Value, host_port: &str, port: u16, target: &str) -> Result<bool> {
    fn free_or_ours(
        cfg: &Value,
        host_port: &str,
        port: &str,
        target: &str,
        allow_exact: bool,
    ) -> Result<bool> {
        ensure!(cfg.is_object(), "unexpected Serve config");
        let tcp = cfg.pointer(&format!("/TCP/{port}"));
        let matching = cfg.pointer(&format!("/Web/{host_port}"));
        let proxy = matching
            .and_then(|web| web.pointer("/Handlers/~1/Proxy"))
            .and_then(Value::as_str);
        let exact = allow_exact && tcp == Some(&json!({"HTTPS":true})) && proxy == Some(target);
        if let Some(previous) =
            proxy.filter(|path| allow_exact && path.starts_with("unix:") && *path != target)
        {
            bail!("Serve port {port} points to {previous:?}, not the current gateway socket {target:?}. No settings changed. If this is an older beardr setup, stop that gateway and review or remove its old Serve handler manually before rerunning Phone setup. To keep the existing handler, set BEARDR_HTTPS_PORT to an unused port instead");
        }
        if let Some(web) = cfg.get("Web").filter(|v| !v.is_null()) {
            let web = web.as_object().context("unexpected Serve Web map")?;
            ensure!(
                !web.keys()
                    .any(|key| key.rsplit_once(':').is_some_and(|(_, p)| p == port)
                        && (!exact || key != host_port)),
                "a Serve web handler already uses this port"
            );
        }
        if let Some(funnel) = cfg.get("AllowFunnel").filter(|v| !v.is_null()) {
            let funnel = funnel.as_object().context("unexpected Serve Funnel map")?;
            ensure!(
                !funnel.iter().any(|(key, enabled)| enabled != &json!(false)
                    && key.rsplit_once(':').is_some_and(|(_, p)| p == port)),
                "Funnel is configured on this port"
            );
        }
        if !exact {
            ensure!(tcp.is_none(), "a Serve listener already uses this port");
        }
        Ok(exact)
    }
    if value.is_null() {
        return Ok(false);
    }
    let port = port.to_string();
    let exact = free_or_ours(value, host_port, &port, target, true)?;
    if let Some(foreground) = value.get("Foreground").filter(|v| !v.is_null()) {
        for config in foreground
            .as_object()
            .context("unexpected Serve Foreground map")?
            .values()
        {
            free_or_ours(config, host_port, &port, target, false)?;
        }
    }
    Ok(exact)
}

// Work on a complete JSON snapshot to retain unrelated and future Serve settings.
// Apply only with the original ETag; do not retry or overwrite concurrent changes.
fn configure(mut value: Value, host_port: &str, port: u16, target: &str) -> Result<Option<Value>> {
    if has_serve_listener(&value, host_port, port, target)? {
        return Ok(None);
    }
    if value.is_null() {
        value = json!({});
    }
    value["TCP"][port.to_string()] = json!({"HTTPS":true});
    value["Web"][host_port] = json!({"Handlers":{"/":{"Proxy":target}}});
    Ok(Some(value))
}

pub async fn phone_setup(config: &Config) -> Result<()> {
    let result = phone(config, false, true).await;
    if let Err(err) = &result {
        eprintln!("Phone setup did not complete: {err}");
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

fn https_url(host: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{host}")
    } else {
        format!("https://{host}:{port}")
    }
}

fn candidate_ports(port: Option<u16>) -> Vec<u16> {
    port.map_or_else(|| AUTO_PORTS.to_vec(), |port| vec![port])
}

fn guard_funnel(cfg: &Value, host: &str, port: Option<u16>, target: &str) -> Result<()> {
    if let Some(funnels) = cfg.get("AllowFunnel").filter(|v| !v.is_null()) {
        for (key, enabled) in funnels.as_object().context(TS_CONFIG)? {
            if enabled != &json!(false) {
                let matches_explicit = port.is_some_and(|port| key == &format!("{host}:{port}"));
                let points_to_gateway = cfg
                    .get("Web")
                    .and_then(|web| web.get(key))
                    .and_then(|web| web.pointer("/Handlers/~1/Proxy"))
                    .and_then(Value::as_str)
                    == Some(target);
                ensure!(!(matches_explicit || points_to_gateway), TS_FUNNEL);
            }
        }
    }
    if let Some(foreground) = cfg.get("Foreground").filter(|v| !v.is_null()) {
        for config in foreground.as_object().context(TS_CONFIG)?.values() {
            guard_funnel(config, host, port, target)?;
        }
    }
    Ok(())
}

fn existing_port(
    cfg: &Value,
    host: &str,
    explicit: Option<u16>,
    target: &str,
) -> Result<Option<u16>> {
    guard_funnel(cfg, host, explicit, target)?;
    Ok(candidate_ports(explicit).into_iter().find(|port| {
        matches!(
            has_serve_listener(cfg, &format!("{host}:{port}"), *port, target),
            Ok(true)
        )
    }))
}

fn plan_serve(
    cfg: Value,
    host: &str,
    explicit: Option<u16>,
    target: &str,
) -> Result<(u16, Option<Value>)> {
    if let Some(port) = existing_port(&cfg, host, explicit, target)? {
        return Ok((port, None));
    }
    for port in candidate_ports(explicit) {
        if let Ok(update) = configure(cfg.clone(), &format!("{host}:{port}"), port, target) {
            return Ok((port, update));
        }
    }
    Err(TS_PORT.into())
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

pub async fn configured_url(
    serve: &ServeAddressConfig,
    backend: &Path,
    host: &str,
) -> Result<Option<String>> {
    let (_, previous) = read_serve_config(&serve.local).await?;
    Ok(
        existing_port(&previous, host, serve.port, &backend_target(backend)?)?
            .map(|port| https_url(host, port)),
    )
}

async fn lookup_listener(serve: &ServeAddressConfig, backend: &Path) -> Result<Option<String>> {
    tokio::time::timeout(ADDRESS_LOOKUP_TIMEOUT, async {
        let host = tailscale_host(&tailscale_status(&serve.local).await?)?;
        configured_url(serve, backend, &host).await
    })
    .await
    .context("timed out looking up Tailscale Serve")?
}

async fn check_serve_write(local: &LocalApi) -> Result<()> {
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

async fn start_phone_gateway(config: &Config) -> Result<()> {
    start(config).await.context(GATEWAY)?;
    let status = ask(config, "status").await.context(GATEWAY)?;
    let (running, _) = running_status(&status).context(GATEWAY)?;
    ensure!(running == fingerprint().await.context(BUILD)?, BUILD);
    Ok(())
}

async fn verify_phone_url(url: &str, dist: &Path) -> Result<()> {
    use sha2::{Digest, Sha256};

    let index = tokio::fs::read(dist.join("index.html"))
        .await
        .context(FRONTEND)?;
    let expected = hex::encode(Sha256::digest(&index));
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .context(TS_VERIFY)?;
    let mut response = client
        .get(format!("{url}/api/build"))
        .send()
        .await
        .context(TS_VERIFY)?;
    ensure!(response.status().is_success(), TS_VERIFY);
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.context(TS_VERIFY)? {
        ensure!(body.len().saturating_add(chunk.len()) <= 1024, TS_VERIFY);
        body.extend_from_slice(&chunk);
    }
    let result: Value = serde_json::from_slice(&body).context(TS_VERIFY)?;
    ensure!(result["id"].as_str() == Some(&expected), TS_VERIFY);
    Ok(())
}

async fn configured_address_line(serve: &ServeAddressConfig, backend: &Path) -> Option<String> {
    Some(format!(
        "Phone address: {}",
        lookup_listener(serve, backend).await.ok()??
    ))
}

pub async fn phone(config: &Config, manual_code: bool, setup_pane: bool) -> Result<()> {
    if !phone_interactive() {
        report_noninteractive_phone();
        return Ok(());
    }
    let serve = &config.serve;
    let status = tailscale_status(&serve.local).await?;
    let host = tailscale_host(&status)?;
    check_https(&status, &host)?;
    let (headers, previous) = read_serve_config(&serve.local).await?;
    let target = backend_target(&config.backend())?;
    let (port, update) = plan_serve(previous, &host, serve.port, &target)?;
    let url = https_url(&host, port);
    ensure!(config.dist.join("index.html").is_file(), FRONTEND);
    if let Some(new) = update {
        let etag = headers
            .get("etag")
            .and_then(|etag| etag.to_str().ok())
            .filter(|etag| !etag.trim().is_empty())
            .context(TS_CONFIG)?;
        check_serve_write(&serve.local).await?;
        println!("Add a tailnet-only HTTPS listener at {url} for beardr ({target})?");
        print!("Existing listeners will not be changed. Type yes to confirm: ");
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        if input.trim() != "yes" {
            println!("No Serve settings changed.");
            return Ok(());
        }
        start_phone_gateway(config).await?;
        apply_serve(&serve.local, &new, etag).await?;
    } else {
        start_phone_gateway(config).await?;
    }
    verify_phone_url(&url, &config.dist).await?;
    println!("\nOpen {url} on a device connected to Tailscale.");
    if !manual_code {
        let secret = ask(config, "qr").await?;
        ensure!(
            crate::auth::qr_secret_well_formed(&secret),
            "gateway did not provide a QR secret"
        );
        let qr = QrCode::new(format!("{url}/#pair={secret}"))?;
        println!(
            "{}\nScan this QR code within 10 minutes. It can only be used once.",
            qr.render::<unicode::Dense1x2>().build()
        );
    }
    if setup_pane {
        print!("Need a manual entry code? Type code to issue one, or press Enter to close: ");
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        if input.trim() == "code" {
            print_manual_code(config).await?;
            wait_to_close()?;
        }
    } else if manual_code {
        print_manual_code(config).await?;
    } else {
        println!("For manual entry, run this command again with --code.");
    }
    Ok(())
}

async fn print_manual_code(config: &Config) -> Result<()> {
    let code = ask(config, "code").await?;
    ensure!(
        code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()),
        "gateway did not provide a manual entry code"
    );
    println!("Manual entry code: {code} (valid for 10 minutes; single use)\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
            configure(
                Value::Null,
                &format!("pc.example.ts.net:{port}"),
                port,
                target,
            )
            .unwrap()
            .unwrap()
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
        let config = configure(Value::Null, "pc.example.ts.net:443", 443, &target)
            .unwrap()
            .unwrap();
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
    fn serve_preserves_other_routes_and_refuses_port_collisions() {
        let original = json!({"TCP":{"8443":{"HTTPS":true}},"Unknown":42});
        let host = "host.tail.ts.net:443";
        let target = "unix:/tmp/example/http.sock";
        let next = configure(original.clone(), host, 443, target)
            .unwrap()
            .unwrap();
        assert_eq!(next["TCP"]["8443"], original["TCP"]["8443"]);
        assert_eq!(next["Unknown"], 42);
        assert_eq!(next["Web"][host]["Handlers"]["/"]["Proxy"], target);
        assert!(configure(next.clone(), host, 443, target)
            .unwrap()
            .is_none());
        let err = configure(next, host, 443, "unix:/other")
            .unwrap_err()
            .to_string();
        assert!(err.contains(target));
        assert!(err.contains("unix:/other"));
        assert!(err.contains("No settings changed"));
        assert!(err.contains("BEARDR_HTTPS_PORT"));
        for other in [
            json!({"AllowFunnel":{(host):true}}),
            json!({"Foreground":{"run":{"TCP":{"443":{"HTTPS":true}}}}}),
        ] {
            assert!(configure(other, host, 443, target).is_err());
        }
    }
}
