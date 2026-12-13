use super::*;
use axum::{
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

const HOST: &str = "pc.example.ts.net";
const QR: &str = "test_qr_secret_without_real_data";

fn phone_fixture(root: &Path) -> Config {
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    fs::write(root.join("index.html"), "fixture").unwrap();
    Config {
        state,
        plugin_state_dir: None,
        devices: root.join("devices.json"),
        serve: ServeAddressConfig {
            explicit_socket: true,
            local: LocalApi(root.join("local.sock")),
            port: None,
        },
        local_pages: None,
        daemon_uid: nix::unistd::geteuid().as_raw(),
        dist: root.into(),
        executable: None,
        pi_dir: root.into(),
        home: root.into(),
        herdr_config: crate::herdr_keys::Location::Absent,
        herdr: crate::host::Herdr {
            binary: "unused".into(),
            socket: root.join("herdr.sock"),
            label: "fixture".into(),
            remote: None,
            tab_focus: Default::default(),
        },
        machines: crate::machines::Policy::default(),
    }
}

#[tokio::test]
async fn phone_with_an_old_gateway_explains_how_to_restart_before_checking_serve() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = phone_fixture(dir.path());
    config.plugin_state_dir = Some(dir.path().join("plugin-state"));
    let control = UnixListener::bind(config.control()).unwrap();
    let current = fingerprint().await.unwrap();
    let old = if current == "0".repeat(64) { '1' } else { '0' };
    let old = old.to_string().repeat(64);
    let server = tokio::spawn(async move {
        let (mut stream, _) = control.accept().await.unwrap();
        let mut command = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut command)
            .await
            .unwrap();
        assert_eq!(command, "status\n");
        stream
            .write_all(format!("running {old}\n").as_bytes())
            .await
            .unwrap();
    });
    let mut output = Vec::new();
    let error = phone_with_io(
        &config,
        false,
        true,
        &mut &b""[..],
        &mut output,
        async |_: &Config| panic!("must not try to start over the old gateway"),
        async |_: &PhoneEndpoint, _: &Path, _: &Path| panic!("must not probe HTTPS"),
    )
    .await
    .unwrap_err();
    assert!(output.is_empty(), "{output:?}");
    let hint = error.to_string();
    assert!(hint.starts_with("Restart the gateway:"), "{hint}");
    for action in ["stop", "start"] {
        assert!(
            hint.contains(&format!(
                "`herdr plugin action invoke {action} --plugin {PLUGIN}`"
            )),
            "{hint}"
        );
    }
    assert_eq!(error.downcast_ref::<Issue>().unwrap().code, BUILD.code);
    server.await.unwrap();

    config.plugin_state_dir = None;
    config.executable = Some(PathBuf::from("/fixture's path/beardr-gateway"));
    let hint = check_phone_gateway_build(&config, "-", &current)
        .unwrap_err()
        .to_string();
    assert!(
        hint.contains("`'/fixture'\\''s path/beardr-gateway' stop`"),
        "{hint}"
    );
    assert!(
        hint.contains("`'/fixture'\\''s path/beardr-gateway' start`"),
        "{hint}"
    );
    check_phone_gateway_build(&config, &current, &current).unwrap();
}

