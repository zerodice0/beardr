use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixListener},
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
        tokio::time::timeout(Duration::from_secs(5), async {
            while !dir.join("ctl.sock").exists() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "gateway exited before binding"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        child
    }

    fn default_path(&self) -> PathBuf {
        use sha2::Digest;
        let hash = sha2::Sha256::digest(self.path("plugin-config").as_os_str().as_encoded_bytes());
        self.path(&format!(".beardr-{}", hex::encode(&hash[..6])))
    }
}

async fn finish(child: Child) -> std::process::Output {
    tokio::time::timeout(Duration::from_secs(5), child.wait_with_output())
        .await
        .unwrap()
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
        assert!(text.contains("Warning:") && text.contains("0.9.x") && text.contains("0.10.2"));
        assert_eq!(
            text.contains("Open Phone setup in herdr to see the address and QR code."),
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
async fn frontend_build_reports_address_and_setup_only_after_success() {
    use axum::{routing::get, Json, Router};
    use serde_json::json;
    use sha2::Digest;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let fixture = Fixture::new("0.9.5");
    fs::create_dir(fixture.path("frontend")).unwrap();
    let npm = fixture.path("npm");
    fs::write(
        &npm,
        "#!/bin/sh\n[ \"$1\" != run ] || [ \"$FAIL_BUILD\" != 1 ]\n",
    )
    .unwrap();
    fs::set_permissions(&npm, fs::Permissions::from_mode(0o700)).unwrap();
    let plugin = "io.github.zerodice0.beardr";
    let settings = fixture.path("config/herdr/plugins/config").join(plugin);
    fs::create_dir_all(&settings).unwrap();
    let config = settings.join("env");
    let local_socket = fixture.path("local.sock");
    fs::write(
        &config,
        format!(
            "BEARDR_HTTPS_PORT=8443\nBEARDR_TAILSCALED_SOCKET={}\n",
            local_socket.display()
        ),
    )
    .unwrap();
    fs::set_permissions(config, fs::Permissions::from_mode(0o600)).unwrap();
    let key = fixture.path("state/herdr/plugins").join(plugin);
    let hash = sha2::Sha256::digest(key.as_os_str().as_encoded_bytes());
    let backend = fixture.path(&format!(".beardr-{}/http.sock", hex::encode(&hash[..6])));
    let listener = tokio::net::UnixListener::bind(&local_socket).unwrap();
    let serve_config = json!({
        "TCP":{"8443":{"HTTPS":true}},
        "Web":{"pc.example.ts.net:8443":{"Handlers":{"/":{"Proxy":format!("unix:{}", backend.display())}}}},
    });
    let queries = Arc::new(AtomicUsize::new(0));
    let status_queries = Arc::clone(&queries);
    let routes = Router::new()
        .route(
            "/localapi/v0/status",
            get(move || async move {
                status_queries.fetch_add(1, Ordering::Relaxed);
                Json(json!({"BackendState":"Running", "Self":{"DNSName":"pc.example.ts.net."}}))
            }),
        )
        .route(
            "/localapi/v0/serve-config",
            get(move || async move { Json(serve_config) }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    // A managed herdr build has no plugin runtime environment or herdr socket.
    let build = |fail: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_beardr-gateway"));
        cmd.env_clear()
            .env("HOME", fixture.root.path())
            .env("XDG_CONFIG_HOME", fixture.path("config"))
            .env("XDG_STATE_HOME", fixture.path("state"))
            .env("PATH", fixture.root.path())
            .env("FAIL_BUILD", if fail { "1" } else { "0" })
            .current_dir(fixture.root.path())
            .kill_on_drop(true)
            .arg("frontend-build");
        cmd
    };
    let failed = build(true).output().await.unwrap();
    let looked_up_on_failure = queries.load(Ordering::Relaxed);
    let built = build(false).output().await.unwrap();
    server.abort();
    let _ = server.await;
    let offline = build(false).output().await.unwrap();

    assert!(!failed.status.success() && failed.stdout.is_empty());
    assert_eq!(looked_up_on_failure, 0);
    assert!(built.status.success(), "{built:?}");
    assert!(offline.status.success(), "{offline:?}");
    let hint = format!("On this PC, open the Phone setup plugin action in herdr to see the address and QR code.\n{}\n", phone_hint());
    assert_eq!(
        String::from_utf8(built.stdout).unwrap(),
        format!("Phone address: https://pc.example.ts.net:8443\n{hint}")
    );
    assert_eq!(String::from_utf8(offline.stdout).unwrap(), hint);
    assert!(!key.exists() && !backend.exists());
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
        Duration::from_secs(3),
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
