use std::{env, future::IntoFuture, path::Path, time::Duration};

use axum::{body::Body, http::Request};
use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::{TcpListener, TcpStream, UnixListener},
    task::JoinHandle,
};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message as WsMessage},
    WebSocketStream,
};
use tower::ServiceExt;

use super::*;

const ORIGIN: &str = "https://pc.tail.ts.net";
const HOST: &str = "pc.tail.ts.net";
const OWNER: &str = "100.64.0.1";
const GUEST: &str = "100.64.0.2";

async fn fake_local(path: &Path) -> JoinHandle<()> {
    fake_local_with_status(path, || {
        Json(
            json!({"BackendState":"Running", "Self":{"ID":"self","TailscaleIPs":["100.64.0.6","fd7a:115c:a1e0::7"],"UserID":1,"DNSName":"pc.tail.ts.net."}}),
        )
    })
}

fn fake_local_with_status(
    path: &Path,
    status: impl Fn() -> Json<Value> + Clone + Send + Sync + 'static,
) -> JoinHandle<()> {
    let listener = UnixListener::bind(path).unwrap();
    let routes = Router::new()
        .route("/localapi/v0/status", get(move || { let status = status.clone(); async move { status() } }))
        .route("/localapi/v0/whois", get(|Query(query): Query<std::collections::HashMap<String, String>>| async move {
            let response = match query.get("addr").map(String::as_str) {
                Some("100.64.0.1:0") => json!({"Node":{"StableID":"owner","User":1}, "UserProfile":{"ID":1}}),
                Some("100.64.0.2:0") => json!({"Node":{"StableID":"guest","User":2}, "UserProfile":{"ID":2}}),
                Some("100.64.0.3:0") => json!({"Node":{"StableID":"tagged","User":1,"Tags":["tag:device"]}, "UserProfile":{"ID":1}}),
                Some("100.64.0.5:0") => json!({"Node":{"StableID":"self","User":1}, "UserProfile":{"ID":1}}),
                Some("100.64.0.6:0" | "[fd7a:115c:a1e0::7]:0") => json!({"Node":{"StableID":"self-ip","User":1}, "UserProfile":{"ID":1}}),
                Some("100.64.0.7:0") => json!({"Node":{"StableID":"router","User":1,"PrimaryRoutes":["192.0.2.0/24"]}, "UserProfile":{"ID":1}}),
                Some("100.64.0.8:0") => json!({"Node":{"StableID":"second-guest","User":2}, "UserProfile":{"ID":2}}),
                Some("100.64.0.9:0") => json!({"Node":{"StableID":"guest","User":3}, "UserProfile":{"ID":3}}),
                Some("100.64.0.10:0") => json!({"Node":{"StableID":"guest","User":2}, "UserProfile":{"ID":2}}),
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            Json(response).into_response()
        }));
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() })
}

fn app(dir: &Path, socket: PathBuf) -> Arc<App> {
    let (stop, rx) = watch::channel(false);
    Arc::new(App {
        auth: Mutex::new(Auth::load(dir.join("devices.json")).unwrap()),
        local: LocalApi(dir.join("local.sock")),
        identity_limit: Default::default(),
        self_cache: Default::default(),
        herdr: Herdr {
            socket,
            binary: "herdr".into(),
            label: "Test PC".into(),
        },
        home: dir.into(),
        pi_dir: dir.into(),
        dist: dir.into(),
        terminals: Terminals::new(rx),
        stop,
        revocations: watch::channel(0).0,
    })
}

fn req(method: &str, path: &str, ip: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header("x-forwarded-host", HOST)
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-for", ip)
}

fn body() -> Body {
    Body::empty()
}

