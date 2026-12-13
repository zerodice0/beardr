use std::{collections::HashMap, time::Duration};

use anyhow::{ensure, Result};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{sleep, timeout, Instant},
};

use crate::host::{connect_herdr_socket, Herdr, Pane, PaneActivity};

use super::{Notifications, PaneKey, State, TerminalKey};

struct PaneState {
    terminal: String,
    title: String,
    status: State,
    is_pi: bool,
    active_team_token: bool,
    team_pending: bool,
}

impl PaneState {
    fn new(pane: &Pane) -> Self {
        let activity = pane.activity();
        let status = State::parse(activity.effective());
        Self {
            terminal: pane.terminal_id.clone(),
            title: pane.notification_title(),
            status,
            is_pi: activity.is_pi,
            active_team_token: activity.active_team_token,
            team_pending: matches!(status, State::Working | State::Blocked)
                && activity.has_active_team(),
        }
    }

    fn update(&mut self, notifications: &Notifications, machine: &str, pane: &Pane) {
        self.title = pane.notification_title();
        self.transition(notifications, machine, &pane.pane_id, pane.activity());
    }

    fn transition(
        &mut self,
        notifications: &Notifications,
        machine: &str,
        pane: &str,
        activity: PaneActivity<'_>,
    ) {
        let was_team_pending = self.team_pending;
        self.is_pi = activity.is_pi;
        self.active_team_token = activity.active_team_token;
        let effective = activity.effective();
        let status = State::parse(effective);
        // Keep the team's completion pending through a question or a token-first finish.
        self.team_pending = matches!(status, State::Working | State::Blocked)
            && (was_team_pending || activity.has_active_team());
        if self.status != status {
            let previous = self.status;
            self.status = status;
            // Only a pending team counts as completion on idle.
            // Ordinary idle panes still need herdr's explicit done state.
            let notification = if was_team_pending && effective == Some("idle") {
                State::Done
            } else {
                status
            };
            let key = PaneKey {
                machine: machine.into(),
                pane: pane.into(),
            };
            // A focused agent can finish directly in idle. Only close an actual
            // live turn; don't create a new Web Push or legacy alert on idle.
            if previous == State::Working && effective == Some("idle") && !was_team_pending {
                let mut observation = notifications.0.lock().unwrap();
                if observation.live.working(&key) {
                    observation.live.cancel(|event| event.pane == key);
                    observation.live.track(
                        &key,
                        &TerminalKey {
                            machine: machine.into(),
                            terminal: self.terminal.clone(),
                        },
                        &self.title,
                        State::Done,
                        Instant::now(),
                    );
                }
            }
            notifications.transition(
                key,
                TerminalKey {
                    machine: machine.into(),
                    terminal: self.terminal.clone(),
                },
                self.title.clone(),
                notification,
                Instant::now(),
            );
        }
    }
}

#[derive(Default)]
pub struct RemoteStatuses(HashMap<String, PaneState>);

impl RemoteStatuses {
    pub fn update(&mut self, notifications: &Notifications, machine: &str, panes: &[Pane]) {
        let mut current = HashMap::new();
        for pane in panes {
            let id = &pane.pane_id;
            let state = match self.0.remove(id) {
                Some(mut prior) if prior.terminal == pane.terminal_id => {
                    prior.update(notifications, machine, pane);
                    prior
                }
                old => {
                    if old.is_some() {
                        notifications.clear_blocked(machine, Some(id));
                    }
                    PaneState::new(pane)
                }
            };
            current.insert(id.clone(), state);
        }
        for id in self.0.keys() {
            notifications.clear_blocked(machine, Some(id));
        }
        self.0 = current;
    }
}

const LOCAL: &str = "local";
const RECONNECT: Duration = Duration::from_secs(1);
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_LINE: u64 = 4 * 1024 * 1024;

