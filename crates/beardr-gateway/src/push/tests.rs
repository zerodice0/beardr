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

use crate::host::{Herdr, Pane};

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

#[tokio::test]
async fn omp_alerts_use_their_own_payload_and_ignore_viewing_and_pane_alerts() {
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
    let (sub, keys, auth) = browser_subscription(format!("{origin}/201"));
    push.register("phone", sub, || true).unwrap();
    let notice = |pane: &str, tag: &str| crate::omp_alert::Notice {
        pane: pane.into(),
        terminal: if pane.is_empty() {
            String::new()
        } else {
            "t1".into()
        },
        title: "omp 제공자".into(),
        body: "제공자를 사용할 수 없습니다",
        tag: tag.into(),
    };
    // The terminal is being viewed and the pane has a pending completion of its own.
    let _viewing = push.notifications.viewing("local", "t1");
    transition(
        &push.notifications,
        State::Done,
        Instant::now() - Duration::from_secs(60),
    );
    let mut received = Vec::new();
    for (pane, tag) in [("w1:p1", "omp-alert/a"), ("", "omp-alert/b")] {
        push.notifications.omp_alert(notice(pane, tag));
        let receive = tokio::time::timeout(Duration::from_secs(4), messages.recv());
        let (headers, body) = tokio::select! {
            () = push.run(|_| true) => panic!("delivery loop returned"),
            message = receive => message.unwrap().unwrap(),
        };
        let urgency = headers
            .get("urgency")
            .map(|value| value.to_str().unwrap().to_owned());
        received.push((
            urgency,
            verify(headers, body, &public_key, &origin, &keys, &auth),
        ));
    }
    assert_eq!(
        received,
        [
            (
                Some("high".to_owned()),
                json!({"title":"omp 제공자","body":"제공자를 사용할 수 없습니다","tag":"omp-alert/a","machine_id":"local","pane_id":"w1:p1"})
            ),
            (
                None,
                json!({"title":"omp 제공자","body":"제공자를 사용할 수 없습니다","tag":"omp-alert/b","machine_id":null,"pane_id":null})
            ),
        ]
    );
    // Sent once; the viewed pane's completion stays cancelled and nothing repeats.
    assert!(tokio::time::timeout(Duration::from_millis(700), async {
        tokio::select! {
            () = push.run(|_| true) => {},
            message = messages.recv() => { message.unwrap(); }
        }
    })
    .await
    .is_err());
    push.notifications.omp_alert(notice("w1:p1", "omp-alert/c"));
    let alerts = push.notifications.take_omp_for_test();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0]["tag"], "omp-alert/c");
    server.abort();
}

fn private_file(path: &std::path::Path, bytes: &[u8], mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn state_files_are_created_private_and_reload_preserves_registrations() {
    use std::os::unix::fs::MetadataExt;
    let directory = tempfile::tempdir().unwrap();
    let push = Push::load(directory.path()).unwrap();
    assert!(!directory.path().join("vapid.json").exists());
    assert!(!directory.path().join("push-subscriptions.json").exists());
    let public_key = push.public_key().unwrap();
    let (subscription, ..) =
        browser_subscription("https://fcm.googleapis.com/fcm/send/example".into());
    push.register("phone", subscription.clone(), || true)
        .unwrap();
    for name in ["vapid.json", "push-subscriptions.json"] {
        let mode = std::fs::metadata(directory.path().join(name))
            .unwrap()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
    let reloaded = Push::load(directory.path()).unwrap();
    assert_eq!(reloaded.public_key().unwrap(), public_key);
    assert_eq!(
        reloaded.store.lock().unwrap().subscriptions[0].subscription,
        subscription
    );
}

#[test]
fn broad_or_linked_push_state_is_refused_and_left_untouched() {
    use std::os::unix::fs::MetadataExt;
    for name in ["vapid.json", "push-subscriptions.json"] {
        let directory = tempfile::tempdir().unwrap();
        let seed = Push::load(directory.path()).unwrap();
        let public_key = seed.public_key().unwrap();
        let (subscription, ..) =
            browser_subscription("https://fcm.googleapis.com/fcm/send/example".into());
        seed.register("phone", subscription, || true).unwrap();
        let path = directory.path().join(name);
        let saved = std::fs::read(&path).unwrap();

        for mode in [0o644, 0o640, 0o666] {
            private_file(&path, &saved, mode);
            let error = Push::load(directory.path()).err().unwrap();
            assert!(
                format!("{error:#}").contains("chmod 600"),
                "{name}: {error:#}"
            );
            assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, mode);
            assert_eq!(std::fs::read(&path).unwrap(), saved);
        }
        private_file(&path, &saved, 0o600);

        let target = directory.path().join("target.json");
        std::fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(Push::load(directory.path()).is_err(), "{name}");
        assert!(std::fs::symlink_metadata(&path).unwrap().is_symlink());
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&target, &path).unwrap();
        assert_eq!(
            Push::load(directory.path()).unwrap().public_key().unwrap(),
            public_key
        );
    }
}

