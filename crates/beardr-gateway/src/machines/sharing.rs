use super::*;
use serde::Serialize;

const CHECK_LIMIT: Duration = Duration::from_secs(9);
const CHECK_CONCURRENCY: usize = 2;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareRow {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub shared: bool,
    pub legacy: bool,
    pub saved: bool,
}

pub struct Sharing {
    pub(super) policy: Policy,
    pub(super) herdr: OsString,
    pub(super) ssh: OsString,
    pub(super) state: PathBuf,
    checks: Semaphore,
    pub(super) changed: watch::Sender<()>,
}

pub struct CheckedProfile {
    profile: Profile,
    revision: u64,
}

impl Sharing {
    pub fn new(policy: Policy, herdr: OsString, ssh: OsString, state: PathBuf) -> Self {
        Self {
            policy,
            herdr,
            ssh,
            state,
            checks: Semaphore::new(CHECK_CONCURRENCY),
            changed: watch::channel(()).0,
        }
    }

    async fn catalog(&self) -> MachineResult<Vec<Profile>> {
        let rows = catalog(&self.herdr)
            .await
            .map_err(|_| MachineError::Catalog)?;
        Ok(rows.into_iter().filter(|row| profile_id(&row.id)).collect())
    }

    pub async fn list(&self) -> MachineResult<Vec<ShareRow>> {
        let _permit = self
            .checks
            .try_acquire()
            .map_err(|_| MachineError::CheckBusy)?;
        let rows = self.catalog().await?;
        let saved = self.policy.saved().map_err(|_| MachineError::Policy)?;
        let legacy = self.policy.legacy().map_err(|_| MachineError::Policy)?;
        let mut result: Vec<_> = rows
            .into_iter()
            .map(|p| ShareRow {
                shared: p.enabled && (legacy.contains(&p.id) || saved.contains(&p.id)),
                legacy: legacy.contains(&p.id),
                saved: saved.contains(&p.id),
                id: p.id,
                label: p.label,
                enabled: p.enabled,
            })
            .collect();
        let known: BTreeSet<_> = result.iter().map(|row| row.id.as_str()).collect();
        let missing: Vec<_> = saved
            .union(&legacy)
            .filter(|id| !known.contains(id.as_str()))
            .map(|id| ShareRow {
                id: id.clone(),
                label: id.clone(),
                enabled: false,
                shared: false,
                legacy: legacy.contains(id),
                saved: saved.contains(id),
            })
            .collect();
        result.extend(missing);
        Ok(result)
    }

    async fn profile(&self, id: &str) -> MachineResult<Profile> {
        self.catalog()
            .await?
            .into_iter()
            .find(|row| row.id == id)
            .ok_or(MachineError::Unknown)
    }

    pub async fn check(
        &self,
        machines: &Machines,
        id: &str,
        for_share: bool,
    ) -> MachineResult<CheckedProfile> {
        if !profile_id(id) {
            return Err(MachineError::Unknown);
        }
        let _permit = self
            .checks
            .try_acquire()
            .map_err(|_| MachineError::CheckBusy)?;
        let revision = machines.0.lock().unwrap().revision;
        let profile = self.profile(id).await?;
        probe(&profile, &self.ssh, &self.state).await?;
        if for_share {
            let current = self.profile(id).await?;
            if !current.enabled
                || current.target != profile.target
                || current.session != profile.session
            {
                return Err(MachineError::TargetChanged);
            }
        }
        Ok(CheckedProfile { profile, revision })
    }

    pub fn share(&self, machines: &Machines, checked: CheckedProfile) -> MachineResult<()> {
        let CheckedProfile { profile, revision } = checked;
        let mut registry = machines.0.lock().unwrap();
        if registry.revision != revision {
            return Err(MachineError::PolicyChanged);
        }
        if registry
            .targets
            .get(&profile.id)
            .is_some_and(|target| target != &profile.target)
        {
            return Err(MachineError::TargetChanged);
        }
        self.set(&mut registry, &profile.id, true)?;
        // Refresh cannot start a connection until we release this lock.
        registry.targets.insert(profile.id.clone(), profile.target);
        registry
            .checked_sessions
            .insert(profile.id, profile.session);
        Ok(())
    }

    pub fn unshare(&self, machines: &Machines, id: &str) -> MachineResult<()> {
        if !profile_id(id) {
            return Err(MachineError::Unknown);
        }
        self.set(&mut machines.0.lock().unwrap(), id, false)
    }

    fn set(&self, registry: &mut Registry, id: &str, shared: bool) -> MachineResult<()> {
        let mut saved = self.policy.saved().map_err(|_| MachineError::Policy)?;
        let legacy = self.policy.legacy().map_err(|_| MachineError::Policy)?;
        if !shared && legacy.contains(id) {
            return Err(MachineError::Legacy);
        }
        let changed = if shared {
            saved.insert(id.into())
        } else {
            saved.remove(id)
        };
        if changed {
            self.policy.save(&saved).map_err(|_| MachineError::Policy)?;
        }
        registry.revision = registry.revision.wrapping_add(1);
        registry.apply_policy(Ok(legacy.union(&saved).cloned().collect()));
        self.changed.send_replace(());
        Ok(())
    }
}

