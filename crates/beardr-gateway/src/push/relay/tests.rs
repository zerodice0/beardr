use super::*;
use crate::app_auth::{Binding, Connection, Scope};
use axum::{
    body::Bytes,
    extract::State as AxumState,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{delete, post},
    Router,
};
use serde_json::{json, Value};
use std::{fs, os::unix::fs::PermissionsExt};
use tokio::sync::mpsc;

const PRIVATE: &str = "ab5757a70dd4a53e553a6bbf71ffefea2874ec07a6b379e3c48f895a02dc33de";
const PUBLIC: &str = "042571b2becdfde360551aaf1ed0f4cd366c11cebe555f89bcb7b186a53339173168ece2ebe018597bd30479b86e3c8f8eced577ca59187e9246990db682008b0e";
const AUTH: &str = "05305932a1c7eabe13b6cec9fda48882";
const RFC_BODY: &str = "0c6bfaadad67958803092d454676f397000010004104fe33f4ab0dea71914db55823f73b54948f41306d920732dbb9a59a53286482200e597a7b7bc260ba1c227998580992e93973002f3012a28ae8f06bbb78e5ec0ff297de5b429bba7153d3a4ae0caa091fd425f3b4b5414add8ab37a19c1bbb05cf5cb5b2a2e0562d558635641ec52812c6c8ff42e95ccb86be7cd";
const NOW: u64 = 1_800_000_000;

pub(crate) fn credentials() -> Credentials {
    Credentials {
        registration_id: "1".repeat(32),
        send_token: "2".repeat(64),
        p256dh: B64.encode(hex::decode(PUBLIC).unwrap()),
        auth: B64.encode(hex::decode(AUTH).unwrap()),
        live_updates: false,
    }
}

fn decrypt(ciphertext: &[u8]) -> ece::Result<Vec<u8>> {
    let key =
        ece::EcKeyComponents::new(hex::decode(PRIVATE).unwrap(), hex::decode(PUBLIC).unwrap());
    ece::decrypt(&key, &hex::decode(AUTH).unwrap(), ciphertext)
}

#[test]
fn rfc_8291_record_interoperates_with_the_appendix() {
    let rfc = hex::decode(RFC_BODY).unwrap();
    let text = b"When I grow up, I want to be a watermelon";
    assert_eq!(decrypt(&rfc).unwrap(), text);
    let encrypted = encrypt_record(&credentials(), text).unwrap();
    assert_ne!(encrypted[..16], rfc[..16]);
    assert_eq!(&encrypted[16..21], &rfc[16..21]);
    assert_eq!(decrypt(&encrypted).unwrap(), text);
}

fn vector_plaintext(host: String, time: u64, index: usize, summary: bool) -> Plaintext<'static> {
    const HOST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let alert = if summary {
        let notifications = Notifications::default();
        let instant = Instant::now();
        event(&notifications, "first", "First", State::Blocked, instant);
        event(&notifications, "second", "Second", State::Done, instant);
        let mut queue = queue();
        queue.add(&notifications.0.lock().unwrap().app.due(instant), instant);
        queue.take(instant, time).unwrap().payload()
    } else {
        Payload {
            title: "Test pane".into(),
            body: "입력을 기다립니다",
            tag: "local/test".into(),
            machine_id: Some("local".into()),
            pane_id: Some("test".into()),
            approval: None,
        }
    };
    Plaintext {
        alert,
        state: None,
        changed_us: None,
        host_id: if host == HOST { HOST } else { OTHER },
        sent_at: time,
        nonce: format!("{index:032x}"),
    }
}