#[test]
fn invalid_private_vapid_file_is_not_replaced_and_missing_is_not_a_read_error() {
    let directory = tempfile::tempdir().unwrap();
    let vapid = directory.path().join("vapid.json");
    private_file(&vapid, b"{broken", 0o600);
    assert!(Push::load(directory.path()).is_err());
    assert_eq!(std::fs::read(&vapid).unwrap(), b"{broken");

    let blocked = tempfile::tempdir().unwrap();
    let file_parent = blocked.path().join("file");
    std::fs::write(&file_parent, b"").unwrap();
    assert!(Push::load(&file_parent).is_err());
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
    let list = |status| [team_pane(Some("codex"), status, None)];
    statuses.update(&notifications, "ssh:remote", &list("done"));
    statuses.update(&notifications, "ssh:remote", &list("working"));
    statuses.update(&notifications, "ssh:remote", &list("done"));
    statuses.update(&notifications, "ssh:remote", &list("done"));
    let due = notifications.take_due(Instant::now() + Duration::from_secs(60), 4);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].tag, "ssh:remote/w1:p1");
}

fn team_pane(agent: Option<&str>, status: &str, team: Option<&str>) -> Pane {
    serde_json::from_value(team_pane_json(agent, status, team)).unwrap()
}

fn team_pane_json(agent: Option<&str>, status: &str, team: Option<&str>) -> Value {
    let mut pane = json!({
        "pane_id":"w1:p1", "terminal_id":"t1", "workspace_id":"w1", "tab_id":"w1:t1",
        "label":"팀", "agent":agent, "agent_status":status,
    });
    if let Some(team) = team {
        pane["tokens"] = json!({"team_state":team});
    }
    pane
}

#[test]
fn remote_team_polling_waits_and_completes_once_on_done_removal_or_agent_change() {
    for (raw, agent, team, token_ends_first) in [
        ("idle", Some("pi"), Some("done"), false),
        ("idle", Some("pi"), Some("done"), true),
        ("idle", Some("pi"), None, false),
        ("idle", Some("codex"), Some("waiting"), false),
        ("idle", None, Some("waiting"), false),
        ("done", Some("pi"), Some("done"), false),
        ("done", Some("pi"), None, false),
        ("done", Some("codex"), Some("waiting"), false),
    ] {
        let notifications = Notifications::default();
        let mut statuses = RemoteStatuses::default();
        let mut update = |agent, status, team| {
            statuses.update(
                &notifications,
                "ssh:remote",
                &[team_pane(agent, status, team)],
            );
        };
        let due = || notifications.take_due(Instant::now() + Duration::from_secs(60), 10);
        update(Some("pi"), "working", Some("working"));
        update(Some("pi"), raw, Some("working"));
        update(Some("pi"), raw, Some("waiting"));
        assert!(due().is_empty());
        update(Some("pi"), "working", Some("waiting"));
        update(Some("pi"), raw, Some("waiting"));
        assert!(due().is_empty());
        if token_ends_first {
            update(agent, "working", team);
            assert!(due().is_empty());
        }
        update(agent, raw, team);
        update(agent, raw, team);
        let completion = due();
        assert_eq!(completion.len(), 1);
        assert_eq!(completion[0].body, "작업이 끝났습니다");
        assert_eq!(completion[0].tag, "ssh:remote/w1:p1");
        assert!(due().is_empty());
    }
}

