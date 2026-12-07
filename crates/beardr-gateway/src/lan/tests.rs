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
    app.lan.lock().unwrap().shutdown(&app);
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
    app.lan.lock().unwrap().shutdown(&app);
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
    app.lan.lock().unwrap().shutdown(&app);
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
