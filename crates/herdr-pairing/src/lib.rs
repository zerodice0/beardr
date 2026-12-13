//! One-shot QR pairing. Private keys and QR tokens must stay in app-private storage.
//! The transport authenticates but does not encrypt public keys or device labels.

use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
    Engine,
};
use hmac::{Hmac, Mac};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use ssh_key::{Algorithm, LineEnding, PrivateKey, PublicKey};
#[cfg(unix)]
use std::os::{
    fd::AsRawFd,
    unix::fs::{DirBuilderExt, OpenOptionsExt},
};
use std::{
    fmt,
    fs::{DirBuilder, OpenOptions},
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    time::{Duration, Instant},
};

pub type Result<T, E = Error> = std::result::Result<T, E>;
const MAX_FRAME: usize = 16 * 1024;
const MAX_AUTHORIZED_KEYS: u64 = 8 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"HERDRP1\0";
const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(&'static str),
    Authentication,
    Crypto(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "pairing I/O: {e}"),
            Self::Invalid(s) => write!(f, "invalid pairing data: {s}"),
            Self::Authentication => f.write_str("pairing authentication failed"),
            Self::Crypto(s) => write!(f, "pairing key error: {s}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<ssh_key::Error> for Error {
    fn from(e: ssh_key::Error) -> Self {
        Self::Crypto(e.to_string())
    }
}

/// The token is a bearer secret. Do not log or persist the URI in shared storage.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingPayload {
    pub ssh_host: String,
    pub ssh_port: u16,
    pub user: String,
    pub host_key_fingerprints: Vec<String>,
    pub pairing_address: SocketAddr,
    pub token: [u8; 32],
    pub host_label: String,
    /// Absolute SSH-exec helper path; absent in payloads from older hosts.
    pub helper: Option<String>,
}
impl fmt::Debug for PairingPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingPayload")
            .field("ssh_host", &self.ssh_host)
            .field("ssh_port", &self.ssh_port)
            .field("user", &self.user)
            .field("host_key_fingerprints", &self.host_key_fingerprints)
            .field("pairing_address", &self.pairing_address)
            .field("helper", &self.helper)
            .field("host_label", &self.host_label)
            .field("token", &"[REDACTED]")
            .finish()
    }
}
fn text_valid(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
impl PairingPayload {
    pub fn to_uri(&self) -> Result<String> {
        self.validate()?;
        let mut query = form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("h", &self.ssh_host)
            .append_pair("p", &self.ssh_port.to_string())
            .append_pair("u", &self.user);
        for fp in &self.host_key_fingerprints {
            query.append_pair("k", fp);
        }
        query
            .append_pair("a", &self.pairing_address.to_string())
            .append_pair("t", &URL_SAFE_NO_PAD.encode(self.token))
            .append_pair("n", &self.host_label);
        if let Some(helper) = &self.helper {
            query.append_pair("helper", helper);
        }
        let uri = format!("herdrpair:v1?{}", query.finish());
        if uri.len() > 4096 {
            return Err(Error::Invalid("URI too long"));
        }
        Ok(uri)
    }
    fn validate(&self) -> Result<()> {
        if !text_valid(&self.ssh_host, 253)
            || self.ssh_host.chars().any(char::is_whitespace)
            || !text_valid(&self.user, 64)
            || self.user.chars().any(char::is_whitespace)
            || !text_valid(&self.host_label, 96)
            || self.ssh_port == 0
            || self.pairing_address.port() == 0
            || self.pairing_address.ip().is_unspecified()
            || self.pairing_address.ip().is_multicast()
        {
            return Err(Error::Invalid("host, user, label or address"));
        }
        if self
            .helper
            .as_ref()
            .is_some_and(|path| !path.starts_with('/') || !text_valid(path, 2048))
        {
            return Err(Error::Invalid("helper must be an absolute Unix path"));
        }
        if self.host_key_fingerprints.is_empty() || self.host_key_fingerprints.len() > 8 {
            return Err(Error::Invalid("host key fingerprint count"));
        }
        for fp in &self.host_key_fingerprints {
            let raw = fp
                .strip_prefix("SHA256:")
                .ok_or(Error::Invalid("fingerprint prefix"))?;
            let bytes = STANDARD_NO_PAD
                .decode(raw)
                .map_err(|_| Error::Invalid("fingerprint encoding"))?;
            if bytes.len() != 32 || STANDARD_NO_PAD.encode(&bytes) != raw {
                return Err(Error::Invalid("fingerprint length"));
            }
        }
        Ok(())
    }
}

pub fn parse_payload(uri: &str) -> Result<PairingPayload> {
    if uri.len() > 4096 || uri.contains('#') || uri.chars().any(char::is_control) {
        return Err(Error::Invalid("URI size or characters"));
    }
    let query = uri
        .strip_prefix("herdrpair:v1?")
        .ok_or(Error::Invalid("scheme or version"))?;
    // Reject lossy percent-decoding and duplicate singleton fields rather than choosing one.
    for (i, byte) in query.bytes().enumerate() {
        if byte == b'%'
            && (query
                .as_bytes()
                .get(i + 1)
                .is_none_or(|b| !b.is_ascii_hexdigit())
                || query
                    .as_bytes()
                    .get(i + 2)
                    .is_none_or(|b| !b.is_ascii_hexdigit()))
        {
            return Err(Error::Invalid("percent encoding"));
        }
    }
    let mut fields = std::collections::HashMap::new();
    let mut fps = Vec::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if value.contains('\u{fffd}') {
            return Err(Error::Invalid("UTF-8 encoding"));
        }
        match key.as_ref() {
            "k" => fps.push(value.into_owned()),
            "h" | "p" | "u" | "a" | "t" | "n" | "helper" => {
                if fields
                    .insert(key.into_owned(), value.into_owned())
                    .is_some()
                {
                    return Err(Error::Invalid("duplicate URI field"));
                }
            }
            _ => return Err(Error::Invalid("unknown URI field")),
        }
    }
    let mut take = |key| {
        fields
            .remove(key)
            .ok_or(Error::Invalid("missing URI field"))
    };
    let ssh_host = take("h")?;
    let ssh_port = take("p")?.parse().map_err(|_| Error::Invalid("SSH port"))?;
    let user = take("u")?;
    let pairing_address = take("a")?
        .parse()
        .map_err(|_| Error::Invalid("pair address"))?;
    let token_text = take("t")?;
    let token_vec = URL_SAFE_NO_PAD
        .decode(&token_text)
        .map_err(|_| Error::Invalid("token encoding"))?;
    if URL_SAFE_NO_PAD.encode(&token_vec) != token_text {
        return Err(Error::Invalid("token encoding"));
    }
    let token = token_vec
        .try_into()
        .map_err(|_| Error::Invalid("token length"))?;
    let host_label = take("n")?;
    let helper = fields.remove("helper");
    let payload = PairingPayload {
        ssh_host,
        ssh_port,
        user,
        pairing_address,
        token,
        host_label,
        host_key_fingerprints: fps,
        helper,
    };
    payload.validate()?;
    Ok(payload)
}