#[test]
fn remote_ordinary_panes_still_require_raw_done_and_team_blocked_still_notifies() {
    for (agent, team) in [
        (Some("pi"), None),
        (Some("claude"), Some("waiting")),
        (Some("codex"), Some("working")),
        (None, Some("waiting")),
    ] {
        let notifications = Notifications::default();
        let mut statuses = RemoteStatuses::default();
        for status in ["working", "idle"] {
            statuses.update(
                &notifications,
                "ssh:remote",
                &[team_pane(agent, status, team)],
            );
        }
        let due = || notifications.take_due(Instant::now() + Duration::from_secs(60), 10);
        assert!(due().is_empty());
        statuses.update(
            &notifications,
            "ssh:remote",
            &[team_pane(agent, "done", team)],
        );
        assert_eq!(due()[0].body, "작업이 끝났습니다");
    }

    let notifications = Notifications::default();
    let mut statuses = RemoteStatuses::default();
    for (status, token) in [("idle", "waiting"), ("blocked", "needs-you")] {
        statuses.update(
            &notifications,
            "ssh:remote",
            &[team_pane(Some("pi"), status, Some(token))],
        );
    }
    assert_eq!(
        notifications.take_due(Instant::now() + Duration::from_secs(10), 10)[0].body,
        "입력을 기다립니다"
    );
}

#[test]
fn team_question_defers_completion_in_either_event_order() {
    for raw in ["idle", "done"] {
        for token_first in [false, true] {
            for more_members in [false, true] {
                let notifications = Notifications::default();
                let mut statuses = RemoteStatuses::default();
                let mut update = |status, token| {
                    statuses.update(
                        &notifications,
                        "ssh:remote",
                        &[team_pane(Some("pi"), status, Some(token))],
                    );
                };
                let due = || {
                    notifications
                        .take_due(Instant::now() + Duration::from_secs(60), 10)
                        .into_iter()
                        .map(|payload| payload.body)
                        .collect::<Vec<_>>()
                };
                update(raw, "waiting");
                assert!(due().is_empty());
                if token_first {
                    update(raw, "needs-you");
                    assert!(due().is_empty(), "{raw}: question token without blocked");
                    update("blocked", "needs-you");
                    assert_eq!(due(), ["입력을 기다립니다"]);
                } else {
                    update("blocked", "waiting");
                    assert_eq!(due(), ["입력을 기다립니다"]);
                    update("blocked", "needs-you");
                    assert!(due().is_empty(), "{raw}: duplicate after blocked");
                }
                if more_members {
                    update("blocked", "working");
                    update("working", "working");
                    update(raw, "waiting");
                    assert!(due().is_empty(), "{raw}: a member is still running");
                } else if token_first {
                    update("blocked", "done");
                    assert!(due().is_empty(), "{raw}: herdr is still blocked");
                } else {
                    update(raw, "needs-you");
                    assert!(due().is_empty(), "{raw}: question token is still active");
                }
                update(raw, "done");
                update(raw, "done");
                assert_eq!(due(), ["작업이 끝났습니다"]);
                assert!(due().is_empty());
            }
        }
    }
}

