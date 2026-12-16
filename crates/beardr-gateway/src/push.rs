use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use futures_util::{stream, StreamExt};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use reqwest::{redirect::Policy, Client, StatusCode, Url};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::{sync::Semaphore, time::Instant};
use web_push::{
    ContentEncoding, SubscriptionInfo, Urgency, VapidSignatureBuilder, WebPushMessageBuilder,
};

mod panes;
pub(crate) mod relay;
pub(crate) mod relay_http;
mod relay_store;
#[cfg(test)]
mod tests;

pub use panes::watch_local;
pub(crate) use panes::RemoteStatuses;

const LIMIT: usize = 128;
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Serialize, Deserialize)]
struct Vapid {
    private_key: String,
    public_key: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Keys {
    p256dh: String,
    auth: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Subscription {
    pub endpoint: String,
    keys: Keys,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Stored {
    device_id: String,
    subscription: Subscription,
    revision: String,
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match crate::state_file::read_private(path)? {
        Some(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        None => Ok(None),
    }
}

fn write_json(path: &Path, data: &impl Serialize) -> Result<()> {
    // NamedTempFile is 0600 on Unix. Rename so a partial write cannot rotate keys
    // or leave the persisted subscription list unreadable.
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("push state directory")?)?;
    serde_json::to_writer(temp.as_file_mut(), data)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn allowed_endpoint(endpoint: &str) -> bool {
    let Ok(url) = Url::parse(endpoint) else {
        return false;
    };
    // Only browser push services. This prevents the authenticated API from
    // making requests to arbitrary hosts or to services on the gateway LAN.
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.path() != "/"
        && url.as_str() == endpoint
        && url.host_str().is_some_and(|host| {
            matches!(
                host,
                "fcm.googleapis.com" | "updates.push.services.mozilla.com" | "web.push.apple.com"
            ) || host.ends_with(".notify.windows.com")
        })
}

impl Subscription {
    pub fn valid(&self) -> bool {
        self.endpoint.len() <= 2048 && allowed_endpoint(&self.endpoint) && self.valid_keys()
    }

    fn valid_keys(&self) -> bool {
        B64.decode(&self.keys.auth).is_ok_and(|key| key.len() == 16)
            && B64
                .decode(&self.keys.p256dh)
                .is_ok_and(|key| key.len() == 65 && p256::PublicKey::from_sec1_bytes(&key).is_ok())
    }
}

pub struct Push {
    directory: PathBuf,
    store: Mutex<Store>,
    client: Client,
    requests: Semaphore,
    pub notifications: Arc<Notifications>,
}

struct Store {
    vapid: Option<Vapid>,
    subscriptions: Vec<Stored>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegisterError {
    Inactive,
    Conflict,
    Unavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Sent,
    Gone,
    Missing,
    Failed,
}

impl Push {
    pub fn load(directory: &Path) -> Result<Self> {
        let vapid: Option<Vapid> =
            read_json(&directory.join("vapid.json")).context("read VAPID key")?;
        if let Some(vapid) = &vapid {
            let key = VapidSignatureBuilder::from_base64_no_sub(&vapid.private_key)
                .map_err(|_| anyhow::anyhow!("invalid VAPID private key"))?;
            ensure!(
                B64.encode(key.get_public_key()) == vapid.public_key,
                "VAPID key pair does not match"
            );
        }
        let subscriptions: Vec<Stored> = read_json(&directory.join("push-subscriptions.json"))
            .context("read push subscriptions")?
            .unwrap_or_default();
        ensure!(
            subscriptions.is_empty() || vapid.is_some(),
            "missing VAPID key for existing push subscriptions"
        );
        ensure!(
            subscriptions.len() <= LIMIT
                && subscriptions.iter().all(|row| row.subscription.valid()),
            "invalid stored push subscriptions"
        );
        Ok(Self {
            directory: directory.into(),
            store: Mutex::new(Store {
                vapid,
                subscriptions,
            }),
            client: Client::builder()
                .https_only(!cfg!(test))
                .redirect(Policy::none())
                .no_proxy()
                .timeout(DELIVERY_TIMEOUT)
                .build()?,
            requests: Semaphore::new(16),
            notifications: Arc::default(),
        })
    }

    pub fn load_for_gateway(directory: &Path, owner_auto_auth: bool) -> Result<Self> {
        let push = Self::load(directory)?;
        if !owner_auto_auth && push.discard_owner_subscriptions().is_err() {
            eprintln!("Could not persist removal of automatic owner push subscriptions");
        }
        Ok(push)
    }

    pub fn public_key(&self) -> Result<String> {
        let mut store = self.store.lock().unwrap();
        if store.vapid.is_none() {
            let private = p256::SecretKey::random(&mut rand::rngs::OsRng);
            let vapid = Vapid {
                private_key: B64.encode(private.to_bytes()),
                public_key: B64.encode(private.public_key().to_encoded_point(false).as_bytes()),
            };
            write_json(&self.directory.join("vapid.json"), &vapid)?;
            store.vapid = Some(vapid);
        }
        Ok(store.vapid.as_ref().unwrap().public_key.clone())
    }

    fn update<T>(
        &self,
        modify: impl FnOnce(&mut Vec<Stored>) -> Result<T, RegisterError>,
    ) -> Result<T, RegisterError> {
        let mut store = self.store.lock().unwrap();
        let mut next = store.subscriptions.clone();
        let result = modify(&mut next)?;
        if next != store.subscriptions {
            write_json(&self.directory.join("push-subscriptions.json"), &next)
                .map_err(|_| RegisterError::Unavailable)?;
            store.subscriptions = next;
        }
        Ok(result)
    }

    pub fn register(
        &self,
        device_id: &str,
        subscription: Subscription,
        active: impl FnOnce() -> bool,
    ) -> Result<(), RegisterError> {
        self.public_key().map_err(|_| RegisterError::Unavailable)?;
        self.update(|rows| {
            if !active() {
                return Err(RegisterError::Inactive);
            }
            let endpoint = &subscription.endpoint;
            if let Some(index) = rows
                .iter()
                .position(|row| &row.subscription.endpoint == endpoint)
            {
                if rows[index].device_id != device_id {
                    return Err(RegisterError::Conflict);
                }
                rows.remove(index);
            }
            if rows.len() >= LIMIT {
                return Err(RegisterError::Unavailable);
            }
            rows.push(Stored {
                device_id: device_id.to_owned(),
                subscription,
                revision: crate::image::random_hex::<16>(),
            });
            Ok(())
        })
    }

    pub fn remove(&self, device: &str, endpoint: &str) -> Result<(), RegisterError> {
        self.update(|rows| {
            rows.retain(|row| row.device_id != device || row.subscription.endpoint != endpoint);
            Ok(())
        })
    }

    pub fn remove_device(&self, device: &str) -> Result<(), RegisterError> {
        self.update(|rows| {
            rows.retain(|row| row.device_id != device);
            Ok(())
        })
    }

    pub fn discard_owner_subscriptions(&self) -> Result<(), RegisterError> {
        self.update(|rows| {
            rows.retain(|row| !row.device_id.starts_with("owner:"));
            Ok(())
        })
    }

    pub async fn test(
        &self,
        device: &str,
        endpoint: &str,
        active: impl Fn(&str) -> bool,
    ) -> Delivery {
        let row = self
            .store
            .lock()
            .unwrap()
            .subscriptions
            .iter()
            .find(|row| row.device_id == device && row.subscription.endpoint == endpoint)
            .cloned();
        let Some(row) = row else {
            return Delivery::Missing;
        };
        self.deliver(
            row,
            &Payload {
                title: "beardr".into(),
                body: "알림을 켰습니다",
                tag: "beardr-test".into(),
                machine_id: None,
                pane_id: None,
                approval: None,
            },
            active,
        )
        .await
    }

    async fn deliver(
        &self,
        row: Stored,
        payload: &Payload,
        active: impl Fn(&str) -> bool,
    ) -> Delivery {
        let Ok(_permit) = self.requests.acquire().await else {
            return Delivery::Failed;
        };
        if !active(&row.device_id) || !self.store.lock().unwrap().subscriptions.contains(&row) {
            return Delivery::Missing;
        }
        let private = self
            .store
            .lock()
            .unwrap()
            .vapid
            .as_ref()
            .map(|vapid| vapid.private_key.clone());
        let Some(private) = private else {
            return Delivery::Failed;
        };
        let status = match encrypted_message(&row.subscription, payload, &private) {
            Ok(request) => {
                let (parts, body) = request.into_parts();
                self.client
                    .post(parts.uri.to_string())
                    .headers(parts.headers)
                    .body(body)
                    .send()
                    .await
                    .map(|response| response.status())
                    .ok()
            }
            Err(_) => None,
        };
        match status {
            Some(status) if status.is_success() => Delivery::Sent,
            Some(StatusCode::NOT_FOUND | StatusCode::GONE) => {
                // An old in-flight response must not delete a newer registration.
                if self
                    .update(|rows| {
                        rows.retain(|entry| *entry != row);
                        Ok(())
                    })
                    .is_err()
                {
                    eprintln!("Could not persist removal of an expired push subscription");
                    return Delivery::Failed;
                }
                Delivery::Gone
            }
            _ => {
                eprintln!(
                    "Web Push delivery failed: {}",
                    status.map_or_else(|| "no response".into(), |value| value.to_string())
                );
                Delivery::Failed
            }
        }
    }

    pub async fn run(&self, active: impl Fn(&str) -> bool + Sync + Copy) {
        // The caller cancels this future on shutdown and drops all sends.
        let mut deliveries = stream::FuturesUnordered::new();
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick(), if deliveries.len() < 8 => {
                    let now = Instant::now();
                    for payload in self.notifications.take_due(now, 8 - deliveries.len()) {
                        let rows = self.store.lock().unwrap().subscriptions.clone();
                        deliveries.push(async move {
                            let payload = &payload;
                            stream::iter(rows).for_each_concurrent(4, |row| async move {
                                self.deliver(row, payload, active).await;
                            }).await;
                        });
                    }
                }
                _ = deliveries.next(), if !deliveries.is_empty() => {}
            }
        }
    }
}

fn encrypted_message(
    subscription: &Subscription,
    payload: &Payload,
    private: &str,
) -> Result<axum::http::Request<Vec<u8>>> {
    let info = SubscriptionInfo::new(
        &subscription.endpoint,
        &subscription.keys.p256dh,
        &subscription.keys.auth,
    );
    let mut signature = VapidSignatureBuilder::from_base64(private, &info)?;
    signature.add_claim("sub", "https://github.com/zerodice0/beardr");
    signature.add_claim(
        "aud",
        Url::parse(&subscription.endpoint)?
            .origin()
            .ascii_serialization(),
    );
    let mut message = WebPushMessageBuilder::new(&info);
    let bytes = serde_json::to_vec(payload)?;
    message.set_payload(ContentEncoding::Aes128Gcm, &bytes);
    message.set_vapid_signature(signature.build()?);
    message.set_ttl(300);
    if payload.pane_id.is_some() {
        message.set_urgency(Urgency::High);
    }
    // web-push 0.11 uses http 0.2; the gateway and its HTTPS client use http 1.
    let request = web_push::request_builder::build_request::<Vec<u8>>(message.build()?);
    let mut converted = axum::http::Request::post(request.uri().to_string());
    for (name, value) in request.headers() {
        converted = converted.header(name.as_str(), value.as_bytes());
    }
    Ok(converted.body(request.into_body())?)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Payload {
    title: String,
    body: &'static str,
    tag: String,
    machine_id: Option<String>,
    pane_id: Option<String>,
    /// Present only when the pane's agent reported a live approval request.
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: Option<Approval>,
}

/// What the app needs to ask for one request's content. It carries neither the content nor
/// a review token. `v` marks the review flow: an app that expects only the identifier and the
/// expiry rejects the row instead of offering decisions that skip the content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Approval {
    v: u8,
    request_id: String,
    expires_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Blocked,
    Done,
    Working,
    Other,
}

impl State {
    fn parse(value: Option<&str>) -> Self {
        match value {
            Some("blocked") => Self::Blocked,
            Some("done") => Self::Done,
            Some("working") => Self::Working,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct PaneKey {
    machine: String,
    pane: String,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct TerminalKey {
    machine: String,
    terminal: String,
}

struct Waiting {
    pane: PaneKey,
    terminal: TerminalKey,
    state: State,
    deadline: Instant,
    title: String,
}

#[derive(Default)]
struct Observation {
    /// herdr socket of the gateway's own host; keys the approval sockets of its panes.
    local_socket: Option<PathBuf>,
    waiting: Vec<Waiting>,
    viewers: HashMap<TerminalKey, usize>,
    app: relay::Events,
    live: relay::Events,
    /// Alerts from omp. Viewing, pane state changes and forgotten machines never touch them.
    omp: relay::OmpAlerts,
}

#[derive(Default)]
pub struct Notifications(Mutex<Observation>);

pub struct Viewing<'a> {
    notifications: &'a Notifications,
    key: TerminalKey,
}

impl Drop for Viewing<'_> {
    fn drop(&mut self) {
        let mut state = self.notifications.0.lock().unwrap();
        if let Some(count) = state.viewers.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                state.viewers.remove(&self.key);
            }
        }
    }
}

impl Notifications {
    pub(crate) fn set_local_socket(&self, socket: &Path) {
        self.0.lock().unwrap().local_socket = Some(socket.to_owned());
    }

    /// Queues an already validated omp alert for Web Push and the Android relay.
    pub(crate) fn omp_alert(&self, notice: crate::omp_alert::Notice) {
        self.0.lock().unwrap().omp.push(notice, Instant::now());
    }

    /// The request the pi extension of a local pane is waiting on, asked at send time.
    async fn pending_approval(&self, machine: &str, pane: &str) -> Option<Approval> {
        let directory = crate::approval::directory()?;
        self.pending_approval_in(&directory, machine, pane).await
    }

    async fn pending_approval_in(
        &self,
        directory: &Path,
        machine: &str,
        pane: &str,
    ) -> Option<Approval> {
        let socket = {
            let state = self.0.lock().unwrap();
            (machine == "local")
                .then(|| state.local_socket.clone())
                .flatten()?
        };
        let path = crate::approval::socket_path(directory, &socket, pane);
        let pending = crate::approval::pending(&path).await?;
        Some(Approval {
            v: 2,
            request_id: pending.request_id,
            expires_at_ms: pending.expires_at_ms,
        })
    }

    /// What Web Push would send now for omp alerts, as the app-visible JSON payloads.
    #[cfg(test)]
    pub(crate) fn take_omp_for_test(&self) -> Vec<serde_json::Value> {
        self.take_due(Instant::now(), 32)
            .iter()
            .map(|payload| serde_json::to_value(payload).unwrap())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn is_viewing(&self, machine: &str, terminal: &str) -> bool {
        self.0.lock().unwrap().viewers.contains_key(&TerminalKey {
            machine: machine.into(),
            terminal: terminal.into(),
        })
    }

    pub fn viewing(&self, machine: &str, terminal: &str) -> Viewing<'_> {
        let key = TerminalKey {
            machine: machine.into(),
            terminal: terminal.into(),
        };
        let mut state = self.0.lock().unwrap();
        *state.viewers.entry(key.clone()).or_insert(0) += 1;
        state.waiting.retain(|item| item.terminal != key);
        state.app.cancel(|item| item.terminal == key);
        state.live.dismiss(|item| item.terminal == key);
        Viewing {
            notifications: self,
            key,
        }
    }

    fn transition(
        &self,
        pane: PaneKey,
        terminal: TerminalKey,
        title: String,
        next: State,
        now: Instant,
    ) {
        let mut state = self.0.lock().unwrap();
        // A new turn makes a pending completion alert stale. Leaving blocked
        // also means the pane no longer needs input for that alert.
        state.waiting.retain(|item| {
            item.pane != pane
                || (item.state != State::Blocked
                    && !matches!(next, State::Working | State::Blocked))
        });
        state.app.cancel(|item| item.pane == pane);
        if next == State::Other || state.viewers.contains_key(&terminal) {
            state
                .live
                .dismiss(|item| item.pane == pane && item.state != State::Done);
            return;
        }
        let working = state.live.working(&pane);
        state.live.cancel(|item| item.pane == pane);
        let seconds = match next {
            State::Blocked => 10,
            State::Done => 60,
            State::Working | State::Other => 0,
        };
        let deadline = now + Duration::from_secs(seconds);
        state.live.track(
            &pane,
            &terminal,
            &title,
            next,
            if working { now } else { deadline },
        );
        if next != State::Working {
            state.app.track(&pane, &terminal, &title, next, deadline);
            state.waiting.push(Waiting {
                pane,
                terminal,
                title,
                state: next,
                deadline,
            });
        }
    }

    pub fn forget(&self, machine: &str) {
        let mut state = self.0.lock().unwrap();
        state.waiting.retain(|item| item.pane.machine != machine);
        state.app.cancel(|item| item.pane.machine == machine);
        state.live.dismiss(|item| item.pane.machine == machine);
    }

    pub fn clear_blocked(&self, machine: &str, pane: Option<&str>) {
        let mut state = self.0.lock().unwrap();
        state.waiting.retain(|item| {
            item.pane.machine != machine
                || pane.is_some_and(|pane| item.pane.pane != pane)
                || item.state != State::Blocked
        });
        state.live.dismiss(|item| {
            item.pane.machine == machine
                && pane.is_none_or(|pane| item.pane.pane == pane)
                && matches!(item.state, State::Working | State::Blocked)
        });
        state.app.cancel(|item| {
            item.pane.machine == machine
                && pane.is_none_or(|pane| item.pane.pane == pane)
                && item.state == State::Blocked
        });
    }

    fn take_due(&self, now: Instant, limit: usize) -> Vec<Payload> {
        let mut state = self.0.lock().unwrap();
        let mut due = Vec::new();
        // Reserve at most one slot before pane notifications, then fill spare slots.
        if limit > 0 {
            state.omp.take_web(now, 1, &mut due);
        }
        state.waiting.retain(|item| {
            if item.deadline > now || due.len() >= limit {
                return true;
            }
            let PaneKey { machine, pane } = &item.pane;
            due.push(Payload {
                title: item.title.clone(),
                body: match item.state {
                    State::Blocked => "입력을 기다립니다",
                    _ => "작업이 끝났습니다",
                },
                tag: format!("{machine}/{pane}"),
                machine_id: Some(machine.clone()),
                pane_id: Some(pane.clone()),
                approval: None,
            });
            false
        });
        state.omp.take_web(now, limit, &mut due);
        due
    }
}
