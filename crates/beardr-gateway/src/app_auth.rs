use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::host::NodeIdentity;
mod clock;
pub mod profile;
use clock::{Clock, Sample};
use profile::{Key, Signed};

pub const IDLE: u64 = 90 * 24 * 60 * 60;
const MAX_DEVICES: usize = 128;
const NONCE_TTL: u64 = 60;
const REPLAY_TTL: u64 = 61;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Invalid,
    InvalidKey,
    Digest,
    Origin,
    Unauthorized,
    Nonce,
    Skew(u64),
    Closed,
    Limited(u64),
    Unavailable,
    PairingUnavailable,
    PushRelayUnavailable,
    PushUnavailable,
    PushConflict,
    IdentityLimited,
    TooLarge(bool),
    MediaType(bool),
    VideoTooLarge,
    InvalidVideoFormat,
}

impl Failure {
    pub fn response(self) -> Response {
        use Failure::*;
        let (status, code) = match self {
            Invalid => (400, "invalid_app_request"),
            InvalidKey => (400, "invalid_device_key"),
            Digest => (400, "app_body_digest_mismatch"),
            Origin => (403, "invalid_origin"),
            Unauthorized => (401, "unauthenticated"),
            Nonce => (401, "app_nonce_invalid"),
            Skew(_) => (401, "app_clock_skew"),
            Closed => (403, "pairing_not_open"),
            Limited(_) => (429, "app_rate_limited"),
            IdentityLimited => (429, "identity_rate_limited"),
            Unavailable => (503, "app_auth_unavailable"),
            PairingUnavailable => (503, "pairing_unavailable"),
            PushRelayUnavailable => (503, "push_relay_unavailable"),
            PushUnavailable => (503, "push_registration_unavailable"),
            PushConflict => (409, "push_registration_conflict"),
            TooLarge(true) => (413, "image_too_large"),
            TooLarge(false) => (413, "invalid_app_request"),
            MediaType(true) => (415, "invalid_image_format"),
            MediaType(false) => (415, "invalid_app_request"),
            VideoTooLarge => (413, crate::image::Kind::Video.too_large()),
            InvalidVideoFormat => (415, crate::image::Kind::Video.invalid_format()),
        };
        let mut body = json!({"error":{"code":code}});
        if let Skew(now) = self {
            body["error"]["server_time"] = now.into();
        }
        let mut response = (StatusCode::from_u16(status).unwrap(), Json(body)).into_response();
        if let Some(wait) = match self {
            Limited(wait) => Some(wait),
            IdentityLimited => Some(1),
            _ => None,
        } {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(wait));
        }
        app_headers(response)
    }
}

pub fn app_headers(mut response: Response) -> Response {
    if response.status() == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Beardr"));
    }
    response
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Binding {
    Tailscale { origin: String, node: NodeIdentity },
    Lan { spki: String },
    Proxy { origin: String },
    ServeCli { origin: String },
}

#[derive(Clone)]
pub struct Connection {
    pub binding: Binding,
    pub origin: String,
    pub ip: IpAddr,
}

impl Connection {
    fn same_source(&self, other: &Self) -> bool {
        match (&self.binding, &other.binding) {
            (Binding::Tailscale { node: a, .. }, Binding::Tailscale { node: b, .. }) => a == b,
            (Binding::Lan { .. }, Binding::Lan { .. }) => self.ip == other.ip,
            (Binding::Proxy { .. }, Binding::Proxy { .. })
            | (Binding::ServeCli { .. }, Binding::ServeCli { .. }) => true,
            _ => false,
        }
    }
    fn same_listener(&self, other: &Self) -> bool {
        self.origin == other.origin
            && std::mem::discriminant(&self.binding) == std::mem::discriminant(&other.binding)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    id: String,
    token_hash: [u8; 32],
    public_key: String,
    host: String,
    binding: Binding,
    label: String,
    created_at: u64,
    last_used_at: u64,
    #[serde(skip)]
    observed: u64,
}

#[derive(Clone)]
pub struct Scope {
    pub connection: Connection,
    pub host: String,
    pub keyid: String,
    pub device: Option<String>,
}

impl Scope {
    fn matches(&self, other: &Self) -> bool {
        self.connection.same_listener(&other.connection)
            && self.connection.binding == other.connection.binding
            && self.host == other.host
            && self.keyid == other.keyid
            && self.device == other.device
    }
    fn quota(&self, other: &Self) -> bool {
        match &self.device {
            Some(_) => self.device == other.device,
            None => {
                self.connection.same_listener(&other.connection)
                    && self.connection.same_source(&other.connection)
            }
        }
    }
}

struct Nonce {
    scope: Scope,
    expires: Duration,
    response: bool,
}

#[derive(Default)]
struct Table {
    unused: HashMap<String, Nonce>,
    replay: Vec<(String, Nonce)>,
}

impl Table {
    fn expire(&mut self, now: Duration) {
        self.unused.retain(|_, row| row.expires > now);
        self.replay.retain(|(_, row)| row.expires > now);
    }