#[tokio::test]
async fn local_team_watch_uses_status_events_and_metadata_updates() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let herdr = Herdr {
        socket,
        binary: "herdr".into(),
        label: "local".into(),
        remote: None,
        tab_focus: Default::default(),
    };
    let notifications = Arc::new(Notifications::default());
    let watcher = tokio::spawn({
        let notifications = Arc::clone(&notifications);
        async move { watch_local(&herdr, &notifications).await }
    });
    timeout(Duration::from_secs(5), async {
        let baseline = json!({"id":"beardr","result":{"panes":[
            team_pane_json(Some("pi"), "working", Some("working")),
            {"pane_id":"w1:p2", "terminal_id":"t2", "workspace_id":"w1", "tab_id":"w1:t1",
             "agent":"codex", "agent_status":"idle"},
        ]}});
        write_event(
            &mut watch_rpc(&listener, "pane.list").await.0,
            baseline.clone(),
        )
        .await;
        let (mut stream, request) = watch_rpc(&listener, "events.subscribe").await;
        assert!(request["params"]["subscriptions"]
            .as_array()
            .unwrap()
            .contains(&json!({"type":"pane.updated"})));
        write_event(
            &mut stream,
            json!({"id":"beardr-push","result":{"type":"subscription_started"}}),
        )
        .await;
        write_event(&mut watch_rpc(&listener, "pane.list").await.0, baseline).await;
        let event = |status| {
            json!({"event":"pane.agent_status_changed","data":{
                "pane_id":"w1:p1","agent":"pi","agent_status":status,
            }})
        };
        let metadata = |status, team| {
            json!({"event":"pane_updated","data":{
                "pane":team_pane_json(Some("pi"), status, Some(team)),
            }})
        };
        for update in [
            event("idle"),
            metadata("idle", "waiting"),
            event("working"),
            event("done"),
            metadata("done", "waiting"),
        ] {
            write_event(&mut stream, update).await;
        }
        // An event on the other pane confirms that the watcher processed the preceding events.
        write_event(
            &mut stream,
            json!({"event":"pane.agent_status_changed","data":{
                "pane_id":"w1:p2","agent":"codex","agent_status":"blocked",
            }}),
        )
        .await;
        waiting_deadline(&notifications, "w1:p2", State::Blocked).await;
        let due =
            |seconds| notifications.take_due(Instant::now() + Duration::from_secs(seconds), 10);
        let before_done = due(60);
        assert_eq!(before_done.len(), 1);
        assert_eq!(before_done[0].tag, "local/w1:p2");
        for update in [metadata("done", "done"), metadata("done", "done")] {
            write_event(&mut stream, update).await;
        }
        waiting_deadline(&notifications, "w1:p1", State::Done).await;
        let completion = due(60);
        assert_eq!(completion.len(), 1);
        assert_eq!(completion[0].body, "작업이 끝났습니다");
        for update in [
            metadata("idle", "waiting"),
            event("blocked"),
            metadata("blocked", "needs-you"),
        ] {
            write_event(&mut stream, update).await;
        }
        waiting_deadline(&notifications, "w1:p1", State::Blocked).await;
        let blocked = due(60);
        assert_eq!(blocked.len(), 1);
        assert_eq!(blocked[0].body, "입력을 기다립니다");
        for update in [
            metadata("blocked", "working"),
            event("working"),
            metadata("working", "waiting"),
            event("done"),
            metadata("done", "done"),
        ] {
            write_event(&mut stream, update).await;
        }
        waiting_deadline(&notifications, "w1:p1", State::Done).await;
        let completion = due(60);
        assert_eq!(completion.len(), 1);
        assert_eq!(completion[0].body, "작업이 끝났습니다");
    })
    .await
    .unwrap();
    watcher.abort();
    assert!(watcher.await.unwrap_err().is_cancelled());
}

