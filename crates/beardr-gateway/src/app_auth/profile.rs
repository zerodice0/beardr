use axum::http::{header, HeaderMap, Method, Uri};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use p256::{
    ecdsa::{signature::Verifier, Signature, VerifyingKey},
    pkcs8::{DecodePublicKey, EncodePublicKey},
    PublicKey,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::Failure;

pub const IMAGE_TOKEN: &str = "x-beardr-image-token";
pub const BODY_LIMIT: usize = 4 * 1024;
const BASE_COMPONENTS: &str =
    "\"@method\" \"@path\" \"@query\" \"beardr-origin\" \"beardr-host-id\" \"content-digest\"";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Challenge,
    Pair,
    SelfRevoke,
    PushPut,
    PushGet,
    PushDelete,
    Read,
    /// Signed read of the shared agent overview. Unlike `Read`, it neither
    /// extends the device's idle lifetime nor issues a follow-up nonce, so a
    /// background poll cannot keep a registration alive or accumulate nonces.
    Overview,
    Socket,
    Image,
    /// Signed JSON body for a gateway action.
    Action,
}

impl Route {
    pub fn parse(method: &Method, uri: &Uri) -> Result<Self, Failure> {
        let (route, allowed, required): (_, &[_], &[_]) = match (method.as_str(), uri.path()) {
            ("POST", "/api/app/v1/challenge") => (Self::Challenge, &[], &[]),
            ("POST", "/api/app/v1/pair") => (Self::Pair, &[], &[]),
            ("DELETE", "/api/app/v1/device") => (Self::SelfRevoke, &[], &[]),
            ("PUT", "/api/app/v1/push-registration") => (Self::PushPut, &[], &[]),
            ("GET", "/api/app/v1/push-registration") => (Self::PushGet, &[], &[]),
            ("DELETE", "/api/app/v1/push-registration") => (Self::PushDelete, &[], &[]),
            ("GET", "/api/app/v1/overview") => (Self::Overview, &[], &[]),
            ("GET", "/api/ws" | "/api/graphics") => (Self::Socket, &[], &[]),
            (
                "GET",
                "/api/session" | "/api/hosts" | "/api/panes" | "/api/catalog" | "/api/build",
            ) => (Self::Read, &[], &[]),
            ("GET", "/api/keybindings") => (Self::Read, &["hostId", "path"], &["hostId"]),
            ("GET", "/api/herdr/keys") => (Self::Read, &["hostId"], &["hostId"]),
            ("GET", "/api/pane/preview") => (
                Self::Read,
                &["hostId", "paneId", "terminalId"],
                &["hostId", "paneId", "terminalId"],
            ),
            (
                "POST",
                "/api/close"
                | "/api/close/preview"
                | "/api/herdr/command"
                | "/api/pane/search"
                | "/api/local-page"
                | "/api/approval"
                | "/api/approval/preview",
            ) => (Self::Action, &[], &[]),
            ("POST", "/api/pane/image") => (
                Self::Image,
                &["hostId", "terminalId", "kind"],
                &["hostId", "terminalId"],
            ),
            _ => return Err(Failure::Invalid),
        };
        // All supported paths are literal and ASCII. In particular, there is
        // no separate decoding pass for the path covered by the signature.
        let mut seen = Vec::new();
        if let Some(query) = uri.query() {
            for pair in query.split('&') {
                let (key, value) = pair.split_once('=').ok_or(Failure::Invalid)?;
                if !allowed.contains(&key)
                    || seen.contains(&key)
                    || !valid_query_value(value)
                    || (key == "kind" && value != "video")
                {
                    return Err(Failure::Invalid);
                }
                seen.push(key);
            }
        }
        if required.iter().any(|key| !seen.contains(key)) {
            return Err(Failure::Invalid);
        }
        Ok(route)
    }

    fn content_type(self) -> Option<&'static str> {
        match self {
            Self::Pair | Self::Challenge | Self::PushPut | Self::Action => Some("application/json"),
            Self::Image => Some("application/octet-stream"),
            _ => None,
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Challenge => "beardr-app-challenge-v1",
            Self::Pair => "beardr-app-pair-v1",
            Self::Socket => "beardr-app-ws-v1",
            _ => "beardr-app-http-v1",
        }
    }
}