pub fn random_token() -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| Error::Crypto(e.to_string()))?;
    Ok(bytes)
}
/// Returns an unencrypted Ed25519 OpenSSH PEM and its public line.
/// The caller must protect/erase the PEM; it is never used by the pairing transport.
pub fn generate_keypair(comment: &str) -> Result<(String, String)> {
    if !text_valid(comment, 96) {
        return Err(Error::Invalid("key comment"));
    }
    let mut key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519)?;
    key.set_comment(comment);
    Ok((
        key.to_openssh(LineEnding::LF)?.to_string(),
        key.public_key().to_openssh()?,
    ))
}
/// Hash the RFC 4253 public blob, including host algorithms newer than ssh-key.
pub fn public_key_fingerprint(line: &str) -> Result<String> {
    let line = line.trim();
    if !text_valid(line, MAX_FRAME) {
        return Err(Error::Invalid("public key size or characters"));
    }
    let mut fields = line.split_whitespace();
    let algorithm = fields
        .next()
        .ok_or(Error::Invalid("public key algorithm"))?;
    let encoded = fields.next().ok_or(Error::Invalid("public key blob"))?;
    let blob = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .map_err(|_| Error::Invalid("public key base64"))?;
    if blob.len() < 4 {
        return Err(Error::Invalid("public key blob"));
    }
    let algorithm_len = u32::from_be_bytes(blob[..4].try_into().unwrap()) as usize;
    if algorithm_len != algorithm.len()
        || blob.get(4..4 + algorithm_len) != Some(algorithm.as_bytes())
        || blob.len() <= 4 + algorithm_len
        || !algorithm.is_ascii()
    {
        return Err(Error::Invalid("public key algorithm mismatch"));
    }
    Ok(format!(
        "SHA256:{}",
        STANDARD_NO_PAD.encode(Sha256::digest(&blob))
    ))
}
fn canonical_key(line: &str) -> Result<String> {
    if !text_valid(line, 4096) {
        return Err(Error::Invalid("public key size or characters"));
    }
    let mut key = PublicKey::from_openssh(line)?;
    if key.algorithm() != Algorithm::Ed25519 {
        return Err(Error::Invalid("pairing requires Ed25519"));
    }
    key.set_comment("");
    Ok(key.to_openssh()?)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairingOutcome {
    Added,
    AlreadyPresent,
    Denied,
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "pairing deadline expired",
        ))
    } else {
        Ok(remaining)
    }
}
fn read_exact(stream: &mut TcpStream, mut bytes: &mut [u8], deadline: Instant) -> Result<()> {
    while !bytes.is_empty() {
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        match stream.read(bytes) {
            Ok(0) => {
                return Err(
                    io::Error::new(io::ErrorKind::UnexpectedEof, "pairing peer closed").into(),
                )
            }
            Ok(n) => bytes = &mut bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
fn write_all(stream: &mut TcpStream, mut bytes: &[u8], deadline: Instant) -> Result<()> {
    while !bytes.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        match stream.write(bytes) {
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "pairing peer closed").into())
            }
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
fn read_frame(stream: &mut TcpStream, deadline: Instant) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    read_exact(stream, &mut len, deadline)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(Error::Invalid("message too large"));
    }
    let mut bytes = vec![0; len];
    read_exact(stream, &mut bytes, deadline)?;
    Ok(bytes)
}
fn write_frame(stream: &mut TcpStream, bytes: &[u8], deadline: Instant) -> Result<()> {
    if bytes.len() > MAX_FRAME {
        return Err(Error::Invalid("message too large"));
    }
    write_all(stream, &(bytes.len() as u32).to_be_bytes(), deadline)?;
    write_all(stream, bytes, deadline)
}
fn mac(
    payload: &PairingPayload,
    domain: &[u8],
    challenge: &[u8],
    data: &[u8],
) -> Result<Hmac<Sha256>> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(&payload.token).map_err(|_| Error::Invalid("HMAC key"))?;
    mac.update(domain);
    mac.update(&Sha256::digest(payload.to_uri()?.as_bytes()));
    mac.update(challenge);
    mac.update(data);
    Ok(mac)
}
fn request_mac(payload: &PairingPayload, challenge: &[u8], body: &[u8]) -> Result<Hmac<Sha256>> {
    mac(payload, b"herdr-pair/v1/request\0", challenge, body)
}
fn reply_mac(
    payload: &PairingPayload,
    challenge: &[u8],
    request: &[u8],
    status: u8,
) -> Result<Hmac<Sha256>> {
    let mut mac = mac(payload, b"herdr-pair/v1/reply\0", challenge, request)?;
    mac.update(&[status]);
    Ok(mac)
}
fn push_field(body: &mut Vec<u8>, value: &str) {
    body.extend_from_slice(&(value.len() as u32).to_be_bytes());
    body.extend_from_slice(value.as_bytes());
}
fn take_field<'a>(body: &mut &'a [u8]) -> Result<&'a str> {
    if body.len() < 4 {
        return Err(Error::Invalid("truncated field"));
    }
    let len = u32::from_be_bytes(body[..4].try_into().unwrap()) as usize;
    *body = &body[4..];
    if len > body.len() {
        return Err(Error::Invalid("truncated field"));
    }
    let value = std::str::from_utf8(&body[..len]).map_err(|_| Error::Invalid("field UTF-8"))?;
    *body = &body[len..];
    Ok(value)
}

