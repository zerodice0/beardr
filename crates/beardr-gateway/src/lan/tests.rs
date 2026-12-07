use super::*;
use tokio::net::TcpStream;

pub(crate) struct TestNetwork {
    pub index: Arc<std::sync::atomic::AtomicU32>,
    pub events: tokio::sync::mpsc::UnboundedSender<Event>,
    pub snapshots: tokio::sync::mpsc::UnboundedReceiver<u32>,
}

pub(crate) enum Event {
    Notification,
    Disconnected,
    Failure,
    Panic,
}

pub(crate) async fn fixture(app: &Arc<App>) -> (Endpoint, TestNetwork) {
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::sync::{mpsc, Mutex};
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let (events, changed) = mpsc::unbounded_channel();
    let changed = Arc::new(Mutex::new(changed));
    let (observed, snapshots) = mpsc::unbounded_channel();
    let index = Arc::new(AtomicU32::new(1));
    let read_index = index.clone();
    let endpoint = start_monitored(
        app,
        address,
        move |_| {
            let changed = changed.clone();
            async move {
                match changed.lock().await.recv().await {
                    Some(Event::Notification) => Ok(network::Event::Recheck),
                    Some(Event::Disconnected) => Ok(network::Event::Disconnected),
                    Some(Event::Panic) => panic!("test listener panic"),
                    Some(Event::Failure) | None => bail!("test network monitor failed"),
                }
            }
        },
        move || {
            let index = read_index.load(Ordering::Relaxed);
            let _ = observed.send(index);
            std::future::ready(Ok(Some(network::test_snapshot(index))))
        },
    )
    .await
    .unwrap();
    (
        endpoint,
        TestNetwork {
            index,
            events,
            snapshots,
        },
    )
}

pub(crate) async fn connect(
    endpoint: &Endpoint,
) -> io::Result<tokio_rustls::client::TlsStream<TcpStream>> {
    tls::client(&endpoint.spki)
        .unwrap()
        .connect(
            rustls::pki_types::ServerName::IpAddress(IpAddr::V4(*endpoint.address.ip()).into()),
            TcpStream::connect(endpoint.address).await?,
        )
        .await
}

#[test]
fn address_rejects_everything_outside_rfc1918() {
    for address in [
        "0.0.0.0",
        "127.0.0.1",
        "169.254.1.2",
        "100.64.0.1",
        "192.0.2.1",
        "172.32.0.1",
        "8.8.8.8",
        "localhost",
        "::ffff:192.168.1.2",
        "fc00::1",
    ] {
        assert!(private_address(address, DEFAULT_PORT).is_err(), "{address}");
    }
    for address in ["10.1.2.3", "172.16.0.1", "172.31.255.254", "192.168.1.2"] {
        assert!(private_address(address, DEFAULT_PORT).is_ok(), "{address}");
    }
    assert!(private_address("10.1.2.3", 0).is_err());
}

#[test]
fn only_an_address_in_use_error_suggests_a_different_port() {
    let address = "192.168.0.2:8443".parse().unwrap();
    let conflict = bind_error(address, io::ErrorKind::AddrInUse);
    assert!(conflict.contains("lan enable 192.168.0.2 --port <unused-port>"));
    assert_eq!(
        conflict.contains("wait a short while"),
        cfg!(target_os = "macos")
    );
    assert_eq!(
        bind_error(address, io::ErrorKind::AddrNotAvailable),
        "could not bind 192.168.0.2:8443"
    );
}

#[tokio::test]
async fn start_checks_assigned_private_address_and_port_through_real_monitor() {
    let dir = tempfile::tempdir().unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    assert!(start(&app, SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8443))
        .await
        .is_err());
    let addresses = addresses().unwrap();
    for address in [
        Ipv4Addr::new(10, 255, 255, 254),
        Ipv4Addr::new(172, 31, 255, 254),
    ] {
        if !addresses.contains(&address) {
            let error = start(&app, SocketAddrV4::new(address, 8443))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("not assigned"));
        }
    }
    // Opening a port on a real interface is opt-in; routine tests need only loopback.
    if std::env::var_os("BEARDR_TEST_NATIVE_LAN").is_none() {
        return;
    }
    let ip = addresses
        .first()
        .expect("no assigned private IPv4 for native LAN test");
    let occupied = TcpListener::bind((*ip, 0)).await.unwrap();
    let std::net::SocketAddr::V4(address) = occupied.local_addr().unwrap() else {
        unreachable!()
    };
    let error = start(&app, address).await.unwrap_err();
    assert!(error
        .to_string()
        .contains(&format!("beardr-gateway lan enable {ip} --port")));
    drop(occupied);
    let endpoint = start(&app, address).await.unwrap();
    let verified = tls::probe(&endpoint).await;
    shutdown(&app).await;
    verified.unwrap();
}