fn valid_query_value(value: &str) -> bool {
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%'
            && !(bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                && bytes.next().is_some_and(|b| b.is_ascii_hexdigit()))
        {
            return false;
        }
    }
    true
}

pub fn marked(headers: &HeaderMap) -> bool {
    headers.keys().any(|name| {
        let name = name.as_str();
        matches!(
            name,
            "authorization" | "signature" | "signature-input" | "content-digest"
        ) || name.starts_with("beardr-")
    })
}

fn field<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Failure> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .map(|value| value.to_str().map_err(|_| Failure::Invalid))
        .transpose()?;
    if values.next().is_some() {
        return Err(Failure::Invalid);
    }
    Ok(value)
}

fn required<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Failure> {
    field(headers, name)?.ok_or(Failure::Invalid)
}

pub fn hex_form(input: &str, size: usize) -> bool {
    input.len() == size
        && input
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn b64<const N: usize>(input: &str, url: bool) -> Result<[u8; N], Failure> {
    let engine = if url { &URL_SAFE_NO_PAD } else { &STANDARD };
    let mut bytes = [0u8; N];
    if engine.decode_slice(input, &mut bytes).ok() != Some(N) || engine.encode(bytes) != input {
        return Err(Failure::Invalid);
    }
    Ok(bytes)
}

#[derive(Clone)]
pub struct Key {
    pub encoded: String,
    pub fingerprint: String,
    verifying: VerifyingKey,
}

impl Key {
    pub fn parse(encoded: &str) -> Result<Self, Failure> {
        // P-256 SubjectPublicKeyInfo with an uncompressed point has 91 bytes.
        if encoded.len() != 122 {
            return Err(Failure::InvalidKey);
        }
        let der = b64::<91>(encoded, true).map_err(|_| Failure::InvalidKey)?;
        let public = PublicKey::from_public_key_der(&der).map_err(|_| Failure::InvalidKey)?;
        if !public
            .to_public_key_der()
            .is_ok_and(|value| value.as_bytes() == der)
        {
            return Err(Failure::InvalidKey);
        }
        Ok(Self {
            encoded: encoded.to_owned(),
            fingerprint: hex::encode(Sha256::digest(der)),
            verifying: VerifyingKey::from(public),
        })
    }
}

pub struct Signed {
    pub route: Route,
    pub origin: String,
    pub host: String,
    pub nonce: String,
    pub keyid: String,
    pub token_hash: Option<[u8; 32]>,
    pub created: u64,
    pub digest: [u8; 32],
    pub image_token: Option<String>,
    base: String,
    signature: Signature,
}

impl Signed {
    pub fn parse(method: &Method, uri: &Uri, headers: &HeaderMap) -> Result<Self, Failure> {
        if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
            return Err(Failure::Origin);
        }
        let route = Route::parse(method, uri)?;
        if uri.scheme().is_some()
            || uri.authority().is_some()
            || uri.to_string().len() > 4096
            || headers
                .iter()
                .map(|(name, value)| name.as_str().len() + value.len() + 4)
                .sum::<usize>()
                > 16 * 1024
            || headers.keys().any(|name| {
                let name = name.as_str();
                (name.starts_with("beardr-") && !matches!(name, "beardr-origin" | "beardr-host-id"))
                    || matches!(name, "content-encoding" | "trailer" | "expect")
            })
        {
            return Err(Failure::Invalid);
        }
        let video = route == Route::Image
            && uri
                .query()
                .is_some_and(|query| query.split('&').any(|field| field == "kind=video"));
        if let Some(length) = field(headers, "content-length")? {
            let length = length.parse::<u64>().map_err(|_| Failure::Invalid)?;
            if route.content_type().is_none() && length != 0 {
                return Err(Failure::Invalid);
            }
            let limit = if route == Route::Image {
                (if video {
                    crate::image::Kind::Video
                } else {
                    crate::image::Kind::Image
                })
                .max_bytes()
            } else {
                BODY_LIMIT
            };
            if length > limit as u64 {
                return Err(if video {
                    Failure::VideoTooLarge
                } else {
                    Failure::TooLarge(route == Route::Image)
                });
            }
        }
        if route.content_type().is_none() && headers.contains_key(header::TRANSFER_ENCODING) {
            return Err(Failure::Invalid);
        }
        let origin = required(headers, "beardr-origin")?;
        let host = required(headers, "beardr-host-id")?;
        if !hex_form(host, 32) || origin.len() > 300 {
            return Err(Failure::Invalid);
        }
        let content_digest = required(headers, "content-digest")?;
        let digest = b64::<32>(
            content_digest
                .strip_prefix("sha-256=:")
                .and_then(|s| s.strip_suffix(':'))
                .ok_or(Failure::Invalid)?,
            false,
        )?;
        let authorization = field(headers, "authorization")?;
        let token_hash = match authorization {
            Some(auth) => {
                let token = auth
                    .strip_prefix("Beardr ")
                    .filter(|token| hex_form(token, 64))
                    .ok_or(Failure::Unauthorized)?;
                Some(Sha256::digest(token.as_bytes()).into())
            }
            None => None,
        };
        if (route == Route::Pair && authorization.is_some())
            || (!matches!(route, Route::Pair | Route::Challenge) && authorization.is_none())
        {
            return Err(Failure::Unauthorized);
        }
        let content_type = field(headers, "content-type")?;
        if content_type != route.content_type() {
            return Err(if route.content_type().is_none() {
                Failure::Invalid
            } else {
                if video {
                    Failure::InvalidVideoFormat
                } else {
                    Failure::MediaType(route == Route::Image)
                }
            });
        }
        let image_token = field(headers, IMAGE_TOKEN)?;
        if (route == Route::Image && !image_token.is_some_and(|token| hex_form(token, 32)))
            || (route != Route::Image && image_token.is_some())
        {
            return Err(Failure::Invalid);
        }
        let mut components = BASE_COMPONENTS.to_owned();
        let mut base = format!("\"@method\": {}\n\"@path\": {}\n\"@query\": ?{}\n\"beardr-origin\": {origin}\n\"beardr-host-id\": {host}\n\"content-digest\": {content_digest}\n", method.as_str(), uri.path(), uri.query().unwrap_or(""));
        for (name, value) in [
            ("authorization", authorization),
            ("content-type", content_type),
            (IMAGE_TOKEN, image_token),
        ] {
            if let Some(value) = value {
                use std::fmt::Write as _;
                write!(components, " \"{name}\"").unwrap();
                writeln!(base, "\"{name}\": {value}").unwrap();
            }
        }
        let received = required(headers, "signature-input")?;
        let suffix = received.split_once(";created=").ok_or(Failure::Invalid)?.1;
        let (created, suffix) = suffix.split_once(";nonce=\"").ok_or(Failure::Invalid)?;
        let created = created
            .parse::<u64>()
            .ok()
            .filter(|time| *time <= 999_999_999_999_999)
            .ok_or(Failure::Invalid)?;
        let (nonce, suffix) = suffix.split_once("\";keyid=\"").ok_or(Failure::Invalid)?;
        let (keyid, _) = suffix.split_once('"').ok_or(Failure::Invalid)?;
        if !hex_form(keyid, 64) {
            return Err(Failure::Invalid);
        }
        if route == Route::Challenge {
            b64::<16>(nonce, true)?;
        } else {
            b64::<24>(nonce, true)?;
        }
        let tag = route.tag();
        let params = format!("({components});created={created};nonce=\"{nonce}\";keyid=\"{keyid}\";alg=\"ecdsa-p256-sha256\";tag=\"{tag}\"");
        if received.strip_prefix("beardr=") != Some(params.as_str()) {
            return Err(Failure::Invalid);
        }
        base.push_str("\"@signature-params\": ");
        base.push_str(&params);
        let raw = required(headers, "signature")?
            .strip_prefix("beardr=:")
            .and_then(|s| s.strip_suffix(':'))
            .ok_or(Failure::Invalid)?;
        let signature =
            Signature::from_slice(&b64::<64>(raw, false)?).map_err(|_| Failure::Unauthorized)?;
        Ok(Self {
            route,
            origin: origin.into(),
            host: host.into(),
            nonce: nonce.into(),
            keyid: keyid.into(),
            token_hash,
            created,
            digest,
            image_token: image_token.map(str::to_owned),
            base,
            signature,
        })
    }

    pub fn verify(&self, key: &Key) -> Result<(), Failure> {
        if self.keyid != key.fingerprint
            || key
                .verifying
                .verify(self.base.as_bytes(), &self.signature)
                .is_err()
        {
            return Err(Failure::Unauthorized);
        }
        Ok(())
    }

    pub fn verify_digest(&self, bytes: &[u8]) -> Result<(), Failure> {
        let hash: [u8; 32] = Sha256::digest(bytes).into();
        digest_matches(&self.digest, &hash)
    }
}

