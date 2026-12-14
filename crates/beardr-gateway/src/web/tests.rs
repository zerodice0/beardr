use std::{env, future::IntoFuture, os::unix::fs::PermissionsExt as _, path::Path, time::Duration};

use axum::{
    body::{to_bytes, Body},
    http::Request,
};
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
    fake_local_routes(path, status, false)
}

fn fake_page_routes(path: &Path) -> JoinHandle<()> {
    fake_local_routes(
        path,
        || {
            Json(
                json!({"BackendState":"Running","Self":{"ID":"self","UserID":1,"DNSName":"pc.tail.ts.net.","TailscaleIPs":["100.64.0.6"]}}),
            )
        },
        true,
    )
}

fn fake_local_routes(
    path: &Path,
    status: impl Fn() -> Json<Value> + Clone + Send + Sync + 'static,
    pages: bool,
) -> JoinHandle<()> {
    let listener = UnixListener::bind(path).unwrap();
    let mut serve = json!({"TCP":{"443":{"HTTPS":true}},"Web":{"pc.tail.ts.net:443":{"Handlers":{"/":{"Proxy":format!("unix:{}", path.with_file_name("http.sock").display())}}}}});
    if pages {
        serve["TCP"]["8443"] = json!({"HTTPS":true});
        serve["Web"]["pc.tail.ts.net:8443"] = json!({"Handlers":{"/":{"Proxy":format!("unix:{}",path.with_file_name("pages.sock").display())}}});
    }
    let routes = Router::new()
        .route("/localapi/v0/serve-config", get(move || async { Json(serve) }))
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
                // Extra addresses of the owner for tests that exceed one address's request budget.
                Some(addr) if addr.starts_with("100.64.1.") => json!({"Node":{"StableID":"owner","User":1}, "UserProfile":{"ID":1}}),
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            Json(response).into_response()
        }));
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() })
}

pub(crate) fn app(dir: &Path, socket: PathBuf) -> Arc<App> {
    let app = default_app(dir, socket);
    app.owner_auth.persist(true).unwrap();
    app.owner_auth.publish(true);
    app
}

pub(crate) fn default_app(dir: &Path, socket: PathBuf) -> Arc<App> {
    app_with_herdr_config(dir, socket, crate::herdr_keys::Location::Absent)
}

pub(crate) fn app_with_herdr_config(
    dir: &Path,
    socket: PathBuf,
    herdr_config: crate::herdr_keys::Location,
) -> Arc<App> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (stop, rx) = watch::channel(false);
    Arc::new(App {
        pages: Default::default(),
        app_auth: Mutex::new(crate::app_auth::Apps::load(dir)),
        app_admission: Default::default(),
        lan_app_admission: Default::default(),
        proxy_app_admission: Default::default(),
        serve_cli_app_admission: Default::default(),
        serve_cli: Default::default(),
        serve: crate::plugin::ServeAddressConfig::load(&|_| None).unwrap(),
        auth: Mutex::new(Auth::load(dir.join("devices.json")).unwrap()),
        lan: Default::default(),
        proxy: Default::default(),
        owner_auth: OwnerAuth::load(dir),
        local: LocalApi(dir.join("local.sock")),
        identity_limit: Default::default(),
        self_cache: Default::default(),
        herdr: Herdr {
            socket,
            binary: "herdr".into(),
            label: "Test PC".into(),
            remote: None,
            tab_focus: Default::default(),
        },
        machines: Arc::default(),
        sharing: Arc::new(Sharing::new(
            Default::default(),
            "herdr".into(),
            "ssh".into(),
            dir.to_owned(),
        )),
        local_list_failed: Default::default(),
        home: dir.into(),
        pi_dir: dir.into(),
        herdr_config,
        preview_slots: super::preview_slots(),
        dist: dir.into(),
        state_dir: dir.into(),
        image_uploads: Default::default(),
        terminals: Terminals::new(rx),
        push: Push::load(dir).unwrap(),
        app_push: crate::push::relay::PushRelay::load(dir),
        stop,
        sockets: watch::channel(()).0,
        revocations: watch::channel(0).0,
        graphics: Default::default(),
    })
}

fn tailscale_test_router(app: Shared) -> Router {
    router(app).layer(axum::Extension(ConnectInfo(Ingress::Tailscale)))
}

fn proxy_test_router(app: Shared) -> Router {
    router(app)
        .layer(axum::Extension(
            crate::proxy::Endpoint::parse(ORIGIN).unwrap(),
        ))
        .layer(axum::Extension(ConnectInfo(Ingress::Proxy)))
}

fn serve_cli_test_router(app: Shared) -> Router {
    router(app)
        .layer(Extension(crate::serve_cli::Setup {
            origin: ORIGIN.into(),
            backend: 1,
        }))
        .layer(Extension(ConnectInfo(Ingress::ServeCli)))
}

#[tokio::test]
async fn serve_cli_ingress_ignores_forwarding_but_rejects_funnel_and_wrong_origin() {
    let origin = "https://pc.tail.ts.net:10000";
    let authority = "pc.tail.ts.net:10000";
    let router = Router::new()
        .route(
            "/",
            get(|req: IngressRequest| async move {
                assert_eq!(req.ingress.path, PathKind::ServeCli);
                assert_eq!(req.ingress.address, IpAddr::V4(Ipv4Addr::LOCALHOST));
                assert!(req.same_origin());
                assert!(!req.headers.keys().any(|key| {
                    let key = key.as_str();
                    key == "forwarded"
                        || key.starts_with("x-forwarded-")
                        || key.starts_with("tailscale-")
                }));
                StatusCode::NO_CONTENT
            }),
        )
        .layer(middleware::from_fn(accept_ingress))
        .layer(Extension(crate::serve_cli::Setup {
            origin: origin.into(),
            backend: 1,
        }))
        .layer(Extension(ConnectInfo(Ingress::ServeCli)));
    for (uri, host, web_origin, extra, status) in [
        ("/", authority, origin, "tailscale-user-login", 204),
        ("/", authority, origin, "tailscale-funnel-request", 401),
        ("/", HOST, origin, "tailscale-user-login", 403),
        ("/", authority, ORIGIN, "tailscale-user-login", 403),
        (
            "https://pc.tail.ts.net:10000/",
            authority,
            origin,
            "tailscale-user-login",
            403,
        ),
    ] {
        let request = Request::builder()
            .uri(uri)
            .header("host", host)
            .header("origin", web_origin)
            .header("forwarded", "for=192.0.2.1;proto=http")
            .header("x-forwarded-host", "not-the-host.invalid")
            .header(extra, "fixture")
            .body(body())
            .unwrap();
        assert_eq!(
            router.clone().oneshot(request).await.unwrap().status(),
            status
        );
    }
    let duplicate = Request::builder()
        .uri("/")
        .header("host", authority)
        .header("origin", origin)
        .header("origin", origin)
        .body(body())
        .unwrap();
    assert_eq!(router.oneshot(duplicate).await.unwrap().status(), 403);
}

#[tokio::test]
async fn serve_cli_web_pairing_never_uses_whois_and_keeps_cookies_on_their_path() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("herdr.sock"));
    let cli = serve_cli_test_router(app.clone());
    let proxy = proxy_test_router(app.clone());
    let unix = tailscale_test_router(app.clone());
    let session = |router: Router, cookie: &str| {
        router.oneshot(
            req("GET", "/api/session", OWNER)
                .header("cookie", cookie)
                .header("tailscale-user-login", "fixture")
                .body(body())
                .unwrap(),
        )
    };
    assert!(app.owner_auth.enabled());
    assert_eq!(session(cli.clone(), "").await.unwrap().status(), 401);
    let now = Instant::now();
    let (cli_qr, proxy_qr) = {
        let mut auth = app.auth.lock().unwrap();
        (
            auth.issue_qr_for(PathKind::ServeCli, now, Some(ORIGIN.into())),
            auth.issue_qr_for(PathKind::Proxy, now, Some(ORIGIN.into())),
        )
    };
    let pair = |router: Router, qr: &str| {
        router.oneshot(
            req("POST", "/api/devices/pair", OWNER)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(json!({"secret":qr}).to_string()))
                .unwrap(),
        )
    };
    assert_eq!(pair(cli.clone(), &proxy_qr).await.unwrap().status(), 401);
    assert_eq!(pair(proxy.clone(), &cli_qr).await.unwrap().status(), 401);
    let cookie = |response: Response| {
        assert_eq!(response.status(), 204);
        response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    let cli_cookie = cookie(pair(cli.clone(), &cli_qr).await.unwrap());
    let proxy_cookie = cookie(pair(proxy.clone(), &proxy_qr).await.unwrap());
    assert_eq!(
        session(cli.clone(), &cli_cookie).await.unwrap().status(),
        200
    );
    assert_eq!(session(cli, &proxy_cookie).await.unwrap().status(), 401);
    let check = |router: Router| {
        router.oneshot(
            req("GET", "/api/session", GUEST)
                .header("cookie", &cli_cookie)
                .body(body())
                .unwrap(),
        )
    };
    let local = fake_local(&app.local.0).await;
    assert_eq!(check(proxy).await.unwrap().status(), 401);
    assert_eq!(check(unix).await.unwrap().status(), 401);
    local.abort();
}

fn req(method: &str, path: &str, ip: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header("host", HOST)
        .header("x-forwarded-host", HOST)
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-for", ip)
}

fn body() -> Body {
    Body::empty()
}

#[tokio::test]
async fn proxy_strips_forwarding_and_requires_public_host_and_browser_origin() {
    let endpoint = crate::proxy::Endpoint::parse("https://public.example:8443").unwrap();
    let route = Router::new()
        .route(
            "/",
            get(|req: IngressRequest| async move {
                assert_eq!(req.ingress.path, PathKind::Proxy);
                assert!(req.same_origin());
                assert!(!req
                    .headers
                    .keys()
                    .any(|key| key.as_str().starts_with("x-forwarded-") || key == "forwarded"));
                StatusCode::NO_CONTENT
            }),
        )
        .layer(middleware::from_fn(accept_ingress))
        .layer(Extension(endpoint))
        .layer(Extension(ConnectInfo(Ingress::Proxy)));
    for (host, origin, extra, status) in [
        (
            "public.example:8443",
            "https://public.example:8443",
            "x-forwarded-prefix",
            204,
        ),
        (
            "public.example",
            "https://public.example:8443",
            "x-forwarded-host",
            403,
        ),
        (
            "public.example:8443",
            "https://public.example",
            "x-forwarded-proto",
            403,
        ),
        (
            "public.example:8443",
            "https://public.example:8443",
            "tailscale-anything",
            401,
        ),
    ] {
        let request = Request::builder()
            .uri("/")
            .header("host", host)
            .header("origin", origin)
            .header("forwarded", "for=100.64.0.1;proto=https")
            .header(extra, "fake")
            .body(body())
            .unwrap();
        assert_eq!(
            route.clone().oneshot(request).await.unwrap().status(),
            status
        );
    }
}