async fn read_event(stream: &mut BufReader<UnixStream>, line: &mut Vec<u8>) -> Result<Value> {
    line.clear();
    (&mut *stream)
        .take(MAX_LINE)
        .read_until(b'\n', line)
        .await?;
    ensure!(
        line.last() == Some(&b'\n'),
        "incomplete event stream message"
    );
    let value: Value = serde_json::from_slice(line)?;
    ensure!(
        value.get("error").is_none(),
        "herdr ended the event subscription"
    );
    Ok(value)
}

async fn subscribe(herdr: &Herdr, panes: &[Pane]) -> Result<BufReader<UnixStream>> {
    let mut subscriptions: Vec<_> = panes
        .iter()
        .map(|pane| json!({"type":"pane.agent_status_changed", "pane_id":pane.pane_id}))
        .collect();
    subscriptions.extend([
        json!({"type":"pane.created"}),
        json!({"type":"pane.closed"}),
        json!({"type":"pane.moved"}),
        json!({"type":"pane.updated"}),
        json!({"type":"pane.exited"}),
    ]);
    let mut bytes = serde_json::to_vec(&json!({
        "id":"beardr-push", "method":"events.subscribe", "params":{"subscriptions":subscriptions}
    }))?;
    bytes.push(b'\n');
    timeout(OPEN_TIMEOUT, async {
        let mut socket = connect_herdr_socket(&herdr.socket).await?;
        socket.write_all(&bytes).await?;
        let mut stream = BufReader::new(socket);
        let reply = read_event(&mut stream, &mut Vec::new()).await?;
        ensure!(
            reply["id"] == "beardr-push" && reply["result"]["type"] == "subscription_started",
            "unexpected event subscription acknowledgement"
        );
        Ok(stream)
    })
    .await?
}

pub async fn watch_local(herdr: &Herdr, notifications: &Notifications) {
    notifications.set_local_socket(&herdr.socket);
    let mut last_known = HashMap::new();
    let mut recovering = false;
    loop {
        if watch_generation(herdr, notifications, &mut last_known, &mut recovering)
            .await
            .is_err()
        {
            recovering = true;
            sleep(RECONNECT).await;
        }
    }
}

fn reconcile_local(
    notifications: &Notifications,
    last_known: &mut HashMap<String, PaneState>,
    list: Vec<Pane>,
    recovering: bool,
) {
    let mut fresh = HashMap::new();
    for pane in list {
        let prior = last_known.remove(&pane.pane_id);
        let state = match prior {
            Some(mut prior)
                if (recovering || prior.team_pending) && prior.terminal == pane.terminal_id =>
            {
                // Keep the team's pending completion across subscription rebuilds.
                prior.update(notifications, LOCAL, &pane);
                prior
            }
            old => {
                let state = PaneState::new(&pane);
                if old.is_some_and(|old| {
                    old.terminal != state.terminal
                        || (old.status == State::Blocked && state.status != State::Blocked)
                }) {
                    notifications.clear_blocked(LOCAL, Some(&pane.pane_id));
                }
                state
            }
        };
        fresh.insert(pane.pane_id, state);
    }
    for id in last_known.keys() {
        notifications.clear_blocked(LOCAL, Some(id));
    }
    *last_known = fresh;
}