pub fn digest_matches(expected: &[u8; 32], actual: &[u8; 32]) -> Result<(), Failure> {
    if bool::from(expected.ct_eq(actual)) {
        Ok(())
    } else {
        Err(Failure::Digest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn shared_rfc9421_vectors() {
        let fixtures: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/app-auth-vectors.json"))
                .unwrap();
        let key = Key::parse(fixtures["public_key_spki_base64url"].as_str().unwrap()).unwrap();
        assert_eq!(key.fingerprint, fixtures["keyid"]);
        let examples = fixtures["valid"].as_array().unwrap();
        let decode = |example: &Value| {
            let mut headers = HeaderMap::new();
            for (name, value) in example["headers"].as_object().unwrap() {
                headers.append(
                    name.parse::<header::HeaderName>().unwrap(),
                    value.as_str().unwrap().parse().unwrap(),
                );
            }
            (
                headers,
                example["method"]
                    .as_str()
                    .unwrap()
                    .parse::<Method>()
                    .unwrap(),
                example["target"].as_str().unwrap().parse::<Uri>().unwrap(),
            )
        };
        for example in examples {
            let (headers, method, uri) = decode(example);
            let signed = Signed::parse(&method, &uri, &headers).unwrap();
            assert_eq!(signed.base, example["signature_base"]);
            signed.verify(&key).unwrap();
            signed
                .verify_digest(
                    &STANDARD
                        .decode(example["body_base64"].as_str().unwrap())
                        .unwrap(),
                )
                .unwrap();
            let der = STANDARD
                .decode(example["signature_der_base64"].as_str().unwrap())
                .unwrap();
            let raw = Signature::from_der(&der).unwrap();
            let r_length = der[3];
            let s_length = der[5 + usize::from(r_length)];
            assert_eq!(
                example["der_integer_lengths"],
                serde_json::json!([r_length, s_length])
            );
            assert_eq!(example["high_s"], raw.normalize_s().is_some());
            if example["id"] == "ws_terminal_short_r_high_s" {
                assert!(r_length <= 31 && s_length == 33 && raw.normalize_s().is_some());
            }
            assert_eq!(
                STANDARD.encode(raw.to_bytes()),
                example["signature_raw_base64"]
            );
            assert_eq!(raw, signed.signature);
        }
        for reject in fixtures["reject_der"].as_array().unwrap() {
            let der = STANDARD
                .decode(reject["der_base64"].as_str().unwrap())
                .unwrap();
            assert!(
                Signature::from_der(&der).is_err(),
                "unexpected DER success: {}",
                reject["id"]
            );
        }
        for reject in fixtures["reject"].as_array().unwrap() {
            let example = examples
                .iter()
                .find(|row| row["id"] == reject["from"])
                .unwrap();
            let (mut headers, mut method, mut uri) = decode(example);
            if let Some(value) = reject["method"].as_str() {
                method = value.parse().unwrap();
            }
            if let Some(value) = reject["target"].as_str() {
                uri = value.parse().unwrap();
            }
            for field in ["header_set", "header_append"] {
                if let Some(pair) = reject[field].as_array() {
                    let name = pair[0]
                        .as_str()
                        .unwrap()
                        .parse::<header::HeaderName>()
                        .unwrap();
                    let value = pair[1].as_str().unwrap().parse().unwrap();
                    if field == "header_set" {
                        headers.insert(name, value);
                    } else {
                        headers.append(name, value);
                    }
                }
            }
            let body = STANDARD
                .decode(
                    reject["body_base64"]
                        .as_str()
                        .or(example["body_base64"].as_str())
                        .unwrap(),
                )
                .unwrap();
            let result = Signed::parse(&method, &uri, &headers).and_then(|signed| {
                signed.verify(&key)?;
                signed.verify_digest(&body)
            });
            assert!(result.is_err(), "unexpected success: {}", reject["id"]);
        }
    }
}
