use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use herdr_pairing::{
    generate_keypair, pair_with_timeout, parse_payload, public_key_fingerprint, random_token,
    serve_connection, Error, PairingOutcome, PairingPayload,
};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

struct Storage(PathBuf);
impl Storage {
    fn new() -> Self {
        let root = std::env::var_os("HERDR_PAIR_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")));
        let name = format!(
            "pairing-{}-{}",
            std::process::id(),
            STANDARD_NO_PAD
                .encode(random_token().unwrap())
                .replace('/', "_")
                .replace('+', "-")
        );
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn keys(&self) -> PathBuf {
        self.0.join("ssh").join("authorized_keys")
    }
}
impl Drop for Storage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn payload(address: std::net::SocketAddr) -> PairingPayload {
    PairingPayload {
        ssh_host: "host.example".into(),
        ssh_port: 22,
        user: "tester".into(),
        host_key_fingerprints: vec![format!("SHA256:{}", STANDARD_NO_PAD.encode([1; 32]))],
        pairing_address: address,
        token: random_token().unwrap(),
        host_label: "Test host 한글".into(),
        helper: None,
    }
}
fn exchange(
    approved: bool,
    wrong_token: bool,
    storage: &Storage,
    public: &str,
) -> (
    herdr_pairing::Result<PairingOutcome>,
    herdr_pairing::Result<PairingOutcome>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let payload = payload(listener.local_addr().unwrap());
    let mut client_payload = payload.clone();
    if wrong_token {
        client_payload.token[0] ^= 1;
    }
    let path = storage.keys();
    let host = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        serve_connection(
            &mut stream,
            &payload,
            &path,
            Instant::now() + Duration::from_secs(3),
            |fingerprint, label| {
                assert!(fingerprint.starts_with("SHA256:"));
                assert_eq!(label, "Phone test");
                Ok(approved)
            },
        )
    });
    let client = pair_with_timeout(
        &client_payload,
        public,
        "Phone test",
        Duration::from_secs(3),
    );
    (client, host.join().unwrap())
}

#[test]
fn payload_round_trip_and_fail_closed_parser() {
    let payload = payload("[::1]:12345".parse().unwrap());
    let uri = payload.to_uri().unwrap();
    assert_eq!(parse_payload(&uri).unwrap(), payload);
    for invalid in [
        uri.replace("v1?", "v2?"),
        format!("{uri}&h=evil"),
        format!("{uri}&unknown=x"),
        uri.replace("&p=22", "&p=0"),
        uri.replace("herdrpair:", "http:"),
        format!("{uri}#fragment"),
        uri.replace("h=host.example", "h=%ZZ"),
        uri.replace("h=host.example", "h=%FF"),
    ] {
        assert!(parse_payload(&invalid).is_err(), "accepted {invalid}");
    }
    assert!(!format!("{payload:?}").contains(&uri.split("&t=").nth(1).unwrap()[..20]));
}

#[test]
fn optional_helper_round_trips_and_rejects_unsafe_or_duplicate_paths() {
    let mut payload = payload("127.0.0.1:12345".parse().unwrap());
    let old_uri = payload.to_uri().unwrap();
    assert_eq!(parse_payload(&old_uri).unwrap().helper, None);
    payload.helper = Some("/opt/example/a b/'helper".into());
    let uri = payload.to_uri().unwrap();
    assert_eq!(parse_payload(&uri).unwrap(), payload);
    assert!(parse_payload(&format!("{uri}&helper=%2Fduplicate")).is_err());
    for helper in ["relative", "", "/bad\npath"] {
        payload.helper = Some(helper.into());
        assert!(payload.to_uri().is_err());
    }
    assert!(parse_payload(&format!("{old_uri}&helper=relative")).is_err());
}

#[test]
fn generated_keypair_is_ed25519_and_fingerprints_match() {
    let (private, public) = generate_keypair("Phone").unwrap();
    let key = ssh_key::PrivateKey::from_openssh(&private).unwrap();
    assert_eq!(key.algorithm(), ssh_key::Algorithm::Ed25519);
    assert_eq!(key.public_key().to_openssh().unwrap(), public);
    assert_eq!(
        public_key_fingerprint(&public).unwrap(),
        key.public_key()
            .fingerprint(ssh_key::HashAlg::Sha256)
            .to_string()
    );
    assert!(generate_keypair("bad\ncomment").is_err());
}

