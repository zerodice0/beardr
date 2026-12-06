use super::*;
use axum::{
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

const HOST: &str = "pc.example.ts.net";
const QR: &str = "test_qr_secret_without_real_data";

#[tokio::test]
async fn phone_confirms_starts_applies_then_verifies_before_issuing_and_revoking_qr() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    fs::write(root.join("index.html"), "fixture").unwrap();
    let local = UnixListener::bind(root.join("local.sock")).unwrap();
    let config = Config {
        state,
        plugin_state_dir: None,
        devices: root.join("devices.json"),
        serve: ServeAddressConfig {
            local: LocalApi(root.join("local.sock")),
            port: None,
        },
        daemon_uid: nix::unistd::geteuid().as_raw(),
        dist: root.into(),
        pi_dir: root.into(),
        home: root.into(),
        herdr: crate::host::Herdr {
            binary: "unused".into(),
            socket: root.join("herdr.sock"),
            label: "fixture".into(),
            remote: None,
        },
        machines: crate::machines::Policy {
            file: None,
            env_override: None,
        },
    };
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
                "qr" => {
                    control_events.lock().unwrap().push("qr");
                    QR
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
async fn auto_open_requires_a_readable_snapshot_without_a_current_or_old_route() {
    let dir = tempfile::tempdir().unwrap();
    let backend = dir.path().join("http.sock");
    let serve = ServeAddressConfig {
        local: LocalApi(dir.path().join("local.sock")),
        port: None,
    };
    assert!(!should_auto_open(&serve, &backend).await.unwrap());
    let old = configure_free_port(
        Value::Null,
        &format!("{HOST}:443"),
        443,
        "unix:/old/http.sock",
    );
    let current = configure_free_port(
        Value::Null,
        &format!("{HOST}:8443"),
        8443,
        &backend_target(&backend).unwrap(),
    );
    for (status, cfg, should_open) in [
        (StatusCode::OK, Value::Null, true),
        (StatusCode::OK, old, false),
        (StatusCode::OK, current, false),
        (StatusCode::OK, json!({"Web":52}), false),
        (StatusCode::FORBIDDEN, Value::Null, false),
    ] {
        let listener = UnixListener::bind(&serve.local.0).unwrap();
        // No status route: lack of login or certificates must not hide an existing route.
        let routes = Router::new().route(
            SERVE_CONFIG_PATH,
            get(move || async move { (status, Json(cfg)) }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        assert_eq!(
            should_auto_open(&serve, &backend).await.unwrap(),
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