#[tokio::test]
async fn phone_confirms_starts_applies_then_verifies_before_issuing_and_revoking_qr() {
    let dir = tempfile::tempdir().unwrap();
    let config = phone_fixture(dir.path());
    let local = UnixListener::bind(&config.serve.local.0).unwrap();
    let applied = Arc::new(Mutex::new(Value::Null));
    let events = Arc::new(Mutex::new(Vec::new()));
    let listener = UnixListener::bind(config.control()).unwrap();
    let control_events = events.clone();
    let control = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut cmd = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut cmd)
                .await
                .unwrap();
            let response = match cmd.trim_end() {
                "status" => "stopped",
                cmd if cmd == format!("qr https://{HOST}") => {
                    control_events.lock().unwrap().push("qr");
                    QR
                }
                cmd if cmd == format!("code https://{HOST}") => {
                    control_events.lock().unwrap().push("code");
                    "012345"
                }
                cmd if cmd == format!("qr-revoke {QR}") => {
                    control_events.lock().unwrap().push("revoke");
                    "ok"
                }
                _ => panic!("unexpected control command"),
            };
            stream
                .write_all(format!("{response}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let snapshot = applied.clone();
    let serve = applied.clone();
    let write_events = events.clone();
    let check_events = events.clone();
    let target = backend_target(&config.backend()).unwrap();
    let routes = Router::new()
        .route("/localapi/v0/status", get(|| async {
            Json(json!({"BackendState":"Running", "Self":{"DNSName":HOST,"TailscaleIPs":["100.64.0.7"]},"CertDomains":[HOST]}))
        }))
        .route("/localapi/v0/check-prefs", post(move || async move {
            check_events.lock().unwrap().push("check-prefs");
            Json(json!({}))
        }))
        .route(SERVE_CONFIG_PATH, get(move || async move {
            ([("etag", "snapshot")], Json(serve.lock().unwrap().clone()))
        }).post(move |headers: HeaderMap, Json(value): Json<Value>| async move {
            assert_eq!(headers["if-match"], "snapshot");
            assert_eq!(value["Web"][format!("{HOST}:443")]["Handlers"]["/"]["Proxy"], target);
            write_events.lock().unwrap().push("apply");
            *applied.lock().unwrap() = value;
            StatusCode::OK
        }));
    let server = tokio::spawn(async move { axum::serve(local, routes).await.unwrap() });
    for (answers, verified, expected, error) in [
        ("no\n\n", true, vec!["check-prefs"], false),
        (
            "yes\n\n",
            false,
            vec!["check-prefs", "start", "apply", "verify"],
            true,
        ),
        ("\n", true, vec!["start", "verify", "qr", "revoke"], false),
        (
            "cod\nCODE\n\n",
            true,
            vec!["start", "verify", "qr", "code", "revoke"],
            false,
        ),
        (
            "yes\n\n",
            true,
            vec!["check-prefs", "start", "apply", "verify", "qr", "revoke"],
            false,
        ),
    ] {
        if verified && answers.starts_with("yes") {
            *snapshot.lock().unwrap() = Value::Null;
        }
        let mut input = answers.as_bytes();
        let mut output = Vec::new();
        let result = phone_with_io(
            &config,
            false,
            true,
            &mut input,
            &mut output,
            async |_: &Config| {
                events.lock().unwrap().push("start");
                Ok(())
            },
            async |endpoint: &PhoneEndpoint, _: &Path, _: &Path| {
                assert_eq!(endpoint.ips, vec!["100.64.0.7".parse::<IpAddr>().unwrap()]);
                events.lock().unwrap().push("verify");
                if verified {
                    Ok(())
                } else {
                    Err(TS_VERIFY.into())
                }
            },
        )
        .await;
        assert_eq!(result.is_err(), error, "{result:?}");
        assert_eq!(std::mem::take(&mut *events.lock().unwrap()), expected);
        let output = String::from_utf8(output).unwrap();
        assert_eq!(
            output.contains("Scan this QR code"),
            expected.contains(&"qr")
        );
        if expected.contains(&"code") {
            assert!(output.contains("Unrecognized input. Type code or press Enter."));
            assert!(output.contains("Manual entry code: 012345"));
            assert!(output.contains("Press Enter to close.") && input.is_empty());
        }
        if answers.starts_with("no") {
            assert!(output.contains("No Serve settings changed.\nPress Enter to close."));
            assert!(input.is_empty());
        }
        if error {
            assert!(output.contains("tailscale serve --https=443 off"));
        }
    }
    server.abort();
    control.abort();
}

#[tokio::test]
async fn auto_open_explains_unconfigured_routes_but_skips_the_current_route() {
    let dir = tempfile::tempdir().unwrap();
    let backend = dir.path().join("http.sock");
    let serve = ServeAddressConfig {
        explicit_socket: true,
        local: LocalApi(dir.path().join("local.sock")),
        port: None,
    };
    let cli = || crate::serve_cli::Cli::select_for_setup(&serve, backend.parent());
    assert!(should_auto_open(&serve, &backend, cli()).await.unwrap()); // Missing LocalAPI.
    drop(UnixListener::bind(&serve.local.0).unwrap()); // Stopped daemon left its socket.
    assert!(should_auto_open(&serve, &backend, cli()).await.unwrap());
    fs::remove_file(&serve.local.0).unwrap();
    let old = configure_free_port(
        Value::Null,
        &format!("{HOST}:443"),
        443,
        "unix:/tmp/.beardr-123456789abc/http.sock",
    );
    let target = backend_target(&backend).unwrap();
    let current = configure_free_port(Value::Null, &format!("{HOST}:8443"), 8443, &target);
    let non_default = configure_free_port(Value::Null, &format!("{HOST}:9443"), 9443, &target);
    let logged_out = json!({"BackendState":"NeedsLogin"});
    let no_https = json!({"BackendState":"Running", "Self":{"DNSName":HOST}});
    let ready = json!({"BackendState":"Running", "Self":{"DNSName":HOST},"CertDomains":[HOST]});
    for (node, status, cfg, should_open) in [
        (logged_out.clone(), StatusCode::OK, Value::Null, true),
        (no_https.clone(), StatusCode::OK, Value::Null, true),
        (ready.clone(), StatusCode::OK, old, true),
        (logged_out, StatusCode::OK, current, false),
        (no_https, StatusCode::OK, non_default, false),
        (ready.clone(), StatusCode::OK, json!({"Web":52}), true),
        (ready, StatusCode::FORBIDDEN, Value::Null, true),
    ] {
        let listener = UnixListener::bind(&serve.local.0).unwrap();
        let routes = Router::new()
            .route(
                "/localapi/v0/status",
                get(move || async move { Json(node) }),
            )
            .route(
                SERVE_CONFIG_PATH,
                get(move || async move { (status, Json(cfg)) }),
            );
        let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        assert_eq!(
            should_auto_open(&serve, &backend, cli()).await.unwrap(),
            should_open
        );
        task.abort();
        let _ = task.await;
        fs::remove_file(&serve.local.0).unwrap();
    }
}

fn tls_fixture() -> (openssl::ssl::SslAcceptor, reqwest::Certificate) {
    use openssl::{
        asn1::Asn1Time,
        hash::MessageDigest,
        pkey::PKey,
        rsa::Rsa,
        ssl::{SslAcceptor, SslMethod},
        x509::{extension::SubjectAlternativeName, X509NameBuilder, X509},
    };
    let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", HOST).unwrap();
    let name = name.build();
    let mut leaf = X509::builder().unwrap();
    leaf.set_version(2).unwrap();
    leaf.set_subject_name(&name).unwrap();
    leaf.set_issuer_name(&name).unwrap();
    leaf.set_pubkey(&key).unwrap();
    leaf.set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    leaf.set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    let san = SubjectAlternativeName::new()
        .dns(HOST)
        .build(&leaf.x509v3_context(None, None))
        .unwrap();
    leaf.append_extension(san).unwrap();
    leaf.sign(&key, MessageDigest::sha256()).unwrap();
    let leaf = leaf.build();
    let certificate = reqwest::Certificate::from_der(&leaf.to_der().unwrap()).unwrap();
    let mut tls = SslAcceptor::mozilla_intermediate(SslMethod::tls_server()).unwrap();
    tls.set_servername_callback(|ssl, _| {
        assert_eq!(
            ssl.servername(openssl::ssl::NameType::HOST_NAME),
            Some(HOST)
        );
        Ok(())
    });
    tls.set_certificate(&leaf).unwrap();
    tls.set_private_key(&key).unwrap();
    (tls.build(), certificate)
}

#[tokio::test]
async fn https_probe_connects_to_localapi_ip_with_sni_retries_and_rejects_a_reflected_key() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), "fixture").unwrap();
    let socket = dir.path().join("ctl.sock");
    let control = UnixListener::bind(&socket).unwrap();
    let ctl = tokio::spawn(async move {
        for attempt in 1..=3 {
            let (mut stream, _) = control.accept().await.unwrap();
            let mut cmd = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut cmd)
                .await
                .unwrap();
            assert_eq!(cmd, "probe\n");
            stream
                .write_all(format!("{attempt:032x} {:032x}\n", attempt + 3).as_bytes())
                .await
                .unwrap();
        }
    });
    let (tls, cert) = tls_fixture();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    let https = tokio::spawn(async move {
        let mut tls = tls;
        for attempt in 1..=3 {
            let (tcp, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let tcp = tcp.into_std().unwrap();
            tcp.set_nonblocking(false).unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            tcp.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
            tls = tokio::task::spawn_blocking(move || {
                use sha2::{Digest, Sha256};
                let mut channel = tls.accept(tcp).unwrap();
                let mut reader = std::io::BufReader::new(&mut channel);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, format!("GET /api/build?probe={attempt:032x} HTTP/1.1\r\n"));
                while !line.is_empty() && line != "\r\n" {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                }
                let status = if attempt == 1 { "503 Service Unavailable" } else { "200 OK" };
                let nonce = if attempt == 3 { attempt } else { attempt + 3 };
                let body = json!({"id":hex::encode(Sha256::digest(b"fixture")),"nonce":format!("{nonce:032x}")}).to_string();
                write!(channel, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                channel.shutdown().ok();
                tls
            }).await.unwrap();
        }
    });
    let endpoint = PhoneEndpoint {
        host: HOST.into(),
        port: local.port(),
        ips: vec![local.ip()],
    };
    let builder = || reqwest::Client::builder().add_root_certificate(cert.clone());
    verify_phone_url_with_client(&endpoint, dir.path(), &socket, builder(), 2)
        .await
        .unwrap();
    let error = verify_phone_url_with_client(&endpoint, dir.path(), &socket, builder(), 1)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("did not prove"));
    https.await.unwrap();
    ctl.await.unwrap();
}

