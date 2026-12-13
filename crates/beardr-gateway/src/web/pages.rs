//! This router is only served by the UID-checked pages.sock, never http.sock.
use super::*;
use anyhow::{ensure, Context};
use axum::http::Method;
use std::{ffi::OsString, net::Ipv6Addr};

const START: &str = "/.beardr/open";
const AGE: u64 = 900;
const BAD: &str = "invalid BEARDR_LOCAL_PAGES (expected local:HTTPS pairs)";

#[derive(Default)]
pub(crate) struct Pages {
    ports: HashMap<u16, u16>,
    grants: Mutex<HashMap<String, Grant>>,
}

#[derive(Clone)]
struct Grant {
    access: Access,
    node: NodeIdentity,
    address: IpAddr,
    authority: String,
    local: u16,
    ticket: bool,
    expires: Instant,
}

impl Pages {
    pub(crate) fn load(raw: Option<OsString>) -> anyhow::Result<Self> {
        let mut pages = Self::default();
        let Some(raw) = raw else { return Ok(pages) };
        for item in raw.to_str().context(BAD)?.split(',') {
            let (local, public) = item.trim().split_once(':').context(BAD)?;
            let local = local.parse::<u16>().context(BAD)?;
            let public = public.parse::<u16>().context(BAD)?;
            ensure!(
                local != 0
                    && public != 0
                    && local != public
                    && !pages.ports.values().any(|&p| p == public)
                    && pages.ports.insert(local, public).is_none(),
                BAD
            );
        }
        ensure!(
            !pages.ports.values().any(|p| pages.ports.contains_key(p)),
            BAD
        );
        Ok(pages)
    }

    pub(crate) fn enabled(&self) -> bool {
        !self.ports.is_empty()
    }