#[tokio::test]
async fn lan_control_client_reads_to_eof_and_rejects_oversized_reply() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ctl.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(async move {
        for reply in [vec![b'a'; 4096], vec![b'b'; 4097]] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .await
                .unwrap();
            assert_eq!(line, "lan-status\n");
            stream.write_all(&reply[..16]).await.unwrap();
            tokio::task::yield_now().await;
            stream.write_all(&reply[16..]).await.unwrap();
        }
    });
    assert_eq!(
        crate::ask_at(&path, "lan-status").await.unwrap().len(),
        4096
    );
    let error = crate::ask_at(&path, "lan-status").await.unwrap_err();
    assert!(format!("{error:#}").contains("LAN response too large"));
    server.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn running_listener_renews_the_certificate_without_changing_its_pin() {
    let dir = tempfile::tempdir().unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    let (endpoint, _network) = fixture(&app).await;
    async fn certificate(endpoint: &Endpoint) -> Vec<u8> {
        connect(endpoint)
            .await
            .unwrap()
            .get_ref()
            .1
            .peer_certificates()
            .unwrap()[0]
            .to_vec()
    }
    let before = certificate(&endpoint).await;
    tokio::time::advance(RENEW_INTERVAL).await;
    let after = certificate(&endpoint).await;
    shutdown(&app).await;
    assert_ne!(before, after);
}

#[tokio::test]
async fn lan_times_out_a_tls_client_that_does_not_complete_http_headers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    let (endpoint, _network) = fixture(&app).await;
    let mut stream = connect(&endpoint).await.unwrap();
    stream
        .write_all(b"GET /api/build HTTP/1.1\r\nHost: ")
        .await
        .unwrap();
    let result = timeout(
        proxy::HEADER_TIMEOUT + Duration::from_secs(2),
        stream.read(&mut [0; 1]),
    )
    .await;
    shutdown(&app).await;
    assert!(!result.unwrap().is_ok_and(|bytes| bytes > 0));
}

#[test]
fn connection_limits_hold_until_the_connection_is_dropped() {
    let mut limits = ConnectionLimits::default();
    let ip = |id| IpAddr::V4(Ipv4Addr::new(192, 168, 0, id));
    let mut slots: Vec<_> = (0..MAX_CONNECTIONS_PER_IP)
        .map(|_| limits.admit(ip(1)).unwrap())
        .collect();
    assert!(limits.admit(ip(1)).is_none());
    for id in 2..=16 {
        slots.extend((0..MAX_CONNECTIONS_PER_IP).map(|_| limits.admit(ip(id)).unwrap()));
    }
    assert_eq!(slots.len(), proxy::MAX_CONNECTIONS);
    assert!(limits.admit(ip(17)).is_none());
    drop(slots.pop());
    assert!(limits.admit(ip(17)).is_some());
}

#[test]
fn android_lan_qr_vector_matches_gateway_output() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../frontend/tests/fixtures/lan-qr.json"
    ))
    .unwrap();
    let endpoint = Endpoint {
        address: private_address("192.168.1.2", DEFAULT_PORT).unwrap(),
        spki: fixture["fp"].as_str().unwrap().to_owned(),
    };
    assert_eq!(endpoint.origin(), fixture["u"].as_str().unwrap());
    assert_eq!(
        endpoint.qr(fixture["c"].as_str().unwrap()),
        fixture["qr"].as_str().unwrap()
    );
}

