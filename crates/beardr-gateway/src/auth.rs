use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{self, Write},
    net::IpAddr,
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, Rng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::host::NodeIdentity;

pub const TTL: Duration = Duration::from_secs(600);
const PROBE_TTL: Duration = Duration::from_secs(30);
pub const COOKIE_AGE: u64 = 31_536_000;
pub const COOKIE_NAME: &str = "__Host-beardr_device";

pub fn qr_secret_well_formed(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    label: String,
    created_at: u64,
    pub admin: bool,
}

#[derive(Clone, Deserialize, Serialize)]
struct Stored {
    id: String,
    label: String,
    created_at: u64,
    hash: [u8; 32],
    #[serde(default)]
    node: Option<NodeIdentity>,
    #[serde(default)]
    admin: bool,
}

impl Stored {
    fn public(&self) -> Device {
        Device {
            id: self.id.clone(),
            label: self.label.clone(),
            created_at: self.created_at,
            admin: self.admin,
        }
    }
    fn active(&self) -> bool {
        self.node.is_some() && unix_time().saturating_sub(self.created_at) < COOKIE_AGE
    }
}

fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn random_hex<const N: usize>() -> String {
    let mut bytes = [0u8; N];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

struct Code {
    value: String,
    expires: Instant,
    failures: u8,
    origin: Option<String>,
}

struct QrSecret {
    hash: [u8; 32],
    expires: Instant,
    origin: Option<String>,
}

#[derive(Debug)]
pub enum PairError {
    Invalid { attempts_remaining: u8 },
    InvalidQr,
    RateLimited(u64),
    Storage,
}

pub enum Credential<'a> {
    Qr(&'a str),
    Code(IpAddr, &'a str),
}

pub enum PairFailure<E> {
    Credential(PairError),
    Commit(E),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    Owner(u64),
    Device(String),
    AppDevice(String),
}

pub struct Auth {
    path: PathBuf,
    devices: Vec<Stored>,
    pending: Option<Code>,
    qr: Option<QrSecret>,
    probes: HashMap<String, (Instant, String)>,
    rates: HashMap<IpAddr, (u32, Instant)>,
    shared: VecDeque<Instant>,
}

impl Auth {
    pub fn load(path: PathBuf) -> io::Result<Self> {
        let devices = match File::open(&path) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            devices,
            pending: None,
            qr: None,
            probes: HashMap::new(),
            rates: HashMap::new(),
            shared: VecDeque::new(),
        })
    }

    #[cfg(test)]
    pub fn issue(&mut self, now: Instant) -> String {
        self.issue_at(now, None)
    }

    pub fn issue_at(&mut self, now: Instant, origin: Option<String>) -> String {
        let value = format!("{:06}", OsRng.gen_range(0..1_000_000));
        self.pending = Some(Code {
            value: value.clone(),
            expires: now + TTL,
            failures: 0,
            origin,
        });
        value
    }

    #[cfg(test)]
    pub fn issue_qr(&mut self, now: Instant) -> String {
        self.issue_qr_at(now, None)
    }

    pub fn issue_qr_at(&mut self, now: Instant, origin: Option<String>) -> String {
        let mut bytes = [0; 24];
        OsRng.fill_bytes(&mut bytes);
        let secret = URL_SAFE_NO_PAD.encode(bytes);
        self.qr = Some(QrSecret {
            hash: digest(&secret),
            origin,
            expires: now + TTL,
        });
        secret
    }

    pub fn revoke_qr(&mut self, secret: &str) {
        if qr_secret_well_formed(secret)
            && self
                .qr
                .as_ref()
                .is_some_and(|qr| bool::from(qr.hash.ct_eq(&digest(secret))))
        {
            self.qr = None;
        }
    }

    pub fn issue_probe(&mut self, now: Instant) -> Option<String> {
        self.probes.retain(|_, (expires, _)| now < *expires);
        if self.probes.len() >= 16 {
            return None;
        }
        // The URL carries only a lookup key. Echoing that key would not prove
        // that the HTTPS server shares state with the control socket.
        let key = random_hex::<16>();
        let nonce = random_hex::<16>();
        let result = format!("{key} {nonce}");
        self.probes.insert(key, (now + PROBE_TTL, nonce));
        Some(result)
    }

    pub fn take_probe(&mut self, key: &str, now: Instant) -> Option<String> {
        let (expires, nonce) = self.probes.remove(key)?;
        (now < expires).then_some(nonce)
    }

    pub fn pairing_open(&self, origin: &str, now: Instant) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|row| row.origin.as_deref() == Some(origin) && now < row.expires)
            || self
                .qr
                .as_ref()
                .is_some_and(|row| row.origin.as_deref() == Some(origin) && now < row.expires)
    }

    #[cfg(test)]
    pub fn pair_qr(
        &mut self,
        node: NodeIdentity,
        secret: &str,
        label: &str,
        now: Instant,
    ) -> Result<String, PairError> {
        self.pair_web(node, Credential::Qr(secret), label, "", now)
    }

    pub fn pair_web(
        &mut self,
        node: NodeIdentity,
        credential: Credential<'_>,
        label: &str,
        origin: &str,
        now: Instant,
    ) -> Result<String, PairError> {
        self.pair_with(credential, origin, false, now, |auth| {
            auth.add_device(node, label)
        })
        .map_err(|failure| match failure {
            PairFailure::Credential(err) | PairFailure::Commit(err) => err,
        })
    }

    pub fn pair_with<T, E>(
        &mut self,
        credential: Credential<'_>,
        origin: &str,
        require_scope: bool,
        now: Instant,
        commit: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, PairFailure<E>> {
        let scope =
            |value: Option<&str>| value == Some(origin) || (!require_scope && value.is_none());
        match credential {
            Credential::Qr(secret) => {
                if !qr_secret_well_formed(secret)
                    || !self.qr.as_ref().is_some_and(|qr| {
                        scope(qr.origin.as_deref())
                            && now < qr.expires
                            && bool::from(qr.hash.ct_eq(&digest(secret)))
                    })
                {
                    return Err(PairFailure::Credential(PairError::InvalidQr));
                }
                let result = commit(self).map_err(PairFailure::Commit)?;
                self.qr = None;
                Ok(result)
            }
            Credential::Code(ip, code) => {
                self.check_code(ip, code, scope, now)
                    .map_err(PairFailure::Credential)?;
                let result = commit(self).map_err(PairFailure::Commit)?;
                self.pending = None;
                self.rates.remove(&ip);
                Ok(result)
            }
        }
    }

    fn save(&self, devices: &[Stored]) -> io::Result<()> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("missing state directory"))?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut temp, devices)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(&self.path)?;
        Ok(())
    }

    #[cfg(test)]
    pub fn pair(
        &mut self,
        ip: IpAddr,
        node: NodeIdentity,
        value: &str,
        label: &str,
        now: Instant,
    ) -> Result<String, PairError> {
        self.pair_web(node, Credential::Code(ip, value), label, "", now)
    }

    fn check_code(
        &mut self,
        ip: IpAddr,
        value: &str,
        scope: impl Fn(Option<&str>) -> bool,
        now: Instant,
    ) -> Result<(), PairError> {
        if self
            .pending
            .as_ref()
            .is_some_and(|row| !scope(row.origin.as_deref()))
        {
            return Err(PairError::Invalid {
                attempts_remaining: 0,
            });
        }
        self.shared
            .retain(|&failure| now.duration_since(failure) < TTL);
        let wait = self
            .rates
            .get(&ip)
            .map(|&(_, until)| until)
            .into_iter()
            .chain((self.shared.len() >= 50).then(|| self.shared[0] + TTL))
            .max();
        if let Some(until) = wait.filter(|&until| until > now) {
            let remaining = until - now;
            return Err(PairError::RateLimited(
                remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0),
            ));
        }
        // Keep the Ovis six-digit format, including leading zeroes and presentation separators.
        let digits: String = value.chars().filter(char::is_ascii_digit).collect();
        let valid = self.pending.as_ref().is_some_and(|code| {
            now < code.expires && bool::from(code.value.as_bytes().ct_eq(digits.as_bytes()))
        });
        if !valid {
            let attempts_remaining = self
                .pending
                .as_mut()
                .filter(|code| now < code.expires)
                .map_or(0, |code| {
                    code.failures += 1;
                    5 - code.failures
                });
            if attempts_remaining == 0 {
                self.pending = None;
            }
            self.shared.push_back(now);
            let count = self.rates.get(&ip).map_or(1, |&(count, until)| {
                if now.duration_since(until) < TTL {
                    (count + 1).min(7)
                } else {
                    1
                }
            });
            if self.rates.len() >= 1024 && !self.rates.contains_key(&ip) {
                if let Some(oldest) = self
                    .rates
                    .iter()
                    .min_by_key(|(_, (_, until))| until)
                    .map(|(&ip, _)| ip)
                {
                    self.rates.remove(&oldest);
                }
            }
            self.rates.insert(
                ip,
                (count, now + Duration::from_secs((1 << (count - 1)).min(60))),
            );
            return Err(PairError::Invalid { attempts_remaining });
        }
        Ok(())
    }

    fn add_device(&mut self, node: NodeIdentity, label: &str) -> Result<String, PairError> {
        let token = random_hex::<32>();
        let label: String = label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(48)
            .collect();
        let mut devices: Vec<_> = self
            .devices
            .iter()
            .filter(|entry| entry.active())
            .cloned()
            .collect();
        devices.push(Stored {
            id: random_hex::<8>(),
            label: if label.is_empty() {
                "Device".into()
            } else {
                label
            },
            created_at: unix_time(),
            hash: digest(&token),
            node: Some(node),
            admin: false,
        });
        self.save(&devices).map_err(|_| PairError::Storage)?;
        self.devices = devices;
        Ok(token)
    }

    pub fn check(&self, token: &str, node: &NodeIdentity) -> Option<String> {
        if token.len() != 64 {
            return None;
        }
        let hash = digest(token);
        self.devices
            .iter()
            .find(|entry| {
                bool::from(entry.hash.ct_eq(&hash))
                    && entry.active()
                    && entry.node.as_ref() == Some(node)
            })
            .map(|entry| entry.id.clone())
    }

    pub fn active(&self, id: &str) -> bool {
        self.devices
            .iter()
            .any(|entry| entry.id == id && entry.active())
    }

    pub fn is_admin(&self, id: &str) -> bool {
        self.devices
            .iter()
            .any(|entry| entry.id == id && entry.admin && entry.active())
    }

    pub fn set_admin(&mut self, id: &str, admin: bool) -> io::Result<bool> {
        let mut next = self.devices.clone();
        let Some(entry) = next
            .iter_mut()
            .find(|entry| entry.id == id && entry.active())
        else {
            return Ok(false);
        };
        if entry.admin != admin {
            entry.admin = admin;
            self.save(&next)?;
            self.devices = next;
        }
        Ok(true)
    }

    pub fn devices(&self) -> Vec<Device> {
        self.devices
            .iter()
            .filter(|entry| entry.active())
            .map(Stored::public)
            .collect()
    }

    pub fn revoke(&mut self, id: &str) -> io::Result<bool> {
        let next: Vec<_> = self
            .devices
            .iter()
            .filter(|entry| entry.id != id)
            .cloned()
            .collect();
        if next.len() == self.devices.len() {
            return Ok(false);
        }
        self.save(&next)?;
        self.devices = next;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_is_independent_of_manual_code_failures_and_is_single_use() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("devices.json");
        let mut auth = Auth::load(file.clone()).unwrap();
        let node = NodeIdentity {
            stable_id: "guest".into(),
            user: 42,
        };
        let t = Instant::now();
        let ip = "100.64.0.10".parse().unwrap();
        let qr = auth.issue_qr(t);
        assert_eq!(URL_SAFE_NO_PAD.decode(&qr).unwrap().len(), 24);
        assert!(matches!(
            auth.pair(ip, node.clone(), "123456", "", t),
            Err(PairError::Invalid {
                attempts_remaining: 0
            })
        ));
        let code = auth.issue(t);
        for last in 11..60 {
            assert!(matches!(
                auth.pair(
                    IpAddr::from([100, 64, 0, last]),
                    node.clone(),
                    "wrong",
                    "",
                    t
                ),
                Err(PairError::Invalid { .. })
            ));
        }
        assert!(matches!(
            auth.pair(ip, node.clone(), &code, "", t),
            Err(PairError::RateLimited(_))
        ));
        assert!(matches!(
            auth.pair_qr(node.clone(), &code, "", t),
            Err(PairError::InvalidQr)
        ));
        let cookie = auth.pair_qr(node.clone(), &qr, "", t).unwrap();
        assert!(Auth::load(file).unwrap().check(&cookie, &node).is_some());
        assert!(matches!(
            auth.pair_qr(node.clone(), &qr, "", t),
            Err(PairError::InvalidQr)
        ));
        let old = auth.issue_qr(t);
        let fresh = auth.issue_qr(t);
        assert!(matches!(
            auth.pair_qr(node.clone(), &old, "", t),
            Err(PairError::InvalidQr)
        ));
        assert!(matches!(
            auth.pair_qr(node, &fresh, "", t + TTL),
            Err(PairError::InvalidQr)
        ));
    }

    #[test]
    fn code_expiry_invalidation_backoff_and_persistent_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("devices.json");
        let mut auth = Auth::load(file.clone()).unwrap();
        let ip = "100.64.0.10".parse().unwrap();
        let node = NodeIdentity {
            stable_id: "same-node".into(),
            user: 42,
        };
        let t = Instant::now();
        let expired = auth.issue(t);
        assert!(matches!(
            auth.pair(ip, node.clone(), &expired, "", t + TTL),
            Err(PairError::Invalid {
                attempts_remaining: 0
            })
        ));
        let code = auth.issue(t + TTL);
        assert_eq!(code.len(), 6);
        assert!(matches!(
            auth.pair(ip, node.clone(), &code, "", t + TTL),
            Err(PairError::RateLimited(1))
        ));
        for i in 1..=5 {
            assert!(matches!(
                auth.pair(ip, node.clone(), "wrong", "", t + TTL + Duration::from_secs(i * 60)),
                Err(PairError::Invalid { attempts_remaining }) if u64::from(attempts_remaining) == 5 - i
            ));
        }
        let now = t + TTL + Duration::from_secs(360);
        assert!(matches!(
            auth.pair(ip, node.clone(), &code, "", now),
            Err(PairError::Invalid {
                attempts_remaining: 0
            })
        ));
        let now = now + Duration::from_secs(60);
        let code = auth.issue(now);
        let token = auth
            .pair(ip, node.clone(), &code, " Test device ", now)
            .unwrap();
        let mut reloaded = Auth::load(file.clone()).unwrap();
        let id = reloaded.check(&token, &node).unwrap();
        assert_eq!(reloaded.devices()[0].label, "Test device");
        assert!(reloaded.revoke(&id).unwrap());
        assert_eq!(Auth::load(file).unwrap().check(&token, &node), None);
    }
}
