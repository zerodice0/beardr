use std::{
    fs,
    os::unix::{
        fs::{symlink, PermissionsExt},
        net::UnixListener,
    },
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use tokio::process::{Child, Command};

struct Fixture {
    root: tempfile::TempDir,
    _herdr: UnixListener,
}

impl Fixture {
    fn new(version: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let herdr = UnixListener::bind(root.path().join("herdr.sock")).unwrap();
        let bin = root.path().join("herdr");
        fs::write(
            &bin,
            format!("#!/bin/sh\nprintf '%s\\n' 'herdr {version}'\n"),
        )
        .unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            root,
            _herdr: herdr,
        }
    }

    fn path(&self, suffix: &str) -> PathBuf {
        self.root.path().join(suffix)
    }

    fn command(&self, action: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_beardr-gateway"));
        cmd.env_clear()
            .env("HOME", self.root.path())
            .env("HERDR_PLUGIN_CONFIG_DIR", self.path("plugin-config"))
            .env("BEARDR_HERDR_SOCKET", self.path("herdr.sock"))
            .env("BEARDR_HERDR_BIN", self.path("herdr"))
            .env("BEARDR_TAILSCALED_SOCKET", self.path("no-tailscaled.sock"))
            .arg(action)
            .kill_on_drop(true);
        cmd
    }

    async fn run(&self, custom_state: bool) -> Child {
        let mut cmd = self.command("run");
        if custom_state {
            cmd.env("BEARDR_STATE_DIR", self.path("sockets"));
        }
        let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
        let dir = if custom_state {
            self.path("sockets")
        } else {
            self.default_path()
        };
        wait_until_bound(&mut child, &dir.join("ctl.sock")).await;
        child
    }

    fn default_path(&self) -> PathBuf {
        use sha2::Digest;
        let hash = sha2::Sha256::digest(self.path("plugin-config").as_os_str().as_encoded_bytes());
        self.path(&format!(".beardr-{}", hex::encode(&hash[..6])))
    }
}

/// Upper bounds for test waits. They only guard against hangs: every wait returns as soon as
/// its condition holds, so a generous value does not slow passing runs. Debug startup of the
/// gateway can take several seconds on a loaded host.
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);
/// A second gateway on a stopped holder's state must fail instead of hanging on its lock.
const DUPLICATE_TIMEOUT: Duration = Duration::from_secs(15);

/// Waits for the gateway's control socket. A gateway that exits early or never binds fails the
/// test with its exit status and stderr instead of a bare timeout panic.
async fn wait_until_bound(child: &mut Child, socket: &Path) {
    let outcome = tokio::time::timeout(READY_TIMEOUT, async {
        while !socket.exists() {
            if let Some(status) = child.try_wait().unwrap() {
                return Err(format!("gateway exited before binding: {status}"));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    })
    .await;
    let problem = match outcome {
        Ok(Ok(())) => return,
        Ok(Err(problem)) => problem,
        Err(_) => format!(
            "gateway did not bind {} within {READY_TIMEOUT:?}",
            socket.display()
        ),
    };
    let _ = child.start_kill();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::io::AsyncReadExt::read_to_string(&mut pipe, &mut stderr),
        )
        .await;
    }
    panic!("{problem}\ngateway stderr:\n{stderr}");
}

