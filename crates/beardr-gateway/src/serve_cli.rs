use std::{
    env, fs,
    io::{self, Write},
    net::{Ipv4Addr, TcpListener as StdListener},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use axum::Extension;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpSocket},
    process::Command,
    sync::watch,
    task::JoinHandle,
};

use crate::{
    auth::PathKind,
    diagnostic::{TS_CLI, TS_PORT},
    host::Status,
    plugin::{self, ServeAddressConfig},
    web::{self, App, Ingress},
};

pub const RISK: &str = "Use this TCP backend only on a Mac with no other local users. If beardr is stopped or cannot bind, another local program can take the port and receive browser session cookies through Serve. Turn off the selected Serve port before stopping or restarting beardr. Revoke the paired device if cookie theft is suspected. Prefer the signed beardr app over a browser on a shared Mac.";
pub const MODE: &str =
    "Tailscale Serve CLI / loopback TCP (default LocalAPI socket absent; trusted CLI path found)";
const SETTINGS: &str = "serve-cli.json";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const RESTORE_RETRY_WINDOW: Duration = Duration::from_secs(90);
const RESTORE_RETRY_INTERVAL: Duration = Duration::from_secs(1);
pub const UNAVAILABLE_RISK: &str = "Do not use the HTTPS address until the listener is ready; disable the saved Serve port if the gateway cannot serve it.";
const NO_TRUSTED_CLI: crate::diagnostic::Issue = TS_CLI.with_fix(
    "No trusted macOS Tailscale CLI was found. Check ownership and permissions of the Tailscale app bundle or the official CLI on PATH and their parent directories.",
);

fn trusted_admin_directory(macos: bool, directory: bool, uid: u32, gid: u32, mode: u32) -> bool {
    // Standard /Applications is root:admin 0775. This group already has
    // administrative authority on macOS; never extend the exception to files,
    // non-root owners, other groups, or write permission for everyone.
    macos && directory && uid == 0 && gid == 80 && mode & 0o002 == 0
}

// Follow symlinks only through trusted directories, including relative links
// used by package managers. Use the resulting path, not the symlink, to exec.
fn trusted_executable(path: &Path, links_left: usize) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let uid = nix::unistd::geteuid().as_raw();
    let mut resolved = PathBuf::from("/");
    let mut components = path.components().peekable();
    while let Some(part) = components.next() {
        match part {
            Component::ParentDir => {
                resolved.pop();
                continue;
            }
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(part) => resolved.push(part),
            Component::Prefix(_) => return None,
        }
        let meta = fs::symlink_metadata(&resolved).ok()?;
        if meta.uid() != 0 && meta.uid() != uid {
            return None;
        }
        if meta.is_symlink() {
            let link = fs::read_link(&resolved).ok()?;
            resolved.pop();
            let mut next = resolved.join(link);
            next.extend(components);
            return trusted_executable(&next, links_left.checked_sub(1)?);
        }
        if meta.mode() & 0o022 != 0
            && !trusted_admin_directory(
                cfg!(target_os = "macos"),
                meta.is_dir(),
                meta.uid(),
                meta.gid(),
                meta.mode(),
            )
        {
            // A sticky directory protects a trusted-owned *existing* child.
            if !(meta.is_dir()
                && meta.mode() & 0o1000 != 0
                && matches!(components.peek(), Some(Component::Normal(_))))
            {
                return None;
            }
        }
        if components.peek().is_none() {
            return (meta.is_file() && meta.mode() & 0o111 != 0).then_some(resolved);
        }
        if !meta.is_dir() {
            return None;
        }
    }
    None
}

pub struct Cli(PathBuf);

