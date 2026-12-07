use super::*;
use tokio::net::TcpStream;

pub(crate) async fn fixture(app: &Arc<App>) -> (Endpoint, tokio::sync::oneshot::Sender<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let std::net::SocketAddr::V4(address) = listener.local_addr().unwrap() else {
        unreachable!()
    };
    let key = tls::load_key(&app.state_dir).unwrap();
    let (endpoint, acceptor) = tls::server(address, &key).unwrap();
    let (stop, stopped) = watch::channel(());
    let (change, changed) = tokio::sync::oneshot::channel();
    let app = app.clone();
    let live = endpoint.clone();
    let mut runtime = app.lan.lock().unwrap();
    let owner = Arc::downgrade(&app);
    let router = web::router(app.clone());
    let task = tokio::spawn(async move {
        let reason = run(
            listener,
            live,
            key,
            acceptor,
            stopped.clone(),
            router,
            async {
                let _ = changed.await;
                OffReason::NetworkChanged
            },
        )
        .await;
        if let Some(app) = owner.upgrade() {
            app.lan.lock().unwrap().finish(&app, &stopped, reason);
        }
    });
    runtime.running = Some(Running {
        endpoint: endpoint.clone(),
        stop,
        task,
    });
    (endpoint, change)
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
