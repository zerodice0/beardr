use std::{
    collections::{HashMap, VecDeque},
    future::{pending, Future},
    hash::Hash,
    net::{IpAddr, Ipv4Addr},
    path::{Component, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    body::{Body, Bytes},
    extract::{
        ws::{CloseFrame, Message, WebSocket},
        ConnectInfo, DefaultBodyLimit, Extension, FromRequest, FromRequestParts, Path, Query,
        Request, State, WebSocketUpgrade,
    },
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, StatusCode, Uri, Version},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use tokio::{
    sync::watch,
    time::{self, timeout},
};

use crate::{
    app_auth::{Apps, Failure},
    auth::{Access, Auth, Credential, PairError, PathKind, WebBinding, COOKIE_AGE, COOKIE_NAME},
    host::{self, Herdr, LocalApi, NodeIdentity, SelfCache},
    image::{self, ImageError},
    machines::{MachineError, Machines, Sharing},
    owner_auth::OwnerAuth,
    push::{self, Push},
    terminal::{
        AttachMode, Chunk, End, ImageTarget, Input, PaneNotFound, Scroll, Subscription, Terminals,
    },
};

mod app_dispatch;
mod approval;
mod close;
mod command;
mod graphics_ws;
mod preview;
pub(crate) use preview::slots as preview_slots;
pub(crate) mod pages;
mod search;
mod static_encoding;
use app_dispatch::GatewayAccess;

pub struct App {
    pub(crate) pages: pages::Pages,
    pub app_auth: Mutex<Apps>,
    pub app_admission: IdentityLimit,
    pub lan_app_admission: LanAppAdmission,
    pub proxy_app_admission: AppAdmission<()>,
    pub serve_cli_app_admission: AppAdmission<()>,
    pub serve: crate::plugin::ServeAddressConfig,
    pub serve_cli: Mutex<crate::serve_cli::Runtime>,
    pub auth: Mutex<Auth>,
    pub lan: Mutex<crate::lan::Runtime>,
    pub proxy: Mutex<crate::proxy::Runtime>,
    pub owner_auth: OwnerAuth,
    pub local: LocalApi,
    pub identity_limit: IdentityLimit,
    pub self_cache: SelfCache,
    pub herdr: Herdr,
    pub local_list_failed: AtomicBool,
    pub machines: Arc<Machines>,
    pub sharing: Arc<Sharing>,
    pub home: PathBuf,
    pub pi_dir: PathBuf,
    pub herdr_config: crate::herdr_keys::Location,
    /// Pane previews being read, so polling clients cannot pile up herdr calls.
    pub preview_slots: tokio::sync::Semaphore,
    pub dist: PathBuf,
    pub state_dir: PathBuf,
    pub image_uploads: image::Uploads,
    pub terminals: Terminals,
    pub push: Push,
    pub(crate) app_push: crate::push::relay::PushRelay,
    pub stop: watch::Sender<bool>,
    pub sockets: watch::Sender<()>,
    pub revocations: watch::Sender<u64>,
    pub(crate) graphics: graphics_ws::GraphicsSlot,
}

type Shared = Arc<App>;

const AUTH_BODY_TIMEOUT: Duration = Duration::from_secs(2);

// Small JSON bodies are extracted before the handler decides whether to trust
// the caller. Bound the entire read, not the time between individual chunks.
struct TimedJson<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for TimedJson<T> {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let version = req.version();
        match timeout(AUTH_BODY_TIMEOUT, Json::<T>::from_request(req, state)).await {
            Ok(result) => result
                .map(|Json(value)| Self(value))
                .map_err(IntoResponse::into_response),
            Err(_) => {
                let mut response = error(StatusCode::REQUEST_TIMEOUT, "request_body_timeout");
                // Do not keep an HTTP/1 connection whose body is incomplete.
                if matches!(version, Version::HTTP_10 | Version::HTTP_11) {
                    response
                        .headers_mut()
                        .insert(header::CONNECTION, HeaderValue::from_static("close"));
                }
                Err(response)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Ingress {
    Tailscale,
    Lan,
    Proxy,
    ServeCli,
}

#[derive(Clone)]
struct RequestIngress {
    path: PathKind,
    address: IpAddr,
    authority: String,
}

struct IngressRequest {
    ingress: RequestIngress,
    headers: HeaderMap,
}

impl<S: Sync> FromRequestParts<S> for IngressRequest {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self {
            ingress: parts
                .extensions
                .get::<RequestIngress>()
                .cloned()
                .ok_or_else(unauth)?,
            headers: parts.headers.clone(),
        })
    }
}

impl IngressRequest {
    fn origin(&self) -> String {
        format!("https://{}", self.ingress.authority)
    }

    fn same_origin(&self) -> bool {
        one(&self.headers, "origin").and_then(|origin| origin.strip_prefix("https://"))
            == Some(self.ingress.authority.as_str())
    }

    fn device_token(&self) -> Option<&str> {
        self.headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|cookie| cookie.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find_map(|(name, value)| (name == COOKIE_NAME).then_some(value))
    }
}

const IP_BURST: f64 = 16.0;
const IP_PER_SECOND: f64 = 8.0;
const IP_CONCURRENT: usize = 4;
const IDENTITY_BURST: f64 = 256.0;
const IDENTITY_PER_SECOND: f64 = 128.0;
const IDENTITY_CONCURRENT: usize = 64;
const IP_BUCKETS: usize = 4096;
const IP_IDLE: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(30);
const PONG_TIMEOUT: Duration = Duration::from_secs(10);

struct Bucket {
    last: Instant,
    tokens: f64,
    in_flight: usize,
}

impl Bucket {
    fn new(now: Instant, burst: f64) -> Self {
        Self {
            last: now,
            tokens: burst,
            in_flight: 0,
        }
    }

    fn available(&mut self, now: Instant, burst: f64, rate: f64, concurrency: usize) -> bool {
        let elapsed = now.saturating_duration_since(self.last);
        self.last = self.last.max(now);
        self.tokens = (self.tokens + elapsed.as_secs_f64() * rate).min(burst);
        self.tokens >= 1.0 && self.in_flight < concurrency
    }

    fn acquire(&mut self) {
        self.tokens -= 1.0;
        self.in_flight += 1;
    }
}

pub struct IdentityLimit<K = IpAddr> {
    buckets: Mutex<IdentityBuckets<K>>,
    burst: f64,
    rate: f64,
    concurrency: usize,
}

struct IdentityBuckets<K> {
    global: Bucket,
    peers: HashMap<K, Bucket>,
    next_sweep: Instant,
}

impl<K> Default for IdentityLimit<K> {
    fn default() -> Self {
        Self::new(IDENTITY_BURST, IDENTITY_PER_SECOND, IDENTITY_CONCURRENT)
    }
}

impl<K> IdentityLimit<K> {
    fn new(burst: f64, rate: f64, concurrency: usize) -> Self {
        let now = Instant::now();
        Self {
            buckets: Mutex::new(IdentityBuckets {
                global: Bucket::new(now, burst),
                peers: HashMap::new(),
                next_sweep: now + IP_IDLE,
            }),
            burst,
            rate,
            concurrency,
        }
    }
}

struct IdentityPermit<'a, K: Eq + Hash>(&'a IdentityLimit<K>, Option<K>);

impl<K: Eq + Hash> Drop for IdentityPermit<'_, K> {
    fn drop(&mut self) {
        let mut buckets = self.0.buckets.lock().unwrap();
        buckets.global.in_flight -= 1;
        if let Some(key) = &self.1 {
            buckets.peers.get_mut(key).unwrap().in_flight -= 1;
        }
    }
}

impl<K: Eq + Hash + Clone> IdentityLimit<K> {
    fn admit(&self, key: K, now: Instant) -> Option<IdentityPermit<'_, K>> {
        self.admit_with_key(Some(key), now)
    }

    fn admit_with_key(&self, key: Option<K>, now: Instant) -> Option<IdentityPermit<'_, K>> {
        let mut state = self.buckets.lock().unwrap();
        let IdentityBuckets {
            global,
            peers,
            next_sweep,
        } = &mut *state;
        if !global.available(now, self.burst, self.rate, self.concurrency) {
            return None;
        }
        if let Some(key) = &key {
            if now >= *next_sweep {
                peers.retain(|_, bucket| {
                    bucket.in_flight != 0 || now.saturating_duration_since(bucket.last) < IP_IDLE
                });
                *next_sweep = now + IP_IDLE;
            }
            if peers.len() >= IP_BUCKETS && !peers.contains_key(key) {
                return None;
            }
            let peer = peers
                .entry(key.clone())
                .or_insert_with(|| Bucket::new(now, IP_BURST));
            if !peer.available(now, IP_BURST, IP_PER_SECOND, IP_CONCURRENT) {
                return None;
            }
            peer.acquire();
        }
        global.acquire();
        Some(IdentityPermit(self, key))
    }
}

pub struct AppAdmission<K> {
    pairing: IdentityLimit<K>,
    registered: IdentityLimit<String>,
}