impl Cli {
    pub fn select(config: &ServeAddressConfig) -> Result<Option<Self>> {
        if !cfg!(target_os = "macos") {
            return Ok(None);
        }
        let dirs = env::var_os("PATH").unwrap_or_default();
        let paths = env::split_paths(&dirs)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("tailscale"));
        let bundle = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        // Prefer an explicitly installed CLI when it passes the path checks.
        Self::select_from(config, paths.chain(std::iter::once(bundle)))
    }

    pub fn select_for_setup(
        config: &ServeAddressConfig,
        state: Option<&Path>,
    ) -> Result<Option<Self>> {
        Self::fallback_without_saved(Self::select(config), state)
    }

    fn fallback_without_saved(
        selection: Result<Option<Self>>,
        state: Option<&Path>,
    ) -> Result<Option<Self>> {
        // Without a saved CLI listener, let the existing LocalAPI checks
        // explain how to install or start Tailscale. Never run an untrusted CLI.
        match selection {
            Err(_) if !state.is_some_and(has_saved_setting) => Ok(None),
            other => other,
        }
    }

    fn select_from(
        config: &ServeAddressConfig,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Option<Self>> {
        if config.explicit_socket {
            return Ok(None);
        }
        // An existing socket, dangling symlink, or inspection error leaves
        // LocalAPI in charge, so its existing errors are not bypassed.
        if !fs::symlink_metadata(&config.local.0)
            .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
        {
            return Ok(None);
        }
        paths
            .into_iter()
            .find_map(|path| trusted_executable(&path, 16))
            .map(|path| Some(Self(path)))
            .context(NO_TRUSTED_CLI)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    async fn command(&self, args: &[&str], issue: crate::diagnostic::Issue) -> Result<Vec<u8>> {
        const MAX_OUTPUT: u64 = 1024 * 1024;
        let run = async {
            ensure!(
                trusted_executable(&self.0, 16).as_ref() == Some(&self.0),
                "Tailscale CLI path is no longer trusted"
            );
            let mut child = Command::new(&self.0)
                .args(args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                // CLI errors may contain private names or activation URLs.
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .context("start Tailscale CLI")?;
            let mut output = Vec::new();
            child
                .stdout
                .take()
                .context("missing Tailscale CLI stdout")?
                .take(MAX_OUTPUT + 1)
                .read_to_end(&mut output)
                .await?;
            ensure!(
                output.len() as u64 <= MAX_OUTPUT,
                "Tailscale CLI output exceeds limit"
            );
            let status = child.wait().await?;
            ensure!(status.success(), "Tailscale CLI command failed ({status})");
            Ok(output)
        };
        tokio::time::timeout(COMMAND_TIMEOUT, run)
            .await
            .context("Tailscale CLI command timed out")
            .and_then(|result| result)
            .context(issue)
    }

    pub async fn status(&self) -> Result<Status> {
        serde_json::from_slice(&self.command(&["status", "--json"], TS_CLI).await?)
            .context("parse Tailscale CLI status")
            .context(TS_CLI)
    }

    async fn snapshot(&self) -> Result<Value> {
        let value: Value =
            serde_json::from_slice(&self.command(&["serve", "status", "--json"], TS_CLI).await?)
                .context("parse Tailscale CLI Serve status")
                .context(TS_CLI)?;
        ensure!(value.is_object() || value.is_null(), TS_CLI);
        Ok(value)
    }

    pub async fn plan(&self, state: &Path, explicit: Option<u16>) -> Result<Plan> {
        let status = self.status().await?;
        let host = plugin::tailscale_host(&status)?;
        plugin::check_https(&status, &host)?;
        let stored = load(state)?;
        let backend = match &stored {
            Some(setup) => setup.backend,
            None => StdListener::bind((Ipv4Addr::LOCALHOST, 0))
                .context("find a free loopback TCP port")?
                .local_addr()?
                .port(),
        };
        let snapshot = self.snapshot().await?;
        let target = target(backend);
        // With no override, also recognize a saved non-default HTTPS port.
        let saved_port = stored.as_ref().map(Setup::https_port).transpose()?;
        let port_override = explicit.or(saved_port);
        let (port, update) = plugin::plan_serve(snapshot.clone(), &host, port_override, &target)
            .map_err(|error| {
                if error.downcast_ref::<crate::diagnostic::Issue>().is_some_and(|issue| issue.code == TS_PORT.code) {
                    error.context(TS_PORT.with_fix("Beardr reuses only the exact http://127.0.0.1:<backend port> target. Inspect the existing mapping and choose an unused HTTPS port for a new setup."))
                } else { error }
            })?;
        let setup = Setup {
            origin: plugin::https_url(&host, port),
            backend,
        };
        ensure!(
            stored.as_ref().is_none_or(|stored| stored == &setup),
            "saved Serve CLI origin differs from the planned origin; no settings changed. Turn off the saved Serve port, stop the gateway, and run `beardr-gateway serve-cli disable` before setting up a new origin"
        );
        let endpoint = plugin::PhoneEndpoint::from_status(host, port, &status);
        Ok(Plan {
            snapshot,
            cli_path: self.0.clone(),
            setup,
            endpoint,
            update,
        })
    }

    pub async fn configured(&self, state: &Path, explicit: Option<u16>) -> Result<Option<String>> {
        if load(state)?.is_none() {
            return Ok(None);
        }
        configured_before_deadline(self.plan(state, explicit)).await
    }

    async fn forget_unmapped(&self, state: &Path, setup: &Setup) -> Result<()> {
        let port = setup.https_port()?;
        let snapshot = self.snapshot().await?;
        plugin::has_serve_listener(&snapshot, "", port, "", false).with_context(|| format!(
            "Serve still uses HTTPS port {port}. Review `tailscale serve status` and turn off only the beardr route before disabling; no settings changed"
        ))?;
        fs::remove_file(state.join(SETTINGS)).context("remove saved Serve CLI settings")
    }

    pub async fn apply(&self, plan: &Plan) -> Result<()> {
        // The CLI has no compare-and-swap operation. Re-read immediately before
        // the targeted write, then compare the full configuration afterward.
        let status = self.status().await?;
        let host = plugin::tailscale_host(&status)?;
        plugin::check_https(&status, &host)?;
        ensure!(
            plugin::https_url(&host, plan.setup.https_port()?) == plan.setup.origin,
            "Tailscale CLI host changed; no settings changed"
        );
        ensure!(
            self.snapshot().await? == plan.snapshot,
            "Serve settings changed since confirmation; run Phone setup again"
        );
        let Some(expected) = &plan.update else {
            return Ok(());
        };
        self.command(
            &[
                "serve",
                "--bg",
                &format!("--https={}", plan.setup.https_port()?),
                &target(plan.setup.backend),
            ],
            crate::diagnostic::TS_CLI_APPLY,
        )
        .await?;
        let after = self.snapshot().await?;
        let (port, update) = plugin::plan_serve(
            after.clone(),
            &host,
            Some(plan.setup.https_port()?),
            &target(plan.setup.backend),
        )?;
        ensure!(
            port == plan.setup.https_port()?
                && update.is_none()
                && equivalent_after(&after, expected),
            "Serve settings did not match the approved change; inspect `tailscale serve status` before pairing"
        );
        Ok(())
    }
}

async fn configured_before_deadline(
    plan: impl std::future::Future<Output = Result<Plan>>,
) -> Result<Option<String>> {
    let plan = tokio::time::timeout(LOOKUP_TIMEOUT, plan)
        .await
        .context(TS_CLI.with_fix("Timed out looking up the macOS Serve address. Check `tailscale status --json` and `tailscale serve status --json`."))??;
    Ok(plan.update.is_none().then_some(plan.setup.origin))
}

fn equivalent_after(after: &Value, expected: &Value) -> bool {
    // The CLI may omit empty maps when rendering Go structs.
    fn normalized(value: &Value) -> Value {
        let mut value = value.clone();
        if let Some(map) = value.as_object_mut() {
            for key in ["Web", "TCP", "Foreground", "AllowFunnel", "Services"] {
                if map
                    .get(key)
                    .is_some_and(|v| v.is_null() || v.as_object().is_some_and(|map| map.is_empty()))
                {
                    map.remove(key);
                }
            }
        }
        value
    }
    normalized(after) == normalized(expected)
}

pub struct Plan {
    snapshot: Value,
    pub cli_path: PathBuf,
    pub setup: Setup,
    pub endpoint: plugin::PhoneEndpoint,
    pub update: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub origin: String,
    pub(crate) backend: u16,
}

impl Setup {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.backend != 0 && web::valid_pair_origin(&self.origin) && self.https_port()? != 0,
            "invalid saved Serve CLI endpoint"
        );
        Ok(())
    }

    pub fn authority(&self) -> &str {
        self.origin
            .strip_prefix("https://")
            .expect("validated Serve CLI origin")
    }

    pub fn https_port(&self) -> Result<u16> {
        let authority: axum::http::uri::Authority = self
            .origin
            .strip_prefix("https://")
            .context("invalid Serve CLI origin")?
            .parse()?;
        Ok(authority.port_u16().unwrap_or(443))
    }

    pub fn target(&self) -> String {
        target(self.backend)
    }

    pub fn payload(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
}

fn target(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub fn saved_on_macos(state: &Path) -> bool {
    cfg!(target_os = "macos") && has_saved_setting(state)
}

fn has_saved_setting(state: &Path) -> bool {
    !fs::symlink_metadata(state.join(SETTINGS))
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn load(state: &Path) -> Result<Option<Setup>> {
    let file = match fs::File::open(state.join(SETTINGS)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("open Serve CLI settings"),
    };
    let setup: Setup = serde_json::from_reader(file).context("read Serve CLI settings")?;
    setup.validate()?;
    Ok(Some(setup))
}

fn save(state: &Path, setup: &Setup) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(state)?;
    serde_json::to_writer(&mut file, setup)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(state.join(SETTINGS))?;
    Ok(())
}

struct Running {
    setup: Setup,
    _stop: watch::Sender<()>,
    task: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Runtime {
    running: Option<Running>,
    disabled: Option<String>,
    cli_path: Option<PathBuf>,
    retry: Option<JoinHandle<()>>,
}

impl Runtime {
    pub(crate) fn listens_on(&self, port: u16) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| r.setup.backend == port)
    }

    pub fn restore(&mut self, app: &std::sync::Arc<App>) {
        if cfg!(target_os = "macos") {
            self.restore_with(app, Cli::select);
        }
    }

    fn restore_with(
        &mut self,
        app: &std::sync::Arc<App>,
        select: impl Fn(&ServeAddressConfig) -> Result<Option<Cli>> + Send + 'static,
    ) {
        match select(&app.serve) {
            Ok(Some(cli)) => self.cli_path = Some(cli.0),
            Ok(None) => {
                if has_saved_setting(&app.state_dir) {
                    self.report_disabled(
                        "LocalAPI selected; the saved CLI listener was not restored".into(),
                    );
                }
                return;
            }
            Err(error) => {
                if has_saved_setting(&app.state_dir) {
                    self.report_disabled(format!("{error:#}"));
                }
                return;
            }
        }
        match load(&app.state_dir) {
            Ok(Some(setup)) => {
                if let Err(error) = self.start(app, setup.clone(), false) {
                    let error_text = restore_error(&setup, &error);
                    if addr_in_use(&error) {
                        self.report_disabled(format!(
                            "{error_text}. Retrying the same port for up to {} seconds",
                            RESTORE_RETRY_WINDOW.as_secs()
                        ));
                        self.retry_restore(app, setup, select);
                    } else {
                        self.report_disabled(error_text);
                    }
                }
            }
            Ok(None) => {}
            Err(error) => self.report_disabled(format!("{error:#}")),
        }
    }

    fn report_disabled(&mut self, reason: String) {
        eprintln!("Warning: Serve CLI listener disabled: {reason}. {UNAVAILABLE_RISK}");
        self.disabled = Some(reason);
    }

    fn retry_restore(
        &mut self,
        app: &std::sync::Arc<App>,
        setup: Setup,
        select: impl Fn(&ServeAddressConfig) -> Result<Option<Cli>> + Send + 'static,
    ) {
        let app = std::sync::Arc::downgrade(app);
        let start = tokio::time::Instant::now();
        let mut attempts =
            tokio::time::interval_at(start + RESTORE_RETRY_INTERVAL, RESTORE_RETRY_INTERVAL);
        attempts.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        self.retry = Some(tokio::spawn(async move {
            loop {
                attempts.tick().await;
                let Some(app) = app.upgrade() else {
                    return;
                };
                let mut runtime = app.serve_cli.lock().unwrap();
                if *app.stop.borrow() {
                    return;
                }
                let result = select(&app.serve).and_then(|cli| {
                    let cli =
                        cli.context("LocalAPI selected; the saved CLI listener was not restored")?;
                    runtime.cli_path = Some(cli.0);
                    runtime.start(&app, setup.clone(), false)
                });
                match result {
                    Ok(()) => return,
                    Err(error) if addr_in_use(&error) && start.elapsed() < RESTORE_RETRY_WINDOW => {
                    }
                    Err(error) => {
                        runtime.report_disabled(restore_error(&setup, &error));
                        return;
                    }
                }
            }
        }));
    }

    fn start(&mut self, app: &std::sync::Arc<App>, setup: Setup, persist: bool) -> Result<()> {
        ensure!(!*app.stop.borrow(), "gateway is stopping");
        setup.validate()?;
        ensure!(
            app.serve
                .port
                .is_none_or(|port| setup.https_port().is_ok_and(|saved| saved == port)),
            "BEARDR_HTTPS_PORT differs from the saved Serve CLI origin"
        );
        if let Some(running) = &self.running {
            ensure!(
                running.setup == setup && !running.task.is_finished(),
                "different or inactive Serve CLI listener; restart the gateway"
            );
            return Ok(());
        }
        let listener = bind(setup.backend)?;
        if persist {
            save(&app.state_dir, &setup)?;
        }
        let (stop, signal) = watch::channel(());
        let router = web::router(app.clone())
            .layer(Extension(setup.clone()))
            .layer(Extension(axum::extract::ConnectInfo(Ingress::ServeCli)));
        self.running = Some(Running {
            setup,
            _stop: stop,
            task: tokio::spawn(crate::proxy::serve_tcp(listener, signal, router)),
        });
        self.disabled = None;
        Ok(())
    }

    pub fn shutdown(&mut self) {
        if let Some(task) = self.retry.take() {
            task.abort();
        }
        self.running.take();
    }

    pub fn status(&self) -> Option<String> {
        let detail = match (&self.running, &self.disabled) {
            (Some(running), _) if !running.task.is_finished() => {
                format!("{} via {}", running.setup.origin, running.setup.target())
            }
            (_, Some(error)) => format!("disabled: {error}. {UNAVAILABLE_RISK}"),
            (Some(_), None) => format!("disabled: listener stopped. {UNAVAILABLE_RISK}"),
            (None, None) => return None,
        };
        Some(match &self.cli_path {
            Some(cli_path) => format!("{detail} ({MODE}; CLI: {cli_path:?})"),
            None => detail,
        })
    }
}

// Tailscale's own CLI turns off the public port first: beardr never writes a
// potentially unrelated Serve mapping during recovery. Holding the gateway
// lock makes forgetting settings an offline operation (no pending pairing).
pub async fn cli(config: &crate::Config, mut args: impl Iterator<Item = String>) -> Result<()> {
    ensure!(
        args.next().as_deref() == Some("disable") && args.next().is_none(),
        "usage: beardr-gateway serve-cli disable"
    );
    let _lock = crate::gateway_lock(&config.home, &config.state)?;
    if !config.state.try_exists()? {
        println!("No saved Serve CLI settings");
        return Ok(());
    }
    crate::check_private_directory(&config.state)?;
    let Some(setup) = load(&config.state)? else {
        println!("No saved Serve CLI settings");
        return Ok(());
    };
    let cli = Cli::select(&config.serve)?.context(TS_CLI)?;
    cli.forget_unmapped(&config.state, &setup).await?;
    println!("Saved Serve CLI listener disabled; no Tailscale settings were changed");
    Ok(())
}

fn addr_in_use(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::AddrInUse)
}