#[test]
fn shared_vectors_match_gateway_record_and_plaintext() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../frontend/tests/fixtures/push-relay-vectors.json"
    );
    let host = "a".repeat(32);
    let registration = credentials();
    let definitions = [
        ("valid", host.clone(), NOW, "accept"),
        ("tampered", host.clone(), NOW, "authentication_failed"),
        ("wrong_host", "b".repeat(32), NOW, "host_mismatch"),
        ("too_old", host.clone(), NOW - 331, "sent_at_out_of_range"),
        ("too_new", host.clone(), NOW + 31, "sent_at_out_of_range"),
        ("summary", host.clone(), NOW, "accept"),
    ];
    let generate = std::env::var("BEARDR_GENERATE_PUSH_VECTORS").as_deref() == Ok("1");
    let mut fixture = json!({"format":"rfc8291-aes128gcm", "encoding":"base64url-no-pad", "now": NOW,
        "registration_id": registration.registration_id, "host_id": host, "p256dh": registration.p256dh,
        "private_key": B64.encode(hex::decode(PRIVATE).unwrap()), "auth": registration.auth, "cases": []});
    let existing = fs::read_to_string(path)
        .ok()
        .map(|s| serde_json::from_str::<Value>(&s).unwrap());
    let mut good: Vec<u8> = Vec::new();
    for (index, (name, vector_host, time, expected)) in definitions.into_iter().enumerate() {
        let plain = vector_plaintext(
            vector_host,
            time,
            if index == 1 { 0 } else { index },
            name == "summary",
        );
        let raw = if let Some(ciphertext) = existing
            .as_ref()
            .and_then(|value| value["cases"][index]["ciphertext"].as_str())
        {
            B64.decode(ciphertext).unwrap()
        } else {
            assert!(generate, "missing push relay vector: {name}");
            if index == 1 {
                let mut raw = good.clone();
                *raw.last_mut().unwrap() ^= 1;
                raw
            } else {
                encrypt_record(&registration, &serde_json::to_vec(&plain).unwrap()).unwrap()
            }
        };
        if index == 0 {
            good = raw.clone();
        }
        let plaintext = if let Ok(clear) = decrypt(&raw) {
            assert_eq!(clear, serde_json::to_vec(&plain).unwrap());
            assert_ne!(expected, "authentication_failed");
            let decision = if plain.host_id != host {
                "host_mismatch"
            } else if !(NOW - 330..=NOW + 30).contains(&plain.sent_at) {
                "sent_at_out_of_range"
            } else {
                "accept"
            };
            assert_eq!(decision, expected);
            serde_json::to_value(plain).unwrap()
        } else {
            assert_eq!(expected, "authentication_failed");
            let mut mutated = good.clone();
            *mutated.last_mut().unwrap() ^= 1;
            assert_eq!(raw, mutated);
            Value::Null
        };
        fixture["cases"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": name, "expected": expected,
            "ciphertext": B64.encode(raw), "plaintext": plaintext}));
    }
    if generate {
        if let Some(mut existing) = existing {
            let count = existing["cases"].as_array().unwrap().len();
            assert_eq!(
                existing["cases"],
                json!(&fixture["cases"].as_array().unwrap()[..count])
            );
            existing["cases"] = fixture["cases"].clone();
            assert_eq!(fixture, existing);
        }
        fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&fixture).unwrap()),
        )
        .unwrap();
    } else {
        assert_eq!(Some(fixture), existing);
    }
}

fn local_relay(base: reqwest::Url) -> Relay {
    Relay::local(
        base,
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .unwrap(),
    )
}

fn dummy_relay() -> Relay {
    local_relay("http://127.0.0.1:1".parse().unwrap())
}

#[test]
fn credentials_conflicts_idempotence_and_cleanup_are_persistent() {
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let relay = PushRelay::with_relay(temp.path(), dummy_relay());
    let device = "a".repeat(32);
    let other = "b".repeat(32);
    let host = "c".repeat(32);
    let creds = credentials();
    let path = temp.path().join("app-push.json");
    assert!(creds.valid());
    for invalid in [
        Credentials {
            registration_id: "F".repeat(32),
            ..creds.clone()
        },
        Credentials {
            send_token: "0".repeat(63),
            ..creds.clone()
        },
        Credentials {
            auth: format!("{}=", creds.auth),
            ..creds.clone()
        },
        Credentials {
            p256dh: B64.encode([4; 65]),
            ..creds.clone()
        },
    ] {
        assert_eq!(
            relay.link(&device, &host, invalid, || Ok(())),
            Err(Failure::Invalid)
        );
    }
    assert!(matches!(
        relay.state(&device, NOW),
        Ok(RegistrationState::None { .. })
    ));
    assert_eq!(
        relay.link(&device, &host, creds.clone(), || Err(Failure::Unauthorized)),
        Err(Failure::Unauthorized)
    );
    assert!(!path.exists());
    relay
        .link(&device, &host, creds.clone(), || Ok(()))
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let link = relay
        .store
        .read(|data| data.links[&device].clone())
        .unwrap();
    assert!(relay.claim(&device, &link, NOW).unwrap());
    let before = fs::read(&path).unwrap();
    relay
        .link(&device, &host, creds.clone(), || Ok(()))
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        relay.link(&other, &host, creds.clone(), || Ok(())),
        Err(Failure::PushConflict)
    );
    let modified = Credentials {
        auth: B64.encode([0x55; 16]),
        ..creds.clone()
    };
    assert_eq!(
        relay.link(&device, &host, modified, || Ok(())),
        Err(Failure::PushConflict)
    );
    relay.remove(&[&device]).unwrap();
    assert!(!relay.claim(&device, &link, NOW).unwrap());
    assert_eq!(
        relay.link(&device, &host, creds.clone(), || Ok(())),
        Err(Failure::PushConflict)
    );
    let restarted = PushRelay::with_relay(temp.path(), dummy_relay());
    assert!(matches!(
        restarted.state(&device, NOW),
        Ok(RegistrationState::None { .. })
    ));
    assert_eq!(
        restarted
            .store
            .read(|data| data.cleanup[&creds.registration_id].token.clone())
            .unwrap(),
        creds.send_token
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        PushRelay::with_relay(temp.path(), dummy_relay()).state(&device, NOW),
        Err(Failure::PushUnavailable)
    ));
}