async fn watch_generation(
    herdr: &Herdr,
    notifications: &Notifications,
    panes: &mut HashMap<String, PaneState>,
    recovering: &mut bool,
) -> Result<()> {
    let list = herdr.panes().await?;
    let mut stream = subscribe(herdr, &list).await?;
    // A creation can fall between the first list and subscription acceptance.
    // Keep the previous baseline until the new subscription covers this list.
    let latest = herdr.panes().await?;
    let subscriptions: HashMap<_, _> = list
        .iter()
        .map(|pane| (pane.pane_id.as_str(), pane.terminal_id.as_str()))
        .collect();
    if latest.len() != subscriptions.len()
        || latest.iter().any(|pane| {
            subscriptions.get(pane.pane_id.as_str()).copied() != Some(pane.terminal_id.as_str())
        })
    {
        return Ok(());
    }
    // Use the post-subscription snapshot to catch net changes during an outage.
    // Otherwise keep the pre-subscription baseline so buffered events stay new.
    let baseline = if *recovering { latest } else { list };
    reconcile_local(notifications, panes, baseline, *recovering);
    *recovering = false;
    let mut line = Vec::new();
    loop {
        let event = read_event(&mut stream, &mut line).await?;
        let data = &event["data"];
        match event["event"].as_str() {
            Some("pane.agent_status_changed") => {
                if let Some(id) = data["pane_id"].as_str() {
                    if let Some(pane) = panes.get_mut(id) {
                        let activity = PaneActivity {
                            status: data["agent_status"].as_str(),
                            is_pi: data
                                .get("agent")
                                .map_or(pane.is_pi, |agent| agent.as_str() == Some("pi")),
                            active_team_token: pane.active_team_token,
                        };
                        pane.transition(notifications, LOCAL, id, activity);
                    }
                }
            }
            Some("pane_created") => {
                if data["pane"]["pane_id"]
                    .as_str()
                    .is_some_and(|id| !panes.contains_key(id))
                {
                    return Ok(());
                }
            }
            Some("pane_updated") => {
                if let Ok(pane) = serde_json::from_value::<Pane>(data["pane"].clone()) {
                    if let Some(existing) = panes.get_mut(&pane.pane_id) {
                        if existing.terminal == pane.terminal_id {
                            let activity = pane.activity();
                            if activity.has_active_team()
                                || (existing.is_pi && existing.active_team_token)
                                || existing.team_pending
                            {
                                existing.update(notifications, LOCAL, &pane);
                            } else {
                                // Ordinary panes keep using their status-change subscription.
                                existing.title = pane.notification_title();
                                existing.is_pi = activity.is_pi;
                                existing.active_team_token = activity.active_team_token;
                            }
                        }
                    }
                }
            }
            Some("pane_closed" | "pane_moved" | "pane_exited") => {
                let moved = event["event"] == "pane_moved";
                if let Some(id) = data[if moved { "previous_pane_id" } else { "pane_id" }].as_str()
                {
                    notifications.clear_blocked(LOCAL, Some(id));
                    if moved {
                        let destination = data["pane"]["pane_id"]
                            .as_str()
                            .zip(data["pane"]["terminal_id"].as_str());
                        if let Some((new_id, terminal)) = destination {
                            if new_id != id
                                && panes.get(id).is_some_and(|pane| {
                                    pane.team_pending && pane.terminal == terminal
                                })
                            {
                                let prior = panes.remove(id).unwrap();
                                panes.insert(new_id.into(), prior);
                            }
                        }
                    }
                }
                if event["event"] != "pane_exited" {
                    return Ok(());
                }
            }
            _ => {}
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::AsyncBufReadExt;

    // A full herdr listen queue must delay the subscription, not fail it.
    #[tokio::test]
    async fn subscribe_waits_for_a_full_listen_queue_and_sends_one_request() {
        use crate::host::full_queue_fixture::full_backlog_socket;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("herdr.sock");
        let (listener, queued) = full_backlog_socket(&path);
        let listener = tokio::net::UnixListener::from_std(listener).unwrap();
        let herdr = Herdr {
            socket: path,
            binary: "herdr".into(),
            label: "test".into(),
            remote: None,
            tab_focus: Arc::new(tokio::sync::Mutex::new(())),
        };
        let call = subscribe(&herdr, &[]);
        tokio::pin!(call);
        assert!(futures_util::poll!(&mut call).is_pending());
        let serve = async {
            for _ in &queued {
                listener.accept().await.unwrap();
            }
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["method"], "events.subscribe");
            stream
                .get_mut()
                .write_all(
                    b"{\"id\":\"beardr-push\",\"result\":{\"type\":\"subscription_started\"}}\n",
                )
                .await
                .unwrap();
            line.clear();
            assert_eq!(stream.read_line(&mut line).await.unwrap(), 0);
        };
        let client = async {
            drop(call.await.unwrap());
        };
        timeout(Duration::from_secs(5), async {
            tokio::join!(client, serve)
        })
        .await
        .unwrap();
    }
}
