//! Client for the approval socket that the pi extension serves for each pane.
//!
//! The party that raises a request (the pi extension, `integrations/pi/beardr-approval`) owns
//! its lifetime. This module only asks that party whether a request is still pending and, on
//! a user's decision, hands the decision back together with the request identifier. A pane
//! showing a blocked state or a similar prompt is never evidence of a live request.
//!
//! Wire format: one connection carries one JSON line from the gateway and one JSON line back.
//! The socket lives in a private directory owned by the gateway's user; see [`directory`].

use std::{
    io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

const IO_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_REPLY: u64 = 4096;
pub const REQUEST_ID_LEN: usize = 32;

/// A request identifier is 128 random bits written as lowercase hex.
pub fn valid_request_id(id: &str) -> bool {
    id.len() == REQUEST_ID_LEN && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Directory that holds one socket per pane. `BEARDR_APPROVAL_DIR` overrides the default so a
/// test or a named herdr session can keep its own.
pub fn directory() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BEARDR_APPROVAL_DIR").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(runtime).join("beardr").join("approval"));
    }
    let home = std::env::var_os("HOME").filter(|dir| !dir.is_empty())?;
    Some(PathBuf::from(home).join(".local/state/beardr/approval"))
}

/// The extension derives the same name from `HERDR_SOCKET_PATH` and `HERDR_PANE_ID`, so two
/// herdr sessions that reuse a pane id never share a socket.
pub fn socket_path(directory: &Path, herdr_socket: &Path, pane_id: &str) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let mut hash = Sha256::new();
    hash.update(herdr_socket.as_os_str().as_bytes());
    hash.update([0]);
    hash.update(pane_id.as_bytes());
    directory.join(format!("{}.sock", &hex::encode(hash.finalize())[..32]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Deny,
}

impl Decision {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "approve" => Some(Self::Approve),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }

    fn wire(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Deny => "deny",
        }
    }
}

/// The request the extension is waiting on right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub request_id: String,
    pub tool: String,
    pub expires_at_ms: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The extension resolved the pending request with this decision.
    Applied,
    /// The request is not pending any more: decided, cancelled, replaced, expired or unknown.
    Stale,
    /// No extension answers for this pane, or its answer was not understood.
    Unavailable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingRow {
    request_id: String,
    tool: String,
    expires_at_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    ok: bool,
    #[serde(default)]
    pending: Option<PendingRow>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// Refuses sockets another account could have planted: the directory and the socket must be
/// owned by the gateway's user and closed to everyone else.
fn trusted(path: &Path) -> io::Result<()> {
    let euid = nix::unistd::geteuid().as_raw();
    let deny = || io::Error::new(io::ErrorKind::PermissionDenied, "untrusted approval socket");
    let socket = std::fs::symlink_metadata(path)?;
    if !socket.file_type().is_socket() || socket.uid() != euid || socket.mode() & 0o077 != 0 {
        return Err(deny());
    }
    let parent = std::fs::symlink_metadata(path.parent().ok_or_else(deny)?)?;
    if !parent.is_dir() || parent.uid() != euid || parent.mode() & 0o077 != 0 {
        return Err(deny());
    }
    Ok(())
}

async fn exchange(path: &Path, request: &Value) -> Option<Reply> {
    trusted(path).ok()?;
    timeout(IO_TIMEOUT, async {
        let mut stream = UnixStream::connect(path).await.ok()?;
        let mut line = serde_json::to_vec(request).ok()?;
        line.push(b'\n');
        stream.write_all(&line).await.ok()?;
        let mut reply = Vec::new();
        (&mut stream)
            .take(MAX_REPLY + 1)
            .read_to_end(&mut reply)
            .await
            .ok()?;
        if reply.len() as u64 > MAX_REPLY {
            return None;
        }
        let end = reply.iter().position(|b| *b == b'\n')?;
        serde_json::from_slice(&reply[..end]).ok()
    })
    .await
    .ok()
    .flatten()
}

/// Asks the extension which request is pending. `None` means there is none or the extension
/// did not answer; callers must then send no approval controls.
pub async fn pending(socket: &Path) -> Option<Pending> {
    let reply = exchange(socket, &json!({"v": 1, "op": "pending"})).await?;
    let row = reply.pending.filter(|_| reply.ok)?;
    (valid_request_id(&row.request_id)
        && !row.tool.is_empty()
        && row.tool.len() <= 64
        && !row.tool.chars().any(char::is_control))
    .then_some(Pending {
        request_id: row.request_id,
        tool: row.tool,
        expires_at_ms: row.expires_at_ms,
    })
}

/// Delivers a decision. Only an `applied` reply counts; every other answer leaves the request
/// undecided from the gateway's point of view.
pub async fn decide(socket: &Path, request_id: &str, decision: Decision) -> Outcome {
    let Some(reply) = exchange(
        socket,
        &json!({
            "v": 1,
            "op": "decide",
            "request_id": request_id,
            "decision": decision.wire(),
        }),
    )
    .await
    else {
        return Outcome::Unavailable;
    };
    match (reply.ok, reply.result.as_deref(), reply.error.as_deref()) {
        (true, Some("applied"), _) => Outcome::Applied,
        (false, _, Some("stale")) => Outcome::Stale,
        _ => Outcome::Unavailable,
    }
}

#[cfg(test)]
mod tests;