async fn finish(child: Child) -> std::process::Output {
    tokio::time::timeout(EXIT_TIMEOUT, child.wait_with_output())
        .await
        .expect("gateway did not exit in time")
        .unwrap()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn cli_status_and_stop_ignore_runtime_environment_and_show_version_warning() {
    let fixture = Fixture::new("0.10.2");
    let child = fixture.run(false).await;
    let state = fixture.default_path();
    let runtime = fixture.path("runtime");
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let with_runtime = |action| {
        let mut cmd = fixture.command(action);
        cmd.env("TMPDIR", &runtime).env("XDG_RUNTIME_DIR", &runtime);
        cmd
    };
    for action in ["status", "start"] {
        let reply = with_runtime(action).output().await.unwrap();
        assert!(reply.status.success(), "{reply:?}");
        let text = String::from_utf8(reply.stdout).unwrap();
        assert!(text.contains("beardr gateway"));
        assert!(!text.contains("Serve CLI:"), "{text}");
        assert!(text.contains("Warning:") && text.contains("0.9.x") && text.contains("0.10.2"));
        assert_eq!(
            text.contains("Open beardr: Phone setup in herdr to see the address and QR code."),
            action == "status"
        );
        assert_eq!(
            text.lines().last() == Some(phone_hint().as_str()),
            action == "status"
        );
    }
    assert_eq!(mode(&state), 0o700);
    assert_eq!(mode(&state.join("http.sock")), 0o600);
    assert_eq!(mode(&state.join("ctl.sock")), 0o600);
    assert!(fs::read_dir(&runtime).unwrap().next().is_none());
    let stopped = with_runtime("stop").output().await.unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(!state.join("http.sock").exists() && !state.join("ctl.sock").exists());
    let exited = finish(child).await;
    assert!(exited.status.success(), "{exited:?}");
    assert!(String::from_utf8(exited.stderr)
        .unwrap()
        .contains("expect herdr 0.9.x"));
}

#[tokio::test]
async fn installed_gateway_diagnoses_bundled_assets_and_hints_at_the_active_path() {
    let fixture = Fixture::new("0.9.5");
    let installs = fixture
        .root
        .path()
        .canonicalize()
        .unwrap()
        .join("target/beardr-install");
    let bundle = installs.join("bundle.example");
    let dist = bundle.join("frontend/dist");
    fs::create_dir_all(&dist).unwrap();
    fs::write(dist.join("index.html"), "bundled frontend").unwrap();
    fs::write(fixture.path("herdr-plugin.toml"), "").unwrap();
    let gateway = bundle.join("beardr-gateway");
    fs::copy(env!("CARGO_BIN_EXE_beardr-gateway"), &gateway).unwrap();
    let output = Command::new(&gateway)
        .arg("phone")
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let active = installs.join("current/beardr-gateway");
    assert!(String::from_utf8_lossy(&output.stdout).contains(&active.display().to_string()));

    symlink("bundle.example", installs.join("current")).unwrap();
    let doctor = async || {
        let report = Command::new(&active)
            .env_clear()
            .env("HOME", fixture.root.path())
            .env("BEARDR_HERDR_BIN", fixture.path("herdr"))
            .env("BEARDR_HERDR_SOCKET", fixture.path("herdr.sock"))
            .env(
                "BEARDR_TAILSCALED_SOCKET",
                fixture.path("no-tailscaled.sock"),
            )
            .current_dir(fixture.root.path())
            .arg("doctor")
            .output()
            .await
            .unwrap();
        assert_eq!(report.status.code(), Some(1), "{report:?}");
        String::from_utf8(report.stdout).unwrap()
    };
    let report = doctor().await;
    assert!(
        report.lines().any(|line| line == "frontend_build: ok"),
        "{report}"
    );
    assert!(
        report
            .lines()
            .any(|line| line.starts_with("tailscale_localapi: tailscale_not_installed:")),
        "{report}"
    );
    fs::remove_file(dist.join("index.html")).unwrap();
    let report = doctor().await;
    let line = report
        .lines()
        .find(|line| line.starts_with("frontend_build: frontend_build_missing:"))
        .unwrap();
    for expected in [
        "./scripts/install-plugin.sh",
        "reinstall the plugin",
        "npm ci and npm run build",
    ] {
        assert!(line.contains(expected), "{line}");
    }
}

#[tokio::test]
async fn doctor_checks_permission_port_and_https_without_changing_serve() {
    use axum::{routing::get, Json, Router};
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    let fixture = Fixture::new("0.9.5");
    let child = fixture.run(false).await;
    let state = fixture.default_path();
    let dist = fixture.path("dist");
    fs::create_dir(&dist).unwrap();
    fs::write(dist.join("index.html"), "test frontend").unwrap();
    let local = fixture.path("local.sock");
    let listener = tokio::net::UnixListener::bind(&local).unwrap();
    let target = format!("unix:{}", state.join("http.sock").display());
    let funnel = Arc::new(AtomicBool::new(false));
    let allow_funnel = Arc::clone(&funnel);
    let denied = Arc::clone(&funnel);
    let app = Router::new()
        .route("/localapi/v0/check-prefs", axum::routing::post(move || async move {
            (if denied.load(Ordering::Relaxed) { axum::http::StatusCode::FORBIDDEN } else { axum::http::StatusCode::OK }, Json(json!({})))
        }))
        .route("/localapi/v0/status", get(|| async {
            Json(json!({"BackendState":"Running","Self":{"DNSName":"pc.example.ts.net."},"CertDomains":["pc.example.ts.net"]}))
        }))
        .route("/localapi/v0/serve-config", get(move || async move {
            Json(json!({"TCP":{"8443":{"HTTPS":true}}, "Web":{"pc.example.ts.net:8443":{"Handlers":{"/":{"Proxy":target}}}}, "AllowFunnel":{"pc.example.ts.net:8443":allow_funnel.load(Ordering::Relaxed)}}))
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut cmd = fixture.command("doctor");
    cmd.env("BEARDR_DIST_DIR", &dist)
        .env("BEARDR_TAILSCALED_SOCKET", &local);
    let passed = cmd.output().await.unwrap();
    funnel.store(true, Ordering::Relaxed);
    let bad = cmd
        .env("BEARDR_ALLOWED_MACHINES", "invalid")
        .output()
        .await
        .unwrap();
    server.abort();
    let _ = server.await;
    assert!(fixture
        .command("stop")
        .output()
        .await
        .unwrap()
        .status
        .success());
    assert!(finish(child).await.status.success());

    assert_eq!(passed.status.code(), Some(1), "{passed:?}");
    let output = String::from_utf8(passed.stdout).unwrap();
    for item in [
        "herdr_version",
        "plugin_config",
        "plugin_state",
        "gateway_running",
        "gateway_fingerprint",
        "frontend_build",
        "machine_policy",
        "tailscale_localapi",
        "tailscale_login",
        "tailscale_https",
        "tailscale_serve",
        "tailscale_serve_permission",
        "tailscale_serve_port",
    ] {
        assert!(
            output.lines().any(|line| line == format!("{item}: ok")),
            "{output}"
        );
    }
    assert!(output.contains("tailscale_https_probe: tailscale_https_probe_failed: LocalAPI did not report any address"), "{output}");
    assert!(!output.contains("tailscale_transport:"), "{output}");
    assert_eq!(bad.status.code(), Some(1));
    let output = String::from_utf8(bad.stdout).unwrap();
    assert!(
        output.contains("machine_policy: machine_policy_invalid:"),
        "{output}"
    );
    assert!(
        output.contains("tailscale_serve_port: tailscale_funnel_enabled:"),
        "{output}"
    );
    assert!(
        output.contains("tailscale_serve_permission: tailscale_serve_permission:"),
        "{output}"
    );
}

fn phone_hint() -> String {
    let binary = env!("CARGO_BIN_EXE_beardr-gateway").replace('\'', "'\\''");
    format!("For Phone setup from a terminal, run: '{binary}' phone")
}

#[tokio::test]
async fn phone_noninteractive_shows_guidance_without_loading_config() {
    let output = Command::new(env!("CARGO_BIN_EXE_beardr-gateway"))
        .arg("phone")
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "Phone setup requires an interactive terminal. No Serve settings changed.\n{}\n",
            phone_hint()
        )
    );
}

#[tokio::test]
async fn owner_auth_cli_rejects_piped_confirmation_and_non_yes_on_a_tty() {
    use std::io::Write;

    let fixture = Fixture::new("0.9.5");
    let (reader, writer) = nix::unistd::pipe().unwrap();
    fs::File::from(writer).write_all(b"yes\n").unwrap();
    let rejected = finish(
        fixture
            .command("owner-auth")
            .arg("enable")
            .stdin(Stdio::from(reader))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    )
    .await;
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("requires an interactive terminal"));

    let pair = nix::pty::openpty(None, None).unwrap();
    let mut master = fs::File::from(pair.master);
    master.write_all(b"no\n").unwrap();
    let cancelled = finish(
        fixture
            .command("owner-auth")
            .arg("enable")
            .stdin(Stdio::from(pair.slave))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    )
    .await;
    assert!(cancelled.status.success());
    assert!(String::from_utf8_lossy(&cancelled.stdout).contains("Owner auto-auth was not changed."));
}

#[tokio::test]
async fn status_commands_warn_until_owner_disable_is_saved() {
    let fixture = Fixture::new("0.9.5");
    let state = fixture.default_path();
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let policy = state.join("owner-auth.json");
    fs::write(&policy, b"{\"enabled\":true}\n").unwrap();
    fs::set_permissions(&policy, fs::Permissions::from_mode(0o600)).unwrap();
    let child = fixture.run(false).await;
    let enabled = fixture
        .command("owner-auth")
        .arg("status")
        .output()
        .await
        .unwrap();
    assert!(enabled.status.success(), "{enabled:?}");
    assert!(String::from_utf8_lossy(&enabled.stdout).contains("Tailscale owner auto-auth: enabled"));

    let prior = state.join("saved-policy.json");
    fs::rename(&policy, &prior).unwrap();
    fs::create_dir(&policy).unwrap();
    let disable = async || {
        fixture
            .command("owner-auth")
            .arg("disable")
            .output()
            .await
            .unwrap()
    };
    let failed = disable().await;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("owner_auth_storage_unavailable"));
    fs::remove_dir(&policy).unwrap();
    fs::rename(prior, &policy).unwrap();

    let check_status = async |warning| {
        for command in ["status", "owner-auth", "doctor"] {
            let mut cmd = fixture.command(command);
            if command == "owner-auth" {
                cmd.arg("status");
            }
            let output = cmd.output().await.unwrap();
            if command != "doctor" {
                assert!(output.status.success(), "{command}: {output:?}");
            }
            let text = String::from_utf8(output.stdout).unwrap();
            let prefix = if command == "doctor" {
                "owner_auto_auth: disabled"
            } else {
                "Tailscale owner auto-auth: disabled"
            };
            let line = text
                .lines()
                .find(|l| l.starts_with(prefix))
                .unwrap_or_else(|| panic!("{command}: {text}"));
            if warning {
                assert!(line.contains("saved state is unconfirmed"), "{line}");
                assert!(line.contains("after a restart"), "{line}");
                assert!(line.contains("run owner-auth disable again"), "{line}");
            } else {
                assert_eq!(line, prefix, "{command}");
            }
        }
    };
    check_status(true).await;
    assert!(disable().await.status.success());
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(policy).unwrap()).unwrap();
    assert_eq!(saved["enabled"], false);
    check_status(false).await;
    assert!(fixture
        .command("stop")
        .output()
        .await
        .unwrap()
        .status
        .success());
    assert!(finish(child).await.status.success());
}

