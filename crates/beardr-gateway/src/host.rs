use std::{
    collections::HashMap,
    ffi::OsString,
    fs::File,
    io::{self, Read},
    net::IpAddr,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use axum::{
    body::Bytes,
    http::{HeaderMap, Request, StatusCode},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::TokioIo;
use nix::{
    fcntl::{open, openat, OFlag},
    sys::stat::Mode,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};

const API_TIMEOUT: Duration = Duration::from_secs(3);
const BINDINGS_MAX: u64 = 256 * 1024;

#[derive(Clone)]
pub struct LocalApi(pub PathBuf);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Node {
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    user: u64,
}

#[derive(Deserialize)]
struct Whois {
    #[serde(rename = "Node")]
    node: Node,
    #[serde(rename = "UserProfile")]
    profile: Option<Profile>,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(rename = "ID")]
    id: u64,
}

#[derive(Deserialize)]
pub struct Status {
    #[serde(rename = "Self")]
    pub local: Option<SelfNode>,
    #[serde(rename = "BackendState")]
    pub backend_state: String,
}

#[derive(Deserialize)]
pub struct SelfNode {
    #[serde(rename = "UserID", default)]
    user: u64,
    #[serde(rename = "Tags", default)]
    tags: Vec<String>,
    #[serde(rename = "DNSName")]
    pub dns_name: String,
}

impl LocalApi {
    pub async fn call(
        &self,
        path: &str,
        update: Option<(Vec<u8>, &str)>,
    ) -> Result<(StatusCode, HeaderMap, Bytes)> {
        timeout(API_TIMEOUT, async {
            let stream = UnixStream::connect(&self.0).await?;
            let (mut client, conn) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
            let driver = tokio::spawn(conn);
            let mut request = Request::builder()
                .uri(path)
                .header("host", "local-tailscaled.sock");
            let body = if let Some((body, etag)) = update {
                request = request
                    .method("POST")
                    .header("content-type", "application/json")
                    .header("if-match", etag);
                Bytes::from(body)
            } else {
                Bytes::new()
            };
            let response = client.send_request(request.body(Full::new(body))?).await;
            let result = async {
                let (parts, body) = response?.into_parts();
                let body = Limited::new(body, 8 * 1024 * 1024)
                    .collect()
                    .await
                    .map_err(|err| anyhow::anyhow!(err))?;
                Ok((parts.status, parts.headers, body.to_bytes()))
            }
            .await;
            driver.abort();
            result
        })
        .await
        .context("tailscaled LocalAPI timeout")?
    }

    pub async fn status(&self) -> Result<Status> {
        let (status, _, body) = self.call("/localapi/v0/status?peers=false", None).await?;
        ensure!(status.is_success(), "tailscaled status unavailable");
        Ok(serde_json::from_slice(&body)?)
    }

    /// The address must have been overwritten by Serve on a separately authenticated Unix peer.
    pub async fn owner(&self, ip: IpAddr) -> Result<bool> {
        let addr = std::net::SocketAddr::new(ip, 0);
        let (status, _, body) = self
            .call(&format!("/localapi/v0/whois?addr={addr}"), None)
            .await?;
        ensure!(status.is_success(), "unknown Tailscale peer");
        let peer: Whois = serde_json::from_slice(&body)?;
        let status = self.status().await?;
        let local = status.local.context("no Tailscale Self node")?;
        ensure!(
            status.backend_state == "Running",
            "Tailscale is not running"
        );
        Ok(peer.node.tags.is_empty()
            && local.tags.is_empty()
            && local.user != 0
            && peer.node.user == local.user
            && peer.profile.is_some_and(|profile| profile.id == local.user))
    }
}

#[derive(Clone)]
pub struct Herdr {
    pub socket: PathBuf,
    pub binary: OsString,
    pub label: String,
}

#[derive(Deserialize)]
pub struct Pane {
    pub pane_id: String,
    pub terminal_id: String,
    workspace_id: String,
    tab_id: String,
    label: Option<String>,
    title: Option<String>,
    agent: Option<String>,
}

impl Herdr {
    pub async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        timeout(API_TIMEOUT, async {
            let mut sock = UnixStream::connect(&self.socket)
                .await
                .context("connect to herdr")?;
            let mut request =
                serde_json::to_vec(&json!({"id":"beardr", "method":method, "params":params}))?;
            request.push(b'\n');
            sock.write_all(&request).await?;
            let mut response = Vec::new();
            BufReader::new(sock)
                .take(4 * 1024 * 1024)
                .read_until(b'\n', &mut response)
                .await?;
            ensure!(response.last() == Some(&b'\n'), "incomplete herdr reply");
            let mut reply: Value = serde_json::from_slice(&response)?;
            ensure!(reply["id"] == "beardr", "unexpected herdr reply ID");
            if let Some(error) = reply.get("error").filter(|error| !error.is_null()) {
                bail!(
                    "herdr rejected {method}: {}",
                    error["code"].as_str().unwrap_or("unknown")
                );
            }
            reply
                .get_mut("result")
                .map(Value::take)
                .context("missing herdr reply result")
        })
        .await
        .context("herdr API timeout")?
    }

    pub async fn panes(&self) -> Result<Vec<Pane>> {
        let mut reply = self.rpc("pane.list", json!({})).await?;
        Ok(serde_json::from_value(reply["panes"].take())?)
    }

    pub async fn list(&self) -> Result<Value> {
        let (panes, workspaces, tabs) = tokio::try_join!(
            self.panes(),
            self.rpc("workspace.list", json!({})),
            self.rpc("tab.list", json!({}))
        )?;
        fn labels<'a>(list: &'a Value, key: &str) -> Result<HashMap<&'a str, &'a str>> {
            Ok(list
                .as_array()
                .context("invalid herdr list")?
                .iter()
                .filter_map(|item| Some((item[key].as_str()?, item["label"].as_str()?)))
                .collect())
        }
        let workspaces = labels(&workspaces["workspaces"], "workspace_id")?;
        let tabs = labels(&tabs["tabs"], "tab_id")?;
        let platform = if cfg!(target_os = "macos") {
            "macos"
        } else if std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .is_ok_and(|version| version.to_ascii_lowercase().contains("microsoft"))
        {
            "wsl"
        } else {
            "linux"
        };
        Ok(Value::Array(panes.into_iter().map(|pane| {
            let mut item = json!({"paneId":pane.pane_id, "terminalId":pane.terminal_id,
                "label":pane.label.or(pane.title).unwrap_or_else(|| pane.pane_id.clone()),
                "host":{"id":"local", "label":self.label, "platform":platform},
                "workspace":{"id":pane.workspace_id, "label":workspaces.get(pane.workspace_id.as_str()).copied().unwrap_or(&pane.workspace_id)},
                "tab":{"id":pane.tab_id, "label":tabs.get(pane.tab_id.as_str()).copied().unwrap_or(&pane.tab_id)}});
            if let Some(agent) = pane.agent { item["agent"] = json!(agent); }
            item
        }).collect()))
    }

    pub async fn keys(&self, pane: &str, keys: Vec<String>) -> Result<()> {
        self.rpc("pane.send_keys", json!({"pane_id":pane,"keys":keys}))
            .await?;
        Ok(())
    }
}

