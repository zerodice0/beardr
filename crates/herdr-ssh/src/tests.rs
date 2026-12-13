use super::*;
use russh::keys::ssh_key::{private, public, LineEnding};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

fn fixture_key(byte: u8) -> PublicKey {
    PublicKey::new(public::Ed25519PublicKey([byte; 32]).into(), "")
}

fn known_hosts() -> HostKeyCheck {
    HostKeyCheck::KnownHostsFile(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/known_hosts"),
    )
}

fn channel() -> (ExecChannel, async_mpsc::UnboundedReceiver<Input>) {
    let (cancel, _) = watch::channel(false);
    let (input, receiver) = async_mpsc::unbounded_channel();
    let control = ExecControl {
        inner: Arc::new(ControlInner {
            shared: Arc::new(Shared::default()),
            cancel,
            worker: Mutex::new(Worker::default()),
            requests: None,
            parent: None,
        }),
    };
    (ExecChannel::new(control, input), receiver)
}

#[test]
fn pinned_fingerprint_accepts_exact_sha256_only() {
    let key = fixture_key(7);
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    verify_host_key(
        &HostKeyCheck::Sha256Fingerprint(fingerprint.clone()),
        "host",
        22,
        &key,
    )
    .unwrap();
    for expected in [
        "SHA256:wrong".to_owned(),
        fingerprint.trim_start_matches("SHA256:").to_owned(),
    ] {
        let error = verify_host_key(&HostKeyCheck::Sha256Fingerprint(expected), "host", 22, &key)
            .unwrap_err();
        assert!(error.to_string().contains(&fingerprint));
    }
}

#[test]
fn pinned_fingerprint_set_accepts_any_exact_sha256() {
    let key = fixture_key(7);
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    let other = fixture_key(8).fingerprint(HashAlg::Sha256).to_string();
    for expected in [
        vec![fingerprint.clone()],
        vec![fingerprint.clone(), other.clone()],
        vec![other, fingerprint],
    ] {
        verify_host_key(
            &HostKeyCheck::Sha256Fingerprints(expected),
            "host",
            22,
            &key,
        )
        .unwrap();
    }
}

#[test]
fn pinned_fingerprint_set_rejects_mismatch_and_empty() {
    let key = fixture_key(7);
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    let other = fixture_key(8).fingerprint(HashAlg::Sha256).to_string();
    for expected in [
        vec![other, "SHA256:wrong".to_owned()],
        vec![fingerprint.trim_start_matches("SHA256:").to_owned()],
        vec![String::new()],
        vec![],
    ] {
        let empty = expected.is_empty();
        let error = verify_host_key(
            &HostKeyCheck::Sha256Fingerprints(expected),
            "host",
            22,
            &key,
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains(&fingerprint));
        if empty {
            assert!(message.contains("no SHA256 fingerprints configured"));
        }
    }
}

#[test]
fn known_hosts_accepts_plain_hashed_alias_and_nonstandard_port() {
    let key = fixture_key(7);
    for (host, port) in [
        ("plain.example", 22),
        ("port.example", 2222),
        ("alias.example", 22),
        ("hashed.example", 22),
    ] {
        verify_host_key(&known_hosts(), host, port, &key).unwrap();
    }
}

#[test]
fn unknown_changed_wrong_port_and_missing_file_report_presented_fingerprint() {
    let known = fixture_key(7);
    let changed = fixture_key(8);
    for (host, port, key) in [
        ("unknown.example", 22, &known),
        ("plain.example", 22, &changed),
        ("port.example", 22, &known),
    ] {
        let error = verify_host_key(&known_hosts(), host, port, key).unwrap_err();
        assert!(error
            .to_string()
            .contains(&key.fingerprint(HashAlg::Sha256).to_string()));
    }
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/does-not-exist");
    let error = verify_host_key(
        &HostKeyCheck::KnownHostsFile(path.clone()),
        "plain.example",
        22,
        &known,
    )
    .unwrap_err();
    assert!(error
        .to_string()
        .contains(&known.fingerprint(HashAlg::Sha256).to_string()));
    assert!(!path.exists(), "verification must not create a trust file");
}

