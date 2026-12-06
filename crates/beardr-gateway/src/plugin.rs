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
    absolute, ask, fingerprint, host::LocalApi, private_directory, state_path, Config, PLUGIN,
};

const SERVE_CONFIG_PATH: &str = "/localapi/v0/serve-config";
const ADDRESS_LOOKUP_TIMEOUT: Duration = Duration::from_millis(1250);
const STATUS_SETUP_HINT: &str = "Open Phone setup in herdr to see the address and QR code.";
const BUILD_SETUP_HINT: &str = "On this PC, open the Phone setup plugin action in herdr to see the address, QR code, and pairing code.";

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
    port: u16,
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
        let port = match get("BEARDR_HTTPS_PORT") {
            Some(value) => value
                .to_str()
                .context("invalid BEARDR_HTTPS_PORT")?
                .parse()?,
            None => 443,
        };
        ensure!(port != 0, "BEARDR_HTTPS_PORT must not be zero");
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

fn running_status(status: &str) -> Option<(&str, Option<&str>)> {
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
    if lookup_listener(&serve, &backend).await?.is_some() {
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
    if io::stdin().is_terminal() {
        if let Err(err) = &result {
            eprintln!("Phone setup did not complete: {err:#}");
        }
        print!("Press Enter to close. ");
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
    }
    result
}

struct PhoneEndpoint {
    host_port: String,
    url: String,
    target: String,
}

async fn phone_endpoint(serve: &ServeAddressConfig, backend: &Path) -> Result<PhoneEndpoint> {
    let status = serve.local.status().await?;
    ensure!(
        status.backend_state == "Running",
        "Tailscale is not running"
    );
    let node = status.local.context("no Tailscale Self node")?;
    let host = node.dns_name.trim_end_matches('.').to_ascii_lowercase();
    ensure!(
        host.ends_with(".ts.net")
            && host
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'),
        "Tailscale DNS name is unavailable"
    );
    let host_port = format!("{host}:{}", serve.port);
    let url = if serve.port == 443 {
        format!("https://{host}")
    } else {
        format!("https://{host_port}")
    };
    let target = format!(
        "unix:{}",
        backend
            .to_str()
            .context("backend socket path is not UTF-8")?
    );
    Ok(PhoneEndpoint {
        host_port,
        url,
        target,
    })
}

async fn read_serve_config(local: &LocalApi) -> Result<(HeaderMap, Value)> {
    let (status, headers, bytes) = local.call(SERVE_CONFIG_PATH, None).await?;
    ensure!(
        status.is_success(),
        "cannot read Tailscale Serve configuration"
    );
    let previous = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((headers, previous))
}

async fn lookup_listener(serve: &ServeAddressConfig, backend: &Path) -> Result<Option<String>> {
    tokio::time::timeout(ADDRESS_LOOKUP_TIMEOUT, async {
        let PhoneEndpoint {
            host_port,
            url,
            target,
        } = phone_endpoint(serve, backend).await?;
        let (_, previous) = read_serve_config(&serve.local).await?;
        Ok(has_serve_listener(&previous, &host_port, serve.port, &target)?.then_some(url))
    })
    .await
    .context("timed out looking up Tailscale Serve")?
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
    let PhoneEndpoint {
        host_port,
        url,
        target,
    } = phone_endpoint(serve, &config.backend()).await?;
    let (headers, previous) = read_serve_config(&serve.local).await?;
    let update = configure(previous, &host_port, serve.port, &target)?;
    start(config).await?;
    if let Some(new) = update {
        let etag = headers
            .get("etag")
            .context("Tailscale Serve supplied no ETag")?
            .to_str()?;
        ensure!(!etag.is_empty(), "Tailscale Serve supplied an empty ETag");
        println!("Add a tailnet-only HTTPS listener at {url} for beardr?");
        print!("Existing listeners will not be changed. Type yes to confirm: ");
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        if input.trim() != "yes" {
            println!("No Serve settings changed.");
            return Ok(());
        }
        let (status, _, _) = serve
            .local
            .call(SERVE_CONFIG_PATH, Some((serde_json::to_vec(&new)?, etag)))
            .await?;
        ensure!(status.is_success(), "Tailscale did not add the listener ({status}); check HTTPS permissions or rerun setup if Serve changed");
    }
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
                port,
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
            port: 443,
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
            port: 443,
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