fn restore_error(setup: &Setup, error: &anyhow::Error) -> String {
    let reason = if addr_in_use(error) {
        ". The backend port is bound or has TCP connections still closing (TIME_WAIT)"
    } else {
        ""
    };
    format!(
        "saved HTTPS port: {}; {error:#}{reason}",
        setup.https_port().expect("validated setup")
    )
}

fn bind(port: u16) -> Result<TcpListener> {
    let socket = TcpSocket::new_v4()?;
    // Do not let BSD's SO_REUSEADDR permit a specific bind over a wildcard bind.
    socket
        .bind((Ipv4Addr::LOCALHOST, port).into())
        .and_then(|()| socket.listen(128))
        .with_context(|| format!("cannot bind 127.0.0.1:{port}; the saved port is not changed"))
}

pub fn control(app: &std::sync::Arc<App>, command: &str) -> Option<String> {
    let command = command.strip_suffix('\n')?;
    if let Some(payload) = command.strip_prefix("serve-cli-enable ") {
        let result = (|| {
            let cli = Cli::select(&app.serve)?.context("LocalAPI selected")?;
            let setup: Setup =
                serde_json::from_str(payload).context("parse Serve CLI listener settings")?;
            ensure!(
                load(&app.state_dir)?.is_none_or(|stored| stored == setup),
                "saved Serve CLI endpoint cannot be replaced"
            );
            let mut runtime = app.serve_cli.lock().unwrap();
            runtime.cli_path = Some(cli.0);
            let result = runtime.start(app, setup, true);
            if let Err(error) = &result {
                runtime.disabled = Some(format!("{error:#}"));
            }
            result
        })();
        return Some(match result {
            Ok(()) => "ok".into(),
            Err(error) => format!("disabled: {error:#}"),
        });
    }
    let (action, origin) = command.strip_prefix("serve-cli-")?.split_once(' ')?;
    let runtime = app.serve_cli.lock().unwrap();
    let mut auth = app.auth.lock().unwrap();
    let now = Instant::now();
    let response = if runtime
        .running
        .as_ref()
        .is_some_and(|running| running.setup.origin == origin && !running.task.is_finished())
    {
        match action {
            "probe" => auth
                .issue_probe_for(PathKind::ServeCli, now)
                .unwrap_or_else(|| "busy".into()),
            "code" => auth.issue_for(PathKind::ServeCli, now, Some(origin.into())),
            "qr" => auth.issue_qr_for(PathKind::ServeCli, now, Some(origin.into())),
            _ => "invalid".into(),
        }
    } else {
        "disabled".into()
    };
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const HOST: &str = "pc.example.ts.net";

    struct Fake {
        dir: tempfile::TempDir,
        cli: Cli,
    }

    impl Fake {
        fn new() -> Self {
            // The system temp directory may be mounted noexec.
            let exe = env::current_exe().unwrap();
            let dir = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
            let path = dir.path().join("tailscale");
            fs::write(
                &path,
                r#"#!/bin/sh
set -eu
cd "${0%/*}"
case "$*" in
  'status --json') cat status.json ;;
  'serve status --json') cat serve.json ;;
  'serve --bg --https='*' http://127.0.0.1:'*)
    [ "$#" -eq 4 ]
    printf '%s\n' "$@" > write.log
    cp after.json serve.json
    ;;
  *) exit 21 ;;