#[test]
fn parses_generated_in_memory_ed25519_and_p256_openssh_keys() {
    let ed25519 = PrivateKey::from(private::Ed25519Keypair::from_seed(&[42; 32]));
    // P-256's standard generator with private scalar 1: a complete, deterministic
    // keypair assembled in memory, not a checked-in private key or host key.
    let generator: [u8; 65] = [
        0x04, 0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4,
        0x40, 0xf2, 0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8,
        0x98, 0xc2, 0x96, 0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a,
        0x7c, 0x0f, 0x9e, 0x16, 0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31, 0x5e, 0xce, 0xcb, 0xb6, 0x40,
        0x68, 0x37, 0xbf, 0x51, 0xf5,
    ];
    let mut scalar = [0; 32];
    scalar[31] = 1;
    let p256 = PrivateKey::from(private::EcdsaKeypair::NistP256 {
        public: generator.as_slice().try_into().unwrap(),
        private: scalar.into(),
    });
    for key in [ed25519, p256] {
        let openssh = key.to_openssh(LineEnding::LF).unwrap();
        let parsed = parse_private_key(&openssh, None).unwrap();
        assert_eq!(parsed.algorithm(), key.algorithm());
        assert_eq!(parsed.public_key(), key.public_key());
        // Supplying a passphrase for an unencrypted key must remain harmless.
        assert_eq!(
            parse_private_key(&openssh, Some("unused"))
                .unwrap()
                .public_key(),
            key.public_key()
        );
    }
    assert!(parse_private_key("not an OpenSSH key", None).is_err());
}

#[test]
fn stderr_tail_keeps_only_latest_bytes_and_decodes_lossily() {
    let (channel, _) = channel();
    let shared = &channel.control.inner.shared;
    shared.push_stderr(&vec![b'a'; STDERR_CAPACITY - 2]);
    shared.push_stderr(b"bcdef");
    let tail = channel.stderr_tail();
    assert_eq!(tail.len(), STDERR_CAPACITY);
    assert!(tail.ends_with("bcdef"));
    shared.push_stderr(&vec![b'z'; STDERR_CAPACITY + 50]);
    assert_eq!(channel.stderr_tail(), "z".repeat(STDERR_CAPACITY));
    shared.push_stderr(&[0xff, b'!']);
    assert!(channel.stderr_tail().ends_with("\u{fffd}!"));
    assert_eq!(lock(&shared.state).stderr.len(), STDERR_CAPACITY);
}

#[test]
fn stdout_backpressure_never_exceeds_capacity_and_close_cancels_producer() {
    let (channel, _) = channel();
    let shared = channel.control.inner.shared.clone();
    let (mut reader, _writer, control) = channel.split();
    let mut context = Context::from_waker(Waker::noop());
    let mut push = pin!(shared.push_stdout(Bytes::from(vec![b'x'; STDOUT_CAPACITY * 2])));
    assert!(push.as_mut().poll(&mut context).is_pending());
    assert_eq!(lock(&shared.state).stdout_bytes, STDOUT_CAPACITY);
    let mut bytes = [0; 17];
    assert_eq!(reader.read(&mut bytes).unwrap(), bytes.len());
    assert_eq!(bytes, [b'x'; 17]);
    assert!(push.as_mut().poll(&mut context).is_pending());
    assert_eq!(lock(&shared.state).stdout_bytes, STDOUT_CAPACITY);
    control.close().unwrap();
    assert!(matches!(
        push.as_mut().poll(&mut context),
        Poll::Ready(Err(_))
    ));
    assert_eq!(
        reader.read(&mut bytes).unwrap_err().kind(),
        io::ErrorKind::ConnectionAborted
    );
}

#[test]
fn split_reader_drains_stdout_before_eof_and_preserves_stderr() {
    fn assert_send<T: Send>() {}
    assert_send::<ExecReader>();
    assert_send::<ExecWriter>();
    assert_send::<ExecControl>();
    let (channel, _) = channel();
    let shared = channel.control.inner.shared.clone();
    let (mut reader, _writer, control) = channel.split();
    let mut context = Context::from_waker(Waker::noop());
    let mut push = pin!(shared.push_stdout(Bytes::from_static(b"hello world")));
    assert!(matches!(
        push.as_mut().poll(&mut context),
        Poll::Ready(Ok(()))
    ));
    shared.push_stderr(b"diagnostic");
    shared.finish(&Ok(()));
    let mut first = [0; 3];
    reader.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"hel");
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).unwrap();
    assert_eq!(rest, b"lo world");
    assert_eq!(control.stderr_tail(), "diagnostic");
}