#[test]
fn authenticated_pairing_appends_only_once_and_preserves_permissions() {
    let storage = Storage::new();
    let (_, public) = generate_keypair("private-comment-not-appended").unwrap();
    assert_eq!(
        exchange(true, false, &storage, &public).0.unwrap(),
        PairingOutcome::Added
    );
    let first = fs::read_to_string(storage.keys()).unwrap();
    assert!(first.ends_with(" herdr-terminal-android:Phone test\n"));
    assert!(!first.contains("private-comment"));
    let (client, host) = exchange(true, false, &storage, &public);
    assert_eq!(client.unwrap(), PairingOutcome::AlreadyPresent);
    assert_eq!(host.unwrap(), PairingOutcome::AlreadyPresent);
    assert_eq!(fs::read_to_string(storage.keys()).unwrap(), first);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(storage.keys()).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(storage.keys().parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}

#[test]
fn existing_restricted_key_is_not_reappended_unrestricted() {
    let storage = Storage::new();
    let (_, public) = generate_keypair("Phone").unwrap();
    fs::create_dir_all(storage.keys().parent().unwrap()).unwrap();
    let original = format!("restrict,command=\"printf blocked\" {public}\n");
    fs::write(storage.keys(), &original).unwrap();
    assert_eq!(
        exchange(true, false, &storage, &public).0.unwrap(),
        PairingOutcome::AlreadyPresent
    );
    assert_eq!(fs::read_to_string(storage.keys()).unwrap(), original);
}

#[test]
fn wrong_token_is_refused_before_confirmation_or_write() {
    let storage = Storage::new();
    let (_, public) = generate_keypair("Phone").unwrap();
    let (client, host) = exchange(true, true, &storage, &public);
    assert!(client.is_err());
    assert!(matches!(host, Err(Error::Authentication)));
    assert!(!storage.keys().exists());
}

#[test]
fn authenticated_denial_does_not_create_authorized_keys() {
    let storage = Storage::new();
    let (_, public) = generate_keypair("Phone").unwrap();
    let (client, host) = exchange(false, false, &storage, &public);
    assert_eq!(client.unwrap(), PairingOutcome::Denied);
    assert_eq!(host.unwrap(), PairingOutcome::Denied);
    assert!(!storage.keys().exists());
}

#[test]
fn oversized_frame_is_rejected_before_allocation_or_confirmation() {
    let storage = Storage::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let payload = payload(listener.local_addr().unwrap());
    let path = storage.keys();
    let address = payload.pairing_address;
    let host = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        serve_connection(
            &mut stream,
            &payload,
            &path,
            Instant::now() + Duration::from_secs(3),
            |_, _| panic!("oversized message reached confirmation"),
        )
    });
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut challenge = [0; 44];
    stream.read_exact(&mut challenge).unwrap();
    stream.write_all(&16385_u32.to_be_bytes()).unwrap();
    assert!(matches!(
        host.join().unwrap(),
        Err(Error::Invalid("message too large"))
    ));
    assert!(!storage.keys().exists());
}

#[test]
fn forged_host_reply_is_rejected() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let payload = payload(listener.local_addr().unwrap());
    let (_, public) = generate_keypair("Phone").unwrap();
    let host = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut challenge = Vec::from(b"HERDRP1\0".as_slice());
        challenge.extend_from_slice(&[2; 32]);
        stream.write_all(&40_u32.to_be_bytes()).unwrap();
        stream.write_all(&challenge).unwrap();
        let mut len = [0; 4];
        stream.read_exact(&mut len).unwrap();
        let mut body = vec![0; u32::from_be_bytes(len) as usize];
        stream.read_exact(&mut body).unwrap();
        stream.write_all(&33_u32.to_be_bytes()).unwrap();
        let mut forged = [0; 33];
        forged[0] = 1;
        stream.write_all(&forged).unwrap();
    });
    assert!(matches!(
        pair_with_timeout(&payload, &public, "Phone test", Duration::from_secs(3)),
        Err(Error::Authentication)
    ));
    host.join().unwrap();
}

#[test]
fn host_fingerprints_match_openssh_for_ecdsa_and_rsa() {
    // Freshly generated public-only vectors; expected hashes came from ssh-keygen -lf.
    let ecdsa = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBPCWmbNB0awN8X903T/Rl4SmfmjJT4TyRl5Z/A0IHx90WwZDcYj/K+MPjfVvFFvtH1fB5Ovc/V+hRvNFYwMkIAY= pairing-test";
    let rsa = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQClzJndSiwbq5QxFzEesYobJIv0alKtMsUV0K9x1NV13mHbSfpdTgRmS9kgCH5j7wdQJeqS9QEgKeqGtMlXLUK2oAP3gkQpwyJg5icvnr+MDnWxqbAQgz/OAl4bG7McPq4xQzZ4RcWGqgqG8VqLwbSWvQLBUaeQKcShPUNZPgC42YsN5lCd/C4YB0jVfFbbQfdCT9vio/HNEmTmxzEuTVP3BC6LO+HY3bLoVspKwCp3Vid/sqvkxLMLnPx5Nde2jD9BXqE+uRp57g33EuDY7mdPElLx6Z4qlYlRm64Q9O1KlUtsL0GAhfawMaAI0zm57mP/apj8Yag1idkCRAUUU16b pairing-test";
    assert_eq!(
        public_key_fingerprint(ecdsa).unwrap(),
        "SHA256:il9Jn3WBQnx8VxPxrU0gBUtWVPVziPp/4fwQKL/hqb8"
    );
    assert_eq!(
        public_key_fingerprint(rsa).unwrap(),
        "SHA256:AYoxHlyjRmDrxvUqpoOXjE442tTvut7BHSnm8IGtYQE"
    );
}