    fn next(&mut self, scope: Scope, now: Duration, response: bool) -> Result<String, Failure> {
        let quota = self.unused.values().filter(|row| scope.quota(&row.scope));
        if quota.clone().count() >= 8
            || (response && quota.filter(|row| row.response).count() >= 4)
            || (scope.device.is_none() && self.unused.len() >= 1024)
        {
            return Err(Failure::Limited(NONCE_TTL));
        }
        loop {
            let mut bytes = [0; 24];
            OsRng.fill_bytes(&mut bytes);
            let nonce = URL_SAFE_NO_PAD.encode(bytes);
            if let std::collections::hash_map::Entry::Vacant(slot) =
                self.unused.entry(nonce.clone())
            {
                slot.insert(Nonce {
                    scope,
                    expires: now + Duration::from_secs(NONCE_TTL),
                    response,
                });
                return Ok(nonce);
            }
        }
    }

    fn challenge(&mut self, scope: Scope, nonce: &str, now: Duration) -> Result<String, Failure> {
        self.expire(now);
        if self
            .replay
            .iter()
            .any(|(value, row)| nonce == value && scope.matches(&row.scope))
        {
            return Err(Failure::Nonce);
        }
        if self
            .replay
            .iter()
            .filter(|(_, row)| scope.quota(&row.scope))
            .count()
            >= 64
            || (scope.device.is_none() && self.replay.len() >= 1024)
        {
            return Err(Failure::Limited(REPLAY_TTL));
        }
        let next = self.next(scope.clone(), now, false)?;
        self.replay.push((
            nonce.to_owned(),
            Nonce {
                scope,
                expires: now + Duration::from_secs(REPLAY_TTL),
                response: false,
            },
        ));
        Ok(next)
    }

    fn take(&mut self, scope: &Scope, nonce: &str, now: Duration) -> Result<(), Failure> {
        if self
            .unused
            .get(nonce)
            .is_some_and(|row| row.expires > now && scope.matches(&row.scope))
        {
            self.unused.remove(nonce);
            Ok(())
        } else {
            Err(Failure::Nonce)
        }
    }