impl<K> Default for AppAdmission<K> {
    fn default() -> Self {
        // Give pairing its own share of the listener's budget. Only a matching
        // registered token can spend the reserved share, not a claimed address.
        Self {
            pairing: IdentityLimit::new(64.0, 32.0, 16),
            registered: IdentityLimit::new(
                IDENTITY_BURST - 64.0,
                IDENTITY_PER_SECOND - 32.0,
                IDENTITY_CONCURRENT - 16,
            ),
        }
    }
}

enum AppAdmissionPermit<'a, K: Eq + Hash> {
    Registered { _permit: IdentityPermit<'a, String> },
    Pairing { _permit: IdentityPermit<'a, K> },
}

impl<K: Eq + Hash + Clone> AppAdmission<K> {
    fn admit(
        &self,
        device: Option<String>,
        peer: Option<K>,
        now: Instant,
    ) -> Option<AppAdmissionPermit<'_, K>> {
        match device {
            Some(id) => self
                .registered
                .admit(id, now)
                .map(|_permit| AppAdmissionPermit::Registered { _permit }),
            None => self
                .pairing
                .admit_with_key(peer, now)
                .map(|_permit| AppAdmissionPermit::Pairing { _permit }),
        }
    }
}

pub struct LanAppAdmission {
    budgets: AppAdmission<IpAddr>,
    upgrades: tokio::sync::Semaphore,
}

impl Default for LanAppAdmission {
    fn default() -> Self {
        Self {
            budgets: AppAdmission::default(),
            upgrades: tokio::sync::Semaphore::new(crate::proxy::MAX_PENDING_UPGRADES),
        }
    }
}

enum IdentityError {
    Unknown,
    Busy,
}

impl IdentityError {
    fn response(self) -> Response {
        match self {
            Self::Unknown => unauth(),
            Self::Busy => {
                let mut response = error(StatusCode::TOO_MANY_REQUESTS, "identity_rate_limited");
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                response
            }
        }
    }
}

impl App {
    async fn lookup_peer(
        &self,
        address: IpAddr,
        owner_cache: Option<&SelfCache>,
    ) -> Result<(NodeIdentity, bool), IdentityError> {
        let _permit = self
            .identity_limit
            .admit(address, Instant::now())
            .ok_or(IdentityError::Busy)?;
        self.local
            .identify(address, owner_cache)
            .await
            .map_err(|_| IdentityError::Unknown)
    }

    async fn identify(
        &self,
        request: &IngressRequest,
    ) -> Result<(Option<NodeIdentity>, Access), IdentityError> {
        if request.ingress.path == PathKind::Lan {
            return Err(IdentityError::Unknown);
        }
        if matches!(request.ingress.path, PathKind::Proxy | PathKind::ServeCli) {
            let access = request.device_token().and_then(|token| {
                let auth = self.auth.lock().unwrap();
                if request.ingress.path == PathKind::ServeCli {
                    auth.check_serve_cli(token, &request.origin())
                } else {
                    auth.check_proxy(token, &request.origin())
                }
            });
            return access
                .map(|id| (None, Access::Device(id)))
                .ok_or(IdentityError::Unknown);
        }
        let generation = self.owner_auth.generation();
        let token = request.device_token();
        if generation.is_none() && token.is_none() {
            return Err(IdentityError::Unknown);
        }
        let (node, owner) = self
            .lookup_peer(
                request.ingress.address,
                generation.map(|_| &self.self_cache),
            )
            .await?;
        let access = match generation {
            Some(generation) if owner && self.owner_auth.generation() == Some(generation) => {
                Some(Access::Owner(generation))
            }
            _ => token.and_then(|token| {
                self.auth
                    .lock()
                    .unwrap()
                    .check(token, &node)
                    .map(Access::Device)
            }),
        };
        Ok((Some(node), access.ok_or(IdentityError::Unknown)?))
    }

    async fn access(&self, request: &IngressRequest) -> Result<Access, IdentityError> {
        self.identify(request).await.map(|(_, access)| access)
    }

    fn active(&self, access: &Access) -> bool {
        self.check_access(access).is_ok()
    }

    fn check_access(&self, access: &Access) -> Result<(), Failure> {
        let active = match access {
            Access::Owner(generation) => self.owner_auth.generation() == Some(*generation),
            Access::Device(id) => self.auth.lock().unwrap().active(id),
            Access::AppDevice(id) => return self.app_auth.lock().unwrap().check_active(id),
        };
        if active {
            Ok(())
        } else {
            Err(Failure::Unauthorized)
        }
    }

    async fn unauthorized(&self, access: &Access) -> Failure {
        let mut revocations = self.revocations.subscribe();
        let mut expiry = time::interval(Duration::from_secs(1));
        loop {
            if let Err(failure) = self.check_access(access) {
                return failure;
            }
            tokio::select! {
                _ = revocations.changed() => {},
                _ = expiry.tick(), if !matches!(access, Access::Owner(_)) => {},
            }
        }
    }

    pub async fn set_owner_auth(self: &Arc<Self>, enabled: bool) -> anyhow::Result<()> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            // Serialize control commands without holding a synchronous policy
            // or device lock across filesystem operations.
            let _change = app.owner_auth.changes.blocking_lock();
            if enabled {
                if app.owner_auth.enabled() {
                    return Ok(());
                }
                app.push.discard_owner_subscriptions().map_err(|_| {
                    anyhow::anyhow!(
                        "could not persist removal of automatic owner push subscriptions"
                    )
                })?;
                app.owner_auth.persist(true)?;
                app.owner_auth.publish(true);
                eprintln!(
                    "Warning: Tailscale owner auto-auth was enabled. {}",
                    crate::owner_auth::RISK
                );
                return Ok(());
            }
            app.owner_auth.publish(false);
            app.notify_revocation();
            let saved = app.owner_auth.persist(false);
            if app.push.discard_owner_subscriptions().is_err() {
                eprintln!("Could not persist removal of automatic owner push subscriptions");
            }
            saved
        })
        .await?
    }

    fn notify_revocation(&self) {
        self.revocations
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    pub fn revoke_device(&self, auth: &mut Auth, id: &str) -> std::io::Result<bool> {
        if !auth.revoke(id)? {
            return Ok(false);
        }
        if self.push.remove_device(id).is_err() {
            eprintln!("Could not persist removal of a revoked device's push subscriptions");
        }
        self.notify_revocation();
        Ok(true)
    }

    pub fn revoke_app(&self, id: &str) -> std::io::Result<bool> {
        let removed = self.app_auth.lock().unwrap().revoke(id)?;
        if removed {
            if self.app_push.remove(&[id]).is_err() {
                eprintln!("Could not persist revoked app push cleanup; will reconcile");
            }
            self.notify_revocation();
        }
        Ok(removed)
    }

    pub fn devices(&self, auth: &Auth) -> Vec<Value> {
        let mut rows: Vec<_> = auth
            .devices()
            .into_iter()
            .map(|row| {
                let mut value = serde_json::to_value(row).unwrap();
                value["kind"] = "web".into();
                value
            })
            .collect();
        rows.extend(self.app_auth.lock().unwrap().devices());
        rows
    }

    fn touch(&self, access: &Access) -> Result<(), Failure> {
        match access {
            Access::AppDevice(id) => self.app_auth.lock().unwrap().use_device(id),
            _ if self.active(access) => Ok(()),
            _ => Err(Failure::Unauthorized),
        }
    }

    pub fn push_device_active(&self, device: &str) -> bool {
        if device.starts_with("owner:") {
            self.owner_auth.enabled()
        } else {
            self.auth.lock().unwrap().active(device)
        }
    }
}

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut inputs = headers.get_all(name).iter();
    let value = inputs.next()?.to_str().ok()?;
    if inputs.next().is_some() {
        return None;
    }
    Some(value)
}

fn authority(headers: &HeaderMap) -> Option<&str> {
    let value = one(headers, "x-forwarded-host")?;
    let parsed = value.parse::<axum::http::uri::Authority>().ok()?;
    let host = parsed.host();
    if !host.ends_with(".ts.net")
        || !host.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
        || value.contains('@')
    {
        return None;
    }
    let suffix = value.strip_prefix(host)?;
    if !suffix.is_empty() && parsed.port_u16().is_none() {
        return None;
    }
    Some(value.strip_suffix(":443").unwrap_or(value))
}

pub fn valid_pair_origin(origin: &str) -> bool {
    let Some(value) = origin.strip_prefix("https://") else {
        return false;
    };
    let Ok(value) = HeaderValue::from_str(value) else {
        return false;
    };
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-host", value);
    authority(&headers).is_some_and(|expected| origin.strip_prefix("https://") == Some(expected))
}

fn tailscale_ingress(headers: &HeaderMap) -> Option<RequestIngress> {
    if headers.contains_key("tailscale-funnel-request")
        || one(headers, "x-forwarded-proto")? != "https"
    {
        return None;
    }
    let authority = authority(headers)?;
    let ip = one(headers, "x-forwarded-for")?.parse::<IpAddr>().ok()?;
    let network = match ip {
        IpAddr::V4(ip) => u32::from(ip) >> 22 == u32::from(Ipv4Addr::new(100, 64, 0, 0)) >> 22,
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    };
    network.then(|| RequestIngress {
        path: PathKind::Tailscale,
        address: ip,
        authority: authority.to_owned(),
    })
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error": {"code": code}}))).into_response()
}
fn unauth() -> Response {
    error(StatusCode::UNAUTHORIZED, "unauthenticated")
}
fn forbidden() -> Response {
    error(StatusCode::FORBIDDEN, "invalid_origin")
}

