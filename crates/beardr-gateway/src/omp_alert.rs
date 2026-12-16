//! Notification policy for OMP model and authentication alerts.
//!
//! The OMP extension reports a few fixed facts (an authentication outage, its recovery, or a
//! model substitution) as one validated JSON line. This module decides which of those reports
//! become a push notice and which are folded away. It never sees or stores free text: every
//! string it keeps is checked against a strict identifier grammar first, and the notice text is
//! built only from those identifiers, so no credential, prompt, path or error message can reach
//! a notification.
//!
//! Policy, per gateway:
//! - authentication: the first outage of a provider and its recovery each notify once. A
//!   `recovered` for a provider that is not in an outage (a normal start) is silent.
//! - substitutions: the first report of a cause (`kind` + `from` + `to`, across all panes)
//!   notifies at once; later reports are only counted and are summarised at most once per
//!   [`INTERVAL`]. A cause that stayed quiet for a full interval after its last notice notifies
//!   immediately again.
//!
//! State (open outages, pending counts, request ids that were already handled) is persisted in
//! one private file so that a gateway restart neither repeats nor loses it. Every change is
//! written before its notice is returned; a failed write leaves the in-memory state unchanged so
//! the same request can be retried.

use std::{
    io,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Seconds between summaries of repeated substitutions (and the quiet period after which a cause
/// is reported immediately again).
const INTERVAL: u64 = 30 * 60;
/// How long a handled request id is remembered, in seconds.
const SEEN_TTL: u64 = 24 * 60 * 60;
const MAX_SEEN: usize = 256;
const MAX_GROUPS: usize = 128;
const MAX_AUTH: usize = 64;
/// Largest state file accepted on load.
const MAX_STATE_BYTES: usize = 256 * 1024;
/// Pending counts are clamped here so the title stays short.
const MAX_PENDING: u32 = 99_999;
const STATE_FILE: &str = "omp-alerts.json";
const STATE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Disabled,
    Recovered,
    Spawn,
    Retry,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Disabled => "disabled",
            Kind::Recovered => "recovered",
            Kind::Spawn => "spawn",
            Kind::Retry => "retry",
        }
    }
}

/// One report from the OMP extension.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    pub id: String,
    pub pane: String,
    pub terminal: String,
    pub kind: Kind,
    pub provider: String,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

/// A part of a model identifier: ASCII alphanumeric start, then `[a-zA-Z0-9._-]`, 1 to 48 bytes.
fn ident(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=48).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A herdr pane or terminal identifier such as `w24:p1` or `term_1a2b`: ASCII alphanumeric start,
/// then `[a-zA-Z0-9._:-]`, 1 to 64 bytes.
fn herdr_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Splits `provider/model` into exactly two valid parts.
fn model(value: &str) -> Option<(&str, &str)> {
    let (provider, name) = value.split_once('/')?;
    (ident(provider) && ident(name)).then_some((provider, name))
}

fn request_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Input {
    /// Whether every field follows the fixed contract. Nothing is trusted before this holds.
    pub(crate) fn validate(&self) -> bool {
        if !request_id(&self.id)
            || !herdr_id(&self.pane)
            || !herdr_id(&self.terminal)
            || !ident(&self.provider)
        {
            return false;
        }
        match self.kind {
            Kind::Disabled | Kind::Recovered => self.from.is_none() && self.to.is_none(),
            Kind::Spawn | Kind::Retry => {
                let (Some(from), Some(to)) = (self.from.as_deref(), self.to.as_deref()) else {
                    return false;
                };
                let (Some((from_provider, _)), Some(_)) = (model(from), model(to)) else {
                    return false;
                };
                // A substitution replaces the original model with a different one, and the
                // reported provider is the original model's provider.
                from_provider == self.provider && from != to
            }
        }
    }
}

/// A push notice. `body` is fixed text and `tag` never has the `machine/pane` form of ordinary
/// pane notices, so the two never replace each other.
#[derive(Clone, Debug)]
pub(crate) struct Notice {
    pub pane: String,
    pub terminal: String,
    pub title: String,
    pub body: &'static str,
    pub tag: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Seen {
    id: String,
    at: u64,
}

/// A provider whose authentication outage was already announced and has not recovered.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Outage {
    provider: String,
    since: u64,
}

/// One substitution cause. `pending` counts reports not yet announced.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Group {
    kind: Kind,
    from: String,
    to: String,
    last_notified: u64,
    pending: u32,
    /// The pane that reported most recently; the summary goes there.
    pane: String,
    terminal: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct State {
    version: u32,
    #[serde(default)]
    seen: Vec<Seen>,
    #[serde(default)]
    outages: Vec<Outage>,
    #[serde(default)]
    groups: Vec<Group>,
}

