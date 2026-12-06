use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

pub const STATUS_PREFIX: &str = "Tailscale owner auto-auth: ";
pub const RISK: &str = "Apps on eligible devices on the same Tailscale account, including phones and other computers, may gain shell access without pairing.";
const DISABLE_UNCONFIRMED: &str = "disabled; warning: saved state is unconfirmed. Owner auto-auth may turn back on after a restart. Fix gateway state storage and run owner-auth disable again before restarting.";

pub fn reported_status(reply: &str) -> Option<&str> {
    reply.lines().find_map(|line| {
        line.strip_prefix(STATUS_PREFIX)
            .filter(|state| matches!(state.split(';').next(), Some("enabled" | "disabled")))
    })
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    enabled: bool,
}

struct Policy {
    enabled: bool,
    generation: u64,
    disable_unconfirmed: bool,
}

pub struct OwnerAuth {
    path: PathBuf,
    policy: Mutex<Policy>,
    pub changes: tokio::sync::Mutex<()>,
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
            changes: tokio::sync::Mutex::new(()),
            policy: Mutex::new(Policy {
                enabled,
                generation: 0,
                disable_unconfirmed: false,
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
        let policy = self.policy.lock().unwrap();
        match (policy.enabled, policy.disable_unconfirmed) {
            (true, _) => "enabled",
            (false, true) => DISABLE_UNCONFIRMED,
            (false, false) => "disabled",
        }
    }

    // Bump the generation on every transition so that disabling and
    // immediately re-enabling never restores old grants.
    pub fn publish(&self, enabled: bool) {
        let mut policy = self.policy.lock().unwrap();
        if policy.enabled != enabled {
            policy.generation = policy.generation.wrapping_add(1);
            policy.enabled = enabled;
        }
        // Disable takes effect before persistence. Keep reporting the saved
        // state as unconfirmed until the replacement is durable.
        policy.disable_unconfirmed = !enabled;
    }

    pub fn persist(&self, enabled: bool) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("missing gateway state directory")?;
        let directory = File::open(parent)?;
        self.replace(parent, enabled)?;
        if let Err(err) = directory.sync_all() {
            // The rename already happened. Try to undo a failed enable so it
            // cannot become active on restart despite failing at runtime.
            if enabled
                && self
                    .replace(parent, false)
                    .and_then(|()| Ok(directory.sync_all()?))
                    .is_err()
            {
                eprintln!("Warning: could not confirm automatic owner authentication is disabled on disk; fix gateway state before restarting.");
            }
            return Err(err).context("sync gateway state directory");
        }
        if !enabled {
            self.policy.lock().unwrap().disable_unconfirmed = false;
        }
        Ok(())
    }

    fn replace(&self, parent: &Path, enabled: bool) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut temp, &Saved { enabled })?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(&self.path)?;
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
    policy.persist(true).unwrap();
    policy.publish(true);
    let generation = policy.generation().unwrap();
    policy.persist(true).unwrap();
    policy.publish(true);
    assert_eq!(policy.generation(), Some(generation));
    assert!(OwnerAuth::load(dir.path()).enabled());
    std::fs::set_permissions(&policy.path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!OwnerAuth::load(dir.path()).enabled());
    policy.publish(false);
    policy.persist(false).unwrap();
    assert!(!OwnerAuth::load(dir.path()).enabled());
    policy.persist(true).unwrap();
    policy.publish(true);
    assert_ne!(policy.generation(), Some(generation));
    std::fs::write(&policy.path, b"{broken").unwrap();
    assert!(!OwnerAuth::load(dir.path()).enabled());
}
