use super::*;
use crate::{
    app_auth::{
        self,
        profile::{self, Key, Route, Signed},
        Binding, Connection, Failure,
    },
    auth::{Credential, PairFailure},
};
use axum::{body::Bytes, extract::Request};
use http_body_util::BodyExt;
use serde::Deserializer;

#[derive(Clone)]
pub(super) struct GatewayAccess {
    pub access: Access,
    pub image: Option<(String, [u8; 32])>,
}

impl<S: Sync> FromRequestParts<S> for GatewayAccess {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Response> {
        parts.extensions.get::<Self>().cloned().ok_or_else(unauth)
    }
}

pub(super) fn marked(req: &Request) -> bool {
    req.uri().path() == "/api/app/v1"
        || req.uri().path().starts_with("/api/app/v1/")
        || profile::marked(req.headers())
}

pub(super) async fn dispatch(State(app): State<Shared>, mut req: Request, next: Next) -> Response {
    if marked(&req) {
        return match signed(&app, req, next).await {
            Ok(response) => app_auth::app_headers(response),
            Err(failure) => failure.response(),
        };
    }
    let (access_required, origin_required) = match req.uri().path() {
        "/api/session" | "/api/panes" | "/api/hosts" | "/api/catalog" | "/api/keybindings"
        | "/api/herdr/keys" | "/api/pane/preview" => (true, false),
        "/api/ws"
        | "/api/graphics"
        | "/api/pane/image"
        | "/api/pane/search"
        | "/api/close"
        | "/api/close/preview"
        | "/api/herdr/command"
        | "/api/local-page"
        | "/api/approval"
        | "/api/approval/preview" => (true, true),
        _ => (false, false),
    };
    // Session also checks an explicitly marked web cookie when the owner
    // policy takes precedence. Share that lookup instead of doing it twice.
    if access_required {
        let Ok(web) = IngressRequest::from_request_parts(&mut req_parts(&req), &()).await else {
            return unauth();
        };
        if origin_required && !web.same_origin() {
            return forbidden();
        }
        let (node, access) = match app.identify(&web).await {
            Ok(result) => result,
            Err(err) => return err.response(),
        };
        if matches!(req.uri().path(), "/api/session" | "/api/local-page") {
            if let Some(node) = node {
                req.extensions_mut().insert(node);
            }
        }
        let image = (req.uri().path() == "/api/pane/image")
            .then(|| {
                one(&web.headers, profile::IMAGE_TOKEN)
                    .filter(|value| value.len() == 32)
                    .map(|value| (value.to_owned(), [0; 32]))
            })
            .flatten();
        req.extensions_mut().insert(GatewayAccess { access, image });
    }
    next.run(req).await
}

fn req_parts(req: &Request) -> Parts {
    let (mut parts, _) = Request::new(Body::empty()).into_parts();
    parts.extensions = req.extensions().clone();
    parts.headers = req.headers().clone();
    parts
}