#[test]
fn split_writer_bounds_chunks_waits_for_ack_and_sends_eof_on_drop() {
    let (channel, mut receiver) = channel();
    let shared = channel.control.inner.shared.clone();
    let (_reader, mut writer, _control) = channel.split();
    let worker = thread::spawn(move || {
        writer.write_all(&vec![b'w'; WRITE_CHUNK + 9]).unwrap();
        writer.flush().unwrap();
    });
    for count in [WRITE_CHUNK, 9] {
        match receiver.blocking_recv().unwrap() {
            Input::Data(data) => assert_eq!(data.as_ref(), vec![b'w'; count]),
            Input::Eof => panic!("EOF before all writes"),
        }
        assert!(
            receiver.try_recv().is_err(),
            "next write must wait for acknowledgement"
        );
        shared.acknowledge_write(Ok(()));
    }
    worker.join().unwrap();
    assert!(matches!(receiver.blocking_recv(), Some(Input::Eof)));
}

#[test]
fn close_interrupts_blocked_read_and_write_and_joins_worker() {
    let (channel, mut receiver) = channel();
    let (mut reader, mut writer, control) = channel.split();
    let (read_tx, read_rx) = mpsc::channel();
    let (write_tx, write_rx) = mpsc::channel();
    let read_thread = thread::spawn(move || {
        read_tx.send(reader.read_exact(&mut [0])).unwrap();
    });
    let write_thread = thread::spawn(move || {
        write_tx.send(writer.write(b"pending")).unwrap();
    });
    assert!(matches!(receiver.blocking_recv(), Some(Input::Data(_))));
    let shared = control.inner.shared.clone();
    let (joined_tx, joined_rx) = mpsc::channel();
    lock(&control.inner.worker).handle = Some(thread::spawn(move || {
        let mut state = lock(&shared.state);
        while !state.closed {
            state = shared.changed.wait(state).unwrap();
        }
        joined_tx.send(()).unwrap();
        Ok(())
    }));
    let clone = control.clone();
    control.close().unwrap();
    joined_rx.try_recv().expect("close must join the worker");
    assert_eq!(
        read_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap_err()
            .kind(),
        io::ErrorKind::ConnectionAborted
    );
    assert_eq!(
        write_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap_err()
            .kind(),
        io::ErrorKind::BrokenPipe
    );
    clone.close().unwrap();
    read_thread.join().unwrap();
    write_thread.join().unwrap();
}

#[test]
fn final_handle_drop_joins_worker() {
    let (channel, _receiver) = channel();
    let shared = channel.control.inner.shared.clone();
    let (joined_tx, joined_rx) = mpsc::channel();
    lock(&channel.control.inner.worker).handle = Some(thread::spawn(move || {
        let mut state = lock(&shared.state);
        while !state.closed {
            state = shared.changed.wait(state).unwrap();
        }
        joined_tx.send(()).unwrap();
        Ok(())
    }));
    drop(channel);
    joined_rx
        .try_recv()
        .expect("dropping the final handle must join the worker");
}

#[test]
fn stalled_loopback_banner_times_out_and_closes_the_worker_connection() {
    // This peer accepts TCP but never sends an SSH banner or touches any sshd.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (closed_tx, closed_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut buffer = [0; 256];
        loop {
            match socket.read(&mut buffer) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) => panic!("timed-out setup left its TCP connection open: {error}"),
            }
        }
        closed_tx.send(()).unwrap();
    });
    let key = PrivateKey::from(private::Ed25519Keypair::from_seed(&[19; 32]));
    let config = SshConfig {
        host: "127.0.0.1".into(),
        port,
        user: "unused".into(),
        private_key_openssh: key.to_openssh(LineEnding::LF).unwrap().to_string(),
        passphrase: None,
        host_key: HostKeyCheck::Sha256Fingerprint("SHA256:unused".into()),
    };
    let started = std::time::Instant::now();
    let error = exec_with_setup_timeout(&config, "unused", Duration::from_millis(250))
        .err()
        .expect("a server withholding its banner must time out");
    assert!(error.to_string().contains("SSH setup timed out"));
    assert!(started.elapsed() < Duration::from_secs(5));
    closed_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("returning from failed exec must close the worker's socket");
    server.join().unwrap();
}

