use axum::{body::Bytes, extract::Path as RoutePath, http::HeaderMap, routing::post, Router};
use ece::EcKeyComponents;
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UnixListener, UnixStream},
    sync::mpsc,
    time::{sleep, timeout},
};

use crate::host::Herdr;

use super::*;

fn pane() -> (PaneKey, TerminalKey) {
    (
        PaneKey {
            machine: "local".into(),
            pane: "w1:p1".into(),
        },
        TerminalKey {
            machine: "local".into(),
            terminal: "t1".into(),
        },
    )
}

fn transition(notifications: &Notifications, status: State, at: Instant) {
    let (pane, terminal) = pane();
    notifications.transition(pane, terminal, "편집기".into(), status, at);
}

#[test]
fn waits_for_each_done_and_cancels_when_any_device_views() {
    let notifications = Notifications::default();
    let now = Instant::now();
    let after = |seconds| now + Duration::from_secs(seconds);
    transition(&notifications, State::Blocked, now);
    assert!(notifications.take_due(after(9), 10).is_empty());
    assert_eq!(
        notifications.take_due(after(10), 10)[0].body,
        "입력을 기다립니다"
    );
    transition(&notifications, State::Done, after(10));
    transition(&notifications, State::Other, after(11));
    transition(&notifications, State::Done, after(12));
    assert!(notifications.take_due(after(69), 10).is_empty());
    assert_eq!(
        notifications.take_due(after(70), 10)[0].body,
        "작업이 끝났습니다"
    );
    assert_eq!(notifications.take_due(after(72), 10)[0].tag, "local/w1:p1");

    transition(&notifications, State::Done, after(73));
    let viewer1 = notifications.viewing("local", "t1");
    let viewer2 = notifications.viewing("local", "t1");
    drop(viewer1);
    transition(&notifications, State::Blocked, after(74));
    drop(viewer2);
    assert!(notifications.take_due(after(200), 10).is_empty());
    transition(&notifications, State::Done, after(201));
    assert_eq!(notifications.take_due(after(261), 10).len(), 1);
}

#[test]
fn cancels_stale_alerts_when_the_pane_starts_working_or_changes_alert_status() {
    for (previous, next, expected) in [
        ("done", "working", None),
        ("done", "blocked", Some("입력을 기다립니다")),
        ("blocked", "working", None),
        ("blocked", "done", Some("작업이 끝났습니다")),
    ] {
        let notifications = Notifications::default();
        let now = Instant::now();
        transition(&notifications, State::parse(Some(previous)), now);
        transition(
            &notifications,
            State::parse(Some(next)),
            now + Duration::from_secs(1),
        );
        let due = notifications.take_due(now + Duration::from_secs(61), 10);
        assert_eq!(
            due.iter().map(|payload| payload.body).collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>(),
            "{previous} to {next}"
        );
    }
}

fn browser_subscription(endpoint: String) -> (Subscription, EcKeyComponents, [u8; 16]) {
    let (key, auth) = ece::generate_keypair_and_auth_secret().unwrap();
    let subscription = Subscription {
        endpoint,
        keys: Keys {
            p256dh: B64.encode(key.pub_as_raw().unwrap()),
            auth: B64.encode(auth),
        },
    };
    (subscription, key.raw_components().unwrap(), auth)
}

fn verify(
    headers: HeaderMap,
    body: Bytes,
    public_key: &str,
    origin: &str,
    keys: &EcKeyComponents,
    auth: &[u8],
) -> Value {
    assert_eq!(headers["content-encoding"], "aes128gcm");
    assert_eq!(headers["ttl"], "300");
    let authorization = headers["authorization"]
        .to_str()
        .unwrap()
        .strip_prefix("vapid t=")
        .unwrap();
    let (jwt, key) = authorization.split_once(',').unwrap();
    assert_eq!(key.trim().strip_prefix("k=").unwrap(), public_key);
    let (signed, signature) = jwt.rsplit_once('.').unwrap();
    let (header, claims) = signed.split_once('.').unwrap();
    let json = |value| serde_json::from_slice::<Value>(&B64.decode(value).unwrap()).unwrap();
    assert_eq!(json(header)["alg"], "ES256");
    let claims = json(claims);
    assert_eq!(claims["aud"], origin);
    assert_eq!(claims["sub"], "https://github.com/zerodice0/beardr");
    VerifyingKey::from_sec1_bytes(&B64.decode(public_key).unwrap())
        .unwrap()
        .verify(
            signed.as_bytes(),
            &Signature::from_slice(&B64.decode(signature).unwrap()).unwrap(),
        )
        .unwrap();
    serde_json::from_slice(&ece::decrypt(keys, auth, &body).unwrap()).unwrap()
}