#[test]
fn ten_attempts_per_utc_minute_and_retry_after_survive_restart() {
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let relay = PushRelay::with_relay(temp.path(), dummy_relay());
    let device = "a".repeat(32);
    let host = "b".repeat(32);
    relay
        .link(&device, &host, credentials(), || Ok(()))
        .unwrap();
    let link = relay
        .store
        .read(|data| data.links[&device].clone())
        .unwrap();
    for n in 0..12 {
        assert_eq!(relay.claim(&device, &link, NOW + n).unwrap(), n < 10);
    }
    relay
        .record(
            &device,
            &link,
            Outcome::Retry {
                not_before: NOW + 75,
                reason: "rate_limited",
            },
        )
        .unwrap();
    let relay = PushRelay::with_relay(temp.path(), dummy_relay());
    assert_eq!(
        serde_json::to_value(relay.state(&device, NOW).unwrap()).unwrap(),
        json!({"state":"linked", "live_updates":false, "retry_at": NOW + 75})
    );
    relay
        .link(&device, &host, credentials(), || Ok(()))
        .unwrap();
    assert!(!relay.claim(&device, &link, NOW + 74).unwrap());
    assert!(relay.claim(&device, &link, NOW + 75).unwrap());
    assert_eq!(
        serde_json::to_value(relay.state(&device, NOW + 75).unwrap()).unwrap(),
        json!({"state":"linked", "live_updates":false})
    );
    relay
        .record(
            &device,
            &link,
            Outcome::Pause {
                until: NOW + 360,
                reason: "platform_1027",
            },
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(relay.state(&device, NOW + 75).unwrap()).unwrap(),
        json!({"state":"linked", "live_updates":false, "retry_at": NOW + 360})
    );
    relay.record(&device, &link, Outcome::Gone).unwrap();
    let relay = PushRelay::with_relay(temp.path(), dummy_relay());
    assert!(matches!(
        relay.state(&device, NOW),
        Ok(RegistrationState::NeedsRegistration { .. })
    ));
    assert!(
        !String::from_utf8(fs::read(temp.path().join("app-push.json")).unwrap())
            .unwrap()
            .contains(&link.credentials.send_token)
    );
}

fn event(notifications: &Notifications, pane: &str, title: &str, state: State, due: Instant) {
    notifications.transition(
        PaneKey {
            machine: "local".into(),
            pane: pane.into(),
        },
        TerminalKey {
            machine: "local".into(),
            terminal: pane.into(),
        },
        title.into(),
        state,
        due - Duration::from_secs(if state == State::Blocked { 10 } else { 60 }),
    );
}

fn queue() -> Queue {
    Queue::new(&Link {
        host_id: "a".repeat(32),
        credentials: credentials(),
        minute: 0,
        count: 0,
        not_before: 0,
    })
}

#[test]
fn queue_keeps_latest_pane_and_summarizes_with_blocked_priority() {
    let notifications = Notifications::default();
    let instant = Instant::now();
    let mut queue = queue();
    event(
        &notifications,
        "first",
        "old completion",
        State::Done,
        instant,
    );
    queue.add(&notifications.0.lock().unwrap().app.due(instant), instant);
    event(
        &notifications,
        "first",
        "new input",
        State::Blocked,
        instant,
    );
    queue.add(&notifications.0.lock().unwrap().app.due(instant), instant);
    let latest = queue.take(instant, NOW).unwrap();
    assert_eq!(latest.payload().title, "new input");
    event(
        &notifications,
        "first",
        "new completion",
        State::Done,
        instant,
    );
    event(
        &notifications,
        "second",
        "more input",
        State::Blocked,
        instant,
    );
    queue.add(&notifications.0.lock().unwrap().app.due(instant), instant);
    let mut retry = queue.take(instant, NOW).unwrap();
    let summary = retry.payload();
    assert_eq!(summary.tag, "beardr-summary");
    assert_eq!(summary.body, "입력을 기다립니다");
    assert_eq!(summary.pane_id, None);
    assert!(!latest.valid(instant));
    retry.ciphertext = "original-ciphertext".into();
    queue.retry = Some(retry);
    notifications.clear_blocked("local", Some("second"));
    let remaining = queue.take(instant, NOW).unwrap();
    assert_eq!(remaining.payload().title, "new completion");
    assert!(remaining.ciphertext.is_empty());
}

#[test]
fn a_blocked_event_preempts_completion_retry_without_losing_other_panes() {
    let notifications = Notifications::default();
    let now = Instant::now();
    let mut queue = queue();
    event(&notifications, "first", "Completion one", State::Done, now);
    event(&notifications, "second", "Completion two", State::Done, now);
    queue.add(&notifications.0.lock().unwrap().app.due(now), now);
    let mut retry = queue.take(now, NOW).unwrap();
    retry.ciphertext = "old-completion-summary".into();
    retry.not_before = NOW + 20;
    queue.requeue(retry, now);

    event(&notifications, "third", "Needs input", State::Blocked, now);
    queue.add(&notifications.0.lock().unwrap().app.due(now), now);
    let message = queue.take(now, NOW).unwrap();
    assert_eq!(message.events.len(), 3);
    assert_eq!(
        message
            .events
            .iter()
            .filter(|e| e.state == State::Done)
            .count(),
        2
    );
    assert_eq!(message.payload().tag, "beardr-summary");
    assert_eq!(message.payload().body, "입력을 기다립니다");
    assert!(message.ciphertext.is_empty());
}