pub fn router(app: Shared) -> Router {
    Router::new()
        .route("/api/session", get(session))
        .route("/api/local-page", post(pages::issue))
        .route("/api/build", get(build))
        .route("/api/devices/pair", post(pair))
        .route("/api/devices", get(devices))
        .route("/api/devices/{id}", delete(revoke))
        .route("/api/panes", get(panes))
        .route("/api/catalog", get(catalog))
        .route("/api/app/v1/overview", get(overview))
        .route("/api/close", post(close::handle))
        .route("/api/close/preview", post(close::handle))
        .route("/api/approval", post(approval::handle))
        .route("/api/approval/preview", post(approval::preview))
        .route("/api/herdr/command", post(command::handle))
        .route("/api/herdr/keys", get(command::keys))
        .route("/api/hosts", get(hosts))
        .route("/api/machines", get(machine_list))
        .route("/api/machines/refresh", post(machine_refresh))
        .route("/api/machines/{id}/check", post(machine_check))
        .route(
            "/api/machines/{id}/share",
            post(machine_share).delete(machine_unshare),
        )
        .route("/api/keybindings", get(bindings))
        .route("/api/pane/image", post(pane_image))
        .route("/api/pane/preview", get(preview::handle))
        .route("/api/pane/search", post(search::handle))
        .route("/api/push/vapid-public-key", get(push_key))
        .route(
            "/api/push/subscribe",
            post(push_subscribe).delete(push_unsubscribe),
        )
        .route("/api/ws", get(upgrade))
        .route("/api/graphics", get(graphics_ws::upgrade))
        .fallback(static_file)
        .layer(DefaultBodyLimit::max(4 * 1024))
        .layer(middleware::from_fn_with_state(
            app.clone(),
            app_dispatch::dispatch,
        ))
        .layer(middleware::from_fn(accept_ingress))
        .layer(middleware::from_fn(headers))
        .with_state(app)
}

#[derive(Clone, Copy)]
struct IncludeBuildId;

async fn accept_ingress(mut req: axum::extract::Request, next: Next) -> Response {
    // Signed dispatch strips raw headers. Carry only this response preference forward.
    if req.method() == Method::GET
        && req.uri().path() == "/api/session"
        && one(req.headers(), "prefer") == Some("include-build-id")
    {
        req.extensions_mut().insert(IncludeBuildId);
    }
    let rejection = || {
        if app_dispatch::marked(&req) {
            Failure::Unauthorized.response()
        } else {
            unauth()
        }
    };
    match req.extensions().get::<ConnectInfo<Ingress>>() {
        Some(ConnectInfo(Ingress::Tailscale)) => {
            let Some(ingress) = tailscale_ingress(req.headers()) else {
                return rejection();
            };
            req.extensions_mut().insert(ingress);
            next.run(req).await
        }
        Some(ConnectInfo(Ingress::ServeCli)) => {
            let Some(setup) = req.extensions().get::<crate::serve_cli::Setup>() else {
                return rejection();
            };
            let headers = req.headers();
            // The TCP listener is reachable by other local programs. Headers
            // cannot prove that the connection came from Tailscale Serve.
            if headers.contains_key("tailscale-funnel-request") {
                return rejection();
            }
            if one(headers, "host") != Some(setup.authority())
                || req.uri().scheme().is_some()
                || req.uri().authority().is_some()
                || (headers.contains_key(header::ORIGIN)
                    && one(headers, "origin") != Some(setup.origin.as_str()))
            {
                return forbidden();
            }
            let ingress = RequestIngress {
                path: PathKind::ServeCli,
                address: Ipv4Addr::LOCALHOST.into(),
                authority: setup.authority().to_owned(),
            };
            let ignored: Vec<_> = headers
                .keys()
                .filter(|name| {
                    let name = name.as_str();
                    name.starts_with("tailscale-")
                        || name.starts_with("x-forwarded-")
                        || name == "forwarded"
                })
                .cloned()
                .collect();
            for key in ignored {
                req.headers_mut().remove(key);
            }
            req.extensions_mut().insert(ingress);
            next.run(req).await
        }
        Some(ConnectInfo(Ingress::Proxy)) => {
            let Some(proxy) = req.extensions().get::<crate::proxy::Endpoint>().cloned() else {
                return rejection();
            };
            let headers = req.headers();
            if headers
                .keys()
                .any(|key| key.as_str().starts_with("tailscale-"))
            {
                return rejection();
            }
            let host = one(headers, "host").and_then(crate::proxy::canonical_authority);
            // This is an HTTP origin server, not a forward proxy. HTTP/1 absolute-form
            // and HTTP/2 authority cannot override the configured HTTP Host.
            if host.as_deref() != Some(&proxy.authority)
                || req.uri().authority().is_some()
                || (headers.contains_key(header::ORIGIN)
                    && one(headers, "origin") != Some(proxy.origin.as_str()))
            {
                return forbidden();
            }
            let forwarded: Vec<_> = req
                .headers()
                .keys()
                .filter(|key| {
                    key.as_str() == "forwarded" || key.as_str().starts_with("x-forwarded-")
                })
                .cloned()
                .collect();
            for key in forwarded {
                req.headers_mut().remove(key);
            }
            req.extensions_mut().insert(RequestIngress {
                path: PathKind::Proxy,
                address: Ipv4Addr::LOCALHOST.into(),
                authority: proxy.authority,
            });
            next.run(req).await
        }
        Some(ConnectInfo(Ingress::Lan)) => {
            let Some(peer) = req.extensions().get::<crate::lan::Peer>() else {
                return rejection();
            };
            let headers = req.headers();
            let authority = peer.listener.authority();
            if one(headers, "host") != Some(authority.as_str())
                || req.uri().scheme().is_some()
                || req.uri().authority().is_some()
                || headers.keys().any(|key| {
                    let key = key.as_str();
                    key == "forwarded"
                        || key.starts_with("x-forwarded-")
                        || key.starts_with("tailscale-")
                })
            {
                return rejection();
            }
            if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
                return Failure::Origin.response();
            }
            if !app_dispatch::marked(&req) {
                return rejection();
            }
            let ingress = RequestIngress {
                path: PathKind::Lan,
                address: peer.ip,
                authority,
            };
            req.extensions_mut().insert(ingress);
            next.run(req).await
        }
        None => rejection(),
    }
}