#[tokio::test]
async fn proxy_web_pairing_build_probe_and_cookie_never_need_localapi() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    // There is no LocalAPI socket. Owner auto-auth is enabled only for Serve.
    assert!(app.owner_auth.enabled());
    let router = proxy_test_router(app.clone());
    std::fs::write(dir.path().join("index.html"), "beardr fixture").unwrap();
    let get = |path, cookie| {
        router.clone().oneshot(
            req("GET", path, OWNER)
                .header("cookie", cookie)
                .header("prefer", "include-build-id")
                .body(body())
                .unwrap(),
        )
    };
    assert_eq!(get("/api/session", "").await.unwrap().status(), 401);
    assert_eq!(get("/api/build", "").await.unwrap().status(), 401);
    let now = Instant::now();
    let serve_probe = app.auth.lock().unwrap().issue_probe(now).unwrap();
    let proxy_probe = app
        .auth
        .lock()
        .unwrap()
        .issue_probe_for(PathKind::Proxy, now)
        .unwrap();
    let path = |probe: &str| format!("/api/build?probe={}", probe.split_once(' ').unwrap().0);
    let serve_path = path(&serve_probe);
    let proxy_path = path(&proxy_probe);
    assert_eq!(get(&serve_path, "").await.unwrap().status(), 404);
    assert_eq!(get(&proxy_path, "").await.unwrap().status(), 200);
    assert_eq!(get(&proxy_path, "").await.unwrap().status(), 404);
    let qr = app
        .auth
        .lock()
        .unwrap()
        .issue_qr_for(PathKind::Proxy, now, Some(ORIGIN.into()));
    let post_pair = |payload: Value| {
        router.clone().oneshot(
            req("POST", "/api/devices/pair", OWNER)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
    };
    let closed = post_pair(json!({"code":"123456"})).await.unwrap();
    assert_eq!(closed.status(), StatusCode::FORBIDDEN);
    let closed_body = to_bytes(closed.into_body(), 1024).await.unwrap();
    let closed: Value = serde_json::from_slice(&closed_body).unwrap();
    assert_eq!(closed["error"]["code"], "pairing_not_open");
    let response = post_pair(json!({"secret":qr})).await.unwrap();
    assert_eq!(response.status(), 204);
    let set_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.starts_with("__Host-beardr_device="));
    for attr in ["Path=/", "Secure", "HttpOnly", "SameSite=Strict"] {
        assert!(set_cookie.contains(attr));
    }
    let cookie = set_cookie.split(';').next().unwrap();
    let response = get("/api/session", cookie).await.unwrap();
    assert_eq!(response.status(), 200);
    let session: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
    assert_eq!(session["role"], "device");
    assert!(session.get("buildId").is_none());
    assert!(session["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("video-attach")));
    assert_eq!(session["ownerAutoAuth"], false);
    assert!(session["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("attach-focus")));
    assert!(session["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("pty-binary")));
    assert_eq!(get("/api/build", cookie).await.unwrap().status(), 200);
    assert_eq!(
        get("/api/push/vapid-public-key", cookie)
            .await
            .unwrap()
            .status(),
        200
    );
    let token = cookie.split_once('=').unwrap().1;
    assert!(app
        .auth
        .lock()
        .unwrap()
        .check_proxy(token, "https://other.example")
        .is_none());
    let local = fake_local(&app.local.0).await;
    let response = tailscale_test_router(app)
        .oneshot(
            req("GET", "/api/session", GUEST)
                .header("cookie", cookie)
                .body(body())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    local.abort();
}

#[tokio::test]
async fn non_tailscale_ingress_never_looks_up_forwarded_identity() {
    use std::sync::atomic::AtomicUsize;

    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = UnixListener::bind(&app.local.0).unwrap();
    let seen = calls.clone();
    let fake = Router::new().route(
        "/localapi/v0/whois",
        get(move || async move {
            seen.fetch_add(1, Ordering::Relaxed);
            StatusCode::NOT_FOUND
        }),
    );
    let local = tokio::spawn(axum::serve(listener, fake).into_future());
    let base = router(app);
    for kind in [None, Some(Ingress::Lan), Some(Ingress::Proxy)] {
        let routes = match kind {
            Some(kind) => base.clone().layer(axum::Extension(ConnectInfo(kind))),
            None => base.clone(),
        };
        for path in ["/api/session", "/api/build", "/"] {
            let response = routes
                .clone()
                .oneshot(
                    req("GET", path, OWNER)
                        .header("origin", ORIGIN)
                        .header("tailscale-user-login", "owner@example.invalid")
                        .body(body())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let response = base
        .layer(axum::Extension(ConnectInfo(Ingress::Tailscale)))
        .oneshot(req("GET", "/api/session", OWNER).body(body()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    local.abort();
}

#[tokio::test]
async fn frontend_build_identifies_the_served_html_and_controls_static_caching() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let router = tailscale_test_router(app);
    let index = dir.path().join("index.html");
    std::fs::write(&index, BUILD_META).unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    for path in ["assets/index-A-BC_DEF.js", "assets/logo.svg", "favicon.ico"] {
        std::fs::write(dir.path().join(path), "file").unwrap();
    }
    let get = |path| {
        router
            .clone()
            .oneshot(req("GET", path, OWNER).body(body()).unwrap())
    };
    let response = get("/").await.unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
    let html = to_bytes(response.into_body(), 1024).await.unwrap();
    let id = build_id(BUILD_META.as_bytes());
    assert_eq!(
        html,
        format!(r#"<meta name="beardr-build" content="{id}">"#)
    );
    let response = get("/api/build").await.unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["id"], id);
    std::fs::write(&index, "different index").unwrap();
    let body = to_bytes(get("/api/build").await.unwrap().into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["id"],
        build_id(b"different index")
    );
    for (path, cache) in [
        ("/index.html", "no-cache"),
        ("/favicon.ico", "no-cache"),
        ("/assets/logo.svg", "no-cache"),
        (
            "/assets/index-A-BC_DEF.js",
            "public, max-age=31536000, immutable",
        ),
    ] {
        let response = get(path).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], cache);
    }
}

#[tokio::test]
async fn static_files_negotiate_precompressed_siblings_by_accept_encoding() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let router = tailscale_test_router(app);
    std::fs::write(dir.path().join("index.html"), BUILD_META).unwrap();
    std::fs::write(dir.path().join("index.html.br"), "stale html").unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    let write = |path: &str, bytes: &[u8]| std::fs::write(dir.path().join(path), bytes).unwrap();
    write("assets/app-A-BC_DEF.js", b"plain js");
    write("assets/app-A-BC_DEF.js.br", b"brotli js");
    write("assets/app-A-BC_DEF.js.gz", b"gzip js");
    write("assets/gz-only.css", b"plain css");
    write("assets/gz-only.css.gz", b"gzip css");
    write("assets/old.wasm", b"plain wasm");
    write("assets/orphan.js.br", b"orphan");
    write("assets/font.woff2", b"font");
    write("assets/font.woff2.br", b"font br");
    std::fs::create_dir(dir.path().join("assets/dir.js.br")).unwrap();
    write("assets/dir.js", b"plain dir");
    let get = |method: &str, path: &str, encoding: Option<&str>| {
        let mut request = req(method, path, OWNER);
        if let Some(encoding) = encoding {
            request = request.header(header::ACCEPT_ENCODING, encoding);
        }
        router.clone().oneshot(request.body(body()).unwrap())
    };
    let check = |response: Response| async move {
        let headers = response.headers().clone();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        let encoding = headers
            .get(header::CONTENT_ENCODING)
            .map(|value| value.to_str().unwrap().to_owned());
        (status, headers, encoding, bytes)
    };
    for (accept, encoding, content) in [
        (Some("br, gzip"), Some("br"), "brotli js"),
        (Some("gzip, br"), Some("br"), "brotli js"),
        (Some("gzip, deflate, br;q=0.5"), Some("gzip"), "gzip js"),
        (Some("br;q=0, gzip"), Some("gzip"), "gzip js"),
        (Some("BR"), Some("br"), "brotli js"),
        (Some("*"), Some("br"), "brotli js"),
        (Some("*;q=0, gzip"), Some("gzip"), "gzip js"),
        (Some("gzip;q=0, br;q=0"), None, "plain js"),
        (Some("br;q=0, *;q=0.5"), Some("gzip"), "gzip js"),
        (Some("identity"), None, "plain js"),
        (Some("deflate"), None, "plain js"),
        (Some("br;q=oops"), None, "plain js"),
        (None, None, "plain js"),
    ] {
        let (status, headers, got, bytes) =
            check(get("GET", "/assets/app-A-BC_DEF.js", accept).await.unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{accept:?}");
        assert_eq!(got.as_deref(), encoding, "{accept:?}");
        assert_eq!(bytes, content, "{accept:?}");
        assert_eq!(headers[header::VARY], "Accept-Encoding", "{accept:?}");
        assert_eq!(headers[header::CONTENT_LENGTH], content.len().to_string());
        // Type, cache policy and the nosniff and CSP headers follow the original path.
        assert_eq!(
            headers[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            headers[header::CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert!(headers.contains_key(header::CONTENT_SECURITY_POLICY));
    }
    // HEAD reports the selected representation without sending it.
    let (status, headers, got, bytes) = check(
        get("HEAD", "/assets/app-A-BC_DEF.js", Some("br"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got.as_deref(), Some("br"));
    assert_eq!(headers[header::CONTENT_LENGTH], "9");
    assert_eq!(headers[header::VARY], "Accept-Encoding");
    assert!(bytes.is_empty());
    // The next encoding is used when the preferred sibling is absent.
    let (_, headers, got, bytes) = check(
        get("GET", "/assets/gz-only.css", Some("br, gzip"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(got.as_deref(), Some("gzip"));
    assert_eq!(bytes, "gzip css");
    assert_eq!(headers[header::CONTENT_TYPE], "text/css; charset=utf-8");
    // A bundle from before precompression has no siblings and keeps working.
    let (_, headers, got, bytes) = check(
        get("GET", "/assets/old.wasm", Some("br, gzip"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((got, bytes.as_ref()), (None, &b"plain wasm"[..]));
    assert_eq!(headers[header::CONTENT_TYPE], "application/wasm");
    assert_eq!(headers[header::VARY], "Accept-Encoding");
    // A directory named like a sibling is not a sibling.
    let (_, _, got, bytes) = check(get("GET", "/assets/dir.js", Some("br")).await.unwrap()).await;
    assert_eq!((got, bytes.as_ref()), (None, &b"plain dir"[..]));
    // A sibling never makes up for a missing original.
    let response = get("GET", "/assets/orphan.js", Some("br")).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // Types that are already compressed, and index.html, are not negotiated.
    for path in ["/assets/font.woff2", "/", "/index.html"] {
        let (status, headers, got, bytes) =
            check(get("GET", path, Some("br")).await.unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(got, None, "{path}");
        assert!(!headers.contains_key(header::VARY), "{path}");
        assert_ne!(bytes, "stale html", "{path}");
    }
    // Path limits apply to the requested path before any sibling is looked up.
    for path in ["/assets/../index.html", "/.hidden.js", "/assets/.x.js"] {
        let response = get("GET", path, Some("br")).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    // A sibling can still be fetched by name as the opaque file it is.
    let (_, headers, got, _) = check(
        get("GET", "/assets/app-A-BC_DEF.js.br", Some("br"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(got, None);
    assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
    assert!(!headers.contains_key(header::VARY));
    // Other methods stay rejected.
    let response = get("POST", "/assets/app-A-BC_DEF.js", Some("br"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn build_probe_is_bound_to_the_instance_one_use_and_expires() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    std::fs::write(dir.path().join("index.html"), "file").unwrap();
    let router = tailscale_test_router(app.clone());
    let get = |probe| {
        router.clone().oneshot(
            req("GET", &format!("/api/build?probe={probe}"), OWNER)
                .body(body())
                .unwrap(),
        )
    };
    let now = Instant::now();
    let issued = app.auth.lock().unwrap().issue_probe(now).unwrap();
    let (key, nonce) = issued.split_once(' ').unwrap();
    assert_ne!(key, nonce);
    assert_eq!(get(nonce).await.unwrap().status(), StatusCode::NOT_FOUND);
    let response = get(key).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["nonce"],
        nonce
    );
    assert_eq!(get(key).await.unwrap().status(), StatusCode::NOT_FOUND);
    let expired = app
        .auth
        .lock()
        .unwrap()
        .issue_probe(now - Duration::from_secs(60))
        .unwrap();
    assert_eq!(
        get(expired.split_once(' ').unwrap().0)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test(start_paused = true)]
async fn unauthenticated_web_json_has_a_body_deadline_on_proxy_and_serve() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    for router in [proxy_test_router(app.clone()), tailscale_test_router(app)] {
        for (method, path) in [
            ("POST", "/api/devices/pair"),
            ("POST", "/api/machines/remote/share"),
            ("POST", "/api/push/subscribe"),
            ("DELETE", "/api/push/subscribe"),
        ] {
            let input =
                futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"{"))])
                    .chain(futures_util::stream::pending());
            let started = time::Instant::now();
            let response = router
                .clone()
                .oneshot(
                    req(method, path, GUEST)
                        .header("origin", ORIGIN)
                        .header("content-type", "application/json")
                        .body(Body::from_stream(input))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(started.elapsed(), Duration::from_secs(2));
            assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
            assert_eq!(response.headers()[header::CONNECTION], "close");
            let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
            let result: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(result["error"]["code"], "request_body_timeout");
        }
    }
}

#[tokio::test]
async fn pair_requires_exactly_one_credential_and_rejects_a_revoked_qr() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let post = |payload: Value| {
        router.clone().oneshot(
            req("POST", "/api/devices/pair", GUEST)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
    };
    let first = app.auth.lock().unwrap().issue_qr(Instant::now());
    let second = app.auth.lock().unwrap().issue_qr(Instant::now());
    app.auth.lock().unwrap().revoke_qr(&first);
    for (payload, status, code) in [
        (
            json!({}),
            StatusCode::BAD_REQUEST,
            "invalid_pairing_credential",
        ),
        (
            json!({"code":"000000", "secret":first}),
            StatusCode::BAD_REQUEST,
            "invalid_pairing_credential",
        ),
        (
            json!({"secret":first}),
            StatusCode::UNAUTHORIZED,
            "invalid_qr_secret",
        ),
    ] {
        let response = post(payload).await.unwrap();
        assert_eq!(response.status(), status);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"],
            code
        );
    }
    assert_eq!(
        post(json!({"secret":second})).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let third = app.auth.lock().unwrap().issue_qr(Instant::now());
    app.auth.lock().unwrap().revoke_qr(&third);
    let response = post(json!({"secret":third})).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"],
        "invalid_qr_secret"
    );
    local.abort();
}

#[tokio::test]
async fn owner_whois_pair_cookie_revoke_and_origin() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let response = router
        .clone()
        .oneshot(req("GET", "/api/session", OWNER).body(body()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(csp.contains("'wasm-unsafe-eval'"));
    assert_eq!(
        csp.split(';')
            .map(str::trim)
            .find(|directive| directive.starts_with("connect-src ")),
        Some("connect-src 'self'")
    );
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
    let (recipient, auth_key) = ece::generate_keypair_and_auth_secret().unwrap();
    let encoding = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let endpoint = "https://fcm.googleapis.com/fcm/send/beardr-test";
    let subscription = json!({ "subscription": { "endpoint": endpoint, "keys": {
        "p256dh": encoding.encode(recipient.pub_as_raw().unwrap()), "auth": encoding.encode(auth_key),
    } }});
    for (method, url, ip, origin, expected, json_body) in [
        (
            "GET",
            "/api/push/vapid-public-key",
            GUEST,
            ORIGIN,
            StatusCode::OK,
            Value::Null,
        ),
        (
            "POST",
            "/api/push/subscribe",
            GUEST,
            "https://untrusted.ts.net",
            StatusCode::FORBIDDEN,
            subscription.clone(),
        ),
        (
            "POST",
            "/api/push/subscribe",
            GUEST,
            ORIGIN,
            StatusCode::NO_CONTENT,
            subscription.clone(),
        ),
        (
            "DELETE",
            "/api/push/subscribe",
            OWNER,
            ORIGIN,
            StatusCode::NO_CONTENT,
            json!({"endpoint": endpoint}),
        ),
        (
            "POST",
            "/api/push/subscribe",
            OWNER,
            ORIGIN,
            StatusCode::CONFLICT,
            subscription.clone(),
        ),
        (
            "DELETE",
            "/api/push/subscribe",
            GUEST,
            ORIGIN,
            StatusCode::NO_CONTENT,
            json!({"endpoint": endpoint}),
        ),
        (
            "POST",
            "/api/push/subscribe",
            GUEST,
            ORIGIN,
            StatusCode::NO_CONTENT,
            subscription,
        ),
    ] {
        let response = router
            .clone()
            .oneshot(
                req(method, url, ip)
                    .header("origin", origin)
                    .header("cookie", cookie)
                    .header("content-type", "application/json")
                    .body(Body::from(json_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let stored = dir.path().join("push-subscriptions.json");
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(&stored).unwrap()).unwrap()[0]["device_id"],
        id
    );
    for (ip, origin, expected) in [
        (OWNER, "https://untrusted.ts.net", StatusCode::FORBIDDEN),
        (GUEST, ORIGIN, StatusCode::FORBIDDEN),
        (OWNER, ORIGIN, StatusCode::FORBIDDEN),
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
    app.auth.lock().unwrap().set_admin(&id, true).unwrap();
    assert_eq!(
        router
            .clone()
            .oneshot(
                req("DELETE", &path, GUEST)
                    .header("origin", ORIGIN)
                    .header("cookie", cookie)
                    .body(body())
                    .unwrap()
            )
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(std::fs::read_to_string(stored).unwrap(), "[]\n");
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
    ws_request_path(addr, origin, "/api/ws")
}

fn ws_request_path(addr: std::net::SocketAddr, origin: &str, path: &str) -> Request<()> {
    let mut request = format!("ws://{addr}{path}").into_client_request().unwrap();
    for (k, v) in [
        ("host", HOST),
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

async fn write<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    browser: &mut WebSocketStream<S>,
    message: Value,
) {
    browser
        .send(WsMessage::Text(message.to_string().into()))
        .await
        .unwrap();
}

async fn read<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    browser: &mut WebSocketStream<S>,
) -> Value {
    let message = timeout(Duration::from_secs(6), browser.next())
        .await
        .expect("browser message timed out")
        .unwrap()
        .unwrap();
    match message {
        WsMessage::Text(message) => serde_json::from_str(&message).unwrap(),
        // Tests that do not care about the output encoding read both forms alike.
        // The extra `binary` marker lets them assert which form a connection got.
        WsMessage::Binary(bytes) => decode_binary_output(&bytes),
        message => panic!("unexpected WebSocket message: {message:?}"),
    }
}

/// Parses a negotiated binary output frame into the JSON message shape it replaces.
fn decode_binary_output(frame: &[u8]) -> Value {
    assert!(frame.len() >= BINARY_HEADER, "truncated binary frame");
    let offset = u64::from_le_bytes(frame[1..BINARY_HEADER].try_into().unwrap());
    let data = STANDARD.encode(&frame[BINARY_HEADER..]);
    match frame[0] {
        BINARY_SNAPSHOT_WRITER => {
            json!({"type":"snapshot","role":"writer","offset":offset,"data":data,"binary":true})
        }
        BINARY_SNAPSHOT_OBSERVER => {
            json!({"type":"snapshot","role":"observer","offset":offset,"data":data,"binary":true})
        }
        BINARY_PTY_DATA => json!({"type":"pty-data","offset":offset,"data":data,"binary":true}),
        kind => panic!("unknown binary frame kind {kind}"),
    }
}

/// Reads until `input-ready`, acknowledging output and checking the negotiated encoding.
async fn ready_with_output(browser: &mut Browser, binary: bool) {
    loop {
        let msg = read(browser).await;
        match msg["type"].as_str() {
            Some("snapshot" | "pty-data") => {
                assert_eq!(msg["binary"] == true, binary, "{msg:?}");
                write(browser, json!({"type":"pty-ack","offset":msg["offset"]})).await;
            }
            Some("input-ready") => break,
            _ => panic!("unexpected ready response: {msg:?}"),
        }
    }
}

#[test]
fn binary_output_frames_use_a_nine_byte_little_endian_header() {
    assert_eq!(
        binary_frame(BINARY_SNAPSHOT_WRITER, 0, b""),
        [1, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    let frame = binary_frame(BINARY_PTY_DATA, 0x0102_0304_0506, b"ab");
    assert_eq!(frame, [3, 6, 5, 4, 3, 2, 1, 0, 0, b'a', b'b']);
    assert_eq!(decode_binary_output(&frame)["offset"], 0x0102_0304_0506u64);
    // A full snapshot and the largest chunk stay below the 256 KiB WebSocket limit.
    const { assert!(BINARY_HEADER + 128 * 1024 < 256 * 1024) };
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
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
    let open =
        |kind| json!({"type":kind,"hostId":"local","terminalId":terminal,"cols":80,"rows":24});
    // Hold the real herdr terminal outside the gateway, then test both herdr's
    // busy diagnostic and the command-line --takeover path.
    let mut command = tokio::process::Command::new(&app.herdr.binary);
    command
        .args(["terminal", "attach", terminal])
        .env("HERDR_SOCKET_PATH", &app.herdr.socket)
        .env_remove("HERDR_SESSION");
    let (external_pty, mut external) = crate::pty::Pty::spawn(command, 80, 24).unwrap();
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
    // Shutdown tells the active writer to reconnect, rather than reporting a normal PTY end.
    app.stop.send_replace(true);
    let close = timeout(Duration::from_secs(2), async {
        while let Some(frame) = takeover.next().await {
            if let WsMessage::Close(close) = frame.unwrap() {
                return close;
            }
        }
        None
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(u16::from(close.code), 1001);
    assert_eq!(close.reason, "gateway-stopping");
    app.terminals.wait_for_exit().await;
    web.abort();
    local.abort();
}

#[tokio::test]
async fn gateway_shutdown_closes_a_socket_waiting_for_attach() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let local = fake_local(&app.local.0).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    app.stop.send_replace(true);
    let frame = timeout(Duration::from_secs(1), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(frame, WsMessage::Close(Some(frame))
        if u16::from(frame.code) == 1001 && frame.reason == "gateway-stopping"));
    timeout(Duration::from_secs(1), app.sockets.closed())
        .await
        .unwrap();
    web.abort();
    local.abort();
}

#[tokio::test]
async fn heartbeat_requires_matching_pong_and_releases_viewer_on_timeout() {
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
        rpc_reply(
            rpc_expect(&fake, "pane.list", json!({})).await,
            pane_list("p1", "w1"),
        )
        .await;
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
    let (mut browser, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(
        &mut browser,
        json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24}),
    )
    .await;
    ready(&mut browser).await;
    assert!(app.push.notifications.is_viewing("local", "t1"));

    async fn advance_clock(duration: Duration) {
        // Use real time again before waiting for a frame on the TCP socket.
        time::pause();
        time::advance(duration).await;
        time::resume();
    }
    async fn read_ping(browser: &mut Browser) -> Bytes {
        timeout(Duration::from_secs(2), async {
            loop {
                match browser.next().await.unwrap().unwrap() {
                    WsMessage::Text(_) => continue,
                    WsMessage::Ping(nonce) => break nonce,
                    frame => panic!("expected ping, received {frame:?}"),
                }
            }
        })
        .await
        .unwrap()
    }
    async fn send_pong(browser: &mut Browser, nonce: Bytes) {
        browser.send(WsMessage::Pong(nonce)).await.unwrap();
        // Wait for a reply to the next frame so the server has read the pong.
        write(browser, json!({"type":"send-keys","id":1,"keys":[]})).await;
        assert_eq!(read(browser).await["code"], "input_not_ready");
    }

    advance_clock(PING_INTERVAL).await;
    let first = read_ping(&mut browser).await;
    send_pong(&mut browser, first.clone()).await;
    advance_clock(PING_INTERVAL).await;
    let second = read_ping(&mut browser).await;
    assert_ne!(first, second);
    assert!(app.push.notifications.is_viewing("local", "t1"));
    // A delayed response to the previous ping cannot renew this connection.
    send_pong(&mut browser, first).await;
    advance_clock(PONG_TIMEOUT - Duration::from_secs(1)).await;
    assert!(app.push.notifications.is_viewing("local", "t1"));
    advance_clock(Duration::from_secs(1)).await;
    let close = timeout(Duration::from_secs(2), browser.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(close, WsMessage::Close(Some(frame))
        if u16::from(frame.code) == 1011 && frame.reason == "ping-timeout"));
    assert!(!app.push.notifications.is_viewing("local", "t1"));

    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    api.await.unwrap();
    web.abort();
    local.abort();
    assert!(web.await.unwrap_err().is_cancelled());
    assert!(local.await.unwrap_err().is_cancelled());
}

async fn rpc_expect(
    listener: &UnixListener,
    method: &str,
    params: Value,
) -> tokio::net::UnixStream {
    use tokio::io::{AsyncBufReadExt, BufReader};
    timeout(Duration::from_secs(6), async {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            if BufReader::new(&mut conn)
                .read_line(&mut line)
                .await
                .unwrap()
                == 0
            {
                continue;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(
                request,
                json!({"id":"beardr","method":method,"params":params})
            );
            return conn;
        }
    })
    .await
    .expect("missing fake herdr RPC")
}

async fn rpc_reply(mut conn: tokio::net::UnixStream, mut reply: Value) {
    use tokio::io::AsyncWriteExt;
    reply["id"] = json!("beardr");
    conn.write_all(format!("{reply}\n").as_bytes())
        .await
        .unwrap();
}

fn close_snapshot(terminal: &str) -> Value {
    json!({"result":{"snapshot":{
        "workspaces":[{"workspace_id":"w1"}],
        "tabs":[{"workspace_id":"w1","tab_id":"w1:t1"}],
        "panes":[{"pane_id":"w1:p1","terminal_id":terminal,"tab_id":"w1:t1"}]
    }}})
}

#[tokio::test]
async fn paired_web_device_can_preview_and_close_without_owner_or_admin() {
    async fn json(response: Response, status: StatusCode) -> Value {
        assert_eq!(response.status(), status);
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let app = default_app(dir.path(), socket.clone());
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let code = app.auth.lock().unwrap().issue(Instant::now());
    let pair = router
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
    assert_eq!(pair.status(), StatusCode::NO_CONTENT);
    let cookie = pair.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let request = |method, path, body: Body| {
        router.clone().oneshot(
            req(method, path, GUEST)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .header("cookie", cookie)
                .body(body)
                .unwrap(),
        )
    };
    let session = json(
        request("GET", "/api/session", Body::empty()).await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(session["role"], "device");
    assert_eq!(session["canManageDevices"], false);
    assert!(session["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("pane-close-programs")));

    let listener = UnixListener::bind(&socket).unwrap();
    let rpc = tokio::spawn(async move {
        let snapshot = rpc_expect(&listener, "session.snapshot", json!({})).await;
        rpc_reply(snapshot, json!({"error":{"code":"unavailable"}})).await;
        let snapshot = rpc_expect(&listener, "session.snapshot", json!({})).await;
        rpc_reply(snapshot, close_snapshot("t1")).await;
        let info = rpc_expect(&listener, "pane.process_info", json!({"pane_id":"w1:p1"})).await;
        rpc_reply(
            info,
            json!({"result":{"process_info":{"pane_id":"w1:p1","foreground_processes":[
                {"name":"/usr/bin/vim","argv":["do not expose"],"cwd":"do not expose"}
            ]}}}),
        )
        .await;
        for code in [Some("confirmation_required"), Some("unexpected"), None] {
            let snapshot = rpc_expect(&listener, "session.snapshot", json!({})).await;
            rpc_reply(snapshot, close_snapshot("t1")).await;
            let close = rpc_expect(&listener, "pane.close", json!({"pane_id":"w1:p1"})).await;
            rpc_reply(
                close,
                code.map_or_else(
                    || json!({"result":{}}),
                    |code| json!({"error":{"code":code}}),
                ),
            )
            .await;
        }
    });
    let payload =
        || Body::from(r#"{"kind":"pane","hostId":"local","paneId":"w1:p1","terminalId":"t1"}"#);
    let close = || request("POST", "/api/close", payload());
    assert_eq!(
        json(close().await.unwrap(), StatusCode::BAD_GATEWAY).await["error"]["code"],
        "close_snapshot_failed"
    );
    assert_eq!(
        json(
            request("POST", "/api/close/preview", payload())
                .await
                .unwrap(),
            StatusCode::OK
        )
        .await,
        json!({"programs":{"t1":"vim"}})
    );
    assert_eq!(
        json(close().await.unwrap(), StatusCode::CONFLICT).await["error"]["code"],
        "close_confirmation_required"
    );
    assert_eq!(
        json(close().await.unwrap(), StatusCode::BAD_GATEWAY).await["error"]["code"],
        "herdr_close_failed"
    );
    assert_eq!(close().await.unwrap().status(), StatusCode::NO_CONTENT);
    rpc.await.unwrap();
    local.abort();
}

#[tokio::test]
async fn close_checks_origin_permissions_remote_route_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("not-local.sock"));
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let payload = |host| json!({"kind":"pane","hostId":host,"paneId":"w1:p1","terminalId":"t1"});
    let close = |ip, origin, payload: Value| {
        router.clone().oneshot(
            req("POST", "/api/close", ip)
                .header("origin", origin)
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
    };
    let session = router
        .clone()
        .oneshot(
            req("GET", "/api/session", OWNER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let info: Value =
        serde_json::from_slice(&to_bytes(session.into_body(), 4096).await.unwrap()).unwrap();
    assert!(info["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("pane-close")));
    assert_eq!(
        close(GUEST, ORIGIN, payload("local"))
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        close(OWNER, "https://other.invalid", payload("local"))
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        close(OWNER, ORIGIN, payload("ssh:unshared"))
            .await
            .unwrap()
            .status(),
        404
    );
    let duplicate =
        json!({"kind":"tab","hostId":"local","tabId":"w1:t1","terminalIds":["t1","t1"]});
    assert_eq!(close(OWNER, ORIGIN, duplicate).await.unwrap().status(), 400);

    let mut remote = app.herdr.clone();
    remote.socket = dir.path().join("remote-forward.sock");
    let listener = UnixListener::bind(&remote.socket).unwrap();
    const OFFICE: &str = "0123456789abcdef0123456789abcdef";
    let host = format!("ssh:{OFFICE}");
    app.machines.add_test_route(
        OFFICE,
        remote,
        vec![json!({"terminalId":"t1"}), json!({"terminalId":"t2"})],
    );
    let rpc = tokio::spawn(async move {
        let snapshot = rpc_expect(&listener, "session.snapshot", json!({})).await;
        rpc_reply(snapshot, close_snapshot("reused-terminal")).await;
        let snapshot = rpc_expect(&listener, "session.snapshot", json!({})).await;
        rpc_reply(snapshot, close_snapshot("t1")).await;
        let close = rpc_expect(&listener, "pane.close", json!({"pane_id":"w1:p1"})).await;
        rpc_reply(close, json!({"result":{}})).await;
    });
    assert_eq!(
        close(OWNER, ORIGIN, payload(&host)).await.unwrap().status(),
        409
    );
    assert_eq!(
        close(OWNER, ORIGIN, payload(&host)).await.unwrap().status(),
        204
    );
    assert_eq!(
        app.machines
            .panes()
            .iter()
            .map(|p| &p["terminalId"])
            .collect::<Vec<_>>(),
        vec![&json!("t2")]
    );
    rpc.await.unwrap();
    local.abort();
}

fn search_get(offset: u64, max_offset: u64) -> Value {
    json!({"result":{"pane":{"terminal_id":"t1","scroll":{
        "offset_from_bottom":offset,"max_offset_from_bottom":max_offset,"viewport_rows":4}}}})
}

fn search_read(text: &str, truncated: bool) -> Value {
    json!({"result":{"read":{"text":text,"truncated":truncated}}})
}

#[tokio::test]
async fn output_search_reads_without_scrolling_and_reports_jump_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let app = app(dir.path(), socket.clone());
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let search = |ip: &str, origin: &str, body: Value| {
        router.clone().oneshot(
            req("POST", "/api/pane/search", ip)
                .header("origin", origin)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let query = |text: &str| json!({"hostId":"local","terminalId":"t1","query":text});
    let status = |response: Response| response.status();
    assert_eq!(
        status(search(GUEST, ORIGIN, query("a")).await.unwrap()),
        401
    );
    assert_eq!(
        status(
            search(OWNER, "https://other.invalid", query("a"))
                .await
                .unwrap()
        ),
        403
    );
    assert_eq!(
        status(search(OWNER, ORIGIN, query("   ")).await.unwrap()),
        400
    );
    let extra = json!({"hostId":"local","terminalId":"t1","query":"a","paneId":"p1"});
    assert_eq!(status(search(OWNER, ORIGIN, extra).await.unwrap()), 400);
    assert_eq!(
        status(
            search(
                OWNER,
                ORIGIN,
                json!({"hostId":"ssh:unshared","terminalId":"t1","query":"a"})
            )
            .await
            .unwrap()
        ),
        404
    );

    let listener = UnixListener::bind(&socket).unwrap();
    let rpc = tokio::spawn(async move {
        let list = || rpc_expect(&listener, "pane.list", json!({}));
        let get = || rpc_expect(&listener, "pane.get", json!({"pane_id":"p1"}));
        // Everything fits: 7 rows of text, a 4-row viewport, 2 blank rows under the text.
        rpc_reply(list().await, pane_list("p1", "w1")).await;
        rpc_reply(get().await, search_get(0, 5)).await;
        let read = rpc_expect(
            &listener,
            "pane.read",
            json!({"pane_id":"p1","source":"recent","lines":1000}),
        )
        .await;
        rpc_reply(
            read,
            search_read(
                "one\nNeedle two\nthree\nfour\nfive\nsix needle\nseven\n",
                false,
            ),
        )
        .await;
        // Truncated at the bottom: the visible rows reveal the blank tail.
        rpc_reply(list().await, pane_list("p1", "w1")).await;
        rpc_reply(get().await, search_get(0, 2000)).await;
        let read = rpc_expect(
            &listener,
            "pane.read",
            json!({"pane_id":"p1","source":"recent","lines":1000}),
        )
        .await;
        rpc_reply(read, search_read("a\nneedle\nb\n", true)).await;
        let visible = rpc_expect(
            &listener,
            "pane.read",
            json!({"pane_id":"p1","source":"visible"}),
        )
        .await;
        rpc_reply(visible, search_read("b\n", false)).await;
        // Viewport confirmation reads the visible rows only.
        rpc_reply(list().await, pane_list("p1", "w1")).await;
        rpc_reply(get().await, search_get(3, 5)).await;
        let read = rpc_expect(
            &listener,
            "pane.read",
            json!({"pane_id":"p1","source":"visible"}),
        )
        .await;
        rpc_reply(read, search_read("x\nNEEDLE\ny\n", false)).await;
        // herdr no longer knows the pane.
        rpc_reply(list().await, pane_list("p1", "w1")).await;
        rpc_reply(get().await, json!({"error":{"code":"pane_not_found"}})).await;
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err(),
            "a search must never send anything but reads"
        );
    });
    let body = |response: Response| async move {
        let status = response.status();
        let json: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap())
                .unwrap();
        (status, json)
    };
    let (code, first) = body(search(OWNER, ORIGIN, query("needle")).await.unwrap()).await;
    assert_eq!(code, 200);
    assert_eq!(first["total"], 2);
    assert_eq!(first["complete"], true);
    assert_eq!(first["searchedRows"], 7);
    assert_eq!(
        first["scroll"],
        json!({"offsetFromBottom":0,"maxOffsetFromBottom":5,"viewportRows":4})
    );
    // 9 buffer rows in all (5 + 4): the 2 blank ones sit under "seven", so "six needle" is 3 up.
    assert_eq!(
        first["matches"],
        json!([
            {"row":5,"text":"six needle","fromBottom":3,"offsetFromBottom":2},
            {"row":1,"text":"Needle two","fromBottom":7,"offsetFromBottom":5},
        ])
    );
    let (code, second) = body(search(OWNER, ORIGIN, query("needle")).await.unwrap()).await;
    assert_eq!(code, 200);
    assert_eq!(second["complete"], false);
    // The visible tail is 1 row of 4: three blank rows below "b", so "needle" is 4 up.
    assert_eq!(second["matches"][0]["fromBottom"], 4);
    let confirm = json!({"hostId":"local","terminalId":"t1","query":"needle","source":"viewport"});
    let (code, third) = body(search(OWNER, ORIGIN, confirm).await.unwrap()).await;
    assert_eq!(code, 200);
    assert_eq!(third["source"], "viewport");
    assert_eq!(third["matches"], json!([{"row":1,"text":"NEEDLE"}]));
    let (code, missing) = body(search(OWNER, ORIGIN, query("needle")).await.unwrap()).await;
    assert_eq!(code, 404);
    assert_eq!(missing["error"]["code"], "search_pane_not_found");
    rpc.await.unwrap();
    local.abort();
}

#[tokio::test]
async fn output_search_returns_nothing_when_the_pane_id_now_names_another_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let app = app(dir.path(), socket.clone());
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let listener = UnixListener::bind(&socket).unwrap();
    let rpc = tokio::spawn(async move {
        rpc_reply(
            rpc_expect(&listener, "pane.list", json!({})).await,
            pane_list("p1", "w1"),
        )
        .await;
        // The pane ID was reused between the lookup and the read.
        let mut reused = search_get(0, 5);
        reused["result"]["pane"]["terminal_id"] = json!("t2");
        rpc_reply(
            rpc_expect(&listener, "pane.get", json!({"pane_id":"p1"})).await,
            reused,
        )
        .await;
        let read = rpc_expect(
            &listener,
            "pane.read",
            json!({"pane_id":"p1","source":"recent","lines":1000}),
        )
        .await;
        rpc_reply(read, search_read("secret needle\n", false)).await;
    });
    let response = router
        .clone()
        .oneshot(
            req("POST", "/api/pane/search", OWNER)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"hostId":"local","terminalId":"t1","query":"needle"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
    let body = to_bytes(response.into_body(), 1 << 16).await.unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["error"]["code"], "search_pane_not_found");
    assert!(!String::from_utf8_lossy(&body).contains("secret"));
    rpc.await.unwrap();
    local.abort();
}

/// A different address of the owner for each call, so many requests stay under the per-address limit.
fn another_owner_address() -> String {
    use std::sync::atomic::{AtomicU8, Ordering};
    static NEXT: AtomicU8 = AtomicU8::new(1);
    format!("100.64.1.{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn command_snapshot() -> Value {
    let pane = |pane: &str, terminal: &str, tab: &str, workspace: &str| json!({"pane_id":pane,"terminal_id":terminal,"tab_id":tab,"workspace_id":workspace});
    json!({"result":{"snapshot":{
        "workspaces":[{"workspace_id":"w1"},{"workspace_id":"w2"}],
        "tabs":[],
        "panes":[
            pane("w1:p1","t1","w1:t1","w1"),
            pane("w1:p2","t2","w1:t1","w1"),
            pane("w1:p3","t3","w1:t2","w1"),
            pane("w1:p4","t4","w1:t3","w1"),
            pane("w2:p5","t5","w2:t1","w2"),
        ]
    }}})
}

/// The command snapshot of a herdr that reports `tabs` in display order (`number` deliberately
/// disagrees) and one layout per tab, each with the pane its tab has focused.
fn layout_snapshot(tabs: &[(&str, &str)], layouts: &[(&str, &str, &str)]) -> Value {
    let mut snapshot = command_snapshot();
    snapshot["result"]["snapshot"]["tabs"] = tabs
        .iter()
        .enumerate()
        .map(|(number, (tab, workspace))| {
            json!({"tab_id":tab,"workspace_id":workspace,"number":10 - number})
        })
        .collect();
    snapshot["result"]["snapshot"]["layouts"] = layouts
        .iter()
        .map(|(tab, workspace, focused)| {
            json!({"tab_id":tab,"workspace_id":workspace,"focused_pane_id":focused})
        })
        .collect();
    snapshot
}

/// A command request relative to `w1:p1` unless `base` overrides it.
fn command_body(command: &str, base: Value, extra: Value) -> Value {
    let mut body = json!({
        "command": command, "hostId": "local",
        "paneId": "w1:p1", "terminalId": "t1", "workspaceId": "w1",
    });
    for part in [base, extra] {
        for (key, value) in part.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
    }
    body
}

fn reached(pane: &str, terminal: &str, tab: &str, workspace: &str) -> Value {
    json!({"pane":{"paneId":pane,"terminalId":terminal,"tabId":tab,"workspaceId":workspace}})
}

fn tab_list(tabs: &[(&str, &str)]) -> Value {
    json!({"result":{"tabs": tabs.iter().enumerate().map(|(number, (tab, workspace))| {
        // `number` deliberately disagrees with the order.
        json!({"tab_id":tab,"workspace_id":workspace,"number":10 - number})
    }).collect::<Vec<_>>()}})
}

#[derive(Clone)]
struct CommandCase {
    body: Value,
    /// `None`: the request is refused before herdr is contacted.
    snapshot: Option<Value>,
    rpcs: Vec<(&'static str, Value, Value)>,
    status: u16,
    expect: Value,
}

fn case(
    body: Value,
    rpcs: Vec<(&'static str, Value, Value)>,
    status: u16,
    expect: Value,
) -> CommandCase {
    CommandCase {
        body,
        snapshot: Some(command_snapshot()),
        rpcs,
        status,
        expect,
    }
}

fn snapshot_case_with(
    body: Value,
    snapshot: Value,
    rpcs: Vec<(&'static str, Value, Value)>,
    status: u16,
    expect: Value,
) -> CommandCase {
    CommandCase {
        snapshot: Some(snapshot),
        ..case(body, rpcs, status, expect)
    }
}

const TEST_MACHINE_ID: &str = concat!("0123456789abcdef", "0123456789abcdef");

#[tokio::test]
async fn herdr_commands_act_on_the_verified_pane_through_the_control_api() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let app = app(dir.path(), socket.clone());
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let listener = UnixListener::bind(&socket).unwrap();
    let ok = |value: Value| json!({"result": value});
    let error_code = |code: &str| json!({"error":{"code":code}});
    let new_tab = ok(
        json!({"tab":{"tab_id":"w1:t4","workspace_id":"w1"},"root_pane":{"pane_id":"w1:p6","terminal_id":"t6"}}),
    );
    let error_of = |code: &str| json!({"error":{"code":code}});
    let unknown_method = |method: &str| {
        json!({"error":{"code":"invalid_request","message":format!(
            "invalid request: unknown variant `{method}`, expected one of `ping`, `server.stop` at line 1 column 53"
        )}})
    };
    let split_reply = ok(
        json!({"pane":{"pane_id":"w1:p7","terminal_id":"t7","tab_id":"w1:t1","workspace_id":"w1"}}),
    );
    let layout = |focused: &str| ok(json!({"layout":{"focused_pane_id":focused}}));
    let t1_t2_t3 = tab_list(&[
        ("w2:t1", "w2"),
        ("w1:t3", "w1"),
        ("w1:t1", "w1"),
        ("w1:t2", "w1"),
    ]);
    let neighbor = |id: Option<&str>| {
        let mut found = json!({"pane_id":"w1:p1","direction":"right"});
        if let Some(id) = id {
            found["neighbor_pane_id"] = json!(id);
        }
        ok(json!({"type":"pane_neighbor","neighbor":found}))
    };
    let full_tabs = [
        ("w2:t1", "w2"),
        ("w1:t3", "w1"),
        ("w1:t1", "w1"),
        ("w1:t2", "w1"),
    ];
    let full_layouts = [
        ("w1:t1", "w1", "w1:p2"),
        ("w1:t2", "w1", "w1:p3"),
        ("w1:t3", "w1", "w1:p4"),
        ("w2:t1", "w2", "w2:p5"),
    ];
    let snapshot_case = |body: Value,
                         tabs: &[(&str, &str)],
                         layouts: &[(&str, &str, &str)],
                         rpcs: Vec<(&'static str, Value, Value)>,
                         status: u16,
                         expect: Value| {
        snapshot_case_with(body, layout_snapshot(tabs, layouts), rpcs, status, expect)
    };
    let mut cases = vec![
        // New tab: always created in the verified pane's own workspace, without moving focus.
        case(
            command_body("new-tab", json!({}), json!({})),
            vec![(
                "tab.create",
                json!({"workspace_id":"w1","focus":false}),
                new_tab.clone(),
            )],
            200,
            reached("w1:p6", "t6", "w1:t4", "w1"),
        ),
        case(
            command_body(
                "new-tab",
                json!({"paneId":"w2:p5","terminalId":"t5","workspaceId":"w2"}),
                json!({}),
            ),
            vec![(
                "tab.create",
                json!({"workspace_id":"w2","focus":false}),
                new_tab.clone(),
            )],
            200,
            reached("w1:p6", "t6", "w1:t4", "w1"),
        ),
        // Split: `target_pane_id` selects the pane; nothing else (cwd, pane_id) is sent.
        case(
            command_body(
                "split",
                json!({"paneId":"w1:p2","terminalId":"t2"}),
                json!({"direction":"right"}),
            ),
            vec![(
                "pane.split",
                json!({"target_pane_id":"w1:p2","direction":"right","focus":false}),
                split_reply.clone(),
            )],
            200,
            reached("w1:p7", "t7", "w1:t1", "w1"),
        ),
        case(
            command_body("split", json!({}), json!({"direction":"down"})),
            vec![(
                "pane.split",
                json!({"target_pane_id":"w1:p1","direction":"down","focus":false}),
                split_reply.clone(),
            )],
            200,
            reached("w1:p7", "t7", "w1:t1", "w1"),
        ),
        // A target herdr no longer knows is a definite refusal; any other failure is unknown.
        case(
            command_body("split", json!({}), json!({"direction":"down"})),
            vec![(
                "pane.split",
                json!({"target_pane_id":"w1:p1","direction":"down","focus":false}),
                error_of("pane_not_found"),
            )],
            404,
            json!({"error":{"code":"command_target_not_found"}}),
        ),
        case(
            command_body("new-tab", json!({}), json!({})),
            vec![(
                "tab.create",
                json!({"workspace_id":"w1","focus":false}),
                error_of("unexpected"),
            )],
            502,
            json!({"error":{"code":"herdr_command_failed"}}),
        ),
        // herdr 0.9.5 names an unknown method in an `invalid_request` message. That proves
        // nothing ran, for the one RPC each command sends (and for the reads before it).
        case(
            command_body("new-tab", json!({}), json!({})),
            vec![(
                "tab.create",
                json!({"workspace_id":"w1","focus":false}),
                unknown_method("tab.create"),
            )],
            502,
            json!({"error":{"code":"herdr_command_unsupported"}}),
        ),
        case(
            command_body("split", json!({}), json!({"direction":"down"})),
            vec![(
                "pane.split",
                json!({"target_pane_id":"w1:p1","direction":"down","focus":false}),
                unknown_method("pane.split"),
            )],
            502,
            json!({"error":{"code":"herdr_command_unsupported"}}),
        ),
        case(
            command_body("pane-neighbor", json!({}), json!({"direction":"left"})),
            vec![(
                "pane.neighbor",
                json!({"pane_id":"w1:p1","direction":"left"}),
                unknown_method("pane.neighbor"),
            )],
            502,
            json!({"error":{"code":"herdr_command_unsupported"}}),
        ),
        // The same code without that message, or naming another method, stays unknown:
        // malformed parameters and other parse failures prove less than a missing method.
        case(
            command_body("new-tab", json!({}), json!({})),
            vec![(
                "tab.create",
                json!({"workspace_id":"w1","focus":false}),
                error_of("invalid_request"),
            )],
            502,
            json!({"error":{"code":"herdr_command_failed"}}),
        ),
        case(
            command_body("new-tab", json!({}), json!({})),
            vec![(
                "tab.create",
                json!({"workspace_id":"w1","focus":false}),
                unknown_method("pane.split"),
            )],
            502,
            json!({"error":{"code":"herdr_command_failed"}}),
        ),
        case(
            command_body("new-tab", json!({}), json!({})),
            vec![(
                "tab.create",
                json!({"workspace_id":"w1","focus":false}),
                json!({"error":{"code":"invalid_request","message":
                    "invalid request: missing field `workspace_id` at line 1 column 52"}}),
            )],
            502,
            json!({"error":{"code":"herdr_command_failed"}}),
        ),
        // A reply that cannot be read after sending is still an unknown outcome.
        case(
            command_body("new-tab", json!({}), json!({})),
            vec![(
                "tab.create",
                json!({"workspace_id":"w1","focus":false}),
                ok(json!({"tab":{}})),
            )],
            502,
            json!({"error":{"code":"herdr_command_failed"}}),
        ),
        // Tab stepping follows the array order, not `number`, and ignores other workspaces.
        case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                ("pane.layout", json!({"pane_id":"w1:p3"}), layout("w1:p3")),
            ],
            200,
            reached("w1:p3", "t3", "w1:t2", "w1"),
        ),
        case(
            command_body("tab-step", json!({}), json!({"delta":-1})),
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                ("pane.layout", json!({"pane_id":"w1:p4"}), layout("w1:p4")),
            ],
            200,
            reached("w1:p4", "t4", "w1:t3", "w1"),
        ),
        // Past either end the order wraps around.
        case(
            command_body(
                "tab-step",
                json!({"paneId":"w1:p3","terminalId":"t3"}),
                json!({"delta":1}),
            ),
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                ("pane.layout", json!({"pane_id":"w1:p4"}), layout("w1:p4")),
            ],
            200,
            reached("w1:p4", "t4", "w1:t3", "w1"),
        ),
        // The pane to show is the destination tab's own focused pane, not its first one.
        case(
            command_body(
                "tab-step",
                json!({"paneId":"w1:p4","terminalId":"t4"}),
                json!({"delta":1}),
            ),
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                ("pane.layout", json!({"pane_id":"w1:p1"}), layout("w1:p2")),
            ],
            200,
            reached("w1:p2", "t2", "w1:t1", "w1"),
        ),
        case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            vec![(
                "tab.list",
                json!({"workspace_id":"w1"}),
                tab_list(&[("w1:t1", "w1"), ("w2:t1", "w2")]),
            )],
            200,
            json!({"pane":null,"reason":"single_tab"}),
        ),
        // The tab changed under the client between its list and the command.
        case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            vec![(
                "tab.list",
                json!({"workspace_id":"w1"}),
                tab_list(&[("w1:t2", "w1"), ("w1:t3", "w1")]),
            )],
            409,
            json!({"error":{"code":"command_target_changed"}}),
        ),
        case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                (
                    "pane.layout",
                    json!({"pane_id":"w1:p3"}),
                    error_of("pane_not_found"),
                ),
            ],
            409,
            json!({"error":{"code":"command_target_changed"}}),
        ),
        // A snapshot that carries `tabs` and `layouts` answers a tab step without further RPCs.
        // Order follows the array, other workspaces are ignored and each tab's own focus is used.
        snapshot_case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            &full_tabs,
            &full_layouts,
            vec![],
            200,
            reached("w1:p3", "t3", "w1:t2", "w1"),
        ),
        snapshot_case(
            command_body("tab-step", json!({}), json!({"delta":-1})),
            &full_tabs,
            &full_layouts,
            vec![],
            200,
            reached("w1:p4", "t4", "w1:t3", "w1"),
        ),
        snapshot_case(
            command_body(
                "tab-step",
                json!({"paneId":"w1:p3","terminalId":"t3"}),
                json!({"delta":1}),
            ),
            &full_tabs,
            &full_layouts,
            vec![],
            200,
            reached("w1:p4", "t4", "w1:t3", "w1"),
        ),
        snapshot_case(
            command_body(
                "tab-step",
                json!({"paneId":"w1:p4","terminalId":"t4"}),
                json!({"delta":1}),
            ),
            &full_tabs,
            &full_layouts,
            vec![],
            200,
            reached("w1:p2", "t2", "w1:t1", "w1"),
        ),
        snapshot_case(
            command_body(
                "tab-step",
                json!({"paneId":"w2:p5","terminalId":"t5","workspaceId":"w2"}),
                json!({"delta":-1}),
            ),
            &[("w1:t1", "w1"), ("w2:t1", "w2")],
            &full_layouts,
            vec![],
            200,
            json!({"pane":null,"reason":"single_tab"}),
        ),
        snapshot_case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            &[("w1:t1", "w1"), ("w2:t1", "w2")],
            &full_layouts,
            vec![],
            200,
            json!({"pane":null,"reason":"single_tab"}),
        ),
        // An incomplete or inconsistent snapshot falls back to asking herdr, which still decides.
        // No layout for the next tab:
        snapshot_case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            &full_tabs,
            &[("w1:t1", "w1", "w1:p2"), ("w1:t3", "w1", "w1:p4")],
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                ("pane.layout", json!({"pane_id":"w1:p3"}), layout("w1:p3")),
            ],
            200,
            reached("w1:p3", "t3", "w1:t2", "w1"),
        ),
        // The layout names a pane of another tab: herdr's answer is checked the same way.
        snapshot_case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            &full_tabs,
            &[
                ("w1:t1", "w1", "w1:p2"),
                ("w1:t2", "w1", "w1:p4"),
                ("w1:t3", "w1", "w1:p4"),
            ],
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                ("pane.layout", json!({"pane_id":"w1:p3"}), layout("w1:p3")),
            ],
            200,
            reached("w1:p3", "t3", "w1:t2", "w1"),
        ),
        // The verified pane's tab is missing from `tabs`: the old path reports the change.
        snapshot_case(
            command_body("tab-step", json!({}), json!({"delta":1})),
            &[("w1:t2", "w1"), ("w1:t3", "w1")],
            &full_layouts,
            vec![(
                "tab.list",
                json!({"workspace_id":"w1"}),
                tab_list(&[("w1:t2", "w1"), ("w1:t3", "w1")]),
            )],
            409,
            json!({"error":{"code":"command_target_changed"}}),
        ),
        // `tabs` without `layouts`, or an entry that is not a string, is not trusted either.
        snapshot_case_with(
            command_body("tab-step", json!({}), json!({"delta":1})),
            {
                let mut snapshot = layout_snapshot(&full_tabs, &full_layouts);
                snapshot["result"]["snapshot"]
                    .as_object_mut()
                    .unwrap()
                    .remove("layouts");
                snapshot
            },
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                ("pane.layout", json!({"pane_id":"w1:p3"}), layout("w1:p3")),
            ],
            200,
            reached("w1:p3", "t3", "w1:t2", "w1"),
        ),
        snapshot_case_with(
            command_body("tab-step", json!({}), json!({"delta":1})),
            {
                let mut snapshot = layout_snapshot(&full_tabs, &full_layouts);
                snapshot["result"]["snapshot"]["tabs"][1] = json!({"tab_id":7,"workspace_id":"w1"});
                snapshot
            },
            vec![
                ("tab.list", json!({"workspace_id":"w1"}), t1_t2_t3.clone()),
                ("pane.layout", json!({"pane_id":"w1:p3"}), layout("w1:p3")),
            ],
            200,
            reached("w1:p3", "t3", "w1:t2", "w1"),
        ),
        // Neighbors are asked for with `pane_id` and never move the global focus.
        case(
            command_body("pane-neighbor", json!({}), json!({"direction":"right"})),
            vec![(
                "pane.neighbor",
                json!({"pane_id":"w1:p1","direction":"right"}),
                neighbor(Some("w1:p2")),
            )],
            200,
            reached("w1:p2", "t2", "w1:t1", "w1"),
        ),
        case(
            command_body(
                "pane-neighbor",
                json!({"paneId":"w1:p3","terminalId":"t3"}),
                json!({"direction":"up"}),
            ),
            vec![(
                "pane.neighbor",
                json!({"pane_id":"w1:p3","direction":"up"}),
                neighbor(None),
            )],
            200,
            json!({"pane":null,"reason":"no_neighbor"}),
        ),
        case(
            command_body("pane-neighbor", json!({}), json!({"direction":"left"})),
            vec![(
                "pane.neighbor",
                json!({"pane_id":"w1:p1","direction":"left"}),
                neighbor(Some("w1:p9")),
            )],
            409,
            json!({"error":{"code":"command_target_changed"}}),
        ),
        // The pane the client looks at must still be the same terminal in the same workspace.
        case(
            command_body("new-tab", json!({"workspaceId":"w2"}), json!({})),
            vec![],
            409,
            json!({"error":{"code":"command_target_changed"}}),
        ),
        case(
            command_body("new-tab", json!({"terminalId":"reused"}), json!({})),
            vec![],
            409,
            json!({"error":{"code":"command_target_changed"}}),
        ),
        case(
            command_body("new-tab", json!({"paneId":"w1:p99"}), json!({})),
            vec![],
            404,
            json!({"error":{"code":"command_target_not_found"}}),
        ),
    ];
    let mut unreadable = case(
        command_body("new-tab", json!({}), json!({})),
        vec![],
        502,
        json!({"error":{"code":"command_snapshot_failed"}}),
    );
    unreadable.snapshot = Some(error_code("unavailable"));
    cases.push(unreadable);
    let mut garbled = case(
        command_body("new-tab", json!({}), json!({})),
        vec![],
        502,
        json!({"error":{"code":"command_snapshot_failed"}}),
    );
    garbled.snapshot = Some(ok(json!({"snapshot":{"panes":"no"}})));
    cases.push(garbled);

    let served = cases.clone();
    let rpc = tokio::spawn(async move {
        for case in served {
            let Some(snapshot) = case.snapshot else {
                continue;
            };
            rpc_reply(
                rpc_expect(&listener, "session.snapshot", json!({})).await,
                snapshot,
            )
            .await;
            for (method, params, reply) in case.rpcs {
                rpc_reply(rpc_expect(&listener, method, params).await, reply).await;
            }
        }
    });
    for (index, case) in cases.iter().enumerate() {
        let response = router
            .clone()
            .oneshot(
                req("POST", "/api/herdr/command", &another_owner_address())
                    .header("origin", ORIGIN)
                    .header("content-type", "application/json")
                    .body(Body::from(case.body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status().as_u16(),
            case.status,
            "case {index}: {}",
            case.body
        );
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(body, case.expect, "case {index}: {}", case.body);
    }
    rpc.await.unwrap();
    local.abort();
}

#[tokio::test]
async fn herdr_commands_require_authentication_and_a_well_formed_request() {
    let dir = tempfile::tempdir().unwrap();
    // No herdr socket exists: a request that reached herdr would answer 502, not 400/401/403.
    let app = app(dir.path(), dir.path().join("not-listening.sock"));
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let post = |ip: &str, origin: &str, path: &str, body: String| {
        router.clone().oneshot(
            req("POST", path, ip)
                .header("origin", origin)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
    };
    let valid = command_body("new-tab", json!({}), json!({}));
    let status = |response: Response| response.status().as_u16();
    assert_eq!(
        status(
            post(GUEST, ORIGIN, "/api/herdr/command", valid.to_string())
                .await
                .unwrap()
        ),
        401
    );
    assert_eq!(
        status(
            post(
                &another_owner_address(),
                "https://other.invalid",
                "/api/herdr/command",
                valid.to_string()
            )
            .await
            .unwrap()
        ),
        403
    );
    assert_eq!(
        status(
            post(
                &another_owner_address(),
                ORIGIN,
                "/api/herdr/command?paneId=x",
                valid.to_string()
            )
            .await
            .unwrap()
        ),
        400
    );
    let long = "x".repeat(129);
    let mut bodies: Vec<String> = vec![
        "{".into(),
        "[]".into(),
        "{}".into(),
        command_body("nope", json!({}), json!({})).to_string(),
        command_body("new-tab", json!({}), json!({"tabId":"w1:t1"})).to_string(),
        command_body("new-tab", json!({}), json!({"cwd":"/"})).to_string(),
        command_body("new-tab", json!({}), json!({"direction":"right"})).to_string(),
        command_body("new-tab", json!({}), json!({"delta":1})).to_string(),
        command_body("split", json!({}), json!({})).to_string(),
        command_body("split", json!({}), json!({"direction":"left"})).to_string(),
        command_body("split", json!({}), json!({"direction":"up"})).to_string(),
        command_body("split", json!({}), json!({"direction":"right","delta":1})).to_string(),
        command_body("tab-step", json!({}), json!({})).to_string(),
        command_body("tab-step", json!({}), json!({"delta":0})).to_string(),
        command_body("tab-step", json!({}), json!({"delta":2})).to_string(),
        command_body("tab-step", json!({}), json!({"delta":"1"})).to_string(),
        command_body("tab-step", json!({}), json!({"delta":1.5})).to_string(),
        command_body("tab-step", json!({}), json!({"delta":1,"direction":"left"})).to_string(),
        command_body("pane-neighbor", json!({}), json!({})).to_string(),
        command_body("pane-neighbor", json!({}), json!({"direction":"sideways"})).to_string(),
        command_body("pane-neighbor", json!({}), json!({"direction":"Left"})).to_string(),
        command_body("Split", json!({}), json!({"direction":"right"})).to_string(),
    ];
    for field in ["hostId", "paneId", "terminalId", "workspaceId"] {
        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove(field);
        bodies.push(missing.to_string());
        for bad in ["", "has space", "line\nbreak", long.as_str()] {
            bodies.push(command_body("new-tab", json!({field: bad}), json!({})).to_string());
        }
        bodies.push(command_body("new-tab", json!({field: 7}), json!({})).to_string());
        bodies.push(command_body("new-tab", json!({field: null}), json!({})).to_string());
    }
    for body in bodies {
        let response = post(
            &another_owner_address(),
            ORIGIN,
            "/api/herdr/command",
            body.clone(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), 400, "{body}");
        let answer: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(answer["error"]["code"], "invalid_command", "{body}");
    }
    // Unknown and unshared machines are refused before any request is built.
    let remote = command_body(
        "new-tab",
        json!({"hostId":format!("ssh:{TEST_MACHINE_ID}")}),
        json!({}),
    );
    assert_eq!(
        status(
            post(
                &another_owner_address(),
                ORIGIN,
                "/api/herdr/command",
                remote.to_string()
            )
            .await
            .unwrap()
        ),
        404
    );
    // With the local herdr unreachable, nothing is sent and the caller learns why.
    let response = post(
        &another_owner_address(),
        ORIGIN,
        "/api/herdr/command",
        valid.to_string(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), 502);
    let answer: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(answer["error"]["code"], "command_snapshot_failed");
    local.abort();
}

fn remote_snapshot(panes: &[(&str, &str)]) -> Value {
    json!({"result":{"snapshot":{
        "version":"0.9.5","protocol":22,
        "workspaces":[{"workspace_id":"w1","label":"work","number":1}],
        "tabs":[{"tab_id":"w1:t1","workspace_id":"w1","number":1,"label":"1"}],
        "agents":[],
        "panes": panes.iter().map(|(pane, terminal)| json!({
            "pane_id":pane,"terminal_id":terminal,"workspace_id":"w1","tab_id":"w1:t1",
            "focused":false,"agent_status":"idle","revision":1
        })).collect::<Vec<_>>(),
    }}})
}

#[tokio::test]
async fn remote_commands_refresh_the_pane_list_and_notice_a_replaced_route() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("not-local.sock"));
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let host = format!("ssh:{TEST_MACHINE_ID}");
    let route = |socket: &Path| {
        let (remote, retire) = crate::machines::Remote::test_attach("unused".into());
        let mut herdr = app.herdr.clone();
        herdr.socket = socket.to_owned();
        herdr.remote = Some(remote);
        herdr.tab_focus = Default::default();
        (herdr, retire)
    };
    let first = dir.path().join("first.sock");
    let (herdr, _keep_first) = route(&first);
    let listener = UnixListener::bind(&first).unwrap();
    app.machines.add_test_route(TEST_MACHINE_ID, herdr, vec![]);
    let body = |command: &str| {
        command_body(
            command,
            json!({"hostId":host,"paneId":"w1:p1","terminalId":"t1"}),
            json!({}),
        )
    };
    let send = |payload: Value| {
        router.clone().oneshot(
            req("POST", "/api/herdr/command", OWNER)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
    };
    let machines = app.machines.clone();
    let swapped_route = route(&dir.path().join("second.sock"));
    let rpc = tokio::spawn(async move {
        let base = remote_snapshot(&[("w1:p1", "t1")]);
        // 1. Creating a tab: verify, create, then re-read the list for the cache.
        rpc_reply(
            rpc_expect(&listener, "session.snapshot", json!({})).await,
            base.clone(),
        )
        .await;
        let create = rpc_expect(
            &listener,
            "tab.create",
            json!({"workspace_id":"w1","focus":false}),
        )
        .await;
        rpc_reply(create, json!({"result":{"tab":{"tab_id":"w1:t2","workspace_id":"w1"},"root_pane":{"pane_id":"w1:p2","terminal_id":"t2"}}})).await;
        rpc_reply(
            rpc_expect(&listener, "session.snapshot", json!({})).await,
            remote_snapshot(&[("w1:p1", "t1"), ("w1:p2", "t2")]),
        )
        .await;
        // 2. The route is replaced after the check: nothing may be sent to either socket.
        rpc_reply(
            rpc_expect(&listener, "session.snapshot", json!({})).await,
            base,
        )
        .await;
        machines.add_test_route(TEST_MACHINE_ID, swapped_route.0, vec![]);
        assert!(timeout(Duration::from_millis(200), listener.accept())
            .await
            .is_err());
        swapped_route.1
    });
    let created = send(body("new-tab")).await.unwrap();
    assert_eq!(created.status(), 200);
    let answer: Value =
        serde_json::from_slice(&to_bytes(created.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(answer, reached("w1:p2", "t2", "w1:t2", "w1"));
    let mut cached: Vec<_> = app
        .machines
        .panes()
        .iter()
        .map(|pane| pane["terminalId"].as_str().unwrap().to_owned())
        .collect();
    cached.sort();
    assert_eq!(cached, ["t1", "t2"]);
    let raced = send(body("new-tab")).await.unwrap();
    assert_eq!(raced.status(), 409);
    let _second = rpc.await.unwrap();
    local.abort();
}

/// Serves the four list calls behind `Herdr::list` until the task is aborted.
fn fake_pane_list(listener: UnixListener) -> JoinHandle<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            if BufReader::new(&mut conn)
                .read_line(&mut line)
                .await
                .unwrap()
                == 0
            {
                continue;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            let result = match request["method"].as_str().unwrap() {
                "pane.list" => json!({"panes":[{"pane_id":"w1:p1","terminal_id":"t1",
                    "workspace_id":"w1","tab_id":"w1:t1","title":"Shell"}]}),
                "workspace.list" => {
                    json!({"workspaces":[{"workspace_id":"w1","number":1,"label":"main"}]})
                }
                "tab.list" => json!({"tabs":[{"tab_id":"w1:t1","number":1,"label":"1"}]}),
                "agent.list" => json!({"agents":[]}),
                method => panic!("unexpected test method {method}"),
            };
            rpc_reply(conn, json!({"result":result})).await;
        }
    })
}

#[tokio::test]
async fn catalog_joins_panes_and_hosts_and_leaves_the_legacy_endpoints_alone() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let app = app(dir.path(), socket.clone());
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let get = |ip, path: &str| {
        router
            .clone()
            .oneshot(req("GET", path, ip).body(Body::empty()).unwrap())
    };
    let read = |response: Response| async move {
        let status = response.status().as_u16();
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        (status, body)
    };
    let local_down = json!({"id":"local","label":"Test PC","platform":Herdr::local_platform(),
        "status":"local_unavailable","updatedAt":null,"stale":false});
    // No local herdr and no remote machine: the catalog still names the host
    // state, while the legacy pane list keeps its 503.
    assert_eq!(
        read(get(OWNER, "/api/catalog").await.unwrap()).await,
        (200, json!({"panes":[], "hosts":[local_down.clone()]}))
    );
    let (status, error) = read(get(OWNER, "/api/panes").await.unwrap()).await;
    assert_eq!(
        (status, &error["error"]["code"]),
        (503, &json!("herdr_unavailable"))
    );
    let (status, hosts) = read(get(OWNER, "/api/hosts").await.unwrap()).await;
    assert_eq!((status, hosts), (200, json!([local_down.clone()])));
    // With a remote machine the local failure leaves the remote host and its panes.
    app.machines
        .add_test_route(TEST_MACHINE_ID, app.herdr.clone(), vec![]);
    let (status, catalog) = read(get(OWNER, "/api/catalog").await.unwrap()).await;
    assert_eq!(status, 200);
    assert_eq!(catalog["panes"], json!([]));
    assert_eq!(catalog["hosts"][0], local_down);
    assert_eq!(catalog["hosts"][1]["id"], format!("ssh:{TEST_MACHINE_ID}"));
    let (_, panes) = read(get(OWNER, "/api/panes").await.unwrap()).await;
    let (_, hosts) = read(get(OWNER, "/api/hosts").await.unwrap()).await;
    assert_eq!((&panes, &hosts), (&catalog["panes"], &catalog["hosts"]));
    // Once herdr answers, the catalog and the legacy endpoints agree again.
    let server = fake_pane_list(UnixListener::bind(&socket).unwrap());
    let (status, catalog) = read(get(OWNER, "/api/catalog").await.unwrap()).await;
    assert_eq!(status, 200);
    assert_eq!(catalog["panes"].as_array().unwrap().len(), 1);
    assert_eq!(catalog["panes"][0]["host"]["id"], "local");
    assert_eq!(catalog["hosts"][0]["status"], "local");
    let (_, panes) = read(get(OWNER, "/api/panes").await.unwrap()).await;
    let (_, hosts) = read(get(OWNER, "/api/hosts").await.unwrap()).await;
    assert_eq!((&panes, &hosts), (&catalog["panes"], &catalog["hosts"]));
    // The web route ignores a query; a stranger and a write method are refused.
    assert_eq!(
        get(OWNER, "/api/catalog?hostId=local")
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(get(GUEST, "/api/catalog").await.unwrap().status(), 401);
    let post = router
        .clone()
        .oneshot(
            req("POST", "/api/catalog", OWNER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(post.status().is_client_error());
    server.abort();
    local.abort();
}

#[test]
fn catalog_local_status_follows_its_own_list_result_not_the_shared_flag() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    // A live socket path, so only the list result can mark the host unavailable.
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let app = app(dir.path(), socket);
    let pane = json!({"paneId":"w1:p1"});
    // Another request recorded a failure after this request's list succeeded.
    app.local_list_failed.store(true, Ordering::Relaxed);
    let body = catalog_body(&app, Ok(vec![pane.clone()]), vec![], vec![]);
    assert_eq!(body["hosts"][0]["status"], "local");
    assert_eq!(body["panes"], json!([pane]));
    // Another request recorded a recovery after this request's list failed.
    app.local_list_failed.store(false, Ordering::Relaxed);
    let body = catalog_body(&app, Err(()), vec![], vec![]);
    assert_eq!(body["hosts"][0]["status"], "local_unavailable");
    assert_eq!(body["panes"], json!([]));
    // The legacy hosts endpoint keeps reading the shared flag.
    assert_eq!(host_rows(&app, false, vec![])[0]["status"], "local");
    assert_eq!(
        host_rows(&app, true, vec![])[0]["status"],
        "local_unavailable"
    );
}

#[tokio::test]
async fn herdr_keys_reports_the_hosts_bindings_and_never_guesses() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[keys]\nprefix = \"ctrl+p\"\nnew_tab = [\"prefix+shift+t\", \"prefix+ㅆ\"]\n\
         [[keys.command]]\nkey = \"prefix+d\"\ncommand = \"SECRET\"\n",
    )
    .unwrap();
    let app = app_with_herdr_config(
        dir.path(),
        dir.path().join("herdr.sock"),
        crate::herdr_keys::Location::File(config),
    );
    app.owner_auth.persist(true).unwrap();
    app.owner_auth.publish(true);
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    app.machines
        .add_test_route(TEST_MACHINE_ID, app.herdr.clone(), vec![]);
    let get = |ip, origin: Option<&str>, path: &str| {
        let mut request = req("GET", path, ip);
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        router.clone().oneshot(request.body(Body::empty()).unwrap())
    };
    let read = |response: Response| async move {
        let status = response.status().as_u16();
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        (status, body)
    };
    let (status, keys) = read(
        get(OWNER, None, "/api/herdr/keys?hostId=local")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(keys["source"], "config");
    assert_eq!(keys["prefix"], json!({"mods":["ctrl"],"key":"p"}));
    assert_eq!(keys["unsupported"], json!([]));
    assert_eq!(
        keys["commands"].as_array().unwrap()[..2],
        [
            json!({"command":"new-tab","prefix":true,"mods":["shift"],"key":"t"}),
            json!({"command":"new-tab","prefix":true,"mods":[],"key":"ㅆ"}),
        ][..]
    );
    assert!(!keys.to_string().contains("SECRET"));
    // A remote machine is never read from here: unavailable, not a copy of the local file.
    let unavailable = json!({"source":"unavailable","prefix":null,"commands":[],"unsupported":[]});
    let (status, remote) = read(
        get(
            OWNER,
            None,
            &format!("/api/herdr/keys?hostId=ssh:{TEST_MACHINE_ID}"),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!((status, remote), (200, unavailable.clone()));
    for (path, expected) in [
        (
            "/api/herdr/keys?hostId=ssh:ffffffffffffffffffffffffffffffff",
            404,
        ),
        ("/api/herdr/keys", 400),
        ("/api/herdr/keys?hostId=local&path=/etc/passwd", 400),
        ("/api/herdr/keys?hostId=local&hostId=local", 400),
    ] {
        assert_eq!(
            get(OWNER, None, path).await.unwrap().status(),
            expected,
            "{path}"
        );
    }
    assert_eq!(
        get(GUEST, None, "/api/herdr/keys?hostId=local")
            .await
            .unwrap()
            .status(),
        401
    );
    // The capabilities are announced so older clients and newer gateways can tell each other apart.
    let (_, session) = read(get(OWNER, None, "/api/session").await.unwrap()).await;
    assert!(!session["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("approval-actions")));
    for capability in [
        "herdr-commands",
        "herdr-keys",
        "pane-catalog",
        "approval-review",
    ] {
        assert!(session["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!(capability)));
    }
    // Missing and unreadable files do not turn into guesses.
    let missing = app_with_herdr_config(
        dir.path(),
        dir.path().join("herdr.sock"),
        crate::herdr_keys::Location::File(dir.path().join("none.toml")),
    );
    assert_eq!(
        crate::herdr_keys::load(&missing.herdr_config)["source"],
        "defaults"
    );
    local.abort();
}

#[tokio::test]
async fn pane_preview_reads_the_verified_screen_without_attaching() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let app = app(dir.path(), socket.clone());
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let listener = UnixListener::bind(&socket).unwrap();
    let get = |ip: String, path: String| {
        router
            .clone()
            .oneshot(req("GET", &path, &ip).body(Body::empty()).unwrap())
    };
    let read = |response: Response| async move {
        let status = response.status().as_u16();
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 16 * 1024).await.unwrap())
                .unwrap();
        (status, body)
    };
    let target = "hostId=local&paneId=w1:p1&terminalId=t1";
    // Only `pane.get` and `pane.read` may reach herdr: no attach, input, focus or resize.
    let rpc = tokio::spawn(async move {
        let reply = |value: Value| json!({"result": value});
        let found = json!({"pane":{"pane_id":"w1:p1","terminal_id":"t1"}});
        let read_params =
            json!({"pane_id":"w1:p1","source":"visible","format":"text","strip_ansi":true});
        for (terminal, revision) in [("t1", 7), ("t1", 8), ("other", 0), ("t1", 0)] {
            let mut pane = found.clone();
            pane["pane"]["terminal_id"] = json!(terminal);
            rpc_reply(
                rpc_expect(&listener, "pane.get", json!({"pane_id":"w1:p1"})).await,
                reply(pane),
            )
            .await;
            if terminal == "other" {
                continue;
            }
            let body = if revision == 7 {
                reply(
                    json!({"type":"pane_read","read":{"revision":7,"text":"\n$ cargo test\n  Compiling \u{7}app\nfinished\n\n\n"}}),
                )
            } else if revision == 8 {
                reply(json!({"type":"pane_read","read":{"revision":0,"text":"next\n"}}))
            } else {
                json!({"error":{"code":"pane_not_found"}})
            };
            rpc_reply(
                rpc_expect(&listener, "pane.read", read_params.clone()).await,
                body,
            )
            .await;
        }
    });
    let (status, body) = read(
        get(
            another_owner_address(),
            format!("/api/pane/preview?{target}"),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        body,
        json!({"text":"$ cargo test\n  Compiling app\nfinished"})
    );
    // Every read asks herdr again: its revision number does not follow the screen.
    let (status, body) = read(
        get(
            another_owner_address(),
            format!("/api/pane/preview?{target}"),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!((status, body), (200, json!({"text":"next"})));
    // A reused pane ID names another terminal: nothing is read.
    let (status, body) = read(
        get(
            another_owner_address(),
            format!("/api/pane/preview?{target}"),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        (status, body),
        (409, json!({"error":{"code":"preview_target_changed"}}))
    );
    let (status, body) = read(
        get(
            another_owner_address(),
            format!("/api/pane/preview?{target}"),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        (status, body),
        (404, json!({"error":{"code":"preview_target_not_found"}}))
    );
    rpc.await.unwrap();
    // Refused before herdr is contacted: no listener answers any more.
    for (path, expected) in [
        ("/api/pane/preview", 400),
        ("/api/pane/preview?hostId=local&paneId=w1:p1", 400),
        ("/api/pane/preview?hostId=local&paneId=w1:p1&terminalId=t1&lines=999", 400),
        ("/api/pane/preview?hostId=local&paneId=w1:p1&terminalId=t1&since=7", 400),
        ("/api/pane/preview?hostId=local&hostId=local&paneId=w1:p1&terminalId=t1", 400),
        ("/api/pane/preview?hostId=local&paneId=w1%20p1&terminalId=t1", 400),
        ("/api/pane/preview?hostId=ssh:ffffffffffffffffffffffffffffffff&paneId=w1:p1&terminalId=t1", 404),
    ] {
        assert_eq!(
            get(another_owner_address(), path.into()).await.unwrap().status(),
            expected,
            "{path}"
        );
    }
    assert_eq!(
        get(GUEST.into(), format!("/api/pane/preview?{target}"))
            .await
            .unwrap()
            .status(),
        401
    );
    // Every slot taken: the request is refused without a herdr call.
    let permits = app
        .preview_slots
        .acquire_many(super::preview::CONCURRENT_READS as u32)
        .await
        .unwrap();
    let (status, body) = read(
        get(
            another_owner_address(),
            format!("/api/pane/preview?{target}"),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(
        (status, body),
        (429, json!({"error":{"code":"preview_busy"}}))
    );
    drop(permits);
    let (_, session) = read(
        get(another_owner_address(), "/api/session".into())
            .await
            .unwrap(),
    )
    .await;
    assert!(session["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("pane-preview")));
    local.abort();
}

#[tokio::test]
async fn viewed_tab_skips_the_focused_tab_and_a_revoked_view() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let app = app(dir.path(), socket);
    let snapshot = |focused| {
        json!({"result":{"snapshot":{"focused_tab_id":focused,
        "panes":[{"terminal_id":"t1","tab_id":"tab1"}]}}})
    };
    let api = async {
        for focused in ["tab1", "tab2"] {
            rpc_reply(
                rpc_expect(&listener, "session.snapshot", json!({})).await,
                snapshot(focused),
            )
            .await;
        }
        assert!(timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err());
    };
    let client = async {
        app.herdr.focus_viewed_tab("t1", || true).await.unwrap();
        let checked = std::cell::Cell::new(false);
        app.herdr
            .focus_viewed_tab("t1", || {
                // Also check authorization again after receiving the snapshot.
                !checked.replace(true)
            })
            .await
            .unwrap();
    };
    tokio::join!(api, client);
}

#[tokio::test]
async fn closing_or_revoking_a_view_cancels_its_pending_focus() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::AsyncReadExt;

    for revoke in [false, true] {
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
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let web =
            tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
        let (mut browser, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
            .await
            .unwrap();
        write(
            &mut browser,
            json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24}),
        )
        .await;
        rpc_reply(
            rpc_expect(&fake, "pane.list", json!({})).await,
            pane_list("p1", "w1"),
        )
        .await;
        let mut pending = rpc_expect(&fake, "session.snapshot", json!({})).await;
        // Keep the RPC open: cancelling the focus must release the lock without
        // waiting for the request timeout or receiving a reply from herdr.
        if revoke {
            app.set_owner_auth(false).await.unwrap();
        } else {
            browser.close(None).await.unwrap();
        }
        let next_view = app.herdr.focus_viewed_tab("t1", || true);
        let api = async {
            assert_eq!(pending.read(&mut [0]).await.unwrap(), 0);
            expect_focused_view(&fake).await;
        };
        let (result, ()) = timeout(Duration::from_secs(2), async {
            tokio::join!(next_view, api)
        })
        .await
        .expect("the ended view kept its focus RPC or lock");
        result.unwrap();
        app.stop.send_replace(true);
        app.terminals.wait_for_exit().await;
        web.abort();
        local.abort();
    }
}

#[tokio::test]
async fn focus_opt_out_skips_attach_and_promotion_but_allows_explicit_focus() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
    let connect = || async {
        tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
            .await
            .unwrap()
            .0
    };
    let mut writer = connect().await;
    let mut observer = connect().await;
    let open = |kind| json!({"type":kind,"hostId":"local","terminalId":"t1","cols":80,"rows":24});
    let mut reconnect = open("take-over");
    reconnect["focus"] = json!(false);
    write(&mut writer, reconnect).await;
    rpc_reply(
        rpc_expect(&fake, "pane.list", json!({})).await,
        pane_list("p1", "w1"),
    )
    .await;
    assert_eq!(read(&mut writer).await["role"], "writer");
    while read(&mut writer).await["type"] != "input-ready" {}

    let mut reconnect = open("attach");
    reconnect["focus"] = json!(false);
    write(&mut observer, reconnect).await;
    assert_eq!(read(&mut observer).await["role"], "observer");
    assert!(
        timeout(Duration::from_millis(50), fake.accept())
            .await
            .is_err(),
        "a reconnect requested initial tab focus"
    );
    write(&mut observer, json!({"type":"focus-pane"})).await;
    rpc_reply(rpc_expect(&fake, "session.snapshot", json!({})).await,
        json!({"result":{"snapshot":{"focused_tab_id":"other","panes":[{"terminal_id":"t1","tab_id":"tab1"}]}}})).await;
    rpc_reply(
        rpc_expect(&fake, "tab.focus", json!({"tab_id":"tab1"})).await,
        json!({"result":{}}),
    )
    .await;

    write(&mut writer, json!({"type":"detach"})).await;
    while read(&mut observer).await["type"] != "input-ready" {}
    assert!(
        timeout(Duration::from_millis(50), fake.accept())
            .await
            .is_err(),
        "a reconnect requested tab focus on automatic promotion"
    );

    // Omitting the flag keeps focus on takeover, ordinary attach and promotion.
    let mut manual = connect().await;
    write(&mut manual, open("take-over")).await;
    assert_eq!(read(&mut manual).await["role"], "writer");
    expect_focused_view(&fake).await;
    let mut eligible = connect().await;
    write(&mut eligible, open("attach")).await;
    assert_eq!(read(&mut eligible).await["role"], "observer");
    expect_focused_view(&fake).await;
    write(&mut manual, json!({"type":"detach"})).await;
    while read(&mut eligible).await["type"] != "input-ready" {}
    expect_focused_view(&fake).await;
    assert!(timeout(Duration::from_millis(50), fake.accept())
        .await
        .is_err());
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    web.abort();
    local.abort();
}

fn pane_list(pane: &str, workspace: &str) -> Value {
    json!({"result":{"panes":[{"pane_id":pane,"terminal_id":"t1","workspace_id":workspace,"tab_id":"tab1"}]}})
}

async fn expect_focused_view(listener: &UnixListener) {
    rpc_reply(
        rpc_expect(listener, "session.snapshot", json!({})).await,
        json!({"result":{"snapshot":{"focused_tab_id":"tab1","panes":[{"terminal_id":"t1","tab_id":"tab1"}]}}}),
    )
    .await;
}

fn pane_get_result(offset: u64) -> Value {
    json!({"result":{"pane":{"terminal_id":"t1","scroll":{"offset_from_bottom":offset}}}})
}

#[tokio::test]
async fn upload_timeout_reason_preserves_old_error_code() {
    for (error, expected) in [
        (
            ImageError::LowUploadRate,
            json!({"error":{"code":"image_upload_timeout","reason":"low_upload_rate"}}),
        ),
        (
            ImageError::Timeout,
            json!({"error":{"code":"image_upload_timeout"}}),
        ),
    ] {
        let response = image_error(error);
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
    }
}

fn image_request(ip: &str, token: &str, body: Body) -> Request<Body> {
    req("POST", "/api/pane/image?hostId=local&terminalId=t1", ip)
        .header("origin", ORIGIN)
        .header("content-type", "application/octet-stream")
        .header("x-beardr-image-token", token)
        .body(body)
        .unwrap()
}

async fn fake_herdr_input(
    listener: UnixListener,
    path: PathBuf,
    inputs: &[(&str, bool)],
    views: usize,
    focused: tokio::sync::oneshot::Sender<()>,
) {
    let list = rpc_expect(&listener, "pane.list", json!({})).await;
    rpc_reply(list, pane_list("p1", "w1")).await;
    for _ in 0..views {
        expect_focused_view(&listener).await;
    }
    focused.send(()).unwrap();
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
async fn input_pipeline_continues_after_input_errors_but_discards_on_disconnect() {
    input_pipeline_flow(false).await;
}

#[tokio::test]
async fn binary_output_keeps_input_pipeline_errors_and_discard_policy() {
    input_pipeline_flow(true).await;
}

async fn input_pipeline_flow(binary: bool) {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("herdr.sock");
    let mut app = app(dir.path(), sock.clone());
    let script = dir.path().join("attach");
    std::fs::write(
        &script,
        "#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\nexec cat\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::get_mut(&mut app).unwrap().herdr.binary = script.into();
    let _local = fake_local(&app.local.0).await;
    let listener = UnixListener::bind(sock).unwrap();
    let (calls, mut seen) = tokio::sync::mpsc::channel(8);
    let fake = tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut conn)
                .read_line(&mut line)
                .await
                .unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            match req["method"].as_str().unwrap() {
                "pane.list" => rpc_reply(conn, pane_list("p1", "w1")).await,
                "pane.get" => rpc_reply(conn, pane_get_result(0)).await,
                "pane.send_text" | "pane.send_keys" => calls.send((req, conn)).await.unwrap(),
                method => panic!("unexpected request: {method}"),
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app)).into_future());
    let open = |pipeline: bool| async move {
        let mut browser = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
            .await
            .unwrap()
            .0;
        let mut attach = json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24,"focus":false});
        if pipeline {
            attach["inputPipeline"] = true.into();
        }
        if binary {
            attach["binaryOutput"] = true.into();
        }
        write(&mut browser, attach).await;
        loop {
            let msg = read(&mut browser).await;
            if msg["type"] == "input-ready" {
                assert_eq!(
                    msg["inputWindow"].as_u64(),
                    pipeline.then_some(INPUT_WINDOW as u64)
                );
                return browser;
            }
            assert!(matches!(
                msg["type"].as_str(),
                Some("snapshot" | "pty-data")
            ));
            assert_eq!(msg["binary"] == true, binary, "{msg:?}");
            write(
                &mut browser,
                json!({"type":"pty-ack","offset":msg["offset"]}),
            )
            .await;
        }
    };
    let raw = |id, data| json!({"type":"input","id":id,"data":data});
    let reply = |id| json!({"type":"input-accepted","id":id});
    let mut browser = open(true).await;
    write(&mut browser, raw(1, "한")).await;
    write(
        &mut browser,
        json!({"type":"send-keys","id":2,"keys":["ctrl+c","alt+x"]}),
    )
    .await;
    write(&mut browser, raw(3, "뒤 입력")).await;
    let paste = format!("\x1b[200~{}\x1b[201~", "x".repeat(32 * 1024 + 1));
    write(&mut browser, raw(4, paste.as_str())).await;
    write(&mut browser, json!({"type":"send-keys","id":5,"keys":[]})).await;
    write(
        &mut browser,
        json!({"type":"scroll","id":6,"scroll":{
            "action":"wheel","steps":0,"column":0,"row":0,"modifiers":0
        }}),
    )
    .await;
    write(&mut browser, raw(7, "마지막 입력")).await;
    let (first, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first["params"]["text"], "한");
    assert!(timeout(Duration::from_millis(25), seen.recv())
        .await
        .is_err());
    rpc_reply(conn, json!({"result":{}})).await;
    assert_eq!(input_response(&mut browser).await, reply(1));
    let (second, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second["params"]["keys"], json!(["ctrl+c", "alt+x"]));
    rpc_reply(conn, json!({"error":{"code":"pane_send_failed"}})).await;
    assert_eq!(
        input_response(&mut browser).await,
        json!({"type":"error","id":2,"code":"pane_send_failed"})
    );
    let (third, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(third["params"]["text"], "뒤 입력");
    rpc_reply(conn, json!({"result":{}})).await;
    assert_eq!(input_response(&mut browser).await, reply(3));
    for (id, code) in [
        (4, "input_failed"),
        (5, "input_not_ready"),
        (6, "input_not_ready"),
    ] {
        assert_eq!(
            input_response(&mut browser).await,
            json!({"type":"error","id":id,"code":code})
        );
    }
    let (last, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last["params"]["text"], "마지막 입력");
    rpc_reply(conn, json!({"result":{}})).await;
    assert_eq!(input_response(&mut browser).await, reply(7));
    // The same socket can continue even after all queued commands have drained.
    write(&mut browser, raw(8, "still open")).await;
    let (next, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next["params"]["text"], "still open");
    rpc_reply(conn, json!({"result":{}})).await;
    assert_eq!(input_response(&mut browser).await, reply(8));

    write(&mut browser, raw(9, "held until timeout")).await;
    write(&mut browser, raw(10, "after timeout")).await;
    let (held, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held["params"]["text"], "held until timeout");
    // Hold the RPC connection open without replying until the gateway times it out.
    assert_eq!(
        input_response(&mut browser).await,
        json!({"type":"error","id":9,"code":"input_failed"})
    );
    drop(conn);
    let (next, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next["params"]["text"], "after timeout");
    rpc_reply(conn, json!({"result":{}})).await;
    assert_eq!(input_response(&mut browser).await, reply(10));
    write(&mut browser, json!({"type":"detach"})).await;
    assert_eq!(input_response(&mut browser).await["reason"], "normal");
    assert!(seen.try_recv().is_err());

    let mut browser = open(true).await;
    write(&mut browser, raw(1, "blocked")).await;
    let (_, blocked) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    for id in 2..=(INPUT_WINDOW + 1) as u32 {
        write(&mut browser, raw(id, "must not run")).await;
    }
    assert_eq!(
        input_response(&mut browser).await,
        json!({"type":"error","id":INPUT_WINDOW + 1,"code":"input_window_full","discardAfter":false})
    );
    drop(blocked);
    assert_eq!(input_response(&mut browser).await["reason"], "normal");
    assert!(seen.try_recv().is_err());

    let mut browser = open(true).await;
    write(&mut browser, raw(1, "old pane")).await;
    let (_, blocked) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    write(&mut browser, raw(2, "discard on detach")).await;
    write(&mut browser, json!({"type":"detach"})).await;
    assert_eq!(input_response(&mut browser).await["reason"], "normal");
    drop(blocked);
    assert!(seen.try_recv().is_err());

    let mut browser = open(true).await;
    write(&mut browser, raw(1, "new socket")).await;
    let (fresh, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fresh["params"]["text"], "new socket");
    rpc_reply(conn, json!({"result":{}})).await;
    assert_eq!(input_response(&mut browser).await, reply(1));
    write(&mut browser, raw(1, "duplicate")).await;
    assert_eq!(
        input_response(&mut browser).await,
        json!({"type":"error","id":1,"code":"input_sequence","discardAfter":false})
    );
    assert_eq!(input_response(&mut browser).await["reason"], "normal");
    assert!(seen.try_recv().is_err());

    let mut browser = open(true).await;
    write(&mut browser, raw(1, "active during takeover")).await;
    let (_, blocked) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    for id in 2..=INPUT_WINDOW as u32 {
        write(&mut browser, raw(id, "old writer tail")).await;
    }
    let mut replacement = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap()
        .0;
    // The successor negotiates the other output encoding; each connection keeps its own.
    let mut takeover = json!({"type":"take-over","hostId":"local","terminalId":"t1",
        "cols":80,"rows":24,"focus":false,"inputPipeline":true});
    if !binary {
        takeover["binaryOutput"] = true.into();
    }
    write(&mut replacement, takeover).await;
    assert!(timeout(Duration::from_millis(75), replacement.next())
        .await
        .is_err());
    rpc_reply(blocked, json!({"result":{}})).await;
    ready_with_output(&mut replacement, !binary).await;
    assert_eq!(input_response(&mut browser).await, reply(1));
    assert_eq!(
        input_response(&mut browser).await,
        json!({"type":"pty-exit","reason":"takeover"})
    );
    write(&mut replacement, raw(1, "new writer")).await;
    let (fresh, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fresh["params"]["text"], "new writer");
    rpc_reply(conn, json!({"result":{}})).await;
    assert_eq!(input_response(&mut replacement).await, reply(1));
    write(&mut replacement, json!({"type":"detach"})).await;
    assert_eq!(input_response(&mut replacement).await["reason"], "normal");

    let mut legacy = open(false).await;
    write(&mut legacy, raw(90, "legacy")).await;
    let (first, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first["params"]["text"], "legacy");
    write(&mut legacy, raw(23, "too early")).await;
    assert_eq!(
        input_response(&mut legacy).await,
        json!({"type":"error","id":23,"code":"input_not_ready"})
    );
    rpc_reply(conn, json!({"result":{}})).await;
    assert_eq!(input_response(&mut legacy).await, reply(90));
    write(&mut legacy, json!({"type":"detach"})).await;
    assert_eq!(input_response(&mut legacy).await["reason"], "normal");
    assert!(seen.try_recv().is_err());

    let mut browser = open(true).await;
    write(&mut browser, raw(1, "pane vanishes during the active RPC")).await;
    let (_, blocked) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    write(&mut browser, raw(2, "must not run after pane removal")).await;
    // A move lookup can still find a stale pane ID. The second explicit
    // rejection makes the error terminal and must discard the queued tail.
    rpc_reply(blocked, json!({"error":{"code":"pane_not_found"}})).await;
    let (retry, conn) = timeout(Duration::from_secs(2), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        retry["params"]["text"],
        "pane vanishes during the active RPC"
    );
    rpc_reply(conn, json!({"error":{"code":"pane_not_found"}})).await;
    assert_eq!(
        input_response(&mut browser).await,
        json!({"type":"error","id":1,"code":"pane_not_found","discardAfter":true})
    );
    assert_eq!(input_response(&mut browser).await["reason"], "normal");
    assert!(seen.try_recv().is_err());
    web.abort();
    fake.abort();
}

async fn input_response(browser: &mut Browser) -> Value {
    loop {
        let msg = read(browser).await;
        if msg["type"] != "pty-data" {
            return msg;
        }
        write(browser, json!({"type":"pty-ack","offset":msg["offset"]})).await;
    }
}

// Hold the attach CLI before it reads its PTY, independently of the input ACKs.
#[tokio::test]
#[ignore = "known issue: herdr attach has no pane-delivery ack; PTY input may arrive after the RPC tail"]
async fn pane_input_order_survives_delayed_attach_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("herdr.sock");
    let mut app = app(dir.path(), sock.clone());
    let script = dir.path().join("attach");
    std::fs::write(
        &script,
        r#"#!/bin/sh
set -eu
stty raw -echo
printf '\033[?2026h'
while [ ! -f "$0.release" ]; do sleep 0.01; done
dd bs=1 count=2 2>/dev/null >> "$0.delivered"
printf 'delivered'
exec cat
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::get_mut(&mut app).unwrap().herdr.binary = script.clone().into();
    let transcript = script.with_extension("delivered");
    let log = transcript.clone();
    let _local = fake_local(&app.local.0).await;
    let listener = UnixListener::bind(sock).unwrap();
    let (tail_delivered, tail) = tokio::sync::oneshot::channel();
    let fake = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let list = rpc_expect(&listener, "pane.list", json!({})).await;
        rpc_reply(list, pane_list("p1", "w1")).await;
        let mut delivered = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .await
            .unwrap();
        for text in ["first", "second"] {
            let get = rpc_expect(&listener, "pane.get", json!({"pane_id":"p1"})).await;
            rpc_reply(get, pane_get_result(0)).await;
            let input = rpc_expect(
                &listener,
                "pane.send_text",
                json!({"pane_id":"p1","text":text}),
            )
            .await;
            delivered.write_all(text.as_bytes()).await.unwrap();
            delivered.flush().await.unwrap();
            rpc_reply(input, json!({"result":{}})).await;
        }
        let _ = tail_delivered.send(());
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app)).into_future());
    let mut browser = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap()
        .0;
    write(
        &mut browser,
        json!({"type":"attach","hostId":"local","terminalId":"t1",
        "cols":80,"rows":24,"focus":false,"inputPipeline":true}),
    )
    .await;
    ready(&mut browser).await;
    for (id, text) in [(1, "\x02"), (2, "\x02"), (3, "first"), (4, "second")] {
        write(&mut browser, json!({"type":"input","id":id,"data":text})).await;
    }
    // If RPC delivery overtakes the PTY, the transcript is already out of order
    // when we release the CLI. A correctly blocked tail must not deadlock the
    // fixture: release it after the observation window even without a signal.
    if let Ok(done) = timeout(Duration::from_secs(1), tail).await {
        done.unwrap();
    }
    std::fs::write(script.with_extension("release"), []).unwrap();
    let mut output = Vec::new();
    let mut next_ack = 1;
    while next_ack <= 4 || !output.ends_with(b"delivered") {
        let msg = read(&mut browser).await;
        if msg["type"] == "pty-data" {
            output.extend(STANDARD.decode(msg["data"].as_str().unwrap()).unwrap());
            write(
                &mut browser,
                json!({"type":"pty-ack","offset":msg["offset"]}),
            )
            .await;
        } else {
            assert_eq!(msg, json!({"type":"input-accepted","id":next_ack}));
            next_ack += 1;
        }
    }
    fake.await.unwrap();
    write(&mut browser, json!({"type":"detach"})).await;
    assert_eq!(read(&mut browser).await["reason"], "normal");
    web.abort();
    assert_eq!(std::fs::read(transcript).unwrap(), b"\x02\x02firstsecond");
}

#[tokio::test]
async fn pipeline_machine_failure_reports_the_sequence_and_machine_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/api/ws",
        get(|ws: WebSocketUpgrade| async {
            ws.on_upgrade(|mut ws| async move {
                let end =
                    complete_pipeline_input_error(&mut ws, 3, MachineError::Authentication.into())
                        .await
                        .unwrap()
                        .expect("machine errors close the connection");
                close(&mut ws, end).await;
            })
        }),
    );
    let server = tokio::spawn(axum::serve(listener, router).into_future());
    let mut browser = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap()
        .0;
    assert_eq!(
        read(&mut browser).await,
        json!({"type":"error","id":3,"code":"machine_auth_required","discardAfter":true})
    );
    assert_eq!(
        read(&mut browser).await,
        json!({"type":"error","code":"machine_auth_required"})
    );
    let frame = timeout(Duration::from_secs(2), browser.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Close(Some(frame)) = frame else {
        panic!("expected a machine close, got {frame:?}");
    };
    assert_eq!(u16::from(frame.code), 1011);
    assert_eq!(frame.reason, "machine_auth_required");
    server.abort();
}

#[tokio::test]
async fn input_rpc_order_pty_exceptions_and_pane_move() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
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
    let state_dir = dir.path().canonicalize().unwrap();
    Arc::get_mut(&mut app).unwrap().state_dir = state_dir.clone();
    let mut image = vec![0; 5000];
    image[..6].copy_from_slice(b"GIF89a");
    let expected_image = image.clone();
    let (focused, both_views_focused) = tokio::sync::oneshot::channel();
    let api = tokio::spawn(async move {
        let empty = json!({"result":{}});
        let missing = json!({"error":{"code":"pane_not_found"}});
        rpc_reply(
            rpc_expect(&fake, "pane.list", json!({})).await,
            pane_list("p1", "w1"),
        )
        .await;
        expect_focused_view(&fake).await;
        expect_focused_view(&fake).await;
        focused.send(()).unwrap();
        // After the two attaches, only the expected input RPCs may arrive.
        for (method, params, reply) in [
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(3)),
            (
                "pane.scroll",
                json!({"pane_id":"p1","offset_from_bottom":0}),
                empty.clone(),
            ),
            // A search result jump: herdr clamps the target and the reply carries the real offset.
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(0)),
            (
                "pane.scroll",
                json!({"pane_id":"p1","offset_from_bottom":7}),
                json!({"result":{"pane":{"terminal_id":"t1","scroll":{"offset_from_bottom":5}}}}),
            ),
            // Already there: read the position without moving the shared viewport.
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(5)),
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(0)),
            (
                "pane.send_text",
                json!({"pane_id":"p1","text":"한"}),
                empty.clone(),
            ),
            ("pane.list", json!({}), pane_list("p1", "w1")),
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(0)),
            ("pane.get", json!({"pane_id":"p1"}), pane_get_result(0)),
        ] {
            rpc_reply(rpc_expect(&fake, method, params).await, reply).await;
        }
        let stored = std::fs::read_dir(state_dir.join(".beardr"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "gif"))
            .unwrap();
        assert_eq!(std::fs::read(&stored).unwrap(), expected_image);
        let input = rpc_expect(
            &fake,
            "pane.send_text",
            json!({"pane_id":"p1","text":format!("@{} ", stored.display())}),
        )
        .await;
        rpc_reply(input, empty.clone()).await;
        for (method, params, reply) in [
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
        assert!(
            timeout(Duration::from_millis(50), fake.accept())
                .await
                .is_err(),
            "unexpected RPC after the last input"
        );
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
    let (mut browser, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(
        &mut browser,
        json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24}),
    )
    .await;
    let mut token = None;
    let mut started = Vec::new();
    while token.is_none() || started.len() < b"\x1b[?2026h".len() {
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
            Some("input-ready") => token = Some(msg["imageToken"].as_str().unwrap().to_owned()),
            _ => panic!("unexpected startup message: {msg}"),
        }
    }
    assert_eq!(started, b"\x1b[?2026h");

    let (mut observer, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(
        &mut observer,
        json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24}),
    )
    .await;
    let snapshot = read(&mut observer).await;
    assert_eq!(snapshot["role"], "observer");
    both_views_focused.await.unwrap();
    write(
        &mut observer,
        json!({"type":"pty-ack","offset":snapshot["offset"]}),
    )
    .await;
    write(
        &mut observer,
        json!({"type":"scroll","id":90,"scroll":{"action":"bottom"}}),
    )
    .await;
    assert_eq!(
        read(&mut observer).await,
        json!({"type":"error","id":90,"code":"input_not_ready"})
    );
    // An observer may not move the shared viewport, not even to a search result.
    write(
        &mut observer,
        json!({"type":"scroll","id":97,"scroll":{"action":"to","offsetFromBottom":3}}),
    )
    .await;
    assert_eq!(
        read(&mut observer).await,
        json!({"type":"error","id":97,"code":"input_not_ready"})
    );
    drop(observer);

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

    let wheel = |id, steps| {
        json!({"type":"scroll","id":id,"scroll":
        {"action":"wheel","steps":steps,"column":100,"row":2,"modifiers":4}})
    };
    write(&mut browser, wheel(91, 33)).await;
    assert_eq!(
        read(&mut browser).await,
        json!({"type":"error","id":91,"code":"input_not_ready"})
    );
    write(&mut browser, wheel(92, -2)).await;
    accept_output(&mut browser, 92, "\x1b[<69;80;3M\x1b[<69;80;3M").await;
    write(
        &mut browser,
        json!({"type":"scroll","id":93,"scroll":{"action":"bottom"}}),
    )
    .await;
    assert_eq!(
        read(&mut browser).await,
        json!({"type":"input-accepted","id":93,"offsetFromBottom":0})
    );
    for (id, target, expected) in [(94, 7, json!(5)), (95, 5, json!(5))] {
        write(
            &mut browser,
            json!({"type":"scroll","id":id,"scroll":{"action":"to","offsetFromBottom":target}}),
        )
        .await;
        assert_eq!(
            read(&mut browser).await,
            json!({"type":"input-accepted","id":id,"offsetFromBottom":expected})
        );
    }
    write(
        &mut browser,
        json!({"type":"scroll","id":96,"scroll":{"action":"to","offsetFromBottom":10_000_001u64}}),
    )
    .await;
    assert_eq!(
        read(&mut browser).await,
        json!({"type":"error","id":96,"code":"input_not_ready"})
    );

    let raw = |id, text| json!({"type":"input","id":id,"data":text});
    let keys = |id, key| json!({"type":"send-keys","id":id,"keys":[key]});
    // Match the browser FIFO: each input is released by the previous ACK.
    write(&mut browser, raw(1, "한")).await;
    accept_output(&mut browser, 1, "").await;
    let token = token.unwrap();
    let path = "/api/pane/image?hostId=local&terminalId=t1";
    let upload = |path: &str, origin: &str, ip: &str, token: &str, body: Body| {
        req("POST", path, ip)
            .header("origin", origin)
            .header("content-type", "application/octet-stream")
            .header("x-beardr-image-token", token)
            .body(body)
            .unwrap()
    };
    for (request, expected) in [
        (
            upload(path, "https://elsewhere.invalid", OWNER, &token, body()),
            StatusCode::FORBIDDEN,
        ),
        (
            upload(path, ORIGIN, GUEST, &token, body()),
            StatusCode::UNAUTHORIZED,
        ),
        (
            upload(
                "/api/pane/image?hostId=ssh%3Amachine&terminalId=t1",
                ORIGIN,
                OWNER,
                &token,
                body(),
            ),
            StatusCode::NOT_FOUND,
        ),
        (
            upload(
                path,
                ORIGIN,
                OWNER,
                "00000000000000000000000000000000",
                body(),
            ),
            StatusCode::CONFLICT,
        ),
        (
            upload(path, ORIGIN, OWNER, &token, Body::from("not an image")),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            upload(
                path,
                ORIGIN,
                OWNER,
                &token,
                Body::from_stream(futures_util::stream::iter([
                    Ok::<_, std::io::Error>(vec![0u8; image::MAX_BYTES]),
                    Ok(vec![0]),
                ])),
            ),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        assert_eq!(
            tailscale_test_router(app.clone())
                .oneshot(request)
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    let uploaded = tailscale_test_router(app.clone())
        .oneshot(image_request(OWNER, &token, Body::from(image)))
        .await
        .unwrap();
    assert_eq!(uploaded.status(), StatusCode::OK);
    let payload: Value =
        serde_json::from_slice(&to_bytes(uploaded.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(payload["usedFallback"], true);
    assert!(Path::new(payload["path"].as_str().unwrap()).starts_with(app.state_dir.join(".beardr")));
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
        if input == prefix {
            let blocked = tailscale_test_router(app.clone())
                .oneshot(image_request(OWNER, &token, Body::from("GIF89a")))
                .await
                .unwrap();
            assert_eq!(blocked.status(), StatusCode::CONFLICT);
            let payload: Value =
                serde_json::from_slice(&to_bytes(blocked.into_body(), 4096).await.unwrap())
                    .unwrap();
            assert_eq!(payload, json!({"error":{"code":"image_prefix_pending"}}));
        }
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
async fn uploads_time_out_and_lose_their_token_on_takeover() {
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
    let fixture = Arc::get_mut(&mut app).unwrap();
    fixture.herdr.binary = script.into();
    fixture.image_uploads.body_timeout = Duration::from_secs(1);
    let local = fake_local(&app.local.0).await;
    let fake = UnixListener::bind(socket).unwrap();
    let (focused, mut views_focused) = tokio::sync::mpsc::channel(2);
    let api = tokio::spawn(async move {
        rpc_reply(
            rpc_expect(&fake, "pane.list", json!({})).await,
            pane_list("p1", "w1"),
        )
        .await;
        for _ in 0..2 {
            expect_focused_view(&fake).await;
            focused.send(()).await.unwrap();
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
    let code = app.auth.lock().unwrap().issue(Instant::now());
    let paired = tailscale_test_router(app.clone())
        .oneshot(
            req("POST", "/api/devices/pair", GUEST)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(json!({"code":code}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paired.status(), StatusCode::NO_CONTENT);
    let cookie = paired.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();

    async fn token(browser: &mut Browser, method: &str) -> String {
        write(
            browser,
            json!({"type":method,"hostId":"local","terminalId":"t1","cols":80,"rows":24}),
        )
        .await;
        loop {
            let msg = read(browser).await;
            if msg["type"] == "input-ready" {
                return msg["imageToken"].as_str().unwrap().into();
            }
            assert!(matches!(
                msg["type"].as_str(),
                Some("snapshot" | "pty-data")
            ));
            write(browser, json!({"type":"pty-ack", "offset":msg["offset"]})).await;
        }
    }
    async fn begin_stalled_upload(app: Arc<App>, token: &str) -> JoinHandle<StatusCode> {
        let (started, wait) = tokio::sync::oneshot::channel();
        let stream = futures_util::stream::once(async { Ok(Bytes::from_static(b"GIF")) }).chain(
            futures_util::stream::once(async move {
                started.send(()).unwrap();
                pending::<Result<Bytes, std::io::Error>>().await
            }),
        );
        let req = image_request(OWNER, token, Body::from_stream(stream));
        let upload = tokio::spawn(async move {
            tailscale_test_router(app)
                .oneshot(req)
                .await
                .unwrap()
                .status()
        });
        timeout(Duration::from_secs(3), wait)
            .await
            .unwrap()
            .unwrap();
        upload
    }
    let (mut owner, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    let old = token(&mut owner, "attach").await;
    assert_eq!(views_focused.recv().await, Some(()));
    let mut wrong_principal = image_request(GUEST, &old, Body::from("GIF89a"));
    wrong_principal
        .headers_mut()
        .insert(header::COOKIE, HeaderValue::from_str(cookie).unwrap());
    assert_eq!(
        tailscale_test_router(app.clone())
            .oneshot(wrong_principal)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );

    let stalled = begin_stalled_upload(app.clone(), &old).await;
    assert_eq!(
        tailscale_test_router(app.clone())
            .oneshot(image_request(OWNER, &old, Body::from("GIF89a")))
            .await
            .unwrap()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(stalled.await.unwrap(), StatusCode::REQUEST_TIMEOUT);

    let interrupted = begin_stalled_upload(app.clone(), &old).await;
    let (mut successor, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    let new = token(&mut successor, "take-over").await;
    assert_eq!(views_focused.recv().await, Some(()));
    assert_ne!(old, new);
    assert_eq!(interrupted.await.unwrap(), StatusCode::CONFLICT);
    for (key, expected) in [
        (&old, StatusCode::CONFLICT),
        (&new, StatusCode::UNSUPPORTED_MEDIA_TYPE),
    ] {
        assert_eq!(
            tailscale_test_router(app.clone())
                .oneshot(image_request(OWNER, key, Body::from("bad")))
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    let interrupted = begin_stalled_upload(app.clone(), &new).await;
    app.set_owner_auth(false).await.unwrap();
    assert_eq!(interrupted.await.unwrap(), StatusCode::UNAUTHORIZED);
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    web.abort();
    local.abort();
    api.await.unwrap();
}

#[tokio::test]
async fn full_output_window_still_accepts_ctrl_c_and_closes_with_4008() {
    full_output_window_flow(false).await;
}

#[tokio::test]
async fn binary_output_window_still_accepts_ctrl_c_and_closes_with_4008() {
    full_output_window_flow(true).await;
}

async fn full_output_window_flow(binary: bool) {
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
    let (focused, view_focused) = tokio::sync::oneshot::channel();
    let api = tokio::spawn(fake_herdr_input(
        fake,
        capture.clone(),
        &[("x", false), ("\u{3}", true)],
        1,
        focused,
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
    let (mut browser, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    let mut attach =
        json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24});
    if binary {
        attach["binaryOutput"] = true.into();
    }
    write(&mut browser, attach).await;
    let mut ready = false;
    let mut offset = 0;
    while offset < 256 * 1024 || !ready {
        let msg = read(&mut browser).await;
        match msg["type"].as_str() {
            Some("snapshot" | "pty-data") => {
                assert_eq!(msg["binary"] == true, binary, "{msg:?}");
                offset = msg["offset"].as_u64().unwrap();
            }
            Some("input-ready") => ready = true,
            _ => panic!("unexpected flow response: {msg:?}"),
        }
    }
    assert_eq!(offset, 256 * 1024);
    view_focused.await.unwrap();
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

// Serves `attach_script` as the herdr attach client behind a minimal fake herdr API.
async fn output_gateway(
    dir: &Path,
    attach_script: &str,
) -> (Arc<App>, std::net::SocketAddr, Vec<JoinHandle<()>>) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let sock = dir.join("herdr.sock");
    let mut app = app(dir, sock.clone());
    let script = dir.join("attach");
    std::fs::write(&script, attach_script).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::get_mut(&mut app).unwrap().herdr.binary = script.into();
    let local = fake_local(&app.local.0).await;
    let listener = UnixListener::bind(sock).unwrap();
    let fake = tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut conn)
                .read_line(&mut line)
                .await
                .unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            match req["method"].as_str().unwrap() {
                "pane.list" => rpc_reply(conn, pane_list("p1", "w1")).await,
                "pane.get" => rpc_reply(conn, pane_get_result(0)).await,
                method => panic!("unexpected request: {method}"),
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = tailscale_test_router(app.clone());
    let web = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (app, addr, vec![local, fake, web])
}

fn attach_message(binary: bool) -> Value {
    let mut attach = json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24,"focus":false});
    if binary {
        attach["binaryOutput"] = true.into();
    }
    attach
}

async fn connect(addr: std::net::SocketAddr) -> Browser {
    tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap()
        .0
}

/// Reads one raw output frame and checks its WebSocket opcode against the negotiated form.
async fn read_output(browser: &mut Browser, binary: bool) -> (Value, Option<Vec<u8>>) {
    let message = timeout(Duration::from_secs(6), browser.next())
        .await
        .expect("output timed out")
        .unwrap()
        .unwrap();
    match (message, binary) {
        (WsMessage::Binary(bytes), true) => (decode_binary_output(&bytes), Some(bytes.to_vec())),
        (WsMessage::Text(text), false) => (serde_json::from_str(&text).unwrap(), None),
        (message, binary) => panic!("binary={binary} connection got {message:?}"),
    }
}

#[tokio::test]
async fn binary_output_negotiation_frames_offsets_and_legacy_json() {
    const BYTES: usize = 160 * 1024;
    let dir = tempfile::tempdir().unwrap();
    // The 160 KiB body exceeds the 128 KiB replay, so a late joiner's offset differs from
    // the writer's absolute progress and must count only what its own snapshot holds.
    let (app, addr, tasks) = output_gateway(
        dir.path(),
        &format!("#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\nhead -c {BYTES} /dev/zero | tr '\\0' a\nexec sleep 30\n"),
    )
    .await;

    let mut writer = connect(addr).await;
    write(&mut writer, attach_message(true)).await;
    let (first, raw) = read_output(&mut writer, true).await;
    assert_eq!(first["type"], "snapshot");
    assert_eq!(first["role"], "writer");
    assert_eq!(raw.unwrap()[0], BINARY_SNAPSHOT_WRITER);
    let mut seen = STANDARD.decode(first["data"].as_str().unwrap()).unwrap();
    assert_eq!(first["offset"].as_u64().unwrap(), seen.len() as u64);
    write(
        &mut writer,
        json!({"type":"pty-ack","offset":first["offset"]}),
    )
    .await;
    let mut ready = false;
    while seen.iter().filter(|byte| **byte == b'a').count() < BYTES || !ready {
        let (msg, raw) = timeout(Duration::from_secs(6), async {
            let message = writer.next().await.unwrap().unwrap();
            match message {
                WsMessage::Binary(bytes) => (decode_binary_output(&bytes), Some(bytes.to_vec())),
                WsMessage::Text(text) => (serde_json::from_str(&text).unwrap(), None),
                message => panic!("unexpected message {message:?}"),
            }
        })
        .await
        .unwrap();
        match msg["type"].as_str().unwrap() {
            "pty-data" => {
                let raw = raw.unwrap();
                assert_eq!(raw[0], BINARY_PTY_DATA);
                assert!(raw.len() - BINARY_HEADER <= 8 * 1024);
                seen.extend(STANDARD.decode(msg["data"].as_str().unwrap()).unwrap());
                assert_eq!(msg["offset"].as_u64().unwrap(), seen.len() as u64);
                write(
                    &mut writer,
                    json!({"type":"pty-ack","offset":msg["offset"]}),
                )
                .await;
            }
            "input-ready" => {
                assert!(raw.is_none(), "input-ready stays JSON text");
                ready = true;
            }
            other => panic!("unexpected {other}"),
        }
    }
    let body = seen.strip_prefix(b"\x1b[?2026h").unwrap_or(&seen);
    assert_eq!(body.len(), BYTES);
    assert!(body.iter().all(|byte| *byte == b'a'));

    // A binary observer and a legacy observer see the same replay with their own offsets.
    let mut binary = connect(addr).await;
    write(&mut binary, attach_message(true)).await;
    let (snap_binary, raw) = read_output(&mut binary, true).await;
    assert_eq!(raw.unwrap()[0], BINARY_SNAPSHOT_OBSERVER);
    let mut legacy = connect(addr).await;
    write(&mut legacy, attach_message(false)).await;
    let (snap_legacy, _) = read_output(&mut legacy, false).await;
    assert_eq!(snap_legacy["role"], "observer");
    assert_eq!(snap_binary["role"], "observer");
    assert_eq!(snap_binary["data"], snap_legacy["data"]);
    assert_eq!(snap_binary["offset"], snap_legacy["offset"]);
    let replay = STANDARD
        .decode(snap_binary["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(replay.len(), 128 * 1024);
    assert_eq!(snap_binary["offset"].as_u64().unwrap(), replay.len() as u64);
    assert_eq!(replay[..], seen[seen.len() - replay.len()..]);

    // Clients never send binary messages, whatever was negotiated.
    binary
        .send(WsMessage::Binary(vec![3, 0].into()))
        .await
        .unwrap();
    loop {
        match binary.next().await.unwrap().unwrap() {
            WsMessage::Text(text) => {
                let msg: Value = serde_json::from_str(&text).unwrap();
                if msg["type"] == "error" {
                    assert_eq!(msg["code"], "error");
                    break;
                }
            }
            WsMessage::Binary(_) | WsMessage::Ping(_) => {}
            other => panic!("unexpected message {other:?}"),
        }
    }
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    tasks.into_iter().for_each(|task| task.abort());
}

#[tokio::test]
async fn binary_output_resumes_after_acks_and_keeps_offsets_continuous() {
    let dir = tempfile::tempdir().unwrap();
    // The 256 KiB output window blocks the attach client until the client acknowledges.
    let (app, addr, tasks) = output_gateway(
        dir.path(),
        "#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\nexec dd if=/dev/zero bs=8192 count=40 2>/dev/null\n",
    )
    .await;
    // The attach client's startup marker may or may not be part of the forwarded bytes.
    let data = 40 * 8192;
    let mut browser = connect(addr).await;
    write(&mut browser, attach_message(true)).await;
    let (first, raw) = read_output(&mut browser, true).await;
    let raw = raw.unwrap();
    assert!(raw[0] == BINARY_SNAPSHOT_WRITER);
    let mut offset = first["offset"].as_u64().unwrap();
    assert_eq!(raw.len() - BINARY_HEADER, offset as usize);
    let mut acked = 0;
    let mut stalled = false;
    let mut ready = false;
    let mut exited = false;
    while !exited {
        let message = timeout(Duration::from_secs(6), browser.next())
            .await
            .unwrap();
        let Some(Ok(message)) = message else { break };
        let msg = match message {
            WsMessage::Binary(bytes) => decode_binary_output(&bytes),
            WsMessage::Text(text) => serde_json::from_str(&text).unwrap(),
            WsMessage::Close(_) => break,
            other => panic!("unexpected {other:?}"),
        };
        match msg["type"].as_str().unwrap() {
            "pty-data" => {
                let len = STANDARD
                    .decode(msg["data"].as_str().unwrap())
                    .unwrap()
                    .len() as u64;
                assert_eq!(msg["offset"].as_u64().unwrap(), offset + len);
                offset += len;
                // Hold the ACK until the window is full, so flow control has to resume.
                if offset >= 256 * 1024 && !stalled {
                    stalled = true;
                    assert!(timeout(Duration::from_millis(150), browser.next())
                        .await
                        .is_err());
                    assert_eq!(offset, 256 * 1024);
                }
                // Nothing is left to acknowledge after the final chunk, and a write to a
                // socket the gateway is closing could discard its pending pty-exit.
                if stalled && offset < data {
                    write(&mut browser, json!({"type":"pty-ack","offset":offset})).await;
                    acked = offset;
                }
            }
            "input-ready" => ready = true,
            "pty-exit" => exited = true,
            other => panic!("unexpected {other}"),
        }
    }
    assert!(ready && stalled && exited);
    assert!(acked > 256 * 1024 && acked <= offset);
    assert!(
        offset == data || offset == data + b"\x1b[?2026h".len() as u64,
        "{offset}"
    );
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    tasks.into_iter().for_each(|task| task.abort());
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
    let response = tailscale_test_router(app.clone())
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
    let router = tailscale_test_router(app.clone());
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
    assert_eq!(limit.buckets.lock().unwrap().peers.len(), 2);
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
    let curl = tailscale_test_router(app);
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
    let (focused, both_views_focused) = tokio::sync::oneshot::channel();
    let api = tokio::spawn(fake_herdr_input(fake, trigger, &[("x", true)], 2, focused));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, tailscale_test_router(app.clone())).into_future());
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
    both_views_focused.await.unwrap();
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

async fn non_output(browser: &mut Browser) -> Value {
    loop {
        let frame = read(browser).await;
        if frame["type"] != "pty-data" {
            return frame;
        }
    }
}

#[tokio::test]
async fn saved_machine_policy_routing_errors_generations_and_device_revocation() {
    use crate::machines::{Policy, ALLOW};
    use std::{ffi::OsString, os::unix::fs::PermissionsExt};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    const GOOD: &str = "11111111111111111111111111111111";
    const OTHER: &str = "22222222222222222222222222222222";
    const DISABLED: &str = "33333333333333333333333333333333";
    const BAD_AUTH: &str = "44444444444444444444444444444444";
    const BAD_VERSION: &str = "55555555555555555555555555555555";
    const SECOND: &str = "66666666666666666666666666666666";
    const BAD_KEY: &str = "77777777777777777777777777777777";
    const OLD_SSH: &str = "88888888888888888888888888888888";
    const NO_HERDR: &str = "99999999999999999999999999999999";
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("machine");
    std::fs::create_dir(&state).unwrap();
    let profile = |id, target, enabled| json!({"id":id,"target":target,"label":"Test machine","session":"machine-test","enabled":enabled});
    let catalog = json!([
        profile(GOOD, "operational", true),
        profile(OTHER, "not-allowed", true),
        profile(DISABLED, "not-enabled", false),
        profile(BAD_AUTH, "authentication", true),
        profile(BAD_VERSION, "incompatible", true),
        profile(SECOND, "ssh://test@secondary:2222", true),
        profile(BAD_KEY, "bad-key", true),
        profile(OLD_SSH, "old-client", true),
        profile(NO_HERDR, "missing", true),
    ]);
    let executable = |name, source: &str| -> OsString {
        let path = dir.path().join(name);
        std::fs::write(&path, source).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path.into_os_string()
    };
    let catalog_file = dir.path().join("catalog.json");
    std::fs::write(&catalog_file, catalog.to_string()).unwrap();
    let catalog_failure = dir.path().join("catalog-failure");
    let herdr = executable(
        "herdr-test",
        r#"#!/bin/sh
[ "$*" = 'machine list --json' ] || exit 1
[ ! -e "${0%/*}/catalog-failure" ] || exit 1
cat "${0%/*}/catalog.json"
"#,
    );
    let ssh = executable(
        "ssh-test",
        r#"#!/bin/sh
set -eu
case " $* " in
    *' -M '*)
        for arg do target=$arg; done
        for arg do
            if [ "$arg" = -S ]; then next=yes; elif [ "${next:-}" = yes ]; then control=$arg; next=no; fi
        done
        case "$*" in
            *StrictHostKeyChecking=yes*UpdateHostKeys=no*ForwardAgent=no*ForwardX11=no*Tunnel=no*StreamLocalBindMask=0177*RemoteCommand=none*) ;;
            *) exit 40;;
        esac
        printf '%s\n' "$target" >> "${0%/*}/master-attempts"
        case "$target" in
            authentication) echo 'test-private: Permission denied (publickey).' >&2; exit 255;;
            bad-key) echo 'WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!' >&2; exit 255;;
            old-client) echo 'Bad configuration option: forkafterauthentication' >&2; exit 255;;
            operational|ssh://test@secondary:2222|incompatible|missing) ;; *) exit 41;;
        esac
        printf '%s %s\n' "$target" "$$" > "$control.start"
        exec sleep 60
        ;;
    *)
        case " $* " in *' -F /dev/null '*ProxyCommand=false*' -- beardr.invalid'*) ;; *) exit 42;; esac
        for arg do
            if [ "$arg" = -S ]; then next=yes; elif [ "${next:-}" = yes ]; then control=$arg; next=no; fi
            last=$arg
        done
        case "$last" in
            *'status server --json'*)
                case "$last" in "/bin/sh -c "*" beardr 'machine-test'") ;; *) exit 43;; esac
                version=0.9.5
                case "$(cat "$control.start")" in incompatible*) version=0.9.4;; missing*) exit 127;; esac
                printf '/test bin/herdr\nLinux test\nherdr 0.9.5\n{"running":true,"compatible":true,"session":"machine-test","socket":"/dummy/herdr.sock","version":"%s","protocol":22}\n' "$version"
                ;;
            beardr.invalid) case " $* " in *' -O forward '*) exit 0;; *) exit 44;; esac;;
            "/bin/sh -c "*" beardr '/test bin/herdr' --session 'machine-test' terminal attach 'term_abcd'"*)
                printf '%s\n' "$$" >> "$control.attempts"
                if [ -e "$control.external-busy" ] || [ -e "$control.local-busy" ]; then
                    rm -f "$control.local-busy"
                    echo 'terminal already has an attached client'
                    exit 1
                fi
                if [ -e "$control.refused" ]; then
                    echo 'Master refused session request: Session open refused by peer' >&2
                    exit 255
                fi
                printf '%s' "$$" > "$control.attach"
                stty raw -echo min 0 time 1
                printf 'STARTUP_DIAGNOSTIC\033[?1016$p\033[?u\033[c'
                reply=$(dd bs=1 count=7 2>/dev/null)
                stty min 1 time 0
                printf '\033[?2026h%sATTACHED' "$reply"
                trap 'sleep 0.2; exit 0' TERM
                while IFS= read -r line; do :; done
                ;;
            *) exit 45;;
        esac
        ;;
esac
"#,
    );
    let settings = dir.path().join("env");
    std::fs::write(
        &settings,
        format!("{ALLOW}={GOOD},{DISABLED},{BAD_AUTH},{BAD_VERSION},{SECOND},{BAD_KEY},{OLD_SSH},{NO_HERDR}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o600)).unwrap();
    let snapshot_failure = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_snapshot = snapshot_failure.clone();
    let app = app(dir.path(), dir.path().join("local-herdr-not-running.sock"));
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, router.clone()).into_future());
    let registry = app.machines.clone();
    let manager_state = state.clone();
    let cfg = settings.clone();
    let stop = app.stop.subscribe();
    let manager = tokio::spawn(async move {
        registry
            .run(
                Arc::new(Sharing::new(
                    Policy {
                        file: Some(cfg),
                        ..Policy::default()
                    },
                    herdr,
                    ssh,
                    manager_state,
                )),
                stop,
            )
            .await;
    });
    let calls = Arc::new(Mutex::new(Vec::new()));
    let fake_calls = calls.clone();
    let fixture = tokio::spawn(async move {
        let mut seen = std::collections::HashSet::new();
        let mut servers = tokio::task::JoinSet::new();
        loop {
            for item in std::fs::read_dir(&state).unwrap().flatten() {
                let path = item.path();
                if !path.join("c.start").is_file() || !seen.insert(path.clone()) {
                    continue;
                }
                let mux = UnixListener::bind(path.join("c")).unwrap();
                let api = UnixListener::bind(path.join("a")).unwrap();
                let calls = fake_calls.clone();
                let fail_snapshot = fail_snapshot.clone();
                let primary = std::fs::read_to_string(path.join("c.start"))
                    .unwrap()
                    .starts_with("operational ");
                servers.spawn(async move {
                    let _mux = mux;
                    let mut reject_focus = primary;
                    let pane = json!({"pane_id":"p1","terminal_id":"term_abcd","workspace_id":"w1","tab_id":"t1","title":"Test pane"});
                    loop {
                        let (mut socket, _) = api.accept().await.unwrap();
                        let mut line = String::new();
                        if BufReader::new(&mut socket).read_line(&mut line).await.unwrap() == 0 {
                            continue;
                        }
                        let req: Value = serde_json::from_str(&line).unwrap();
                        let method = req["method"].as_str().unwrap();
                        calls.lock().unwrap().push(method.to_owned());
                        if method == "session.snapshot" && primary && fail_snapshot.swap(false, Ordering::Relaxed) {
                            drop(socket);
                            continue;
                        }
                        if method == "tab.focus" && std::mem::take(&mut reject_focus) {
                            rpc_reply(socket, json!({"error":{"code":"not_found"}})).await;
                            continue;
                        }
                        let result = match method {
                            "ping" => json!({"version":"0.9.5","protocol":22}),
                            "session.snapshot" => json!({"snapshot":{"version":"0.9.5","protocol":22,
                                "workspaces":[{"workspace_id":"w1"}],"tabs":[{"tab_id":"t1"}],"panes":[pane]}}),
                            "tab.focus" => { assert_eq!(req["params"], json!({"tab_id":"t1"})); json!({}) },
                            "pane.list" => json!({"panes":[pane]}),
                            "pane.get" => json!({"pane":{"terminal_id":"term_abcd","scroll":{"offset_from_bottom":0}}}),
                            "pane.send_text" => { assert_eq!(req["params"]["pane_id"], "p1"); json!({}) },
                            _ => panic!("unexpected test method {method}"),
                        };
                        let _ = socket.write_all(format!("{}\n",json!({"id":"beardr","result":result})).as_bytes()).await;
                    }
                });
            }
            while let Some(result) = servers.try_join_next() {
                result.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let host = |id| format!("ssh:{id}");
    let wait_machine = |id, previous: &str| {
        let app = app.clone();
        let host = host(id);
        let id = previous;
        let id = id.to_owned();
        async move {
            timeout(Duration::from_secs(9), async {
                loop {
                    if let Ok(herdr) = app.machines.route(&host) {
                        let root = herdr.remote.as_ref().unwrap().generation().to_owned();
                        if root != Path::new(&id) {
                            break root;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            })
            .await
            .expect("machine did not connect")
        }
    };
    let control = wait_machine(GOOD, "").await;
    let focus_count = || {
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|m| *m == "tab.focus")
            .count()
    };
    let expect_focus = |count| async move {
        timeout(Duration::from_secs(2), async {
            while focus_count() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("view did not request herdr tab focus");
        assert_eq!(focus_count(), count, "unexpected number of tab.focus calls");
    };
    let open = |kind, machine, terminal| json!({"type":kind,"hostId":machine,"terminalId":terminal,"cols":80,"rows":24});
    let connect =
        |request| async move { tokio_tungstenite::connect_async(request).await.unwrap().0 };
    for (id, error) in [
        (OTHER, "unknown_host"),
        (DISABLED, "unknown_host"),
        (BAD_AUTH, "machine_auth_required"),
        (BAD_VERSION, "machine_incompatible"),
        (BAD_KEY, "machine_host_key_error"),
        (OLD_SSH, "machine_ssh_unsupported"),
        (NO_HERDR, "machine_herdr_missing"),
    ] {
        if !matches!(id, OTHER | DISABLED) {
            timeout(Duration::from_secs(10), async {
                while !app
                    .machines
                    .route(&host(id))
                    .is_err_and(|e| e.code() == error)
                {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            })
            .await
            .unwrap();
        }
        let mut browser = connect(ws_request(addr, ORIGIN)).await;
        write(&mut browser, open("attach", host(id), "term_abcd")).await;
        assert_eq!(
            read(&mut browser).await,
            json!({"type":"error","code":error})
        );
    }
    let get_panes = || async {
        let response = router
            .clone()
            .oneshot(req("GET", "/api/panes", OWNER).body(body()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice::<Value>(
            &axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap(),
        )
        .unwrap()
    };
    wait_machine(SECOND, "").await;
    let panes = get_panes().await;
    assert_eq!(panes.as_array().unwrap().len(), 2);
    assert_eq!(panes[0]["host"]["id"], host(GOOD));
    assert_eq!(panes[1]["host"]["id"], host(SECOND));
    assert_eq!(panes[0]["terminalId"], panes[1]["terminalId"]);
    let bindings = router
        .clone()
        .oneshot(
            req(
                "GET",
                &format!(
                    "/api/keybindings?hostId={}&path=keybindings.json",
                    host(GOOD)
                ),
                OWNER,
            )
            .body(body())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bindings.status(), StatusCode::FORBIDDEN);
    for (flag, diagnosis) in [
        ("external-busy", "attach_busy"),
        ("refused", "machine_session_refused"),
    ] {
        std::fs::write(control.with_extension(flag), "").unwrap();
        let mut denied = connect(ws_request(addr, ORIGIN)).await;
        write(&mut denied, open("attach", host(GOOD), "term_abcd")).await;
        loop {
            let message = non_output(&mut denied).await;
            if message["type"] == "error" {
                assert_eq!(message["code"], diagnosis);
                break;
            }
        }
        std::fs::remove_file(control.with_extension(flag)).unwrap();
    }
    let mut other = connect(ws_request(addr, ORIGIN)).await;
    write(&mut other, open("attach", host(SECOND), "term_abcd")).await;
    assert_eq!(
        read(&mut other).await,
        json!({"type":"snapshot","data":"","offset":0,"role":"writer"})
    );
    ready(&mut other).await;
    expect_focus(1).await;
    let mut writer = connect(ws_request(addr, ORIGIN)).await;
    write(&mut writer, open("attach", host(GOOD), "term_abcd")).await;
    assert_eq!(
        read(&mut writer).await,
        json!({"type":"snapshot","data":"","offset":0,"role":"writer"})
    );
    let mut is_ready = false;
    let mut output = Vec::new();
    while !is_ready || !output.ends_with(b"ATTACHED") {
        let message = read(&mut writer).await;
        if message["type"] == "input-ready" {
            is_ready = true;
        } else {
            assert_eq!(message["type"], "pty-data");
            output.extend(STANDARD.decode(message["data"].as_str().unwrap()).unwrap());
            write(
                &mut writer,
                json!({"type":"pty-ack","offset":message["offset"]}),
            )
            .await;
        }
    }
    assert_eq!(output, b"\x1b[?2026hATTACHED");
    expect_focus(2).await;
    // The primary fixture rejected focus, but input must remain available.
    for id in 1..=2 {
        write(&mut writer, json!({"type":"input","id":id,"data":"test"})).await;
        assert_eq!(
            read(&mut writer).await,
            json!({"type":"input-accepted","id":id})
        );
    }
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|method| method.as_str() == "pane.get")
            .count(),
        1
    );
    tokio::time::sleep(Duration::from_millis(1050)).await;
    write(
        &mut writer,
        json!({"type":"input","id":3,"data":"after expiry"}),
    )
    .await;
    assert_eq!(
        read(&mut writer).await,
        json!({"type":"input-accepted","id":3})
    );
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|method| method.as_str() == "pane.get")
            .count(),
        2
    );
    assert_eq!(focus_count(), 2, "input must not request focus");
    let attempts = || {
        std::fs::read_to_string(control.with_extension("attempts"))
            .unwrap()
            .lines()
            .count()
    };
    let before = attempts();
    std::fs::write(control.with_extension("local-busy"), "").unwrap();
    write(&mut writer, json!({"type":"detach"})).await;
    assert_eq!(non_output(&mut writer).await["reason"], "normal");
    // Reconnect while the previous fake SSH process is still handling SIGTERM.
    let mut writer = connect(ws_request(addr, ORIGIN)).await;
    write(&mut writer, open("attach", host(GOOD), "term_abcd")).await;
    assert_eq!(
        read(&mut writer).await,
        json!({"type":"snapshot","data":"","offset":0,"role":"writer"})
    );
    ready(&mut writer).await;
    assert_eq!(attempts(), before + 2);
    expect_focus(3).await;
    snapshot_failure.store(true, Ordering::Relaxed);
    timeout(Duration::from_secs(7), async {
        while app.machines.route(&host(GOOD)).is_ok() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    let response = router
        .clone()
        .oneshot(req("GET", "/api/hosts", OWNER).body(body()).unwrap())
        .await
        .unwrap();
    let hosts: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(hosts[0]["status"], "local_unavailable");
    let stale = hosts
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == host(GOOD))
        .unwrap();
    assert_eq!(stale["stale"], true);
    assert_eq!(stale["status"], "unavailable");
    assert_eq!(get_panes().await.as_array().unwrap().len(), 2);
    let joined = router
        .clone()
        .oneshot(req("GET", "/api/catalog", OWNER).body(body()).unwrap())
        .await
        .unwrap();
    let joined: Value = serde_json::from_slice(
        &axum::body::to_bytes(joined.into_body(), 16384)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(joined["hosts"], hosts);
    assert_eq!(joined["panes"], get_panes().await);
    let mut denied = connect(ws_request(addr, ORIGIN)).await;
    write(&mut denied, open("attach", host(GOOD), "term_abcd")).await;
    assert_eq!(
        read(&mut denied).await,
        json!({"type":"error","code":"machine_unavailable"})
    );
    write(
        &mut writer,
        json!({"type":"input","id":4,"data":"existing writer works while stale"}),
    )
    .await;
    assert_eq!(
        non_output(&mut writer).await,
        json!({"type":"input-accepted","id":4})
    );
    assert_eq!(wait_machine(GOOD, "").await, control);
    let mut replacement = connect(ws_request(addr, ORIGIN)).await;
    write(&mut replacement, open("take-over", host(GOOD), "term_abcd")).await;
    ready(&mut replacement).await;
    expect_focus(4).await;
    assert_eq!(non_output(&mut writer).await["reason"], "takeover");
    let data = std::fs::read_to_string(control.with_extension("start")).unwrap();
    let pid = data
        .split_whitespace()
        .last()
        .unwrap()
        .parse::<i32>()
        .unwrap();
    assert_eq!(unsafe { nix::libc::kill(pid, nix::libc::SIGTERM) }, 0);
    assert_eq!(
        non_output(&mut replacement).await["code"],
        "machine_unavailable"
    );
    let control = wait_machine(GOOD, control.to_str().unwrap()).await;
    let code = app.auth.lock().unwrap().issue(Instant::now());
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
    let mut guest = ws_request(addr, ORIGIN);
    guest
        .headers_mut()
        .insert("x-forwarded-for", HeaderValue::from_static(GUEST));
    guest
        .headers_mut()
        .insert("cookie", HeaderValue::from_str(cookie).unwrap());
    let mut guest = connect(guest).await;
    write(&mut guest, open("attach", host(GOOD), "term_abcd")).await;
    assert_eq!(
        read(&mut guest).await,
        json!({"type":"snapshot","data":"","offset":0,"role":"writer"})
    );
    ready(&mut guest).await;
    let id = app.auth.lock().unwrap().devices()[0].id.clone();
    assert!(!app.auth.lock().unwrap().is_admin(&id));
    // Shared-machine attach permission is enough; promote is not required.
    expect_focus(5).await;
    app.auth.lock().unwrap().set_admin(&id, true).unwrap();
    assert_eq!(
        router
            .clone()
            .oneshot(
                req("DELETE", &format!("/api/devices/{id}"), GUEST)
                    .header("origin", ORIGIN)
                    .header("cookie", cookie)
                    .body(body())
                    .unwrap()
            )
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(non_output(&mut guest).await["code"], "unauthenticated");
    let close = timeout(Duration::from_secs(2), guest.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(close, WsMessage::Close(Some(frame))
        if u16::from(frame.code) == 1008 && frame.reason == "unauthenticated"));
    let attach_pid = std::fs::read_to_string(control.with_extension("attach"))
        .unwrap()
        .parse::<i32>()
        .unwrap();
    timeout(Duration::from_secs(3), async {
        while unsafe { nix::libc::kill(attach_pid, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("remote PTY survived device revocation");
    let mut owner = connect(ws_request(addr, ORIGIN)).await;
    write(&mut owner, open("attach", host(GOOD), "term_abcd")).await;
    ready(&mut owner).await;
    expect_focus(6).await;
    let attempt_log = std::fs::read_to_string(dir.path().join("master-attempts")).unwrap();
    for error in ["authentication", "bad-key", "old-client"] {
        assert_eq!(
            attempt_log.lines().filter(|value| *value == error).count(),
            1
        );
    }
    std::fs::write(&catalog_failure, "").unwrap();
    // Revoke SECOND even while the catalog is unavailable. GOOD survives one
    // failed catalog read, then closes on the next consecutive failure.
    std::fs::write(&settings, format!("{ALLOW}={GOOD}\n")).unwrap();
    assert_eq!(non_output(&mut other).await["code"], "unknown_host");
    timeout(Duration::from_secs(3), async {
        while !app
            .machines
            .status()
            .contains("retaining previous profiles")
        {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(wait_machine(GOOD, "").await, control);
    assert_eq!(non_output(&mut owner).await["code"], "unknown_host");
    assert!(app.machines.status().contains("remote connections closed"));
    std::fs::remove_file(catalog_failure).unwrap();
    let mut changed = catalog.clone();
    changed[0]["target"] = json!("different-target");
    std::fs::write(&catalog_file, changed.to_string()).unwrap();
    timeout(Duration::from_secs(8), async {
        while !app.machines.status().contains("target_changed") {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        app.machines.route(&host(GOOD)).err(),
        Some(MachineError::TargetChanged)
    );
    let attempt_log = std::fs::read_to_string(dir.path().join("master-attempts")).unwrap();
    assert!(!attempt_log.contains("different-target"));
    std::fs::write(&settings, format!("{ALLOW}={GOOD},malformed\n")).unwrap();
    timeout(Duration::from_secs(8), async {
        while !app
            .machines
            .status()
            .contains("expected comma-separated herdr profile IDs")
        {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        app.machines.route(&host(GOOD)).err(),
        Some(MachineError::Unknown)
    );
    app.stop.send_replace(true);
    manager.await.unwrap();
    assert!(!control.exists());
    app.terminals.wait_for_exit().await;
    fixture.abort();
    web.abort();
    local.abort();
}

#[tokio::test]
async fn machine_changes_need_an_admin_mark_and_an_origin() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let local = fake_local(&app.local.0).await;
    let router = tailscale_test_router(app.clone());
    let id = "11111111111111111111111111111111";
    let call = |method: &'static str, path: String, cookie: Option<String>, origin: bool| {
        let router = router.clone();
        async move {
            let mut request = req(method, &path, GUEST).header("content-type", "application/json");
            if origin {
                request = request.header("origin", ORIGIN);
            }
            if let Some(cookie) = cookie {
                request = request.header("cookie", cookie);
            }
            router
                .oneshot(request.body(Body::from(r#"{"confirmed":true}"#)).unwrap())
                .await
                .unwrap()
                .status()
        }
    };
    let (token, device) = {
        let mut auth = app.auth.lock().unwrap();
        let code = auth.issue(Instant::now());
        let token = auth
            .pair(
                "100.64.0.2".parse().unwrap(),
                crate::host::NodeIdentity {
                    stable_id: "guest".into(),
                    user: 2,
                },
                &code,
                "test",
                Instant::now(),
            )
            .unwrap();
        let device = auth.devices()[0].id.clone();
        (token, device)
    };
    let cookie = Some(format!("{COOKIE_NAME}={token}"));
    let path = format!("/api/machines/{id}/share");
    assert_eq!(
        call("POST", path.clone(), cookie.clone(), true).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call("DELETE", path.clone(), cookie.clone(), true).await,
        StatusCode::FORBIDDEN
    );
    app.auth.lock().unwrap().set_admin(&device, true).unwrap();
    assert_eq!(
        call("POST", path.clone(), cookie.clone(), false).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call("POST", path.clone(), cookie.clone(), true).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            "POST",
            "/api/machines/refresh".into(),
            cookie.clone(),
            false
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call("POST", "/api/machines/refresh".into(), cookie, true).await,
        StatusCode::OK
    );
    let owner = req("DELETE", &path, OWNER)
        .header("origin", ORIGIN)
        .body(body())
        .unwrap();
    assert_eq!(
        router.clone().oneshot(owner).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let owner_cookie = {
        let mut auth = app.auth.lock().unwrap();
        let code = auth.issue(Instant::now());
        let token = auth
            .pair(
                OWNER.parse().unwrap(),
                crate::host::NodeIdentity {
                    stable_id: "owner".into(),
                    user: 1,
                },
                &code,
                "owner fixture",
                Instant::now(),
            )
            .unwrap();
        let id = auth
            .devices()
            .into_iter()
            .find(|entry| entry.id != device)
            .unwrap()
            .id;
        auth.set_admin(&id, true).unwrap();
        format!("{COOKIE_NAME}={token}")
    };
    let owner_list = req("GET", "/api/machines", OWNER)
        .header("cookie", &owner_cookie)
        .body(body())
        .unwrap();
    let response = router.clone().oneshot(owner_list).await.unwrap();
    let json: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(json["canManage"], true);
    let cross_site = req("POST", "/api/machines/refresh", OWNER)
        .body(body())
        .unwrap();
    assert_eq!(
        router.clone().oneshot(cross_site).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    local.abort();
}

#[tokio::test]
async fn owner_policy_gates_http_and_closes_only_automatic_upgrades() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_tungstenite::tungstenite::Error::Http;

    let dir = tempfile::tempdir().unwrap();
    let app = default_app(dir.path(), dir.path().join("no-herdr.sock"));
    let router = tailscale_test_router(app.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, router.clone()).into_future());
    let http = |method, endpoint, cookie| {
        router.clone().oneshot(
            req(method, endpoint, OWNER)
                .header("origin", ORIGIN)
                .header("cookie", cookie)
                .header("tailscale-user-login", "owner@example.invalid")
                .body(body())
                .unwrap(),
        )
    };
    let ws = |path, cookie| {
        let mut request = ws_request_path(addr, ORIGIN, path);
        request
            .headers_mut()
            .insert("cookie", HeaderValue::from_str(cookie).unwrap());
        tokio_tungstenite::connect_async(request)
    };
    let paths = [
        ("GET", "/api/session", StatusCode::OK),
        ("GET", "/api/keybindings?hostId=local", StatusCode::OK),
        (
            "POST",
            "/api/pane/image?hostId=local&terminalId=test",
            StatusCode::CONFLICT,
        ),
    ];
    // The LocalAPI socket does not exist yet: an unpaired request needs no lookup.
    for (method, path, _) in paths {
        assert_eq!(
            http(method, path, "").await.unwrap().status(),
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    for path in ["/api/ws", "/api/graphics"] {
        assert!(
            matches!(ws(path, "").await, Err(Http(response)) if response.status() == StatusCode::UNAUTHORIZED)
        );
    }
    let status_reads = Arc::new(AtomicUsize::new(0));
    let reads = status_reads.clone();
    let local = fake_local_with_status(&app.local.0, move || {
        reads.fetch_add(1, Ordering::Relaxed);
        Json(
            json!({"BackendState":"Running", "Self":{"ID":"self","TailscaleIPs":["100.64.0.6"],"UserID":1,"DNSName":"pc.tail.ts.net."}}),
        )
    });
    let code = app.auth.lock().unwrap().issue(Instant::now());
    let pair = router
        .clone()
        .oneshot(
            req("POST", "/api/devices/pair", OWNER)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(json!({"code":code}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pair.status(), StatusCode::NO_CONTENT);
    let cookie = pair.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    for (method, path, expected) in paths {
        assert_eq!(
            http(method, path, cookie).await.unwrap().status(),
            expected,
            "{path}"
        );
    }
    assert_eq!(
        http("GET", "/api/devices", cookie).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let id = app.auth.lock().unwrap().devices()[0].id.clone();
    let control = async |action: &str| {
        let response = crate::machine_cli::control(&app, &format!("{action}\n"))
            .await
            .unwrap();
        serde_json::from_str::<Value>(&response).unwrap()
    };
    assert_eq!(control("owner-auth-status").await["result"], false);
    assert_eq!(
        control(&format!("devices-promote {id}")).await["result"],
        true
    );
    assert_eq!(
        http("GET", "/api/devices", cookie).await.unwrap().status(),
        StatusCode::OK
    );
    let (mut paired, _) = ws("/api/ws", cookie).await.unwrap();
    let (mut paired_graphics, _) = ws("/api/graphics", cookie).await.unwrap();
    assert_eq!(status_reads.load(Ordering::Relaxed), 0);

    assert_eq!(control("owner-auth-enable").await["result"], true);
    for (method, path, expected) in paths {
        assert_eq!(
            http(method, path, "").await.unwrap().status(),
            expected,
            "{path}"
        );
    }
    assert!(status_reads.load(Ordering::Relaxed) > 0);
    let (mut auto, _) = ws("/api/ws", "").await.unwrap();
    let (mut auto_graphics, _) = ws("/api/graphics", "").await.unwrap();
    assert_eq!(control("owner-auth-disable").await["result"], false);
    // A rapid re-enable must not make an already-issued automatic grant active again.
    assert_eq!(control("owner-auth-enable").await["result"], true);
    for socket in [&mut auto, &mut auto_graphics] {
        assert_eq!(
            read(socket).await,
            json!({"type":"error","code":"unauthenticated"})
        );
        let message = timeout(Duration::from_secs(1), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            matches!(message, WsMessage::Close(Some(frame)) if u16::from(frame.code) == 1008 && frame.reason == "unauthenticated")
        );
    }
    assert_eq!(control("owner-auth-disable").await["result"], false);
    for socket in [&mut paired, &mut paired_graphics] {
        assert!(timeout(Duration::from_millis(100), socket.next())
            .await
            .is_err());
    }
    let revoke_path = format!("/api/devices/{id}");
    let revoke = http("DELETE", &revoke_path, cookie).await.unwrap();
    assert_eq!(revoke.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        http("GET", "/api/devices", cookie).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    web.abort();
    local.abort();
}

#[tokio::test]
async fn device_management_requires_a_paired_admin_with_either_owner_policy() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), BUILD_META).unwrap();
    let app = default_app(dir.path(), dir.path().join("no-herdr.sock"));
    let router = tailscale_test_router(app.clone());
    let local = fake_local(&app.local.0).await;
    let http = |method, endpoint, cookie| {
        router.clone().oneshot(
            req(method, endpoint, OWNER)
                .header("origin", ORIGIN)
                .header("cookie", cookie)
                .body(body())
                .unwrap(),
        )
    };
    let code = app.auth.lock().unwrap().issue(Instant::now());
    let pair = router
        .clone()
        .oneshot(
            req("POST", "/api/devices/pair", OWNER)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(json!({"code":code}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pair.status(), StatusCode::NO_CONTENT);
    let cookie = pair.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let id = app.auth.lock().unwrap().devices()[0].id.clone();
    let control = async |action: &str| {
        let response = crate::machine_cli::control(&app, &format!("{action}\n"))
            .await
            .unwrap();
        serde_json::from_str::<Value>(&response).unwrap()
    };
    let check_management = async |enabled, token, role: Option<&str>, admin, status| {
        let response = http("GET", "/api/session", token).await.unwrap();
        if let Some(role) = role {
            assert_eq!(response.status(), StatusCode::OK);
            let session = serde_json::from_slice::<Value>(
                &to_bytes(response.into_body(), 4096).await.unwrap(),
            )
            .unwrap();
            assert_eq!(session["role"], role);
            assert!(session.get("buildId").is_none());
            assert_eq!(session["ownerAutoAuth"], enabled);
            assert_eq!(session["canManageDevices"], admin);
            assert!(session["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!("attach-focus")));
        } else {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        assert_eq!(
            http("GET", "/api/devices", token).await.unwrap().status(),
            status
        );
        // A missing target distinguishes access denial from authorized lookup.
        let expected = if admin { StatusCode::NOT_FOUND } else { status };
        assert_eq!(
            http("DELETE", "/api/devices/anything", token)
                .await
                .unwrap()
                .status(),
            expected
        );
    };
    for enabled in [false, true] {
        assert_eq!(
            control(if enabled {
                "owner-auth-enable"
            } else {
                "owner-auth-disable"
            })
            .await["result"],
            enabled
        );
        let role = Some(if enabled { "owner" } else { "device" });
        check_management(
            enabled,
            "",
            enabled.then_some("owner"),
            false,
            if enabled {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::UNAUTHORIZED
            },
        )
        .await;
        check_management(enabled, cookie, role, false, StatusCode::FORBIDDEN).await;
        assert_eq!(
            control(&format!("devices-promote {id}")).await["result"],
            true
        );
        check_management(enabled, cookie, role, true, StatusCode::OK).await;
        assert_eq!(
            control(&format!("devices-demote {id}")).await["result"],
            true
        );
    }
    local.abort();
}

#[tokio::test]
async fn cli_machine_listings_ask_the_loop_for_a_stale_idle_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let catalog = dir.path().join("catalog");
    std::fs::write(
        &catalog,
        format!("#!/bin/sh\necho x >> {}\necho '[]'\n", calls.display()),
    )
    .unwrap();
    std::fs::set_permissions(&catalog, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut app = app(dir.path(), dir.path().join("herdr.sock"));
    Arc::get_mut(&mut app).unwrap().sharing = Arc::new(Sharing::new(
        crate::machines::Policy::default(),
        catalog.into_os_string(),
        "ssh".into(),
        dir.path().to_owned(),
    ));
    let reads = || std::fs::read_to_string(&calls).map_or(0, |text| text.lines().count());
    let (stop, stopped) = watch::channel(false);
    let manager = tokio::spawn({
        let app = app.clone();
        async move { app.machines.run(app.sharing.clone(), stopped).await }
    });
    timeout(Duration::from_secs(2), async {
        while reads() < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    for (index, action) in ["machines-list\n", "machines-catalog\n"]
        .into_iter()
        .enumerate()
    {
        // A catalog read a moment ago is reused; an old one is read again first.
        let before = reads();
        let reply = crate::machine_cli::control(&app, action).await.unwrap();
        assert!(serde_json::from_str::<Value>(&reply).unwrap()["result"].is_array());
        assert_eq!(reads(), before);
        app.machines.age_catalog(Duration::from_secs(30));
        crate::machine_cli::control(&app, action).await.unwrap();
        assert_eq!(reads(), before + 1, "{index}");
    }
    stop.send_replace(true);
    manager.await.unwrap();
}

#[tokio::test]
async fn owner_policy_storage_failure_still_revokes_active_grants() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("herdr.sock"));
    let grant = Access::Owner(app.owner_auth.generation().unwrap());
    let original = dir.path().join("owner-auth.json");
    let prior = dir.path().join("prior.json");
    std::fs::rename(&original, &prior).unwrap();
    std::fs::create_dir(&original).unwrap();
    let waiter = tokio::spawn({
        let app = app.clone();
        let grant = grant.clone();
        async move { app.unauthorized(&grant).await }
    });
    let control = async |action| {
        let reply = crate::machine_cli::control(&app, action).await.unwrap();
        serde_json::from_str::<Value>(&reply).unwrap()
    };
    let error = control("owner-auth-disable\n").await;
    assert_eq!(error["error"]["code"], "owner_auth_storage_unavailable");
    assert!(error["error"]["help"]
        .as_str()
        .unwrap()
        .contains("disabled in the running gateway"));
    timeout(Duration::from_secs(1), waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(!app.active(&grant));
    assert_eq!(control("owner-auth-status\n").await["result"], false);
    assert_eq!(
        control("owner-auth-enable\n").await["error"]["code"],
        "owner_auth_storage_unavailable"
    );
    assert_eq!(control("owner-auth-status\n").await["result"], false);
    std::fs::remove_dir(&original).unwrap();
    std::fs::rename(prior, original).unwrap();
    assert!(OwnerAuth::load(dir.path()).enabled());
    assert_eq!(control("owner-auth-disable\n").await["result"], false);
    assert!(!OwnerAuth::load(dir.path()).enabled());
}

#[tokio::test]
async fn owner_push_subscriptions_are_discarded_without_affecting_paired_devices() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), dir.path().join("herdr.sock"));
    let subscription = |name: &str| -> crate::push::Subscription {
        let key = p256::SecretKey::random(&mut rand::rngs::OsRng).public_key();
        serde_json::from_value(json!({
            "endpoint": format!("https://fcm.googleapis.com/fcm/send/{name}"),
            "keys": {"p256dh": URL_SAFE_NO_PAD.encode(key.to_encoded_point(false).as_bytes()), "auth": URL_SAFE_NO_PAD.encode([0; 16])}
        })).unwrap()
    };
    let owner = "owner:1:test";
    let paired = "paired-test-id";
    let register = || {
        app.push
            .register(owner, subscription("owner"), || true)
            .unwrap()
    };
    let stored = || -> Vec<String> {
        let bytes = std::fs::read(dir.path().join("push-subscriptions.json")).unwrap();
        serde_json::from_slice::<Vec<Value>>(&bytes)
            .unwrap()
            .into_iter()
            .map(|row| row["device_id"].as_str().unwrap().to_owned())
            .collect()
    };
    app.push
        .register(paired, subscription("paired"), || true)
        .unwrap();
    register();
    assert!(app.push_device_active(owner));
    assert_eq!(stored(), [paired, owner]);
    app.set_owner_auth(false).await.unwrap();
    assert!(!app.push_device_active(owner));
    assert_eq!(stored(), [paired]);
    // A legacy entry left on disk while disabled must be removed before re-enabling.
    register();
    app.set_owner_auth(true).await.unwrap();
    assert_eq!(stored(), [paired]);
    register();
    Push::load_for_gateway(dir.path(), false).unwrap();
    assert_eq!(stored(), [paired]);
}

mod signed_app {
    use super::*;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use p256::{
        ecdsa::{signature::Signer, Signature, SigningKey},
        pkcs8::DecodePrivateKey,
    };
    use sha2::{Digest, Sha256};

    struct Client {
        key: SigningKey,
        spki: String,
        keyid: String,
        token: Option<String>,
        origin: String,
        authority: Option<String>,
    }

    impl Client {
        fn new() -> Self {
            let fixture: Value =
                serde_json::from_str(include_str!("../../tests/fixtures/app-auth-vectors.json"))
                    .unwrap();
            let der = STANDARD
                .decode(fixture["private_key_pkcs8_base64"].as_str().unwrap())
                .unwrap();
            Self {
                key: SigningKey::from_pkcs8_der(&der).unwrap(),
                spki: fixture["public_key_spki_base64url"]
                    .as_str()
                    .unwrap()
                    .into(),
                keyid: fixture["keyid"].as_str().unwrap().into(),
                token: None,
                origin: ORIGIN.into(),
                authority: None,
            }
        }
        fn at(&mut self, endpoint: &crate::lan::Endpoint) {
            self.origin = endpoint.origin();
            self.authority = Some(endpoint.authority());
        }
        fn headers(
            &self,
            method: &str,
            target: &str,
            payload: &[u8],
            nonce: &str,
            tag: &str,
            created_delta: i64,
        ) -> HeaderMap {
            self.headers_for(method, target, payload, nonce, (tag, None), created_delta)
        }

        fn headers_for(
            &self,
            method: &str,
            target: &str,
            payload: &[u8],
            nonce: &str,
            (tag, image_token): (&str, Option<&str>),
            created_delta: i64,
        ) -> HeaderMap {
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            let query = format!("?{query}");
            let host = "a".repeat(32);
            let digest = format!("sha-256=:{}:", STANDARD.encode(Sha256::digest(payload)));
            let authorization = self.token.as_ref().map(|t| format!("Beardr {t}"));
            let mut headers = HeaderMap::new();
            let mut base = String::new();
            let mut components = Vec::new();
            for (name, value) in [
                ("@method", Some(method)),
                ("@path", Some(path)),
                ("@query", Some(query.as_str())),
                ("beardr-origin", Some(self.origin.as_str())),
                ("beardr-host-id", Some(&host)),
                ("content-digest", Some(&digest)),
                ("authorization", authorization.as_deref()),
                (
                    "content-type",
                    image_token
                        .map(|_| "application/octet-stream")
                        .or_else(|| (!payload.is_empty()).then_some("application/json")),
                ),
                ("x-beardr-image-token", image_token),
            ] {
                if let Some(value) = value {
                    components.push(format!("\"{name}\""));
                    base.push_str(&format!("\"{name}\": {value}\n"));
                    if !name.starts_with('@') {
                        headers.insert(name, value.parse().unwrap());
                    }
                }
            }
            let created = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                .checked_add_signed(created_delta)
                .unwrap();
            let params = format!(
                "({});created={created};nonce=\"{nonce}\";keyid=\"{}\";alg=\"ecdsa-p256-sha256\";tag=\"beardr-app-{tag}-v1\"",
                components.join(" "),
                self.keyid
            );
            base.push_str(&format!("\"@signature-params\": {params}"));
            let signature: Signature = self.key.sign(base.as_bytes());
            headers.insert(
                "signature-input",
                format!("beardr={params}").parse().unwrap(),
            );
            headers.insert(
                "signature",
                format!("beardr=:{}:", STANDARD.encode(signature.to_bytes()))
                    .parse()
                    .unwrap(),
            );
            headers
        }
        fn request(
            &self,
            method: &str,
            path: &str,
            payload: &[u8],
            nonce: &str,
            tag: &str,
        ) -> Request<Body> {
            let builder = if let Some(authority) = &self.authority {
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::HOST, authority)
            } else {
                req(method, path, OWNER)
            };
            let mut request = builder.body(Body::from(payload.to_vec())).unwrap();
            request
                .headers_mut()
                .extend(self.headers(method, path, payload, nonce, tag, 0));
            request
        }
        fn challenge(&self, index: u8) -> Request<Body> {
            let payload = if self.token.is_some() {
                json!({"purpose":"request"})
            } else {
                json!({"purpose":"pair","public_key":self.spki})
            };
            self.request(
                "POST",
                "/api/app/v1/challenge",
                &serde_json::to_vec(&payload).unwrap(),
                &URL_SAFE_NO_PAD.encode([index; 16]),
                "challenge",
            )
        }
    }

    async fn json(response: Response, status: StatusCode) -> Value {
        let actual = response.status();
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        assert_eq!(actual, status, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).unwrap()
    }

    async fn nonce(router: &Router, client: &Client, index: u8) -> String {
        json(
            router
                .clone()
                .oneshot(client.challenge(index))
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await["nonce"]
            .as_str()
            .unwrap()
            .into()
    }

    fn lan_router(app: Arc<App>, endpoint: &crate::lan::Endpoint) -> Router {
        router(app)
            .layer(Extension(crate::lan::Peer {
                listener: endpoint.clone(),
                ip: "192.168.0.7".parse().unwrap(),
            }))
            .layer(Extension(ConnectInfo(Ingress::Lan)))
    }

    async fn lan_http(
        http: &mut hyper::client::conn::http1::SendRequest<Body>,
        request: Request<Body>,
    ) -> Response {
        http.send_request(request).await.unwrap().map(Body::new)
    }

    #[tokio::test]
    async fn lan_app_pins_tls_pairs_attaches_and_closes_on_network_change() {
        use crate::lan::{self, tests as lan_test};
        use hyper_util::rt::TokioIo;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("herdr.sock");
        let mut app = app(dir.path(), sock.clone());
        std::fs::write(dir.path().join("index.html"), "beardr fixture").unwrap();
        let attach = dir.path().join("attach");
        std::fs::write(
            &attach,
            "#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\nexec cat\n",
        )
        .unwrap();
        std::fs::set_permissions(&attach, std::fs::Permissions::from_mode(0o700)).unwrap();
        Arc::get_mut(&mut app).unwrap().herdr.binary = attach.into();
        let fake = UnixListener::bind(sock).unwrap();
        let cwd = dir.path().join("pane cwd");
        std::fs::create_dir(&cwd).unwrap();
        let rpc_cwd = cwd.clone();
        let (sent, pasted) = tokio::sync::oneshot::channel();
        let (focused, view_focused) = tokio::sync::oneshot::channel();
        let api = tokio::spawn(async move {
            rpc_reply(
                rpc_expect(&fake, "pane.list", json!({})).await,
                pane_list("p1", "w1"),
            )
            .await;
            expect_focused_view(&fake).await;
            focused.send(()).unwrap();
            rpc_reply(
                rpc_expect(&fake, "pane.list", json!({})).await,
                pane_list("p1", "w1"),
            )
            .await;
            for _ in 0..2 {
                let mut result = pane_get_result(0);
                result["result"]["pane"]["foreground_cwd"] = json!(rpc_cwd);
                rpc_reply(
                    rpc_expect(&fake, "pane.get", json!({"pane_id":"p1"})).await,
                    result,
                )
                .await;
            }
            let (mut conn, _) = fake.accept().await.unwrap();
            let mut line = String::new();
            use tokio::io::{AsyncBufReadExt, BufReader};
            BufReader::new(&mut conn)
                .read_line(&mut line)
                .await
                .unwrap();
            let message: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(message["method"], "pane.send_text");
            sent.send(message["params"]["text"].as_str().unwrap().to_owned())
                .unwrap();
            rpc_reply(conn, json!({"result":{}})).await;
        });
        let (endpoint, mut network) = lan_test::fixture(&app).await;
        for _ in 0..2 {
            assert_eq!(
                timeout(Duration::from_secs(2), network.snapshots.recv())
                    .await
                    .unwrap(),
                Some(1)
            );
        }
        network.events.send(lan_test::Event::Notification).unwrap();
        assert_eq!(
            timeout(Duration::from_secs(2), network.snapshots.recv())
                .await
                .unwrap(),
            Some(1)
        );
        let mut wrong = endpoint.clone();
        wrong.spki = "00".repeat(32);
        assert!(lan_test::connect(&wrong).await.is_err());
        let tls = lan_test::connect(&endpoint).await.unwrap();
        assert_eq!(
            tls.get_ref().1.protocol_version(),
            Some(rustls::ProtocolVersion::TLSv1_3)
        );
        let (mut http, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        let conn = tokio::spawn(conn);
        let command = |verb| format!("lan-{verb} {} {}\n", endpoint.origin(), endpoint.spki);
        let secret = lan::control(&app, &command("qr")).await.unwrap();
        let mut client = Client::new();
        client.at(&endpoint);
        let pair_nonce = json(
            lan_http(&mut http, client.challenge(170)).await,
            StatusCode::OK,
        )
        .await;
        let payload =
            serde_json::to_vec(&json!({"secret":secret,"public_key":client.spki})).unwrap();
        let request = client.request(
            "POST",
            "/api/app/v1/pair",
            &payload,
            pair_nonce["nonce"].as_str().unwrap(),
            "pair",
        );
        let paired = json(lan_http(&mut http, request).await, StatusCode::CREATED).await;
        client.token = Some(paired["token"].as_str().unwrap().into());
        let get_nonce = |index| client.challenge(index);
        let build_nonce = json(lan_http(&mut http, get_nonce(171)).await, StatusCode::OK).await;
        let build = client.request(
            "GET",
            "/api/build",
            b"",
            build_nonce["nonce"].as_str().unwrap(),
            "http",
        );
        assert_eq!(lan_http(&mut http, build).await.status(), StatusCode::OK);
        let pending: Vec<_> = (0..crate::proxy::MAX_PENDING_UPGRADES)
            .map(|_| app.lan_app_admission.upgrades.try_acquire().unwrap())
            .collect();
        let offer = json(lan_http(&mut http, get_nonce(176)).await, StatusCode::OK).await;
        let mut blocked = format!("wss://{}/api/ws", endpoint.authority())
            .into_client_request()
            .unwrap();
        blocked.headers_mut().extend(client.headers(
            "GET",
            "/api/ws",
            b"",
            offer["nonce"].as_str().unwrap(),
            "ws",
            0,
        ));
        let result =
            tokio_tungstenite::client_async(blocked, lan_test::connect(&endpoint).await.unwrap())
                .await;
        assert!(
            matches!(result, Err(tokio_tungstenite::tungstenite::Error::Http(ref response)) if response.status() == StatusCode::TOO_MANY_REQUESTS)
        );
        drop(pending);
        let mut sockets = Vec::new();
        for (index, path) in [(172, "/api/ws"), (173, "/api/graphics")] {
            let nonce = json(lan_http(&mut http, get_nonce(index)).await, StatusCode::OK).await;
            let mut request = format!("wss://{}{}", endpoint.authority(), path)
                .into_client_request()
                .unwrap();
            request.headers_mut().extend(client.headers(
                "GET",
                path,
                b"",
                nonce["nonce"].as_str().unwrap(),
                "ws",
                0,
            ));
            let (ws, _) = tokio_tungstenite::client_async(
                request,
                lan_test::connect(&endpoint).await.unwrap(),
            )
            .await
            .unwrap();
            sockets.push(ws);
        }
        let terminal = &mut sockets[0];
        write(
            terminal,
            json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24}),
        )
        .await;
        let image_token = loop {
            let msg = read(terminal).await;
            match msg["type"].as_str() {
                Some("input-ready") => break msg["imageToken"].as_str().unwrap().to_owned(),
                Some("snapshot" | "pty-data") => {
                    write(terminal, json!({"type":"pty-ack","offset":msg["offset"]})).await
                }
                _ => panic!("unexpected message: {msg}"),
            }
        };
        view_focused.await.unwrap();
        let target = "/api/pane/image?hostId=local&terminalId=t1";
        let gif = b"GIF89a fixture";
        for (index, body, status) in [
            (174, &b"GIF89a altered"[..], StatusCode::BAD_REQUEST),
            (175, &gif[..], StatusCode::OK),
        ] {
            let nonce = json(lan_http(&mut http, get_nonce(index)).await, StatusCode::OK).await;
            let mut req = Request::post(target)
                .header(header::HOST, endpoint.authority())
                .body(Body::from(body))
                .unwrap();
            req.headers_mut().extend(client.headers_for(
                "POST",
                target,
                gif,
                nonce["nonce"].as_str().unwrap(),
                ("http", Some(&image_token)),
                0,
            ));
            let response = lan_http(&mut http, req).await;
            let result = json(response, status).await;
            if status == StatusCode::OK {
                let path = result["path"].as_str().unwrap();
                assert!(Path::new(path).starts_with(&cwd));
                assert_eq!(std::fs::read(path).unwrap(), gif);
                assert_eq!(pasted.await.unwrap(), format!("@\"{path}\" "));
                break;
            }
            assert_eq!(result["error"]["code"], "app_body_digest_mismatch");
        }
        api.await.unwrap();
        network.index.store(2, std::sync::atomic::Ordering::Relaxed);
        network.events.send(lan_test::Event::Notification).unwrap();
        timeout(Duration::from_secs(2), conn)
            .await
            .unwrap()
            .unwrap()
            .ok();
        for mut socket in sockets {
            timeout(Duration::from_secs(2), async {
                while let Some(Ok(message)) = socket.next().await {
                    if message.is_close() {
                        break;
                    }
                }
            })
            .await
            .unwrap();
        }
        assert!(TcpStream::connect(endpoint.address).await.is_err());
        assert!(lan::control(&app, &command("code"))
            .await
            .unwrap()
            .contains("LAN is disabled"));
        let status: lan::Status =
            serde_json::from_str(&lan::control(&app, "lan-status\n").await.unwrap()).unwrap();
        assert!(matches!(
            status,
            lan::Status::Off(lan::OffReason::NetworkChanged)
        ));
        app.stop.send_replace(true);
        app.terminals.wait_for_exit().await;
    }

    #[tokio::test]
    async fn lan_terminates_websockets_on_disable_disconnect_monitor_failure_and_panic() {
        use crate::lan::{self, tests as lan_test};
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        let ctl = dir.path().join("ctl.sock");
        let listener = UnixListener::bind(&ctl).unwrap();
        let server = tokio::spawn(crate::control(
            listener,
            app.clone(),
            "running fixture".into(),
        ));
        for (step, trigger) in [
            None,
            Some(lan_test::Event::Failure),
            Some(lan_test::Event::Panic),
            Some(lan_test::Event::Disconnected),
        ]
        .into_iter()
        .enumerate()
        {
            let (endpoint, network) = lan_test::fixture(&app).await;
            let lan = lan_router(app.clone(), &endpoint);
            let secret = crate::ask_at(
                &ctl,
                &format!("lan-qr {} {}", endpoint.origin(), endpoint.spki),
            )
            .await
            .unwrap();
            let mut client = Client::new();
            client.at(&endpoint);
            let index = 10 + (step as u8) * 4;
            let offer = nonce(&lan, &client, index).await;
            let payload =
                serde_json::to_vec(&json!({"secret":secret,"public_key":client.spki})).unwrap();
            let request = client.request("POST", "/api/app/v1/pair", &payload, &offer, "pair");
            let registration = json(
                lan.clone().oneshot(request).await.unwrap(),
                StatusCode::CREATED,
            )
            .await;
            client.token = Some(registration["token"].as_str().unwrap().into());
            let mut sockets = Vec::new();
            for (offset, path) in [(1, "/api/ws"), (2, "/api/graphics")] {
                let offer = nonce(&lan, &client, index + offset).await;
                let mut request = format!("wss://{}{}", endpoint.authority(), path)
                    .into_client_request()
                    .unwrap();
                request
                    .headers_mut()
                    .extend(client.headers("GET", path, b"", &offer, "ws", 0));
                sockets.push(
                    tokio_tungstenite::client_async(
                        request,
                        lan_test::connect(&endpoint).await.unwrap(),
                    )
                    .await
                    .unwrap()
                    .0,
                );
            }
            if let Some(trigger) = trigger {
                // Begin a recheck burst, then observe a disconnect without changing the snapshot.
                if matches!(trigger, lan_test::Event::Disconnected) {
                    network.events.send(lan_test::Event::Notification).unwrap();
                }
                network.events.send(trigger).unwrap();
            } else {
                assert_eq!(crate::ask_at(&ctl, "lan-disable").await.unwrap(), "ok");
            }
            for mut socket in sockets {
                timeout(Duration::from_secs(2), async {
                    while let Some(Ok(message)) = socket.next().await {
                        if message.is_close() {
                            break;
                        }
                    }
                })
                .await
                .unwrap();
            }
            timeout(Duration::from_secs(2), async {
                loop {
                    if let lan::Status::Off(reason) = lan::status_at(&ctl).await.unwrap() {
                        assert!(match step {
                            0 => matches!(reason, lan::OffReason::Disabled),
                            1 => matches!(reason, lan::OffReason::NetworkUnknown),
                            2 => matches!(reason, lan::OffReason::ListenerFailed),
                            _ => matches!(reason, lan::OffReason::NetworkChanged),
                        });
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(TcpStream::connect(endpoint.address).await.is_err());
        }
        server.abort();
    }

    #[tokio::test]
    async fn lan_app_rejects_browser_headers_wrong_origin_and_other_ingresses() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        std::fs::write(dir.path().join("index.html"), "beardr fixture").unwrap();
        let a = crate::lan::Endpoint {
            address: "192.168.0.3:8443".parse().unwrap(),
            spki: "a1".repeat(32),
        };
        let b = crate::lan::Endpoint {
            address: "192.168.0.4:9443".parse().unwrap(),
            spki: a.spki.clone(),
        };
        let wrong_key = crate::lan::Endpoint {
            spki: "b2".repeat(32),
            ..b.clone()
        };
        let routes = lan_router(app.clone(), &a);
        let mut client = Client::new();
        client.at(&a);
        let code =
            app.auth
                .lock()
                .unwrap()
                .issue_for(PathKind::Lan, Instant::now(), Some(a.origin()));
        let send = |request| routes.clone().oneshot(request);
        for header in [
            "origin",
            "cookie",
            "x-forwarded-host",
            "x-forwarded-unknown",
            "forwarded",
            "tailscale-user-login",
            "tailscale-unknown",
            "host",
            "beardr-origin",
        ] {
            let mut request = client.challenge(90);
            request
                .headers_mut()
                .insert(header, HeaderValue::from_static("https://wrong.example"));
            assert!(
                send(request).await.unwrap().status().is_client_error(),
                "{header}"
            );
        }
        for path in [
            "/",
            "/api/session",
            "/api/build",
            "/api/devices/pair",
            "/api/ws",
            "/api/graphics",
            "/api/pane/image",
        ] {
            let request = Request::builder()
                .uri(path)
                .header("host", a.authority())
                .body(Body::empty())
                .unwrap();
            assert!(
                send(request).await.unwrap().status().is_client_error(),
                "{path}"
            );
        }
        let pair_nonce = nonce(&routes, &client, 90).await;
        let payload = serde_json::to_vec(&json!({"code":code,"public_key":client.spki})).unwrap();
        let response =
            send(client.request("POST", "/api/app/v1/pair", &payload, &pair_nonce, "pair"))
                .await
                .unwrap();
        client.token = Some(
            json(response, StatusCode::CREATED).await["token"]
                .as_str()
                .unwrap()
                .into(),
        );
        let pairing = &app.lan_app_admission.budgets.pairing;
        let pairing_load: Vec<_> = (1..=16)
            .map(|id| {
                pairing
                    .admit(
                        IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, id)),
                        Instant::now(),
                    )
                    .unwrap()
            })
            .collect();
        let mut another = Client::new();
        another.at(&a);
        assert_eq!(send(another.challenge(91)).await.unwrap().status(), 429);
        another.token = Some("04".repeat(32));
        assert_eq!(send(another.challenge(91)).await.unwrap().status(), 429);
        let stale = nonce(&routes, &client, 91).await;
        drop(pairing_load);
        client.at(&b);
        let moved = lan_router(app.clone(), &b);
        let build = |nonce: &str| client.request("GET", "/api/build", b"", nonce, "http");
        assert_eq!(
            moved.clone().oneshot(build(&stale)).await.unwrap().status(),
            401
        );
        assert_eq!(
            lan_router(app.clone(), &wrong_key)
                .oneshot(client.challenge(92))
                .await
                .unwrap()
                .status(),
            401
        );
        let fresh = nonce(&moved, &client, 93).await;
        assert_eq!(moved.oneshot(build(&fresh)).await.unwrap().status(), 200);
        client.origin = ORIGIN.into();
        client.authority = None;
        assert_eq!(
            proxy_test_router(app.clone())
                .oneshot(client.challenge(94))
                .await
                .unwrap()
                .status(),
            401
        );
        let proxy = proxy_test_router(app.clone());
        let (mut proxy_client, _) = pair_proxy(&app, &proxy, 95).await;
        proxy_client.at(&a);
        assert_eq!(
            send(proxy_client.challenge(96)).await.unwrap().status(),
            401
        );
    }

    async fn pair_by_code(app: &App, router: &Router, index: u8) -> (Client, String) {
        let mut client = Client::new();
        app.auth
            .lock()
            .unwrap()
            .issue_at(Instant::now(), Some("https://other.example.ts.net".into()));
        assert_eq!(
            json(
                router
                    .clone()
                    .oneshot(client.challenge(index))
                    .await
                    .unwrap(),
                StatusCode::FORBIDDEN
            )
            .await["error"]["code"],
            "pairing_not_open"
        );
        let code = app
            .auth
            .lock()
            .unwrap()
            .issue_at(Instant::now(), Some(ORIGIN.into()));
        let pair_nonce = nonce(router, &client, index + 1).await;
        let data = serde_json::to_vec(
            &json!({"code":code,"public_key":client.spki,"label":"App by code"}),
        )
        .unwrap();
        let request = client.request("POST", "/api/app/v1/pair", &data, &pair_nonce, "pair");
        let paired = json(
            router.clone().oneshot(request).await.unwrap(),
            StatusCode::CREATED,
        )
        .await;
        client.token = Some(paired["token"].as_str().unwrap().into());
        (client, paired["device_id"].as_str().unwrap().into())
    }

    async fn pair_proxy(app: &App, router: &Router, index: u8) -> (Client, String) {
        let mut client = Client::new();
        let code = app.auth.lock().unwrap().issue_for(
            PathKind::Proxy,
            Instant::now(),
            Some(ORIGIN.into()),
        );
        let pair_nonce = nonce(router, &client, index).await;
        let payload = serde_json::to_vec(&json!({"code":code,"public_key":client.spki})).unwrap();
        let request = client.request("POST", "/api/app/v1/pair", &payload, &pair_nonce, "pair");
        let paired = json(
            router.clone().oneshot(request).await.unwrap(),
            StatusCode::CREATED,
        )
        .await;
        client.token = Some(paired["token"].as_str().unwrap().into());
        (client, paired["device_id"].as_str().unwrap().into())
    }

    async fn read_with_preferences(
        router: &Router,
        client: &Client,
        path: &str,
        index: u8,
        preferences: &[&str],
    ) -> Response {
        let nonce = nonce(router, client, index).await;
        let mut request = client.request("GET", path, b"", &nonce, "http");
        for value in preferences {
            request
                .headers_mut()
                .append("prefer", value.parse().unwrap());
        }
        router.clone().oneshot(request).await.unwrap()
    }

    #[tokio::test]
    async fn signed_session_reports_the_current_build_only_on_request() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("no-herdr.sock"));
        let router = proxy_test_router(app.clone());
        let (client, id) = pair_proxy(&app, &router, 1).await;
        let hint = ["include-build-id"];
        let index = dir.path().join("index.html");
        for (html, n) in [(b"initial build".as_slice(), 2), (b"new build", 4)] {
            std::fs::write(&index, html).unwrap();
            let response = read_with_preferences(&router, &client, "/api/session", n, &hint).await;
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let session = json(response, StatusCode::OK).await;
            let build = json(
                read_with_preferences(&router, &client, "/api/build", n + 1, &[]).await,
                StatusCode::OK,
            )
            .await;
            assert_eq!(session["role"], "app_device");
            assert_eq!(session["deviceId"], id);
            assert_eq!(session["buildId"], build_id(html));
            assert_eq!(session["buildId"], build["id"]);
        }
        std::fs::remove_file(&index).unwrap();
        for (is_directory, n) in [(false, 6), (true, 8)] {
            if is_directory {
                std::fs::create_dir(&index).unwrap();
            }
            let session = json(
                read_with_preferences(&router, &client, "/api/session", n, &hint).await,
                StatusCode::OK,
            )
            .await;
            assert!(session.get("buildId").is_none());
            assert_eq!(
                json(
                    read_with_preferences(&router, &client, "/api/build", n + 1, &[]).await,
                    StatusCode::NOT_FOUND
                )
                .await["error"]["code"],
                "build_unavailable"
            );
        }
    }

    #[tokio::test]
    async fn signed_session_needs_an_unambiguous_build_hint_and_valid_authentication() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("no-herdr.sock"));
        let router = proxy_test_router(app.clone());
        let (client, id) = pair_proxy(&app, &router, 1).await;
        std::fs::write(dir.path().join("index.html"), "build fixture").unwrap();
        for (n, preferences) in [
            (2, [].as_slice()),
            (3, ["return=minimal"].as_slice()),
            (4, ["include-build-id, return=minimal"].as_slice()),
            (5, ["include-build-id", "include-build-id"].as_slice()),
        ] {
            let session = json(
                read_with_preferences(&router, &client, "/api/session", n, preferences).await,
                StatusCode::OK,
            )
            .await;
            assert_eq!(session["role"], "app_device");
            assert_eq!(session["deviceId"], id);
            assert!(session.get("buildId").is_none());
        }
        let unused_nonce = URL_SAFE_NO_PAD.encode([0; 24]);
        let mut unverified = client.request("GET", "/api/session", b"", &unused_nonce, "http");
        unverified
            .headers_mut()
            .insert("prefer", HeaderValue::from_static("include-build-id"));
        assert_eq!(
            router.clone().oneshot(unverified).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn signed_close_checks_exact_body_and_confirmed_membership_without_attach() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("herdr.sock");
        let app = app(dir.path(), socket.clone());
        let router = proxy_test_router(app.clone());
        let (client, _) = pair_proxy(&app, &router, 20).await;
        let listener = UnixListener::bind(&socket).unwrap();
        let rpc = tokio::spawn(async move {
            let snapshot = rpc_expect(&listener, "session.snapshot", json!({})).await;
            let mut reply = close_snapshot("t1");
            reply["result"]["snapshot"]["panes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"pane_id":"w1:p2","terminal_id":"t2","tab_id":"w1:t1"}));
            rpc_reply(snapshot, reply).await;
            let snapshot = rpc_expect(&listener, "session.snapshot", json!({})).await;
            rpc_reply(snapshot, close_snapshot("t1")).await;
            let close = rpc_expect(&listener, "tab.close", json!({"tab_id":"w1:t1"})).await;
            rpc_reply(close, json!({"result":{}})).await;
        });
        let payload = br#"{"kind":"tab","hostId":"local","tabId":"w1:t1","terminalIds":["t1"]}"#;
        let send = |nonce: &str| client.request("POST", "/api/close", payload, nonce, "http");
        let challenge = nonce(&router, &client, 26).await;
        let mut tampered = send(&challenge);
        *tampered.body_mut() = Body::from("{}");
        let response = router.clone().oneshot(tampered).await.unwrap();
        assert!(response.status().is_client_error());
        let challenge = nonce(&router, &client, 27).await;
        let response = router.clone().oneshot(send(&challenge)).await.unwrap();
        assert_eq!(
            json(response, StatusCode::CONFLICT).await["error"]["code"],
            "close_target_changed"
        );
        let challenge = nonce(&router, &client, 28).await;
        assert_eq!(
            router.oneshot(send(&challenge)).await.unwrap().status(),
            204
        );
        rpc.await.unwrap();
    }

    #[tokio::test]
    async fn signed_herdr_command_and_keys_are_bound_to_their_route_and_query() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("herdr.sock");
        let app = app(dir.path(), socket.clone());
        let router = proxy_test_router(app.clone());
        let (client, _) = pair_proxy(&app, &router, 60).await;
        let listener = UnixListener::bind(&socket).unwrap();
        let rpc = tokio::spawn(async move {
            rpc_reply(
                rpc_expect(&listener, "session.snapshot", json!({})).await,
                command_snapshot(),
            )
            .await;
            let split = rpc_expect(
                &listener,
                "pane.split",
                json!({"target_pane_id":"w1:p2","direction":"down","focus":false}),
            )
            .await;
            rpc_reply(
                split,
                json!({"result":{"pane":{"pane_id":"w1:p7","terminal_id":"t7","tab_id":"w1:t1","workspace_id":"w1"}}}),
            )
            .await;
        });
        let payload = serde_json::to_vec(&command_body(
            "split",
            json!({"paneId":"w1:p2","terminalId":"t2"}),
            json!({"direction":"down"}),
        ))
        .unwrap();
        let command =
            |nonce: &str| client.request("POST", "/api/herdr/command", &payload, nonce, "http");
        // A body changed after signing is refused before any herdr call.
        let mut tampered = command(&nonce(&router, &client, 61).await);
        *tampered.body_mut() =
            Body::from(serde_json::to_vec(&command_body("new-tab", json!({}), json!({}))).unwrap());
        assert!(router
            .clone()
            .oneshot(tampered)
            .await
            .unwrap()
            .status()
            .is_client_error());
        // A query on the signed command path is not part of the profile.
        let query = client.request(
            "POST",
            "/api/herdr/command?hostId=local",
            &payload,
            &nonce(&router, &client, 62).await,
            "http",
        );
        assert!(router
            .clone()
            .oneshot(query)
            .await
            .unwrap()
            .status()
            .is_client_error());
        let response = router
            .clone()
            .oneshot(command(&nonce(&router, &client, 63).await))
            .await
            .unwrap();
        assert_eq!(
            json(response, StatusCode::OK).await,
            reached("w1:p7", "t7", "w1:t1", "w1")
        );
        rpc.await.unwrap();

        let keys = |target: &str, index: u8| {
            let router = router.clone();
            let client = &client;
            let target = target.to_owned();
            async move {
                let nonce = nonce(&router, client, index).await;
                router
                    .oneshot(client.request("GET", &target, b"", &nonce, "http"))
                    .await
                    .unwrap()
            }
        };
        let answer = json(
            keys("/api/herdr/keys?hostId=local", 64).await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(answer["source"], "defaults");
        assert_eq!(answer["prefix"], json!({"mods":["ctrl"],"key":"b"}));
        for (target, index) in [
            ("/api/herdr/keys", 65),
            ("/api/herdr/keys?hostId=local&path=x", 66),
            ("/api/herdr/keys?hostId=local&hostId=local", 67),
            ("/api/herdr/keys?path=x", 68),
        ] {
            assert!(
                keys(target, index).await.status().is_client_error(),
                "{target}"
            );
        }
    }

    #[tokio::test]
    async fn signed_catalog_is_a_query_free_read() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        let router = proxy_test_router(app.clone());
        let (client, _) = pair_proxy(&app, &router, 70).await;
        let read = |target: &str, index: u8| {
            let router = router.clone();
            let client = &client;
            let target = target.to_owned();
            async move {
                let nonce = nonce(&router, client, index).await;
                router
                    .oneshot(client.request("GET", &target, b"", &nonce, "http"))
                    .await
                    .unwrap()
            }
        };
        let response = read("/api/catalog", 71).await;
        // Success on a signed read hands out the next nonce, as for the other reads.
        assert!(response.headers().contains_key("beardr-next-nonce"));
        let catalog = json(response, StatusCode::OK).await;
        assert_eq!(catalog["panes"], json!([]));
        assert_eq!(catalog["hosts"][0]["id"], "local");
        assert_eq!(catalog["hosts"][0]["status"], "local_unavailable");
        for (target, index) in [("/api/catalog?hostId=local", 72), ("/api/catalog?x", 73)] {
            assert!(
                read(target, index).await.status().is_client_error(),
                "{target}"
            );
        }
        // Writes on this path are not in the profile.
        let nonce = nonce(&router, &client, 74).await;
        let post = client.request("POST", "/api/catalog", b"", &nonce, "http");
        assert!(router
            .clone()
            .oneshot(post)
            .await
            .unwrap()
            .status()
            .is_client_error());
    }

    #[tokio::test]
    async fn signed_preview_is_a_read_with_three_required_query_fields() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("herdr.sock");
        let app = app(dir.path(), socket.clone());
        let router = proxy_test_router(app.clone());
        let (client, _) = pair_proxy(&app, &router, 80).await;
        let listener = UnixListener::bind(&socket).unwrap();
        let rpc = tokio::spawn(async move {
            let get = rpc_expect(&listener, "pane.get", json!({"pane_id":"w1:p1"})).await;
            rpc_reply(get, json!({"result":{"pane":{"terminal_id":"t1"}}})).await;
            let read = rpc_expect(
                &listener,
                "pane.read",
                json!({"pane_id":"w1:p1","source":"visible","format":"text","strip_ansi":true}),
            )
            .await;
            rpc_reply(
                read,
                json!({"result":{"type":"pane_read","read":{"revision":3,"text":"ready\n"}}}),
            )
            .await;
        });
        let send = |target: &str, index: u8| {
            let router = router.clone();
            let client = &client;
            let target = target.to_owned();
            async move {
                let nonce = nonce(&router, client, index).await;
                router
                    .oneshot(client.request("GET", &target, b"", &nonce, "http"))
                    .await
                    .unwrap()
            }
        };
        let answer = json(
            send(
                "/api/pane/preview?hostId=local&paneId=w1:p1&terminalId=t1",
                81,
            )
            .await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(answer, json!({"text":"ready"}));
        rpc.await.unwrap();
        for (target, index) in [
            ("/api/pane/preview", 82),
            ("/api/pane/preview?hostId=local&paneId=w1:p1", 83),
            (
                "/api/pane/preview?hostId=local&paneId=w1:p1&terminalId=t1&x=1",
                84,
            ),
        ] {
            assert!(
                send(target, index).await.status().is_client_error(),
                "{target}"
            );
        }
    }

    #[tokio::test]
    async fn serve_cli_app_tokens_require_their_own_path_and_signed_origin() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        std::fs::write(dir.path().join("index.html"), "fixture").unwrap();
        let cli = serve_cli_test_router(app.clone());
        let proxy = proxy_test_router(app.clone());
        let unix = tailscale_test_router(app.clone());
        let mut client = Client::new();
        let wrong = Client {
            origin: "https://wrong.example.ts.net".into(),
            ..Client::new()
        };
        let code = app.auth.lock().unwrap().issue_for(
            PathKind::ServeCli,
            Instant::now(),
            Some(ORIGIN.into()),
        );
        assert_eq!(
            cli.clone()
                .oneshot(wrong.challenge(40))
                .await
                .unwrap()
                .status(),
            401
        );
        let pair_nonce = nonce(&cli, &client, 41).await;
        let payload = serde_json::to_vec(&json!({"code":code,"public_key":client.spki})).unwrap();
        let request = client.request("POST", "/api/app/v1/pair", &payload, &pair_nonce, "pair");
        let paired = json(
            cli.clone().oneshot(request).await.unwrap(),
            StatusCode::CREATED,
        )
        .await;
        client.token = Some(paired["token"].as_str().unwrap().into());
        assert_eq!(
            proxy
                .clone()
                .oneshot(client.challenge(42))
                .await
                .unwrap()
                .status(),
            401
        );
        let local = fake_local(&app.local.0).await;
        assert_eq!(
            unix.clone()
                .oneshot(client.challenge(43))
                .await
                .unwrap()
                .status(),
            401
        );
        let (proxy_client, _) = pair_proxy(&app, &proxy, 44).await;
        assert_eq!(
            cli.clone()
                .oneshot(proxy_client.challenge(45))
                .await
                .unwrap()
                .status(),
            401
        );
        let (unix_client, _) = pair_by_code(&app, &unix, 46).await;
        assert_eq!(
            cli.clone()
                .oneshot(unix_client.challenge(48))
                .await
                .unwrap()
                .status(),
            401
        );
        let lan = crate::lan::Endpoint {
            address: "192.168.0.3:8443".parse().unwrap(),
            spki: "a1".repeat(32),
        };
        let lan_routes = lan_router(app.clone(), &lan);
        let mut lan_client = Client::new();
        lan_client.at(&lan);
        let code =
            app.auth
                .lock()
                .unwrap()
                .issue_for(PathKind::Lan, Instant::now(), Some(lan.origin()));
        let pair_nonce = nonce(&lan_routes, &lan_client, 50).await;
        let payload =
            serde_json::to_vec(&json!({"code":code,"public_key":lan_client.spki})).unwrap();
        let pair = lan_client.request("POST", "/api/app/v1/pair", &payload, &pair_nonce, "pair");
        let paired = json(
            lan_routes.clone().oneshot(pair).await.unwrap(),
            StatusCode::CREATED,
        )
        .await;
        lan_client.token = Some(paired["token"].as_str().unwrap().into());
        async fn read_session(router: &Router, client: &Client, index: u8) -> serde_json::Value {
            let challenge = nonce(router, client, index).await;
            let request = client.request("GET", "/api/session", b"", &challenge, "http");
            json(
                router.clone().oneshot(request).await.unwrap(),
                StatusCode::OK,
            )
            .await
        }
        let proxied = read_session(&proxy, &proxy_client, 90).await;
        assert!(proxied.get("gatewayId").is_none() && proxied.get("gatewayPath").is_none());
        assert!(!proxied["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("gateway-id")));
        let lan_session = read_session(&lan_routes, &lan_client, 91).await;
        let cli_session = read_session(&cli, &client, 92).await;
        assert_eq!(lan_session["gatewayPath"], "lan");
        assert_eq!(cli_session["gatewayPath"], "tailscale");
        assert_eq!(lan_session["gatewayId"], cli_session["gatewayId"]);
        lan_client.origin = ORIGIN.into();
        lan_client.authority = None;
        assert_eq!(
            cli.clone()
                .oneshot(lan_client.challenge(51))
                .await
                .unwrap()
                .status(),
            401
        );
        let mut cli_on_lan = Client {
            token: client.token.clone(),
            ..Client::new()
        };
        cli_on_lan.at(&lan);
        assert_eq!(
            lan_routes
                .oneshot(cli_on_lan.challenge(52))
                .await
                .unwrap()
                .status(),
            401
        );
        local.abort();
        let nonce = nonce(&cli, &client, 49).await;
        let build = || client.request("GET", "/api/build", b"", &nonce, "http");
        assert_eq!(cli.clone().oneshot(build()).await.unwrap().status(), 200);
        assert_eq!(cli.oneshot(build()).await.unwrap().status(), 401);
    }

    #[tokio::test]
    async fn proxy_app_tokens_and_nonces_stay_on_their_own_path() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        std::fs::write(dir.path().join("index.html"), "beardr fixture").unwrap();
        let local = fake_local(&app.local.0).await;
        let proxy = proxy_test_router(app.clone());
        let serve = tailscale_test_router(app.clone());
        let (client, _) = pair_proxy(&app, &proxy, 20).await;
        let (tailscale, _) = pair_by_code(&app, &serve, 23).await;
        assert_eq!(
            proxy
                .clone()
                .oneshot(tailscale.challenge(26))
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            serve.oneshot(client.challenge(27)).await.unwrap().status(),
            401
        );
        let wrong_origin = client.request(
            "GET",
            "/api/build",
            b"",
            &URL_SAFE_NO_PAD.encode([27; 24]),
            "http",
        );
        let wrong = router(app.clone())
            .layer(Extension(
                crate::proxy::Endpoint::parse("https://wrong.example").unwrap(),
            ))
            .layer(Extension(ConnectInfo(Ingress::Proxy)));
        let mut wrong_origin = wrong_origin;
        wrong_origin
            .headers_mut()
            .insert("host", HeaderValue::from_static("wrong.example"));
        assert_eq!(wrong.oneshot(wrong_origin).await.unwrap().status(), 401);
        let available = nonce(&proxy, &client, 28).await;
        let build = || client.request("GET", "/api/build", b"", &available, "http");
        assert_eq!(proxy.clone().oneshot(build()).await.unwrap().status(), 200);
        assert_eq!(proxy.oneshot(build()).await.unwrap().status(), 401);
        local.abort();
    }

    #[tokio::test]
    async fn proxy_anonymous_admission_does_not_block_registered_app() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        let proxy = proxy_test_router(app.clone());
        let (client, _) = pair_proxy(&app, &proxy, 30).await;
        let now = Instant::now();
        let anonymous: Vec<_> = (0..16)
            .map(|_| app.proxy_app_admission.admit(None, None, now).unwrap())
            .collect();
        let status = |req: Request<Body>| {
            let proxy = proxy.clone();
            async move { proxy.oneshot(req).await.unwrap().status() }
        };
        assert_eq!(status(Client::new().challenge(31)).await, 429);
        let mut unregistered = Client::new();
        unregistered.token = Some(URL_SAFE_NO_PAD.encode([1; 32]));
        assert_eq!(status(unregistered.challenge(32)).await, 401);
        assert_eq!(status(client.challenge(33)).await, 200);
        drop(anonymous);
    }

    #[tokio::test]
    async fn proxy_app_accepts_both_signed_websockets() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        let router = proxy_test_router(app.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let web = tokio::spawn(axum::serve(listener, router.clone()).into_future());
        let (client, id) = pair_proxy(&app, &router, 20).await;
        let mut sockets = Vec::new();
        for (path, index) in [("/api/ws", 22), ("/api/graphics", 23)] {
            let usable = nonce(&router, &client, index).await;
            sockets.push(
                tokio_tungstenite::connect_async(signed_ws(&client, addr, path, &usable))
                    .await
                    .unwrap()
                    .0,
            );
        }
        app.app_auth.lock().unwrap().force_expiry(&id);
        for socket in sockets {
            expect_close(socket, 1008, "unauthenticated").await;
        }
        web.abort();
    }

    fn signed_ws(
        client: &Client,
        addr: std::net::SocketAddr,
        path: &str,
        nonce: &str,
    ) -> Request<()> {
        let mut request = ws_request_path(addr, ORIGIN, path);
        request.headers_mut().remove("origin");
        request
            .headers_mut()
            .extend(client.headers("GET", path, b"", nonce, "ws", 0));
        request
    }

    async fn expect_close(mut socket: Browser, code: u16, reason: &str) {
        let frame = timeout(Duration::from_secs(3), async {
            let first = socket.next().await.unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&first.into_text().unwrap()).unwrap(),
                json!({"type":"error","code":reason})
            );
            socket.next().await.unwrap().unwrap()
        })
        .await
        .unwrap();
        assert!(
            matches!(frame, WsMessage::Close(Some(frame)) if u16::from(frame.code) == code && frame.reason == reason)
        );
    }

    #[tokio::test]
    async fn both_app_sockets_distinguish_idle_expiry_from_clock_suspension() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        let local = fake_local(&app.local.0).await;
        let router = tailscale_test_router(app.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let web = tokio::spawn(axum::serve(listener, router.clone()).into_future());
        for (suspended, pair_index) in [(false, 20), (true, 30)] {
            let (client, id) = pair_by_code(&app, &router, pair_index).await;
            let mut sockets = Vec::new();
            for (path, index) in [("/api/ws", 22), ("/api/graphics", 23)] {
                let usable = nonce(&router, &client, index).await;
                for (field, value, status) in [
                    ("x-forwarded-for", GUEST, StatusCode::UNAUTHORIZED),
                    ("cookie", "test=synthetic", StatusCode::FORBIDDEN),
                ] {
                    let mut request = signed_ws(&client, addr, path, &usable);
                    request.headers_mut().insert(field, value.parse().unwrap());
                    let result = tokio_tungstenite::connect_async(request).await;
                    assert!(
                        matches!(result, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == status)
                    );
                }
                sockets.push(
                    tokio_tungstenite::connect_async(signed_ws(&client, addr, path, &usable))
                        .await
                        .unwrap()
                        .0,
                );
            }
            let (code, reason) = if suspended {
                app.app_auth.lock().unwrap().force_clock_suspension();
                (1013, "app_auth_unavailable")
            } else {
                app.app_auth.lock().unwrap().force_expiry(&id);
                (1008, "unauthenticated")
            };
            for socket in sockets {
                expect_close(socket, code, reason).await;
            }
            if suspended {
                assert!(app.app_auth.lock().unwrap().confirm_clock());
                assert!(app.app_auth.lock().unwrap().check_active(&id).is_ok());
            } else {
                assert_eq!(
                    crate::app_auth::Apps::load(dir.path()).check_active(&id),
                    Err(Failure::Unauthorized)
                );
            }
        }
        web.abort();
        local.abort();
    }

    #[tokio::test]
    async fn local_pages_signed_device_uses_its_own_tailscale_credential() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = default_app(dir.path(), dir.path().join("herdr.sock"));
        Arc::get_mut(&mut app).unwrap().pages =
            pages::Pages::load(Some("5173:8443".into())).unwrap();
        let local = fake_page_routes(&app.local.0);
        let router = tailscale_test_router(app.clone());
        let (client, _) = pair_by_code(&app, &router, 20).await;
        let payload = br#"{"hostId":"local","port":5173}"#;
        let request = client.request(
            "POST",
            "/api/local-page",
            payload,
            &nonce(&router, &client, 23).await,
            "http",
        );
        let grant = json(router.oneshot(request).await.unwrap(), StatusCode::OK).await;
        assert_eq!(grant["port"], 8443);
        assert_eq!(grant["ticket"].as_str().unwrap().len(), 64);
        local.abort();
        let _ = local.await;
    }

    #[tokio::test]
    async fn approval_requests_are_signed_per_path_and_leak_nothing_when_refused() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let _env = APPROVAL_ENV.lock().await;
        const ID: &str = "0123456789abcdef0123456789abcdef";
        const TOKEN: &str = "fedcba9876543210fedcba9876543210";
        const DETAIL: &str = "git push --force origin main";
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("herdr.sock");
        let approvals = dir.path().join("approvals");
        std::fs::create_dir(&approvals).unwrap();
        std::fs::set_permissions(&approvals, std::fs::Permissions::from_mode(0o700)).unwrap();
        env::set_var("BEARDR_APPROVAL_DIR", &approvals);
        let app = app(dir.path(), sock.clone());
        let local = fake_local(&app.local.0).await;
        let herdr_listener = UnixListener::bind(&sock).unwrap();
        let herdr = tokio::spawn(async move {
            loop {
                let (mut conn, _) = herdr_listener.accept().await.unwrap();
                let mut line = String::new();
                BufReader::new(&mut conn)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                rpc_reply(conn, pane_list("p1", "w1")).await;
            }
        });
        let (extension, seen) = fake_approval_extension(
            &crate::approval::socket_path(&approvals, &sock, "p1"),
            vec![
                r#"{"ok":true,"request":{"request_id":"0123456789abcdef0123456789abcdef","tool":"bash","detail":"git push --force origin main","expires_at_ms":4102444800000,"review":"fedcba9876543210fedcba9876543210"}}"#,
                r#"{"ok":true,"result":"applied"}"#,
            ],
        );
        let router = tailscale_test_router(app.clone());
        let (client, _) = pair_by_code(&app, &router, 20).await;
        let preview =
            serde_json::to_vec(&json!({"hostId":"local","paneId":"p1","requestId":ID})).unwrap();
        let decision = serde_json::to_vec(&json!({"hostId":"local","paneId":"p1","requestId":ID,"reviewToken":TOKEN,"decision":"approve"})).unwrap();
        let secret = |text: &str| {
            assert!(
                !text.contains(TOKEN) && !text.contains(DETAIL) && !text.contains("reviewToken"),
                "{text}"
            );
        };

        // The capability tells the app this gateway shows the content before a decision.
        let session = json(
            router
                .clone()
                .oneshot(client.request(
                    "GET",
                    "/api/session",
                    b"",
                    &nonce(&router, &client, 30).await,
                    "http",
                ))
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        let capabilities = session["capabilities"].as_array().unwrap();
        assert!(capabilities.contains(&json!("approval-review")));
        assert!(!capabilities.contains(&json!("approval-actions")));

        // Refusals: no signature, a signature for the other path, a signature over another
        // body, a replayed nonce, a query string. None reaches the extension or shows content.
        let unsigned = router
            .clone()
            .oneshot(
                req("POST", "/api/approval/preview", OWNER)
                    .header("origin", "https://other.example")
                    .header("content-type", "application/json")
                    .body(Body::from(preview.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(unsigned.status() == 401 || unsigned.status() == 403);
        secret(&String::from_utf8_lossy(
            &to_bytes(unsigned.into_body(), 4096).await.unwrap(),
        ));
        let other_path = {
            let mut request = req("POST", "/api/approval/preview", OWNER)
                .body(Body::from(preview.clone()))
                .unwrap();
            request.headers_mut().extend(client.headers(
                "POST",
                "/api/approval",
                &preview,
                &nonce(&router, &client, 31).await,
                "http",
                0,
            ));
            router.clone().oneshot(request).await.unwrap()
        };
        let other_path_status = other_path.status();
        secret(&String::from_utf8_lossy(
            &to_bytes(other_path.into_body(), 4096).await.unwrap(),
        ));
        assert!(
            matches!(other_path_status.as_u16(), 400 | 401),
            "{other_path_status}"
        );
        let other_body = {
            let mut request = req("POST", "/api/approval/preview", OWNER)
                .body(Body::from(decision.clone()))
                .unwrap();
            request.headers_mut().extend(client.headers(
                "POST",
                "/api/approval/preview",
                &preview,
                &nonce(&router, &client, 32).await,
                "http",
                0,
            ));
            router.clone().oneshot(request).await.unwrap()
        };
        assert!(matches!(other_body.status().as_u16(), 400 | 401));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let query = client.request(
            "POST",
            "/api/approval/preview?x=1",
            &preview,
            &nonce(&router, &client, 33).await,
            "http",
        );
        assert_ne!(router.clone().oneshot(query).await.unwrap().status(), 200);
        let replayed = nonce(&router, &client, 34).await;
        let first = client.request("POST", "/api/approval/preview", &preview, &replayed, "http");
        let replay = client.request("POST", "/api/approval/preview", &preview, &replayed, "http");
        assert_eq!(
            json(router.clone().oneshot(first).await.unwrap(), StatusCode::OK).await["detail"],
            DETAIL
        );
        assert!(matches!(
            router
                .clone()
                .oneshot(replay)
                .await
                .unwrap()
                .status()
                .as_u16(),
            400 | 401
        ));
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "only the one valid preview reached the extension"
        );

        // A signed decision without the token is refused before the extension is asked; with
        // the token it is forwarded together with it.
        let without = serde_json::to_vec(
            &json!({"hostId":"local","paneId":"p1","requestId":ID,"decision":"approve"}),
        )
        .unwrap();
        let refused = router
            .clone()
            .oneshot(client.request(
                "POST",
                "/api/approval",
                &without,
                &nonce(&router, &client, 35).await,
                "http",
            ))
            .await
            .unwrap();
        let answer = json(refused, StatusCode::BAD_REQUEST).await;
        assert_eq!(answer["error"]["code"], "invalid_approval");
        assert_eq!(seen.lock().unwrap().len(), 1);
        let applied = json(
            router
                .clone()
                .oneshot(client.request(
                    "POST",
                    "/api/approval",
                    &decision,
                    &nonce(&router, &client, 36).await,
                    "http",
                ))
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert_eq!(applied, json!({"decision":"approve"}));
        assert_eq!(
            seen.lock().unwrap()[1],
            json!({"v":2,"op":"decide","request_id":ID,"review":TOKEN,"decision":"approve"})
        );
        extension.await.unwrap();
        herdr.abort();
        local.abort();
        app.stop.send_replace(true);
        app.terminals.wait_for_exit().await;
        env::remove_var("BEARDR_APPROVAL_DIR");
    }

    #[tokio::test]
    async fn web_admin_can_list_and_revoke_an_app_device() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        let local = fake_local(&app.local.0).await;
        let router = tailscale_test_router(app.clone());
        let (client, id) = pair_by_code(&app, &router, 20).await;
        let code = app.auth.lock().unwrap().issue(Instant::now());
        let pair = router
            .clone()
            .oneshot(
                req("POST", "/api/devices/pair", OWNER)
                    .header("origin", ORIGIN)
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"code":code}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pair.status(), StatusCode::NO_CONTENT);
        let cookie = pair.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let endpoint = format!("/api/devices/{id}");
        let revoke = || {
            router.clone().oneshot(
                req("DELETE", &endpoint, OWNER)
                    .header("origin", ORIGIN)
                    .header("cookie", cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        assert_eq!(revoke().await.unwrap().status(), StatusCode::FORBIDDEN);
        let promotion = crate::machine_cli::control(&app, &format!("devices-promote {id}\n"))
            .await
            .unwrap();
        let promotion: Value = serde_json::from_str(&promotion).unwrap();
        assert_eq!(promotion["error"]["code"], "device_admin_unsupported");
        let web_id = app.auth.lock().unwrap().devices()[0].id.clone();
        assert!(app.auth.lock().unwrap().set_admin(&web_id, true).unwrap());
        let list = router
            .clone()
            .oneshot(
                req("GET", "/api/devices", OWNER)
                    .header("cookie", cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let listing = json(list, StatusCode::OK).await;
        let entry = listing["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == id)
            .unwrap();
        assert_eq!(entry["kind"], "app");
        assert_eq!(entry["path"], "tailscale");
        assert!(entry["lastUsedAt"].is_u64());
        assert_eq!(revoke().await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(revoke().await.unwrap().status(), StatusCode::NOT_FOUND);
        let response = router.oneshot(client.challenge(22)).await.unwrap();
        assert_eq!(
            json(response, StatusCode::UNAUTHORIZED).await["error"]["code"],
            "unauthenticated"
        );
        local.abort();
    }

    #[tokio::test]
    async fn signed_image_digest_limit_and_paste() {
        image_digest_limit_and_paste(false).await;
    }

    #[tokio::test]
    async fn proxy_signed_image_digest_limit_and_paste() {
        image_digest_limit_and_paste(true).await;
    }

    async fn image_digest_limit_and_paste(proxy: bool) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("herdr.sock");
        let mut app = app(dir.path(), sock.clone());
        let script = dir.path().join("attach");
        std::fs::write(
            &script,
            "#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\nexec cat\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        Arc::get_mut(&mut app).unwrap().herdr.binary = script.into();
        let local = if proxy {
            None
        } else {
            Some(fake_local(&app.local.0).await)
        };
        let fake = UnixListener::bind(sock).unwrap();
        let cwd = dir.path().join("pane cwd");
        std::fs::create_dir(&cwd).unwrap();
        let rpc_cwd = cwd.clone();
        let (sent, pasted) = tokio::sync::oneshot::channel();
        let (focused, view_focused) = tokio::sync::oneshot::channel();
        let api = tokio::spawn(async move {
            // Both attach and paste look up the terminal's current pane ID.
            rpc_reply(
                rpc_expect(&fake, "pane.list", json!({})).await,
                pane_list("p1", "w1"),
            )
            .await;
            expect_focused_view(&fake).await;
            focused.send(()).unwrap();
            rpc_reply(
                rpc_expect(&fake, "pane.list", json!({})).await,
                pane_list("p1", "w1"),
            )
            .await;
            // Paste resolves the PTY foreground directory, then rechecks the pane before sending input.
            for _ in 0..2 {
                let mut result = pane_get_result(0);
                result["result"]["pane"]["foreground_cwd"] = json!(rpc_cwd);
                rpc_reply(
                    rpc_expect(&fake, "pane.get", json!({"pane_id":"p1"})).await,
                    result,
                )
                .await;
            }
            use tokio::io::{AsyncBufReadExt, BufReader};
            let (mut conn, _) = fake.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut conn)
                .read_line(&mut line)
                .await
                .unwrap();
            let message: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(message["method"], "pane.send_text");
            assert_eq!(message["params"]["pane_id"], "p1");
            sent.send(message["params"]["text"].as_str().unwrap().to_owned())
                .unwrap();
            rpc_reply(conn, json!({"result":{}})).await;
        });
        let router = if proxy {
            proxy_test_router(app.clone())
        } else {
            tailscale_test_router(app.clone())
        };
        let (client, _) = if proxy {
            pair_proxy(&app, &router, 20).await
        } else {
            pair_by_code(&app, &router, 20).await
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let web = tokio::spawn(axum::serve(listener, router.clone()).into_future());
        let ws_nonce = nonce(&router, &client, 22).await;
        let mut browser =
            tokio_tungstenite::connect_async(signed_ws(&client, addr, "/api/ws", &ws_nonce))
                .await
                .unwrap()
                .0;
        write(
            &mut browser,
            json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24}),
        )
        .await;
        let token = loop {
            let msg = read(&mut browser).await;
            match msg["type"].as_str() {
                Some("input-ready") => break msg["imageToken"].as_str().unwrap().to_owned(),
                Some("snapshot" | "pty-data") => {
                    write(
                        &mut browser,
                        json!({"type":"pty-ack","offset":msg["offset"]}),
                    )
                    .await
                }
                _ => panic!("unexpected message: {msg}"),
            }
        };
        view_focused.await.unwrap();
        let target = "/api/pane/image?hostId=local&terminalId=t1";
        let gif = b"GIF89a fixture";
        let upload = |index_nonce: &str, body| {
            let mut request = req("POST", target, OWNER).body(body).unwrap();
            request.headers_mut().extend(client.headers_for(
                "POST",
                target,
                gif,
                index_nonce,
                ("http", Some(&token)),
                0,
            ));
            router.clone().oneshot(request)
        };
        let bad = nonce(&router, &client, 23).await;
        assert_eq!(
            json(
                upload(&bad, Body::from("GIF89a altered")).await.unwrap(),
                StatusCode::BAD_REQUEST
            )
            .await["error"]["code"],
            "app_body_digest_mismatch"
        );
        let huge = nonce(&router, &client, 24).await;
        let block = Bytes::from(vec![0; image::MAX_BYTES / 2]);
        let stream = futures_util::stream::iter([
            Ok::<_, std::io::Error>(block.clone()),
            Ok(block),
            Ok(Bytes::from_static(b"!")),
        ]);
        assert_eq!(
            json(
                upload(&huge, Body::from_stream(stream)).await.unwrap(),
                StatusCode::PAYLOAD_TOO_LARGE
            )
            .await["error"]["code"],
            "image_too_large"
        );
        assert!(!cwd.join(".beardr").exists());
        let good = nonce(&router, &client, 25).await;
        let response = upload(&good, Body::from(&gif[..])).await.unwrap();
        assert!(response.headers().contains_key("beardr-next-nonce"));
        let stored = json(response, StatusCode::OK).await;
        assert_eq!(stored["usedFallback"], false);
        let path = stored["path"].as_str().unwrap();
        assert!(Path::new(path).starts_with(cwd));
        assert_eq!(std::fs::read(path).unwrap(), gif);
        assert_eq!(pasted.await.unwrap(), format!("@\"{path}\" "));
        app.stop.send_replace(true);
        app.terminals.wait_for_exit().await;
        web.abort();
        if let Some(local) = local {
            local.abort();
        }
        api.await.unwrap();
    }

    fn last_used(app: &App, id: &str) -> u64 {
        app.app_auth
            .lock()
            .unwrap()
            .devices()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()["lastUsedAt"]
            .as_u64()
            .unwrap()
    }

    #[tokio::test]
    async fn signed_overview_reads_the_catalog_without_using_the_device_or_issuing_a_nonce() {
        const PATH: &str = "/api/app/v1/overview";
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let local = fake_local(&dir.join("local.sock")).await;
        let app = app(dir, dir.join("herdr.sock"));
        let router = tailscale_test_router(app.clone());
        let (client, id) = pair_by_code(&app, &router, 10).await;
        let send = |req| router.clone().oneshot(req);

        // Only a signed request reaches it. Web credentials, cookies and an
        // unsigned request are all refused before the handler.
        for request in [
            req("GET", PATH, OWNER).body(Body::empty()).unwrap(),
            req("GET", PATH, OWNER)
                .header("cookie", "beardr_session=synthetic")
                .body(Body::empty())
                .unwrap(),
        ] {
            let status = send(request).await.unwrap().status();
            assert!([400, 401, 403].contains(&status.as_u16()), "{status}");
        }

        // The session offers the capability only to a signed app device.
        let session_nonce = nonce(&router, &client, 12).await;
        let session = json(
            send(client.request("GET", "/api/session", b"", &session_nonce, "http"))
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert!(session["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("app-overview")));
        let owner = json(
            send(
                req("GET", "/api/session", OWNER)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert!(!owner["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("app-overview")));

        // A read neither extends the idle lifetime nor leaves a spare nonce.
        app.app_auth.lock().unwrap().force_idle(&id, 3 * 24 * 3600);
        let before = last_used(&app, &id);
        let usable = nonce(&router, &client, 14).await;
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as u64;
        let response = send(client.request("GET", PATH, b"", &usable, "http"))
            .await
            .unwrap();
        assert!(!response.headers().contains_key("beardr-next-nonce"));
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = json(response, StatusCode::OK).await;
        let finished = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as u64;
        assert_eq!(last_used(&app, &id), before);
        assert_eq!(body["gatewayId"].as_str().unwrap().len(), 64);
        assert_eq!(body["gatewayPath"], "tailscale");
        let observed = body["observedUs"].as_u64().unwrap();
        assert!((started..=finished).contains(&observed));
        assert!(body["panes"].is_array());
        assert_eq!(body["hosts"][0]["id"], "local");
        let mut keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["gatewayId", "gatewayPath", "hosts", "observedUs", "panes"]
        );
        // Same shape as the catalog, and the session names the same gateway.
        let catalog_nonce = nonce(&router, &client, 16).await;
        let catalog = json(
            send(client.request("GET", "/api/catalog", b"", &catalog_nonce, "http"))
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert_eq!(catalog["panes"], body["panes"]);
        assert_eq!(catalog["hosts"], body["hosts"]);
        assert_eq!(session["gatewayId"], body["gatewayId"]);
        // The catalog, an ordinary read, is a use of the device.
        assert!(last_used(&app, &id) > before);

        local.abort();
    }

    #[tokio::test]
    async fn signed_overview_spends_its_nonce_once_and_refuses_inactive_devices() {
        const PATH: &str = "/api/app/v1/overview";
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let local = fake_local(&dir.join("local.sock")).await;
        let app = app(dir, dir.join("herdr.sock"));
        let router = tailscale_test_router(app.clone());
        let (client, id) = pair_by_code(&app, &router, 10).await;
        let send = |req| router.clone().oneshot(req);
        let usable = nonce(&router, &client, 12).await;
        assert_eq!(
            send(client.request("GET", PATH, b"", &usable, "http"))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        // A nonce is spent once, and the path takes no query or body.
        let replay = send(client.request("GET", PATH, b"", &usable, "http"))
            .await
            .unwrap();
        assert_eq!(
            json(replay, StatusCode::UNAUTHORIZED).await["error"]["code"],
            "app_nonce_invalid"
        );
        let query = nonce(&router, &client, 18).await;
        let target = format!("{PATH}?hostId=local");
        assert_eq!(
            send(client.request("GET", &target, b"", &query, "http"))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let post = nonce(&router, &client, 20).await;
        assert_eq!(
            send(client.request("POST", PATH, b"{}", &post, "http"))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );

        // An expired or revoked device is refused even with a fresh nonce.
        let expiring = nonce(&router, &client, 22).await;
        app.app_auth.lock().unwrap().force_expiry(&id);
        let expired = send(client.request("GET", PATH, b"", &expiring, "http"))
            .await
            .unwrap();
        assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
        assert!(!expired.headers().contains_key("beardr-next-nonce"));
        let (second, other) = pair_by_code(&app, &router, 30).await;
        let revoked = nonce(&router, &second, 32).await;
        assert!(app.app_auth.lock().unwrap().revoke(&other).unwrap());
        assert_eq!(
            send(second.request("GET", PATH, b"", &revoked, "http"))
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        local.abort();
    }

    #[tokio::test]
    async fn signed_overview_is_not_offered_without_a_gateway_identity() {
        const PATH: &str = "/api/app/v1/overview";
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), dir.path().join("herdr.sock"));
        let router = proxy_test_router(app.clone());
        let (client, _) = pair_proxy(&app, &router, 20).await;
        let usable = nonce(&router, &client, 22).await;
        let session = json(
            router
                .clone()
                .oneshot(client.request("GET", "/api/session", b"", &usable, "http"))
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert!(!session["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("app-overview")));
        // A gateway that cannot name itself answers like one without the path.
        let usable = nonce(&router, &client, 24).await;
        let response = router
            .clone()
            .oneshot(client.request("GET", PATH, b"", &usable, "http"))
            .await
            .unwrap();
        assert!(!response.headers().contains_key("beardr-next-nonce"));
        assert_eq!(
            json(response, StatusCode::BAD_REQUEST).await["error"]["code"],
            "invalid_app_request"
        );
    }

    #[tokio::test]
    async fn signed_push_registration_validates_and_is_idempotent() {
        const PATH: &str = "/api/app/v1/push-registration";
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let local = fake_local(&dir.join("local.sock")).await;
        let mut app = app(dir, dir.join("herdr.sock"));
        Arc::get_mut(&mut app).unwrap().app_push =
            crate::push::relay::PushRelay::for_api_test(dir, true);
        let router = tailscale_test_router(app.clone());
        let (client, id) = pair_by_code(&app, &router, 10).await;
        let send = |req| router.clone().oneshot(req);
        assert_eq!(
            send(req("GET", PATH, OWNER).body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            400
        );
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../frontend/tests/fixtures/push-relay-vectors.json"
        ))
        .unwrap();
        let payload = json!({"registration_id":fixture["registration_id"],"send_token":"2".repeat(64),"p256dh":fixture["p256dh"],"auth":fixture["auth"]});
        let mut usable = nonce(&router, &client, 12).await;
        for (method, body, state) in [
            ("GET", vec![], Some("none")),
            ("PUT", serde_json::to_vec(&payload).unwrap(), None),
            ("PUT", serde_json::to_vec(&payload).unwrap(), None),
            ("GET", vec![], Some("linked")),
            ("DELETE", vec![], None),
            ("DELETE", vec![], None),
            ("GET", vec![], Some("none")),
        ] {
            let response = send(client.request(method, PATH, &body, &usable, "http"))
                .await
                .unwrap();
            usable = response.headers()["beardr-next-nonce"]
                .to_str()
                .unwrap()
                .into();
            if let Some(state) = state {
                assert_eq!(
                    json(response, StatusCode::OK).await,
                    json!({"state":state,"live_updates":false})
                );
            } else {
                assert_eq!(response.status(), StatusCode::NO_CONTENT);
            }
        }
        let response = send(client.request(
            "PUT",
            PATH,
            &serde_json::to_vec(&payload).unwrap(),
            &usable,
            "http",
        ))
        .await
        .unwrap();
        assert_eq!(
            json(response, StatusCode::CONFLICT).await["error"]["code"],
            "push_registration_conflict"
        );
        let mut forbidden = payload;
        forbidden["host_id"] = json!("b".repeat(32));
        let usable = nonce(&router, &client, 13).await;
        let response = send(client.request(
            "PUT",
            PATH,
            &serde_json::to_vec(&forbidden).unwrap(),
            &usable,
            "http",
        ))
        .await
        .unwrap();
        assert_eq!(
            json(response, StatusCode::BAD_REQUEST).await["error"]["code"],
            "invalid_app_request"
        );
        let usable = nonce(&router, &client, 14).await;
        assert!(app.revoke_app(&id).unwrap());
        assert_eq!(
            send(client.request("GET", PATH, &[], &usable, "http"))
                .await
                .unwrap()
                .status(),
            401
        );
        local.abort();
    }

    #[tokio::test]
    async fn signed_push_registration_handles_proxy_lan_and_missing_relay() {
        const PATH: &str = "/api/app/v1/push-registration";
        for configured in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
                .unwrap();
            let mut app = app(dir, dir.join("herdr.sock"));
            Arc::get_mut(&mut app).unwrap().app_push =
                crate::push::relay::PushRelay::for_api_test(dir, configured);
            let proxy = proxy_test_router(app.clone());
            let (remote, _) = pair_proxy(&app, &proxy, 40).await;
            let endpoint = crate::lan::Endpoint {
                address: "192.0.2.3:8443".parse().unwrap(),
                spki: "a1".repeat(32),
            };
            let lan = lan_router(app.clone(), &endpoint);
            let mut nearby = Client::new();
            nearby.at(&endpoint);
            let code = app.auth.lock().unwrap().issue_for(
                PathKind::Lan,
                Instant::now(),
                Some(endpoint.origin()),
            );
            let pair_nonce = nonce(&lan, &nearby, 42).await;
            let payload = json!({"code":code,"public_key":nearby.spki}).to_string();
            let response = lan
                .clone()
                .oneshot(nearby.request(
                    "POST",
                    "/api/app/v1/pair",
                    payload.as_bytes(),
                    &pair_nonce,
                    "pair",
                ))
                .await
                .unwrap();
            nearby.token = Some(
                json(response, StatusCode::CREATED).await["token"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
            for (index, (router, client)) in
                [(proxy, remote), (lan, nearby)].into_iter().enumerate()
            {
                let nonce = nonce(&router, &client, 44 + index as u8).await;
                let response = router
                    .oneshot(client.request("GET", PATH, &[], &nonce, "http"))
                    .await
                    .unwrap();
                if configured {
                    assert_eq!(
                        json(response, StatusCode::OK).await,
                        json!({"state":"none","live_updates":false})
                    );
                } else {
                    assert_eq!(
                        json(response, StatusCode::SERVICE_UNAVAILABLE).await["error"]["code"],
                        "push_relay_unavailable"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn signed_pair_request_nonce_use_and_socket_revocation() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let local = fake_local(&dir.join("local.sock")).await;
        let app = app(dir, dir.join("herdr.sock"));
        let router = tailscale_test_router(app.clone());
        let mut client = Client::new();
        let call = |request| router.clone().oneshot(request);
        let closed = json(
            call(client.challenge(0)).await.unwrap(),
            StatusCode::FORBIDDEN,
        )
        .await;
        assert_eq!(closed["error"]["code"], "pairing_not_open");
        let secret = app
            .auth
            .lock()
            .unwrap()
            .issue_qr_at(Instant::now(), Some(ORIGIN.into()));
        let pair_nonce = nonce(&router, &client, 1).await;
        let payload = serde_json::to_vec(
            &json!({"secret":secret,"public_key":client.spki,"label":"Test app"}),
        )
        .unwrap();
        let store = dir.join("app-devices.json");
        std::fs::create_dir(&store).unwrap();
        let pair_request =
            |nonce| client.request("POST", "/api/app/v1/pair", &payload, nonce, "pair");
        let failed = json(
            call(pair_request(&pair_nonce)).await.unwrap(),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        assert_eq!(failed["error"]["code"], "pairing_unavailable");
        std::fs::remove_dir(&store).unwrap();
        let retry_nonce = nonce(&router, &client, 2).await;
        let response = call(pair_request(&retry_nonce)).await.unwrap();
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        let paired = json(response, StatusCode::CREATED).await;
        assert_eq!(paired["idle_timeout_seconds"], 7_776_000);
        let id = paired["device_id"].as_str().unwrap();
        client.token = Some(paired["token"].as_str().unwrap().to_owned());
        let web_pair = call(
            req("POST", "/api/devices/pair", OWNER)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(json!({"secret":secret}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(web_pair.status(), StatusCode::UNAUTHORIZED);
        let stored = std::fs::read_to_string(dir.join("app-devices.json")).unwrap();
        assert!(!stored.contains(client.token.as_deref().unwrap()));
        assert!(stored.contains(id));
        app.set_owner_auth(true).await.unwrap();
        let owner = || {
            req("GET", "/api/session", OWNER)
                .body(Body::empty())
                .unwrap()
        };
        let response = json(call(owner()).await.unwrap(), StatusCode::OK).await;
        assert_eq!(response["role"], "owner");
        let mut marked = owner();
        marked
            .headers_mut()
            .insert("signature", "invalid".parse().unwrap());
        assert!(!call(marked).await.unwrap().status().is_success());
        let first = nonce(&router, &client, 3).await;
        let mut skewed = req("GET", "/api/session", OWNER)
            .body(Body::empty())
            .unwrap();
        skewed.headers_mut().extend(client.headers(
            "GET",
            "/api/session",
            b"",
            &first,
            "http",
            -120,
        ));
        let skew = json(call(skewed).await.unwrap(), StatusCode::UNAUTHORIZED).await;
        assert_eq!(skew["error"]["code"], "app_clock_skew");
        assert!(skew["error"]["server_time"].is_u64());
        let request = || client.request("GET", "/api/session", b"", &first, "http");
        let mut wrong_node = request();
        wrong_node
            .headers_mut()
            .insert("x-forwarded-for", GUEST.parse().unwrap());
        assert_eq!(
            call(wrong_node).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let mut wrong_header = request();
        wrong_header
            .headers_mut()
            .insert("cookie", "test=synthetic".parse().unwrap());
        assert_eq!(
            call(wrong_header).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let (a, b) = tokio::join!(call(request()), call(request()));
        let (a, b) = (a.unwrap(), b.unwrap());
        let (ok, replay) = if a.status().is_success() {
            (a, b)
        } else {
            (b, a)
        };
        let spare = ok.headers()["beardr-next-nonce"]
            .to_str()
            .unwrap()
            .to_owned();
        let session = json(ok, StatusCode::OK).await;
        assert_eq!(session["role"], "app_device");
        assert_eq!(session["deviceId"], id);
        assert_eq!(session["gatewayPath"], "tailscale");
        assert_eq!(session["gatewayId"].as_str().unwrap().len(), 64);
        assert!(session["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("gateway-id")));
        let capabilities = session["capabilities"].as_array().unwrap();
        assert!(capabilities.contains(&json!("attach-focus")));
        assert!(capabilities.contains(&json!("video-attach")));
        assert!(capabilities.contains(&json!("pane-close")));
        assert_eq!(replay.headers()[header::WWW_AUTHENTICATE], "Beardr");
        assert_eq!(
            json(replay, StatusCode::UNAUTHORIZED).await["error"]["code"],
            "app_nonce_invalid"
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = router.clone();
        let serve = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let graphics_nonce = nonce(&router, &client, 5).await;
        let mut sockets = Vec::new();
        for (path, nonce) in [("/api/ws", spare), ("/api/graphics", graphics_nonce)] {
            let mut ws = ws_request_path(addr, ORIGIN, path);
            ws.headers_mut().remove("origin");
            ws.headers_mut()
                .extend(client.headers("GET", path, b"", &nonce, "ws", 0));
            let (socket, response) = tokio_tungstenite::connect_async(ws).await.unwrap();
            assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
            assert!(!response.headers().contains_key("beardr-next-nonce"));
            sockets.push(socket);
        }
        let revoke = nonce(&router, &client, 6).await;
        assert_eq!(
            call(client.request("DELETE", "/api/app/v1/device", b"", &revoke, "http"))
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        for mut ws in sockets {
            let frame = timeout(Duration::from_secs(2), async {
                loop {
                    let frame = ws.next().await.unwrap().unwrap();
                    if matches!(frame, WsMessage::Close(_)) {
                        break frame;
                    }
                    assert_eq!(
                        frame.into_text().unwrap(),
                        r#"{"code":"unauthenticated","type":"error"}"#
                    );
                }
            })
            .await
            .unwrap();
            assert!(
                matches!(frame, WsMessage::Close(Some(frame)) if u16::from(frame.code) == 1008 && frame.reason == "unauthenticated")
            );
        }
        assert!(crate::app_auth::Apps::load(dir).check_active(id).is_err());
        serve.abort();
        local.abort();
    }
}

#[test]
fn local_pages_reject_ambiguous_or_empty_mappings() {
    assert!(!pages::Pages::load(None).unwrap().enabled());
    for bad in [
        "",
        "0:8443",
        "80:0",
        "3000:3000",
        "3000:8443,3001:8443",
        "3000:8443,8443:9443",
        "3000:8443,3000:9443",
    ] {
        assert!(pages::Pages::load(Some(bad.into())).is_err());
    }
}

#[tokio::test]
async fn local_pages_require_a_one_use_ticket_and_never_forward_credentials() {
    const PAGE: &str = "pc.tail.ts.net:8443";
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), dir.path().join("no-herdr.sock"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let dev = Router::new()
        .route(
            "/page",
            get(|uri: Uri, headers: HeaderMap| async move {
                assert_eq!(uri.query(), Some("test=1"));
                assert!(headers
                    .keys()
                    .all(|name| matches!(name.as_str(), "host" | "accept")));
                (
                    [
                        ("set-cookie", "__Host-beardr_device=evil"),
                        ("access-control-allow-origin", "*"),
                    ],
                    "content",
                )
            }),
        )
        .route(
            "/redirect",
            get(|| async { (StatusCode::FOUND, [("location", "http://localhost:9999/")]) }),
        );
    let dev = tokio::spawn(axum::serve(listener, dev).into_future());
    Arc::get_mut(&mut app).unwrap().pages =
        pages::Pages::load(Some(format!("{port}:8443,443:9443").into())).unwrap();
    let local = fake_page_routes(&app.local.0);
    let gateway = tailscale_test_router(app.clone());
    let pages = pages::router(app.clone());
    let issue = |ip, host, port, origin| {
        gateway.clone().oneshot(
            req("POST", "/api/local-page", ip)
                .header("content-type", "application/json")
                .header("origin", origin)
                .body(Body::from(json!({"hostId":host,"port":port}).to_string()))
                .unwrap(),
        )
    };
    for (ip, host, p, origin) in [
        (GUEST, "local", port, ORIGIN),
        (OWNER, "remote", port, ORIGIN),
        (OWNER, "local", 443, ORIGIN),
        (OWNER, "local", 80, ORIGIN),
        (OWNER, "local", port, "https://pc.tail.ts.net:8443"),
    ] {
        assert!(issue(ip, host, p, origin)
            .await
            .unwrap()
            .status()
            .is_client_error());
    }
    let response = issue(OWNER, "local", port, ORIGIN).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let grant: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(grant["port"], 8443);
    let ticket = grant["ticket"].as_str().unwrap();
    let page = |method, path, ip| {
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", PAGE)
            .header("x-forwarded-host", PAGE)
            .header("x-forwarded-for", ip)
            .header("x-forwarded-proto", "https")
    };
    let redeem = |ip| {
        pages.clone().oneshot(
            page("POST", "/.beardr/open", ip)
                .header("sec-fetch-site", "same-origin")
                .header("origin", format!("https://{PAGE}"))
                .body(Body::from(ticket.to_string()))
                .unwrap(),
        )
    };
    assert_eq!(redeem(GUEST).await.unwrap().status(), StatusCode::FORBIDDEN);
    let response = redeem(OWNER).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(redeem(OWNER).await.unwrap().status(), StatusCode::FORBIDDEN);
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let read = |path, site, ip, cookie| {
        pages.clone().oneshot(
            page("GET", path, ip)
                .header("sec-fetch-site", site)
                .header("cookie", format!("__Host-beardr_device=secret; {cookie}"))
                .header("tailscale-user-login", "private")
                .header("beardr-token", "none")
                .body(body())
                .unwrap(),
        )
    };
    for (site, ip, token) in [
        ("same-site", OWNER, cookie),
        ("same-origin", GUEST, cookie),
        ("same-origin", OWNER, "none"),
    ] {
        assert_eq!(
            read("/page?test=1", site, ip, token)
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let response = read("/page?test=1", "same-origin", OWNER, cookie)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key("set-cookie"));
    assert!(!response
        .headers()
        .contains_key("access-control-allow-origin"));
    assert_eq!(
        to_bytes(response.into_body(), 100).await.unwrap(),
        "content"
    );
    assert_eq!(
        read("/redirect", "same-origin", OWNER, cookie)
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_GATEWAY
    );
    app.owner_auth.publish(false);
    assert_eq!(
        read("/page?test=1", "same-origin", OWNER, cookie)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    local.abort();
    dev.abort();
    let _ = tokio::join!(local, dev);
}

/// The approval directory comes from the process environment, so tests that set it take turns.
static APPROVAL_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Serves the pi extension's side of the approval socket: one canned reply per connection,
/// recording each request line.
fn fake_approval_extension(
    path: &Path,
    replies: Vec<&'static str>,
) -> (JoinHandle<()>, std::sync::Arc<Mutex<Vec<Value>>>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = UnixListener::bind(path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let task = tokio::spawn(async move {
        for reply in replies {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            record
                .lock()
                .unwrap()
                .push(serde_json::from_str(&line).unwrap());
            stream
                .get_mut()
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    (task, seen)
}

#[tokio::test]
async fn approval_decisions_reach_only_a_live_request_and_respect_the_input_lease() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let _env = APPROVAL_ENV.lock().await;
    const ID: &str = "0123456789abcdef0123456789abcdef";
    const TOKEN: &str = "fedcba9876543210fedcba9876543210";
    const DETAIL: &str = "rm -rf ./build && echo \"done\"";
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("herdr.sock");
    let approvals = dir.path().join("approvals");
    std::fs::create_dir(&approvals).unwrap();
    std::fs::set_permissions(&approvals, std::fs::Permissions::from_mode(0o700)).unwrap();
    env::set_var("BEARDR_APPROVAL_DIR", &approvals);
    let mut app = app(dir.path(), sock.clone());
    let script = dir.path().join("attach");
    std::fs::write(
        &script,
        "#!/bin/sh\nstty raw -echo\nprintf '\\033[?2026h'\nexec cat\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::get_mut(&mut app).unwrap().herdr.binary = script.into();
    let _local = fake_local(&app.local.0).await;
    let listener = UnixListener::bind(&sock).unwrap();
    let herdr = tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut line = String::new();
            BufReader::new(&mut conn)
                .read_line(&mut line)
                .await
                .unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            match req["method"].as_str().unwrap() {
                "pane.list" => rpc_reply(conn, pane_list("p1", "w1")).await,
                method => panic!("unexpected request: {method}"),
            }
        }
    });
    let (extension, seen) = fake_approval_extension(
        &crate::approval::socket_path(&approvals, &sock, "p1"),
        vec![
            r#"{"ok":true,"request":{"request_id":"0123456789abcdef0123456789abcdef","tool":"bash","detail":"rm -rf ./build && echo \"done\"","expires_at_ms":4102444800000,"review":"fedcba9876543210fedcba9876543210"}}"#,
            r#"{"ok":false,"error":"stale"}"#,
            r#"{"ok":false,"error":"unreviewable"}"#,
            r#"{"ok":true,"request":{"request_id":"ffffffffffffffffffffffffffffffff","tool":"bash","detail":"other","expires_at_ms":4102444800000,"review":"fedcba9876543210fedcba9876543210"}}"#,
            r#"{"ok":true,"result":"applied"}"#,
            r#"{"ok":true,"result":"applied"}"#,
            r#"{"ok":false,"error":"stale"}"#,
            r#"{"ok":false,"error":"invalid"}"#,
        ],
    );
    let router = tailscale_test_router(app.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let web = tokio::spawn(axum::serve(listener, router.clone()).into_future());
    let body = |pane: &str, id: &str, decision: &str| {
        json!({"hostId":"local","paneId":pane,"requestId":id,"reviewToken":TOKEN,"decision":decision})
            .to_string()
    };
    let preview_body =
        |pane: &str, id: &str| json!({"hostId":"local","paneId":pane,"requestId":id}).to_string();
    let send_to = |path: &str, ip: &str, origin: &str, cookie: Option<&str>, body: String| {
        let mut request = req("POST", path, ip)
            .header("origin", origin)
            .header("content-type", "application/json");
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        router
            .clone()
            .oneshot(request.body(Body::from(body)).unwrap())
    };
    let send = |ip: &str, origin: &str, cookie: Option<&str>, body: String| {
        send_to("/api/approval", ip, origin, cookie, body)
    };
    let preview = |ip: &str, origin: &str, cookie: Option<&str>, body: String| {
        send_to("/api/approval/preview", ip, origin, cookie, body)
    };
    async fn outcome(response: Response) -> (u16, Value) {
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }
    let code = |value: &Value| {
        value["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };

    // Unauthenticated and cross-origin callers never reach the extension.
    assert_eq!(
        outcome(
            send(GUEST, ORIGIN, None, body("p1", ID, "approve"))
                .await
                .unwrap()
        )
        .await
        .0,
        401
    );
    assert_eq!(
        outcome(
            send(
                OWNER,
                "https://evil.example",
                None,
                body("p1", ID, "approve")
            )
            .await
            .unwrap()
        )
        .await
        .0,
        403
    );
    // Malformed requests are refused before any lookup.
    for bad in [
        body("p1", ID, "maybe"),
        body("p1", "short", "approve"),
        body("p1", &ID.to_uppercase(), "approve"),
        body("bad pane", ID, "approve"),
        json!({"hostId":"local","paneId":"p1","requestId":ID,"reviewToken":TOKEN,"decision":"approve","key":"y"})
            .to_string(),
        // A decision without the token, or with a malformed one, never reaches the extension.
        json!({"hostId":"local","paneId":"p1","requestId":ID,"decision":"approve"}).to_string(),
        json!({"hostId":"local","paneId":"p1","requestId":ID,"reviewToken":TOKEN.to_uppercase(),"decision":"approve"}).to_string(),
        json!({"hostId":"local","paneId":"p1","requestId":ID,"reviewToken":"short","decision":"approve"}).to_string(),
        json!({"hostId":"local","paneId":"p1","requestId":ID,"reviewToken":null,"decision":"approve"}).to_string(),
        json!({"hostId":"local","paneId":"p1","requestId":ID,"reviewToken":ID,"decision":"approve","extra":1}).to_string(),
    ] {
        let (status, answer) = outcome(send(OWNER, ORIGIN, None, bad).await.unwrap()).await;
        assert_eq!((status, code(&answer).as_str()), (400, "invalid_approval"));
    }
    // A request for a pane that no longer exists is not forwarded.
    let (status, answer) = outcome(
        send(OWNER, ORIGIN, None, body("p9", ID, "approve"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (404, "approval_pane_not_found")
    );
    // Another machine's pane cannot be answered through a local socket.
    let remote = json!({"hostId":format!("ssh:{TEST_MACHINE_ID}"),"paneId":"p1","requestId":ID,"reviewToken":TOKEN,"decision":"approve"});
    assert_eq!(
        outcome(send(OWNER, ORIGIN, None, remote.to_string()).await.unwrap())
            .await
            .0,
        404
    );
    // The per-address budget refills while the earlier requests settle.
    tokio::time::sleep(Duration::from_secs(2)).await;
    // The content is private to authenticated, same-origin callers of a local pane.
    assert_eq!(
        outcome(
            preview(GUEST, ORIGIN, None, preview_body("p1", ID))
                .await
                .unwrap()
        )
        .await
        .0,
        401
    );
    assert_eq!(
        outcome(
            preview(OWNER, "https://evil.example", None, preview_body("p1", ID))
                .await
                .unwrap()
        )
        .await
        .0,
        403
    );
    for bad in [
        preview_body("bad pane", ID),
        preview_body("p1", "short"),
        preview_body("p1", &ID.to_uppercase()),
        json!({"hostId":"local","paneId":"p1","requestId":ID,"reviewToken":TOKEN}).to_string(),
        json!({"hostId":"local","paneId":"p1"}).to_string(),
        "not json".to_owned(),
    ] {
        let (status, answer) = outcome(preview(OWNER, ORIGIN, None, bad).await.unwrap()).await;
        assert_eq!((status, code(&answer).as_str()), (400, "invalid_approval"));
    }
    let (status, answer) = outcome(
        preview(OWNER, ORIGIN, None, preview_body("p9", ID))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (404, "approval_pane_not_found")
    );
    let remote_preview =
        json!({"hostId":format!("ssh:{TEST_MACHINE_ID}"),"paneId":"p1","requestId":ID});
    assert_eq!(
        outcome(
            preview(OWNER, ORIGIN, None, remote_preview.to_string())
                .await
                .unwrap()
        )
        .await
        .0,
        404
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing reached the extension yet"
    );

    // The owner reads the content once; the token comes only with a complete, matching reply.
    let response = preview(OWNER, ORIGIN, None, preview_body("p1", ID))
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let (status, answer) = outcome(response).await;
    assert_eq!(status, 200);
    assert_eq!(
        answer,
        json!({"requestId":ID,"tool":"bash","detail":DETAIL,"expiresAtMs":4102444800000u64,"reviewToken":TOKEN})
    );
    assert_eq!(
        seen.lock().unwrap()[0],
        json!({"v":2,"op":"describe","request_id":ID})
    );
    // Every other answer carries neither the content nor a token.
    for (expected_status, expected_code) in [
        (409, "approval_stale"),
        (409, "approval_unreviewable"),
        (409, "approval_unavailable"),
    ] {
        let (status, answer) = outcome(
            preview(OWNER, ORIGIN, None, preview_body("p1", ID))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(
            (status, code(&answer).as_str()),
            (expected_status, expected_code)
        );
        let text = answer.to_string();
        assert!(!text.contains(TOKEN) && !text.contains("reviewToken") && !text.contains("detail"));
    }
    assert_eq!(seen.lock().unwrap().len(), 4);

    // Nobody holds input: the decision is delivered, and no input lease is taken.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (status, answer) = outcome(
        send(OWNER, ORIGIN, None, body("p1", ID, "approve"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, answer["decision"].as_str()),
        (200, Some("approve"))
    );
    assert_eq!(
        seen.lock().unwrap()[4],
        json!({"v":2,"op":"decide","request_id":ID,"review":TOKEN,"decision":"approve"})
    );
    assert_eq!(
        app.terminals
            .input_holder(("local", &app.herdr), "t1")
            .await,
        crate::terminal::InputHolder::Free
    );

    // The owner attaches and holds input; it may still decide, another device may not.
    let (mut writer, _) = tokio_tungstenite::connect_async(ws_request(addr, ORIGIN))
        .await
        .unwrap();
    write(&mut writer, json!({"type":"attach","hostId":"local","terminalId":"t1","cols":80,"rows":24,"focus":false})).await;
    ready(&mut writer).await;
    let (status, _) = outcome(
        send(OWNER, ORIGIN, None, body("p1", ID, "deny"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    let pair = router
        .clone()
        .oneshot(
            req("POST", "/api/devices/pair", GUEST)
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"code":app.auth.lock().unwrap().issue(Instant::now())}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pair.status(), StatusCode::NO_CONTENT);
    let cookie = pair.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let (status, answer) = outcome(
        send(GUEST, ORIGIN, Some(&cookie), body("p1", ID, "approve"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (409, "approval_input_held")
    );
    let (status, answer) = outcome(
        preview(GUEST, ORIGIN, Some(&cookie), preview_body("p1", ID))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (409, "approval_input_held")
    );
    assert_eq!(
        seen.lock().unwrap().len(),
        6,
        "the refused decision and preview were not forwarded"
    );

    // The extension's own answers decide the outcome for the lease holder.
    let (status, answer) = outcome(
        send(OWNER, ORIGIN, None, body("p1", ID, "approve"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, code(&answer).as_str()), (409, "approval_stale"));
    let (status, answer) = outcome(
        send(OWNER, ORIGIN, None, body("p1", ID, "approve"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (409, "approval_unavailable")
    );
    // With no extension listening at all, the gateway reports the same.
    extension.await.unwrap();
    std::fs::remove_file(crate::approval::socket_path(&approvals, &sock, "p1")).unwrap();
    let (status, answer) = outcome(
        send(OWNER, ORIGIN, None, body("p1", ID, "approve"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, code(&answer).as_str()),
        (409, "approval_unavailable")
    );

    drop(writer);
    app.stop.send_replace(true);
    app.terminals.wait_for_exit().await;
    web.abort();
    herdr.abort();
    env::remove_var("BEARDR_APPROVAL_DIR");
}