#[test]
fn partially_cancelled_send_restores_survivors_before_dispatch_or_after_retryable_response() {
    for attempts in [0, 1, MAX_ATTEMPTS] {
        let notifications = Notifications::default();
        let now = Instant::now();
        let mut queue = queue();
        event(&notifications, "first", "Stays valid", State::Done, now);
        event(
            &notifications,
            "second",
            "Gets cancelled",
            State::Blocked,
            now,
        );
        queue.add(&notifications.0.lock().unwrap().app.due(now), now);
        let mut message = queue.take(now, NOW).unwrap();
        message.ciphertext = "old-summary".into();
        message.attempts = attempts;
        notifications.clear_blocked("local", Some("second"));
        queue.requeue(message, now);
        let remaining = queue.take(now, NOW).unwrap();
        assert_eq!(remaining.payload().title, "Stays valid");
        assert!(remaining.ciphertext.is_empty());
        assert_eq!(remaining.attempts, 0);
    }
}

fn app_device(directory: &Path) -> (Mutex<Apps>, String, String) {
    let mut apps = Apps::load(directory);
    let host = "a".repeat(32);
    let key = crate::app_auth::profile::Key::parse(
        &B64.encode(
            p256::pkcs8::EncodePublicKey::to_public_key_der(
                &p256::PublicKey::from_sec1_bytes(&hex::decode(PUBLIC).unwrap()).unwrap(),
            )
            .unwrap(),
        ),
    )
    .unwrap();
    let scope = Scope {
        connection: Connection {
            binding: Binding::Proxy {
                origin: "https://test.example".into(),
            },
            origin: "https://test.example".into(),
            ip: "127.0.0.1".parse().unwrap(),
        },
        host: host.clone(),
        keyid: key.fingerprint.clone(),
        device: None,
    };
    let device = apps.register(&scope, key, "Test").unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_owned();
    (Mutex::new(apps), device, host)
}

