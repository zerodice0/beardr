use std::{
    fs::OpenOptions,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

pub const STATUS_PREFIX: &str = "Tailscale owner auto-auth: ";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    enabled: bool,
}

struct Policy {
    enabled: bool,
    generation: u64,
}

pub struct OwnerAuth {
    path: PathBuf,
    policy: Mutex<Policy>,
}

impl OwnerAuth {
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("owner-auth.json");
        let enabled = match read(&path) {
            Ok(enabled) => enabled,
            Err(err) => {
                eprintln!("Tailscale owner auto-auth disabled: invalid owner-auth.json: {err:#}");
                false
            }
        };
        Self {
            path,
            policy: Mutex::new(Policy {
                enabled,
                generation: 0,
            }),
        }
    }

    pub fn generation(&self) -> Option<u64> {
        let policy = self.policy.lock().unwrap();
        policy.enabled.then_some(policy.generation)
    }

    pub fn enabled(&self) -> bool {
        self.generation().is_some()
    }

    pub fn status(&self) -> &'static str {
        if self.enabled() {
            "enabled"
        } else {
            "disabled"
        }
    }

    // Publish only after a successful save. Bump the generation on every
    // transition so that disabling and immediately re-enabling revokes old grants.
    pub fn set(&self, enabled: bool) -> Result<()> {
        let mut policy = self.policy.lock().unwrap();
        let parent = self
            .path
            .parent()
            .context("missing gateway state directory")?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut temp, &Saved { enabled })?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(&self.path)?;
        if policy.enabled != enabled {
            policy.generation = policy.generation.wrapping_add(1);
            policy.enabled = enabled;
        }
        Ok(())
    }
}

fn read(path: &Path) -> Result<bool> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == nix::unistd::geteuid().as_raw()
            && metadata.mode() & 0o777 == 0o600,
        "owner-auth.json must be owned by this user with mode 0600"
    );
    let mut data = Vec::new();
    file.take(1025).read_to_end(&mut data)?;
    ensure!(data.len() <= 1024, "owner-auth.json is too large");
    Ok(serde_json::from_slice::<Saved>(&data)?.enabled)
}

#[test]
fn explicit_policy_persists_and_invalid_file_fails_closed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let policy = OwnerAuth::load(dir.path());
    assert!(!policy.enabled());
    policy.set(true).unwrap();
    let generation = policy.generation().unwrap();
    policy.set(true).unwrap();
    assert_eq!(policy.generation(), Some(generation));
    assert!(OwnerAuth::load(dir.path()).enabled());
    std::fs::set_permissions(&policy.path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!OwnerAuth::load(dir.path()).enabled());
    policy.set(false).unwrap();
    assert!(!OwnerAuth::load(dir.path()).enabled());
    policy.set(true).unwrap();
    assert_ne!(policy.generation(), Some(generation));
    std::fs::write(&policy.path, b"{broken").unwrap();
    assert!(!OwnerAuth::load(dir.path()).enabled());
}