impl State {
    /// Drops everything that no longer changes behaviour and enforces the size limits.
    fn prune(&mut self, now: u64) {
        for seen in &mut self.seen {
            seen.at = seen.at.min(now);
        }
        self.seen.retain(|seen| now - seen.at < SEEN_TTL);
        if self.seen.len() > MAX_SEEN {
            self.seen.drain(..self.seen.len() - MAX_SEEN);
        }

        for group in &mut self.groups {
            group.last_notified = group.last_notified.min(now);
        }
        // A cause with nothing pending that has been quiet for an interval behaves exactly like
        // a cause that was never seen.
        self.groups
            .retain(|group| group.pending > 0 || now - group.last_notified < INTERVAL);
        if self.groups.len() > MAX_GROUPS {
            self.groups.drain(..self.groups.len() - MAX_GROUPS);
        }

        for outage in &mut self.outages {
            outage.since = outage.since.min(now);
        }
        if self.outages.len() > MAX_AUTH {
            self.outages.drain(..self.outages.len() - MAX_AUTH);
        }
    }

    /// Keeps only well-formed entries of a loaded file, so a damaged entry can never reach a
    /// notice. Ordering (oldest first) is preserved.
    fn sanitize(&mut self) {
        self.seen.retain(|seen| request_id(&seen.id));
        self.outages.retain(|outage| ident(&outage.provider));
        self.groups.retain(|group| {
            matches!(group.kind, Kind::Spawn | Kind::Retry)
                && model(&group.from).is_some()
                && model(&group.to).is_some()
                && group.from != group.to
                && herdr_id(&group.pane)
                && herdr_id(&group.terminal)
        });
        for group in &mut self.groups {
            group.pending = group.pending.min(MAX_PENDING);
        }
    }
}

pub(crate) struct Alerts {
    path: PathBuf,
    state: State,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn notice(pane: &str, terminal: &str, title: String, body: &'static str, tag: String) -> Notice {
    Notice {
        pane: pane.to_owned(),
        terminal: terminal.to_owned(),
        title,
        body,
        tag,
    }
}

fn group_notice(group: &Group, count: u32, first: bool) -> Notice {
    let label = match group.kind {
        Kind::Retry => "모델 대체 재시도",
        _ => "모델 대체 실행",
    };
    let amount = if first {
        format!("{count}건")
    } else {
        format!("추가 {count}건")
    };
    let digest = Sha256::digest(format!(
        "{}|{}|{}",
        group.kind.label(),
        group.from,
        group.to
    ));
    notice(
        &group.pane,
        &group.terminal,
        format!("{label}: {} → {} ({amount})", group.from, group.to),
        "OMP가 지정한 모델 대신 다른 모델을 선택했습니다",
        format!(
            "omp-alert:{}:{}",
            group.kind.label(),
            hex::encode(&digest[..8])
        ),
    )
}

impl Alerts {
    /// Reads the persisted state from `state_dir`. A missing file is an empty state; a file that
    /// is not private, not valid or from another version is an error and is never overwritten.
    pub(crate) fn load(state_dir: &Path) -> io::Result<Self> {
        let path = state_dir.join(STATE_FILE);
        let state = match crate::state_file::read_private(&path)? {
            None => State {
                version: STATE_VERSION,
                ..State::default()
            },
            Some(bytes) => {
                if bytes.len() > MAX_STATE_BYTES {
                    return Err(invalid("OMP alert state is too large"));
                }
                let mut state: State = serde_json::from_slice(&bytes)
                    .map_err(|_| invalid("OMP alert state is not valid"))?;
                if state.version != STATE_VERSION {
                    return Err(invalid("OMP alert state has an unknown version"));
                }
                state.sanitize();
                state
            }
        };
        Ok(Self { path, state })
    }

    /// Applies `change` to the state and writes it if anything changed. If the write fails the
    /// state is restored, so a retried request is handled again instead of being treated as a
    /// duplicate.
    fn transact<T>(&mut self, now: u64, change: impl FnOnce(&mut State) -> T) -> io::Result<T> {
        let before = self.state.clone();
        self.state.prune(now);
        let out = change(&mut self.state);
        self.state.prune(now);
        if self.state != before {
            if let Err(error) = persist(&self.path, &self.state) {
                self.state = before;
                return Err(error);
            }
        }
        Ok(out)
    }