#[tokio::test]
async fn retryable_response_preserves_other_pane_when_summary_is_cancelled_in_flight() {
    let (sent, mut requests) = mpsc::unbounded_channel();
    let worker = Router::new().route(
        "/v1/send",
        post(move |axum::Json(value): axum::Json<Value>| {
            let sent = sent.clone();
            async move {
                let (respond, response) = tokio::sync::oneshot::channel();
                sent.send((value["ciphertext"].as_str().unwrap().to_owned(), respond))
                    .unwrap();
                if response.await.unwrap() {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(json!({"error":"fcm_unavailable"})),
                    )
                } else {
                    (
                        StatusCode::ACCEPTED,
                        axum::Json(json!({"status":"accepted"})),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let (apps, device, host) = app_device(temp.path());
    let relay = PushRelay::with_relay(temp.path(), local_relay(base));
    relay
        .link(&device, &host, credentials(), || Ok(()))
        .unwrap();
    let notifications = Notifications::default();
    let now = Instant::now();
    event(&notifications, "first", "Completion", State::Done, now);
    event(&notifications, "second", "Input", State::Blocked, now);
    let plain = |ciphertext: &str| -> Value {
        serde_json::from_slice(&decrypt(&B64.decode(ciphertext).unwrap()).unwrap()).unwrap()
    };
    tokio::select! {
        _ = async { axum::serve(listener, worker).await.unwrap() } => panic!(),
        _ = relay.run(&notifications, &apps) => panic!(),
        result = tokio::time::timeout(Duration::from_secs(5), async {
            let (summary, respond) = requests.recv().await.unwrap();
            assert_eq!(plain(&summary)["machine_id"], Value::Null);
            notifications.clear_blocked("local", Some("second"));
            respond.send(true).unwrap();
            let (remaining, respond) = requests.recv().await.unwrap();
            respond.send(false).unwrap();
            assert_eq!(plain(&remaining)["pane_id"], "first");
            assert_ne!(plain(&remaining)["nonce"], plain(&summary)["nonce"]);
        }) => result.unwrap(),
    }
}

#[tokio::test]
async fn local_http_relay_sees_only_ciphertext_retries_and_durable_cleanup() {
    let (sent, mut requests) = mpsc::unbounded_channel();
    let received = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let creds = credentials();
    let expected = format!("Bearer {}", creds.send_token);
    let send_token = expected.clone();
    let deletion = sent.clone();
    let delete_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker = Router::new()
        .route(
            "/v1/send",
            post(
                move |AxumState(count): AxumState<Arc<std::sync::atomic::AtomicUsize>>,
                      headers: HeaderMap,
                      bytes: Bytes| {
                    let send_token = send_token.clone();
                    let sent = sent.clone();
                    async move {
                        assert_eq!(headers["authorization"], send_token);
                        assert_eq!(headers["content-type"], "application/json");
                        let value: Value = serde_json::from_slice(&bytes).unwrap();
                        assert_eq!(value.as_object().unwrap().len(), 1);
                        sent.send(Some(value["ciphertext"].as_str().unwrap().to_owned()))
                            .unwrap();
                        if count.fetch_add(1, Ordering::Relaxed) == 0 {
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                [("retry-after", "1")],
                                axum::Json(json!({"error":"fcm_unavailable"})),
                            )
                                .into_response()
                        } else {
                            (
                                StatusCode::ACCEPTED,
                                axum::Json(json!({"status":"accepted"})),
                            )
                                .into_response()
                        }
                    }
                },
            ),
        )
        .route(
            "/v1/registrations",
            delete(move |headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], expected);
                deletion.send(None).unwrap();
                if delete_count.fetch_add(1, Ordering::Relaxed) == 0 {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [("retry-after", "999999999999999999999999")],
                        axum::Json(json!({"error":"storage_unavailable"})),
                    )
                        .into_response()
                } else {
                    StatusCode::NO_CONTENT.into_response()
                }
            }),
        )
        .with_state(received);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base: reqwest::Url = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let (apps, device, host) = app_device(temp.path());
    let notifications = Notifications::default();
    let relay = PushRelay::with_relay(temp.path(), local_relay(base.clone()));
    relay.link(&device, &host, creds, || Ok(())).unwrap();
    event(
        &notifications,
        "test",
        "Test pane",
        State::Blocked,
        Instant::now(),
    );
    let client = async {
        let first = requests.recv().await.unwrap().unwrap();
        let second = requests.recv().await.unwrap().unwrap();
        assert_eq!(first, second);
        let plain = decrypt(&B64.decode(first).unwrap()).unwrap();
        let plain: Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(plain["host_id"], host);
        assert_eq!(plain["pane_id"], "test");
        assert!(hex_form(plain["nonce"].as_str().unwrap(), 32));
        apps.lock().unwrap().force_expiry(&device);
        assert_eq!(
            apps.lock().unwrap().push_device(&device, &host),
            Err(Failure::Unavailable)
        );
        event(
            &notifications,
            "another",
            "Expired device",
            State::Blocked,
            Instant::now(),
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(350), requests.recv())
                .await
                .is_err()
        );
        apps.lock().unwrap().observe_clock();
        relay.reconcile(&apps).unwrap();
    };
    let server = async { axum::serve(listener, worker).await.unwrap() };
    tokio::pin!(server);
    tokio::select! {
        _ = &mut server => panic!(),
        _ = relay.run(&notifications, &apps) => panic!(),
        result = tokio::time::timeout(Duration::from_secs(10), client) => result.unwrap(),
    }
    drop(relay);
    let restarted = PushRelay::with_relay(temp.path(), local_relay(base.clone()));
    let min_deadline = unix_seconds() + 86_400;
    let registration = credentials().registration_id;
    let scheduled = tokio::select! {
        _ = &mut server => panic!(),
        _ = restarted.run(&notifications, &apps) => panic!(),
        result = tokio::time::timeout(Duration::from_secs(3), async {
            assert_eq!(requests.recv().await.unwrap(), None);
            loop {
                let not_before = restarted.store.read(|data| data.cleanup[&registration].not_before).unwrap();
                if not_before != 0 {
                    assert!((min_deadline..=unix_seconds() + 86_400).contains(&not_before));
                    break not_before;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }) => result.unwrap(),
    };
    drop(restarted);
    let restarted = PushRelay::with_relay(temp.path(), local_relay(base));
    restarted
        .store
        .update(|data| {
            let row = data.cleanup.get_mut(&registration).unwrap();
            assert_eq!(row.not_before, scheduled);
            row.not_before = 0;
        })
        .unwrap();
    tokio::select! {
        _ = &mut server => panic!(),
        _ = restarted.run(&notifications, &apps) => panic!(),
        result = tokio::time::timeout(Duration::from_secs(3), async {
            assert_eq!(requests.recv().await.unwrap(), None);
            loop {
                if restarted.store.read(|data| data.cleanup.is_empty()).unwrap() { break; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }) => result.unwrap(),
    }
}

#[tokio::test]
#[ignore = "requires a loopback Worker with fake FCM and local D1"]
async fn local_worker_relay_registration_send_and_delete() {
    let base: reqwest::Url = std::env::var("BEARDR_TEST_LOCAL_PUSH_WORKER")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(base.scheme(), "http");
    assert_eq!(base.host_str(), Some("127.0.0.1"));
    let endpoint = |path| base.join(path).unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let registration = client
        .post(endpoint("/v1/registrations"))
        .header("cf-connecting-ip", "192.0.2.1")
        .header("content-type", "application/json")
        .body(r#"{"fcm_token":"synthetic:FcmToken"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(registration.status(), 201);
    let registration: Value = serde_json::from_str(&registration.text().await.unwrap()).unwrap();
    let creds = Credentials {
        registration_id: registration["registration_id"].as_str().unwrap().into(),
        send_token: registration["send_token"].as_str().unwrap().into(),
        ..credentials()
    };
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let (apps, device, host) = app_device(temp.path());
    let relay = PushRelay::with_relay(temp.path(), local_relay(base.clone()));
    let notifications = Notifications::default();
    relay
        .link(&device, &host, creds.clone(), || Ok(()))
        .unwrap();
    event(
        &notifications,
        "test",
        "Test pane",
        State::Blocked,
        Instant::now(),
    );
    let verify = async {
        let delivered = loop {
            let response = client
                .get(endpoint("/__test_message"))
                .send()
                .await
                .unwrap();
            if response.status() == 200 {
                break response.text().await.unwrap();
            }
            assert_eq!(response.status(), 404);
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let fcm: Value = serde_json::from_str(&delivered).unwrap();
        assert_eq!(fcm["message"]["token"], "synthetic:FcmToken");
        assert_eq!(
            fcm["message"]["data"]["registration_id"],
            creds.registration_id
        );
        let plaintext = decrypt(
            &B64.decode(fcm["message"]["data"]["ciphertext"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        let plaintext: Value = serde_json::from_slice(&plaintext).unwrap();
        assert_eq!(plaintext["host_id"], host);
        assert_eq!(plaintext["pane_id"], "test");
        relay.remove(&[&device]).unwrap();
        while !relay.store.read(|data| data.cleanup.is_empty()).unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let response = client
            .post(endpoint("/v1/send"))
            .bearer_auth(creds.send_token)
            .header("content-type", "application/json")
            .body(r#"{"ciphertext":"YQ"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
        assert_eq!(
            response.text().await.unwrap(),
            r#"{"error":"invalid_token"}"#
        );
    };
    tokio::select! {
        _ = relay.run(&notifications, &apps) => panic!(),
        result = tokio::time::timeout(Duration::from_secs(10), verify) => result.unwrap(),
    }
}

fn live_queue() -> Queue {
    let mut link = Link {
        host_id: "a".repeat(32),
        credentials: credentials(),
        minute: 0,
        count: 0,
        not_before: 0,
    };
    link.credentials.live_updates = true;
    Queue::new(&link)
}

#[test]
fn live_updates_send_working_only_to_consenting_devices_and_close_on_view() {
    let notifications = Notifications::default();
    let now = Instant::now();
    event(&notifications, "p", "Live", State::Working, now);
    let (legacy_events, live_events) = {
        let mut observation = notifications.0.lock().unwrap();
        (observation.app.due(now), observation.live.due(now))
    };
    let mut legacy = queue();
    legacy.add(&legacy_events, now);
    assert!(legacy.take(now, NOW).is_none());
    let mut live = live_queue();
    live.add(&live_events, now);
    let message = live.take(now, NOW).unwrap();
    assert_eq!(message.payload().body, "작업 중입니다");
    // Mark as delivered, then viewing must produce a silent dismissal.
    let _viewer = notifications.viewing("local", "p");
    let events = notifications
        .0
        .lock()
        .unwrap()
        .live
        .due(now + Duration::from_secs(1));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].state, State::Other);
}

#[test]
fn focused_idle_finish_completes_a_live_turn_without_legacy_alert() {
    let notifications = Notifications::default();
    let now = Instant::now();
    event(&notifications, "p", "Live", State::Working, now);
    let key = PaneKey {
        machine: "local".into(),
        pane: "p".into(),
    };
    notifications.0.lock().unwrap().live.due(now);
    notifications.transition(
        key,
        TerminalKey {
            machine: "local".into(),
            terminal: "p".into(),
        },
        "Live".into(),
        State::Other,
        now,
    );
    let events = notifications
        .0
        .lock()
        .unwrap()
        .live
        .due(now + Duration::from_secs(1));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].state, State::Other);
    assert!(notifications.0.lock().unwrap().app.due(now).is_empty());
}

#[tokio::test]
async fn approval_controls_ride_only_a_single_blocked_alert_with_a_live_request() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    const ID: &str = "0123456789abcdef0123456789abcdef";
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let herdr = dir.path().join("herdr.sock");
    let notifications = Notifications::default();
    // Without a local herdr socket or for another machine, nothing is asked.
    assert_eq!(
        notifications
            .pending_approval_in(dir.path(), "local", "p1")
            .await,
        None
    );
    notifications.set_local_socket(&herdr);
    assert_eq!(
        notifications
            .pending_approval_in(dir.path(), "ssh:x", "p1")
            .await,
        None
    );
    assert_eq!(
        notifications
            .pending_approval_in(dir.path(), "local", "p1")
            .await,
        None
    );

    let socket = crate::approval::socket_path(dir.path(), &herdr, "p1");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"v":2,"op":"pending"})
        );
        let reply = format!(
            "{}\n",
            json!({"ok":true,"pending":{"request_id":ID,"tool":"bash","expires_at_ms":1234}})
        );
        stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
    });
    let approval = notifications
        .pending_approval_in(dir.path(), "local", "p1")
        .await
        .unwrap();
    assert_eq!(
        approval,
        Approval {
            v: 2,
            request_id: ID.into(),
            expires_at_ms: 1234
        }
    );

    let instant = Instant::now();
    event(&notifications, "p1", "Agent", State::Blocked, instant);
    let mut queue = queue();
    queue.add(&notifications.0.lock().unwrap().app.due(instant), instant);
    let mut message = queue.take(instant, NOW).unwrap();
    // The request id is not part of the alert until the send path resolved it.
    assert!(serde_json::to_value(message.payload())
        .unwrap()
        .get("approval")
        .is_none());
    message.approval = Some(approval.clone());
    assert_eq!(
        serde_json::to_value(message.payload()).unwrap()["approval"],
        json!({"v": 2, "request_id": ID, "expires_at_ms": 1234})
    );
    // The alert never carries the request's content or a review token.
    let alert = serde_json::to_string(&message.payload()).unwrap();
    assert!(!alert.contains("detail") && !alert.contains("review") && !alert.contains("tool"));
    assert_eq!(
        serde_json::to_value(message.payload()).unwrap()["approval"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        ["expires_at_ms", "request_id", "v"]
            .map(String::from)
            .into_iter()
            .collect()
    );
    // A completion never carries approval controls, even if a request was resolved.
    event(&notifications, "p1", "Agent", State::Done, instant);
    queue.add(&notifications.0.lock().unwrap().app.due(instant), instant);
    let mut done = queue.take(instant, NOW).unwrap();
    done.approval = Some(approval.clone());
    assert!(serde_json::to_value(done.payload())
        .unwrap()
        .get("approval")
        .is_none());
    // Neither does a summary of several panes.
    event(&notifications, "p1", "One", State::Blocked, instant);
    event(&notifications, "p2", "Two", State::Blocked, instant);
    queue.add(&notifications.0.lock().unwrap().app.due(instant), instant);
    let mut summary = queue.take(instant, NOW).unwrap();
    summary.approval = Some(approval);
    assert!(serde_json::to_value(summary.payload())
        .unwrap()
        .get("approval")
        .is_none());
}