esac
"#,
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            let fake = Self {
                dir,
                cli: Cli(path),
            };
            fake.write("status.json", json!({"BackendState":"Running", "Self":{"DNSName":format!("{HOST}."),"TailscaleIPs":["100.64.0.7"]}, "CertDomains":[HOST]}));
            fake.write("serve.json", json!({}));
            fake
        }
        fn write(&self, name: &str, value: Value) {
            fs::write(self.dir.path().join(name), value.to_string()).unwrap();
        }
        fn changes(&self) -> PathBuf {
            self.dir.path().join("write.log")
        }
    }

    #[test]
    fn serve_cli_selection_uses_only_absent_default_and_executable_cli() {
        let fake = Fake::new();
        let mut config = ServeAddressConfig::load(&|_| None).unwrap();
        let socket_dir = tempfile::tempdir().unwrap();
        config.local.0 = socket_dir.path().join("missing.sock");
        let select = |config: &ServeAddressConfig| Cli::select_from(config, [fake.cli.0.clone()]);
        assert!(select(&config).unwrap().is_some());
        config.explicit_socket = true;
        assert!(select(&config).unwrap().is_none());
        config.explicit_socket = false;
        let existing = std::os::unix::net::UnixListener::bind(&config.local.0).unwrap();
        assert!(select(&config).unwrap().is_none());
        drop(existing);
        assert!(select(&config).unwrap().is_none()); // stale socket is not a missing socket
        fs::remove_file(&config.local.0).unwrap();
        symlink("nonexistent", &config.local.0).unwrap();
        assert!(select(&config).unwrap().is_none());
        fs::remove_file(&config.local.0).unwrap();
        fs::set_permissions(&fake.cli.0, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(select(&config)
            .err()
            .unwrap()
            .to_string()
            .contains("No trusted"));
    }

    #[tokio::test]
    async fn serve_cli_unavailable_on_first_setup_uses_localapi_install_flow() {
        let fake = Fake::new();
        let state = fake.dir.path();
        let backend = state.join("http.sock");
        let mut config = ServeAddressConfig::load(&|_| None).unwrap();
        config.local.0 = state.join("missing.sock");
        fs::set_permissions(&fake.cli.0, fs::Permissions::from_mode(0o702)).unwrap();
        let detect = |paths: Vec<PathBuf>| {
            Cli::fallback_without_saved(Cli::select_from(&config, paths), Some(state))
        };
        for candidates in [vec![], vec![fake.cli.0.clone()]] {
            let selection = detect(candidates);
            assert!(matches!(&selection, Ok(None)));
            assert!(plugin::should_auto_open(&config, &backend, selection)
                .await
                .unwrap());
        }
        save(
            state,
            &Setup {
                origin: format!("https://{HOST}"),
                backend: 12345,
            },
        )
        .unwrap();
        let selection = detect(vec![]);
        assert!(selection
            .as_ref()
            .err()
            .unwrap()
            .to_string()
            .contains("No trusted"));
        assert!(!plugin::should_auto_open(&config, &backend, selection)
            .await
            .unwrap());
    }

    #[test]
    fn serve_cli_trusts_group_writable_macos_admin_directories_only() {
        assert!(trusted_admin_directory(true, true, 0, 80, 0o775));
        for (macos, directory, uid, gid, mode) in [
            (false, true, 0, 80, 0o775),
            (true, false, 0, 80, 0o775),
            (true, true, 501, 80, 0o775),
            (true, true, 0, 0, 0o775),
            (true, true, 0, 81, 0o775),
            (true, true, 0, 80, 0o777),
        ] {
            assert!(!trusted_admin_directory(macos, directory, uid, gid, mode));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires an installed Tailscale app; checks metadata only"]
    fn serve_cli_selects_installed_macos_bundle() {
        let bundle = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        let dir = tempfile::tempdir().unwrap();
        let mut config = ServeAddressConfig::load(&|_| None).unwrap();
        config.local.0 = dir.path().join("absent.sock");
        assert_eq!(
            Cli::select_from(&config, [bundle.clone()])
                .unwrap()
                .unwrap()
                .0,
            bundle
        );
        println!("Trusted macOS bundle path: {bundle:?}");
        println!(
            "Trusted /usr/local/bin/tailscale: {}",
            trusted_executable(Path::new("/usr/local/bin/tailscale"), 16).is_some()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn serve_cli_address_lookup_has_one_shared_deadline() {
        let start = tokio::time::Instant::now();
        let error = configured_before_deadline(std::future::pending())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Timed out looking up"));
        assert_eq!(start.elapsed(), LOOKUP_TIMEOUT);
    }

    #[test]
    fn serve_cli_rejects_writable_executable_and_directories_in_symlink_chain() {
        let fake = Fake::new();
        let root = fake.dir.path();
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        let alias = bin.join("tailscale");
        symlink("../tailscale", &alias).unwrap();
        assert_eq!(trusted_executable(&alias, 16), Some(fake.cli.0.clone()));
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o775)).unwrap();
        assert!(trusted_executable(&alias, 16).is_none());
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&fake.cli.0, fs::Permissions::from_mode(0o702)).unwrap();
        assert!(trusted_executable(&alias, 16).is_none());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn serve_cli_is_not_selected_outside_macos() {
        let mut config = ServeAddressConfig::load(&|_| None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        config.local.0 = dir.path().join("absent.sock");
        assert!(Cli::select(&config).unwrap().is_none());
    }

    #[tokio::test]
    async fn serve_cli_forgets_only_after_saved_https_port_is_disabled() {
        let fake = Fake::new();
        let state = fake.dir.path();
        let setup = Setup {
            origin: format!("https://{HOST}:8443"),
            backend: 12345,
        };
        save(state, &setup).unwrap();
        let other = json!({"TCP":{"443":{"HTTPS":true}}});
        let mut mapped = other.clone();
        mapped["TCP"]["8443"] = json!({"HTTPS":true});
        fake.write("serve.json", mapped);
        let error = fake.cli.forget_unmapped(state, &setup).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("Serve still uses HTTPS port 8443"));
        assert_eq!(load(state).unwrap(), Some(setup.clone()));
        fake.write("serve.json", other.clone());
        fake.cli.forget_unmapped(state, &setup).await.unwrap();
        assert!(load(state).unwrap().is_none());
        assert_eq!(fake.cli.snapshot().await.unwrap(), other);
        assert!(!fake.changes().exists());
    }

    #[cfg(not(target_os = "macos"))] // On macOS the loopback-only socket check runs separately.
    #[tokio::test]
    async fn serve_cli_rejects_a_port_held_by_a_wildcard_listener() {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        socket.bind((Ipv4Addr::UNSPECIFIED, 0).into()).unwrap();
        let listener = socket.listen(16).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(bind(port).is_err());
    }

    #[tokio::test]
    async fn serve_cli_preserves_mapping_and_reuses_saved_port() {
        let fake = Fake::new();
        let state = fake.dir.path();
        let original = json!({"TCP":{"443":{"HTTPS":true},"8443":{"TCPForward":"127.0.0.1:10"}},"Web":{format!("{HOST}:443"):{"Handlers":{"/":{"Proxy":"http://127.0.0.1:10"}}}}, "Services":{"svc:fixture":{"TCP":{"443":{"HTTPS":true}}}}});
        fake.write("serve.json", original.clone());
        let plan = fake.cli.plan(state, None).await.unwrap();
        assert_eq!(plan.setup.origin, format!("https://{HOST}:10000"));
        assert!(fake.cli.plan(state, Some(443)).await.is_err());
        let custom = fake.cli.plan(state, Some(9443)).await.unwrap();
        assert_eq!(custom.setup.origin, format!("https://{HOST}:9443"));
        let mut expected = plan.update.clone().unwrap();
        assert_eq!(expected["Services"], original["Services"]);
        assert_eq!(expected["TCP"]["8443"], original["TCP"]["8443"]);
        assert_eq!(
            expected["Web"][format!("{HOST}:443")],
            original["Web"][format!("{HOST}:443")]
        );
        fake.write("after.json", expected.clone());
        let mut output = Vec::new();
        assert!(
            !plugin::confirm_serve_cli(&plan, false, &mut b"no\n".as_slice(), &mut output).unwrap()
        );
        assert!(!fake.changes().exists());
        assert!(!state.join(SETTINGS).exists());
        assert!(String::from_utf8(output).unwrap().contains(RISK));
        assert!(
            plugin::confirm_serve_cli(&plan, false, &mut b"yes\n".as_slice(), &mut Vec::new())
                .unwrap()
        );
        fake.cli.apply(&plan).await.unwrap();
        assert_eq!(
            fs::read_to_string(fake.changes()).unwrap(),
            format!("serve\n--bg\n--https=10000\n{}\n", plan.setup.target())
        );
        save(state, &plan.setup).unwrap();
        fs::remove_file(fake.changes()).unwrap();
        // Reuse the saved target even if an earlier candidate is now free.
        expected["TCP"].as_object_mut().unwrap().remove("443");
        expected["Web"]
            .as_object_mut()
            .unwrap()
            .remove(&format!("{HOST}:443"));
        fake.write("serve.json", expected.clone());
        let reused = fake.cli.plan(state, None).await.unwrap();
        assert_eq!(reused.setup, plan.setup);
        assert!(reused.update.is_none());
        fake.cli.apply(&reused).await.unwrap();
        assert!(!fake.changes().exists());
        expected["AllowFunnel"] = json!({format!("{HOST}:10000"):true});
        fake.write("serve.json", expected);
        let err = fake.cli.plan(state, None).await.err().unwrap();
        assert!(err.to_string().contains("tailscale_funnel_enabled"));
    }

    #[tokio::test]
    async fn serve_cli_fails_closed_on_cli_error_or_changed_mapping() {
        let fake = Fake::new();
        let state = fake.dir.path();
        fake.write("status.json", json!({"BackendState":"NeedsLogin"}));
        assert!(fake
            .cli
            .plan(state, None)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("tailscale_logged_out"));
        fs::write(state.join("status.json"), "invalid JSON").unwrap();
        assert!(fake
            .cli
            .status()
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("tailscale_cli_unavailable"));
        let fake = Fake::new();
        let state = fake.dir.path();
        let plan = fake.cli.plan(state, None).await.unwrap();
        fake.write("serve.json", json!({"TCP":{"443":{"HTTPS":true}}}));
        assert!(fake
            .cli
            .apply(&plan)
            .await
            .unwrap_err()
            .to_string()
            .contains("since confirmation"));
        assert!(!fake.changes().exists());
        fake.write("serve.json", plan.snapshot.clone());
        assert!(fake
            .cli
            .apply(&plan)
            .await
            .unwrap_err()
            .to_string()
            .contains("tailscale_serve_apply_failed"));
        let mut unexpected = plan.update.clone().unwrap();
        unexpected["TCP"]["8443"] = json!({"HTTPS":true});
        fake.write("after.json", unexpected);
        assert!(fake
            .cli
            .apply(&plan)
            .await
            .unwrap_err()
            .to_string()
            .contains("approved change"));
        let mut funnel = plan.update.clone().unwrap();
        funnel["AllowFunnel"] = json!({format!("{HOST}:443"):true});
        fake.write("serve.json", plan.snapshot.clone());
        fake.write("after.json", funnel);
        assert!(fake
            .cli
            .apply(&plan)
            .await
            .unwrap_err()
            .to_string()
            .contains("tailscale_funnel_enabled"));
    }

    fn fake_selector(
        cli: &Cli,
    ) -> impl Fn(&ServeAddressConfig) -> Result<Option<Cli>> + Send + 'static {
        let path = cli.0.clone();
        move |_| Ok(Some(Cli(path.clone())))
    }

    #[tokio::test]
    async fn serve_cli_missing_cli_reports_saved_listener_only() {
        let state = tempfile::tempdir().unwrap();
        let state = state.path();
        let app = crate::web::tests::default_app(state, state.join("herdr.sock"));
        for has_setup in [false, true] {
            if has_setup {
                save(
                    state,
                    &Setup {
                        origin: format!("https://{HOST}"),
                        backend: 12345,
                    },
                )
                .unwrap();
            }
            let mut runtime = Runtime::default();
            runtime.restore_with(&app, |_| Err(NO_TRUSTED_CLI.into()));
            assert!(runtime.running.is_none());
            assert_eq!(runtime.status().is_some(), has_setup);
            if let Some(status) = runtime.status() {
                assert!(status.starts_with("disabled:"));
                assert!(status.contains("No trusted"));
                assert!(status.contains(UNAVAILABLE_RISK));
            }
            let mut runtime = Runtime::default();
            runtime.restore_with(&app, |_| Ok(None));
            assert!(runtime.running.is_none());
            assert_eq!(runtime.status().is_some(), has_setup);
            if let Some(status) = runtime.status() {
                assert!(status.contains("LocalAPI selected"));
                assert!(status.contains(UNAVAILABLE_RISK));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn serve_cli_stays_disabled_if_port_remains_occupied() {
        let fake = Fake::new();
        let state = fake.dir.path();
        let app = crate::web::tests::default_app(state, state.join("herdr.sock"));
        let held = bind(0).unwrap();
        let setup = Setup {
            origin: format!("https://{HOST}"),
            backend: held.local_addr().unwrap().port(),
        };
        save(state, &setup).unwrap();
        let start = tokio::time::Instant::now();
        let retry = {
            let mut runtime = app.serve_cli.lock().unwrap();
            runtime.restore_with(&app, fake_selector(&fake.cli));
            runtime.retry.take().unwrap()
        };
        retry.await.unwrap();
        assert_eq!(start.elapsed(), RESTORE_RETRY_WINDOW);
        let runtime = app.serve_cli.lock().unwrap();
        assert!(runtime.running.is_none());
        let status = runtime.status().unwrap();
        assert!(status.starts_with("disabled:"));
        assert!(!status.contains("Retrying"));
        assert_eq!(load(state).unwrap(), Some(setup));
    }

    #[tokio::test]
    #[ignore = "requires waiting for the actual TCP TIME_WAIT to expire, using only loopback"]
    async fn serve_cli_restores_same_port_after_real_time_wait() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = bind(0).unwrap();
        let address = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        // Close from the server side so its local port enters TIME_WAIT.
        server.shutdown().await.unwrap();
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        client.shutdown().await.unwrap();
        assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        drop((server, client, listener));
        assert!(addr_in_use(&bind(address.port()).unwrap_err()));

        let fake = Fake::new();
        let state = fake.dir.path();
        let app = crate::web::tests::default_app(state, state.join("herdr.sock"));
        let setup = Setup {
            origin: format!("https://{HOST}"),
            backend: address.port(),
        };
        save(state, &setup).unwrap();
        let start = tokio::time::Instant::now();
        let retry = {
            let mut runtime = app.serve_cli.lock().unwrap();
            runtime.restore_with(&app, fake_selector(&fake.cli));
            assert!(runtime.status().unwrap().contains("TIME_WAIT"));
            runtime.retry.take().unwrap()
        };
        tokio::time::timeout(RESTORE_RETRY_WINDOW + RESTORE_RETRY_INTERVAL, retry)
            .await
            .unwrap()
            .unwrap();
        let stream = tokio::net::TcpStream::connect(address).await.unwrap();
        assert_eq!(stream.peer_addr().unwrap(), address);
        let mut runtime = app.serve_cli.lock().unwrap();
        assert!(runtime.running.is_some());
        assert_eq!(load(state).unwrap(), Some(setup));
        runtime.shutdown();
        println!(
            "Restored the same loopback port after TIME_WAIT in {:.1}s",
            start.elapsed().as_secs_f64()
        );
    }

    #[tokio::test]
    async fn serve_cli_restore_disables_if_saved_port_is_occupied() {
        let fake = Fake::new();
        let state = fake.dir.path();
        let app = crate::web::tests::default_app(state, state.join("herdr.sock"));
        let held = bind(0).unwrap();
        let address = held.local_addr().unwrap();
        assert_eq!(address.ip(), Ipv4Addr::LOCALHOST);
        let setup = Setup {
            origin: format!("https://{HOST}"),
            backend: address.port(),
        };
        save(state, &setup).unwrap();
        let retry = {
            let mut runtime = app.serve_cli.lock().unwrap();
            runtime.restore_with(&app, fake_selector(&fake.cli));
            assert!(runtime.running.is_none());
            let status = runtime.status().unwrap();
            assert!(status.contains(&format!("cannot bind 127.0.0.1:{}", setup.backend)));
            assert!(status.contains("Retrying the same port"));
            runtime.retry.take().unwrap()
        };
        assert_eq!(load(state).unwrap(), Some(setup.clone()));
        drop(held);
        tokio::time::timeout(Duration::from_secs(5), retry)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            app.serve_cli
                .lock()
                .unwrap()
                .running
                .as_ref()
                .map(|running| &running.setup),
            Some(&setup)
        );
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}/api/session"))
            .header("Host", HOST)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
        app.serve_cli.lock().unwrap().shutdown();
    }
}