/// Pair with a ten-second connect/challenge budget and a 310-second approval budget.
/// Use the payload's fingerprints to pin SSH separately; pairing itself is not SSH.
pub fn pair(
    payload: &PairingPayload,
    public_line: &str,
    device_label: &str,
) -> Result<PairingOutcome> {
    pair_with_timeout(payload, public_line, device_label, Duration::from_secs(310))
}
pub fn pair_with_timeout(
    payload: &PairingPayload,
    public_line: &str,
    device_label: &str,
    timeout: Duration,
) -> Result<PairingOutcome> {
    payload.validate()?;
    let key = canonical_key(public_line)?;
    if !text_valid(device_label, 96) {
        return Err(Error::Invalid("device label"));
    }
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or(Error::Invalid("timeout"))?;
    let mut stream = TcpStream::connect_timeout(
        &payload.pairing_address,
        remaining(deadline)?.min(IO_TIMEOUT),
    )?;
    let challenge = read_frame(&mut stream, deadline.min(Instant::now() + IO_TIMEOUT))?;
    if challenge.len() != 40 || &challenge[..8] != MAGIC {
        return Err(Error::Invalid("host challenge"));
    }
    let mut request = Vec::new();
    push_field(&mut request, &key);
    push_field(&mut request, device_label);
    let tag = request_mac(payload, &challenge, &request)?
        .finalize()
        .into_bytes();
    request.extend_from_slice(&tag);
    write_frame(
        &mut stream,
        &request,
        deadline.min(Instant::now() + IO_TIMEOUT),
    )?;
    let reply = read_frame(&mut stream, deadline)?;
    if reply.len() != 33 {
        return Err(Error::Invalid("host reply"));
    }
    reply_mac(payload, &challenge, &tag, reply[0])?
        .verify_slice(&reply[1..])
        .map_err(|_| Error::Authentication)?;
    match reply[0] {
        0 => Ok(PairingOutcome::Denied),
        1 => Ok(PairingOutcome::Added),
        2 => Ok(PairingOutcome::AlreadyPresent),
        _ => Err(Error::Invalid("host status")),
    }
}

