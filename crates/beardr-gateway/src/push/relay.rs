//! Android notifications use the same pane events as Web Push, but never send VAPID requests.
use super::{
    relay_http::{Outcome, Relay},
    relay_store::Store,
    Approval, Notifications, PaneKey, Payload, State, TerminalKey,
};
use crate::{
    app_auth::{profile::hex_form, Apps, Failure},
    omp_alert::Notice,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use futures_util::{stream::FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;

const TTL: Duration = Duration::from_secs(300);
const MAX_EVENTS: usize = 256;
const MAX_ATTEMPTS: u8 = 4;
/// Alerts from omp wait in their own bounded queue, apart from pane state notifications.
const MAX_OMP_ALERTS: usize = 64;
const MAX_OMP_PENDING: usize = 16;

pub(super) fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credentials {
    pub registration_id: String,
    pub send_token: String,
    pub p256dh: String,
    pub auth: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live_updates: bool,
}

impl Credentials {
    pub fn valid(&self) -> bool {
        hex_form(&self.registration_id, 32)
            && hex_form(&self.send_token, 64)
            && self.p256dh.len() == 87
            && self.auth.len() == 22
            && B64.decode(&self.auth).is_ok_and(|auth| auth.len() == 16)
            && B64.decode(&self.p256dh).is_ok_and(|key| {
                key.len() == 65 && key[0] == 4 && p256::PublicKey::from_sec1_bytes(&key).is_ok()
            })
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Link {
    pub host_id: String,
    pub credentials: Credentials,
    pub minute: u64,
    pub count: u8,
    pub not_before: u64,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum RegistrationState {
    None {
        live_updates: bool,
    },
    Linked {
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_at: Option<u64>,
        live_updates: bool,
    },
    NeedsRegistration {
        live_updates: bool,
    },
}

pub(crate) struct PushRelay {
    store: Store,
    relay: Option<Relay>,
}

impl PushRelay {
    pub fn load(directory: &Path) -> Self {
        Self {
            store: Store::load(directory),
            relay: Relay::from_build(),
        }
    }

    #[cfg(test)]
    pub fn for_api_test(directory: &Path, configured: bool) -> Self {
        Self {
            store: Store::load(directory),
            relay: configured.then(|| {
                Relay::local(
                    "http://127.0.0.1:1".parse().unwrap(),
                    reqwest::Client::new(),
                )
            }),
        }
    }

    #[cfg(test)]
    fn with_relay(directory: &Path, relay: Relay) -> Self {
        Self {
            store: Store::load(directory),
            relay: Some(relay),
        }
    }

    pub fn available(&self) -> Result<(), Failure> {
        self.relay
            .as_ref()
            .map(|_| ())
            .ok_or(Failure::PushRelayUnavailable)
    }

    pub fn link(
        &self,
        device: &str,
        host_id: &str,
        credentials: Credentials,
        authorize: impl FnOnce() -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        self.available()?;
        if !credentials.valid() {
            return Err(Failure::Invalid);
        }
        self.store
            .update(|data| {
                // Check while holding the push store lock so a revoke cannot finish cleanup
                // ahead of this PUT. The auth lock is released before writing the file.
                authorize()?;
                if let Some(link) = data.links.get_mut(device) {
                    // A capability change is not a key rotation. Preserve quota and retry state.
                    let mut previous = link.credentials.clone();
                    previous.live_updates = credentials.live_updates;
                    if link.host_id == host_id && previous == credentials {
                        link.credentials = credentials;
                        return Ok(());
                    }
                }
                // The Worker deletes by capability, not ID. Aliasing a capability under two IDs
                // could delete the live registration when the superseded one is cleaned up.
                if data.conflict(&credentials) {
                    return Err(Failure::PushConflict);
                }
                data.remove(device);
                data.links.insert(
                    device.to_owned(),
                    Link {
                        host_id: host_id.to_owned(),
                        credentials,
                        minute: 0,
                        count: 0,
                        not_before: 0,
                    },
                );
                Ok(())
            })
            .map_err(|_| Failure::PushUnavailable)?
    }

    pub fn state(&self, device: &str, now: u64) -> Result<RegistrationState, Failure> {
        self.available()?;
        self.store
            .read(|data| {
                if let Some(link) = data.links.get(device) {
                    let deadline = link.not_before.max(data.paused_until);
                    RegistrationState::Linked {
                        retry_at: (deadline > now).then_some(deadline),
                        live_updates: link.credentials.live_updates,
                    }
                } else if data.needs_registration.contains_key(device) {
                    RegistrationState::NeedsRegistration {
                        live_updates: false,
                    }
                } else {
                    RegistrationState::None {
                        live_updates: false,
                    }
                }
            })
            .map_err(|_| Failure::PushUnavailable)
    }

    pub fn remove(&self, devices: &[&str]) -> io::Result<()> {
        self.store.update(|data| {
            for device in devices {
                data.remove(device);
            }
        })
    }

    pub fn reconcile(&self, apps: &Mutex<Apps>) -> io::Result<()> {
        self.store.update(|data| {
            let Some(active) = apps.lock().unwrap().push_device_ids() else {
                return;
            };
            let inactive: Vec<_> = data
                .links
                .keys()
                .chain(data.needs_registration.keys())
                .filter(|device| !active.contains(*device))
                .cloned()
                .collect();
            for device in inactive {
                data.remove(&device);
            }
        })
    }

    fn claim(&self, device: &str, link: &Link, now: u64) -> io::Result<bool> {
        self.store.update(|data| {
            if data.paused_until > now {
                return false;
            }
            let Some(current) = data
                .links
                .get_mut(device)
                .filter(|row| row.credentials == link.credentials)
            else {
                return false;
            };
            if !current.ready(now) {
                return false;
            }
            if current.minute != now / 60 {
                current.minute = now / 60;
                current.count = 0;
            }
            current.count += 1;
            true
        })
    }

    fn may_send(&self, apps: &Mutex<Apps>, device: &str, link: &Link) -> io::Result<bool> {
        self.store.read(|data| {
            data.links
                .get(device)
                .is_some_and(|current| current.credentials == link.credentials)
                && apps
                    .lock()
                    .unwrap()
                    .push_device(device, &link.host_id)
                    .is_ok()
        })
    }

    fn record(&self, device: &str, link: &Link, outcome: Outcome) -> io::Result<()> {
        self.store.update(|data| {
            if let Outcome::Pause { until, .. } = outcome {
                data.paused_until = data.paused_until.max(until);
            }
            let Some(current) = data
                .links
                .get_mut(device)
                .filter(|row| row.credentials == link.credentials)
            else {
                return;
            };
            match outcome {
                Outcome::Gone => {
                    data.links.remove(device);
                    data.needs_registration
                        .insert(device.to_owned(), link.credentials.registration_id.clone());
                }
                Outcome::Retry { not_before, .. } => {
                    current.not_before = current.not_before.max(not_before)
                }
                _ => {}
            }
        })
    }

    pub async fn run(&self, notifications: &Notifications, apps: &Mutex<Apps>) {
        let Some(relay) = &self.relay else {
            return;
        };
        let mut queues = HashMap::<String, Queue>::new();
        let mut sends = FuturesUnordered::new();
        let mut deleting = HashSet::new();
        let mut deletes = FuturesUnordered::new();
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let now = unix_seconds();
                    let instant = Instant::now();
                    let Ok((links, cleanup, pause)) = self.store.read(|data| (data.links.clone(), data.cleanup.clone(), data.paused_until)) else { continue; };
                    let (events, live, omp) = {
                        let mut observation = notifications.0.lock().unwrap();
                        (observation.app.due(instant), observation.live.due(instant), observation.omp.take_app(instant))
                    };
                    queues.retain(|device, queue| links.get(device).is_some_and(|link| queue.matches(link)));
                    for (device, link) in links {
                        let queue = queues.entry(device.clone()).or_insert_with(|| Queue::new(&link));
                        queue.add(if queue.live_updates { &live } else { &events }, instant);
                        queue.add_omp(&omp);
                        if queue.busy || sends.len() >= 16 || pause > now || !link.ready(now) { continue; }
                        let Some(mut message) = queue.take(instant, now) else { continue; };
                        queue.busy = true;
                        sends.push(async move {
                            if !message.valid(Instant::now()) {
                                return (device, link, Some((message, None)));
                            }
                            if message.ciphertext.is_empty() {
                                if let [event] = &message.events[..] {
                                    if event.state == State::Blocked {
                                        message.approval = notifications
                                            .pending_approval(&event.pane.machine, &event.pane.pane)
                                            .await;
                                    }
                                }
                                let Ok(content) = message.encrypt(&link, now) else {
                                    eprintln!("App push encryption failed");
                                    return (device, link, None);
                                };
                                message.ciphertext = content;
                            }
                            let active = apps.lock().unwrap().push_device(&device, &link.host_id);
                            let Ok(now) = active else { return (device, link, None); };
                            // Keep the durable quota claim separate from app authentication.
                            match self.claim(&device, &link, now) {
                                Ok(true) => {},
                                Ok(false) => return (device, link, Some((message, None))),
                                Err(_) => {
                                    eprintln!("Could not persist app push attempt");
                                    return (device, link, None);
                                }
                            }
                            // Re-check after fsync, before polling the request. A revoke or
                            // replacement during the claim must not start a stale send.
                            if !self.may_send(apps, &device, &link).unwrap_or(false) {
                                return (device, link, None);
                            }
                            if !message.valid(Instant::now()) {
                                return (device, link, Some((message, None)));
                            }
                            message.attempts += 1;
                            let outcome = relay.request(&link.credentials.send_token, Some(&message.ciphertext)).await;
                            (device, link, Some((message, Some(outcome))))
                        });
                    }
                    if pause > now { continue; }
                    for (id, row) in cleanup {
                        if deletes.len() >= 4 { break; }
                        if row.not_before > now || !deleting.insert(id.clone()) { continue; }
                        deletes.push(async move {
                            let result = relay.request(&row.token, None).await;
                            (id, result)
                        });
                    }
                }
                Some((device, link, result)) = sends.next(), if !sends.is_empty() => {
                    if let Some(queue) = queues.get_mut(&device).filter(|q| q.matches(&link)) {
                        queue.busy = false;
                    }
                    let Some((mut message, outcome)) = result else { continue; };
                    if let Some(outcome) = outcome {
                        if self.record(&device, &link, outcome).is_err() {
                            // A definite invalid token or platform pause must not resume sends if
                            // its transition couldn't be saved. Retry persistence before processing.
                            if matches!(outcome, Outcome::Gone | Outcome::Pause { .. }) {
                                while self.record(&device, &link, outcome).is_err() {
                                    eprintln!("Could not persist app push relay decision");
                                    tokio::time::sleep(Duration::from_secs(30)).await;
                                }
                            } else {
                                eprintln!("Could not persist app push relay delay");
                            }
                        }
                        let now = unix_seconds();
                        let (time, reason) = match outcome {
                            Outcome::Accepted => continue,
                            Outcome::Gone => (None, "needs_registration"),
                            Outcome::Reject(reason) => (None, reason),
                            Outcome::Deleted => (None, "unexpected_delete_response"),
                            Outcome::Pause { until, reason } => (Some(until), reason),
                            Outcome::Retry { not_before, reason } => (Some(not_before), reason),
                        };
                        eprintln!("App push relay: {reason}");
                        let Some(time) = time else { continue; };
                        message.not_before = time.max(now.saturating_add(backoff(message.attempts, 30)));
                    }
                    if let Some(queue) = queues.get_mut(&device).filter(|q| q.matches(&link)) {
                        queue.requeue(message, Instant::now());
                    }
                }
                Some((id, outcome)) = deletes.next(), if !deletes.is_empty() => {
                    deleting.remove(&id);
                    if self.store.update(|data| {
                        if let Outcome::Pause { until, .. } = outcome { data.paused_until = data.paused_until.max(until); }
                        if outcome == Outcome::Deleted {
                            data.cleanup.remove(&id);
                        } else if let Some(row) = data.cleanup.get_mut(&id) {
                            row.attempts = row.attempts.saturating_add(1);
                            let deadline = unix_seconds().saturating_add(backoff(row.attempts, 3600));
                            row.not_before = deadline.max(match outcome {
                                Outcome::Retry { not_before, .. } => not_before,
                                Outcome::Pause { until, .. } => until,
                                _ => 0,
                            });
                        }
                    }).is_err() {
                        eprintln!("Could not persist app push cleanup result");
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                }
            }
        }
    }
}

fn backoff(attempt: u8, cap: u64) -> u64 {
    (2u64.pow(u32::from(attempt.min(12))) + rand::random::<u64>() % 3).min(cap)
}

impl Link {
    fn ready(&self, now: u64) -> bool {
        now >= self.not_before
            && (now / 60 > self.minute || (now / 60 == self.minute && self.count < 10))
    }
}

#[derive(Default)]
pub(super) struct Events(Vec<(Event, bool)>);

#[derive(Clone)]
pub(super) struct Event {
    pub pane: PaneKey,
    pub terminal: TerminalKey,
    pub state: State,
    title: String,
    changed_us: u64,
    due: Instant,
    cancelled: Arc<AtomicBool>,
}

impl Event {
    fn valid(&self, now: Instant) -> bool {
        !self.cancelled.load(Ordering::Acquire) && now < self.due + TTL
    }
}

impl Events {
    pub fn cancel(&mut self, remove: impl Fn(&Event) -> bool) {
        self.0.retain(|(event, _)| {
            if !remove(event) {
                return true;
            }
            event.cancelled.store(true, Ordering::Release);
            false
        });
    }

    pub fn track(
        &mut self,
        pane: &PaneKey,
        terminal: &TerminalKey,
        title: &str,
        state: State,
        due: Instant,
    ) {
        if self.0.len() >= MAX_EVENTS {
            // Keep input requests ahead of completions when pane churn fills the queue.
            let index = self
                .0
                .iter()
                .position(|(event, _)| event.state == State::Done);
            if index.is_none() && state == State::Done {
                return;
            }
            self.0
                .remove(index.unwrap_or(0))
                .0
                .cancelled
                .store(true, Ordering::Release);
        }
        self.0.push((
            Event {
                pane: pane.clone(),
                terminal: terminal.clone(),
                state,
                title: title.into(),
                changed_us: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_micros() as u64,
                due,
                cancelled: Arc::default(),
            },
            false,
        ));
    }

    pub fn working(&self, pane: &PaneKey) -> bool {
        self.0
            .iter()
            .any(|(event, _)| event.pane == *pane && event.state == State::Working)
    }

    // A start may already be on a phone. Invalidate queued copies, then send a
    // silent removal, never a completion, when viewing or losing the pane.
    pub fn dismiss(&mut self, remove: impl Fn(&Event) -> bool) {
        let mut active = Vec::new();
        self.0.retain(|(event, delivered)| {
            if event.state == State::Other || !remove(event) {
                return true;
            }
            event.cancelled.store(true, Ordering::Release);
            if *delivered && event.state == State::Working {
                active.push(event.clone());
            }
            false
        });
        for event in active {
            self.track(
                &event.pane,
                &event.terminal,
                &event.title,
                State::Other,
                Instant::now(),
            );
        }
    }

    fn due(&mut self, now: Instant) -> Vec<Event> {
        // Keep the pane identity until the phone's timeout, not the message itself.
        self.0.retain(|(event, delivered)| {
            event.valid(now)
                || (*delivered
                    && event.state == State::Working
                    && now < event.due + Duration::from_secs(3600))
        });
        self.0
            .iter_mut()
            .filter_map(|(event, delivered)| {
                if *delivered || event.due > now {
                    return None;
                }
                *delivered = true;
                Some(event.clone())
            })
            .collect()
    }
}

/// One validated omp alert. It is never tied to a pane's viewing or state, only to its TTL.
pub(super) struct OmpAlert {
    notice: Notice,
    created: Instant,
}

impl OmpAlert {
    fn valid(&self, now: Instant) -> bool {
        now < self.created + TTL
    }

    /// Independent tag, no approval; an empty pane means the alert has no pane to open.
    pub(super) fn payload(&self) -> Payload {
        let pane = (!self.notice.pane.is_empty()).then(|| self.notice.pane.clone());
        Payload {
            title: self.notice.title.clone(),
            body: self.notice.body,
            tag: self.notice.tag.clone(),
            machine_id: pane.as_ref().map(|_| "local".to_owned()),
            pane_id: pane,
            approval: None,
        }
    }
}

#[derive(Default)]
pub(super) struct OmpAlerts {
    web: VecDeque<Arc<OmpAlert>>,
    app: VecDeque<Arc<OmpAlert>>,
}

impl OmpAlerts {
    pub fn push(&mut self, notice: Notice, now: Instant) {
        let alert = Arc::new(OmpAlert {
            notice,
            created: now,
        });
        for queue in [&mut self.web, &mut self.app] {
            if queue.len() == MAX_OMP_ALERTS {
                queue.pop_front();
            }
        }
        self.web.push_back(alert.clone());
        self.app.push_back(alert);
    }

    pub fn take_web(&mut self, now: Instant, limit: usize, due: &mut Vec<Payload>) {
        while due.len() < limit {
            let Some(alert) = self.web.pop_front() else {
                break;
            };
            if alert.valid(now) {
                due.push(alert.payload());
            }
        }
    }

    fn take_app(&mut self, now: Instant) -> VecDeque<Arc<OmpAlert>> {
        self.app.retain(|alert| alert.valid(now));
        std::mem::take(&mut self.app)
    }
}

struct Queue {
    registration: String,
    live_updates: bool,
    busy: bool,
    pending: HashMap<PaneKey, Event>,
    retry: Option<Message>,
    omp: VecDeque<Arc<OmpAlert>>,
    omp_retry: Option<Message>,
}

impl Queue {
    fn matches(&self, link: &Link) -> bool {
        self.registration == link.credentials.registration_id
            && self.live_updates == link.credentials.live_updates
    }

    fn new(link: &Link) -> Self {
        Self {
            registration: link.credentials.registration_id.clone(),
            live_updates: link.credentials.live_updates,
            busy: false,
            pending: HashMap::new(),
            retry: None,
            omp: VecDeque::new(),
            omp_retry: None,
        }
    }

    fn add_omp(&mut self, alerts: &VecDeque<Arc<OmpAlert>>) {
        for alert in alerts {
            if self.omp.len() == MAX_OMP_PENDING {
                self.omp.pop_front();
            }
            self.omp.push_back(alert.clone());
        }
    }

    fn add(&mut self, events: &[Event], now: Instant) {
        self.pending.retain(|_, event| event.valid(now));
        for event in events {
            self.pending.insert(event.pane.clone(), event.clone());
        }
    }

    fn restore(&mut self, message: Message, now: Instant) {
        // Retain the newest pending event for each pane. A new summary needs new ciphertext.
        for event in message.events.into_iter().filter(|event| event.valid(now)) {
            self.pending.entry(event.pane.clone()).or_insert(event);
        }
    }

    fn requeue(&mut self, message: Message, now: Instant) {
        if message.omp.is_some() {
            // Retry the same ciphertext until the alert's TTL or the attempt limit.
            if message.valid(now) && message.attempts < MAX_ATTEMPTS {
                self.omp_retry = Some(message);
            }
        } else if !message.valid(now) {
            self.restore(message, now);
        } else if message.attempts < MAX_ATTEMPTS {
            self.retry = Some(message);
        }
    }

    fn input_waiting(&self, now: Instant) -> bool {
        self.pending
            .values()
            .any(|event| event.valid(now) && event.state == State::Blocked)
            || self.retry.as_ref().is_some_and(|retry| {
                retry.valid(now)
                    && retry
                        .events
                        .iter()
                        .any(|event| event.state == State::Blocked)
            })
    }

    fn take_omp(&mut self, now: Instant, wall: u64) -> Option<Message> {
        if let Some(retry) = self.omp_retry.take() {
            if retry.valid(now) {
                if retry.not_before > wall {
                    self.omp_retry = Some(retry);
                    return None;
                }
                return Some(retry);
            }
        }
        self.omp.retain(|alert| alert.valid(now));
        Some(Message {
            events: Vec::new(),
            omp: Some(self.omp.pop_front()?),
            approval: None,
            ciphertext: String::new(),
            attempts: 0,
            not_before: 0,
        })
    }

    fn take(&mut self, now: Instant, wall: u64) -> Option<Message> {
        // A pane waiting for input still goes ahead of an omp alert.
        if !self.input_waiting(now) {
            if let Some(message) = self.take_omp(now, wall) {
                return Some(message);
            }
        }
        self.take_pane(now, wall)
            .or_else(|| self.take_omp(now, wall))
    }

    fn take_pane(&mut self, now: Instant, wall: u64) -> Option<Message> {
        if let Some(retry) = self.retry.take() {
            let preempt = retry
                .events
                .iter()
                .all(|event| event.state != State::Blocked)
                && self
                    .pending
                    .values()
                    .any(|event| event.valid(now) && event.state == State::Blocked);
            if !retry.valid(now) || preempt {
                self.restore(retry, now);
            } else if retry.not_before <= wall {
                return Some(retry);
            } else {
                self.retry = Some(retry);
                return None;
            }
        }
        if self.pending.is_empty() {
            return None;
        }
        self.pending.retain(|_, event| event.valid(now));
        let events = if self.live_updates {
            // A summary cannot replace individual ongoing notifications.
            let key = self
                .pending
                .values()
                .min_by_key(|event| {
                    (
                        event.state != State::Blocked,
                        event.state == State::Working,
                        event.due,
                    )
                })?
                .pane
                .clone();
            vec![self.pending.remove(&key)?]
        } else {
            self.pending
                .drain()
                .map(|(_, event)| event)
                .collect::<Vec<_>>()
        };
        (!events.is_empty()).then_some(Message {
            events,
            omp: None,
            approval: None,
            ciphertext: String::new(),
            attempts: 0,
            not_before: 0,
        })
    }
}

struct Message {
    events: Vec<Event>,
    omp: Option<Arc<OmpAlert>>,
    approval: Option<Approval>,
    ciphertext: String,
    attempts: u8,
    not_before: u64,
}

impl Message {
    fn valid(&self, now: Instant) -> bool {
        self.events.iter().all(|event| event.valid(now))
            && self.omp.as_ref().is_none_or(|alert| alert.valid(now))
    }

    fn payload(&self) -> Payload {
        if let Some(alert) = &self.omp {
            return alert.payload();
        }
        let blocked = self
            .events
            .iter()
            .filter(|event| event.state == State::Blocked)
            .count();
        if let [event] = &self.events[..] {
            let PaneKey { machine, pane } = &event.pane;
            Payload {
                title: event.title.clone(),
                body: match event.state {
                    State::Working => "작업 중입니다",
                    State::Blocked => "입력을 기다립니다",
                    State::Done => "작업이 끝났습니다",
                    State::Other => "알림 닫기",
                },
                tag: format!("{machine}/{pane}"),
                machine_id: Some(machine.clone()),
                pane_id: Some(pane.clone()),
                approval: if blocked > 0 {
                    self.approval.clone()
                } else {
                    None
                },
            }
        } else {
            Payload {
                title: format!(
                    "beardr · {}개 pane",
                    if blocked > 0 {
                        blocked
                    } else {
                        self.events.len()
                    }
                ),
                body: if blocked > 0 {
                    "입력을 기다립니다"
                } else {
                    "작업이 끝났습니다"
                },
                tag: "beardr-summary".into(),
                machine_id: None,
                pane_id: None,
                approval: None,
            }
        }
    }

    fn encrypt(&self, link: &Link, now: u64) -> anyhow::Result<String> {
        let plaintext = Plaintext {
            alert: self.payload(),
            state: self
                .events
                .first()
                .filter(|_| link.credentials.live_updates)
                .map(|event| match event.state {
                    State::Working => "working",
                    State::Blocked => "blocked",
                    State::Done => "done",
                    State::Other => "cancel",
                }),
            changed_us: self
                .events
                .first()
                .filter(|_| link.credentials.live_updates)
                .map(|event| event.changed_us),
            host_id: &link.host_id,
            sent_at: now,
            nonce: crate::image::random_hex::<16>(),
        };
        let raw = encrypt_record(&link.credentials, &serde_json::to_vec(&plaintext)?)?;
        Ok(B64.encode(raw))
    }
}

#[derive(Serialize)]
struct Plaintext<'a> {
    #[serde(flatten)]
    alert: Payload,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    changed_us: Option<u64>,
    host_id: &'a str,
    sent_at: u64,
    nonce: String,
}

fn encrypt_record(credentials: &Credentials, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
    let encrypted = ece::encrypt(
        &B64.decode(&credentials.p256dh)?,
        &B64.decode(&credentials.auth)?,
        plaintext,
    )?;
    anyhow::ensure!(
        encrypted.len() <= 3000,
        "app push ciphertext exceeds Worker limit"
    );
    Ok(encrypted)
}

#[cfg(test)]
mod tests;