async fn headers(req: axum::extract::Request, next: Next) -> Response {
    let api = req.uri().path().starts_with("/api");
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if api {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// Optional gateway features that clients may rely on. Unknown entries are ignored by clients.
const INPUT_PIPELINE: &str = "input-pipeline";
const INPUT_WINDOW: usize = 8;
/// Terminal output (`snapshot`, `pty-data`) may be sent as binary WebSocket messages.
const PTY_BINARY: &str = "pty-binary";
/// Binary output header: one kind byte and a little-endian `u64` connection-relative offset.
const BINARY_HEADER: usize = 9;
const BINARY_SNAPSHOT_WRITER: u8 = 1;
const BINARY_SNAPSHOT_OBSERVER: u8 = 2;
const BINARY_PTY_DATA: u8 = 3;

const CAPABILITIES: &[&str] = &[
    "attach-focus",
    "pi-reply",
    "video-attach",
    "pane-close",
    "pane-close-programs",
    "herdr-commands",
    "herdr-keys",
    "pane-catalog",
    "pane-preview",
    "output-search",
    "approval-review",
    crate::graphics::ZLIB_CAPABILITY,
    graphics_ws::WINDOW_CAPABILITY,
    INPUT_PIPELINE,
    PTY_BINARY,
];

/// Signed app devices only: the shared agent overview, `GET /api/app/v1/overview`.
const OVERVIEW_CAPABILITY: &str = "app-overview";

async fn session(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
    request: IngressRequest,
    node: Option<Extension<NodeIdentity>>,
    include_build_id: Option<Extension<IncludeBuildId>>,
) -> Response {
    if let Access::AppDevice(id) = access {
        let mut data = json!({"role":"app_device","deviceId":id,"capabilities":CAPABILITIES});
        if let Some((gateway, path)) = app.app_auth.lock().unwrap().route(&id) {
            data["gatewayId"] = json!(gateway);
            data["gatewayPath"] = json!(path);
            // The overview names the gateway, so it is offered under the same condition.
            data["capabilities"]
                .as_array_mut()
                .unwrap()
                .extend([json!("gateway-id"), json!(OVERVIEW_CAPABILITY)]);
        }
        // Prefer only controls the response shape after app authentication.
        if include_build_id.is_some() {
            if let Some(build_id) = read_build_id(&app.dist).await {
                data["buildId"] = json!(build_id);
            }
        }
        return Json(data).into_response();
    }
    let access = browser_identity(&app, &request, node.as_ref().map(|node| &node.0), access);
    let can_manage_devices = access.admin(&app.auth.lock().unwrap());
    if access.owner(&app) {
        Json(json!({"role":"owner", "ownerAutoAuth":true, "canManageDevices":can_manage_devices, "capabilities":CAPABILITIES}))
            .into_response()
    } else if let Some(id) = access.device {
        Json(json!({"role":"device", "deviceId":id, "ownerAutoAuth":request.ingress.path == PathKind::Tailscale && app.owner_auth.enabled(), "canManageDevices":can_manage_devices, "capabilities":CAPABILITIES})).into_response()
    } else {
        unauth()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    code: Option<String>,
    secret: Option<String>,
    #[serde(default)]
    label: String,
}

async fn pair(
    State(app): State<Shared>,
    request: IngressRequest,
    TimedJson(input): TimedJson<Pair>,
) -> Response {
    if !request.same_origin() {
        return forbidden();
    }
    let (code, secret) = match (input.code, input.secret) {
        (Some(code), None) => (Some(code), None),
        (None, Some(secret)) => (None, Some(secret)),
        _ => return error(StatusCode::BAD_REQUEST, "invalid_pairing_credential"),
    };
    let ip = request.ingress.address;
    let origin = request.origin();
    let binding = if request.ingress.path == PathKind::ServeCli {
        WebBinding::ServeCli(origin.clone())
    } else if request.ingress.path == PathKind::Proxy {
        WebBinding::Proxy(origin.clone())
    } else {
        match app.lookup_peer(ip, None).await {
            Ok((node, _)) => WebBinding::Node(node),
            Err(err) => return err.response(),
        }
    };
    let result = {
        let mut auth = app.auth.lock().unwrap();
        let now = Instant::now();
        let credential = match (&code, &secret) {
            (Some(code), _) => Credential::Code(ip, code),
            (_, Some(secret)) => Credential::Qr(secret),
            _ => unreachable!(),
        };
        auth.pair_web(binding, credential, &input.label, &origin, now)
    };
    match result {
        Ok(token) => (StatusCode::NO_CONTENT, [(header::SET_COOKIE, format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age={COOKIE_AGE}"))]).into_response(),
        Err(err) => pair_error(err),
    }
}

fn pair_error(err: PairError) -> Response {
    match err {
        PairError::Invalid { attempts_remaining } => (
            StatusCode::UNAUTHORIZED,
            Json(
                json!({"error": {"code": "invalid_code", "attemptsRemaining": attempts_remaining}}),
            ),
        )
            .into_response(),
        PairError::Closed => Failure::Closed.response(),
        PairError::InvalidQr => error(StatusCode::UNAUTHORIZED, "invalid_qr_secret"),
        PairError::Storage => error(StatusCode::SERVICE_UNAVAILABLE, "pairing_unavailable"),
        PairError::RateLimited(seconds) => {
            let mut response = error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
            response.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from_str(&seconds.to_string()).unwrap(),
            );
            response
        }
    }
}

async fn devices(State(app): State<Shared>, request: IngressRequest) -> Response {
    let access = match browser_access(&app, &request).await {
        Ok(access) => access,
        Err(err) => return err.response(),
    };
    let auth = app.auth.lock().unwrap();
    if !access.admin(&auth) {
        return error(StatusCode::FORBIDDEN, "owner_required");
    }
    Json(json!({"devices": app.devices(&auth)})).into_response()
}

async fn revoke(
    State(app): State<Shared>,
    request: IngressRequest,
    Path(id): Path<String>,
) -> Response {
    if !request.same_origin() {
        return forbidden();
    }
    let access = match browser_access(&app, &request).await {
        Ok(access) => access,
        Err(err) => return err.response(),
    };
    let mut auth = app.auth.lock().unwrap();
    if !access.admin(&auth) {
        return error(StatusCode::FORBIDDEN, "owner_required");
    }
    let result = if id.len() == 32 {
        app.revoke_app(&id)
    } else {
        app.revoke_device(&mut auth, &id)
    };
    match result {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => error(StatusCode::NOT_FOUND, "device_not_found"),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "pairing_unavailable"),
    }
}

struct BrowserAccess {
    owner: Option<u64>,
    device: Option<String>,
}

impl BrowserAccess {
    fn owner(&self, app: &App) -> bool {
        self.owner
            .is_some_and(|generation| app.owner_auth.generation() == Some(generation))
    }

    fn admin(&self, auth: &Auth) -> bool {
        self.device.as_deref().is_some_and(|id| auth.is_admin(id))
    }
}

async fn browser_access(
    app: &App,
    request: &IngressRequest,
) -> Result<BrowserAccess, IdentityError> {
    let (node, access) = app.identify(request).await?;
    Ok(browser_identity(app, request, node.as_ref(), access))
}

fn browser_identity(
    app: &App,
    request: &IngressRequest,
    node: Option<&NodeIdentity>,
    access: Access,
) -> BrowserAccess {
    match access {
        Access::Device(id) => BrowserAccess {
            owner: None,
            device: Some(id),
        },
        // Automatic owner authentication is not an administrator mark. The
        // same browser may also present a paired, explicitly promoted cookie.
        Access::Owner(generation) => BrowserAccess {
            owner: Some(generation),
            device: request
                .device_token()
                .and_then(|token| app.auth.lock().unwrap().check(token, node?)),
        },
        Access::AppDevice(_) => BrowserAccess {
            owner: None,
            device: None,
        },
    }
}

fn machine_problem(problem: MachineError) -> Response {
    let status = match problem {
        MachineError::Unknown => StatusCode::NOT_FOUND,
        MachineError::AdminRequired => StatusCode::FORBIDDEN,
        MachineError::CheckBusy => StatusCode::TOO_MANY_REQUESTS,
        MachineError::Policy | MachineError::Catalog => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::CONFLICT,
    };
    (status, Json(json!({"error": problem.report()}))).into_response()
}

async fn machine_list(State(app): State<Shared>, request: IngressRequest) -> Response {
    machine_rows(app, request, false).await
}

async fn machine_refresh(State(app): State<Shared>, request: IngressRequest) -> Response {
    if !request.same_origin() {
        return forbidden();
    }
    machine_rows(app, request, true).await
}

async fn machine_rows(app: Shared, request: IngressRequest, schedule: bool) -> Response {
    let access = match browser_access(&app, &request).await {
        Ok(access) => access,
        Err(err) => return err.response(),
    };
    let admin = access.admin(&app.auth.lock().unwrap());
    if !access.owner(&app) && !admin {
        return machine_problem(MachineError::AdminRequired);
    }
    app.sharing.fresh_catalog(&app.machines).await;
    match app.sharing.list(&app.machines, schedule) {
        Ok(machines) => Json(json!({"canManage": admin, "machines": machines})).into_response(),
        Err(err) => machine_problem(err),
    }
}

async fn machine_check(
    State(app): State<Shared>,
    request: IngressRequest,
    Path(id): Path<String>,
) -> Response {
    if !request.same_origin() {
        return forbidden();
    }
    let access = match browser_access(&app, &request).await {
        Ok(access) => access,
        Err(err) => return err.response(),
    };
    if !access.owner(&app) && !access.admin(&app.auth.lock().unwrap()) {
        return machine_problem(MachineError::AdminRequired);
    }
    let result = app.sharing.check(&app.machines, &id, None).await;
    if !access.owner(&app) && !access.admin(&app.auth.lock().unwrap()) {
        return machine_problem(MachineError::AdminRequired);
    }
    match result {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => machine_problem(err),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmShare {
    confirmed: bool,
    destination: Option<crate::machines::Destination>,
}

async fn machine_share(
    State(app): State<Shared>,
    request: IngressRequest,
    Path(id): Path<String>,
    TimedJson(input): TimedJson<ConfirmShare>,
) -> Response {
    if !request.same_origin() {
        return forbidden();
    }
    let access = match browser_access(&app, &request).await {
        Ok(access) => access,
        Err(err) => return err.response(),
    };
    if !access.admin(&app.auth.lock().unwrap()) {
        return machine_problem(MachineError::AdminRequired);
    }
    let Some(destination) = input.destination.filter(|_| input.confirmed) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": {
            "code": "machine_share_confirmation_required",
            "help": "Review and confirm sharing this SSH target and named session with all paired devices."
        }}))).into_response();
    };
    let checked = match app
        .sharing
        .check(&app.machines, &id, Some(destination))
        .await
    {
        Ok(checked) => checked,
        Err(err) => return machine_problem(err),
    };
    let auth_app = app.clone();
    match app
        .sharing
        .share(app.machines.clone(), checked, move |commit| {
            let auth = auth_app.auth.lock().unwrap();
            if !access.admin(&auth) {
                return Err(MachineError::AdminRequired);
            }
            commit()
        })
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => machine_problem(err),
    }
}

async fn machine_unshare(
    State(app): State<Shared>,
    request: IngressRequest,
    Path(id): Path<String>,
) -> Response {
    if !request.same_origin() {
        return forbidden();
    }
    let access = match browser_access(&app, &request).await {
        Ok(access) => access,
        Err(err) => return err.response(),
    };
    if !access.admin(&app.auth.lock().unwrap()) {
        return machine_problem(MachineError::AdminRequired);
    }
    let auth_app = app.clone();
    match app
        .sharing
        .unshare(app.machines.clone(), &id, move |commit| {
            let auth = auth_app.auth.lock().unwrap();
            if !access.admin(&auth) {
                return Err(MachineError::AdminRequired);
            }
            commit()
        })
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => machine_problem(err),
    }
}