#[test]
fn key_persists_across_renewal_and_qr_has_only_wire_fields() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let address = private_address("192.168.1.2", DEFAULT_PORT).unwrap();
    let app = web::tests::default_app(dir.path(), dir.path().join("herdr.sock"));
    let key = tls::load_key(dir.path()).unwrap();
    let (old, _) = tls::server(address, &key).unwrap();
    let new_key = tls::load_key(dir.path()).unwrap();
    let (new, _) = tls::server(address, &new_key).unwrap();
    assert_eq!(old, new);
    let (moved, _) = tls::server(private_address("10.1.2.3", 443).unwrap(), &new_key).unwrap();
    assert_ne!(moved.origin(), old.origin());
    assert_eq!(moved.spki, old.spki);
    let secret =
        app.auth
            .lock()
            .unwrap()
            .issue_qr_for(PathKind::Lan, Instant::now(), Some(old.origin()));
    let qr = old.qr(&secret);
    let payload = qr.strip_prefix("BEARDR-LAN1 ").unwrap();
    let decoded = URL_SAFE_NO_PAD.decode(payload).unwrap();
    assert_eq!(URL_SAFE_NO_PAD.encode(&decoded), payload);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&decoded).unwrap(),
        serde_json::json!({"u":"https://192.168.1.2:8443","c":secret,"fp":old.spki})
    );
    assert_eq!(URL_SAFE_NO_PAD.decode(&secret).unwrap().len(), 24);
    assert_eq!(secret.len(), 32);
    assert_eq!(old.spki.len(), 64);
    assert_eq!(hex::encode(hex::decode(&old.spki).unwrap()), old.spki);
    let path = dir.path().join("lan-key.der");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(tls::load_key(dir.path()).is_err());
    let real = dir.path().join("moved.key");
    std::fs::rename(&path, &real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(real, path).unwrap();
    assert!(tls::load_key(dir.path()).is_err());
}

fn identity() -> restart::Identity {
    restart::Identity {
        interface: "fixture".into(),
        netmask: Some(Ipv4Addr::new(255, 255, 255, 0)),
        gateway: Some(Ipv4Addr::new(192, 168, 1, 1)),
        mac: Some([2, 1, 2, 3, 4, 5]),
    }
}

fn saved(port: u16) -> Saved {
    Saved {
        address: SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 2), port),
        network: identity(),
    }
}

fn loopback(address: SocketAddrV4) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::LOCALHOST, address.port())
}

async fn wait_for_shutdown(mut stop: watch::Receiver<()>) -> Option<OffReason> {
    let _ = stop.changed().await;
    None
}

async fn boot(app: &Arc<App>, current: Result<Option<restart::Identity>>) {
    restore_with(
        app,
        async |ip| {
            assert_eq!(ip, *saved(DEFAULT_PORT).address.ip());
            Ok(current?.map(|id| (id, wait_for_shutdown)))
        },
        |address, monitor| launch(app, loopback(address), monitor, Activation::Restore),
    )
    .await;
}

fn expect_blocked(app: &App, expected: Blocked) {
    let status = app.lan.lock().unwrap().status();
    assert!(
        matches!(&status, Status::Off(OffReason::RestartBlocked(reason)) if *reason == expected)
    );
    assert_eq!(
        status.to_string(),
        format!("left disabled at startup: {}", expected.description())
    );
}