#[tokio::test]
async fn sends_encrypted_transition_and_test_then_removes_404_and_410() {
    let (observed, mut messages) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let service = Router::new().route(
        "/{status}",
        post(
            move |RoutePath(status): RoutePath<u16>, headers: HeaderMap, body: Bytes| {
                let observed = observed.clone();
                async move {
                    observed.send((headers, body)).unwrap();
                    StatusCode::from_u16(status).unwrap()
                }
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let directory = tempfile::tempdir().unwrap();
    let push = Push::load(directory.path()).unwrap();
    let public_key = push.public_key().unwrap();
    assert_eq!(
        Push::load(directory.path()).unwrap().public_key().unwrap(),
        public_key
    );
    let (sub, keys, auth) = browser_subscription(format!("{origin}/201"));
    assert!(!sub.valid()); // Only this isolated transport fixture uses HTTP.
    push.register("phone", sub.clone(), || true).unwrap();
    assert_eq!(
        push.register("other", sub.clone(), || true),
        Err(RegisterError::Conflict)
    );
    push.remove("other", &sub.endpoint).unwrap();
    assert_eq!(
        push.test("phone", &sub.endpoint, |_| true).await,
        Delivery::Sent
    );
    let (headers, body) = messages.recv().await.unwrap();
    assert!(!headers.contains_key("urgency"));
    assert_eq!(
        verify(headers, body, &public_key, &origin, &keys, &auth),
        json!({
            "title":"beardr","body":"알림을 켰습니다","tag":"beardr-test","machine_id":null,"pane_id":null
        })
    );

    for (state, message_body) in [
        (State::Blocked, "입력을 기다립니다"),
        (State::Done, "작업이 끝났습니다"),
    ] {
        transition(
            &push.notifications,
            state,
            Instant::now() - Duration::from_secs(60),
        );
        let receive = tokio::time::timeout(Duration::from_secs(4), messages.recv());
        let (headers, body) = tokio::select! {
            () = push.run(|_| true) => panic!("delivery loop returned"),
            message = receive => message.unwrap().unwrap(),
        };
        assert_eq!(headers["urgency"], "high");
        assert_eq!(
            verify(headers, body, &public_key, &origin, &keys, &auth),
            json!({
                "title":"편집기","body":message_body,"tag":"local/w1:p1","machine_id":"local","pane_id":"w1:p1"
            })
        );
    }

    for status in [404, 410] {
        let expired = Subscription {
            endpoint: format!("{origin}/{status}"),
            ..sub.clone()
        };
        push.register("phone", expired.clone(), || true).unwrap();
        assert_eq!(
            push.test("phone", &expired.endpoint, |_| true).await,
            Delivery::Gone
        );
        assert_eq!(
            push.test("phone", &expired.endpoint, |_| true).await,
            Delivery::Missing
        );
        let stored: Vec<Stored> = read_json(&directory.path().join("push-subscriptions.json"))
            .unwrap()
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].subscription, sub);
    }
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[test]
fn validates_endpoint_and_exact_browser_keys() {
    let (subscription, ..) =
        browser_subscription("https://fcm.googleapis.com/fcm/send/example".into());
    assert!(subscription.valid());
    for endpoint in [
        "http://fcm.googleapis.com/fcm/send/example",
        "https://example.com/push",
        "https://fcm.googleapis.com.example.com/push",
        "https://fcm.googleapis.com@127.0.0.1/push",
        "https://fcm.googleapis.com:444/push",
        "https://fcm.googleapis.com/push#fragment",
    ] {
        assert!(!Subscription {
            endpoint: endpoint.into(),
            ..subscription.clone()
        }
        .valid());
    }
    assert!(!Subscription {
        keys: Keys {
            p256dh: B64.encode([0; 65]),
            ..subscription.keys.clone()
        },
        ..subscription
    }
    .valid());
}

async fn write_event(socket: &mut UnixStream, value: Value) {
    socket
        .write_all(format!("{value}\n").as_bytes())
        .await
        .unwrap();
}

#[tokio::test]
async fn watches_local_events_and_reconnects_after_events_lost_and_eof() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let herdr = Herdr {
        socket,
        binary: "herdr".into(),
        label: "TEST".into(),
        remote: None,
        tab_focus: Default::default(),
    };
    let notifications = Arc::new(Notifications::default());
    let watcher = tokio::spawn({
        let notifications = Arc::clone(&notifications);
        async move { watch_local(&herdr, &notifications).await }
    });
    timeout(Duration::from_secs(8), async {
        let working = ["working"; 3];
        reply_with_panes(watch_rpc(&listener, "pane.list").await.0, working).await;
        let mut first = accept_subscription(&listener).await;
        reply_with_panes(watch_rpc(&listener, "pane.list").await.0, working).await;
        write_event(
            &mut first,
            json!({"event":"pane.agent_status_changed", "data":{"pane_id":"w1:p2","agent_status":"blocked"}}),
        )
        .await;
        let blocked = waiting_deadline(&notifications, "w1:p2", State::Blocked).await;
        write_event(
            &mut first,
            json!({"id":"beardr-push","error":{"code":"events_lost"}}),
        )
        .await;
        let (before_retry, _) = watch_rpc(&listener, "pane.list").await;
        assert_eq!(waiting_deadline(&notifications, "w1:p2", State::Blocked).await, blocked);
        reply_with_panes(before_retry, ["working", "blocked", "working"]).await;
        let second = accept_subscription(&listener).await;
        reply_with_panes(watch_rpc(&listener, "pane.list").await.0, ["done", "blocked", "working"]).await;
        waiting_deadline(&notifications, "w1:p1", State::Done).await;
        assert_eq!(waiting_deadline(&notifications, "w1:p2", State::Blocked).await, blocked);

        drop(second);
        let (before_retry, _) = watch_rpc(&listener, "pane.list").await;
        assert_eq!(waiting_deadline(&notifications, "w1:p2", State::Blocked).await, blocked);
        reply_with_panes(before_retry, ["done", "blocked", "working"]).await;
        let _third = accept_subscription(&listener).await;
        reply_with_panes(watch_rpc(&listener, "pane.list").await.0, ["working", "working", "blocked"]).await;
        waiting_deadline(&notifications, "w1:p3", State::Blocked).await;
        let due = notifications.take_due(Instant::now() + Duration::from_secs(60), 10);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].tag, "local/w1:p3");
        assert_eq!(due[0].body, "입력을 기다립니다");
    })
    .await
    .unwrap();
    watcher.abort();
    assert!(watcher.await.unwrap_err().is_cancelled());
}