#[tokio::test]
async fn doctor_verifies_https_and_warns_about_write_permission_only_on_a_healthy_route() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = root.join("state");
    private_directory(&state).unwrap();
    fs::write(root.join("index.html"), "fixture").unwrap();
    let herdr = root.join("herdr");
    fs::write(&herdr, "#!/bin/sh\nprintf 'herdr 0.9.5\\n'\n").unwrap();
    fs::set_permissions(&herdr, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = state.join("ctl.sock");
    let control = UnixListener::bind(&socket).unwrap();
    let auth = Arc::new(Mutex::new(
        crate::auth::Auth::load(state.join("devices.json")).unwrap(),
    ));
    let registered = auth.clone();
    let fingerprint = fingerprint().await.unwrap();
    let unknown_build = Arc::new(AtomicBool::new(false));
    let report_unknown_build = unknown_build.clone();
    let owner_enabled = Arc::new(AtomicBool::new(false));
    let report_owner_enabled = owner_enabled.clone();
    let ctl = tokio::spawn(async move {
        loop {
            let (mut stream, _) = control.accept().await.unwrap();
            let mut cmd = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut cmd)
                .await
                .unwrap();
            let response = match cmd.as_str() {
                "status\n" if report_unknown_build.load(Ordering::Relaxed) => "running -".into(),
                "status\n" if report_owner_enabled.load(Ordering::Relaxed) => {
                    format!("running {fingerprint}\nTailscale owner auto-auth: enabled")
                }
                "status\n" => format!("running {fingerprint}\nTailscale owner auto-auth: disabled"),
                "lan-status\n" => serde_json::to_string(&crate::lan::Status::Off(
                    crate::lan::OffReason::GatewayStarted,
                ))
                .unwrap(),
                "probe\n" => registered
                    .lock()
                    .unwrap()
                    .issue_probe(std::time::Instant::now())
                    .unwrap(),
                _ => panic!("unexpected doctor control command"),
            };
            stream
                .write_all(format!("{response}\n").as_bytes())
                .await
                .unwrap();
        }
    });

    let (tls, cert) = tls_fixture();
    let https = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = https.local_addr().unwrap();
    let https_task = tokio::spawn(async move {
        for _ in 0..2 {
            let (tcp, _) = tokio::time::timeout(Duration::from_secs(15), https.accept())
                .await
                .unwrap()
                .unwrap();
            let tcp = tcp.into_std().unwrap();
            tcp.set_nonblocking(false).unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            tcp.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
            let (auth, tls) = (auth.clone(), tls.clone());
            tokio::task::spawn_blocking(move || {
                let mut channel = tls.accept(tcp).unwrap();
                let mut reader = std::io::BufReader::new(&mut channel);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let key = line
                    .strip_prefix("GET /api/build?probe=")
                    .unwrap()
                    .strip_suffix(" HTTP/1.1\r\n")
                    .unwrap();
                let nonce = auth
                    .lock()
                    .unwrap()
                    .take_probe(key, std::time::Instant::now())
                    .unwrap();
                while !line.is_empty() && line != "\r\n" {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                }
                let body =
                    json!({"id":hex::encode(Sha256::digest(b"fixture")),"nonce":nonce}).to_string();
                write!(
                    channel,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                channel.shutdown().ok();
            })
            .await
            .unwrap();
        }
    });

    let local_path = root.join("local.sock");
    let listener = UnixListener::bind(&local_path).unwrap();
    let deny = Arc::new(AtomicBool::new(false));
    let absent = Arc::new(AtomicBool::new(false));
    let deny_write = deny.clone();
    let no_route = absent.clone();
    let configured = configure_free_port(
        Value::Null,
        &format!("{HOST}:{}", addr.port()),
        addr.port(),
        &backend_target(&state.join("http.sock")).unwrap(),
    );
    let routes = Router::new()
        .route("/localapi/v0/status", get(move || async move {
            Json(json!({"BackendState":"Running","Self":{"DNSName":HOST,"TailscaleIPs":[addr.ip()]},"CertDomains":[HOST]}))
        }))
        .route("/localapi/v0/check-prefs", post(move || async move {
            (if deny_write.load(Ordering::Relaxed) { StatusCode::FORBIDDEN } else { StatusCode::OK }, Json(json!({})))
        }))
        .route(SERVE_CONFIG_PATH, get(move || async move {
            ([("etag", "snapshot")], Json(if no_route.load(Ordering::Relaxed) { Value::Null } else { configured }))
        }));
    let local = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let vars = HashMap::from([
        ("HOME", root.as_os_str().to_owned()),
        ("BEARDR_STATE_DIR", state.into_os_string()),
        ("BEARDR_DIST_DIR", root.as_os_str().to_owned()),
        ("BEARDR_TAILSCALED_SOCKET", local_path.into_os_string()),
        ("BEARDR_HERDR_BIN", herdr.into_os_string()),
        ("BEARDR_HTTPS_PORT", OsString::from(addr.port().to_string())),
    ]);
    let run = async || {
        crate::diagnostic::doctor_with(
            |key| vars.get(key).cloned(),
            async |endpoint, dist, control| {
                let builder = reqwest::Client::builder().add_root_certificate(cert.clone());
                verify_phone_url_with_client(endpoint, dist, control, builder, 1).await
            },
        )
        .await
    };

    let report = run().await;
    assert_eq!(report.exit_code(), 0, "{}", report.output);
    assert_eq!(report.output.lines().count(), 20, "{}", report.output);
    assert!(report.output.contains("app_push_relay: "));
    assert!(report.output.contains("owner_auto_auth: disabled"));
    assert!(report.output.contains("proxy_listener: disabled"));
    assert!(report
        .output
        .contains("lan_listener: disabled: off by default after gateway start or restart"));
    assert!(
        report.output.lines().all(|line| line.ends_with(": ok")
            || line.starts_with("lan_addresses: ")
            || line.starts_with("lan_listener: disabled: ")
            || line.starts_with("app_push_relay: ")
            || matches!(
                line,
                "owner_auto_auth: disabled" | "proxy_listener: disabled"
            )),
        "{}",
        report.output
    );
    assert!(report.output.contains("tailscale_https_probe: ok"));

    deny.store(true, Ordering::Relaxed);
    owner_enabled.store(true, Ordering::Relaxed);
    let report = run().await;
    assert!(report.output.contains("owner_auto_auth: enabled; warning:"));
    assert_eq!(report.exit_code(), 0, "{}", report.output);
    assert!(report.output.contains("tailscale_https_probe: ok"));
    assert!(report
        .output
        .contains("tailscale_serve_permission: warning: tailscale_serve_permission:"));

    absent.store(true, Ordering::Relaxed);
    unknown_build.store(true, Ordering::Relaxed);
    let report = run().await;
    assert_eq!(report.exit_code(), 1, "{}", report.output);
    let build = report
        .output
        .lines()
        .find(|line| line.starts_with("gateway_fingerprint: gateway_fingerprint_mismatch:"))
        .unwrap_or_else(|| panic!("{}", report.output));
    for hint in [
        "`beardr: Stop gateway`",
        "`beardr: Start gateway`",
        "`herdr plugin action invoke stop --plugin io.github.zerodice0.beardr`",
        "`herdr plugin action invoke start --plugin io.github.zerodice0.beardr`",
    ] {
        assert!(build.contains(hint), "{build}");
    }
    assert!(report
        .output
        .contains("tailscale_serve: tailscale_serve_not_configured:"));
    assert!(report
        .output
        .contains("tailscale_serve_permission: tailscale_serve_permission:"));
    assert!(!report.output.contains("tailscale_https_probe:"));

    https_task.await.unwrap();
    ctl.abort();
    let _ = ctl.await;
    let report = run().await;
    assert!(report
        .output
        .contains("owner_auto_auth: unknown (gateway is not running or not reachable)"));
    local.abort();
}