/// Open path components relative to already-open directories, never following a symlink.
/// A concurrent rename therefore cannot redirect a checked path outside the directory.
pub fn keybindings(
    root: &Path,
    home: &Path,
    requested: Option<&str>,
) -> io::Result<Option<String>> {
    use nix::errno::Errno;
    let flags = OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW;
    let dir_flags = flags | OFlag::O_DIRECTORY;
    let path = match requested {
        None => PathBuf::from("keybindings.json"),
        Some(value) => {
            let expanded = value
                .strip_prefix("~/")
                .map(|relative| home.join(relative))
                .unwrap_or_else(|| PathBuf::from(value));
            if expanded.is_absolute() {
                expanded
                    .strip_prefix(root)
                    .map_err(|_| io::ErrorKind::PermissionDenied)?
                    .to_owned()
            } else {
                expanded
            }
        }
    };
    let components: Vec<_> = path
        .components()
        .map(|component| match component {
            Component::Normal(name) => Ok(name),
            _ => Err(io::ErrorKind::PermissionDenied),
        })
        .collect::<std::result::Result<_, _>>()?;
    let (name, dirs) = components
        .split_last()
        .ok_or(io::ErrorKind::PermissionDenied)?;
    // The pi agent directory can also contain credentials; it is not a public file tree.
    if *name != "keybindings.json" {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let opened = (|| {
        let mut handle = open(root, dir_flags, Mode::empty())?;
        for dir in dirs {
            handle = openat(&handle, *dir, dir_flags, Mode::empty())?;
        }
        openat(&handle, *name, flags | OFlag::O_NONBLOCK, Mode::empty())
    })();
    let file = match opened {
        Ok(handle) => File::from(handle),
        Err(Errno::ENOENT) => return Ok(None),
        Err(Errno::ELOOP | Errno::ENOTDIR) => return Err(io::ErrorKind::PermissionDenied.into()),
        Err(other) => return Err(other.into()),
    };
    if !file.metadata()?.is_file() || file.metadata()?.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut text = String::new();
    file.take(BINDINGS_MAX + 1).read_to_string(&mut text)?;
    if text.len() as u64 > BINDINGS_MAX {
        return Err(io::Error::other("keybindings file is too large"));
    }
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn keybindings_blocks_escape_and_handles_missing() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let root = home.join(".pi/agent");
        std::fs::create_dir_all(&root).unwrap();
        let secret = home.join("secret");
        std::fs::write(&secret, "no").unwrap();
        assert_eq!(keybindings(&root, home, None).unwrap(), None);
        std::fs::write(root.join("keybindings.json"), "{}").unwrap();
        assert_eq!(
            keybindings(&root, home, Some("~/.pi/agent/keybindings.json"))
                .unwrap()
                .as_deref(),
            Some("{}")
        );
        std::fs::write(root.join("auth.json"), "private").unwrap();
        std::fs::create_dir(root.join("symlink")).unwrap();
        symlink(&secret, root.join("symlink/keybindings.json")).unwrap();
        symlink(home, root.join("dirlink")).unwrap();
        std::fs::create_dir(root.join("hardlink")).unwrap();
        std::fs::hard_link(&secret, root.join("hardlink/keybindings.json")).unwrap();
        for path in [
            "../../keybindings.json",
            "auth.json",
            "symlink/keybindings.json",
            "hardlink/keybindings.json",
            "dirlink/keybindings.json",
            "~/keybindings.json",
        ] {
            assert_eq!(
                keybindings(&root, home, Some(path)).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
}