    /// Records one report at Unix time `now` and returns the notice to send now, if any.
    /// A report whose id was already handled is ignored. Invalid input is an error.
    pub(crate) fn record(&mut self, input: Input, now: u64) -> io::Result<Option<Notice>> {
        if !input.validate() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid OMP alert",
            ));
        }
        if self
            .state
            .seen
            .iter()
            .any(|seen| seen.id == input.id && now.saturating_sub(seen.at) < SEEN_TTL)
        {
            return Ok(None);
        }
        self.transact(now, |state| {
            state.seen.push(Seen {
                id: input.id,
                at: now,
            });
            match input.kind {
                Kind::Disabled => {
                    if state.outages.iter().any(|o| o.provider == input.provider) {
                        return None;
                    }
                    state.outages.push(Outage {
                        provider: input.provider.clone(),
                        since: now,
                    });
                    Some(notice(
                        &input.pane,
                        &input.terminal,
                        format!("{} 인증 장애", input.provider),
                        "OMP에서 이 제공자의 인증을 사용할 수 없습니다",
                        format!("omp-alert:auth:{}", input.provider),
                    ))
                }
                Kind::Recovered => {
                    let at = state
                        .outages
                        .iter()
                        .position(|o| o.provider == input.provider)?;
                    state.outages.remove(at);
                    Some(notice(
                        &input.pane,
                        &input.terminal,
                        format!("{} 인증 복구", input.provider),
                        "OMP에서 이 제공자의 인증을 다시 사용할 수 있습니다",
                        format!("omp-alert:auth:{}", input.provider),
                    ))
                }
                Kind::Spawn | Kind::Retry => {
                    let (from, to) = (input.from?, input.to?);
                    let at = state
                        .groups
                        .iter()
                        .position(|g| g.kind == input.kind && g.from == from && g.to == to);
                    let Some(at) = at else {
                        let group = Group {
                            kind: input.kind,
                            from,
                            to,
                            last_notified: now,
                            pending: 0,
                            pane: input.pane,
                            terminal: input.terminal,
                        };
                        let out = group_notice(&group, 1, true);
                        state.groups.push(group);
                        return Some(out);
                    };
                    let group = &mut state.groups[at];
                    group.pane = input.pane;
                    group.terminal = input.terminal;
                    group.pending = (group.pending + 1).min(MAX_PENDING);
                    if now - group.last_notified >= INTERVAL {
                        // Reports kept coming and nobody called `due` in time: this report
                        // carries the summary.
                        let count = std::mem::take(&mut group.pending);
                        group.last_notified = now;
                        return Some(group_notice(group, count, false));
                    }
                    None
                }
            }
        })
    }

    /// The Unix time at which the earliest pending summary becomes due, or `None` when no cause
    /// has reports waiting. Reads memory only, so an idle gateway can sleep until then (or until
    /// the next report) instead of polling [`Alerts::due`].
    pub(crate) fn next_due(&self) -> Option<u64> {
        self.state
            .groups
            .iter()
            .filter(|group| group.pending > 0)
            .map(|group| group.last_notified.saturating_add(INTERVAL))
            .min()
    }

    /// Returns the summaries that are due at Unix time `now`, oldest cause first.
    pub(crate) fn due(&mut self, now: u64) -> io::Result<Vec<Notice>> {
        self.transact(now, |state| {
            let mut out = Vec::new();
            for group in &mut state.groups {
                if group.pending > 0 && now - group.last_notified >= INTERVAL {
                    let count = std::mem::take(&mut group.pending);
                    group.last_notified = now;
                    out.push(group_notice(group, count, false));
                }
            }
            out
        })
    }
}