impl Registry {
    pub(super) fn apply_policy(&mut self, policy: Result<BTreeSet<String>>) {
        match policy {
            Ok(ids) => {
                self.allowed = ids;
                self.policy_error = None;
            }
            Err(error) => {
                self.allowed.clear();
                self.policy_error = Some(format!("{error:#}"));
            }
        }
        self.checked_sessions
            .retain(|id, _| self.allowed.contains(id));
        self.entries.retain(|id, entry| {
            let keep = self.allowed.contains(id);
            if !keep {
                entry.stop();
            }
            keep
        });
    }
}

fn ssh_version_supported(output: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(output) else {
        return false;
    };
    let Some((major, rest)) = text
        .trim_start()
        .strip_prefix("OpenSSH_")
        .and_then(|s| s.split_once('.'))
    else {
        return false;
    };
    let minor = rest
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap_or_default();
    matches!((major.parse::<u16>(), minor.parse::<u16>()), (Ok(major), Ok(minor)) if (major, minor) >= (8, 7))
}

async fn probe(profile: &Profile, ssh: &OsStr, state: &Path) -> MachineResult<()> {
    if !profile.enabled {
        return Err(MachineError::Disabled);
    }
    if !safe_target(&profile.target) || !safe_session(&profile.session) {
        return Err(MachineError::Incompatible);
    }
    if profile.session == "default" {
        return Err(MachineError::NamedSession);
    }
    let mut version = Command::new(ssh);
    version.env("LC_ALL", "C").arg("-V");
    let output = command(version, 8192)
        .await
        .map_err(|_| MachineError::SshVersion)?;
    if !output.status.success()
        || !(ssh_version_supported(&output.stderr) || ssh_version_supported(&output.stdout))
    {
        return Err(MachineError::SshVersion);
    }
    let dir = tempfile::Builder::new()
        .prefix(GENERATION_PREFIX)
        .rand_bytes(6)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(state)
        .map_err(|_| MachineError::Unavailable)?;
    let control = dir.path().join("c");
    let socket = dir.path().join("a");
    if !socket_path(&control) || control.as_os_str().len() > 90 {
        return Err(MachineError::Unavailable);
    }
    let mut master = Master::spawn(ssh, &profile.target, &control)?;
    let answer = tokio::select! {
        biased;
        _ = master.child.wait() => Err(master.failure().await),
        result = timeout(CHECK_LIMIT, async {
            discover(profile, ssh, &control, &socket).await?;
            // A local listener can bind even when sshd denies the channel.
            let herdr = Herdr { binary: OsString::new(), socket, label: String::new(), remote: None };
            let ping = herdr.rpc("ping", json!({})).await.map_err(|_| MachineError::StreamLocal)?;
            if supported(&ping) { Ok(()) } else { Err(MachineError::HerdrVersion) }
        }) => result.unwrap_or(Err(MachineError::CheckTimeout)),
    };
    master.close().await;
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "11111111111111111111111111111111";
    const B: &str = "22222222222222222222222222222222";

    #[test]
    fn policy_combines_legacy_and_atomically_saved_ids() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("machines.json");
        let policy = Policy {
            file: None,
            env_override: Some(A.into()),
            saved: Some(file.clone()),
        };
        policy.save(&BTreeSet::from([B.into()])).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        assert_eq!(policy.read().unwrap(), BTreeSet::from([A.into(), B.into()]));
        policy.save(&BTreeSet::new()).unwrap();
        assert_eq!(policy.read().unwrap(), BTreeSet::from([A.into()]));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(policy.read().is_err());
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink("missing", &file).unwrap();
        assert!(policy.read().is_err());
    }

    #[test]
    fn unsharing_retires_entries_even_before_the_next_catalog_read() {
        let dir = tempfile::tempdir().unwrap();
        let policy = Policy {
            file: None,
            env_override: Some(A.into()),
            saved: Some(dir.path().join("machines.json")),
        };
        let sharing = Sharing::new(
            policy,
            "unused".into(),
            "unused".into(),
            dir.path().to_owned(),
        );
        let machines = Machines::default();
        let profile = Profile {
            id: B.into(),
            label: "Test".into(),
            target: "fixture".into(),
            session: "isolated".into(),
            enabled: true,
        };
        let old_check = CheckedProfile {
            profile: profile.clone(),
            revision: 0,
        };
        sharing
            .share(
                &machines,
                CheckedProfile {
                    profile: profile.clone(),
                    revision: 0,
                },
            )
            .unwrap();
        let entry = machines.reconcile(vec![profile]).pop().unwrap();
        let (retire, retired) = watch::channel(None);
        entry.cache.lock().unwrap().retire = Some(retire);
        assert_eq!(sharing.unshare(&machines, A), Err(MachineError::Legacy));
        sharing.unshare(&machines, B).unwrap();
        assert_eq!(*retired.borrow(), Some(MachineError::Unknown));
        assert!(machines.hosts().is_empty());
        assert_eq!(
            sharing.share(&machines, old_check),
            Err(MachineError::PolicyChanged)
        );
    }

    #[test]
    fn requires_openssh_8_7_or_later() {
        assert!(!ssh_version_supported(b"Dropbear_2024.86"));
        assert!(!ssh_version_supported(b"OpenSSH_8.6p1"));
        assert!(ssh_version_supported(b"OpenSSH_8.7p1, OpenSSL 3"));
        assert!(ssh_version_supported(b"OpenSSH_10.0, LibreSSL 3"));
    }
}
