use super::*;
use std::os::unix::fs::PermissionsExt;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::UnixListener,
};

fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

/// Answers each connection with the next canned line and records what it was sent.
fn serve(path: &Path, replies: Vec<&'static str>) -> tokio::task::JoinHandle<Vec<Value>> {
    let listener = UnixListener::bind(path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    tokio::spawn(async move {
        let mut seen = Vec::new();
        for reply in replies {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            seen.push(serde_json::from_str(&line).unwrap());
            let line = if reply.ends_with('\n') {
                reply.to_owned()
            } else {
                format!("{reply}\n")
            };
            stream.get_mut().write_all(line.as_bytes()).await.unwrap();
        }
        seen
    })
}

const ID: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "fedcba9876543210fedcba9876543210";

#[test]
fn socket_name_matches_the_extension_derivation() {
    // The same vector is asserted in the pi extension's tests.
    let path = socket_path(Path::new("/run/a"), Path::new("/tmp/herdr.sock"), "w1:p1");
    assert_eq!(
        path,
        Path::new("/run/a/1567cc809255fd68382d1c5476fa68a3.sock")
    );
    assert_ne!(
        path,
        socket_path(Path::new("/run/a"), Path::new("/tmp/other.sock"), "w1:p1")
    );
}

#[test]
fn review_tokens_are_fixed_width_lowercase_hex() {
    assert!(valid_review_token(TOKEN));
    for bad in [
        "",
        "0123",
        &TOKEN.to_uppercase(),
        &format!("{TOKEN}0"),
        "g123456789abcdef0123456789abcdef",
    ] {
        assert!(!valid_review_token(bad), "{bad}");
    }
}

#[test]
fn request_ids_are_fixed_width_lowercase_hex() {
    assert!(valid_request_id(ID));
    for bad in [
        "",
        "0123",
        &ID.to_uppercase(),
        &format!("{ID}0"),
        "g123456789abcdef0123456789abcdef",
    ] {
        assert!(!valid_request_id(bad), "{bad}");
    }
}

#[tokio::test]
async fn pending_reads_the_live_request_and_rejects_malformed_rows() {
    let dir = private_dir();
    let path = dir.path().join("p.sock");
    let server = serve(
        &path,
        vec![
            r#"{"ok":true,"pending":{"request_id":"0123456789abcdef0123456789abcdef","tool":"bash","expires_at_ms":42}}"#,
            r#"{"ok":true,"pending":null}"#,
            r#"{"ok":true,"pending":{"request_id":"short","tool":"bash","expires_at_ms":42}}"#,
            r#"{"ok":false,"pending":{"request_id":"0123456789abcdef0123456789abcdef","tool":"bash","expires_at_ms":42}}"#,
            "not json\n",
        ],
    );
    let live = pending(&path).await.unwrap();
    assert_eq!(
        live,
        Pending {
            request_id: ID.into(),
            tool: "bash".into(),
            expires_at_ms: 42
        }
    );
    for _ in 0..4 {
        assert_eq!(pending(&path).await, None);
    }
    let seen = server.await.unwrap();
    assert_eq!(seen[0], json!({"v": 2, "op": "pending"}));
}

#[tokio::test]
async fn decision_is_applied_only_on_an_explicit_applied_reply() {
    let dir = private_dir();
    let path = dir.path().join("d.sock");
    let server = serve(
        &path,
        vec![
            "{\"ok\":true,\"result\":\"applied\"}\n",
            "{\"ok\":false,\"error\":\"stale\"}\n",
            "{\"ok\":true}\n",
            "{\"ok\":false,\"error\":\"other\"}\n",
        ],
    );
    assert_eq!(
        decide(&path, ID, TOKEN, Decision::Approve).await,
        Outcome::Applied
    );
    assert_eq!(
        decide(&path, ID, TOKEN, Decision::Deny).await,
        Outcome::Stale
    );
    assert_eq!(
        decide(&path, ID, TOKEN, Decision::Deny).await,
        Outcome::Unavailable
    );
    assert_eq!(
        decide(&path, ID, TOKEN, Decision::Deny).await,
        Outcome::Unavailable
    );
    let seen = server.await.unwrap();
    assert_eq!(
        seen[0],
        json!({"v": 2, "op": "decide", "request_id": ID, "review": TOKEN, "decision": "approve"})
    );
    assert_eq!(seen[1]["decision"], "deny");
}

#[tokio::test]
async fn missing_or_untrusted_sockets_are_unavailable_without_connecting() {
    let dir = private_dir();
    assert_eq!(
        decide(&dir.path().join("none.sock"), ID, TOKEN, Decision::Approve).await,
        Outcome::Unavailable
    );
    // A world-accessible socket may belong to anyone; it must not be asked.
    let open = dir.path().join("open.sock");
    let server = serve(&open, vec![]);
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(pending(&open).await, None);
    assert_eq!(
        decide(&open, ID, TOKEN, Decision::Approve).await,
        Outcome::Unavailable
    );
    server.abort();
    // The same holds for a socket in a directory other users can enter.
    let shared = tempfile::tempdir().unwrap();
    std::fs::set_permissions(shared.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let inside = shared.path().join("s.sock");
    let server = serve(&inside, vec![]);
    assert_eq!(pending(&inside).await, None);
    server.abort();
}

#[tokio::test]
async fn an_oversized_reply_is_discarded() {
    let dir = private_dir();
    let path = dir.path().join("big.sock");
    let big: &'static str = Box::leak(format!("{}\n", "x".repeat(5000)).into_boxed_str());
    let server = serve(&path, vec![big]);
    assert_eq!(
        decide(&path, ID, TOKEN, Decision::Approve).await,
        Outcome::Unavailable
    );
    server.await.unwrap();
}

fn described(
    request_id: &str,
    tool: &str,
    detail: &str,
    expires: u64,
    review: &str,
) -> &'static str {
    Box::leak(
        json!({"ok": true, "request": {
            "request_id": request_id, "tool": tool, "detail": detail,
            "expires_at_ms": expires, "review": review,
        }})
        .to_string()
        .into_boxed_str(),
    )
}

#[tokio::test]
async fn describe_returns_the_whole_content_and_token_only_for_the_asked_request() {
    let dir = private_dir();
    let path = dir.path().join("describe.sock");
    let other = "ffffffffffffffffffffffffffffffff";
    let detail = "echo \"é😀\"\n\u{202e}rm";
    let server = serve(
        &path,
        vec![
            described(ID, "bash", detail, u64::MAX, TOKEN),
            described(other, "bash", "x", u64::MAX, TOKEN),
            described(ID, "", "x", u64::MAX, TOKEN),
            described(ID, "ba\nsh", "x", u64::MAX, TOKEN),
            described(ID, "bash", "", u64::MAX, TOKEN),
            described(ID, "bash", "x", u64::MAX, "SHORT"),
            described(ID, "bash", "x", u64::MAX, &TOKEN.to_uppercase()),
            r#"{"ok":false,"error":"stale"}"#,
            r#"{"ok":false,"error":"unreviewable"}"#,
            r#"{"ok":false,"error":"invalid"}"#,
            r#"{"ok":true}"#,
            r#"{"ok":true,"request":{"request_id":"0123456789abcdef0123456789abcdef","tool":"bash","detail":"x","expires_at_ms":1,"review":"fedcba9876543210fedcba9876543210","truncated":true}}"#,
            // A reply that is not tied to a request, or that carries a token with an error.
            r#"{"ok":false,"error":"unreviewable","request":{"request_id":"0123456789abcdef0123456789abcdef","tool":"bash","detail":"x","expires_at_ms":1,"review":"fedcba9876543210fedcba9876543210"}}"#,
        ],
    );
    match describe(&path, ID).await {
        Review::Described(found) => {
            assert_eq!(found.detail, detail, "content is passed on byte for byte");
            assert_eq!(found.review_token, TOKEN);
            assert_eq!(found.tool, "bash");
            assert_eq!(found.expires_at_ms, u64::MAX);
            let printed = format!("{found:?}");
            assert!(
                !printed.contains(TOKEN) && !printed.contains("rm"),
                "{printed}"
            );
        }
        other => panic!("{other:?}"),
    }
    // A reply about another request, or with an unusable field, gives no token.
    for _ in 0..6 {
        assert_eq!(describe(&path, ID).await, Review::Unavailable);
    }
    assert_eq!(describe(&path, ID).await, Review::Stale);
    assert_eq!(describe(&path, ID).await, Review::Unreviewable);
    for _ in 0..4 {
        assert_eq!(describe(&path, ID).await, Review::Unavailable);
    }
    let seen = server.await.unwrap();
    assert_eq!(seen[0], json!({"v": 2, "op": "describe", "request_id": ID}));
}

#[tokio::test]
async fn an_expired_description_gives_no_token() {
    let dir = private_dir();
    let path = dir.path().join("expired.sock");
    let server = serve(
        &path,
        vec![
            described(ID, "bash", "x", 1_000, TOKEN),
            described(ID, "bash", "x", 1_001, TOKEN),
        ],
    );
    assert_eq!(describe_at(&path, ID, 1_000).await, Review::Stale);
    assert!(matches!(
        describe_at(&path, ID, 1_000).await,
        Review::Described(_)
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn content_that_does_not_fit_one_reply_is_never_offered() {
    let dir = private_dir();
    let path = dir.path().join("long.sock");
    // The reply is exactly MAX_REPLY bytes with its newline: accepted. One more: discarded.
    let overhead = described(ID, "bash", "", u64::MAX, TOKEN).len() + 1;
    let fits = "a".repeat(MAX_REPLY as usize - overhead);
    let too_long = format!("{fits}a");
    let server = serve(
        &path,
        vec![
            described(ID, "bash", &fits, u64::MAX, TOKEN),
            described(ID, "bash", &too_long, u64::MAX, TOKEN),
        ],
    );
    match describe(&path, ID).await {
        Review::Described(found) => assert_eq!(found.detail, fits),
        other => panic!("{other:?}"),
    }
    assert_eq!(describe(&path, ID).await, Review::Unavailable);
    server.await.unwrap();
}

#[tokio::test]
async fn describe_and_decide_do_not_connect_to_untrusted_sockets() {
    let dir = private_dir();
    let open = dir.path().join("open.sock");
    let server = serve(&open, vec![]);
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(describe(&open, ID).await, Review::Unavailable);
    assert_eq!(
        describe(&dir.path().join("none.sock"), ID).await,
        Review::Unavailable
    );
    server.abort();
}