/// Writes the state through a private temporary file and a rename, so a crash never leaves a
/// partial file.
fn persist(path: &Path, state: &State) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("OMP alert state has no directory"))?;
    // NamedTempFile is created with mode 0600.
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    let mut bytes = serde_json::to_vec(state).map_err(io::Error::from)?;
    bytes.push(b'\n');
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use super::*;

    const T0: u64 = 1_800_000_000;
    const A: &str = "anthropic/claude-opus-4.5";
    const B: &str = "openai/gpt-5.1";

    fn id(n: u128) -> String {
        format!("{n:032x}")
    }

    fn input(n: u128, kind: Kind, provider: &str, from: Option<&str>, to: Option<&str>) -> Input {
        Input {
            id: id(n),
            pane: "w24:p1".into(),
            terminal: "term_1a2b".into(),
            kind,
            provider: provider.into(),
            from: from.map(Into::into),
            to: to.map(Into::into),
        }
    }

    fn spawn(n: u128) -> Input {
        input(n, Kind::Spawn, "anthropic", Some(A), Some(B))
    }

    fn disabled(n: u128, provider: &str) -> Input {
        input(n, Kind::Disabled, provider, None, None)
    }

    fn recovered(n: u128, provider: &str) -> Input {
        input(n, Kind::Recovered, provider, None, None)
    }

    fn alerts(dir: &Path) -> Alerts {
        Alerts::load(dir).unwrap()
    }

    #[test]
    fn accepts_real_herdr_identifiers_and_every_kind() {
        for pane in ["w24:p1", "w1:p10", "p_1", "1-2"] {
            for terminal in ["term_8f3a", "t1", "term_0123456789abcdef"] {
                let mut value = spawn(1);
                value.pane = pane.into();
                value.terminal = terminal.into();
                assert!(value.validate(), "{pane} {terminal}");
            }
        }
        assert!(disabled(1, "openai-codex").validate());
        assert!(input(1, Kind::Spawn, "a_b", Some("a_b/claude_opus"), Some(B)).validate());
        assert!(recovered(1, "anthropic").validate());
        assert!(input(1, Kind::Retry, "anthropic", Some(A), Some(B)).validate());
        assert!(spawn(1).validate());
    }

    #[test]
    fn rejects_malformed_ids_panes_and_providers() {
        let mut cases = Vec::new();
        for bad in [
            "",
            "ABCDEF0123456789ABCDEF0123456789",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "0123456789abcdef0123456789abcdeg",
        ] {
            let mut value = spawn(1);
            value.id = bad.into();
            cases.push(value);
        }
        for bad in [
            "",
            "-w1",
            ":p1",
            "w1 p1",
            "w1:p1\n",
            "w1/p1",
            "w1:p\u{e9}",
            &"a".repeat(65),
        ] {
            let mut value = spawn(1);
            value.pane = bad.into();
            cases.push(value.clone());
            value.pane = "w1:p1".into();
            value.terminal = bad.into();
            cases.push(value);
        }
        for bad in [
            "",
            "-a",
            "a/b",
            "a b",
            "_ab",
            "a:b",
            &"a".repeat(49),
            "an\u{ef}",
        ] {
            let mut value = disabled(1, "x");
            value.provider = bad.into();
            cases.push(value);
        }
        for (n, value) in cases.iter().enumerate() {
            assert!(!value.validate(), "case {n}: {value:?}");
        }
    }

    #[test]
    fn rejects_malformed_models() {
        let bad_models = [
            "",
            "anthropic",
            "anthropic/",
            "/claude",
            "anthropic/claude/extra",
            "anthropic/claude opus",
            "anthropic/-claude",
            "anthropic/_claude",
            "anthropic/claude:opus",
            "anthropic/\u{ed81}",
            &format!("anthropic/{}", "a".repeat(49)),
            &format!("{}/claude", "a".repeat(49)),
        ];
        for bad in bad_models {
            assert!(
                !input(1, Kind::Spawn, "anthropic", Some(bad), Some(B)).validate(),
                "from {bad}"
            );
            assert!(
                !input(1, Kind::Retry, "anthropic", Some(A), Some(bad)).validate(),
                "to {bad}"
            );
        }
        let edge = format!("a/{}", "b".repeat(48));
        assert!(input(1, Kind::Spawn, "a", Some(&edge), Some(B)).validate());
    }

    #[test]
    fn model_fields_must_match_the_kind_and_provider() {
        // Substitutions need both models.
        assert!(!input(1, Kind::Spawn, "anthropic", Some(A), None).validate());
        assert!(!input(1, Kind::Retry, "anthropic", None, Some(B)).validate());
        assert!(!input(1, Kind::Spawn, "anthropic", None, None).validate());
        // Auth reports carry none.
        assert!(!input(1, Kind::Disabled, "anthropic", Some(A), None).validate());
        assert!(!input(1, Kind::Recovered, "anthropic", None, Some(B)).validate());
        // Provider is the original model's provider.
        assert!(!input(1, Kind::Spawn, "openai", Some(A), Some(B)).validate());
        // A substitution replaces a model with a different one.
        assert!(!input(1, Kind::Retry, "anthropic", Some(A), Some(A)).validate());
        // Replacement within one provider is a real substitution.
        assert!(input(
            1,
            Kind::Retry,
            "anthropic",
            Some(A),
            Some("anthropic/claude-haiku-4.5")
        )
        .validate());
    }

    #[test]
    fn json_rejects_unknown_fields_kinds_and_missing_fields() {
        let ok = format!(
            r#"{{"id":"{}","pane":"w24:p1","terminal":"term_1","kind":"spawn","provider":"anthropic","from":"{A}","to":"{B}"}}"#,
            id(7)
        );
        let parsed: Input = serde_json::from_str(&ok).unwrap();
        assert!(parsed.validate());

        let extra = ok.replace('}', r#","error":"token sk-secret"}"#);
        assert!(serde_json::from_str::<Input>(&extra).is_err());
        assert!(serde_json::from_str::<Input>(&ok.replace("spawn", "explode")).is_err());
        assert!(serde_json::from_str::<Input>(&ok.replace("\"spawn\"", "\"SPAWN\"")).is_err());
        assert!(serde_json::from_str::<Input>(&ok.replace(r#""pane":"w24:p1","#, "")).is_err());
        assert!(
            serde_json::from_str::<Input>(&ok.replace(r#""provider":"anthropic","#, "")).is_err()
        );
    }

    #[test]
    fn invalid_input_is_an_error_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        let mut bad = spawn(1);
        bad.provider = "openai".into();
        let error = alerts.record(bad, T0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!dir.path().join(STATE_FILE).exists());
        // The id was not consumed.
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
    }

    #[test]
    fn auth_outage_notifies_once_and_recovery_notifies_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());

        let first = alerts
            .record(disabled(1, "anthropic"), T0)
            .unwrap()
            .unwrap();
        assert_eq!(first.title, "anthropic 인증 장애");
        assert_eq!(first.pane, "w24:p1");
        assert_eq!(first.terminal, "term_1a2b");
        assert!(alerts
            .record(disabled(2, "anthropic"), T0 + 5)
            .unwrap()
            .is_none());
        assert!(alerts
            .record(disabled(3, "anthropic"), T0 + 99_999)
            .unwrap()
            .is_none());

        let back = alerts
            .record(recovered(4, "anthropic"), T0 + 60)
            .unwrap()
            .unwrap();
        assert_eq!(back.title, "anthropic 인증 복구");
        assert_eq!(
            back.tag, first.tag,
            "the recovery replaces the outage notice"
        );
        assert!(alerts
            .record(recovered(5, "anthropic"), T0 + 61)
            .unwrap()
            .is_none());

        // A new outage after the recovery notifies again.
        assert!(alerts
            .record(disabled(6, "anthropic"), T0 + 120)
            .unwrap()
            .is_some());
    }

    #[test]
    fn recovered_at_normal_start_is_silent_and_providers_are_independent() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts
            .record(recovered(1, "anthropic"), T0)
            .unwrap()
            .is_none());
        assert!(alerts
            .record(disabled(2, "anthropic"), T0)
            .unwrap()
            .is_some());
        assert!(alerts
            .record(disabled(3, "openai-codex"), T0)
            .unwrap()
            .is_some());
        // Recovering one provider does not recover the other.
        assert!(alerts
            .record(recovered(4, "openai-codex"), T0 + 1)
            .unwrap()
            .is_some());
        assert!(alerts
            .record(disabled(5, "anthropic"), T0 + 2)
            .unwrap()
            .is_none());
        assert!(alerts
            .record(recovered(6, "anthropic"), T0 + 3)
            .unwrap()
            .is_some());
    }

    #[test]
    fn first_substitution_is_immediate_with_exact_identifiers() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        let first = alerts.record(spawn(1), T0).unwrap().unwrap();
        assert_eq!(
            first.title,
            "모델 대체 실행: anthropic/claude-opus-4.5 → openai/gpt-5.1 (1건)"
        );
        assert!(!first.body.is_empty());

        let retry = alerts
            .record(input(2, Kind::Retry, "anthropic", Some(A), Some(B)), T0)
            .unwrap()
            .unwrap();
        assert_eq!(
            retry.title,
            "모델 대체 재시도: anthropic/claude-opus-4.5 → openai/gpt-5.1 (1건)"
        );
        // Kind, from and to each define a separate cause.
        assert_ne!(first.tag, retry.tag);
        let other = alerts
            .record(
                input(3, Kind::Spawn, "anthropic", Some(A), Some("openai/gpt-5.2")),
                T0,
            )
            .unwrap()
            .unwrap();
        assert_ne!(first.tag, other.tag);
        let other_from = alerts
            .record(
                input(
                    4,
                    Kind::Spawn,
                    "anthropic",
                    Some("anthropic/claude-haiku-4.5"),
                    Some(B),
                ),
                T0,
            )
            .unwrap()
            .unwrap();
        assert_ne!(first.tag, other_from.tag);
    }

    #[test]
    fn repeats_are_summarised_once_per_interval_with_only_new_reports() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());

        assert!(alerts.record(spawn(2), T0 + 10).unwrap().is_none());
        assert!(alerts.record(spawn(3), T0 + 600).unwrap().is_none());
        assert!(alerts.due(T0 + INTERVAL - 1).unwrap().is_empty());

        let due = alerts.due(T0 + INTERVAL).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(
            due[0].title,
            "모델 대체 실행: anthropic/claude-opus-4.5 → openai/gpt-5.1 (추가 2건)"
        );
        // Already summarised; nothing more until new reports arrive.
        assert!(alerts.due(T0 + 2 * INTERVAL).unwrap().is_empty());
        assert!(alerts.due(T0 + 3 * INTERVAL).unwrap().is_empty());
    }

    #[test]
    fn next_due_is_the_earliest_pending_deadline_and_none_when_idle() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert_eq!(alerts.next_due(), None);
        // Auth reports and a lone first notice never wait for a summary.
        alerts.record(disabled(1, "anthropic"), T0).unwrap();
        alerts.record(spawn(2), T0).unwrap();
        assert_eq!(alerts.next_due(), None);

        let retry = |n| input(n, Kind::Retry, "anthropic", Some(A), Some(B));
        alerts.record(retry(3), T0 + 100).unwrap();
        alerts.record(retry(4), T0 + 200).unwrap();
        alerts.record(spawn(5), T0 + 300).unwrap();
        // The retry cause was notified at +100, the spawn cause at +0.
        assert_eq!(alerts.next_due(), Some(T0 + INTERVAL));

        // It survives a restart and is cleared once summarised.
        let mut alerts = self::alerts(dir.path());
        assert_eq!(alerts.next_due(), Some(T0 + INTERVAL));
        assert_eq!(alerts.due(T0 + INTERVAL).unwrap().len(), 1);
        assert_eq!(alerts.next_due(), Some(T0 + 100 + INTERVAL));
        assert_eq!(alerts.due(T0 + 100 + INTERVAL).unwrap().len(), 1);
        assert_eq!(alerts.next_due(), None);
    }

    #[test]
    fn a_report_for_one_cause_does_not_lose_another_causes_expired_summary() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        let retry = |n| input(n, Kind::Retry, "anthropic", Some(A), Some(B));
        alerts.record(spawn(1), T0).unwrap();
        alerts.record(spawn(2), T0 + 10).unwrap();
        // The spawn summary is overdue when a report for a different cause arrives.
        let now = T0 + 2 * INTERVAL;
        let other = alerts.record(retry(3), now).unwrap().unwrap();
        assert!(other.title.starts_with("모델 대체 재시도"));
        assert_eq!(alerts.next_due(), Some(T0 + INTERVAL));
        let due = alerts.due(now).unwrap();
        assert_eq!(due.len(), 1);
        assert!(due[0].title.ends_with("(추가 1건)"), "{}", due[0].title);

        // The same cause carries its own overdue summary, counting this report, on the
        // reporting pane.
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = self::alerts(dir.path());
        alerts.record(spawn(1), T0).unwrap();
        alerts.record(spawn(2), T0 + 10).unwrap();
        let mut late = spawn(3);
        late.pane = "w8:p8".into();
        late.terminal = "term_late".into();
        let carried = alerts.record(late, now).unwrap().unwrap();
        assert!(carried.title.ends_with("(추가 2건)"), "{}", carried.title);
        assert_eq!(
            (carried.pane.as_str(), carried.terminal.as_str()),
            ("w8:p8", "term_late")
        );
        assert_eq!(alerts.next_due(), None);
    }

    #[test]
    fn a_steady_stream_keeps_summarising_every_interval() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        // Reports at +10m and +20m, summary at +30m.
        assert!(alerts.record(spawn(2), T0 + 600).unwrap().is_none());
        assert!(alerts.record(spawn(3), T0 + 1200).unwrap().is_none());
        assert_eq!(alerts.due(T0 + INTERVAL).unwrap().len(), 1);
        // A report 5 minutes after the summary is aggregated, not immediate.
        assert!(alerts
            .record(spawn(4), T0 + INTERVAL + 300)
            .unwrap()
            .is_none());
        assert!(alerts.due(T0 + 2 * INTERVAL - 1).unwrap().is_empty());
        let due = alerts.due(T0 + 2 * INTERVAL).unwrap();
        assert_eq!(due.len(), 1);
        assert!(due[0].title.ends_with("(추가 1건)"), "{}", due[0].title);
    }

    #[test]
    fn a_new_report_after_a_quiet_interval_notifies_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        // One second short of quiet: still aggregated.
        assert!(alerts
            .record(spawn(2), T0 + INTERVAL - 1)
            .unwrap()
            .is_none());
        assert_eq!(alerts.due(T0 + INTERVAL - 1 + INTERVAL).unwrap().len(), 1);
        // After a full quiet interval since that summary the cause is new again.
        let again = alerts
            .record(spawn(3), T0 + INTERVAL - 1 + 2 * INTERVAL)
            .unwrap()
            .unwrap();
        assert!(again.title.ends_with("(1건)"), "{}", again.title);
    }

    #[test]
    fn quiet_boundary_is_exactly_one_interval_after_the_last_notice() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        // Just inside the interval the report only counts.
        assert!(alerts
            .record(spawn(2), T0 + INTERVAL - 1)
            .unwrap()
            .is_none());
        assert_eq!(alerts.due(T0 + INTERVAL).unwrap().len(), 1);
        // Exactly at one interval after the summary: a report is immediate.
        let at = alerts.record(spawn(3), T0 + 2 * INTERVAL).unwrap().unwrap();
        assert!(at.title.ends_with("(1건)"), "{}", at.title);

        let dir = tempfile::tempdir().unwrap();
        let mut alerts = self::alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        // Exactly one interval after a lone notice the cause is quiet.
        let at = alerts.record(spawn(2), T0 + INTERVAL).unwrap().unwrap();
        assert!(at.title.ends_with("(1건)"), "{}", at.title);
        // One second short it is not.
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = self::alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        assert!(alerts
            .record(spawn(2), T0 + INTERVAL - 1)
            .unwrap()
            .is_none());
    }

    #[test]
    fn late_polling_lets_the_next_report_carry_the_summary() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        assert!(alerts.record(spawn(2), T0 + 60).unwrap().is_none());
        let carried = alerts.record(spawn(3), T0 + INTERVAL + 5).unwrap().unwrap();
        assert!(carried.title.ends_with("(추가 2건)"), "{}", carried.title);
        assert!(alerts.due(T0 + INTERVAL + 6).unwrap().is_empty());
    }

    #[test]
    fn panes_aggregate_into_one_cause_and_the_summary_goes_to_the_latest_pane() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        let mut second = spawn(2);
        second.pane = "w3:p2".into();
        second.terminal = "term_other".into();
        assert!(alerts.record(second, T0 + 1).unwrap().is_none());
        let mut third = spawn(3);
        third.pane = "w9:p4".into();
        third.terminal = "term_last".into();
        assert!(alerts.record(third, T0 + 2).unwrap().is_none());

        let due = alerts.due(T0 + INTERVAL).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].pane, "w9:p4");
        assert_eq!(due[0].terminal, "term_last");
        assert!(due[0].title.ends_with("(추가 2건)"));
    }

    #[test]
    fn due_returns_each_cause_separately() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        let retry = |n| input(n, Kind::Retry, "anthropic", Some(A), Some(B));
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        assert!(alerts.record(retry(2), T0).unwrap().is_some());
        assert!(alerts.record(spawn(3), T0 + 1).unwrap().is_none());
        assert!(alerts.record(retry(4), T0 + 1).unwrap().is_none());
        assert!(alerts.record(retry(5), T0 + 2).unwrap().is_none());
        let due = alerts.due(T0 + INTERVAL).unwrap();
        assert_eq!(due.len(), 2);
        assert!(due[0].title.starts_with("모델 대체 실행"));
        assert!(due[0].title.ends_with("(추가 1건)"));
        assert!(due[1].title.starts_with("모델 대체 재시도"));
        assert!(due[1].title.ends_with("(추가 2건)"));
    }

    #[test]
    fn duplicate_request_ids_are_ignored_even_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        // The same request again counts for nothing.
        assert!(alerts.record(spawn(1), T0 + 1).unwrap().is_none());
        assert_eq!(alerts.next_due(), None);

        let mut alerts = self::alerts(dir.path());
        assert!(alerts.record(spawn(1), T0 + 2).unwrap().is_none());
        assert_eq!(alerts.next_due(), None);
        // A different id is a real report.
        assert!(alerts.record(spawn(2), T0 + 3).unwrap().is_none());
        assert_eq!(alerts.due(T0 + INTERVAL).unwrap().len(), 1);

        // A duplicate auth report is ignored as well, whatever its kind says now.
        let now = T0 + INTERVAL;
        assert!(alerts
            .record(disabled(9, "anthropic"), now)
            .unwrap()
            .is_some());
        assert!(alerts
            .record(recovered(9, "anthropic"), now + 1)
            .unwrap()
            .is_none());
        assert!(alerts
            .record(disabled(10, "anthropic"), now + 2)
            .unwrap()
            .is_none());
    }

    #[test]
    fn auth_state_and_pending_counts_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut alerts = alerts(dir.path());
            assert!(alerts
                .record(disabled(1, "anthropic"), T0)
                .unwrap()
                .is_some());
            assert!(alerts.record(spawn(2), T0).unwrap().is_some());
            assert!(alerts.record(spawn(3), T0 + 30).unwrap().is_none());
            assert!(alerts.record(spawn(4), T0 + 60).unwrap().is_none());
        }
        let mut alerts = alerts(dir.path());
        // The outage is not announced again; its recovery is.
        assert!(alerts
            .record(disabled(5, "anthropic"), T0 + 90)
            .unwrap()
            .is_none());
        assert!(alerts.record(spawn(6), T0 + 100).unwrap().is_none());
        let due = alerts.due(T0 + INTERVAL).unwrap();
        assert_eq!(due.len(), 1);
        assert!(due[0].title.ends_with("(추가 3건)"), "{}", due[0].title);
        assert!(alerts
            .record(recovered(7, "anthropic"), T0 + INTERVAL + 1)
            .unwrap()
            .is_some());

        let mut alerts = self::alerts(dir.path());
        assert!(alerts
            .record(disabled(8, "anthropic"), T0 + INTERVAL + 2)
            .unwrap()
            .is_some());
    }

    #[test]
    fn state_file_is_private_and_holds_no_free_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        alerts.record(disabled(1, "anthropic"), T0).unwrap();
        alerts.record(spawn(2), T0).unwrap();
        let path = dir.path().join(STATE_FILE);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let text = fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["outages"][0]["provider"], "anthropic");
        assert_eq!(value["groups"][0]["from"], A);
        // No stray temporary files are left behind.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn state_stays_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        for n in 0..(MAX_SEEN as u128 + 40) {
            alerts
                .record(disabled(n, "anthropic"), T0 + n as u64)
                .unwrap();
        }
        assert_eq!(alerts.state.seen.len(), MAX_SEEN);
        // The oldest ids were dropped, the newest are kept.
        assert!(!alerts.state.seen.iter().any(|seen| seen.id == id(0)));
        assert!(alerts
            .state
            .seen
            .iter()
            .any(|seen| seen.id == id(MAX_SEEN as u128 + 39)));

        for n in 0..(MAX_GROUPS as u128 + 20) {
            let to = format!("openai/m{n}");
            let value = input(1000 + n, Kind::Spawn, "anthropic", Some(A), Some(&to));
            alerts.record(value, T0 + 500).unwrap();
            // Keep every cause pending so none is dropped as quiet.
            let again = input(5000 + n, Kind::Spawn, "anthropic", Some(A), Some(&to));
            alerts.record(again, T0 + 501).unwrap();
        }
        assert_eq!(alerts.state.groups.len(), MAX_GROUPS);

        for n in 0..(MAX_AUTH as u128 + 10) {
            let provider = format!("p{n}");
            alerts
                .record(disabled(9000 + n, &provider), T0 + 600)
                .unwrap();
        }
        assert_eq!(alerts.state.outages.len(), MAX_AUTH);

        let size = fs::metadata(dir.path().join(STATE_FILE)).unwrap().len() as usize;
        assert!(size < MAX_STATE_BYTES, "{size}");
        // A reload accepts what was written.
        Alerts::load(dir.path()).unwrap();
    }

    #[test]
    fn old_request_ids_and_quiet_causes_are_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0).unwrap().is_some());
        assert_eq!(alerts.state.groups.len(), 1);
        // After the quiet interval the cause is dropped from the state.
        assert!(alerts.due(T0 + INTERVAL).unwrap().is_empty());
        assert!(alerts.state.groups.is_empty());
        assert_eq!(alerts.state.seen.len(), 1);
        assert!(alerts.due(T0 + SEEN_TTL).unwrap().is_empty());
        assert!(alerts.state.seen.is_empty());
        // Persisted too.
        let reloaded = self::alerts(dir.path());
        assert!(reloaded.state.groups.is_empty() && reloaded.state.seen.is_empty());
    }

    #[test]
    fn clock_going_backwards_does_not_underflow_or_stall() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        assert!(alerts.record(spawn(1), T0 + 10_000).unwrap().is_some());
        assert!(alerts.record(spawn(2), T0).unwrap().is_none());
        assert!(alerts.due(T0).unwrap().is_empty());
        // The interval is measured from the corrected time, not from the future timestamp.
        assert_eq!(alerts.due(T0 + INTERVAL).unwrap().len(), 1);
    }

    #[test]
    fn failed_write_is_an_error_and_the_report_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("later");
        let mut alerts = alerts(&missing);
        assert!(alerts.record(spawn(1), T0).is_err());
        assert!(alerts.state.seen.is_empty() && alerts.state.groups.is_empty());

        fs::create_dir(&missing).unwrap();
        // The same id is handled now instead of being dropped as a duplicate.
        assert!(alerts.record(spawn(1), T0 + 1).unwrap().is_some());
        assert!(missing.join(STATE_FILE).exists());
    }

    #[test]
    fn load_refuses_unsafe_or_damaged_state_without_touching_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE);
        let write = |body: &str, mode: u32| {
            let _ = fs::remove_file(&path);
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        };

        write(r#"{"version":1}"#, 0o644);
        assert_eq!(
            Alerts::load(dir.path()).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        write("not json", 0o600);
        assert_eq!(
            Alerts::load(dir.path()).err().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
        write(r#"{"version":2}"#, 0o600);
        assert_eq!(
            Alerts::load(dir.path()).err().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
        write(r#"{"version":1,"extra":true}"#, 0o600);
        assert!(Alerts::load(dir.path()).is_err());
        write(&" ".repeat(MAX_STATE_BYTES + 1), 0o600);
        assert!(Alerts::load(dir.path()).is_err());
        assert_eq!(fs::read(&path).unwrap().len(), MAX_STATE_BYTES + 1);

        write(r#"{"version":1}"#, 0o600);
        assert!(Alerts::load(dir.path()).is_ok());
    }

    #[test]
    fn load_drops_entries_that_could_not_have_been_written_by_this_module() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE);
        let body = serde_json::json!({
            "version": 1,
            "seen": [{"id": "nope", "at": 1}, {"id": id(1), "at": T0}],
            "outages": [
                {"provider": "evil\nprovider", "since": 1},
                {"provider": "anthropic", "since": T0}
            ],
            "groups": [
                {"kind": "spawn", "from": "bad model", "to": B, "last_notified": T0,
                 "pending": 1, "pane": "w1:p1", "terminal": "t1"},
                {"kind": "disabled", "from": A, "to": B, "last_notified": T0,
                 "pending": 1, "pane": "w1:p1", "terminal": "t1"},
                {"kind": "spawn", "from": A, "to": B, "last_notified": T0,
                 "pending": 4000000000u64, "pane": "w1:p1", "terminal": "t1"},
                {"kind": "spawn", "from": A, "to": "openai/x", "last_notified": T0,
                 "pending": 1, "pane": "w1 p1", "terminal": "t1"}
            ]
        });
        fs::write(&path, body.to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let mut alerts = alerts(dir.path());
        assert_eq!(alerts.state.seen.len(), 1);
        assert_eq!(alerts.state.outages.len(), 1);
        assert_eq!(alerts.state.groups.len(), 1);
        let due = alerts.due(T0 + INTERVAL).unwrap();
        assert_eq!(due.len(), 1);
        assert!(due[0].title.ends_with("(추가 99999건)"), "{}", due[0].title);
    }

    #[test]
    fn notices_carry_only_safe_identifiers_and_a_tag_distinct_from_pane_tags() {
        let dir = tempfile::tempdir().unwrap();
        let mut alerts = alerts(dir.path());
        let notices = [
            alerts
                .record(disabled(1, "anthropic"), T0)
                .unwrap()
                .unwrap(),
            alerts.record(spawn(2), T0).unwrap().unwrap(),
            alerts
                .record(input(3, Kind::Retry, "anthropic", Some(A), Some(B)), T0)
                .unwrap()
                .unwrap(),
            alerts
                .record(recovered(4, "anthropic"), T0)
                .unwrap()
                .unwrap(),
        ];
        for notice in &notices {
            // Ordinary pane notices are tagged `machine/pane`.
            assert!(notice.tag.starts_with("omp-alert:"), "{}", notice.tag);
            assert!(!notice.tag.contains('/'), "{}", notice.tag);
            assert!(notice.tag.len() < 64, "{}", notice.tag);
            assert!(!notice.body.is_empty());
            assert!(notice.title.chars().count() < 160);
            assert!(!notice.title.contains(['\n', '\r', '\t']));
            assert!(herdr_id(&notice.pane) && herdr_id(&notice.terminal));
        }
        let tags: std::collections::HashSet<_> = notices.iter().map(|n| &n.tag).collect();
        // Outage and recovery share a tag; the two substitution causes differ.
        assert_eq!(tags.len(), 3);
        // The tag is stable for a cause, so a later summary replaces the earlier notice.
        alerts.record(spawn(5), T0 + 1).unwrap();
        let summary = alerts.due(T0 + INTERVAL).unwrap();
        assert_eq!(summary[0].tag, notices[1].tag);
    }
}