fn notice(pane: &str, tag: &str) -> Notice {
    Notice {
        pane: pane.into(),
        terminal: if pane.is_empty() {
            String::new()
        } else {
            format!("terminal-{pane}")
        },
        title: "omp 제공자".into(),
        body: "제공자를 사용할 수 없습니다",
        tag: tag.into(),
    }
}

fn load_omp(notifications: &Notifications, queue: &mut Queue, now: Instant) {
    queue.add_omp(&notifications.0.lock().unwrap().omp.take_app(now));
}

fn link(live_updates: bool) -> Link {
    let mut credentials = credentials();
    credentials.live_updates = live_updates;
    Link {
        host_id: "a".repeat(32),
        credentials,
        minute: 0,
        count: 0,
        not_before: 0,
    }
}

#[test]
fn omp_alert_plaintext_has_its_own_tag_and_no_state_for_both_app_modes() {
    for live in [false, true] {
        let notifications = Notifications::default();
        notifications.omp_alert(notice("p", "omp-alert/a"));
        notifications.omp_alert(notice("", "omp-alert/b"));
        let now = Instant::now();
        let link = link(live);
        let mut queue = Queue::new(&link);
        load_omp(&notifications, &mut queue, now);
        let mut seen = Vec::new();
        while let Some(message) = queue.take(now, NOW) {
            assert!(message.events.is_empty() && message.approval.is_none());
            let raw = B64.decode(message.encrypt(&link, NOW).unwrap()).unwrap();
            let plain: Value = serde_json::from_slice(&decrypt(&raw).unwrap()).unwrap();
            let object = plain.as_object().unwrap();
            for key in ["state", "changed_us", "approval"] {
                assert!(!object.contains_key(key), "{key}");
            }
            assert_eq!(plain["title"], "omp 제공자");
            assert_eq!(plain["body"], "제공자를 사용할 수 없습니다");
            assert_eq!(plain["host_id"], link.host_id);
            assert_eq!(plain["sent_at"], NOW);
            seen.push((
                plain["tag"].as_str().unwrap().to_owned(),
                plain["machine_id"].clone(),
                plain["pane_id"].clone(),
            ));
        }
        assert_eq!(
            seen,
            [
                ("omp-alert/a".to_owned(), json!("local"), json!("p")),
                ("omp-alert/b".to_owned(), Value::Null, Value::Null),
            ]
        );
    }
}