#[tokio::test]
async fn verified_restart_uses_the_saved_port_and_tls_key() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let before = web::tests::app(dir.path(), socket.clone());
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let saved = saved(port);
    let endpoint = launch(
        &before,
        loopback(saved.address),
        wait_for_shutdown,
        Activation::Manual {
            saved: &saved,
            generation: 0,
        },
    )
    .unwrap();
    shutdown(&before).await;
    tokio::time::timeout(Duration::from_secs(1), async {
        while TcpStream::connect(endpoint.address).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let restarted = web::tests::app(dir.path(), socket);
    boot(&restarted, Ok(Some(identity()))).await;
    let status: Status =
        serde_json::from_str(&control(&restarted, "lan-status\n").await.unwrap()).unwrap();
    assert!(matches!(&status, Status::Restored(restored) if *restored == endpoint));
    assert!(status
        .to_string()
        .contains("automatically enabled after restart on the same network"));
    let secret = control(
        &restarted,
        &format!("lan-qr {} {}\n", endpoint.origin(), endpoint.spki),
    )
    .await
    .unwrap();
    assert!(crate::auth::qr_secret_well_formed(&secret));
    let probe = endpoint.probe().await;
    assert_eq!(
        control(&restarted, "lan-disable\n").await.as_deref(),
        Some("ok")
    );
    probe.unwrap();
    assert!(restart::load(dir.path()).unwrap().is_none());
    let next = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    boot(
        &next,
        Err(anyhow::anyhow!(
            "there must be no observation without saved consent"
        )),
    )
    .await;
    assert!(matches!(
        next.lan.lock().unwrap().status(),
        Status::Off(OffReason::GatewayStarted)
    ));
}

#[tokio::test]
async fn restart_refuses_each_changed_or_unverifiable_network_field() {
    use Blocked::*;
    let dir = tempfile::tempdir().unwrap();
    let state = saved(DEFAULT_PORT);
    restart::save(dir.path(), &state).unwrap();
    for (reason, current) in [
        (Address, Ok(None)),
        (
            Interface,
            Ok(Some(restart::Identity {
                interface: "other".into(),
                ..identity()
            })),
        ),
        (
            Netmask,
            Ok(Some(restart::Identity {
                netmask: Some(Ipv4Addr::new(255, 255, 0, 0)),
                ..identity()
            })),
        ),
        (
            Gateway,
            Ok(Some(restart::Identity {
                gateway: Some(Ipv4Addr::new(192, 168, 1, 254)),
                ..identity()
            })),
        ),
        (
            GatewayMac,
            Ok(Some(restart::Identity {
                mac: Some([2, 5, 4, 3, 2, 1]),
                ..identity()
            })),
        ),
        (
            GatewayMacUnknown,
            Ok(Some(restart::Identity {
                mac: None,
                ..identity()
            })),
        ),
        (
            GatewayUnknown,
            Ok(Some(restart::Identity {
                gateway: None,
                ..identity()
            })),
        ),
        (
            NetmaskUnknown,
            Ok(Some(restart::Identity {
                netmask: None,
                ..identity()
            })),
        ),
        (
            NetworkUnknown,
            Err(anyhow::anyhow!("network observation failed")),
        ),
    ] {
        let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
        restore_with(
            &app,
            async |_| Ok(current?.map(|id| (id, ()))),
            |_, _| panic!("must not bind on {reason:?}"),
        )
        .await;
        expect_blocked(&app, reason);
    }
    let mut unverified = state;
    unverified.network.mac = None;
    restart::save(dir.path(), &unverified).unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    boot(&app, Ok(Some(identity()))).await;
    expect_blocked(&app, GatewayMacUnknown);
}

#[tokio::test]
async fn observed_network_change_clears_consent_before_the_next_restart() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let app = web::tests::app(dir.path(), socket.clone());
    let (endpoint, network) = fixture(&app).await;
    restart::save(dir.path(), &saved(endpoint.address.port())).unwrap();
    network.events.send(Event::Disconnected).unwrap();
    timeout(Duration::from_secs(2), async {
        loop {
            if matches!(
                app.lan.lock().unwrap().status(),
                Status::Off(OffReason::NetworkChanged)
            ) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    shutdown(&app).await;
    assert!(restart::load(dir.path()).unwrap().is_none());
    let next = web::tests::app(dir.path(), socket);
    boot(&next, Ok(Some(identity()))).await;
    assert!(matches!(
        next.lan.lock().unwrap().status(),
        Status::Off(OffReason::GatewayStarted)
    ));
}

#[tokio::test]
async fn restart_fails_closed_without_its_key_or_when_the_saved_port_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let state = saved(occupied.local_addr().unwrap().port());
    restart::save(dir.path(), &state).unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    boot(&app, Ok(Some(identity()))).await;
    expect_blocked(&app, Blocked::Listener);
    assert!(!dir.path().join("lan-key.der").exists());
    tls::load_key(dir.path()).unwrap();
    boot(&app, Ok(Some(identity()))).await;
    expect_blocked(&app, Blocked::PortInUse);
    let result = restart::load(dir.path()).unwrap().unwrap();
    assert_eq!(result.address, state.address);
}

#[tokio::test]
async fn restart_rejects_insecure_corrupt_or_invalid_state() {
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };
    let dir = tempfile::tempdir().unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    let path = dir.path().join("lan-restart.json");
    restart::save(dir.path(), &saved(DEFAULT_PORT)).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    boot(&app, Ok(Some(identity()))).await;
    expect_blocked(&app, Blocked::State);

    // Atomic replacement does not preserve the previous file's insecure mode.
    restart::save(dir.path(), &saved(DEFAULT_PORT)).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    fs::write(&path, vec![b' '; 4097]).unwrap();
    boot(&app, Ok(Some(identity()))).await;
    expect_blocked(&app, Blocked::State);
    fs::write(&path, "{unfinished").unwrap();
    boot(&app, Ok(Some(identity()))).await;
    expect_blocked(&app, Blocked::State);
    let mut invalid = saved(DEFAULT_PORT);
    invalid.address = loopback(invalid.address);
    restart::save(dir.path(), &invalid).unwrap();
    boot(&app, Ok(Some(identity()))).await;
    expect_blocked(&app, Blocked::State);

    restart::save(dir.path(), &saved(DEFAULT_PORT)).unwrap();
    let moved = dir.path().join("moved-consent");
    fs::rename(&path, &moved).unwrap();
    symlink(&moved, &path).unwrap();
    boot(&app, Ok(Some(identity()))).await;
    expect_blocked(&app, Blocked::State);
}

#[tokio::test(start_paused = true)]
async fn shutdown_waits_for_a_debounced_network_change_before_leaving() {
    use tokio::sync::mpsc;
    let dir = tempfile::tempdir().unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    let state = saved(DEFAULT_PORT);
    let (event, read_event) = mpsc::unbounded_channel();
    let read_event = Arc::new(tokio::sync::Mutex::new(read_event));
    let (observed, mut observation) = mpsc::unbounded_channel();
    let (snapshots, next_snapshot) = mpsc::unbounded_channel();
    let next_snapshot = Arc::new(tokio::sync::Mutex::new(next_snapshot));
    snapshots.send(1).unwrap();
    start_monitored(
        &app,
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
        move |_| {
            let (read_event, observed) = (read_event.clone(), observed.clone());
            async move {
                let event = read_event.lock().await.recv().await.unwrap();
                observed.send(()).unwrap();
                Ok(event)
            }
        },
        move || {
            let next_snapshot = next_snapshot.clone();
            async move {
                next_snapshot
                    .lock()
                    .await
                    .recv()
                    .await
                    .map(network::test_snapshot)
                    .map(Some)
                    .context("test snapshot unavailable")
            }
        },
    )
    .await
    .unwrap();
    snapshots.send(1).unwrap();
    restart::save(dir.path(), &state).unwrap();
    event.send(network::Event::Recheck).unwrap();
    observation.recv().await.unwrap();
    let stopping = {
        let app = app.clone();
        tokio::spawn(async move { shutdown(&app).await })
    };
    tokio::task::yield_now().await;
    assert!(!stopping.is_finished());
    snapshots.send(2).unwrap();
    stopping.await.unwrap();
    assert!(restart::load(dir.path()).unwrap().is_none());
    assert!(matches!(
        app.lan.lock().unwrap().status(),
        Status::Off(OffReason::NetworkChanged)
    ));
}

#[tokio::test(start_paused = true)]
async fn shutdown_retries_a_failed_removal_after_a_network_change() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    let (endpoint, network) = fixture(&app).await;
    let path = dir.path().join("lan-restart.json");
    fs::create_dir(&path).unwrap();
    assert!(app.lan.lock().unwrap().running.is_some());
    network.events.send(Event::Disconnected).unwrap();
    timeout(Duration::from_secs(1), async {
        loop {
            if matches!(
                app.lan.lock().unwrap().status(),
                Status::Off(OffReason::ConsentRemovalFailed)
            ) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(TcpStream::connect(endpoint.address).await.is_err());
    fs::remove_dir(path).unwrap();
    restart::save(dir.path(), &saved(endpoint.address.port())).unwrap();
    shutdown(&app).await;
    assert!(restart::load(dir.path()).unwrap().is_none());
}

#[tokio::test]
async fn enable_cannot_record_consent_after_a_concurrent_disable_or_failed_save() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let app = web::tests::app(dir.path(), dir.path().join("herdr.sock"));
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let state = saved(DEFAULT_PORT);
    let first_generation = app.lan.lock().unwrap().generation;
    assert_eq!(control(&app, "lan-disable\n").await.as_deref(), Some("ok"));
    let result = launch(
        &app,
        addr,
        wait_for_shutdown,
        Activation::Manual {
            saved: &state,
            generation: first_generation,
        },
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("disabled during enable"));
    assert!(restart::load(dir.path()).unwrap().is_none());

    let path = dir.path().join("lan-restart.json");
    fs::create_dir(&path).unwrap();
    let generation = app.lan.lock().unwrap().generation;
    let result = launch(
        &app,
        addr,
        wait_for_shutdown,
        Activation::Manual {
            saved: &state,
            generation,
        },
    );
    assert!(result.unwrap_err().to_string().contains("save LAN consent"));
    assert!(matches!(
        app.lan.lock().unwrap().status(),
        Status::Off(OffReason::ConsentRemovalFailed)
    ));
    assert!(app.lan.lock().unwrap().running.is_none());
    fs::remove_dir(&path).unwrap();
    shutdown(&app).await;
    assert!(restart::load(dir.path()).unwrap().is_none());
}
