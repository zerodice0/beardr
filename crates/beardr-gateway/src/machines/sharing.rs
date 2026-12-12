use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use serde::{Deserialize, Serialize};

use super::*;

const CHECK_CONCURRENCY: usize = 2;
const CHECK_LIMIT: Duration = Duration::from_secs(9);
const READINESS_TTL: Duration = Duration::from_secs(20);
/// Longest a control or list request waits for the loop's catalog read. The
/// control client gives up after two seconds, so this must stay below that.
const CATALOG_WAIT: Duration = Duration::from_secs(1);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareRow {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub shared: bool,
    pub saved: bool,
    pub legacy: bool,
    pub destination: Option<Destination>,
    pub needs_approval: bool,
    pub destination_changed: bool,
    pub readiness: Readiness,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Readiness {
    Unchecked,
    Pending,
    Ready,
    Failed { code: String, help: String },
}

struct CachedCheck {
    profile: Profile,
    result: MachineResult<()>,
    finished: Instant,
}

pub struct Sharing {
    pub(super) policy: Policy,
    pub(super) herdr: OsString,
    pub(super) ssh: OsString,
    pub(super) state: PathBuf,
    pub(super) changed: watch::Sender<()>,
    writer: Arc<tokio::sync::Mutex<()>>,
    checks: Arc<Semaphore>,
    background: Arc<Semaphore>,
    /// Wakes the registry loop to read a stale idle catalog.
    pub(super) demand: tokio::sync::Notify,
    /// Counts finished catalog reads and answered demands.
    pub(super) catalog_done: watch::Sender<u64>,
    pub(super) loop_active: AtomicBool,
    readiness: Mutex<BTreeMap<String, CachedCheck>>,
}

pub struct CheckedProfile {
    profile: Profile,
    revision: u64,
}

type Commit = dyn FnOnce() -> MachineResult<()>;

impl Sharing {
    pub fn new(policy: Policy, herdr: OsString, ssh: OsString, state: PathBuf) -> Self {
        Self {
            policy,
            herdr,
            ssh,
            state,
            changed: watch::channel(()).0,
            writer: Default::default(),
            checks: Arc::new(Semaphore::new(CHECK_CONCURRENCY)),
            background: Arc::new(Semaphore::new(1)),
            demand: Default::default(),
            catalog_done: watch::channel(0).0,
            loop_active: AtomicBool::new(false),
            readiness: Mutex::default(),
        }
    }

    pub async fn refresh_policy(&self, machines: &Machines) {
        let _writer = self.writer.lock().await;
        let policy = self.policy.clone();
        let snapshot = tokio::task::spawn_blocking(move || policy.snapshot())
            .await
            .unwrap_or_else(|err| Err(err.into()));
        machines.0.lock().unwrap().apply_policy(snapshot);
    }

    /// Asks the registry loop for a catalog read when the gateway is idle and
    /// the last read is older than the regular refresh interval, then waits a
    /// short while for it. The loop is the only place the catalog is read, so
    /// a viewer of the management list or status report cannot start a second
    /// read, reorder results, or overwrite state the loop recorded after a
    /// policy change. Requests while a read is fresh or running add no
    /// process, so a client polling every second costs at most one read per
    /// interval. If the loop is busy or not running, the caller continues
    /// with the last catalog instead of failing.
    pub async fn fresh_catalog(&self, machines: &Machines) {
        self.fresh_catalog_within(machines, REFRESH).await
    }

    async fn fresh_catalog_within(&self, machines: &Machines, max_age: Duration) {
        if !self.loop_active.load(Ordering::Acquire) || !machines.idle_catalog_stale(max_age) {
            return;
        }
        let mut done = self.catalog_done.subscribe();
        self.demand.notify_one();
        let _ = timeout(CATALOG_WAIT, done.changed()).await;
    }

    pub fn list(
        self: &Arc<Self>,
        machines: &Machines,
        schedule: bool,
    ) -> MachineResult<Vec<ShareRow>> {
        // Only the registry's catalog snapshot is used by the web listing.
        let (mut rows, saved, legacy, legacy_pins, policy_error, catalog_failed) = {
            let registry = machines.0.lock().unwrap();
            (
                registry.known.clone(),
                registry.policy.saved.clone(),
                registry.policy.legacy.clone(),
                registry.legacy_pins.clone(),
                registry.policy_error.is_some(),
                registry.catalog_failures >= FAILURE_LIMIT,
            )
        };
        if policy_error {
            return Err(MachineError::Policy);
        }
        if catalog_failed {
            rows.clear();
        }
        let known: BTreeSet<_> = rows.iter().map(|row| row.id.clone()).collect();
        for id in saved
            .keys()
            .chain(&legacy)
            .cloned()
            .collect::<BTreeSet<_>>()
            .difference(&known)
        {
            rows.push(Profile {
                id: id.clone(),
                label: id.clone(),
                target: String::new(),
                session: String::new(),
                enabled: false,
            });
        }
        rows.retain(|row| profile_id(&row.id));
        let mut output = Vec::new();
        for row in rows {
            let legacy = legacy.contains(&row.id);
            let saved_share = saved.get(&row.id);
            let pin = legacy_pins
                .get(&row.id)
                .or_else(|| saved_share.and_then(Option::as_ref));
            let destination_changed = row.enabled && pin.is_some_and(|pin| !row.matches(pin));
            let needs_approval = destination_changed || (!legacy && saved_share == Some(&None));
            let shared = row.enabled && !needs_approval && (legacy || pin.is_some());
            let readiness = if !row.enabled {
                Self::failed(MachineError::Disabled)
            } else if let Some(cached) = self.cached(&row) {
                cached
            } else if shared {
                if schedule {
                    self.schedule(&row);
                }
                Readiness::Pending
            } else {
                Readiness::Unchecked
            };
            let destination = row
                .enabled
                .then(|| row.destination())
                .filter(Destination::valid);
            output.push(ShareRow {
                id: row.id,
                label: row.label,
                enabled: row.enabled,
                shared,
                saved: saved_share.is_some(),
                legacy,
                readiness,
                destination,
                needs_approval,
                destination_changed,
            });
        }
        Ok(output)
    }

    fn failed(error: MachineError) -> Readiness {
        Readiness::Failed {
            code: error.code().into(),
            help: error.help().into(),
        }
    }

    fn cached(&self, profile: &Profile) -> Option<Readiness> {
        let mut cache = self.readiness.lock().unwrap();
        cache.retain(|_, entry| entry.finished.elapsed() < READINESS_TTL);
        cache
            .get(&profile.id)
            .filter(|entry| entry.profile == *profile)
            .map(|entry| match entry.result {
                Ok(()) => Readiness::Ready,
                Err(error) => Self::failed(error),
            })
    }

    fn remember(&self, profile: Profile, result: MachineResult<()>) {
        self.readiness.lock().unwrap().insert(
            profile.id.clone(),
            CachedCheck {
                profile,
                result,
                finished: Instant::now(),
            },
        );
    }

    fn schedule(self: &Arc<Self>, profile: &Profile) {
        let Ok(background) = self.background.clone().try_acquire_owned() else {
            return;
        };
        let Ok(permit) = self.checks.clone().try_acquire_owned() else {
            return;
        };
        let profile = profile.clone();
        let sharing = self.clone();
        tokio::spawn(async move {
            let (_background, _permit) = (background, permit);
            let result = probe(&profile, &sharing.ssh, &sharing.state).await;
            sharing.remember(profile, result);
        });
    }

    async fn profile(&self, id: &str) -> MachineResult<Profile> {
        if !profile_id(id) {
            return Err(MachineError::Unknown);
        }
        catalog(&self.herdr)
            .await
            .map_err(|_| MachineError::Catalog)?
            .into_iter()
            .find(|row| row.id == id)
            .ok_or(MachineError::Unknown)
    }

    pub async fn check(
        self: &Arc<Self>,
        machines: &Machines,
        id: &str,
        consent: Option<Destination>,
    ) -> MachineResult<CheckedProfile> {
        let permit = self
            .checks
            .clone()
            .try_acquire_owned()
            .map_err(|_| MachineError::CheckBusy)?;
        let revision = machines.0.lock().unwrap().revision;
        let sharing = self.clone();
        let id = id.to_owned();
        // A disconnected caller must not bypass the master's graceful shutdown.
        tokio::spawn(async move {
            let _permit = permit;
            let profile = sharing.profile(&id).await?;
            if consent.as_ref().is_some_and(|dest| !profile.matches(dest)) {
                return Err(MachineError::TargetChanged);
            }
            let result = probe(&profile, &sharing.ssh, &sharing.state).await;
            sharing.remember(profile.clone(), result);
            result?;
            if consent.is_some() {
                let current = sharing.profile(&id).await?;
                if !current.enabled {
                    return Err(MachineError::Disabled);
                }
                if !current.matches(&profile.destination()) {
                    return Err(MachineError::TargetChanged);
                }
            }
            Ok(CheckedProfile { profile, revision })
        })
        .await
        .unwrap_or(Err(MachineError::Unavailable))
    }

    pub async fn share(
        self: &Arc<Self>,
        machines: Arc<Machines>,
        checked: CheckedProfile,
        authorize: impl FnOnce(Box<Commit>) -> MachineResult<()> + Send + 'static,
    ) -> MachineResult<()> {
        let dest = checked.profile.destination();
        self.set(
            machines,
            checked.profile.id,
            Some((dest, checked.revision)),
            authorize,
        )
        .await
    }

    pub async fn unshare(
        self: &Arc<Self>,
        machines: Arc<Machines>,
        id: &str,
        authorize: impl FnOnce(Box<Commit>) -> MachineResult<()> + Send + 'static,
    ) -> MachineResult<()> {
        self.set(machines, id.into(), None, authorize).await
    }

    async fn set(
        self: &Arc<Self>,
        machines: Arc<Machines>,
        id: String,
        share: Option<(Destination, u64)>,
        authorize: impl FnOnce(Box<Commit>) -> MachineResult<()> + Send + 'static,
    ) -> MachineResult<()> {
        if !profile_id(&id) {
            return Err(MachineError::Unknown);
        }
        let writer = self.writer.clone().lock_owned().await;
        let sharing = self.clone();
        tokio::task::spawn_blocking(move || {
            let _writer = writer;
            let mut policy = sharing
                .policy
                .snapshot()
                .map_err(|_| MachineError::Policy)?;
            if let Some((dest, revision)) = share {
                let registry = machines.0.lock().unwrap();
                if registry.revision != revision || registry.policy != policy {
                    return Err(MachineError::PolicyChanged);
                }
                drop(registry);
                if policy.legacy.contains(&id) {
                    // Renew consent for the running gateway without creating a second grant.
                    return authorize(Box::new(move || {
                        machines.0.lock().unwrap().approve_legacy(id, dest);
                        sharing.changed.send_replace(());
                        Ok(())
                    }));
                }
                policy.saved.insert(id.clone(), Some(dest));
            } else {
                if policy.legacy.contains(&id) {
                    return Err(MachineError::Legacy);
                }
                policy.saved.remove(&id);
            }
            let path = sharing.policy.saved.clone().ok_or(MachineError::Policy)?;
            let (file, directory) = sharing
                .policy
                .prepare(&policy.saved)
                .map_err(|_| MachineError::Policy)?;
            let changed = sharing.changed.clone();
            authorize(Box::new(move || {
                // Only the rename and in-memory commit run under the final auth check.
                // Hold the registry through both so no attach can see the old policy.
                let mut registry = machines.0.lock().unwrap();
                file.persist(path).map_err(|_| MachineError::Policy)?;
                registry.apply_policy(Ok(policy));
                changed.send_replace(());
                Ok(())
            }))?;
            directory.sync_all().map_err(|_| MachineError::Policy)
        })
        .await
        .unwrap_or(Err(MachineError::Policy))
    }
}

impl Registry {
    pub(super) fn pin(&self, id: &str) -> Option<&Destination> {
        self.legacy_pins.get(id).or_else(|| self.policy.pin(id))
    }

    fn approve_legacy(&mut self, id: String, dest: Destination) {
        if self.pin(&id) != Some(&dest) {
            self.revision = self.revision.wrapping_add(1);
            if let Some(entry) = self.entries.remove(&id) {
                entry.stop();
            }
        }
        self.legacy_pins.insert(id, dest);
    }

    pub(super) fn apply_policy(&mut self, policy: Result<SharePolicy>) {
        let (next, error) = match policy {
            Ok(policy) => (policy, None),
            Err(error) => (SharePolicy::default(), Some(format!("{error:#}"))),
        };
        if self.policy != next || self.policy_error != error {
            self.revision = self.revision.wrapping_add(1);
        }
        self.allowed = next.allowed();
        self.entries.retain(|id, entry| {
            let allowed = self.allowed.contains(id);
            let legacy_pin = self.legacy_pins.get(id);
            let old_pin = legacy_pin.or_else(|| self.policy.pin(id));
            let new_pin = legacy_pin
                .filter(|_| next.legacy.contains(id))
                .or_else(|| next.pin(id));
            let repinned = old_pin != new_pin;
            if !allowed || repinned {
                entry.stop();
            }
            allowed && !repinned
        });
        self.legacy_pins.retain(|id, _| next.legacy.contains(id));
        self.policy = next;
        self.policy_error = error;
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
    probe_with_limit(profile, ssh, state, CHECK_LIMIT).await
}

async fn probe_with_limit(
    profile: &Profile,
    ssh: &OsStr,
    state: &Path,
    limit: Duration,
) -> MachineResult<()> {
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
        result = timeout(limit, async {
            discover(profile, ssh, &control, &socket).await?;
            // A local listener can bind even when sshd denies the channel.
            let herdr = Herdr { binary: OsString::new(), socket, label: String::new(), remote: None, tab_focus: Default::default() };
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

    fn profile(id: &str, target: &str) -> Profile {
        Profile {
            id: id.into(),
            target: target.into(),
            session: "isolated".into(),
            label: "Fixture".into(),
            enabled: true,
        }
    }

    fn fixture(path: &Path) -> Arc<Sharing> {
        Arc::new(Sharing::new(
            Policy {
                file: None,
                env_override: Some(A.into()),
                saved: Some(path.join("machines.json")),
            },
            path.join("catalog").into_os_string(),
            path.join("ssh").into_os_string(),
            path.to_owned(),
        ))
    }

    fn write_script(path: &Path, body: &str) {
        fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[tokio::test]
    async fn policy_combines_legacy_and_bound_shares_but_old_id_only_requires_approval() {
        let dir = tempfile::tempdir().unwrap();
        let sharing = fixture(dir.path());
        let policy = &sharing.policy;
        let file = policy.saved.as_ref().unwrap();
        fs::write(file, json!([B]).to_string()).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(policy.read().unwrap(), BTreeSet::from([A.into()]));
        assert_eq!(policy.saved().unwrap().get(B), Some(&None));
        let machines = Arc::new(Machines::default());
        sharing.refresh_policy(&machines).await;
        let revision = machines.0.lock().unwrap().revision;
        sharing
            .share(
                machines.clone(),
                CheckedProfile {
                    profile: profile(B, "first"),
                    revision,
                },
                |commit| commit(),
            )
            .await
            .unwrap();
        assert_eq!(fs::metadata(file).unwrap().mode() & 0o777, 0o600);
        assert_eq!(policy.read().unwrap(), BTreeSet::from([A.into(), B.into()]));
        sharing
            .unshare(machines, B, |commit| commit())
            .await
            .unwrap();
        assert_eq!(policy.read().unwrap(), BTreeSet::from([A.into()]));
        fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(policy.read().is_err());
        fs::remove_file(file).unwrap();
        std::os::unix::fs::symlink("missing", file).unwrap();
        assert!(policy.read().is_err());
    }

    #[tokio::test]
    async fn env_reapproval_checks_the_session_without_creating_a_saved_share() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("env");
        fs::write(&settings, format!("{ALLOW}={A}\n")).unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
        let file = dir.path().join("machines.json");
        let sharing = Arc::new(Sharing::new(
            Policy {
                file: Some(settings.clone()),
                env_override: None,
                saved: Some(file.clone()),
            },
            "herdr".into(),
            "ssh".into(),
            dir.path().to_owned(),
        ));
        let machines = Arc::new(Machines::default());
        let before = profile(A, "same-target");
        let mut after = before.clone();
        after.session = "new-isolated-session".into();
        sharing.refresh_policy(&machines).await;
        assert_eq!(machines.reconcile(vec![before]).len(), 1);
        machines.0.lock().unwrap().known = vec![after.clone()];
        assert!(machines.reconcile(vec![after.clone()]).is_empty());
        let row = sharing.list(&machines, false).unwrap().pop().unwrap();
        assert!(row.legacy && row.destination_changed && !row.saved && !row.shared);
        assert_eq!(
            machines.route(&format!("{HOST_PREFIX}{A}")).err(),
            Some(MachineError::TargetChanged)
        );

        let revision = machines.0.lock().unwrap().revision;
        let checked = || CheckedProfile {
            profile: after.clone(),
            revision,
        };
        // A change not yet read by the polling loop must not turn an env approval into a saved one.
        fs::write(&settings, "").unwrap();
        assert_eq!(
            sharing
                .share(machines.clone(), checked(), |commit| commit())
                .await,
            Err(MachineError::PolicyChanged)
        );
        fs::write(&settings, format!("{ALLOW}={A}\n")).unwrap();
        sharing
            .share(machines.clone(), checked(), |commit| commit())
            .await
            .unwrap();
        assert!(!file.exists());
        let row = sharing.list(&machines, false).unwrap().pop().unwrap();
        assert!(row.legacy && row.shared && !row.saved && !row.destination_changed);
        let entry = machines.reconcile(vec![after]).pop().unwrap();
        let (retire, retired) = watch::channel(None);
        entry.cache.lock().unwrap().retire = Some(retire);
        fs::write(&settings, "").unwrap();
        sharing.refresh_policy(&machines).await;
        assert_eq!(*retired.borrow(), Some(MachineError::Unknown));
        assert!(machines.hosts().is_empty());
        let restarted = Machines::default();
        sharing.refresh_policy(&restarted).await;
        assert!(restarted.0.lock().unwrap().allowed.is_empty());
    }

    #[tokio::test]
    async fn env_reapproval_leaves_an_independent_saved_destination_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let sharing = fixture(dir.path());
        let before = profile(A, "saved-target");
        let after = profile(A, "env-target");
        let (file, _) = sharing
            .policy
            .prepare(&BTreeMap::from([(A.into(), Some(before.destination()))]))
            .unwrap();
        file.persist(sharing.policy.saved.as_ref().unwrap())
            .unwrap();
        let machines = Arc::new(Machines::default());
        sharing.refresh_policy(&machines).await;
        let revision = machines.0.lock().unwrap().revision;
        sharing
            .share(
                machines.clone(),
                CheckedProfile {
                    profile: after.clone(),
                    revision,
                },
                |commit| commit(),
            )
            .await
            .unwrap();
        assert_eq!(machines.reconcile(vec![after.clone()]).len(), 1);
        assert_eq!(
            sharing.policy.snapshot().unwrap().pin(A),
            Some(&before.destination())
        );
        machines.0.lock().unwrap().apply_policy(Ok(SharePolicy {
            legacy: BTreeSet::new(),
            saved: sharing.policy.saved().unwrap(),
        }));
        assert!(machines.reconcile(vec![after]).is_empty());
        assert_eq!(
            machines.route(&format!("{HOST_PREFIX}{A}")).err(),
            Some(MachineError::TargetChanged)
        );
    }

    #[tokio::test]
    async fn restart_keeps_pin_and_reapproval_replaces_it_and_unshare_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let sharing = fixture(dir.path());
        let machines = Arc::new(Machines::default());
        let before = profile(B, "before");
        let after = profile(B, "after");
        sharing.refresh_policy(&machines).await;
        let revision = machines.0.lock().unwrap().revision;
        sharing
            .share(
                machines,
                CheckedProfile {
                    profile: before.clone(),
                    revision,
                },
                |commit| commit(),
            )
            .await
            .unwrap();

        let restarted = Arc::new(Machines::default());
        sharing.refresh_policy(&restarted).await;
        assert!(restarted.reconcile(vec![after.clone()]).is_empty());
        assert_eq!(
            restarted.route(&format!("{HOST_PREFIX}{B}")).err(),
            Some(MachineError::TargetChanged)
        );
        write_script(
            Path::new(&sharing.herdr),
            &format!(
                "echo '{}'",
                json!([{
                    "id": B, "label": "Fixture", "target": "after", "session": "isolated", "enabled": true
                }])
            ),
        );
        assert_eq!(
            sharing
                .check(&restarted, B, Some(before.destination()))
                .await
                .err(),
            Some(MachineError::TargetChanged)
        );

        let revision = restarted.0.lock().unwrap().revision;
        let old_check = CheckedProfile {
            profile: after.clone(),
            revision,
        };
        sharing
            .share(
                restarted.clone(),
                CheckedProfile {
                    profile: after.clone(),
                    revision,
                },
                |commit| commit(),
            )
            .await
            .unwrap();
        let entry = restarted.reconcile(vec![after.clone()]).pop().unwrap();
        assert_eq!(
            sharing.policy.snapshot().unwrap().pin(B),
            Some(&after.destination())
        );
        let (retire, retired) = watch::channel(None);
        entry.cache.lock().unwrap().retire = Some(retire);
        assert_eq!(
            sharing
                .unshare(restarted.clone(), A, |commit| commit())
                .await,
            Err(MachineError::Legacy)
        );
        sharing
            .unshare(restarted.clone(), B, |commit| commit())
            .await
            .unwrap();
        assert_eq!(*retired.borrow(), Some(MachineError::Unknown));
        assert!(restarted.hosts().is_empty());
        assert!(!sharing.policy.saved().unwrap().contains_key(B));
        assert_eq!(
            sharing.share(restarted, old_check, |commit| commit()).await,
            Err(MachineError::PolicyChanged)
        );
    }

    #[tokio::test]
    async fn list_uses_cached_results_and_background_leaves_one_foreground_slot() {
        let dir = tempfile::tempdir().unwrap();
        let sharing = fixture(dir.path());
        let machines = Machines::default();
        sharing.refresh_policy(&machines).await;
        let a = profile(A, "first");
        let b = profile(B, "second");
        machines.0.lock().unwrap().known = vec![a.clone(), b];
        let busy = sharing
            .checks
            .try_acquire_many(CHECK_CONCURRENCY as u32)
            .unwrap();
        assert_eq!(
            sharing.check(&machines, A, None).await.err(),
            Some(MachineError::CheckBusy)
        );
        sharing.remember(a.clone(), Err(MachineError::Authentication));
        let rows = sharing.list(&machines, true).unwrap();
        assert!(rows[0].shared);
        assert!(
            matches!(&rows[0].readiness, Readiness::Failed { code, .. } if code == "machine_auth_required")
        );
        assert!(matches!(rows[1].readiness, Readiness::Unchecked));
        sharing
            .readiness
            .lock()
            .unwrap()
            .get_mut(A)
            .unwrap()
            .finished -= READINESS_TTL;
        assert!(matches!(
            sharing.list(&machines, false).unwrap()[0].readiness,
            Readiness::Pending
        ));
        drop(busy);
        assert_eq!(
            sharing.checks.available_permits(),
            2,
            "GET must not take a probe slot"
        );
        sharing.list(&machines, true).unwrap();
        assert_eq!(sharing.checks.available_permits(), 1);
        let foreground = sharing.checks.try_acquire().unwrap();
        assert_eq!(sharing.checks.available_permits(), 0);
        drop(foreground);
        let _background_done = sharing.background.acquire().await.unwrap();
        sharing.remember(a, Ok(()));
        assert!(matches!(
            sharing.list(&machines, false).unwrap()[0].readiness,
            Readiness::Ready
        ));
        machines.0.lock().unwrap().known[0].target = "updated".into();
        assert!(matches!(
            sharing.list(&machines, false).unwrap()[0].readiness,
            Readiness::Pending
        ));
    }

    #[tokio::test]
    async fn probe_rejects_old_ssh_and_reports_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join("ssh");
        let profile = profile(A, "first");
        write_script(&ssh, "echo OpenSSH_8.6p1 >&2");
        assert_eq!(
            probe(&profile, ssh.as_os_str(), dir.path()).await,
            Err(MachineError::SshVersion)
        );
        write_script(
            &ssh,
            r#"if [ "$1" = -V ]; then echo OpenSSH_8.7p1 >&2; exit; fi
exec sleep 5"#,
        );
        assert_eq!(
            probe_with_limit(
                &profile,
                ssh.as_os_str(),
                dir.path(),
                Duration::from_millis(30)
            )
            .await,
            Err(MachineError::CheckTimeout)
        );
    }

    #[tokio::test]
    async fn probe_reports_unsupported_remote_herdr() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join("ssh");
        // Mock the mux response and bind the master's socket from the test.
        write_script(
            &ssh,
            r#"case "$1" in
-V) echo OpenSSH_8.7p1 >&2;;
-F) printf '/bin/herdr\nLinux fixture\nherdr 0.9.4\n';;
*) exec sleep 5;;
esac"#,
        );
        let bind = async {
            loop {
                if let Some(path) = fs::read_dir(dir.path())
                    .unwrap()
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .find(|path| path.is_dir())
                {
                    return tokio::net::UnixListener::bind(path.join("c")).unwrap();
                }
                sleep(Duration::from_millis(5)).await;
            }
        };
        let profile = profile(A, "first");
        let (_, result) = tokio::join!(
            timeout(Duration::from_secs(1), bind),
            probe(&profile, ssh.as_os_str(), dir.path())
        );
        assert_eq!(result, Err(MachineError::HerdrVersion));
    }

    /// A sharing fixture whose catalog command appends a line to `calls` and
    /// prints an empty catalog. The allow list is read from `settings`.
    fn counting_fixture(dir: &Path, settings: &Path) -> (Arc<Sharing>, PathBuf) {
        let calls = dir.join("calls");
        write_script(
            &dir.join("catalog"),
            &format!("echo x >> {}\necho '[]'\n", calls.display()),
        );
        let sharing = Arc::new(Sharing::new(
            Policy {
                file: Some(settings.to_owned()),
                env_override: None,
                saved: Some(dir.join("machines.json")),
            },
            dir.join("catalog").into_os_string(),
            "ssh".into(),
            dir.to_owned(),
        ));
        (sharing, calls)
    }

    fn write_settings(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn call_count(calls: &Path) -> usize {
        fs::read_to_string(calls).map_or(0, |text| text.lines().count())
    }

    const FAST: Cadence = Cadence {
        tick: Duration::from_millis(20),
        idle: Duration::from_secs(60),
    };

    #[tokio::test]
    async fn idle_loop_reads_the_catalog_once_but_keeps_checking_policy_every_tick() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("env");
        write_settings(&settings, "OTHER=1\n");
        let (sharing, calls) = counting_fixture(dir.path(), &settings);
        let machines = Arc::new(Machines::default());
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn({
            let (machines, sharing) = (machines.clone(), sharing.clone());
            async move { machines.run_with(sharing, stopped, FAST).await }
        });
        sleep(Duration::from_millis(400)).await;
        // About twenty ticks have run; only the first one read the catalog.
        assert_eq!(call_count(&calls), 1);
        // A new share is applied by the policy check on a later tick, and the
        // gateway then returns to reading the catalog on every tick.
        write_settings(&settings, &format!("{ALLOW}={A}\n"));
        timeout(Duration::from_secs(2), async {
            while !machines.0.lock().unwrap().allowed.contains(A) {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("policy change is picked up");
        let after_grant = call_count(&calls);
        sleep(Duration::from_millis(300)).await;
        assert!(call_count(&calls) >= after_grant + 5);
        // Removing the share is also seen on a tick and returns to the idle cadence.
        write_settings(&settings, "OTHER=1\n");
        timeout(Duration::from_secs(2), async {
            while !machines.0.lock().unwrap().allowed.is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("revocation is picked up");
        sleep(Duration::from_millis(100)).await;
        let settled = call_count(&calls);
        sleep(Duration::from_millis(300)).await;
        assert_eq!(call_count(&calls), settled);
        stop.send_replace(true);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn idle_loop_reads_the_catalog_again_after_the_idle_interval_and_on_a_share_change() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("env");
        write_settings(&settings, "OTHER=1\n");
        let (sharing, calls) = counting_fixture(dir.path(), &settings);
        let machines = Arc::new(Machines::default());
        let (stop, stopped) = watch::channel(false);
        let cadence = Cadence {
            tick: Duration::from_millis(20),
            idle: Duration::from_millis(300),
        };
        let task = tokio::spawn({
            let (machines, sharing) = (machines.clone(), sharing.clone());
            async move { machines.run_with(sharing, stopped, cadence).await }
        });
        sleep(Duration::from_millis(700)).await;
        let periodic = call_count(&calls);
        assert!((2..=4).contains(&periodic), "{periodic}");
        let before = call_count(&calls);
        sharing.changed.send_replace(());
        timeout(Duration::from_secs(1), async {
            while call_count(&calls) == before {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a share change reads the catalog at once");
        stop.send_replace(true);
        task.await.unwrap();
    }

    /// Catalog command that records overlapping runs and takes 60 ms.
    fn slow_counting_fixture(dir: &Path, settings: &Path) -> (Arc<Sharing>, PathBuf) {
        let (sharing, calls) = counting_fixture(dir, settings);
        write_script(
            &dir.join("catalog"),
            &format!(
                "mkdir {lock} 2>/dev/null || echo overlap >> {overlap}\necho x >> {calls}\nsleep 0.06\nrmdir {lock}\necho '[]'\n",
                lock = dir.join("lock").display(),
                overlap = dir.join("overlap").display(),
                calls = calls.display(),
            ),
        );
        (sharing, calls)
    }

    async fn until(mut done: impl FnMut() -> bool) {
        timeout(Duration::from_secs(2), async {
            while !done() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("condition");
    }

    #[tokio::test]
    async fn viewers_ask_the_loop_for_one_idle_catalog_read_per_interval() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("env");
        write_settings(&settings, "OTHER=1\n");
        let (sharing, calls) = slow_counting_fixture(dir.path(), &settings);
        let machines = Arc::new(Machines::default());
        let max_age = Duration::from_millis(300);
        // Without a running loop nothing is read and nobody waits.
        let started = Instant::now();
        sharing.fresh_catalog_within(&machines, max_age).await;
        assert!(started.elapsed() < Duration::from_millis(50));
        assert_eq!(call_count(&calls), 0);
        let (stop, stopped) = watch::channel(false);
        let cadence = Cadence {
            tick: max_age,
            idle: Duration::from_secs(60),
        };
        let task = tokio::spawn({
            let (machines, sharing) = (machines.clone(), sharing.clone());
            async move { machines.run_with(sharing, stopped, cadence).await }
        });
        until(|| call_count(&calls) == 1 && machines.0.lock().unwrap().catalog_at.is_some()).await;
        // A fresh catalog is reused.
        sharing.fresh_catalog_within(&machines, max_age).await;
        assert_eq!(call_count(&calls), 1);
        // Concurrent requests for a stale catalog wait for one read.
        sleep(Duration::from_millis(350)).await;
        tokio::join!(
            sharing.fresh_catalog_within(&machines, max_age),
            sharing.fresh_catalog_within(&machines, max_age),
            sharing.fresh_catalog_within(&machines, max_age),
        );
        assert_eq!(call_count(&calls), 2);
        assert!(machines.0.lock().unwrap().catalog_age().unwrap() < Duration::from_millis(250));
        // A client polling every 50 ms reuses it.
        for _ in 0..4 {
            sleep(Duration::from_millis(50)).await;
            sharing.fresh_catalog_within(&machines, max_age).await;
        }
        assert_eq!(call_count(&calls), 2);
        // A caller that gives up still leaves the read recorded, so the next
        // request does not start another one.
        sleep(Duration::from_millis(350)).await;
        let _ = timeout(
            Duration::from_millis(1),
            sharing.fresh_catalog_within(&machines, max_age),
        )
        .await;
        until(|| call_count(&calls) == 3).await;
        sleep(Duration::from_millis(100)).await;
        sharing.fresh_catalog_within(&machines, max_age).await;
        assert_eq!(call_count(&calls), 3);
        // The loop's own reads and the requests never ran at the same time.
        assert!(!dir.path().join("overlap").exists());
        // With a share the loop keeps the catalog fresh; requests only return.
        write_settings(&settings, &format!("{ALLOW}={A}\n"));
        until(|| machines.0.lock().unwrap().allowed.contains(A)).await;
        let started = Instant::now();
        sharing.fresh_catalog_within(&machines, max_age).await;
        assert!(started.elapsed() < Duration::from_millis(50));
        assert!(!dir.path().join("overlap").exists());
        stop.send_replace(true);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_request_does_not_fail_when_the_loop_is_busy_with_a_slow_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("env");
        write_settings(&settings, "OTHER=1\n");
        let (sharing, calls) = counting_fixture(dir.path(), &settings);
        write_script(
            &dir.path().join("catalog"),
            &format!("echo x >> {}\nsleep 3\necho '[]'\n", calls.display()),
        );
        let machines = Arc::new(Machines::default());
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn({
            let (machines, sharing) = (machines.clone(), sharing.clone());
            async move { machines.run_with(sharing, stopped, FAST).await }
        });
        until(|| call_count(&calls) == 1).await;
        let started = Instant::now();
        sharing.fresh_catalog_within(&machines, FAST.tick).await;
        // The wait is bounded below the two-second control client limit, and
        // the request continues with the last catalog instead of failing.
        assert!(started.elapsed() < Duration::from_millis(1500));
        stop.send_replace(true);
        task.await.unwrap();
    }

    #[test]
    fn requires_openssh_8_7_or_later() {
        assert!(!ssh_version_supported(b"Dropbear_2024.86"));
        assert!(!ssh_version_supported(b"OpenSSH_8.6p1"));
        assert!(ssh_version_supported(b"OpenSSH_8.7p1, OpenSSL 3"));
        assert!(ssh_version_supported(b"OpenSSH_10.0, LibreSSL 3"));
    }
}
