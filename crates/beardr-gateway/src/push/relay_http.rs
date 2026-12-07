use reqwest::{header, Client, Method, Url};
use serde::Deserialize;
use std::time::{Duration, UNIX_EPOCH};

pub(crate) const ABSENT: &str = "This build has no app push relay";
// The relay's longest quota window resets at the next UTC midnight.
const MAX_RETRY_AFTER: u64 = 86_400;

pub(crate) fn configured() -> bool {
    endpoint(option_env!("BEARDR_PUSH_RELAY_ORIGIN").unwrap_or_default()).is_some()
}

fn endpoint(base: &str) -> Option<Url> {
    let (scheme, authority) = base.split_once("://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if !scheme.eq_ignore_ascii_case("https")
        || authority.contains(['/', '\\', '@', '?', '#'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = Url::parse(base).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub(super) struct Relay {
    base: Url,
    client: Client,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Accepted,
    Deleted,
    Gone,
    Retry {
        not_before: u64,
        reason: &'static str,
    },
    Pause {
        until: u64,
        reason: &'static str,
    },
    Reject(&'static str),
}

#[derive(Deserialize)]
struct Reply<'a> {
    error: Option<&'a str>,
    detail: Option<&'a str>,
    status: Option<&'a str>,
}

fn retry_after(headers: &header::HeaderMap, now: u64) -> Option<u64> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?;
    let limit = now.saturating_add(MAX_RETRY_AFTER);
    if !value.is_empty() && value.bytes().all(|c| c.is_ascii_digit()) {
        let delay = value.trim_start_matches('0');
        let seconds = if delay.is_empty() {
            0
        } else {
            delay.parse().unwrap_or(u64::MAX)
        };
        Some(now.saturating_add(seconds).min(limit))
    } else {
        let seconds = httpdate::parse_http_date(value)
            .ok()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Some(seconds.clamp(now, limit))
    }
}

fn boundary(now: u64, length: u64) -> u64 {
    now.saturating_add(length - now % length)
}

fn classify(
    status: u16,
    platform: Option<&str>,
    body: &[u8],
    retry: Option<u64>,
    now: u64,
) -> Outcome {
    use Outcome::*;
    let later = |reason| Retry {
        not_before: retry.unwrap_or(now),
        reason,
    };
    let reply = serde_json::from_slice::<Reply<'_>>(body).ok();
    if status == 204 {
        return Deleted;
    }
    if status == 202 && reply.as_ref().and_then(|r| r.status) == Some("accepted") {
        return Accepted;
    }
    if let Some(ref reply) = reply {
        match (status, reply.error, reply.detail) {
            (401, Some("invalid_token"), _)
            | (410, Some("unregistered" | "invalid_registration"), _) => return Gone,
            (429, Some("rate_limited"), _) => {
                return later("rate_limited").at_least(boundary(now, 60))
            }
            (429, Some("registration_limited"), _) => {
                return later("registration_limited").at_least(boundary(now, MAX_RETRY_AFTER))
            }
            (409, Some("registration_changed"), _) => return later("registration_changed"),
            (503, Some("storage_unavailable"), Some("daily_quota")) => {
                return later("storage_daily_quota")
                    .at_least(retry.unwrap_or_else(|| boundary(now, MAX_RETRY_AFTER)))
            }
            (503, Some("storage_unavailable"), Some("storage_full")) => {
                return Reject("storage_full")
            }
            (503, Some("storage_unavailable"), _) => return later("storage_unavailable"),
            (503, Some("fcm_unavailable"), _) => return later("fcm_unavailable"),
            (502, Some("fcm_rejected"), _) => return Reject("fcm_rejected"),
            (500, Some("fcm_configuration_error" | "internal_error"), _) => {
                return Reject("relay_configuration_or_internal_error")
            }
            (400, Some("invalid_json" | "invalid_ciphertext" | "invalid_fcm_token"), _)
            | (404, Some("not_found"), _)
            | (405, Some("method_not_allowed"), _)
            | (413, Some("too_large" | "ciphertext_too_large"), _)
            | (415, Some("unsupported_media_type"), _) => return Reject("relay_request_rejected"),
            _ => {}
        }
    }
    // Platform responses do not carry Worker authorization decisions. Never log their body.
    let text = String::from_utf8_lossy(body).to_ascii_lowercase();
    let has_code = |code: &str| {
        platform == Some(code)
            || text.contains(&format!("error code: {code}"))
            || text.contains(&format!("error {code}"))
            || text.trim() == code
    };
    if has_code("1027") {
        Pause {
            until: boundary(now, MAX_RETRY_AFTER),
            reason: "platform_1027",
        }
    } else if has_code("1102") {
        later("platform_1102_delivery_unknown")
    } else {
        later("relay_response_delivery_unknown")
    }
}

impl Outcome {
    fn at_least(self, time: u64) -> Self {
        match self {
            Self::Retry { not_before, reason } => Self::Retry {
                not_before: not_before.max(time),
                reason,
            },
            other => other,
        }
    }
}

impl Relay {
    pub fn from_build() -> Option<Self> {
        let base = endpoint(option_env!("BEARDR_PUSH_RELAY_ORIGIN")?)?;
        Some(Self {
            base,
            client: Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .no_proxy()
                .timeout(Duration::from_secs(8))
                .build()
                .ok()?,
        })
    }

    #[cfg(test)]
    pub fn local(base: Url, client: Client) -> Self {
        Self { base, client }
    }

    pub async fn request(&self, token: &str, ciphertext: Option<&str>) -> Outcome {
        let mut url = self.base.clone();
        url.set_path(if ciphertext.is_some() {
            "/v1/send"
        } else {
            "/v1/registrations"
        });
        let method = if ciphertext.is_some() {
            Method::POST
        } else {
            Method::DELETE
        };
        let mut request = self.client.request(method, url).bearer_auth(token);
        if let Some(ciphertext) = ciphertext {
            // Serialize only the Worker contract fields; secrets never go in the body or URL.
            let body = serde_json::json!({"ciphertext": ciphertext}).to_string();
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let now = super::relay::unix_seconds;
        let no_response = || Outcome::Retry {
            not_before: now(),
            reason: "relay_network_delivery_unknown",
        };
        let Ok(mut response) = request.send().await else {
            return no_response();
        };
        let status = response.status().as_u16();
        let retry = retry_after(response.headers(), now());
        let platform = response
            .headers()
            .get("cf-error-code")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut bytes = Vec::new();
        // Read only a bounded prefix; enough for Worker JSON and the platform error heading.
        const LIMIT: usize = 8192;
        while bytes.len() < LIMIT {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    bytes.extend_from_slice(&chunk[..chunk.len().min(LIMIT - bytes.len())])
                }
                Ok(None) => break,
                Err(_) => return no_response(),
            }
        }
        classify(status, platform.as_deref(), &bytes, retry, now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Outcome::*;

    #[test]
    fn exact_worker_errors_are_distinct_from_platform_responses() {
        let check = |code, body: &str| classify(code, None, body.as_bytes(), Some(93), 61);
        for (status, code, expected) in [
            (401, "invalid_token", Gone),
            (410, "unregistered", Gone),
            (410, "invalid_registration", Gone),
            (
                429,
                "rate_limited",
                Retry {
                    not_before: 120,
                    reason: "rate_limited",
                },
            ),
            (
                409,
                "registration_changed",
                Retry {
                    not_before: 93,
                    reason: "registration_changed",
                },
            ),
            (
                500,
                "fcm_configuration_error",
                Reject("relay_configuration_or_internal_error"),
            ),
            (
                500,
                "internal_error",
                Reject("relay_configuration_or_internal_error"),
            ),
            (502, "fcm_rejected", Reject("fcm_rejected")),
            (
                503,
                "fcm_unavailable",
                Retry {
                    not_before: 93,
                    reason: "fcm_unavailable",
                },
            ),
            (400, "invalid_ciphertext", Reject("relay_request_rejected")),
        ] {
            assert_eq!(check(status, &format!(r#"{{"error":"{code}"}}"#)), expected);
        }
        assert_eq!(
            check(
                503,
                r#"{"error":"storage_unavailable","detail":"daily_quota"}"#
            ),
            Retry {
                not_before: 93,
                reason: "storage_daily_quota"
            }
        );
        assert_eq!(
            check(
                503,
                r#"{"error":"storage_unavailable","detail":"storage_full"}"#
            ),
            Reject("storage_full")
        );
        assert_eq!(
            check(503, r#"{"error":"storage_unavailable","detail":"other"}"#),
            Retry {
                not_before: 93,
                reason: "storage_unavailable"
            }
        );
        assert_eq!(
            check(503, "<h1>Error 1027</h1>"),
            Pause {
                until: 86400,
                reason: "platform_1027"
            }
        );
        assert_eq!(
            check(503, "error code: 1102"),
            Retry {
                not_before: 93,
                reason: "platform_1102_delivery_unknown"
            }
        );
        for status in [401, 410, 502] {
            assert_eq!(
                check(status, "<html>upstream error</html>"),
                Retry {
                    not_before: 93,
                    reason: "relay_response_delivery_unknown"
                }
            );
        }
    }

    #[test]
    fn accepts_delta_and_http_date_but_not_invalid_retry_headers() {
        let mut headers = header::HeaderMap::new();
        for (value, expected) in [
            ("32", Some(93)),
            ("Thu, 01 Jan 1970 00:01:33 GMT", Some(93)),
            ("Thu, 01 Jan 1970 00:00:30 GMT", Some(61)),
            ("Fri, 02 Jan 1970 00:02:00 GMT", Some(61 + MAX_RETRY_AFTER)),
            ("999999999", Some(61 + MAX_RETRY_AFTER)),
            ("184467440737095516160000", Some(61 + MAX_RETRY_AFTER)),
            ("00000000000000000000000032", Some(93)),
            ("-1", None),
        ] {
            headers.insert(header::RETRY_AFTER, value.parse().unwrap());
            assert_eq!(retry_after(&headers, 61), expected);
        }
        assert!(endpoint("https://relay.example:444").is_some());
        for invalid in [
            "",
            "http://relay.example",
            "https://user@relay.example",
            "https://relay.example/path",
            "https://relay.example/path/..",
            "https://relay.example\\\\",
            "https://@relay.example",
            "https://relay.example/?url=a",
        ] {
            assert!(endpoint(invalid).is_none());
        }
    }
}