#[test]
fn omp_alerts_survive_viewing_and_pane_changes_and_keep_input_requests_first() {
    let notifications = Notifications::default();
    let instant = Instant::now();
    event(&notifications, "first", "First", State::Blocked, instant);
    event(&notifications, "second", "Second", State::Done, instant);
    notifications.omp_alert(notice("first", "omp-alert/x"));
    let _viewer = notifications.viewing("local", "first");
    notifications.clear_blocked("local", None);
    notifications.forget("local");
    event(&notifications, "third", "Third", State::Blocked, instant);
    let mut queue = queue();
    queue.add(&notifications.0.lock().unwrap().app.due(instant), instant);
    load_omp(&notifications, &mut queue, instant);
    // Only the third pane survived; the viewed pane's own alert is gone but omp's is not.
    let input = queue.take(instant, NOW).unwrap();
    assert_eq!(input.payload().tag, "local/third");
    let alert = queue.take(instant, NOW).unwrap();
    assert_eq!(alert.payload().tag, "omp-alert/x");
    assert_eq!(alert.payload().pane_id.as_deref(), Some("first"));
    assert!(queue.take(instant, NOW).is_none());
}

#[test]
fn omp_alert_goes_ahead_of_completions() {
    let notifications = Notifications::default();
    let now = Instant::now();
    event(&notifications, "done", "Done", State::Done, now);
    notifications.omp_alert(notice("p", "omp-alert/y"));
    let mut queue = queue();
    queue.add(&notifications.0.lock().unwrap().app.due(now), now);
    load_omp(&notifications, &mut queue, now);
    assert_eq!(queue.take(now, NOW).unwrap().payload().tag, "omp-alert/y");
    assert_eq!(queue.take(now, NOW).unwrap().payload().tag, "local/done");
}