    fn remove(&mut self, id: &str) {
        self.unused
            .retain(|_, row| row.scope.device.as_deref() != Some(id));
        self.replay
            .retain(|(_, row)| row.scope.device.as_deref() != Some(id));
    }
}

// A non-secret routing hint, never an authentication credential. Do not replace
// an unreadable or malformed identity, or disclose it through proxy sessions.
fn gateway_id(state: &Path) -> io::Result<String> {
    let path = state.join("gateway-id");
    if !path.try_exists()? {
        let mut next = tempfile::NamedTempFile::new_in(state)?;
        next.write_all(crate::image::random_hex::<32>().as_bytes())?;
        next.as_file().sync_all()?;
        match next.persist_noclobber(&path) {
            Ok(_) => File::open(state)?.sync_all()?,
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(err.error),
        }
    }
    let meta = path.symlink_metadata()?;
    if meta.is_file() && meta.len() == 64 {
        let value = std::fs::read_to_string(path)?;
        if value.len() == 64
            && value
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Ok(value);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

pub struct Apps {
    gateway_id: Option<String>,
    path: PathBuf,
    records: Option<Vec<Record>>,
    clock: Clock,
    pending_expiry: Option<HashSet<String>>,
    pair: Table,
    request: Table,
}

impl Apps {
    pub fn load(state: &Path) -> Self {
        let path = state.join("app-devices.json");
        let records = match File::open(&path) {
            Ok(file) if file.metadata().is_ok_and(|m| m.len() <= 1024 * 1024) => {
                serde_json::from_reader::<_, Vec<Record>>(file).ok()
            }
            Ok(_) => None,
            Err(err) if err.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
            Err(_) => None,
        }
        .filter(|rows| {
            rows.len() <= MAX_DEVICES
                && rows.iter().all(|row| {
                    row.last_used_at >= row.created_at && Key::parse(&row.public_key).is_ok()
                })
        });
        if records.is_none() {
            eprintln!("App authentication disabled: could not read app device storage");
        }
        let start = clock::sample();
        let floor = records
            .iter()
            .flatten()
            .map(|row| row.last_used_at)
            .max()
            .unwrap_or(0);
        let pending_expiry = start
            .zip(records.as_deref())
            .map(|(at, rows)| Self::expiry_candidates(rows, at.wall.as_secs()));
        Self {
            path,
            gateway_id: gateway_id(state).ok(),
            records,
            clock: Clock::new(start, floor),
            pending_expiry,
            pair: Table::default(),
            request: Table::default(),
        }
    }

    fn persist(&mut self, records: Vec<Record>) -> io::Result<()> {
        let parent = self.path.parent().unwrap();
        let directory = File::open(parent)?;
        let mut next = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut next, &records)?;
        next.flush()?;
        next.as_file().sync_all()?;
        next.persist(&self.path)?;
        if let Err(err) = directory.sync_all() {
            self.records = None;
            return Err(err);
        }
        if let Some(latest) = records.iter().map(|row| row.last_used_at).max() {
            self.clock.raise_floor(latest);
        }
        self.records = Some(records);
        Ok(())
    }

    fn expired(row: &Record, now: u64) -> bool {
        now.saturating_sub(row.observed.max(row.last_used_at)) >= IDLE
    }

    pub const CLOCK_OBSERVE_INTERVAL: Duration = clock::OBSERVE_INTERVAL;

    pub fn observe_clock(&mut self) {
        let _ = self.time();
    }

    fn time(&mut self) -> Result<Sample, Failure> {
        let now = self.clock.now().ok_or(Failure::Unavailable)?;
        self.expire_pending(now, Clock::expiry_ready)?;
        Ok(now)
    }

    fn expire_pending(
        &mut self,
        now: Sample,
        ready: impl FnOnce(&mut Clock, Sample) -> bool,
    ) -> Result<(), Failure> {
        let rows = self.records.as_ref().ok_or(Failure::Unavailable)?;
        let seconds = now.wall.as_secs();
        let pending = self
            .pending_expiry
            .get_or_insert_with(|| Self::expiry_candidates(rows, seconds));
        if rows
            .iter()
            .any(|row| pending.contains(&row.id) && Self::expired(row, seconds))
            && ready(&mut self.clock, now)
        {
            pending.clear();
        }
        self.expire(seconds)
    }

    fn expiry_candidates(rows: &[Record], now: u64) -> HashSet<String> {
        rows.iter()
            .filter(|row| Self::expired(row, now))
            .map(|row| row.id.clone())
            .collect()
    }

    fn check_at(&self, id: &str, now: u64) -> Result<(), Failure> {
        let rows = self.records.as_ref().ok_or(Failure::Unavailable)?;
        let row = rows
            .iter()
            .find(|row| row.id == id)
            .ok_or(Failure::Unauthorized)?;
        if Self::expired(row, now) {
            // Due for expiry, but not yet confirmed and removed from storage.
            return Err(Failure::Unavailable);
        }
        Ok(())
    }

    fn expire(&mut self, now: u64) -> Result<(), Failure> {
        let rows = self.records.as_ref().ok_or(Failure::Unavailable)?;
        let due = |row: &Record| {
            Self::expired(row, now)
                && self
                    .pending_expiry
                    .as_ref()
                    .is_none_or(|pending| !pending.contains(&row.id))
        };
        if rows.iter().any(due) {
            let mut retained = Vec::new();
            for row in rows {
                if due(row) {
                    self.request.remove(&row.id);
                } else {
                    retained.push(row.clone());
                }
            }
            self.persist(retained).map_err(|_| Failure::Unavailable)?;
        }
        Ok(())
    }

    pub fn confirm_clock(&mut self) -> bool {
        clock::sample().is_some_and(|at| self.confirm_at(at).is_ok())
    }

    fn confirm_at(&mut self, at: Sample) -> io::Result<()> {
        let now = at.wall.as_secs();
        let rows = self
            .records
            .as_ref()
            .ok_or_else(|| io::Error::other("app storage unavailable"))?;
        if rows
            .iter()
            .any(|row| row.observed.max(row.last_used_at) > now)
        {
            let mut rows = rows.clone();
            for row in &mut rows {
                row.created_at = row.created_at.min(now);
                row.last_used_at = row.last_used_at.min(now);
                row.observed = row.observed.min(now);
            }
            self.persist(rows)?;
        }
        let floor = self
            .records
            .iter()
            .flatten()
            .map(|row| row.last_used_at)
            .max()
            .unwrap_or(0);
        self.clock.confirm(at, floor);
        self.pending_expiry = Some(HashSet::new());
        // Do not carry outstanding requests across an operator-confirmed clock change.
        self.pair = Table::default();
        self.request = Table::default();
        Ok(())
    }

    fn registered_token(&self, signed: &Signed, binding: &Binding) -> Result<&Record, Failure> {
        let hash = signed.token_hash.ok_or(Failure::Unauthorized)?;
        self.records
            .as_ref()
            .ok_or(Failure::Unavailable)?
            .iter()
            .find(|row| bool::from(row.token_hash.ct_eq(&hash)))
            .filter(|row| row.host == signed.host && &row.binding == binding)
            .ok_or(Failure::Unauthorized)
    }

    pub fn admission_device(
        &self,
        signed: &Signed,
        binding: &Binding,
    ) -> Result<Option<String>, Failure> {
        signed
            .token_hash
            .map(|_| {
                self.registered_token(signed, binding)
                    .map(|row| row.id.clone())
            })
            .transpose()
    }

    pub fn verify(
        &mut self,
        signed: &Signed,
        connection: Connection,
        key: Option<&Key>,
    ) -> Result<Scope, Failure> {
        // Read the key only from the bound registration when a token is present.
        let (id, key) = match (signed.token_hash, key) {
            (Some(_), None) => {
                let row = self.registered_token(signed, &connection.binding)?;
                (
                    Some(row.id.clone()),
                    Key::parse(&row.public_key).map_err(|_| Failure::Unavailable)?,
                )
            }
            (None, Some(key)) => (None, key.clone()),
            _ => return Err(Failure::Unauthorized),
        };
        signed.verify(&key)?;
        let now = self.time()?;
        if let Some(id) = id.as_deref() {
            self.check_at(id, now.wall.as_secs())?;
        }
        if now.wall.as_secs().abs_diff(signed.created) > 30 {
            return Err(Failure::Skew(now.wall.as_secs()));
        }
        let scope = Scope {
            connection,
            host: signed.host.clone(),
            keyid: signed.keyid.clone(),
            device: id,
        };
        if signed.route != profile::Route::Challenge {
            self.table(&scope).take(&scope, &signed.nonce, now.boot)?;
        }
        Ok(scope)
    }

    fn table(&mut self, scope: &Scope) -> &mut Table {
        if scope.device.is_some() {
            &mut self.request
        } else {
            &mut self.pair
        }
    }

    pub fn challenge(&mut self, scope: Scope, client_nonce: &str) -> Result<Value, Failure> {
        let now = self.time()?;
        if let Some(id) = scope.device.as_deref() {
            self.check_at(id, now.wall.as_secs())?;
        }
        let nonce = self
            .table(&scope)
            .challenge(scope, client_nonce, now.boot)?;
        Ok(json!({"nonce":nonce,"server_time":now.wall.as_secs(),"expires_in":NONCE_TTL}))
    }

    pub fn next(&mut self, scope: Scope) -> Option<String> {
        let now = self.time().ok()?;
        self.check_at(scope.device.as_deref()?, now.wall.as_secs())
            .ok()?;
        self.request.expire(now.boot);
        self.request.next(scope, now.boot, true).ok()
    }

    pub fn register(&mut self, scope: &Scope, key: Key, label: &str) -> Result<Value, Failure> {
        let now = self.time()?.wall.as_secs();
        let mut next = self.records.as_ref().ok_or(Failure::Unavailable)?.clone();
        if next.len() >= MAX_DEVICES {
            return Err(Failure::Limited(NONCE_TTL));
        }
        let id = loop {
            let id = crate::image::random_hex::<16>();
            if next.iter().all(|row| row.id != id) {
                break id;
            }
        };
        let token = crate::image::random_hex::<32>();
        let label: String = label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .filter(|ch| !ch.is_control())
            .take(48)
            .collect();
        next.push(Record {
            id: id.clone(),
            token_hash: Sha256::digest(token.as_bytes()).into(),
            public_key: key.encoded,
            host: scope.host.clone(),
            binding: scope.connection.binding.clone(),
            label: if label.is_empty() {
                "Device".into()
            } else {
                label
            },
            created_at: now,
            last_used_at: now,
            observed: now,
        });
        self.persist(next)
            .map_err(|_| Failure::PairingUnavailable)?;
        Ok(json!({"device_id":id,"token":token,"idle_timeout_seconds":IDLE}))
    }

    fn contains(&self, id: &str) -> bool {
        self.records.iter().flatten().any(|row| row.id == id)
    }

    pub fn push_device(&mut self, id: &str, host: &str) -> Result<u64, Failure> {
        // An expired record is not usable even before its removal has been persisted.
        let now = self.clock.now().ok_or(Failure::Unavailable)?.wall.as_secs();
        self.check_at(id, now)?;
        if !self
            .records
            .iter()
            .flatten()
            .any(|row| row.id == id && row.host == host)
        {
            return Err(Failure::Unauthorized);
        }
        Ok(now)
    }

    pub fn push_device_ids(&self) -> Option<HashSet<String>> {
        self.records
            .as_ref()
            .map(|rows| rows.iter().map(|row| row.id.clone()).collect())
    }

    pub fn check_active(&mut self, id: &str) -> Result<(), Failure> {
        if self.records.is_some() && !self.contains(id) {
            return Err(Failure::Unauthorized);
        }
        let now = self.time()?.wall.as_secs();
        self.check_at(id, now)
    }

    pub fn use_device(&mut self, id: &str) -> Result<(), Failure> {
        let now = self.time()?.wall.as_secs();
        self.check_at(id, now)?;
        self.use_at(id, now)
    }

    fn use_at(&mut self, id: &str, now: u64) -> Result<(), Failure> {
        let rows = self.records.as_mut().ok_or(Failure::Unavailable)?;
        let row = rows
            .iter_mut()
            .find(|row| row.id == id)
            .ok_or(Failure::Unauthorized)?;
        if now.saturating_sub(row.last_used_at) >= 3600 {
            let mut updated = rows.clone();
            let row = updated.iter_mut().find(|row| row.id == id).unwrap();
            row.observed = now;
            row.last_used_at = now;
            self.persist(updated).map_err(|_| Failure::Unavailable)?;
        } else {
            row.observed = row.observed.max(now);
        }
        if let Some(pending) = &mut self.pending_expiry {
            pending.remove(id);
        }
        Ok(())
    }

    pub fn route(&self, id: &str) -> Option<(&str, &'static str)> {
        let row = self.records.as_ref()?.iter().find(|row| row.id == id)?;
        let kind = match row.binding {
            Binding::Lan { .. } => "lan",
            Binding::Tailscale { .. } | Binding::ServeCli { .. } => "tailscale",
            Binding::Proxy { .. } => return None,
        };
        Some((self.gateway_id.as_deref()?, kind))
    }

    pub fn devices(&mut self) -> Vec<Value> {
        let _ = self.time();
        self.records.iter().flatten().map(|row| json!({"id":row.id,"label":row.label,"createdAt":row.created_at,"admin":false,"kind":"app","lastUsedAt":row.observed.max(row.last_used_at),"path":match row.binding { Binding::Tailscale{..} | Binding::ServeCli{..} => "tailscale", Binding::Lan{..} => "lan", Binding::Proxy{..} => "proxy" }})).collect()
    }

    pub fn revoke(&mut self, id: &str) -> io::Result<bool> {
        self.change(id, |rows, i| {
            rows.remove(i);
        })
    }

    #[cfg(test)]
    pub fn force_expiry(&mut self, id: &str) {
        let now = clock::sample().unwrap();
        let row = self
            .records
            .as_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row.id == id)
            .unwrap();
        row.observed = now.wall.as_secs() - IDLE;
        row.last_used_at = row.observed;
        row.created_at = row.observed;
    }

    /// Makes the device look unused for `idle` seconds without expiring it.
    #[cfg(test)]
    pub fn force_idle(&mut self, id: &str, idle: u64) {
        let now = clock::sample().unwrap();
        let row = self
            .records
            .as_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row.id == id)
            .unwrap();
        row.observed = now.wall.as_secs() - idle;
        row.last_used_at = row.observed;
        row.created_at = row.observed;
    }

