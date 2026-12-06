use super::*;
use serde::Serialize;

const CHECK_LIMIT: Duration = Duration::from_secs(9);
const CHECK_CONCURRENCY: usize = 2;
const READINESS_TTL: Duration = Duration::from_secs(20);

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Readiness {
    Pending,
    Ready,
    Failed { code: String, help: String },
}

impl From<MachineResult<()>> for Readiness {
    fn from(result: MachineResult<()>) -> Self {
        match result {
            Ok(()) => Self::Ready,
            Err(error) => Self::Failed {
                code: error.code().into(),
                help: error.help().into(),
            },
        }
    }
}

struct CachedReadiness {
    profile: Profile,
    result: Readiness,
    finished: tokio::time::Instant,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareRow {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub shared: bool,
    pub legacy: bool,
    pub saved: bool,
    pub readiness: Readiness,
}

pub struct Sharing {
    pub(super) policy: Policy,
    pub(super) herdr: OsString,
    pub(super) ssh: OsString,
    pub(super) state: PathBuf,
    checks: Arc<Semaphore>,
    readiness: Mutex<BTreeMap<String, CachedReadiness>>,
    background: Mutex<BTreeSet<String>>,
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
            checks: Arc::new(Semaphore::new(CHECK_CONCURRENCY)),
            readiness: Mutex::default(),
            background: Mutex::default(),
            changed: watch::channel(()).0,
        }
    }

    async fn catalog(&self) -> MachineResult<Vec<Profile>> {
        let rows = catalog(&self.herdr)
            .await
            .map_err(|_| MachineError::Catalog)?;
        Ok(rows.into_iter().filter(|row| profile_id(&row.id)).collect())
    }

    pub async fn list(self: &Arc<Self>, start_checks: bool) -> MachineResult<Vec<ShareRow>> {
        let rows = self.catalog().await?;
        let saved = self.policy.saved().map_err(|_| MachineError::Policy)?;
        let legacy = self.policy.legacy().map_err(|_| MachineError::Policy)?;
        let mut cache = self.readiness.lock().unwrap();
        let current: BTreeMap<_, _> = rows.iter().map(|p| (p.id.as_str(), p)).collect();
        cache.retain(|id, entry| current.get(id.as_str()) == Some(&&entry.profile));
        if start_checks {
            let mut needs_check: Vec<_> = rows
                .iter()
                .filter(|p| p.enabled)
                .filter_map(|p| {
                    let previous = cache.get(&p.id).map(|entry| entry.finished);
                    previous
                        .is_none_or(|at| at.elapsed() >= READINESS_TTL)
                        .then_some((previous, p))
                })
                .collect();
            // Check profiles without a result first, then refresh the oldest results.
            needs_check.sort_by_key(|(at, _)| *at);
            let mut running = self.background.lock().unwrap();
            for (_, profile) in needs_check {
                if running.contains(&profile.id) {
                    continue;
                }
                let Ok(permit) = self.checks.clone().try_acquire_owned() else {
                    break;
                };
                running.insert(profile.id.clone());
                let profile = profile.clone();
                let sharing = self.clone();
                tokio::spawn(async move {
                    let result = probe(&profile, &sharing.ssh, &sharing.state).await;
                    let id = profile.id.clone();
                    sharing.remember(profile, result);
                    sharing.background.lock().unwrap().remove(&id);
                    drop(permit);
                });
            }
        }
        let mut result: Vec<_> = rows
            .into_iter()
            .map(|p| ShareRow {
                shared: p.enabled && (legacy.contains(&p.id) || saved.contains(&p.id)),
                legacy: legacy.contains(&p.id),
                saved: saved.contains(&p.id),
                readiness: if !p.enabled {
                    Err(MachineError::Disabled).into()
                } else {
                    cache
                        .get(&p.id)
                        .filter(|entry| entry.finished.elapsed() < READINESS_TTL)
                        .map_or(Readiness::Pending, |entry| entry.result.clone())
                },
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
                readiness: Err(MachineError::Disabled).into(),
            })
            .collect();
        result.extend(missing);
        Ok(result)
    }

    fn remember(&self, profile: Profile, result: MachineResult<()>) {
        self.readiness.lock().unwrap().insert(
            profile.id.clone(),
            CachedReadiness {
                profile,
                result: result.into(),
                finished: tokio::time::Instant::now(),
            },
        );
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
        let result = probe(&profile, &self.ssh, &self.state).await;
        self.remember(profile.clone(), result);
        result?;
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

    #[tokio::test]
    async fn list_uses_current_cached_results_without_waiting_for_probe_slots() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("herdr");
        let write_catalog = |target: &str| {
            let rows = json!([
                {"id": A, "label": "Shared", "target": target, "session": "test", "enabled": true},
                {"id": B, "label": "New", "target": "fixture", "session": "test", "enabled": true}
            ]);
            fs::write(&catalog, format!("#!/bin/sh\ncat <<'ROWS'\n{rows}\nROWS\n")).unwrap();
            fs::set_permissions(&catalog, fs::Permissions::from_mode(0o700)).unwrap();
        };
        write_catalog("fixture");
        let sharing = Arc::new(Sharing::new(
            Policy {
                file: None,
                env_override: Some(A.into()),
                saved: None,
            },
            catalog.clone().into_os_string(),
            "unused".into(),
            dir.path().to_owned(),
        ));
        let _busy = sharing
            .checks
            .try_acquire_many(CHECK_CONCURRENCY as u32)
            .unwrap();
        let mut profile = sharing.profile(A).await.unwrap();
        sharing.remember(profile.clone(), Err(MachineError::Authentication));
        let rows = sharing.list(true).await.unwrap();
        assert!(rows[0].shared);
        assert!(
            matches!(&rows[0].readiness, Readiness::Failed { code, .. } if code == "machine_auth_required")
        );
        assert!(matches!(rows[1].readiness, Readiness::Pending));

        sharing
            .readiness
            .lock()
            .unwrap()
            .get_mut(A)
            .unwrap()
            .finished -= READINESS_TTL;
        assert!(matches!(
            sharing.list(true).await.unwrap()[0].readiness,
            Readiness::Pending
        ));

        sharing.remember(profile.clone(), Ok(()));
        assert!(matches!(
            sharing.list(true).await.unwrap()[0].readiness,
            Readiness::Ready
        ));
        profile.target = "updated-fixture".into();
        write_catalog(&profile.target);
        assert!(matches!(
            sharing.list(true).await.unwrap()[0].readiness,
            Readiness::Pending
        ));
    }

    #[test]
    fn requires_openssh_8_7_or_later() {
        assert!(!ssh_version_supported(b"Dropbear_2024.86"));
        assert!(!ssh_version_supported(b"OpenSSH_8.6p1"));
        assert!(ssh_version_supported(b"OpenSSH_8.7p1, OpenSSL 3"));
        assert!(ssh_version_supported(b"OpenSSH_10.0, LibreSSL 3"));
    }
}