async fn push_key(State(app): State<Shared>, request: IngressRequest) -> Response {
    if let Err(err) = app.access(&request).await {
        return err.response();
    }
    match app.push.public_key() {
        Ok(key) => Json(json!({"publicKey":key})).into_response(),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "push_unavailable"),
    }
}

async fn push_device(app: &App, request: &IngressRequest) -> Result<(String, Access), Response> {
    if !request.same_origin() {
        return Err(forbidden());
    }
    let (node, access) = app
        .identify(request)
        .await
        .map_err(IdentityError::response)?;
    let device = match &access {
        Access::Owner(_) => {
            let node = node.ok_or_else(unauth)?;
            format!("owner:{}:{}", node.user, node.stable_id)
        }
        Access::Device(id) => id.clone(),
        Access::AppDevice(_) => return Err(unauth()),
    };
    Ok((device, access))
}

#[derive(Deserialize)]
struct PushSubscribe {
    subscription: push::Subscription,
    #[serde(default)]
    test: bool,
}

async fn push_subscribe(
    State(app): State<Shared>,
    request: IngressRequest,
    TimedJson(input): TimedJson<PushSubscribe>,
) -> Response {
    let (device, access) = match push_device(&app, &request).await {
        Ok(result) => result,
        Err(err) => return err,
    };
    if !input.subscription.valid() {
        return error(StatusCode::BAD_REQUEST, "invalid_push_subscription");
    }
    let endpoint = input.subscription.endpoint.clone();
    let registered = match &access {
        // Check within the push store transaction: otherwise an old request
        // could register after a disable and its subscription cleanup.
        Access::Owner(generation) => app.push.register(&device, input.subscription, || {
            app.owner_auth.generation() == Some(*generation)
        }),
        Access::Device(id) => {
            let auth = app.auth.lock().unwrap();
            if !auth.active(id) {
                return unauth();
            }
            app.push.register(&device, input.subscription, || true)
        }
        Access::AppDevice(_) => return unauth(),
    };
    match registered {
        Ok(()) => {}
        Err(push::RegisterError::Inactive) => return unauth(),
        Err(push::RegisterError::Conflict) => {
            return error(StatusCode::CONFLICT, "push_subscription_conflict");
        }
        Err(push::RegisterError::Unavailable) => {
            return error(StatusCode::SERVICE_UNAVAILABLE, "push_unavailable");
        }
    }

    if input.test {
        match app
            .push
            .test(&device, &endpoint, |_| app.active(&access))
            .await
        {
            push::Delivery::Sent => {}
            push::Delivery::Gone => return error(StatusCode::GONE, "push_subscription_gone"),
            push::Delivery::Missing => {
                return error(StatusCode::NOT_FOUND, "push_subscription_missing");
            }
            push::Delivery::Failed => return error(StatusCode::BAD_GATEWAY, "push_test_failed"),
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct PushUnsubscribe {
    endpoint: String,
}

async fn push_unsubscribe(
    State(app): State<Shared>,
    request: IngressRequest,
    TimedJson(input): TimedJson<PushUnsubscribe>,
) -> Response {
    let (device, access) = match push_device(&app, &request).await {
        Ok(result) => result,
        Err(err) => return err,
    };
    let auth = app.auth.lock().unwrap();
    let active = match &access {
        Access::Owner(generation) => app.owner_auth.generation() == Some(*generation),
        Access::Device(id) => auth.active(id),
        Access::AppDevice(_) => false,
    };
    if !active {
        return unauth();
    }
    match app.push.remove(&device, &input.endpoint) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "push_unavailable"),
    }
}

/// Reads the local pane list and records whether it failed, for `hosts`.
async fn local_panes(app: &App) -> Result<Vec<Value>, ()> {
    let local = app.herdr.list().await;
    app.local_list_failed
        .store(!matches!(local, Ok(Value::Array(_))), Ordering::Relaxed);
    match local {
        Ok(Value::Array(panes)) => Ok(panes),
        _ => Err(()),
    }
}

fn host_rows(app: &App, local_failed: bool, remote: Vec<Value>) -> Vec<Value> {
    let status = if local_failed || app.herdr.check_socket().is_err() {
        "local_unavailable"
    } else {
        "local"
    };
    let mut hosts = vec![
        json!({"id":"local", "label":app.herdr.label, "platform":Herdr::local_platform(),
        "status":status, "updatedAt":null, "stale":false}),
    ];
    hosts.extend(remote);
    hosts
}

async fn panes(State(app): State<Shared>, _: GatewayAccess) -> Response {
    let local = local_panes(&app).await;
    let remote = app.machines.panes();
    match local {
        Ok(mut panes) => {
            panes.extend(remote);
            Json(panes).into_response()
        }
        _ if !app.machines.hosts().is_empty() => Json(remote).into_response(),
        _ => error(StatusCode::SERVICE_UNAVAILABLE, "herdr_unavailable"),
    }
}

async fn hosts(State(app): State<Shared>, _: GatewayAccess) -> Response {
    let failed = app.local_list_failed.load(Ordering::Relaxed);
    Json(host_rows(&app, failed, app.machines.hosts())).into_response()
}

/// Panes and hosts in one response. Unlike `panes`, a failed local list with
/// no remote hosts is still a 200 with an empty list and `local_unavailable`.
async fn catalog(State(app): State<Shared>, _: GatewayAccess) -> Response {
    let local = local_panes(&app).await;
    let (remote_panes, remote_hosts) = app.machines.catalog();
    Json(catalog_body(&app, local, remote_panes, remote_hosts)).into_response()
}

/// Shared agent overview for signed app devices: the catalog plus the gateway
/// identity and the time the state was read. It reads state only; the dispatcher
/// neither touches the device's last use nor issues a next nonce for it.
async fn overview(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
) -> Response {
    let Access::AppDevice(id) = &access else {
        return unauth();
    };
    if let Err(failure) = app.check_access(&access) {
        return failure.response();
    }
    let identity = app
        .app_auth
        .lock()
        .unwrap()
        .route(id)
        .map(|(gateway, path)| (gateway.to_owned(), path));
    // Without a gateway identity (proxy registrations) the client could not
    // bind the answer to a gateway, so it is refused like an unknown endpoint.
    let Some((gateway_id, gateway_path)) = identity else {
        return Failure::Invalid.response();
    };
    // Taken before reading, so everything reported is at least this recent.
    let observed_us = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64;
    let local = local_panes(&app).await;
    let (remote_panes, remote_hosts) = app.machines.catalog();
    let mut body = catalog_body(&app, local, remote_panes, remote_hosts);
    body["gatewayId"] = json!(gateway_id);
    body["gatewayPath"] = json!(gateway_path);
    body["observedUs"] = json!(observed_us);
    Json(body).into_response()
}

/// The local status comes from this request's own list result, not from the
/// shared flag that a concurrent request may have rewritten meanwhile.
fn catalog_body(
    app: &App,
    local: Result<Vec<Value>, ()>,
    remote_panes: Vec<Value>,
    remote_hosts: Vec<Value>,
) -> Value {
    let failed = local.is_err();
    let mut panes = local.unwrap_or_default();
    panes.extend(remote_panes);
    json!({"panes":panes, "hosts":host_rows(app, failed, remote_hosts)})
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bindings {
    host_id: String,
    path: Option<String>,
}

async fn bindings(
    State(app): State<Shared>,
    _: GatewayAccess,
    Query(query): Query<Bindings>,
) -> Response {
    if query.host_id != "local" {
        return match app.machines.route(&query.host_id) {
            Err(MachineError::Unknown) => error(StatusCode::NOT_FOUND, "unknown_host"),
            _ if query.path.is_some() => {
                error(StatusCode::FORBIDDEN, "remote_keybindings_unsupported")
            }
            _ => Json(json!({"text":null})).into_response(),
        };
    }
    let result = tokio::task::spawn_blocking(move || {
        host::keybindings(&app.pi_dir, &app.home, query.path.as_deref())
    })
    .await;
    match result {
        Ok(Ok(text)) => Json(json!({"text":text})).into_response(),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            error(StatusCode::FORBIDDEN, "path_outside_pi_directory")
        }
        _ => error(StatusCode::INTERNAL_SERVER_ERROR, "keybindings_read_failed"),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImagePane {
    host_id: String,
    terminal_id: String,
    #[serde(default)]
    kind: image::Kind,
}

async fn pane_image(
    State(app): State<Shared>,
    request: IngressRequest,
    GatewayAccess { access, image }: GatewayAccess,
    query: Result<Query<ImagePane>, axum::extract::rejection::QueryRejection>,
    body: Body,
) -> Response {
    let signed = matches!(access, Access::AppDevice(_));
    let Ok(Query(pane)) = query else {
        return error(StatusCode::BAD_REQUEST, "invalid_image_target");
    };
    if pane.terminal_id.is_empty() || pane.terminal_id.len() > 128 {
        return error(StatusCode::BAD_REQUEST, "invalid_image_target");
    }
    let herdr = if pane.host_id == "local" {
        app.herdr.clone()
    } else {
        match app.machines.route(&pane.host_id) {
            Ok(herdr) => herdr,
            Err(err) => return image_error(ImageError::Machine(err)),
        }
    };
    let Some((token, digest)) = image else {
        return error(StatusCode::CONFLICT, "input_not_ready");
    };
    let Some(mut target) = app
        .terminals
        .image_target((&pane.host_id, &herdr), &pane.terminal_id, &token, &access)
        .await
    else {
        return error(StatusCode::CONFLICT, "input_not_ready");
    };
    if !signed && one(&request.headers, "content-type") != Some("application/octet-stream") {
        return image_error(ImageError::InvalidFormat(pane.kind));
    }
    if one(&request.headers, "content-length")
        .and_then(|length| length.parse::<u64>().ok())
        .is_some_and(|length| length > pane.kind.max_bytes() as u64)
    {
        return image_error(ImageError::TooLarge(pane.kind));
    }
    // Bound disk use without allowing one principal to fill every slot.
    let Some(permit) = app.image_uploads.admit(&access) else {
        return error(StatusCode::TOO_MANY_REQUESTS, "image_upload_busy");
    };
    let mut stop = app.stop.subscribe();
    let limit = match pane.kind {
        image::Kind::Image => app.image_uploads.body_timeout,
        image::Kind::Video => image::VIDEO_LIMIT,
    };
    let upload = tokio::select! {
        biased;
        failure = app.unauthorized(&access) => return if failure == Failure::Unavailable { failure.response() } else { unauth() },
        _ = stop.wait_for(|stopped| *stopped) => return error(StatusCode::CONFLICT, "input_not_ready"),
        end = target.end.wait_for(Option::is_some) => return image_error(ImageTarget::ended(end.ok().as_deref().and_then(Option::as_ref))),
        result = image::receive(&app.state_dir, body, pane.kind, signed.then_some(digest), limit, pane.kind.idle()) => match result {
            Ok(upload) => upload,
            Err(error) => return image_error(error),
        },
    };
    let result = target
        .paste(
            &app.state_dir,
            upload,
            permit,
            || app.active(&access) && !*app.stop.borrow(),
            || app.touch(&access),
        )
        .await;
    match result {
        Ok(stored) => {
            Json(json!({"path":stored.path, "usedFallback":stored.used_fallback})).into_response()
        }
        Err(err) => image_error(err),
    }
}

fn image_error(err: ImageError) -> Response {
    let (status, code) = match err {
        ImageError::NotReady => (StatusCode::CONFLICT, "input_not_ready"),
        ImageError::PrefixPending => (StatusCode::CONFLICT, "image_prefix_pending"),
        ImageError::InvalidFormat(kind) => {
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, kind.invalid_format())
        }
        ImageError::TooLarge(kind) => (StatusCode::PAYLOAD_TOO_LARGE, kind.too_large()),
        ImageError::ReadFailed => (StatusCode::BAD_REQUEST, "image_upload_failed"),
        ImageError::Timeout => (StatusCode::REQUEST_TIMEOUT, "image_upload_timeout"),
        ImageError::LowUploadRate => {
            return (
                StatusCode::REQUEST_TIMEOUT,
                Json(json!({"error":{"code":"image_upload_timeout","reason":"low_upload_rate"}})),
            )
                .into_response();
        }
        ImageError::PaneGone => (StatusCode::NOT_FOUND, "image_pane_not_found"),
        ImageError::Storage => (StatusCode::INTERNAL_SERVER_ERROR, "image_storage_failed"),
        ImageError::RemoteStorage => (StatusCode::BAD_GATEWAY, "remote_image_storage_failed"),
        ImageError::RemoteHelper => (StatusCode::BAD_GATEWAY, "remote_image_python_missing"),
        ImageError::Machine(MachineError::Unknown) => {
            (StatusCode::NOT_FOUND, MachineError::Unknown.code())
        }
        ImageError::Machine(err) => (StatusCode::BAD_GATEWAY, err.code()),
        ImageError::Input => (StatusCode::BAD_GATEWAY, "image_input_failed"),
        ImageError::AppAuth(err) => return err.response(),
    };
    error(status, code)
}

const BUILD_META: &str = r#"<meta name="beardr-build" content="">"#;

fn build_id(index: &[u8]) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(index))
}