async fn read(mut body: Body, limit: usize) -> Result<Bytes, Failure> {
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let data = frame
            .map_err(|_| Failure::Invalid)?
            .into_data()
            .map_err(|_| Failure::Invalid)?;
        if data.len() > limit - bytes.len() {
            return Err(Failure::TooLarge(false));
        }
        bytes.extend_from_slice(&data);
    }
    Ok(bytes.into())
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Purpose {
    Pair,
    Request,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Challenge {
    purpose: Purpose,
    #[serde(default, deserialize_with = "present_string")]
    public_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairInput {
    #[serde(default, deserialize_with = "present_string")]
    secret: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    code: Option<String>,
    #[serde(default)]
    label: String,
    public_key: String,
}

fn present_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

async fn signed(app: &App, req: Request, next: Next) -> Result<Response, Failure> {
    let (mut parts, body) = req.into_parts();
    let signed = Signed::parse(&parts.method, &parts.uri, &parts.headers)?;
    let ingress = parts
        .extensions
        .get::<RequestIngress>()
        .cloned()
        .ok_or(Failure::Unauthorized)?;
    let origin = format!("https://{}", ingress.authority);
    if signed.origin != origin {
        return Err(Failure::Unauthorized);
    }
    let path = ingress.path;
    let now = Instant::now();
    let mut source_permit = None;
    let mut proxy_permit = None;
    let mut lan_permit = None;
    let mut _lan_upgrade = None;
    let binding = match path {
        PathKind::Tailscale => {
            source_permit = Some(
                app.app_admission
                    .admit(ingress.address, now)
                    .ok_or(Failure::Limited(1))?,
            );
            // The Serve configuration must route this canonical origin to the UID-checked socket.
            let backend = app.state_dir.join("http.sock");
            if !crate::plugin::app_origin(&app.local, &backend, &ingress.authority).await {
                return Err(Failure::Unauthorized);
            }
            let (node, _) =
                app.lookup_peer(ingress.address, None)
                    .await
                    .map_err(|err| match err {
                        IdentityError::Busy => Failure::IdentityLimited,
                        _ => Failure::Unauthorized,
                    })?;
            parts.extensions.insert(node.clone());
            Binding::Tailscale {
                origin: origin.clone(),
                node,
            }
        }
        PathKind::Lan => {
            let peer = parts
                .extensions
                .get::<crate::lan::Peer>()
                .ok_or(Failure::Unauthorized)?;
            let binding = Binding::Lan {
                spki: peer.listener.spki.clone(),
            };
            let device = app
                .app_auth
                .lock()
                .unwrap()
                .admission_device(&signed, &binding);
            lan_permit = Some(
                app.lan_app_admission
                    .budgets
                    .admit(device.as_ref().ok().cloned().flatten(), Some(peer.ip), now)
                    .ok_or(Failure::Limited(1))?,
            );
            let device = device?;
            if signed.route == Route::Socket {
                // Only a token matching a LAN registration can spend an upgrade slot.
                device.ok_or(Failure::Unauthorized)?;
                _lan_upgrade = Some(
                    app.lan_app_admission
                        .upgrades
                        .try_acquire()
                        .map_err(|_| Failure::Limited(1))?,
                );
            }
            binding
        }
        PathKind::Proxy | PathKind::ServeCli => {
            let (binding, budget) = if path == PathKind::ServeCli {
                (
                    Binding::ServeCli {
                        origin: origin.clone(),
                    },
                    &app.serve_cli_app_admission,
                )
            } else {
                (
                    Binding::Proxy {
                        origin: origin.clone(),
                    },
                    &app.proxy_app_admission,
                )
            };
            let device = app
                .app_auth
                .lock()
                .unwrap()
                .admission_device(&signed, &binding)?;
            proxy_permit = Some(budget.admit(device, None, now).ok_or(Failure::Limited(1))?);
            binding
        }
    };
    let connection = Connection {
        binding,
        origin,
        ip: ingress.address,
    };
    let (bytes, body) = if signed.route == Route::Image {
        (Bytes::new(), body)
    } else {
        let limit = if matches!(
            signed.route,
            Route::Challenge | Route::Pair | Route::PushPut | Route::Action
        ) {
            profile::BODY_LIMIT
        } else {
            0
        };
        let bytes = timeout(AUTH_BODY_TIMEOUT, read(body, limit))
            .await
            .map_err(|_| Failure::Invalid)??;
        (bytes, Body::empty())
    };
    let pair: Option<PairInput> = if signed.route == Route::Pair {
        Some(serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)?)
    } else {
        None
    };
    let challenge: Option<Challenge> = if signed.route == Route::Challenge {
        Some(serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)?)
    } else {
        None
    };
    let key = if let Some(pair) = &pair {
        Some(Key::parse(&pair.public_key)?)
    } else if let Some(challenge) = &challenge {
        match (
            &challenge.purpose,
            &challenge.public_key,
            &signed.token_hash,
        ) {
            (Purpose::Pair, Some(key), None) => Some(Key::parse(key)?),
            (Purpose::Request, None, Some(_)) => None,
            _ => return Err(Failure::Invalid),
        }
    } else {
        None
    };
    let scope = app
        .app_auth
        .lock()
        .unwrap()
        .verify(&signed, connection, key.as_ref())?;
    if signed.route != Route::Image {
        signed.verify_digest(&bytes)?;
    }
    drop((source_permit, proxy_permit, lan_permit));
    match signed.route {
        Route::Challenge => {
            let auth = (scope.device.is_none()).then(|| app.auth.lock().unwrap());
            if auth.as_ref().is_some_and(|auth| {
                !auth.pairing_open(path, &scope.connection.origin, Instant::now())
            }) {
                return Err(Failure::Closed);
            }
            Ok(Json(
                app.app_auth
                    .lock()
                    .unwrap()
                    .challenge(scope, &signed.nonce)?,
            )
            .into_response())
        }
        Route::Pair => {
            let pair = pair.unwrap();
            let credential = match (&pair.secret, &pair.code) {
                (Some(secret), None) => Credential::Qr(secret),
                (None, Some(code)) => Credential::Code(scope.connection.ip, code),
                _ => return Err(Failure::Invalid),
            };
            let mut auth = app.auth.lock().unwrap();
            let now = Instant::now();
            if !auth.pairing_open(path, &scope.connection.origin, now) {
                return Err(Failure::Closed);
            }
            let result = auth.pair_with(
                path,
                credential,
                &scope.connection.origin,
                true,
                now,
                |_| {
                    app.app_auth
                        .lock()
                        .unwrap()
                        .register(&scope, key.unwrap(), &pair.label)
                },
            );
            match result {
                Ok(registration) => Ok((StatusCode::CREATED, Json(registration)).into_response()),
                Err(PairFailure::Credential(err)) => Ok(super::pair_error(err)),
                Err(PairFailure::Commit(err)) => Err(err),
            }
        }
        Route::SelfRevoke => {
            let id = scope.device.as_deref().ok_or(Failure::Unauthorized)?;
            if !app.revoke_app(id).map_err(|_| Failure::Unavailable)? {
                return Err(Failure::Unauthorized);
            }
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Route::PushPut | Route::PushGet | Route::PushDelete => {
            let id = scope.device.as_deref().ok_or(Failure::Unauthorized)?;
            let mut apps = app.app_auth.lock().unwrap();
            let now = apps.push_device(id, &scope.host)?;
            app.app_push.available()?;
            let credentials = (signed.route == Route::PushPut)
                .then(|| serde_json::from_slice::<crate::push::relay::Credentials>(&bytes))
                .transpose()
                .map_err(|_| Failure::Invalid)?;
            if credentials.as_ref().is_some_and(|row| !row.valid()) {
                return Err(Failure::Invalid);
            }
            apps.use_device(id)?;
            drop(apps);
            let mut response = match signed.route {
                Route::PushPut => {
                    app.app_push
                        .link(id, &scope.host, credentials.unwrap(), || {
                            app.app_auth
                                .lock()
                                .unwrap()
                                .push_device(id, &scope.host)
                                .map(|_| ())
                        })?;
                    StatusCode::NO_CONTENT.into_response()
                }
                Route::PushGet => Json(app.app_push.state(id, now)?).into_response(),
                Route::PushDelete => {
                    app.app_push
                        .remove(&[id])
                        .map_err(|_| Failure::PushUnavailable)?;
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => unreachable!(),
            };
            if let Some(nonce) = app.app_auth.lock().unwrap().next(scope) {
                response
                    .headers_mut()
                    .insert("beardr-next-nonce", HeaderValue::from_str(&nonce).unwrap());
            }
            Ok(response)
        }
        Route::Read | Route::Overview | Route::Socket | Route::Image | Route::Action => {
            let id = scope.device.as_deref().ok_or(Failure::Unauthorized)?;
            let gateway = GatewayAccess {
                access: Access::AppDevice(id.to_owned()),
                image: signed.image_token.map(|token| (token, signed.digest)),
            };
            parts.extensions.insert(gateway);
            // Preserve only the WebSocket handshake fields for socket
            // extraction. The other handlers receive signed values, not headers.
            parts.headers.retain(|name, _| {
                signed.route == Route::Socket
                    && matches!(
                        name.as_str(),
                        "connection" | "upgrade" | "sec-websocket-key" | "sec-websocket-version"
                    )
            });
            let body = if signed.route == Route::Action {
                parts.headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                Body::from(bytes)
            } else {
                body
            };
            let mut response = next.run(Request::from_parts(parts, body)).await;
            // The overview is a pure read: it is not a use of the device and
            // leaves no unused nonce behind.
            if response.status().is_success() && signed.route != Route::Overview {
                let mut apps = app.app_auth.lock().unwrap();
                if signed.route == Route::Read {
                    apps.use_device(id)?;
                }
                if let Some(nonce) = apps.next(scope) {
                    response
                        .headers_mut()
                        .insert("beardr-next-nonce", HeaderValue::from_str(&nonce).unwrap());
                }
            }
            Ok(response)
        }
    }
}