async fn watch_rpc(listener: &UnixListener, method: &str) -> (UnixStream, Value) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    let request: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(request["method"], method);
    (stream.into_inner(), request)
}

async fn reply_with_panes(mut stream: UnixStream, statuses: [&str; 3]) {
    let panes: Vec<_> = statuses
        .iter()
        .enumerate()
        .map(|(index, status)| {
            json!({
                "pane_id":format!("w1:p{}", index + 1), "terminal_id":format!("t{}", index + 1),
                "workspace_id":"w1", "tab_id":"w1:t1", "label":"편집기", "agent_status":status,
            })
        })
        .collect();
    write_event(&mut stream, json!({"id":"beardr","result":{"panes":panes}})).await;
}

async fn accept_subscription(listener: &UnixListener) -> UnixStream {
    let (mut stream, request) = watch_rpc(listener, "events.subscribe").await;
    for index in 1..=3 {
        assert!(request["params"]["subscriptions"]
            .as_array()
            .unwrap()
            .contains(
                &json!({"type":"pane.agent_status_changed","pane_id":format!("w1:p{index}")})
            ));
    }
    write_event(
        &mut stream,
        json!({"id":"beardr-push","result":{"type":"subscription_started"}}),
    )
    .await;
    stream
}

async fn waiting_deadline(notifications: &Notifications, pane: &str, state: State) -> Instant {
    loop {
        let deadline = notifications
            .0
            .lock()
            .unwrap()
            .waiting
            .iter()
            .find_map(|item| {
                (item.pane.pane == pane && item.state == state).then_some(item.deadline)
            });
        if let Some(deadline) = deadline {
            return deadline;
        }
        sleep(Duration::from_millis(10)).await;
    }
}

#[test]
fn remote_polling_reports_changes_but_not_first_snapshot_or_repeat() {
    let notifications = Notifications::default();
    let mut statuses = RemoteStatuses::default();
    let list = |status| {
        [json!({"paneId":"w1:p1", "terminalId":"t1", "label":"원격", "agentStatus":status})]
    };
    statuses.update(&notifications, "ssh:remote", &list("done"));
    statuses.update(&notifications, "ssh:remote", &list("working"));
    statuses.update(&notifications, "ssh:remote", &list("done"));
    statuses.update(&notifications, "ssh:remote", &list("done"));
    let due = notifications.take_due(Instant::now() + Duration::from_secs(60), 4);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].tag, "ssh:remote/w1:p1");
}
