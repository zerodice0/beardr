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
    assert_eq!(seen[0], json!({"v": 1, "op": "pending"}));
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
    assert_eq!(decide(&path, ID, Decision::Approve).await, Outcome::Applied);
    assert_eq!(decide(&path, ID, Decision::Deny).await, Outcome::Stale);
    assert_eq!(
        decide(&path, ID, Decision::Deny).await,
        Outcome::Unavailable
    );
    assert_eq!(
        decide(&path, ID, Decision::Deny).await,
        Outcome::Unavailable
    );
    let seen = server.await.unwrap();
    assert_eq!(
        seen[0],
        json!({"v": 1, "op": "decide", "request_id": ID, "decision": "approve"})
    );
    assert_eq!(seen[1]["decision"], "deny");
}

#[tokio::test]
async fn missing_or_untrusted_sockets_are_unavailable_without_connecting() {
    let dir = private_dir();
    assert_eq!(
        decide(&dir.path().join("none.sock"), ID, Decision::Approve).await,
        Outcome::Unavailable
    );
    // A world-accessible socket may belong to anyone; it must not be asked.
    let open = dir.path().join("open.sock");
    let server = serve(&open, vec![]);
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(pending(&open).await, None);
    assert_eq!(
        decide(&open, ID, Decision::Approve).await,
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
        decide(&path, ID, Decision::Approve).await,
        Outcome::Unavailable
    );
    server.await.unwrap();
}