#[tokio::test]
async fn gateway_exits_if_socket_names_are_removed_or_replaced() {
    let fixture = Fixture::new("0.9.5");
    let state = fixture.path("sockets");
    let child = fixture.run(true).await;
    // Freeze only this fixture so a second start is attempted before the first
    // process can notice the deletion. Child::kill_on_drop also handles a panic.
    use nix::{
        libc::{kill, SIGCONT, SIGSTOP},
        sys::wait::{waitpid, WaitPidFlag, WaitStatus},
        unistd::Pid,
    };
    let pid = Pid::from_raw(child.id().unwrap().try_into().unwrap());
    // SAFETY: both calls signal the positive PID of our own unreaped child.
    assert_eq!(unsafe { kill(pid.as_raw(), SIGSTOP) }, 0);
    assert_eq!(
        waitpid(pid, Some(WaitPidFlag::WUNTRACED)).unwrap(),
        WaitStatus::Stopped(pid, nix::sys::signal::Signal::SIGSTOP)
    );
    fs::remove_dir_all(&state).unwrap();
    let duplicate = tokio::time::timeout(
        DUPLICATE_TIMEOUT,
        fixture
            .command("run")
            .env("BEARDR_STATE_DIR", &state)
            .output(),
    )
    .await;
    // SAFETY: the child observed above has stopped and remains tracked by `child`.
    assert_eq!(unsafe { kill(pid.as_raw(), SIGCONT) }, 0);
    let duplicate = duplicate.unwrap().unwrap();
    assert!(!duplicate.status.success());
    assert!(String::from_utf8(duplicate.stderr)
        .unwrap()
        .contains("gateway already running or lock unavailable"));
    let exited = finish(child).await;
    assert!(!exited.status.success());
    let stderr = String::from_utf8(exited.stderr).unwrap();
    assert!(stderr.contains("gateway socket removed or replaced"));
    assert!(!stderr.contains("Warning:"));

    let child = fixture.run(true).await;
    let http = state.join("http.sock");
    fs::rename(&http, state.join("moved.sock")).unwrap();
    let replacement = UnixListener::bind(&http).unwrap();
    let exited = finish(child).await;
    assert!(!exited.status.success());
    assert!(String::from_utf8(exited.stderr)
        .unwrap()
        .contains("gateway socket removed or replaced"));
    assert!(
        http.exists(),
        "shutdown must not remove the replacement socket"
    );
    assert!(!state.join("ctl.sock").exists());
    drop(replacement);
}
