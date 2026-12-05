use std::{
    collections::HashMap,
    env, fs,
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
use qrcode::{render::unicode, QrCode};
use serde_json::{json, Value};

use crate::{ask, fingerprint, private_directory, Config, PLUGIN};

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

pub fn phone_open() -> Result<()> {
    let binary = phone_binary(env::var_os("HERDR_BIN_PATH"))?;
    let err = Command::new(binary)
        .args([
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
        ])
        .exec();
    Err(err).context("open Phone setup pane with herdr")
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
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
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

// Work on a complete JSON snapshot to retain unrelated and future Serve settings.
// Apply only with the original ETag; do not retry or overwrite concurrent changes.
fn configure(mut value: Value, host_port: &str, port: u16, target: &str) -> Result<Option<Value>> {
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
        value = json!({});
    }
    let port = port.to_string();
    let exact = free_or_ours(&value, host_port, &port, target, true)?;
    if let Some(foreground) = value.get("Foreground").filter(|v| !v.is_null()) {
        for config in foreground
            .as_object()
            .context("unexpected Serve Foreground map")?
            .values()
        {
            free_or_ours(config, host_port, &port, target, false)?;
        }
    }
    if exact {
        return Ok(None);
    }
    value["TCP"][port] = json!({"HTTPS":true});
    value["Web"][host_port] = json!({"Handlers":{"/":{"Proxy":target}}});
    Ok(Some(value))
}

pub async fn phone_setup(config: &Config) -> Result<()> {
    let result = setup(config).await;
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

async fn setup(config: &Config) -> Result<()> {
    ensure!(
        io::stdin().is_terminal(),
        "Phone setup requires an interactive terminal"
    );
    let status = config.local.status().await?;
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
    let host_port = format!("{host}:{}", config.port);
    let url = if config.port == 443 {
        format!("https://{host}")
    } else {
        format!("https://{host_port}")
    };
    let backend = config.backend();
    let target = format!(
        "unix:{}",
        backend
            .to_str()
            .context("backend socket path is not UTF-8")?
    );
    let path = "/localapi/v0/serve-config";
    let (status, headers, bytes) = config.local.call(path, None).await?;
    ensure!(
        status.is_success(),
        "cannot read Tailscale Serve configuration"
    );
    let previous = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    let update = configure(previous, &host_port, config.port, &target)?;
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
        let (status, _, _) = config
            .local
            .call(path, Some((serde_json::to_vec(&new)?, etag)))
            .await?;
        ensure!(status.is_success(), "Tailscale did not add the listener ({status}); check HTTPS permissions or rerun setup if Serve changed");
    }
    let code = ask(config, "code").await?;
    ensure!(
        code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()),
        "gateway did not provide a pairing code"
    );
    let qr = QrCode::new(format!("{url}/#pair={code}"))?;
    println!("\nOpen {url} on a device connected to Tailscale.\n{}\nPairing code: {code} (valid for 10 minutes; single use)\n", qr.render::<unicode::Dense1x2>().build());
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