#[test]
fn reader_timeout_is_per_read_and_does_not_close_the_channel() {
    let (channel, _) = channel();
    let shared = channel.control.inner.shared.clone();
    let (mut reader, _writer, control) = channel.split();
    reader.set_read_timeout(Some(Duration::from_millis(5)));
    assert_eq!(
        reader.read(&mut [0]).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(!lock(&shared.state).closed);
    reader.set_read_timeout(Some(Duration::ZERO));
    let mut context = Context::from_waker(Waker::noop());
    let mut push = pin!(shared.push_stdout(Bytes::from_static(b"x")));
    assert!(matches!(
        push.as_mut().poll(&mut context),
        Poll::Ready(Ok(()))
    ));
    let mut byte = [0];
    reader.read_exact(&mut byte).unwrap();
    assert_eq!(&byte, b"x");
    assert_eq!(
        reader.read(&mut byte).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    reader.set_read_timeout(None);
    shared.stdout_eof();
    assert_eq!(reader.read(&mut byte).unwrap(), 0);
    control.close().unwrap();
}

#[derive(Default)]
struct LoopbackStats {
    authentications: std::sync::atomic::AtomicUsize,
    channels: std::sync::atomic::AtomicUsize,
}

struct LoopbackSsh(Arc<LoopbackStats>);

impl russh::server::Handler for LoopbackSsh {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _: &str,
        _: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<russh::server::Auth, Self::Error> {
        self.0
            .authentications
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(russh::server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _: russh::Channel<russh::server::Msg>,
        reply: russh::server::ChannelOpenHandle,
        _: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        self.0
            .channels
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: russh::ChannelId,
        command: &[u8],
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        match command {
            b"reject" => session.channel_failure(channel)?,
            b"stall" => {}
            _ => {
                session.channel_success(channel)?;
                session.extended_data(channel, 1, command.to_vec())?;
            }
        }
        Ok(())
    }

    async fn data(
        &mut self,
        channel: russh::ChannelId,
        data: &[u8],
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        session.data(channel, data.to_vec())?;
        Ok(())
    }
}

fn loopback_ssh() -> (SshConfig, Arc<LoopbackStats>, JoinHandle<()>) {
    // A real SSH server in this process: no installed sshd, keys on disk, or
    // network configuration is needed. It accepts exactly one TCP connection.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let host_key = PrivateKey::from(private::Ed25519Keypair::from_seed(&[31; 32]));
    let fingerprint = host_key
        .public_key()
        .fingerprint(HashAlg::Sha256)
        .to_string();
    let key = PrivateKey::from(private::Ed25519Keypair::from_seed(&[32; 32]));
    let stats = Arc::new(LoopbackStats::default());
    let server_stats = stats.clone();
    let server = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let config = russh::server::Config {
                keys: vec![host_key],
                auth_rejection_time: Duration::ZERO,
                ..Default::default()
            };
            tokio::time::timeout(Duration::from_secs(10), async {
                let (socket, _) = listener.accept().await.unwrap();
                let connection =
                    russh::server::run_stream(Arc::new(config), socket, LoopbackSsh(server_stats))
                        .await
                        .unwrap();
                // Disconnect is a normal outcome when the blocking control closes.
                let _ = connection.await;
            })
            .await
            .expect("the test must close its SSH connection");
        });
    });
    (
        SshConfig {
            host: "127.0.0.1".into(),
            port,
            user: "in-process-test".into(),
            private_key_openssh: key.to_openssh(LineEnding::LF).unwrap().to_string(),
            passphrase: None,
            host_key: HostKeyCheck::Sha256Fingerprint(fingerprint),
        },
        stats,
        server,
    )
}

