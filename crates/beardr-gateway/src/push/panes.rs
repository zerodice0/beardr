use std::{collections::HashMap, time::Duration};

use anyhow::{ensure, Result};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{sleep, timeout, Instant},
};

use crate::host::{connect_herdr_socket, Herdr, Pane};

use super::{Notifications, PaneKey, State, TerminalKey};

struct PaneState {
    terminal: String,
    title: String,
    status: State,
}

impl PaneState {
    fn transition(
        &mut self,
        notifications: &Notifications,
        machine: &str,
        pane: &str,
        status: State,
    ) {
        if self.status != status {
            self.status = status;
            notifications.transition(
                PaneKey {
                    machine: machine.into(),
                    pane: pane.into(),
                },
                TerminalKey {
                    machine: machine.into(),
                    terminal: self.terminal.clone(),
                },
                self.title.clone(),
                status,
                Instant::now(),
            );
        }
    }
}

#[derive(Default)]
pub struct RemoteStatuses(HashMap<String, PaneState>);

impl RemoteStatuses {
    pub fn update(&mut self, notifications: &Notifications, machine: &str, panes: &[Value]) {
        let mut current = HashMap::new();
        for pane in panes {
            let (Some(id), Some(terminal), Some(title)) = (
                pane["paneId"].as_str(),
                pane["terminalId"].as_str(),
                pane["label"].as_str(),
            ) else {
                continue;
            };
            let status = State::parse(pane["agentStatus"].as_str());
            let state = match self.0.remove(id) {
                Some(mut prior) if prior.terminal == terminal => {
                    prior.title = title.into();
                    prior.transition(notifications, machine, id, status);
                    prior
                }
                old => {
                    if old.is_some() {
                        notifications.clear_blocked(machine, Some(id));
                    }
                    PaneState {
                        terminal: terminal.into(),
                        title: title.into(),
                        status,
                    }
                }
            };
            current.insert(id.into(), state);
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

async fn subscribe(
    herdr: &Herdr,
    panes: &HashMap<String, PaneState>,
) -> Result<BufReader<UnixStream>> {
    let mut subscriptions: Vec<_> = panes
        .keys()
        .map(|id| json!({"type":"pane.agent_status_changed", "pane_id":id}))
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
    let mut panes = HashMap::new();
    loop {
        // On an expected topology change, keep status for panes that did not
        // move. On socket loss, discard stale state and start with a fresh list.
        if watch_generation(herdr, notifications, &mut panes)
            .await
            .is_err()
        {
            panes.clear();
            notifications.clear_blocked(LOCAL, None);
            sleep(RECONNECT).await;
        }
    }
}

async fn watch_generation(
    herdr: &Herdr,
    notifications: &Notifications,
    panes: &mut HashMap<String, PaneState>,
) -> Result<()> {
    let list = herdr.panes().await?;
    let mut fresh = HashMap::new();
    for pane in list {
        let title = pane.notification_title();
        let status = State::parse(pane.status());
        let old = panes.remove(&pane.pane_id);
        if old
            .as_ref()
            .is_some_and(|old| old.terminal != pane.terminal_id)
        {
            notifications.clear_blocked(LOCAL, Some(&pane.pane_id));
        }
        // A list is a baseline, not an event: never announce a state because the
        // gateway started, just reconnected, or discovered an already busy pane.
        if status != State::Blocked && old.as_ref().is_some_and(|old| old.status == State::Blocked)
        {
            notifications.clear_blocked(LOCAL, Some(&pane.pane_id));
        }
        fresh.insert(
            pane.pane_id,
            PaneState {
                terminal: pane.terminal_id,
                title,
                status,
            },
        );
    }
    for id in panes.keys() {
        notifications.clear_blocked(LOCAL, Some(id));
    }
    *panes = fresh;
    let mut stream = subscribe(herdr, panes).await?;
    // A creation can fall between the first list and subscription acceptance.
    // Only reconcile membership here; snapshot and stream have no shared order.
    let latest = herdr.panes().await?;
    if latest.len() != panes.len()
        || latest.iter().any(|pane| {
            panes
                .get(&pane.pane_id)
                .is_none_or(|known| known.terminal != pane.terminal_id)
        })
    {
        return Ok(());
    }
    let mut line = Vec::new();
    loop {
        let event = read_event(&mut stream, &mut line).await?;
        let data = &event["data"];
        match event["event"].as_str() {
            Some("pane.agent_status_changed") => {
                if let Some(id) = data["pane_id"].as_str() {
                    if let Some(pane) = panes.get_mut(id) {
                        pane.transition(
                            notifications,
                            LOCAL,
                            id,
                            State::parse(data["agent_status"].as_str()),
                        );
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
                        existing.title = pane.notification_title();
                    }
                }
            }
            Some("pane_closed" | "pane_moved" | "pane_exited") => {
                let moved = event["event"] == "pane_moved";
                if let Some(id) = data[if moved { "previous_pane_id" } else { "pane_id" }].as_str()
                {
                    notifications.clear_blocked(LOCAL, Some(id));
                }
                if event["event"] != "pane_exited" {
                    return Ok(());
                }
            }
            _ => {}
        }
    }
}