async fn accept_team_generation(listener: &UnixListener, panes: Vec<Value>) -> UnixStream {
    let reply = json!({"id":"beardr","result":{"panes":panes}});
    let (mut first, _) = watch_rpc(listener, "pane.list").await;
    write_event(&mut first, reply.clone()).await;
    let (mut stream, _) = watch_rpc(listener, "events.subscribe").await;
    write_event(
        &mut stream,
        json!({"id":"beardr-push","result":{"type":"subscription_started"}}),
    )
    .await;
    let (mut latest, _) = watch_rpc(listener, "pane.list").await;
    write_event(&mut latest, reply).await;
    stream
}

#[tokio::test]
async fn local_team_completion_survives_pane_creation_closure_and_move() {
    for (raw, reason) in ["idle", "done"]
        .into_iter()
        .flat_map(|raw| ["pane_created", "pane_closed", "pane_moved"].map(|reason| (raw, reason)))
    {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("herdr.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let herdr = Herdr {
            socket,
            binary: "herdr".into(),
            label: "local".into(),
            remote: None,
            tab_focus: Default::default(),
        };
        let notifications = Arc::new(Notifications::default());
        let watcher = tokio::spawn({
            let notifications = Arc::clone(&notifications);
            async move { watch_local(&herdr, &notifications).await }
        });
        timeout(Duration::from_secs(5), async {
            let mut initial = vec![team_pane_json(Some("pi"), raw, Some("waiting"))];
            let other =
                json!({"pane_id":"w1:p2","terminal_id":"t2","workspace_id":"w1","tab_id":"w1:t1"});
            if reason == "pane_closed" {
                initial.push(other.clone());
            }
            let mut first = accept_team_generation(&listener, initial).await;
            let mut current = team_pane_json(Some("pi"), "working", None);
            if reason != "pane_closed" {
                // The token has already disappeared, but the main pane has not finished its turn.
                write_event(
                    &mut first,
                    json!({"event":"pane_updated","data":{"pane":current}}),
                )
                .await;
            }
            let data = match reason {
                "pane_created" => json!({"pane":other}),
                "pane_closed" => {
                    // No status event arrives; the next snapshot is the first sign of completion.
                    current = team_pane_json(Some("pi"), raw, Some("done"));
                    json!({"pane_id":"w1:p2"})
                }
                "pane_moved" => {
                    current["pane_id"] = json!("w2:p1");
                    current["workspace_id"] = json!("w2");
                    current["tab_id"] = json!("w2:t1");
                    json!({"previous_pane_id":"w1:p1","pane":current})
                }
                _ => unreachable!(),
            };
            write_event(&mut first, json!({"event":reason,"data":data})).await;
            let mut next_panes = vec![current.clone()];
            if reason == "pane_created" {
                next_panes.push(other);
            }
            let mut second = accept_team_generation(&listener, next_panes).await;
            let pane_id = current["pane_id"].as_str().unwrap();
            if reason != "pane_closed" {
                write_event(
                    &mut second,
                    json!({"event":"pane.agent_status_changed","data":{
                        "pane_id":pane_id,"agent":"pi","agent_status":raw,
                    }}),
                )
                .await;
            }
            waiting_deadline(&notifications, pane_id, State::Done).await;
            let completion = notifications.take_due(Instant::now() + Duration::from_secs(60), 10);
            assert_eq!(completion.len(), 1, "{reason}");
            assert_eq!(completion[0].tag, format!("local/{pane_id}"));
        })
        .await
        .unwrap_or_else(|err| panic!("{reason}: {err}"));
        watcher.abort();
        assert!(watcher.await.unwrap_err().is_cancelled());
    }
}

