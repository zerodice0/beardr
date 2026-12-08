use std::{
    env, fs,
    io::{self, Write},
    net::{Ipv4Addr, TcpListener as StdListener},
    path::{Path, PathBuf},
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
    host::Status,
    plugin::{self, ServeAddressConfig},
    web::{self, App, Ingress},
};

pub const RISK: &str = "Other programs on this host can connect to the loopback port. Beardr ignores forwarded identity and requires a pairing secret or an existing device credential.";
pub const MODE: &str =
    "Tailscale Serve CLI / loopback TCP (default LocalAPI socket absent; official CLI found)";
const SETTINGS: &str = "serve-cli.json";

pub struct Cli(PathBuf);

impl Cli {
    pub fn select(config: &ServeAddressConfig) -> Result<Option<Self>> {
        let dirs = env::var_os("PATH").unwrap_or_default();
        let paths = env::split_paths(&dirs)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("tailscale"));
        let bundle = cfg!(target_os = "macos")
            .then(|| PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"));
        Self::select_from(config, paths.chain(bundle))
    }

    fn select_from(
        config: &ServeAddressConfig,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Option<Self>> {
        use std::os::unix::fs::PermissionsExt;
        if config.explicit_socket {
            return Ok(None);
        }
        // Only an absent socket permits fallback. A dangling symlink or an
        // inaccessible socket is configuration, not evidence of its absence.
        match fs::symlink_metadata(&config.local.0) {
            Ok(_) => return Ok(None),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err).context("inspect default Tailscale LocalAPI socket"),
        }
        Ok(paths
            .into_iter()
            .find(|path| {
                fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
            .map(Self))
    }

    async fn command(&self, args: &[&str]) -> Result<Vec<u8>> {
        const MAX_OUTPUT: u64 = 1024 * 1024;
        let mut child = Command::new(&self.0)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            // CLI errors may contain private network names. Don't relay them.
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("start Tailscale CLI")?;
        tokio::time::timeout(Duration::from_secs(10), async {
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
        })
        .await
        .context("Tailscale CLI command timed out")?
    }

    pub async fn status(&self) -> Result<Status> {
        serde_json::from_slice(&self.command(&["status", "--json"]).await?)
            .context("parse Tailscale CLI status")
    }

    async fn snapshot(&self) -> Result<Value> {
        let value: Value =
            serde_json::from_slice(&self.command(&["serve", "status", "--json"]).await?)
                .context("parse Tailscale CLI Serve status")?;
        ensure!(
            value.is_object() || value.is_null(),
            "invalid Tailscale CLI Serve configuration"
        );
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
        let (port, update) = plugin::plan_serve(snapshot.clone(), &host, port_override, &target)?;
        let setup = Setup {
            origin: plugin::https_url(&host, port),
            backend,
        };
        ensure!(
            stored.as_ref().is_none_or(|stored| stored == &setup),
            "saved Serve CLI origin differs from the planned origin; no settings changed"
        );
        let endpoint = plugin::PhoneEndpoint::from_status(host, port, &status);
        Ok(Plan {
            snapshot,
            setup,
            endpoint,
            update,
        })
    }

    pub async fn configured(&self, state: &Path, explicit: Option<u16>) -> Result<Option<String>> {
        if load(state)?.is_none() {
            return Ok(None);
        }
        let plan = self.plan(state, explicit).await?;
        Ok(plan.update.is_none().then_some(plan.setup.origin))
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
        self.command(&[
            "serve",
            "--bg",
            &format!("--https={}", plan.setup.https_port()?),
            &target(plan.setup.backend),
        ])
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

    fn https_port(&self) -> Result<u16> {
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
}

impl Runtime {
    pub fn restore(&mut self, app: &std::sync::Arc<App>) {
        self.restore_with(app, |config| Ok(Cli::select(config)?.is_some()));
    }

    fn restore_with(
        &mut self,
        app: &std::sync::Arc<App>,
        selected: impl FnOnce(&ServeAddressConfig) -> Result<bool>,
    ) {
        let result = (|| {
            let Some(setup) = load(&app.state_dir)? else {
                return Ok(());
            };
            ensure!(
                selected(&app.serve)?,
                "Serve CLI unavailable or LocalAPI selected"
            );
            self.start(app, setup, false)
        })();
        if let Err(error) = result {
            self.disabled = Some(format!("{error:#}"));
            eprintln!("Warning: Serve CLI listener disabled: {error:#}");
        }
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
        self.running.take();
    }

    pub fn status(&self) -> String {
        match (&self.running, &self.disabled) {
            (Some(running), _) if !running.task.is_finished() => format!(
                "{MODE}; {} via {}",
                running.setup.origin,
                running.setup.target()
            ),
            (_, Some(error)) => format!("disabled: {error}"),
            _ => "disabled".into(),
        }
    }
}

fn bind(port: u16) -> Result<TcpListener> {
    let socket = TcpSocket::new_v4()?;
    socket.set_reuseaddr(true)?;
    socket
        .bind((Ipv4Addr::LOCALHOST, port).into())
        .with_context(|| format!("cannot bind 127.0.0.1:{port}; the saved port is not changed"))?;
    Ok(socket.listen(128)?)
}

pub fn control(app: &std::sync::Arc<App>, command: &str) -> Option<String> {
    let command = command.strip_suffix('\n')?;
    if let Some(payload) = command.strip_prefix("serve-cli-enable ") {
        let result = (|| {
            ensure!(
                Cli::select(&app.serve)?.is_some(),
                "Serve CLI unavailable or LocalAPI selected"
            );
            let setup: Setup =
                serde_json::from_str(payload).context("parse Serve CLI listener settings")?;
            ensure!(
                load(&app.state_dir)?.is_none_or(|stored| stored == setup),
                "saved Serve CLI endpoint cannot be replaced"
            );
            let mut runtime = app.serve_cli.lock().unwrap();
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
        let select = |config: &ServeAddressConfig| {
            Cli::select_from(config, [fake.cli.0.clone()])
                .unwrap()
                .is_some()
        };
        assert!(select(&config));
        config.explicit_socket = true;
        assert!(!select(&config));
        config.explicit_socket = false;
        let existing = std::os::unix::net::UnixListener::bind(&config.local.0).unwrap();
        assert!(!select(&config));
        drop(existing);
        assert!(!select(&config)); // stale socket is not a missing socket
        fs::remove_file(&config.local.0).unwrap();
        symlink("nonexistent", &config.local.0).unwrap();
        assert!(!select(&config));
        fs::remove_file(&config.local.0).unwrap();
        fs::set_permissions(&fake.cli.0, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!select(&config));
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
            .contains("parse"));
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
            .contains("command failed"));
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
        let mut runtime = Runtime::default();
        runtime.restore_with(&app, |_| Ok(true));
        assert!(runtime.running.is_none());
        assert!(runtime
            .status()
            .contains(&format!("cannot bind 127.0.0.1:{}", setup.backend)));
        assert_eq!(load(state).unwrap(), Some(setup.clone()));
        drop(held);
        runtime.restore_with(&app, |_| Ok(true));
        assert_eq!(
            runtime.running.as_ref().map(|running| &running.setup),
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
        runtime.shutdown();
    }
}