async fn read_build_id(dist: &std::path::Path) -> Option<String> {
    let index = tokio::fs::read(dist.join("index.html")).await.ok()?;
    Some(build_id(&index))
}

#[derive(Deserialize)]
struct BuildQuery {
    probe: Option<String>,
}

async fn build(
    State(app): State<Shared>,
    request: IngressRequest,
    signed: Option<Extension<GatewayAccess>>,
    Query(query): Query<BuildQuery>,
) -> Response {
    let path = request.ingress.path;
    if matches!(path, PathKind::Proxy | PathKind::ServeCli)
        && query.probe.is_none()
        && signed.is_none()
    {
        if let Err(err) = app.access(&request).await {
            return err.response();
        }
    }
    let Some(id) = read_build_id(&app.dist).await else {
        return error(StatusCode::NOT_FOUND, "build_unavailable");
    };
    if let Some(key) = query.probe {
        let nonce = app
            .auth
            .lock()
            .unwrap()
            .take_probe_for(path, &key, Instant::now());
        return match nonce {
            Some(nonce) => Json(json!({"id": id, "nonce": nonce})).into_response(),
            None => error(StatusCode::NOT_FOUND, "invalid_build_probe"),
        };
    }
    Json(json!({"id": id})).into_response()
}

fn static_cache(path: &std::path::Path) -> &'static str {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .as_bytes();
    // Vite output uses an eight-character base64url hash after a hyphen.
    if path.starts_with("assets")
        && stem.len() > 9
        && stem[stem.len() - 9] == b'-'
        && stem[stem.len() - 8..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

async fn static_file(
    State(app): State<Shared>,
    method: axum::http::Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    use axum::http::Method;
    if !matches!(method, Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let name = uri.path().trim_start_matches('/');
    if name == "api" || name.starts_with("api/") {
        return error(StatusCode::NOT_FOUND, "unknown_endpoint");
    }
    let path = std::path::Path::new(if name.is_empty() { "index.html" } else { name });
    if !path.components().all(
        |part| matches!(part, Component::Normal(name) if !name.to_string_lossy().starts_with('.')),
    ) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mime = match path.extension().and_then(|ext| ext.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("json") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        _ => "application/octet-stream",
    };
    let compressible = static_encoding::is_compressible(path);
    let mut precompressed = None;
    if compressible {
        for candidate in static_encoding::acceptable(&headers) {
            let Ok(bytes) = tokio::fs::read(app.dist.join(candidate.sibling(path))).await else {
                continue;
            };
            // A sibling without its original would serve a path that does not exist.
            if tokio::fs::metadata(app.dist.join(path))
                .await
                .is_ok_and(|meta| meta.is_file())
            {
                precompressed = Some((candidate, bytes));
                break;
            }
        }
    }
    let (encoding, bytes) = match precompressed {
        Some((encoding, bytes)) => (Some(encoding), bytes),
        None => match tokio::fs::read(app.dist.join(path)).await {
            Ok(bytes) => (None, bytes),
            Err(_) => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    static_response(&method, path, mime, bytes, encoding, compressible)
}

fn static_response(
    method: &axum::http::Method,
    path: &std::path::Path,
    mime: &'static str,
    mut bytes: Vec<u8>,
    encoding: Option<static_encoding::Encoding>,
    compressible: bool,
) -> Response {
    if path == std::path::Path::new("index.html") {
        if let Ok(html) = std::str::from_utf8(&bytes) {
            // Hash the exact bytes served by this request, not a later API read.
            let meta = format!(
                r#"<meta name="beardr-build" content="{}">"#,
                build_id(&bytes)
            );
            bytes = html.replacen(BUILD_META, &meta, 1).into_bytes();
        }
    }
    let len = bytes.len().to_string();
    let bytes = if method == axum::http::Method::HEAD {
        Vec::new()
    } else {
        bytes
    };
    let mut response = (
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_LENGTH, &len),
            (header::CACHE_CONTROL, static_cache(path)),
        ],
        bytes,
    )
        .into_response();
    let headers = response.headers_mut();
    if let Some(encoding) = encoding {
        headers.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static(encoding.token()),
        );
    }
    if compressible {
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    response
}

async fn upgrade(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
    ws: WebSocketUpgrade,
) -> Response {
    // Hold a receiver until the upgraded socket has sent its shutdown frame.
    let socket_lifetime = app.sockets.subscribe();
    if *app.stop.borrow() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if let Err(err) = app.touch(&access) {
        return err.response();
    }
    ws.max_message_size(256 * 1024)
        .max_frame_size(256 * 1024)
        .max_write_buffer_size(512 * 1024)
        .on_upgrade(move |socket| async move {
            let _socket_lifetime = socket_lifetime;
            serve_socket(socket, app, access).await;
        })
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ClientMessage {
    Attach {
        #[serde(default)]
        observer_only: bool,
        host_id: String,
        terminal_id: String,
        cols: u16,
        rows: u16,
        #[serde(default = "focus_by_default")]
        focus: bool,
        #[serde(default)]
        input_pipeline: bool,
        #[serde(default)]
        binary_output: bool,
    },
    TakeOver {
        host_id: String,
        terminal_id: String,
        cols: u16,
        rows: u16,
        #[serde(default = "focus_by_default")]
        focus: bool,
        #[serde(default)]
        input_pipeline: bool,
        #[serde(default)]
        binary_output: bool,
    },
    Input {
        id: u32,
        data: String,
    },
    SendKeys {
        id: u32,
        keys: Vec<String>,
    },
    Scroll {
        id: u32,
        scroll: Scroll,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
    PtyAck {
        offset: u64,
    },
    FocusPane,
    Detach,
}

fn focus_by_default() -> bool {
    true
}

fn decode(message: Option<Result<Message, axum::Error>>) -> Result<Option<ClientMessage>, End> {
    match message {
        Some(Ok(Message::Text(text))) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|_| End::Error),
        Some(Ok(Message::Ping(_) | Message::Pong(_))) => Ok(None),
        None | Some(Ok(Message::Close(_))) => Err(End::Normal),
        _ => Err(End::Error),
    }
}

fn dimensions(cols: u16, rows: u16) -> bool {
    (1..=500).contains(&cols) && (1..=300).contains(&rows)
}

async fn send_frame(ws: &mut WebSocket, message: Message) -> Result<(), End> {
    timeout(Duration::from_secs(2), ws.send(message))
        .await
        .map_err(|_| End::Flow)?
        .map_err(|_| End::Normal)
}

async fn send(ws: &mut WebSocket, value: Value) -> Result<(), End> {
    send_frame(ws, Message::Text(value.to_string().into())).await
}

fn binary_frame(kind: u8, offset: u64, bytes: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(BINARY_HEADER + bytes.len());
    frame.push(kind);
    frame.extend_from_slice(&offset.to_le_bytes());
    frame.extend_from_slice(bytes);
    frame
}

/// Sends the attach snapshot. A connection that negotiated `binaryOutput` gets one binary
/// message (even when the replay is empty); every other connection keeps the JSON/Base64 form.
async fn snapshot(ws: &mut WebSocket, sub: &Subscription, binary: bool) -> Result<(), End> {
    let role = if sub.writer_on_join {
        "writer"
    } else {
        "observer"
    };
    if binary {
        let kind = if sub.writer_on_join {
            BINARY_SNAPSHOT_WRITER
        } else {
            BINARY_SNAPSHOT_OBSERVER
        };
        return send_frame(
            ws,
            Message::Binary(binary_frame(kind, sub.replay.offset, &sub.replay.bytes).into()),
        )
        .await;
    }
    send(
        ws,
        json!({"type":"snapshot", "offset":sub.replay.offset, "data":STANDARD.encode(&sub.replay.bytes), "role":role}),
    )
    .await
}

async fn output(ws: &mut WebSocket, binary: bool, chunk: &Chunk) -> Result<(), End> {
    if binary {
        return send_frame(
            ws,
            Message::Binary(binary_frame(BINARY_PTY_DATA, chunk.offset, &chunk.bytes).into()),
        )
        .await;
    }
    send(
        ws,
        json!({"type":"pty-data", "offset":chunk.offset, "data":STANDARD.encode(&chunk.bytes)}),
    )
    .await
}

async fn close(ws: &mut WebSocket, end: End) {
    let (code, reason) = match &end {
        End::Normal => (1000, "normal"),
        End::GatewayStopping => (1001, "gateway-stopping"),
        End::HeartbeatTimeout => (1011, "ping-timeout"),
        End::Unauthenticated => (1008, "unauthenticated"),
        End::AppAuthUnavailable => (1013, "app_auth_unavailable"),
        End::Takeover => (4009, "takeover"),
        End::Flow => (4008, "flow-control"),
        End::Exited(_) => (1000, "pty-exit"),
        End::Busy => (1011, "attach_busy"),
        End::PaneNotFound => (1011, "pane_not_found"),
        End::Machine(error) => (1011, error.code()),
        End::Error => (1011, "error"),
    };
    let msg = match end {
        End::Exited(Some(exit_code)) => {
            Some(json!({"type":"pty-exit", "reason":reason, "exitCode":exit_code}))
        }
        End::GatewayStopping | End::HeartbeatTimeout => None,
        End::Unauthenticated
        | End::AppAuthUnavailable
        | End::Busy
        | End::PaneNotFound
        | End::Machine(_)
        | End::Error => Some(json!({"type":"error", "code":reason})),
        _ => Some(json!({"type":"pty-exit", "reason":reason})),
    };
    // A blocked write should not keep holding a PTY subscription during teardown.
    let _ = timeout(Duration::from_millis(250), async {
        if let Some(msg) = msg {
            let _ = ws.send(Message::Text(msg.to_string().into())).await;
        }
        let _ = ws
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            })))
            .await;
    })
    .await;
}

