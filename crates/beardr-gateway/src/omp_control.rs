//! Local OMP events use the management socket, never an HTTP or terminal input route.
use std::{
    env,
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Notify};

use crate::{
    omp_alert::{Alerts, Input, Notice},
    web::App,
    BoundPath, Config,
};

pub(super) const PREFIX: &str = "omp-alert ";
const MAX_JSON: usize = 350;

// Named herdr sessions can reuse both pane and terminal ids. Bind the report to
// the sender's daemon socket without putting its path in the control message.
fn session(socket: &Path) -> io::Result<String> {
    let (dev, ino) = BoundPath::inode(socket)?;
    let hash = Sha256::new()
        .chain_update(dev.to_be_bytes())
        .chain_update(ino.to_be_bytes())
        .finalize();
    Ok(hex::encode(&hash[..8]))
}

fn parse(line: &str) -> Option<Input> {
    if line.len() > MAX_JSON || line.contains(['\r', '\n']) {
        return None;
    }
    let input: Input = serde_json::from_str(line).ok()?;
    input.validate().then_some(input)
}

fn command(socket: &Path, pane: &str, data: &str) -> Result<String> {
    let line = data
        .strip_suffix('\n')
        .context("missing OMP event terminator")?;
    ensure!(
        parse(line).is_some_and(|input| input.pane == pane),
        "invalid OMP event"
    );
    Ok(format!("{PREFIX}{} {line}", session(socket)?))
}

pub(super) async fn cli(config: &Config) -> Result<()> {
    ensure!(env::args_os().len() == 2, "usage: beardr-gateway omp-alert");
    let socket = crate::absolute(
        env::var_os("HERDR_SOCKET_PATH").context("missing herdr session")?,
        "HERDR_SOCKET_PATH",
    )?;
    let pane = env::var("HERDR_PANE_ID").context("missing herdr pane")?;
    let mut data = String::new();
    io::stdin()
        .take((MAX_JSON + 2) as u64)
        .read_to_string(&mut data)?;
    let request = command(&socket, &pane, &data)?;
    ensure!(
        crate::ask(config, &request).await? == "ok",
        "OMP event refused"
    );
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(super) struct Service {
    alerts: Option<Mutex<Alerts>>,
    changed: Notify,
}

impl Service {
    pub fn load(dir: &Path) -> Arc<Self> {
        let alerts = Alerts::load(dir)
            .inspect_err(|_| eprintln!("OMP alerts disabled: cannot load private alert state"))
            .ok()
            .map(Mutex::new);
        Arc::new(Self {
            alerts,
            changed: Notify::new(),
        })
    }

    pub async fn receive(self: &Arc<Self>, app: &App, request: &str) -> &'static str {
        let Some((source, line)) = request.strip_suffix('\n').and_then(|s| s.split_once(' '))
        else {
            return "invalid";
        };
        let Some(input) = parse(line) else {
            return "invalid";
        };
        if session(&app.herdr.socket).as_deref().ok() != Some(source) {
            return "invalid";
        }
        match app.herdr.input_pane(&input.pane, &input.terminal).await {
            Ok(Some(info)) if info["pane_id"].as_str() == Some(&input.pane) => {}
            _ => return "invalid",
        }
        let service = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            let alerts = service.alerts.as_ref().ok_or(io::ErrorKind::InvalidData)?;
            alerts.blocking_lock().record(input, now())
        })
        .await;
        match result {
            Ok(Ok(notice)) => {
                self.changed.notify_one();
                if let Some(notice) = notice {
                    app.push.notifications.omp_alert(notice);
                }
                "ok"
            }
            _ => "unavailable",
        }
    }

    pub async fn flush(self: &Arc<Self>, app: &App) {
        let Some(alerts) = &self.alerts else {
            return;
        };
        loop {
            let deadline = alerts.lock().await.next_due();
            let Some(at) = deadline else {
                self.changed.notified().await;
                continue;
            };
            let delay = Duration::from_secs(at.saturating_sub(now()).min(1800));
            tokio::select! {
                _ = self.changed.notified() => continue,
                _ = tokio::time::sleep(delay) => {}
            }
            let service = self.clone();
            let due = tokio::task::spawn_blocking(move || {
                service.alerts.as_ref().unwrap().blocking_lock().due(now())
            })
            .await;
            match due {
                Ok(Ok(notices)) => publish_summaries(app, notices).await,
                _ => {
                    eprintln!("Could not persist OMP alert summaries");
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            }
        }
    }
}

async fn publish_summaries(app: &App, notices: Vec<Notice>) {
    if notices.is_empty() {
        return;
    }
    let panes = app.herdr.panes().await.unwrap_or_default();
    for mut notice in notices {
        // A closed or reused pane must not become the target of a delayed summary.
        if !panes
            .iter()
            .any(|p| p.pane_id == notice.pane && p.terminal_id == notice.terminal)
        {
            notice.pane.clear();
            notice.terminal.clear();
        }
        app.push.notifications.omp_alert(notice);
    }
}

#[cfg(test)]
mod tests;