#[test]
fn team_completion_waits_through_two_member_results_in_either_event_order() {
    for raw in ["idle", "done"] {
        for token_first in [false, true] {
            let notifications = Notifications::default();
            let mut statuses = RemoteStatuses::default();
            let mut settle = |previous: (&str, &str), next_status, next_token| {
                let changes = if token_first {
                    [(previous.0, next_token), (next_status, next_token)]
                } else {
                    [(next_status, previous.1), (next_status, next_token)]
                };
                for (status, token) in changes {
                    statuses.update(
                        &notifications,
                        "ssh:remote",
                        &[team_pane(Some("pi"), status, Some(token))],
                    );
                }
            };
            let due = || notifications.take_due(Instant::now() + Duration::from_secs(60), 10);
            settle(("working", "working"), "working", "working");
            // Main turn settles while both members are running.
            settle(("working", "working"), raw, "waiting");
            assert!(
                due().is_empty(),
                "{raw}, token_first={token_first}, two members"
            );
            // First result wakes the main turn, but the second member is still running.
            settle((raw, "waiting"), "working", "working");
            settle(("working", "working"), raw, "waiting");
            assert!(
                due().is_empty(),
                "{raw}, token_first={token_first}, one member"
            );
            settle((raw, "waiting"), "working", "working");
            settle(("working", "working"), raw, "done");
            settle((raw, "done"), raw, "done");
            let completion = due();
            assert_eq!(completion.len(), 1, "{raw}, token_first={token_first}");
            assert_eq!(completion[0].body, "작업이 끝났습니다");
            assert!(due().is_empty());
        }
    }
}

#[tokio::test]
async fn local_waiting_snapshot_recovers_after_gateway_restart_and_handles_pane_loss() {
    for (raw, outcome) in ["idle", "done"]
        .into_iter()
        .flat_map(|raw| ["team_done", "agent_lost", "pane_closed"].map(|outcome| (raw, outcome)))
    {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("herdr.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let spawn_gateway_watch = |notifications: Arc<Notifications>| {
            let herdr = Herdr {
                socket: socket.clone(),
                binary: "herdr".into(),
                label: "local".into(),
                remote: None,
                tab_focus: Default::default(),
            };
            tokio::spawn(async move { watch_local(&herdr, &notifications).await })
        };
        let old_notifications = Arc::new(Notifications::default());
        let old_watcher = spawn_gateway_watch(Arc::clone(&old_notifications));
        let baseline = vec![team_pane_json(Some("pi"), raw, Some("waiting"))];
        let notifications = Arc::new(Notifications::default());
        let due = || notifications.take_due(Instant::now() + Duration::from_secs(60), 10);
        timeout(Duration::from_secs(5), async {
            let old_stream = accept_team_generation(&listener, baseline.clone()).await;
            old_watcher.abort();
            assert!(old_watcher.await.unwrap_err().is_cancelled());
            drop(old_stream);
            assert!(old_notifications.take_due(Instant::now() + Duration::from_secs(60), 10).is_empty());

            // A restarted gateway has neither the old watcher nor its notifications.
            let watcher = spawn_gateway_watch(Arc::clone(&notifications));
            let mut stream = accept_team_generation(&listener, baseline).await;
            assert!(due().is_empty());
            let terminal_ended = json!({"event":"pane.agent_status_changed","data":{
                "pane_id":"w1:p1","agent":null,"agent_status":raw,
            }});
            if outcome == "pane_closed" {
                write_event(&mut stream, json!({"event":"pane_closed","data":{"pane_id":"w1:p1"}})).await;
                let _empty = accept_team_generation(&listener, vec![]).await;
                assert!(due().is_empty());
            } else {
                let update = if outcome == "team_done" {
                    json!({"event":"pane_updated","data":{"pane":team_pane_json(Some("pi"),raw,Some("done"))}})
                } else {
                    terminal_ended
                };
                write_event(&mut stream, update.clone()).await;
                write_event(&mut stream, update).await;
                waiting_deadline(&notifications, "w1:p1", State::Done).await;
                let completion = due();
                assert_eq!(completion.len(), 1, "{raw}, {outcome}");
                assert_eq!(completion[0].body, "작업이 끝났습니다");
                assert!(due().is_empty());
            }
            watcher.abort();
            assert!(watcher.await.unwrap_err().is_cancelled());
        }).await.unwrap_or_else(|err| panic!("{raw}, {outcome}: {err}"));
    }
}