#[tokio::test]
async fn owner_whois_pair_cookie_revoke_and_origin() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let local = fake_local(&app.local.0).await;
    let router = router(app.clone());
    let response = router
        .clone()
        .oneshot(req("GET", "/api/session", OWNER).body(body()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap()
        .contains("'wasm-unsafe-eval'"));
    for ip in [
        GUEST,
        "100.64.0.3",
        "100.64.0.4",
        "100.64.0.5",
        "100.64.0.6",
        "100.64.0.7",
        "fd7a:115c:a1e0::7",
    ] {
        let response = router
            .clone()
            .oneshot(
                req("GET", "/api/session", ip)
                    .header("tailscale-user-login", "owner@example.invalid")
                    .body(body())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let code = app.auth.lock().unwrap().issue(Instant::now());
    let failure = router
        .clone()
        .oneshot(
            req("POST", "/api/devices/pair", "100.64.0.3")
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"code":"wrong"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(failure.status(), StatusCode::UNAUTHORIZED);
    let payload = axum::body::to_bytes(failure.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&payload).unwrap(),
        json!({"error": {"code": "invalid_code", "attemptsRemaining": 4}}),
    );
    let response = router
        .clone()
        .oneshot(
            req("POST", "/api/devices/pair", GUEST)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(json!({"code":code}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains("HttpOnly; Secure; SameSite=Strict; Max-Age=31536000"));
    let cookie = cookie.split(';').next().unwrap();
    let response = router
        .clone()
        .oneshot(
            req("GET", "/api/session", GUEST)
                .header("cookie", cookie)
                .body(body())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    for (ip, expected) in [
        ("100.64.0.8", StatusCode::UNAUTHORIZED),
        ("100.64.0.9", StatusCode::UNAUTHORIZED),
        ("100.64.0.10", StatusCode::OK),
    ] {
        let response = router
            .clone()
            .oneshot(
                req("GET", "/api/session", ip)
                    .header("cookie", cookie)
                    .body(body())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let id = app.auth.lock().unwrap().devices()[0].id.clone();
    let path = format!("/api/devices/{id}");
    for (ip, origin, expected) in [
        (OWNER, "https://untrusted.ts.net", StatusCode::FORBIDDEN),
        (GUEST, ORIGIN, StatusCode::FORBIDDEN),
        (OWNER, ORIGIN, StatusCode::NO_CONTENT),
    ] {
        let response = router
            .clone()
            .oneshot(
                req("DELETE", &path, ip)
                    .header("origin", origin)
                    .header("cookie", cookie)
                    .body(body())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let response = router
        .clone()
        .oneshot(
            req("GET", "/api/session", GUEST)
                .header("cookie", cookie)
                .body(body())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let result =
        tokio_tungstenite::connect_async(ws_request(addr, "https://untrusted.ts.net")).await;
    assert!(
        matches!(result, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == StatusCode::FORBIDDEN)
    );
    web.abort();
    local.abort();
}

fn ws_request(addr: std::net::SocketAddr, origin: &str) -> Request<()> {
    let mut request = format!("ws://{addr}/api/ws").into_client_request().unwrap();
    for (k, v) in [
        ("x-forwarded-host", HOST),
        ("x-forwarded-proto", "https"),
        ("x-forwarded-for", OWNER),
        ("origin", origin),
    ] {
        request
            .headers_mut()
            .insert(k, HeaderValue::from_str(v).unwrap());
    }
    request
}

type Browser = WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

async fn write(browser: &mut Browser, message: Value) {
    browser
        .send(WsMessage::Text(message.to_string().into()))
        .await
        .unwrap();
}

async fn read(browser: &mut Browser) -> Value {
    let message = timeout(Duration::from_secs(6), browser.next())
        .await
        .expect("browser message timed out")
        .unwrap()
        .unwrap();
    let WsMessage::Text(message) = message else {
        panic!("unexpected WebSocket message: {message:?}");
    };
    serde_json::from_str(&message).unwrap()
}

async fn ready(browser: &mut Browser) {
    loop {
        let msg = read(browser).await;
        match msg["type"].as_str() {
            Some("snapshot" | "pty-data") => {
                write(browser, json!({"type":"pty-ack","offset":msg["offset"]})).await
            }
            Some("input-ready") => break,
            _ => panic!("unexpected ready response: {msg:?}"),
        }
    }
}

#[tokio::test]
#[ignore = "requires an explicitly isolated named herdr server and disposable shell pane"]
async fn isolated_herdr_gateway_roundtrip() {
    let socket = PathBuf::from(
        env::var_os("BEARDR_TEST_HERDR_SOCKET").expect("explicit isolated socket required"),
    );
    let isolated = PathBuf::from(
        env::var_os("BEARDR_TEST_ROOT").expect("explicit isolated XDG root required"),
    );
    assert!(socket.starts_with(isolated.join("config/herdr/sessions")));
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), socket);
    let local = fake_local(&app.local.0).await;
    let pane_list = app.herdr.list().await.unwrap();
    assert_eq!(pane_list.as_array().unwrap().len(), 1);
    let terminal = pane_list[0]["terminalId"].as_str().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, router(app.clone())).into_future());
    let open =
        |kind| json!({"type":kind,"hostId":"local","terminalId":terminal,"cols":80,"rows":24});
    // Hold the real herdr terminal outside the gateway, then test both herdr's
    // busy diagnostic and the command-line --takeover path.
    let (external_pty, mut external) =
        crate::pty::Pty::spawn(&app.herdr, terminal, 80, 24, false).unwrap();
    timeout(Duration::from_secs(5), async {
        let mut received = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let count = external_pty.read(&mut buffer).await.unwrap();
            assert_ne!(count, 0);
            received.extend_from_slice(&buffer[..count]);
            if received.windows(8).any(|part| part == b"\x1b[?2026h") {
                break;
            }
        }
    })
    .await
    .unwrap();
    let (mut busy, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(&mut busy, open("attach")).await;
    loop {
        let message = read(&mut busy).await;
        if message["type"] == "error" {
            assert_eq!(message["code"], "attach_busy");
            break;
        }
        assert!(matches!(
            message["type"].as_str(),
            Some("snapshot" | "pty-data")
        ));
    }
    let close = busy.next().await.unwrap().unwrap();
    assert!(matches!(close, WsMessage::Close(Some(frame)) if u16::from(frame.code) == 1011));
    let (mut first, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(&mut first, open("take-over")).await;
    ready(&mut first).await;
    timeout(Duration::from_secs(3), external.wait())
        .await
        .expect("real herdr client was not displaced")
        .unwrap();
    let (mut observer, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(&mut observer, open("attach")).await;
    let replay = read(&mut observer).await;
    assert_eq!(replay["type"], "snapshot");
    assert_eq!(replay["role"], "observer");
    assert_ne!(replay["offset"], 0);
    write(
        &mut observer,
        json!({"type":"pty-ack","offset":replay["offset"]}),
    )
    .await;
    write(
        &mut first,
        json!({"type":"input","id":1,"data":"printf '%s%s\\n' 'beardr-' 'roundtrip'"}),
    )
    .await;
    let mut echoed = Vec::new();
    let mut accepted = false;
    while !accepted || !echoed.windows(11).any(|part| part == b"'roundtrip'") {
        let msg = read(&mut first).await;
        if msg["type"] == "pty-data" {
            echoed.extend(STANDARD.decode(msg["data"].as_str().unwrap()).unwrap());
            write(&mut first, json!({"type":"pty-ack","offset":msg["offset"]})).await;
        } else if msg["type"] == "input-accepted" {
            assert_eq!(msg["id"], 1);
            accepted = true;
        }
    }
    write(
        &mut first,
        json!({"type":"send-keys","id":2,"keys":["enter"]}),
    )
    .await;
    let mut joined = Vec::new();
    loop {
        let msg = read(&mut observer).await;
        assert_eq!(msg["type"], "pty-data");
        joined.extend(STANDARD.decode(msg["data"].as_str().unwrap()).unwrap());
        write(
            &mut observer,
            json!({"type":"pty-ack","offset":msg["offset"]}),
        )
        .await;
        if joined.windows(16).any(|part| part == b"beardr-roundtrip") {
            break;
        }
        assert!(joined.len() < 128 * 1024);
    }
    let (mut takeover, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(&mut takeover, open("take-over")).await;
    ready(&mut takeover).await;
    loop {
        let msg = read(&mut first).await;
        if msg["type"] == "pty-exit" {
            assert_eq!(msg["reason"], "takeover");
            break;
        }
    }
    let close = first.next().await.unwrap().unwrap();
    assert!(matches!(close, WsMessage::Close(Some(frame)) if u16::from(frame.code) == 4009));
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    web.abort();
    local.abort();
}

async fn rpc_expect(
    listener: &UnixListener,
    method: &str,
    params: Value,
) -> tokio::net::UnixStream {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let (mut conn, _) = timeout(Duration::from_secs(6), listener.accept())
        .await
        .expect("missing fake herdr RPC")
        .unwrap();
    let mut line = String::new();
    BufReader::new(&mut conn)
        .read_line(&mut line)
        .await
        .unwrap();
    let request: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        request,
        json!({"id":"beardr","method":method,"params":params})
    );
    conn
}

async fn rpc_reply(mut conn: tokio::net::UnixStream, mut reply: Value) {
    use tokio::io::AsyncWriteExt;
    reply["id"] = json!("beardr");
    conn.write_all(format!("{reply}\n").as_bytes())
        .await
        .unwrap();
}

fn pane_list(pane: &str, workspace: &str) -> Value {
    json!({"result":{"panes":[{"pane_id":pane,"terminal_id":"t1","workspace_id":workspace,"tab_id":"tab1"}]}})
}

fn pane_get_result(offset: u64) -> Value {
    json!({"result":{"pane":{"terminal_id":"t1","scroll":{"offset_from_bottom":offset}}}})
}

async fn fake_herdr_input(listener: UnixListener, path: PathBuf, inputs: &[(&str, bool)]) {
    let list = rpc_expect(&listener, "pane.list", json!({})).await;
    rpc_reply(list, pane_list("p1", "w1")).await;
    for &(text, accept) in inputs {
        let get = rpc_expect(&listener, "pane.get", json!({"pane_id":"p1"})).await;
        rpc_reply(get, pane_get_result(0)).await;
        let input = rpc_expect(
            &listener,
            "pane.send_text",
            json!({"pane_id":"p1","text":text}),
        )
        .await;
        let result = if accept {
            tokio::fs::write(&path, text).await.unwrap();
            json!({"result":{}})
        } else {
            json!({"error":{"code":"pane_send_failed"}})
        };
        rpc_reply(input, result).await;
    }
}

#[tokio::test]
async fn input_rpc_order_pty_exceptions_and_pane_move() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let mut app = app(dir.path(), socket.clone());
    let script = dir.path().join("attach");
    std::fs::write(
        &script,
        "#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\nexec cat\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::get_mut(&mut app).unwrap().herdr.binary = script.into();
    let local = fake_local(&app.local.0).await;
    let fake = UnixListener::bind(socket).unwrap();
    let api = tokio::spawn(async move {
        let empty = json!({"result":{}});
        let missing = json!({"error":{"code":"pane_not_found"}});
        for (method, params, reply) in [
            ("pane.list", json!({}), pane_list("p1", "w1")),
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(0)),
            (
                "pane.send_text",
                json!({"pane_id":"p1","text":"한"}),
                empty.clone(),
            ),
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(12)),
            (
                "pane.scroll",
                json!({"pane_id":"p1","offset_from_bottom":0}),
                empty.clone(),
            ),
            (
                "pane.send_keys",
                json!({"pane_id":"p1","keys":["enter"]}),
                empty.clone(),
            ),
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(7)),
            (
                "pane.scroll",
                json!({"pane_id":"p1","offset_from_bottom":0}),
                empty.clone(),
            ),
            (
                "pane.send_input",
                json!({"pane_id":"p1","text":"붙여넣기\n"}),
                empty.clone(),
            ),
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(0)),
            (
                "pane.send_keys",
                json!({"pane_id":"p1","keys":["ctrl+c"]}),
                missing.clone(),
            ),
            ("pane.list", json!({}), pane_list("p2", "w2")),
            ("pane.get", json!({"pane_id":"p2"}), pane_get_result(0)),
            (
                "pane.send_keys",
                json!({"pane_id":"p2","keys":["ctrl+c"]}),
                empty.clone(),
            ),
            ("pane.get", json!({"pane_id":"p2"}), pane_get_result(0)),
            ("pane.send_text", json!({"pane_id":"p2","text":"z"}), empty),
            ("pane.get", json!({"pane_id":"p2"}), missing),
            ("pane.list", json!({}), json!({"result":{"panes":[]}})),
        ] {
            rpc_reply(rpc_expect(&fake, method, params).await, reply).await;
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, router(app.clone())).into_future());
    let (mut browser, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(
        &mut browser,
        json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24}),
    )
    .await;
    let mut input_ready = false;
    let mut started = Vec::new();
    while !input_ready || started.len() < b"\x1b[?2026h".len() {
        let msg = read(&mut browser).await;
        match msg["type"].as_str() {
            Some("snapshot" | "pty-data") => {
                started.extend(STANDARD.decode(msg["data"].as_str().unwrap()).unwrap());
                write(
                    &mut browser,
                    json!({"type":"pty-ack","offset":msg["offset"]}),
                )
                .await;
            }
            Some("input-ready") => input_ready = true,
            _ => panic!("unexpected startup message: {msg}"),
        }
    }
    assert_eq!(started, b"\x1b[?2026h");

    async fn accept_output(browser: &mut Browser, id: u32, pty: &str) {
        let mut output = Vec::new();
        let mut accepted = false;
        while !accepted || output.len() < pty.len() {
            let msg = read(browser).await;
            if msg["type"] == "pty-data" {
                output.extend(STANDARD.decode(msg["data"].as_str().unwrap()).unwrap());
                write(browser, json!({"type":"pty-ack","offset":msg["offset"]})).await;
            } else {
                assert_eq!(msg, json!({"type":"input-accepted","id":id}));
                assert!(!accepted);
                accepted = true;
            }
        }
        assert_eq!(output, pty.as_bytes());
    }

    let raw = |id, text| json!({"type":"input","id":id,"data":text});
    let keys = |id, key| json!({"type":"send-keys","id":id,"keys":[key]});
    // Match the browser FIFO: each input is released by the previous ACK.
    write(&mut browser, raw(1, "한")).await;
    accept_output(&mut browser, 1, "").await;
    write(&mut browser, keys(2, "enter")).await;
    accept_output(&mut browser, 2, "").await;
    let prefix = "\x1b[98;69u";
    let paste = "\x1b[200~문자\x1b[201~";
    for (id, input, pty) in [
        (3, "\x1b[200~붙\x03여넣기\n\x1b[201~", ""),
        (4, prefix, prefix),
        (5, paste, paste),
        (6, "\x1b[I", "\x1b[I"),
        (7, "\x1b[O", "\x1b[O"),
    ] {
        write(&mut browser, raw(id, input)).await;
        accept_output(&mut browser, id, pty).await;
    }
    write(&mut browser, keys(8, "ctrl+c")).await;
    accept_output(&mut browser, 8, "").await;
    write(&mut browser, raw(9, "z")).await;
    accept_output(&mut browser, 9, "").await;
    write(&mut browser, json!({"type":"input","id":10,"data":"lost"})).await;
    assert_eq!(
        read(&mut browser).await,
        json!({"type":"error","id":10,"code":"pane_not_found"})
    );
    assert_eq!(
        read(&mut browser).await,
        json!({"type":"error","code":"pane_not_found"})
    );
    let close = timeout(Duration::from_secs(2), browser.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        matches!(close, WsMessage::Close(Some(frame)) if u16::from(frame.code) == 1011 && frame.reason == "pane_not_found")
    );
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    web.abort();
    local.abort();
    api.await.unwrap();
}

#[tokio::test]
async fn full_output_window_still_accepts_ctrl_c_and_closes_with_4008() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let mut app = app(dir.path(), socket.clone());
    let script = dir.path().join("attach");
    let capture = dir.path().join("input");
    // Keep the attach PTY blocked on output while the herdr socket handles input.
    std::fs::write(&script, "#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\nexec dd if=/dev/zero bs=8192 count=40 2>/dev/null\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::get_mut(&mut app).unwrap().herdr.binary = script.into();
    let local = fake_local(&app.local.0).await;
    let fake = UnixListener::bind(socket).unwrap();
    let api = tokio::spawn(fake_herdr_input(
        fake,
        capture.clone(),
        &[("x", false), ("\u{3}", true)],
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, router(app.clone())).into_future());
    let (mut browser, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(
        &mut browser,
        json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24}),
    )
    .await;
    let mut ready = false;
    let mut offset = 0;
    while offset < 256 * 1024 || !ready {
        let msg = read(&mut browser).await;
        match msg["type"].as_str() {
            Some("snapshot" | "pty-data") => offset = msg["offset"].as_u64().unwrap(),
            Some("input-ready") => ready = true,
            _ => panic!("unexpected flow response: {msg:?}"),
        }
    }
    assert_eq!(offset, 256 * 1024);
    write(&mut browser, json!({"type":"input","id":8,"data":"x"})).await;
    assert_eq!(
        read(&mut browser).await,
        json!({"type":"error","code":"pane_send_failed","id":8})
    );
    write(&mut browser, json!({"type":"input","id":9,"data":"\u{3}"})).await;
    let accepted = read(&mut browser).await;
    assert_eq!(accepted, json!({"type":"input-accepted","id":9}));
    assert_eq!(std::fs::read(&capture).unwrap(), [3]);
    let ended = read(&mut browser).await;
    assert_eq!(ended["reason"], "flow-control");
    let close = browser.next().await.unwrap().unwrap();
    assert!(matches!(close, WsMessage::Close(Some(frame)) if u16::from(frame.code) == 4008));
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    web.abort();
    local.abort();
    api.await.unwrap();
}

#[tokio::test]
async fn rejects_overload_before_opening_localapi_socket() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("missing.sock"));
    let listener = UnixListener::bind(&app.local.0).unwrap();
    let now = Instant::now();
    let ip = OWNER.parse().unwrap();
    let permits: Vec<_> = (0..IP_CONCURRENT)
        .map(|_| app.identity_limit.admit(ip, now).unwrap())
        .collect();
    let response = router(app.clone())
        .oneshot(req("GET", "/api/session", OWNER).body(body()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    assert!(timeout(Duration::from_millis(30), listener.accept())
        .await
        .is_err());
    drop(permits);
    // The rejected request refilled the bucket at the real clock, which is
    // later than `now`; measure the refill from that point instead.
    let later = Instant::now();
    for _ in IP_CONCURRENT..IP_BURST as usize {
        assert!(app.identity_limit.admit(ip, later).is_some());
    }
    assert!(app.identity_limit.admit(ip, later).is_none());
    assert!(app
        .identity_limit
        .admit(ip, later + Duration::from_millis(125))
        .is_some());
}

#[tokio::test]
async fn one_peer_cannot_exhaust_other_peers_identity_budget_or_pairing() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("missing.sock"));
    let local = fake_local(&app.local.0).await;
    let flood = "100.64.0.3";
    let ip = flood.parse().unwrap();
    let now = Instant::now();
    let code = app.auth.lock().unwrap().issue(now);
    let router = router(app.clone());
    let session = |ip| {
        router
            .clone()
            .oneshot(req("GET", "/api/session", ip).body(body()).unwrap())
    };
    for _ in 0..(IP_BURST as usize - IP_CONCURRENT) {
        assert!(app.identity_limit.admit(ip, now).is_some());
    }
    let permits: Vec<_> = (0..IP_CONCURRENT)
        .map(|_| app.identity_limit.admit(ip, now).unwrap())
        .collect();
    assert_eq!(
        session(flood).await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(session(OWNER).await.unwrap().status(), StatusCode::OK);
    let response = router
        .clone()
        .oneshot(
            req("POST", "/api/devices/pair", GUEST)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(json!({"code":code}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let paired = router
        .oneshot(
            req("GET", "/api/session", GUEST)
                .header("cookie", cookie)
                .body(body())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paired.status(), StatusCode::OK);
    drop(permits);
    local.abort();
}

#[test]
fn identity_keeps_global_caps_and_prunes_only_idle_peers() {
    let limit = IdentityLimit::default();
    let now = Instant::now();
    let address = |i| IpAddr::V4(Ipv4Addr::from(i));
    let permits: Vec<_> = (0..IDENTITY_CONCURRENT)
        .map(|i| limit.admit(address(i as u32), now).unwrap())
        .collect();
    assert!(limit.admit(address(300), now).is_none());
    drop(permits);
    for i in IDENTITY_CONCURRENT..IDENTITY_BURST as usize {
        assert!(limit.admit(address(i as u32), now).is_some());
    }
    assert!(limit.admit(address(300), now).is_none());
    let later = now + IP_IDLE;
    let active = limit
        .admit(address(400), now + Duration::from_millis(10))
        .unwrap();
    let fresh = limit.admit(address(500), later).unwrap();
    assert_eq!(limit.0.lock().unwrap().peers.len(), 2);
    drop((active, fresh));
}

#[tokio::test]
async fn cached_self_cannot_grant_owner_after_identity_change() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("missing.sock"));
    let calls = Arc::new(AtomicUsize::new(0));
    let phase = Arc::new(AtomicUsize::new(0));
    let local = fake_local_with_status(&app.local.0, {
        let calls = calls.clone();
        let phase = phase.clone();
        move || {
            calls.fetch_add(1, SeqCst);
            let (id, ip) = match phase.load(SeqCst) {
                0 => ("self", "100.64.0.6"),
                1 => ("owner", "100.64.0.6"),
                _ => ("self", OWNER),
            };
            Json(
                json!({"BackendState":"Running", "Self":{"ID":id,"TailscaleIPs":[ip],"UserID":1,"DNSName":HOST}}),
            )
        }
    });
    let curl = router(app);
    let session = |ip| {
        curl.clone()
            .oneshot(req("GET", "/api/session", ip).body(body()).unwrap())
    };
    for _ in 0..3 {
        assert_eq!(
            session(GUEST).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(calls.load(SeqCst), 1, "non-owner lookups should reuse Self");
    assert_eq!(session(OWNER).await.unwrap().status(), StatusCode::OK);
    phase.store(1, SeqCst);
    assert_eq!(
        session(OWNER).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        calls.load(SeqCst),
        3,
        "a candidate owner must check the new Self ID"
    );
    // Refill the cache with the old identity before testing an IP-only change.
    let phase_time = Duration::from_millis(2050);
    tokio::time::sleep(phase_time).await;
    phase.store(0, SeqCst);
    assert_eq!(session(OWNER).await.unwrap().status(), StatusCode::OK);
    phase.store(2, SeqCst);
    assert_eq!(
        session(OWNER).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        calls.load(SeqCst),
        5,
        "a candidate owner must check the new Self IP"
    );
    local.abort();
}

#[tokio::test]
async fn advancing_slow_observer_is_closed_after_ten_seconds_and_writer_resumes() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let mut app = app(dir.path(), socket.clone());
    let script = dir.path().join("attach");
    // The fake herdr writes the trigger after both subscribers join.
    let trigger = dir.path().join("trigger");
    nix::unistd::mkfifo(&trigger, nix::sys::stat::Mode::S_IRWXU).unwrap();
    std::fs::write(&script, format!("#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\ndd bs=1 count=1 if='{}' of=/dev/null 2>/dev/null\ndd if=/dev/zero bs=8192 count=40 2>/dev/null\nexec cat\n", trigger.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::get_mut(&mut app).unwrap().herdr.binary = script.into();
    let local = fake_local(&app.local.0).await;
    let fake = UnixListener::bind(socket).unwrap();
    let api = tokio::spawn(fake_herdr_input(fake, trigger, &[("x", true)]));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, router(app.clone())).into_future());
    let attach = json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24});
    let (mut writer, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(&mut writer, attach.clone()).await;
    ready(&mut writer).await;
    let (mut observer, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(&mut observer, attach).await;
    let snapshot = read(&mut observer).await;
    assert_eq!(snapshot["role"], "observer");
    write(&mut writer, json!({"type":"input","id":1,"data":"x"})).await;

    let writer = async {
        let mut offset = 0;
        let mut accepted = false;
        while offset < 320 * 1024 || !accepted {
            let msg = writer.next().await.unwrap().unwrap().into_text().unwrap();
            let msg: Value = serde_json::from_str(&msg).unwrap();
            match msg["type"].as_str() {
                Some("pty-data") => {
                    offset = msg["offset"].as_u64().unwrap();
                    write(&mut writer, json!({"type":"pty-ack","offset":offset})).await;
                }
                Some("input-accepted") => accepted = true,
                _ => panic!("unexpected writer message: {msg}"),
            }
        }
    };
    let observer = async {
        let mut offset = snapshot["offset"].as_u64().unwrap();
        while offset < 256 * 1024 {
            let msg = read(&mut observer).await;
            assert_eq!(msg["type"], "pty-data");
            offset = msg["offset"].as_u64().unwrap();
        }
        let blocked_at = Instant::now();
        let mut ack = 0;
        let mut trickle = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                _ = trickle.tick() => {
                    ack += 1;
                    write(&mut observer, json!({"type":"pty-ack","offset":ack})).await;
                }
                msg = observer.next() => {
                    let msg: Value = serde_json::from_str(&msg.unwrap().unwrap().into_text().unwrap()).unwrap();
                    assert_eq!(msg["reason"], "flow-control");
                    break;
                }
            }
        }
        assert!(ack >= 10, "ACKs had to keep advancing through the pause");
        assert!(
            blocked_at.elapsed() >= Duration::from_millis(9500),
            "observer hit the idle limit, not the hard limit"
        );
        let close = observer.next().await.unwrap().unwrap();
        assert!(matches!(close, WsMessage::Close(Some(frame)) if u16::from(frame.code) == 4008));
    };
    let outcome = timeout(Duration::from_secs(13), async {
        tokio::join!(writer, observer);
    })
    .await;
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    web.abort();
    local.abort();
    api.await.unwrap();
    outcome.expect("advancing ACKs must not keep the writer blocked indefinitely");
}