#[test]
fn omp_alert_retry_keeps_ciphertext_waits_for_backoff_and_stops_at_ttl_or_limit() {
    let notifications = Notifications::default();
    notifications.omp_alert(notice("p", "omp-alert/retry"));
    let now = Instant::now();
    let mut queue = queue();
    load_omp(&notifications, &mut queue, now);
    let mut message = queue.take(now, NOW).unwrap();
    message.ciphertext = "same-ciphertext".into();
    message.attempts = 1;
    message.not_before = NOW + 5;
    queue.requeue(message, now);
    // A pane event is not held back by the alert's backoff.
    event(&notifications, "other", "Other", State::Done, now);
    queue.add(&notifications.0.lock().unwrap().app.due(now), now);
    assert_eq!(queue.take(now, NOW).unwrap().payload().tag, "local/other");
    assert!(queue.take(now, NOW + 4).is_none());
    let mut retry = queue.take(now, NOW + 5).unwrap();
    assert_eq!(retry.ciphertext, "same-ciphertext");
    assert_eq!(retry.attempts, 1);
    retry.attempts = MAX_ATTEMPTS;
    queue.requeue(retry, now);
    assert!(queue.take(now, NOW + 100).is_none());

    let notifications = Notifications::default();
    notifications.omp_alert(notice("p", "omp-alert/expired"));
    let now = Instant::now();
    let mut queue = self::queue();
    load_omp(&notifications, &mut queue, now);
    let message = queue.take(now, NOW).unwrap();
    queue.requeue(message, now + TTL + Duration::from_secs(1));
    assert!(queue.take(now, NOW + 100).is_none());
}

#[test]
fn omp_alert_queue_is_bounded_and_drops_the_oldest() {
    let notifications = Notifications::default();
    let now = Instant::now();
    for index in 0..MAX_OMP_ALERTS + 6 {
        notifications.omp_alert(notice("p", &format!("omp-alert/{index}")));
    }
    let alerts = notifications.0.lock().unwrap().omp.take_app(now);
    assert_eq!(alerts.len(), MAX_OMP_ALERTS);
    assert_eq!(alerts[0].payload().tag, "omp-alert/6");
    assert!(notifications.0.lock().unwrap().omp.take_app(now).is_empty());
    let web = notifications.take_due(now, 2);
    assert_eq!(web.len(), 2);
    assert_eq!(web[0].tag, "omp-alert/6");
    assert_eq!(notifications.take_due(now, 1)[0].tag, "omp-alert/8");
    let mut queue = queue();
    queue.add_omp(&alerts);
    assert_eq!(queue.omp.len(), MAX_OMP_PENDING);
    assert_eq!(
        queue.take(now, NOW).unwrap().payload().tag,
        format!("omp-alert/{}", MAX_OMP_ALERTS + 6 - MAX_OMP_PENDING)
    );
}

#[tokio::test]
async fn omp_alert_reaches_a_legacy_app_and_retries_the_same_ciphertext() {
    let (sent, mut requests) = mpsc::unbounded_channel();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker = Router::new().route(
        "/v1/send",
        post(move |axum::Json(value): axum::Json<Value>| {
            let sent = sent.clone();
            let count = count.clone();
            async move {
                sent.send(value["ciphertext"].as_str().unwrap().to_owned())
                    .unwrap();
                if count.fetch_add(1, Ordering::Relaxed) == 0 {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(json!({"error":"fcm_unavailable"})),
                    )
                } else {
                    (
                        StatusCode::ACCEPTED,
                        axum::Json(json!({"status":"accepted"})),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let (apps, device, host) = app_device(temp.path());
    let relay = PushRelay::with_relay(temp.path(), local_relay(base));
    relay
        .link(&device, &host, credentials(), || Ok(()))
        .unwrap();
    let notifications = Notifications::default();
    notifications.omp_alert(notice("p", "omp-alert/e2e"));
    tokio::select! {
        _ = async { axum::serve(listener, worker).await.unwrap() } => panic!(),
        _ = relay.run(&notifications, &apps) => panic!(),
        result = tokio::time::timeout(Duration::from_secs(10), async {
            let first = requests.recv().await.unwrap();
            let second = requests.recv().await.unwrap();
            assert_eq!(first, second);
            let plain: Value =
                serde_json::from_slice(&decrypt(&B64.decode(first).unwrap()).unwrap()).unwrap();
            assert_eq!(plain["tag"], "omp-alert/e2e");
            assert_eq!(plain["machine_id"], "local");
            assert_eq!(plain["pane_id"], "p");
            assert!(!plain.as_object().unwrap().contains_key("state"));
            assert!(tokio::time::timeout(Duration::from_millis(600), requests.recv()).await.is_err());
        }) => result.unwrap(),
    }
}