/// Process exactly one connection. The owner must close its listener after success.
/// `confirm` receives the verified public-key fingerprint and device label.
pub fn serve_connection(
    stream: &mut TcpStream,
    payload: &PairingPayload,
    authorized_keys: &Path,
    deadline: Instant,
    confirm: impl FnOnce(&str, &str) -> io::Result<bool>,
) -> Result<PairingOutcome> {
    payload.validate()?;
    let io_deadline = deadline.min(Instant::now() + IO_TIMEOUT);
    let mut challenge = Vec::from(MAGIC.as_slice());
    challenge.extend_from_slice(&random_token()?);
    write_frame(stream, &challenge, io_deadline)?;
    let request = read_frame(stream, io_deadline)?;
    if request.len() < 32 {
        return Err(Error::Invalid("request MAC"));
    }
    let (mut body, tag) = request.split_at(request.len() - 32);
    request_mac(payload, &challenge, body)?
        .verify_slice(tag)
        .map_err(|_| Error::Authentication)?;
    let key = canonical_key(take_field(&mut body)?)?;
    let label = take_field(&mut body)?;
    if !body.is_empty() || !text_valid(label, 96) {
        return Err(Error::Invalid("request fields"));
    }
    remaining(deadline)?;
    let approved = confirm(&public_key_fingerprint(&key)?, label)?;
    remaining(deadline)?;
    let outcome = if approved {
        append_authorized_key(authorized_keys, &key, label, deadline)?
    } else {
        PairingOutcome::Denied
    };
    let status = match outcome {
        PairingOutcome::Denied => 0,
        PairingOutcome::Added => 1,
        PairingOutcome::AlreadyPresent => 2,
    };
    let tag = reply_mac(payload, &challenge, tag, status)?
        .finalize()
        .into_bytes();
    let mut reply = Vec::with_capacity(33);
    reply.push(status);
    reply.extend_from_slice(&tag);
    // A committed key must get a reply budget even if fsync crossed the deadline.
    write_frame(stream, &reply, Instant::now() + IO_TIMEOUT)?;
    Ok(outcome)
}

#[cfg(unix)]
fn existing_public_key(line: &str) -> Option<PublicKey> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    if let Ok(key) = PublicKey::from_openssh(line) {
        return Some(key);
    }
    // authorized_keys options are a single field, but may contain quoted spaces
    // and escaped quotes. ssh-key 0.6's Entry parser splits at the first space.
    let mut quoted = false;
    let mut escaped = false;
    for (offset, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            ' ' | '\t' if !quoted => {
                return PublicKey::from_openssh(line[offset..].trim_start()).ok()
            }
            _ => {}
        }
    }
    None
}

#[cfg(unix)]
fn append_authorized_key(
    path: &Path,
    key: &str,
    label: &str,
    deadline: Instant,
) -> Result<PairingOutcome> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::Invalid("authorized_keys is not a regular file"));
    }
    loop {
        // The file descriptor owns the advisory lock; closing it releases the lock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock {
            return Err(error.into());
        }
        std::thread::sleep(remaining(deadline)?.min(Duration::from_millis(10)));
    }
    if file.metadata()?.len() > MAX_AUTHORIZED_KEYS {
        return Err(Error::Invalid("authorized_keys too large"));
    }
    let mut existing = String::new();
    Read::by_ref(&mut file)
        .take(MAX_AUTHORIZED_KEYS + 1)
        .read_to_string(&mut existing)?;
    if existing.len() as u64 > MAX_AUTHORIZED_KEYS {
        return Err(Error::Invalid("authorized_keys too large"));
    }
    let public = PublicKey::from_openssh(key)?;
    // Count restricted entries too: never grant a less-restricted duplicate key.
    for entry in existing.lines().filter_map(existing_public_key) {
        if entry.key_data() == public.key_data() {
            return Ok(PairingOutcome::AlreadyPresent);
        }
    }
    remaining(deadline)?;
    let prefix = if existing.is_empty() || existing.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let line = format!("{prefix}{key} herdr-terminal-android:{label}\n");
    file.write_all(line.as_bytes())?;
    file.sync_data()?;
    Ok(PairingOutcome::Added)
}
#[cfg(not(unix))]
fn append_authorized_key(_: &Path, _: &str, _: &str, _: Instant) -> Result<PairingOutcome> {
    Err(Error::Invalid(
        "host pairing requires Unix file permissions",
    ))
}