    fn grant(&self, grant: Grant) -> Result<String, StatusCode> {
        let mut grants = self.grants.lock().unwrap();
        grants.retain(|_, g| g.expires > Instant::now());
        if grants.len() >= 512 {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let secret = hex::encode(rand::random::<[u8; 32]>());
        grants.insert(secret.clone(), grant);
        Ok(secret)
    }

    fn validate(&self, secret: &str, ingress: &RequestIngress, ticket: bool) -> Option<Grant> {
        let mut grants = self.grants.lock().unwrap();
        let grant = grants.get(secret)?;
        if grant.ticket != ticket
            || grant.expires <= Instant::now()
            || grant.address != ingress.address
            || grant.authority != ingress.authority
        {
            return None;
        }
        if ticket {
            grants.remove(secret)
        } else {
            Some(grant.clone())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Target {
    host_id: String,
    port: u16,
}

fn gateway_port(app: &App, port: u16) -> bool {
    app.proxy.lock().unwrap().listens_on(port) || app.serve_cli.lock().unwrap().listens_on(port)
}

pub(super) async fn issue(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
    Extension(ingress): Extension<RequestIngress>,
    node: Option<Extension<NodeIdentity>>,
    TimedJson(target): TimedJson<Target>,
) -> Result<Json<Value>, StatusCode> {
    let denied = StatusCode::FORBIDDEN;
    if ingress.path != PathKind::Tailscale
        || target.host_id != "local"
        || gateway_port(&app, target.port)
    {
        return Err(denied);
    }
    let port = app.pages.ports.get(&target.port).ok_or(denied)?;
    let authority = ingress
        .authority
        .parse::<axum::http::uri::Authority>()
        .map_err(|_| denied)?;
    let terminal = authority.port_u16().unwrap_or(443);
    let url = crate::plugin::https_url(authority.host(), *port);
    let page = &url["https://".len()..];
    // Never hand out credentials for another handler sharing the machine name.
    if *port == terminal
        || target.port == terminal
        || !crate::plugin::page_origins(&app.local, &app.state_dir, &ingress.authority, page).await
        || !app.active(&access)
    {
        return Err(denied);
    }
    let ticket = app.pages.grant(Grant {
        access,
        node: node.ok_or(denied)?.0,
        address: ingress.address,
        authority: page.to_owned(),
        local: target.port,
        ticket: true,
        expires: Instant::now() + Duration::from_secs(30),
    })?;
    Ok(Json(json!({"port":port, "ticket":ticket})))
}

pub(crate) fn router(app: Shared) -> Router {
    Router::new()
        .fallback(page)
        .layer(middleware::from_fn(protect))
        .with_state(app)
}

async fn protect(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    for (name, value) in [
        ("cache-control", "no-store"), ("referrer-policy", "no-referrer"),
        ("cross-origin-resource-policy", "same-origin"), ("cross-origin-opener-policy", "same-origin"),
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; worker-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"),
    ] { headers.insert(name, HeaderValue::from_static(value)); }
    response
}

// Only this fixed document sees the single-use fragment. Remove it before any
// network request. No user input is interpolated into markup or script.
const BOOTSTRAP: &str = r#"<!doctype html><html lang="ko"><meta charset="utf-8"><title>로컬 페이지</title>
<body><p role="status">호스트의 페이지를 여는 중입니다.</p><script>
(async () => {
  const fragment = location.hash.slice(1);
  history.replaceState(null, '', location.pathname);
  const ticket = fragment.slice(0, 64);
  const path = fragment.slice(64);
  if (!/^[a-f0-9]{64}$/.test(ticket) || !path.startsWith('/')) throw Error();
  const target = new URL(location.origin + path);
  if (target.origin !== location.origin || target.pathname === location.pathname) throw Error();
  const response = await fetch(location.pathname, {method:'POST', redirect:'error', body:ticket});
  if (!response.ok) throw Error();
  location.replace(target.href);
})().catch(() => { document.querySelector('p').textContent = '페이지를 열 수 없습니다. 터미널에서 링크를 다시 여세요.'; });
</script></body></html>"#;

async fn page(State(app): State<Shared>, req: Request) -> Result<Response, StatusCode> {
    let denied = StatusCode::FORBIDDEN;
    let headers = req.headers();
    let ingress = tailscale_ingress(headers).ok_or(denied)?;
    if req.uri().authority().is_some()
        || req.uri().scheme().is_some()
        || headers.contains_key(header::UPGRADE)
        || headers.contains_key("service-worker")
        || headers.contains_key(header::AUTHORIZATION)
    {
        return Err(denied);
    }
    let open = req.uri().path() == START;
    if open && req.method() == Method::GET {
        return Ok(axum::response::Html(BOOTSTRAP).into_response());
    }
    let origin = format!("https://{}", ingress.authority);
    if !matches!(one(headers, "sec-fetch-site"), Some("same-origin" | "none"))
        || (headers.contains_key(header::ORIGIN) && one(headers, "origin") != Some(&origin))
    {
        return Err(denied);
    }
    let port = ingress
        .authority
        .parse::<axum::http::uri::Authority>()
        .map_err(|_| denied)?
        .port_u16()
        .unwrap_or(443);
    let cookie = format!("__Host-beardr_page_{port}");
    if open {
        if req.method() != Method::POST || one(headers, "origin") != Some(&origin) {
            return Err(denied);
        }
        let body = timeout(AUTH_BODY_TIMEOUT, axum::body::to_bytes(req.into_body(), 64))
            .await
            .map_err(|_| denied)?
            .map_err(|_| denied)?;
        let secret = std::str::from_utf8(&body).map_err(|_| denied)?;
        let mut grant = app.pages.validate(secret, &ingress, true).ok_or(denied)?;
        let (node, owner) = app
            .lookup_peer(ingress.address, Some(&app.self_cache))
            .await
            .map_err(|_| denied)?;
        if node != grant.node
            || (!owner && matches!(grant.access, Access::Owner(_)))
            || !app.active(&grant.access)
        {
            return Err(denied);
        }
        grant.ticket = false;
        grant.expires = Instant::now() + Duration::from_secs(AGE);
        let token = app.pages.grant(grant)?;
        let mut response = StatusCode::NO_CONTENT.into_response();
        response.headers_mut().insert(
            header::SET_COOKIE,
            HeaderValue::from_str(&format!(
                "{cookie}={token}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age={AGE}"
            ))
            .unwrap(),
        );
        return Ok(response);
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let secret = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|v| v.trim().split_once('='))
        .find_map(|(name, v)| (name == cookie).then_some(v))
        .ok_or(denied)?;
    let grant = app.pages.validate(secret, &ingress, false).ok_or(denied)?;
    if !app.active(&grant.access) || gateway_port(&app, grant.local) {
        return Err(denied);
    }
    proxy(grant.local, req.method().clone(), req.uri())
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)
}

async fn proxy(port: u16, method: Method, uri: &Uri) -> anyhow::Result<Response> {
    const MAX: usize = 16 * 1024 * 1024;
    let path = uri.path_and_query().context("missing path")?.as_str();
    ensure!(path.starts_with('/') && !path.starts_with("//") && !path.contains('\\'));
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(2))
        .build()?;
    // No incoming headers or body cross this boundary. Retry IPv6 only when
    // the IPv4 socket did not connect, never after sending the request.
    let request = |ip: IpAddr| {
        client
            .request(
                method.clone(),
                format!("http://{}{path}", std::net::SocketAddr::new(ip, port)),
            )
            .send()
    };
    let mut upstream = match request(Ipv4Addr::LOCALHOST.into()).await {
        Err(e) if e.is_connect() => request(Ipv6Addr::LOCALHOST.into()).await?,
        result => result?,
    };
    ensure!(!upstream.status().is_redirection() && !upstream.status().is_informational());
    let mut response = Response::builder().status(upstream.status());
    if let Some(mime) = upstream.headers().get(header::CONTENT_TYPE) {
        response = response.header(header::CONTENT_TYPE, mime);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = upstream.chunk().await? {
        ensure!(chunk.len() <= MAX - bytes.len());
        bytes.extend_from_slice(&chunk);
    }
    Ok(response.body(Body::from(bytes))?)
}