fn echo(reader: &mut ExecReader, writer: &mut ExecWriter, data: &[u8]) {
    reader.set_read_timeout(Some(Duration::from_secs(2)));
    writer.write_all(data).unwrap();
    let mut received = vec![0; data.len()];
    reader.read_exact(&mut received).unwrap();
    assert_eq!(received, data);
}

#[test]
fn helper_exec_reuses_authentication_and_has_independent_streams_and_lifetime() {
    let (config, stats, server) = loopback_ssh();
    let primary = exec_with_setup_timeout(&config, "bridge", Duration::from_secs(2)).unwrap();
    let (mut reader, mut writer, control) = primary.split();
    let helper = control.exec("helper").unwrap();
    let (mut helper_reader, mut helper_writer, helper_control) = helper.split();
    echo(&mut helper_reader, &mut helper_writer, b"helper bytes");
    echo(&mut reader, &mut writer, b"bridge bytes");
    assert_eq!(helper_control.stderr_tail(), "helper");
    assert_eq!(control.stderr_tail(), "bridge");
    helper_control.close().unwrap();
    echo(&mut reader, &mut writer, b"bridge survives helper close");
    drop((helper_reader, helper_writer, helper_control));

    let retained = control.exec("retained").unwrap();
    let (mut retained_reader, mut retained_writer, retained_control) = retained.split();
    drop((reader, writer, control));
    echo(
        &mut retained_reader,
        &mut retained_writer,
        b"helper retains parent connection",
    );
    retained_control.close().unwrap();
    drop((retained_reader, retained_writer, retained_control));
    server.join().unwrap();
    assert_eq!(
        stats
            .authentications
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(stats.channels.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[test]
fn primary_close_wakes_a_blocked_helper_reader() {
    let (config, _stats, server) = loopback_ssh();
    let primary = exec_with_setup_timeout(&config, "bridge", Duration::from_secs(2)).unwrap();
    let (_reader, _writer, control) = primary.split();
    let (mut reader, _helper_writer, helper_control) = control.exec("helper").unwrap().split();
    let (result, received) = mpsc::channel();
    let blocked = thread::spawn(move || {
        result.send(reader.read(&mut [0])).unwrap();
    });
    control.close().unwrap();
    assert!(received
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .is_err());
    assert!(lock(&helper_control.inner.shared.state).finished);
    assert!(control.exec("after-close").is_err());
    let _ = helper_control.close();
    blocked.join().unwrap();
    server.join().unwrap();
}

#[test]
fn rejected_or_stalled_helper_setup_does_not_disconnect_primary() {
    let (config, stats, server) = loopback_ssh();
    let primary = exec_with_setup_timeout(&config, "bridge", Duration::from_secs(2)).unwrap();
    let (mut reader, mut writer, control) = primary.split();
    let rejected = control
        .exec("reject")
        .err()
        .expect("exec rejection must be reported");
    assert!(rejected.to_string().contains("rejected"));
    let stalled = control
        .exec_with_setup_timeout("stall", Duration::from_millis(50))
        .err()
        .expect("helper setup must have a deadline");
    assert!(stalled.to_string().contains("SSH setup timed out"));
    echo(&mut reader, &mut writer, b"primary survives failed helpers");
    let (mut helper_reader, mut helper_writer, helper_control) =
        control.exec("helper").unwrap().split();
    echo(
        &mut helper_reader,
        &mut helper_writer,
        b"later helper succeeds",
    );
    helper_control.close().unwrap();
    control.close().unwrap();
    server.join().unwrap();
    assert_eq!(
        stats
            .authentications
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[test]
fn cancellation_interrupts_initial_exec_before_setup_returns() {
    let (config, stats, server) = loopback_ssh();
    let cancellation = ExecCancellation::default();
    let worker_cancellation = cancellation.clone();
    let worker = thread::spawn(move || {
        exec_cancellable(&config, "stall", &worker_cancellation)
            .err()
            .expect("cancelled setup cannot produce a channel")
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while stats.channels.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < deadline,
            "SSH setup never reached channel open"
        );
        thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    cancellation.cancel();
    let error = worker.join().unwrap();
    assert!(error.to_string().contains("cancel"));
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "close must not wait for the setup deadline"
    );
    server.join().unwrap();
}