enum Event {
    Ready,
    Chunk(Chunk),
}

async fn next(
    sub: &Subscription,
    updates: &mut watch::Receiver<u64>,
    ready: bool,
) -> Result<Event, End> {
    loop {
        if let Some(end) = sub.stopped() {
            return Err(end);
        }
        if !ready && sub.ready() {
            return Ok(Event::Ready);
        }
        if let Some(chunk) = sub.next()? {
            return Ok(Event::Chunk(chunk));
        }
        if updates.changed().await.is_err() {
            return Err(End::Error);
        }
    }
}

async fn serve_socket(mut ws: WebSocket, app: Shared, access: Access) {
    let mut stop = app.stop.subscribe();
    let end = tokio::select! {
        // The terminal workers also observe stop, and can end with Normal.
        biased;
        _ = stop.wait_for(|stopped| *stopped) => End::GatewayStopping,
        result = socket(&mut ws, &app, &access) => {
            let end = result.unwrap_or_else(|reason| reason);
            if end == End::Normal && *app.stop.borrow() { End::GatewayStopping } else { end }
        },
    };
    close(&mut ws, end).await;
}

fn input_error_code(error: &anyhow::Error) -> &'static str {
    if error.is::<crate::pi_reply::NotFound>() {
        return "pi_reply_not_found";
    }
    if error
        .downcast_ref::<crate::host::HerdrRejected>()
        .is_some_and(|reply| reply.code == "pane_send_failed")
    {
        "pane_send_failed"
    } else {
        "input_failed"
    }
}

#[derive(Debug)]
struct InputAuthorization(Failure);

impl std::fmt::Display for InputAuthorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "app authorization: {:?}", self.0)
    }
}

impl std::error::Error for InputAuthorization {}

fn authorization_end(failure: Failure) -> End {
    match failure {
        Failure::Unavailable => End::AppAuthUnavailable,
        _ => End::Unauthenticated,
    }
}

async fn socket(ws: &mut WebSocket, app: &Shared, access: &Access) -> Result<End, End> {
    use ClientMessage as C;
    let receive = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(message) = decode(ws.recv().await)? {
                return Ok(message);
            }
        }
    });
    let attach = tokio::select! {
        biased;
        failure = app.unauthorized(access) => return Err(authorization_end(failure)),
        result = receive => result.map_err(|_| End::Error)??,
    };
    let mode = match attach {
        C::TakeOver { .. } => AttachMode::TakeOver,
        C::Attach {
            observer_only: true,
            ..
        } => AttachMode::Observe,
        _ => AttachMode::Normal,
    };
    let (host_id, terminal_id, cols, rows, focus_on_attach, pipeline, binary) = match attach {
        C::Attach {
            observer_only: _,
            host_id,
            terminal_id,
            cols,
            rows,
            focus,
            input_pipeline,
            binary_output,
        }
        | C::TakeOver {
            host_id,
            terminal_id,
            cols,
            rows,
            focus,
            input_pipeline,
            binary_output,
        } => (
            host_id,
            terminal_id,
            cols,
            rows,
            focus,
            input_pipeline,
            binary_output,
        ),
        _ => return Err(End::Error),
    };
    if terminal_id.len() > 128 || !dimensions(cols, rows) {
        return Err(End::Error);
    }
    app.check_access(access).map_err(authorization_end)?;
    let herdr = if host_id == "local" {
        app.herdr.clone()
    } else {
        app.machines.route(&host_id).map_err(End::Machine)?
    };
    let attach = app
        .terminals
        .attach((&host_id, &herdr), &terminal_id, cols, rows, mode);
    let sub = tokio::select! {
        biased;
        failure = app.unauthorized(access) => return Err(authorization_end(failure)),
        result = attach => result,
    }
    .map_err(|error| {
        if let Some(error) = error.downcast_ref::<MachineError>() {
            End::Machine(*error)
        } else if error.is::<PaneNotFound>() {
            End::PaneNotFound
        } else {
            End::Error
        }
    })?;
    sub.bind_principal(access);
    if let Some(end) = sub.stopped() {
        return Err(end);
    }
    let _viewing = app.push.notifications.viewing(&host_id, &terminal_id);
    // A blocked WebSocket send must not stall the shared focus lock. Dropping
    // the set on socket exit cancels the independently polled focus task.
    let mut focus_task = tokio::task::JoinSet::new();
    if focus_on_attach && mode != AttachMode::Observe {
        spawn_view_focus(&mut focus_task, app, access, &sub, true);
    }
    let result = tokio::select! {
        biased;
        failure = app.unauthorized(access) => Err(authorization_end(failure)),
        result = attached_socket(ws, app, access, &sub, pipeline, binary) => result,
    };
    if matches!(result, Err(End::Unauthenticated | End::AppAuthUnavailable)) {
        sub.detach();
    }
    result
}