    #[cfg(test)]
    pub fn force_clock_suspension(&mut self) {
        let now = clock::sample().unwrap();
        self.clock = Clock::new(Some(now), now.wall.as_secs() + 60);
    }

    fn change(
        &mut self,
        id: &str,
        update: impl FnOnce(&mut Vec<Record>, usize),
    ) -> io::Result<bool> {
        let mut next = self
            .records
            .as_ref()
            .ok_or_else(|| io::Error::other("app storage unavailable"))?
            .clone();
        let Some(index) = next.iter().position(|row| row.id == id) else {
            return Ok(false);
        };
        update(&mut next, index);
        self.persist(next)?;
        if !self.contains(id) {
            self.request.remove(id);
            if let Some(pending) = &mut self.pending_expiry {
                pending.remove(id);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_identity_is_stable_and_never_repairs_corruption() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let id = gateway_id(a.path()).unwrap();
        assert_eq!(gateway_id(a.path()).unwrap(), id);
        assert_ne!(gateway_id(b.path()).unwrap(), id);
        std::fs::write(a.path().join("gateway-id"), "broken").unwrap();
        assert!(Apps::load(a.path()).gateway_id.is_none());
    }

    fn scope(device: Option<&str>, peer: u8) -> Scope {
        Scope {
            connection: Connection {
                binding: Binding::Lan {
                    spki: "fixture".to_owned(),
                },
                origin: "https://fixture.example.test".into(),
                ip: format!("192.0.2.{peer}").parse().unwrap(),
            },
            host: "a".repeat(32),
            keyid: "b".repeat(64),
            device: device.map(str::to_owned),
        }
    }

    #[test]
    fn nonce_tables_isolate_pairing_devices_and_response_quota() {
        let state = tempfile::tempdir().unwrap();
        let mut apps = Apps::load(state.path());
        let first = scope(Some("first"), 1);
        let second = scope(Some("second"), 1);
        let pairing = scope(None, 1);
        let now = Duration::ZERO;
        for n in 0..8 {
            apps.pair
                .challenge(pairing.clone(), &format!("pair-{n}"), now)
                .unwrap();
        }
        assert!(matches!(
            apps.pair.challenge(pairing, "pair-8", now),
            Err(Failure::Limited(60))
        ));
        assert!(apps.pair.challenge(scope(None, 2), "pair-8", now).is_ok());
        for _ in 0..4 {
            apps.request.next(first.clone(), now, true).unwrap();
        }
        assert!(matches!(
            apps.request.next(first.clone(), now, true),
            Err(Failure::Limited(60))
        ));
        let issued = apps
            .request
            .challenge(first.clone(), "explicit", now)
            .unwrap();
        assert_eq!(
            apps.request.challenge(first.clone(), "explicit", now),
            Err(Failure::Nonce)
        );
        assert_eq!(
            apps.request.take(&second, &issued, now),
            Err(Failure::Nonce)
        );
        assert!(apps
            .request
            .take(&first, &issued, Duration::from_secs(59))
            .is_ok());
        assert_eq!(apps.request.take(&first, &issued, now), Err(Failure::Nonce));
        assert!(apps.request.challenge(second, "explicit", now).is_ok());
        let next = apps.request.challenge(first.clone(), "next", now).unwrap();
        assert_eq!(
            apps.request.take(&first, &next, Duration::from_secs(60)),
            Err(Failure::Nonce)
        );
        assert_eq!(
            apps.request
                .challenge(first.clone(), "explicit", Duration::from_secs(60)),
            Err(Failure::Nonce)
        );
        assert!(apps
            .request
            .challenge(first.clone(), "explicit", Duration::from_secs(61))
            .is_ok());
        assert_eq!(
            Apps::load(state.path()).request.take(&first, &next, now),
            Err(Failure::Nonce)
        );
    }

    fn register(apps: &mut Apps) -> String {
        let fixtures: Value =
            serde_json::from_str(include_str!("../tests/fixtures/app-auth-vectors.json")).unwrap();
        let key = Key::parse(fixtures["public_key_spki_base64url"].as_str().unwrap()).unwrap();
        apps.register(&scope(None, 1), key, "Fixture").unwrap()["device_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn startup_expiry_is_selective_and_does_not_write_until_confirmed() {
        let temp = tempfile::tempdir().unwrap();
        let mut apps = Apps::load(temp.path());
        let old = register(&mut apps);
        let recent = register(&mut apps);
        apps.force_expiry(&old);
        apps.persist(apps.records.clone().unwrap()).unwrap();
        let stored = std::fs::read(&apps.path).unwrap();
        let mut apps = Apps::load(temp.path());
        let now = clock::sample().unwrap();
        apps.expire_pending(now, |_, _| false).unwrap();
        assert_eq!(
            apps.check_at(&old, now.wall.as_secs()),
            Err(Failure::Unavailable)
        );
        assert!(apps.check_active(&recent).is_ok());
        assert_eq!(stored, std::fs::read(&apps.path).unwrap());
        apps.expire_pending(now, |_, _| true).unwrap();
        assert_eq!(
            apps.check_at(&old, now.wall.as_secs()),
            Err(Failure::Unauthorized)
        );
        assert!(apps.check_active(&recent).is_ok());
        assert!(!Apps::load(temp.path()).contains(&old));
    }

    #[test]
    fn operator_confirmation_recovers_persisted_future_timestamps() {
        let temp = tempfile::tempdir().unwrap();
        let mut apps = Apps::load(temp.path());
        let id = register(&mut apps);
        let now = clock::sample().unwrap();
        let future = now.wall.as_secs() + 86400;
        let mut rows = apps.records.clone().unwrap();
        rows[0].created_at = future;
        rows[0].last_used_at = future;
        rows[0].observed = future;
        apps.persist(rows).unwrap();
        let mut apps = Apps::load(temp.path());
        assert_eq!(apps.check_active(&id), Err(Failure::Unavailable));
        apps.confirm_at(now).unwrap();
        assert!(apps.check_active(&id).is_ok());
        let mut apps = Apps::load(temp.path());
        assert!(apps.check_active(&id).is_ok());
        let row = &apps.records.unwrap()[0];
        assert_eq!(row.created_at, now.wall.as_secs());
        assert_eq!(row.last_used_at, now.wall.as_secs());
    }

    #[test]
    fn last_use_persists_hourly_and_expiry_does_not_revive() {
        let dir = tempfile::tempdir().unwrap();
        let mut apps = Apps::load(dir.path());
        let fixtures: Value =
            serde_json::from_str(include_str!("../tests/fixtures/app-auth-vectors.json")).unwrap();
        let key = Key::parse(fixtures["public_key_spki_base64url"].as_str().unwrap()).unwrap();
        let result = apps.register(&scope(None, 1), key, "Fixture").unwrap();
        let id = result["device_id"].as_str().unwrap();
        let created = apps.records.as_ref().unwrap()[0].created_at;
        apps.use_at(id, created + 3599).unwrap();
        assert_eq!(
            Apps::load(dir.path()).records.unwrap()[0].last_used_at,
            created
        );
        apps.use_at(id, created + 3600).unwrap();
        assert_eq!(
            Apps::load(dir.path()).records.unwrap()[0].last_used_at,
            created + 3600
        );
        apps.use_at(id, created + 7199).unwrap();
        let mut restarted = Apps::load(dir.path());
        restarted.expire(created + 3600 + IDLE - 1).unwrap();
        assert!(restarted.contains(id));
        restarted.expire(created + 3600 + IDLE).unwrap();
        assert!(!restarted.contains(id));
        assert!(!Apps::load(dir.path()).contains(id));
    }
}