fn spawn_view_focus(
    tasks: &mut tokio::task::JoinSet<()>,
    app: &Shared,
    access: &Access,
    sub: &Subscription,
    watch_promotion: bool,
) {
    let (app, access) = (app.clone(), access.clone());
    let focus = sub.focus_viewed_tab(watch_promotion, {
        let (app, access) = (app.clone(), access.clone());
        move || app.check_access(&access).is_ok()
    });
    tasks.spawn(async move {
        tokio::select! {
            biased;
            _ = app.unauthorized(&access) => {},
            _ = focus => {},
        }
    });
}

async fn attached_socket(
    ws: &mut WebSocket,
    app: &Shared,
    access: &Access,
    sub: &Subscription,
    pipeline: bool,
    binary: bool,
) -> Result<End, End> {
    use ClientMessage as C;
    snapshot(ws, sub, binary).await?;
    let mut updates = sub.updates.clone();
    let mut ready = false;
    let mut explicit_focus = tokio::task::JoinSet::new();
    let mut heartbeat = time::interval_at(time::Instant::now() + PING_INTERVAL, PING_INTERVAL);
    heartbeat.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    let mut ping: Option<(Bytes, time::Instant)> = None;
    type Pending<'a> = (
        u32,
        Pin<Box<dyn Future<Output = anyhow::Result<Option<u64>>> + Send + 'a>>,
    );
    let mut input: Option<Pending<'_>> = None;
    let mut waiting: VecDeque<(u32, Input, bool)> = VecDeque::new();
    let mut next_id = 1u32;
    loop {
        if let Some(reason) = sub.stopped() {
            return Err(reason);
        }
        app.check_access(access).map_err(authorization_end)?;
        let deadline = ping.as_ref().map(|(_, deadline)| *deadline);
        if deadline.is_some_and(|deadline| time::Instant::now() >= deadline) {
            return Err(End::HeartbeatTimeout);
        }
        if input.is_none() {
            if let Some((id, command, valid)) = waiting.pop_front() {
                if !valid {
                    reject_input(ws, id, "input_not_ready").await?;
                    continue;
                }
                input = Some((
                    id,
                    Box::pin(sub.input(command, || {
                        app.touch(access)
                            .map_err(|err| InputAuthorization(err).into())
                    })),
                ));
            }
        }
        tokio::select! {
            _ = heartbeat.tick(), if deadline.is_none() => {
                let nonce = Bytes::copy_from_slice(&rand::random::<[u8; 8]>());
                send_frame(ws, Message::Ping(nonce.clone())).await?;
                ping = Some((nonce, time::Instant::now() + PONG_TIMEOUT));
            },
            _ = async { match deadline { Some(deadline) => time::sleep_until(deadline).await, None => pending().await } } => {
                return Err(End::HeartbeatTimeout);
            },
            completed = async { match &mut input { Some((id, future)) => (*id, future.await), None => pending().await } } => {
                input = None;
                match completed {
                    (id, Ok(offset)) => {
                        let mut reply = json!({"type":"input-accepted", "id":id});
                        if let Some(offset) = offset { reply["offsetFromBottom"] = offset.into(); }
                        send(ws, reply).await?;
                    },
                    (id, Err(error)) if pipeline => {
                        // Takeover can acquire the input lock while this future is waiting for it.
                        // A retired writer must still see the takeover reason, not an input error.
                        if sub.stopped() == Some(End::Takeover) {
                            return Err(End::Takeover);
                        }
                        if let Some(end) = complete_pipeline_input_error(ws, id, error).await? {
                            return Err(end);
                        }
                    },
                    (_, Err(error)) if error.is::<MachineError>() => return Err(End::Machine(error.downcast::<MachineError>().unwrap())),
                    (id, Err(error)) if error.is::<PaneNotFound>() => {
                        send(ws, json!({"type":"error", "code":"pane_not_found", "id":id})).await?;
                        return Err(End::PaneNotFound);
                    }
                    (id, Err(error)) => send(ws, json!({"type":"error", "code":input_error_code(&error), "id":id})).await?,
                }
            },
            message = ws.recv() => {
                if let Some(Ok(Message::Pong(reply))) = &message {
                    if ping.as_ref().is_some_and(|(nonce, deadline)| nonce == reply && time::Instant::now() < *deadline) {
                        ping = None;
                    }
                }
                let Some(message) = decode(message)? else { continue; };
                app.check_access(access).map_err(authorization_end)?;
                let request = match message {
                    C::Detach => {
                        sub.detach();
                        return Ok(End::Normal);
                    },
                    C::FocusPane => {
                        // Repeated selection needs at most one pending focus operation.
                        while explicit_focus.try_join_next().is_some() {}
                        if explicit_focus.is_empty() {
                            spawn_view_focus(&mut explicit_focus, app, access, sub, false);
                        }
                        None
                    },
                    C::PtyAck { offset } => {
                        if !sub.ack(offset) { return Err(End::Error); }
                        None
                    },
                    C::Input { id, data } => Some((id, Input::Raw(data), ready)),
                    C::SendKeys { id, keys } => {
                        let valid = !keys.is_empty() && keys.len() <= 64 && keys.iter().all(|key| !key.is_empty() && key.len() <= 64);
                        Some((id, Input::Keys(keys), ready && valid))
                    },
                    C::Scroll { id, scroll } => {
                        let valid = ready && scroll.valid();
                        Some((id, Input::Scroll(scroll), valid))
                    },
                    C::Resize { cols, rows } => {
                        // Do not displace an in-flight write; apply resize independently.
                        if ready && sub.ready() && dimensions(cols, rows) {
                            app.touch(access).map_err(authorization_end)?;
                            sub.resize(cols, rows);
                        }
                        None
                    },
                    _ => return Err(End::Error),
                };
                if let Some((id, command, valid)) = request {
                    if pipeline {
                        if id != next_id {
                            return pipeline_violation(ws, id, "input_sequence").await;
                        }
                        if waiting.len() + usize::from(input.is_some()) == INPUT_WINDOW {
                            // Stop polling the active operation before reporting overflow.
                            // Its outcome is unknown, but no queued operation will start.
                            return pipeline_violation(ws, id, "input_window_full").await;
                        }
                        next_id = next_id.wrapping_add(1);
                        waiting.push_back((id, command, valid));
                    } else if valid && input.is_none() && app.active(access) {
                        input = Some((id, Box::pin(sub.input(command, || {
                            app.touch(access).map_err(|err| anyhow::anyhow!("app authorization: {err:?}"))
                        }))));
                    } else {
                        send(ws, json!({"type":"error", "id":id, "code":"input_not_ready"})).await?;
                    }
                }
            },
            event = next(sub, &mut updates, ready) => match event? {
                Event::Ready => {
                    let mut message = json!({"type":"input-ready"});
                    if pipeline { message["inputWindow"] = INPUT_WINDOW.into(); }
                    if let Some(token) = sub.image_token(access) {
                        message["imageToken"] = token.into();
                    }
                    send(ws, message).await?;
                    ready = true;
                },
                Event::Chunk(chunk) => output(ws, binary, &chunk).await?,
            },
        }
    }
}

// Report the oldest input's failure without retrying it. Only failures that
// invalidate the stream stop the queue; validation and execution errors do not.
async fn complete_pipeline_input_error(
    ws: &mut WebSocket,
    id: u32,
    error: anyhow::Error,
) -> Result<Option<End>, End> {
    if let Some(auth) = error.downcast_ref::<InputAuthorization>() {
        return Ok(Some(authorization_end(auth.0)));
    }
    let fatal = if let Some(machine) = error.downcast_ref::<MachineError>() {
        Some((machine.code(), End::Machine(*machine)))
    } else if error.is::<PaneNotFound>() {
        Some(("pane_not_found", End::Normal))
    } else {
        None
    };
    if let Some((code, end)) = fatal {
        send(
            ws,
            json!({"type":"error", "id":id, "code":code, "discardAfter":true}),
        )
        .await?;
        return Ok(Some(end));
    }
    reject_input(ws, id, input_error_code(&error)).await?;
    Ok(None)
}

async fn reject_input(ws: &mut WebSocket, id: u32, code: &str) -> Result<(), End> {
    send(ws, json!({"type":"error", "id":id, "code":code})).await
}

// The offending frame need not be the oldest outstanding input. An active
// write can have an unknown outcome; the waiting queue is never replayed.
async fn pipeline_violation(ws: &mut WebSocket, id: u32, code: &str) -> Result<End, End> {
    send(
        ws,
        json!({"type":"error", "id":id, "code":code, "discardAfter":false}),
    )
    .await?;
    Ok(End::Normal)
}

#[cfg(test)]
pub(crate) mod tests;
