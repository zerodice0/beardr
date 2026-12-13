//! `POST /api/herdr/command` and `GET /api/herdr/keys`.
//!
//! Commands run through herdr's control API, never by typing keys into a pane. Every request
//! names the pane it is relative to; the pane, its terminal and its workspace are checked
//! against a fresh snapshot of the target host before anything is sent.

use super::close::{machine_error, valid_id};
use super::*;
use crate::host::HerdrRejected;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Request {
    command: String,
    host_id: String,
    pane_id: String,
    terminal_id: String,
    workspace_id: String,
    direction: Option<String>,
    delta: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    NewTab,
    Split(&'static str),
    TabStep(i8),
    Neighbor(&'static str),
}

impl Action {
    fn mutates(self) -> bool {
        matches!(self, Self::NewTab | Self::Split(_))
    }
}

impl Request {
    fn action(&self) -> Option<Action> {
        let direction = self.direction.as_deref();
        let pick = |allowed: &[&'static str]| {
            allowed
                .iter()
                .copied()
                .find(|candidate| Some(*candidate) == direction)
        };
        match (self.command.as_str(), direction, self.delta) {
            ("new-tab", None, None) => Some(Action::NewTab),
            ("split", Some(_), None) => pick(&["right", "down"]).map(Action::Split),
            ("tab-step", None, Some(delta @ (-1 | 1))) => Some(Action::TabStep(delta as i8)),
            ("pane-neighbor", Some(_), None) => {
                pick(&["left", "right", "up", "down"]).map(Action::Neighbor)
            }
            _ => None,
        }
    }

    fn valid(&self) -> bool {
        [
            &self.host_id,
            &self.pane_id,
            &self.terminal_id,
            &self.workspace_id,
        ]
        .into_iter()
        .all(|id| valid_id(id))
    }
}

#[derive(Deserialize)]
struct Snapshot<'a> {
    #[serde(borrow)]
    panes: Vec<Pane<'a>>,
}

#[derive(Deserialize)]
struct Pane<'a> {
    pane_id: &'a str,
    terminal_id: &'a str,
    tab_id: &'a str,
    workspace_id: &'a str,
}

#[derive(Debug, PartialEq)]
enum Refusal {
    Missing,
    Changed,
    SnapshotUnavailable,
    /// herdr does not know the RPC, so it ran nothing.
    Unsupported,
    /// The request may or may not have reached herdr.
    OutcomeUnknown,
}

impl Refusal {
    fn response(self) -> Response {
        let (status, code) = match self {
            Self::Missing => (StatusCode::NOT_FOUND, "command_target_not_found"),
            Self::Changed => (StatusCode::CONFLICT, "command_target_changed"),
            Self::SnapshotUnavailable => (StatusCode::BAD_GATEWAY, "command_snapshot_failed"),
            Self::Unsupported => (StatusCode::BAD_GATEWAY, "herdr_command_unsupported"),
            Self::OutcomeUnknown => (StatusCode::BAD_GATEWAY, "herdr_command_failed"),
        };
        error(status, code)
    }
}

impl Snapshot<'_> {
    fn pane(&self, pane_id: &str) -> Option<&Pane<'_>> {
        self.panes.iter().find(|pane| pane.pane_id == pane_id)
    }

    /// The pane the client is looking at, still the same terminal in the same workspace.
    fn verify(&self, request: &Request) -> Result<&Pane<'_>, Refusal> {
        let pane = self.pane(&request.pane_id).ok_or(Refusal::Missing)?;
        if pane.terminal_id != request.terminal_id || pane.workspace_id != request.workspace_id {
            return Err(Refusal::Changed);
        }
        Ok(pane)
    }
}

/// The pane a command ended up on, or the reason there was nowhere to go.
type Outcome = Result<Reached, &'static str>;

struct Reached {
    pane_id: String,
    terminal_id: String,
    tab_id: String,
    workspace_id: String,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().filter(|id| valid_id(id)).map(str::to_owned)
}

fn reached(pane: &Value, root: &Value) -> Option<Reached> {
    Some(Reached {
        pane_id: text(&root["pane_id"])?,
        terminal_id: text(&root["terminal_id"])?,
        tab_id: text(&pane["tab_id"])?,
        workspace_id: text(&pane["workspace_id"])?,
    })
}

fn rejected(err: &anyhow::Error, codes: &[&str]) -> bool {
    err.downcast_ref::<HerdrRejected>()
        .is_some_and(|reply| codes.contains(&reply.code.as_str()))
}

/// An RPC refused because its target is gone, or because herdr does not know the method, is a
/// definite answer that nothing ran; anything else leaves the effect unknown once the request
/// was written.
fn failure(err: &anyhow::Error, on_missing: Refusal) -> Refusal {
    if err
        .downcast_ref::<HerdrRejected>()
        .is_some_and(|reply| reply.unknown_method)
    {
        Refusal::Unsupported
    } else if rejected(
        err,
        &["pane_not_found", "tab_not_found", "workspace_not_found"],
    ) {
        on_missing
    } else {
        Refusal::OutcomeUnknown
    }
}

/// The next tab's focused pane worked out from the snapshot alone, or `None` whenever the
/// snapshot does not carry a complete, consistent picture. Older herdr versions omit
/// `tabs` or `layouts`; the caller then asks herdr with `tab.list` and `pane.layout`.
fn step_in_snapshot(
    raw: &Value,
    snapshot: &Snapshot<'_>,
    pane: &Pane<'_>,
    delta: i8,
) -> Option<Outcome> {
    let tabs: Vec<&str> = raw["tabs"]
        .as_array()?
        .iter()
        .filter(|tab| tab["workspace_id"].as_str() == Some(pane.workspace_id))
        .map(|tab| tab["tab_id"].as_str())
        .collect::<Option<_>>()?;
    let layouts = raw["layouts"].as_array()?;
    let current = tabs.iter().position(|tab| *tab == pane.tab_id)?;
    if tabs.len() == 1 {
        return Some(Err("single_tab"));
    }
    let next = tabs[(current as i64 + i64::from(delta)).rem_euclid(tabs.len() as i64) as usize];
    let layout = layouts
        .iter()
        .find(|layout| layout["tab_id"].as_str() == Some(next))?;
    if layout["workspace_id"].as_str() != Some(pane.workspace_id) {
        return None;
    }
    let focused = layout["focused_pane_id"].as_str()?;
    let target = snapshot
        .pane(focused)
        .filter(|target| target.tab_id == next && target.workspace_id == pane.workspace_id)?;
    Some(Ok(Reached::of(target)))
}

async fn run(
    herdr: &Herdr,
    raw: &Value,
    snapshot: &Snapshot<'_>,
    pane: &Pane<'_>,
    action: Action,
) -> Result<Outcome, Refusal> {
    match action {
        Action::NewTab => {
            let reply = herdr
                .rpc(
                    "tab.create",
                    json!({"workspace_id": pane.workspace_id, "focus": false}),
                )
                .await
                .map_err(|err| failure(&err, Refusal::Missing))?;
            let tab = &reply["tab"];
            let root = &reply["root_pane"];
            // The tab and workspace are reported on `tab`, the pane and terminal on its root pane.
            Ok(Ok(reached(tab, root).ok_or(Refusal::OutcomeUnknown)?))
        }
        Action::Split(direction) => {
            // `target_pane_id` selects the pane to split; a `pane_id` here would be ignored
            // and herdr would split whichever pane has focus.
            let reply = herdr
                .rpc(
                    "pane.split",
                    json!({"target_pane_id": pane.pane_id, "direction": direction, "focus": false}),
                )
                .await
                .map_err(|err| failure(&err, Refusal::Missing))?;
            let created = &reply["pane"];
            Ok(Ok(reached(created, created).ok_or(Refusal::OutcomeUnknown)?))
        }
        Action::Neighbor(direction) => {
            let reply = herdr
                .rpc(
                    "pane.neighbor",
                    json!({"pane_id": pane.pane_id, "direction": direction}),
                )
                .await
                .map_err(|err| failure(&err, Refusal::Missing))?;
            let Some(neighbor) = reply["neighbor"]["neighbor_pane_id"].as_str() else {
                return Ok(Err("no_neighbor"));
            };
            let target = snapshot.pane(neighbor).ok_or(Refusal::Changed)?;
            Ok(Ok(Reached::of(target)))
        }
        Action::TabStep(delta) => {
            if let Some(outcome) = step_in_snapshot(raw, snapshot, pane, delta) {
                return Ok(outcome);
            }
            let reply = herdr
                .rpc("tab.list", json!({"workspace_id": pane.workspace_id}))
                .await
                .map_err(|err| failure(&err, Refusal::Changed))?;
            // The array order is the order tabs are shown in; `number` is not updated by moves.
            let tabs: Vec<&str> = reply["tabs"]
                .as_array()
                .ok_or(Refusal::OutcomeUnknown)?
                .iter()
                .filter(|tab| tab["workspace_id"].as_str() == Some(pane.workspace_id))
                .filter_map(|tab| tab["tab_id"].as_str())
                .collect();
            let current = tabs
                .iter()
                .position(|tab| *tab == pane.tab_id)
                .ok_or(Refusal::Changed)?;
            if tabs.len() == 1 {
                return Ok(Err("single_tab"));
            }
            let next =
                tabs[(current as i64 + i64::from(delta)).rem_euclid(tabs.len() as i64) as usize];
            let member = snapshot
                .panes
                .iter()
                .find(|candidate| candidate.tab_id == next)
                .ok_or(Refusal::Changed)?;
            // The tab's own focused pane, without moving herdr's global focus.
            let layout = herdr
                .rpc("pane.layout", json!({"pane_id": member.pane_id}))
                .await
                .map_err(|err| failure(&err, Refusal::Changed))?;
            let focused = layout["layout"]["focused_pane_id"]
                .as_str()
                .ok_or(Refusal::OutcomeUnknown)?;
            let target = snapshot
                .pane(focused)
                .filter(|target| target.tab_id == next)
                .ok_or(Refusal::Changed)?;
            Ok(Ok(Reached::of(target)))
        }
    }
}

impl Reached {
    fn of(pane: &Pane<'_>) -> Self {
        Self {
            pane_id: pane.pane_id.to_owned(),
            terminal_id: pane.terminal_id.to_owned(),
            tab_id: pane.tab_id.to_owned(),
            workspace_id: pane.workspace_id.to_owned(),
        }
    }
}

pub(super) async fn handle(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
    uri: Uri,
    input: Result<TimedJson<Request>, Response>,
) -> Response {
    let request = match input {
        Ok(TimedJson(request)) => request,
        Err(response) if response.status() == StatusCode::REQUEST_TIMEOUT => return response,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid_command"),
    };
    let action = request.action().filter(|_| request.valid());
    let Some(action) = action.filter(|_| uri.query().is_none()) else {
        return error(StatusCode::BAD_REQUEST, "invalid_command");
    };
    let host = request.host_id.as_str();
    let herdr = if host == "local" {
        app.herdr.clone()
    } else {
        match app.machines.route(host) {
            Ok(herdr) => herdr,
            Err(err) => return machine_error(err),
        }
    };
    // One command per herdr connection at a time: snapshot, check and RPC stay together.
    // Keep the lock through the remote refresh so it cannot restore a concurrently closed pane.
    let _guard = herdr.tab_focus.lock().await;
    if let Err(failure) = app.touch(&access) {
        return failure.response();
    }
    if *app.stop.borrow() {
        return Refusal::SnapshotUnavailable.response();
    }
    let reply = match herdr.rpc("session.snapshot", json!({})).await {
        Ok(reply) => reply,
        Err(_) => return Refusal::SnapshotUnavailable.response(),
    };
    let Ok(snapshot) = Snapshot::deserialize(&reply["snapshot"]) else {
        return Refusal::SnapshotUnavailable.response();
    };
    let pane = match snapshot.verify(&request) {
        Ok(pane) => pane,
        Err(reason) => return reason.response(),
    };
    if host != "local" {
        match app.machines.route(host) {
            Ok(current) if current.socket == herdr.socket => (),
            Ok(_) => return Refusal::Changed.response(),
            Err(err) => return machine_error(err),
        }
    }
    if *app.stop.borrow() {
        return Refusal::SnapshotUnavailable.response();
    }
    if let Err(failure) = app.check_access(&access) {
        return failure.response();
    }
    // Once a request is written, a timeout cannot tell whether herdr acted. Never retry.
    let outcome = match run(&herdr, &reply["snapshot"], &snapshot, pane, action).await {
        Ok(outcome) => outcome,
        Err(reason) => return reason.response(),
    };
    match outcome {
        Ok(reached) => {
            if action.mutates() {
                // Remote pane lists are cached; show the new pane without waiting for the poll.
                app.machines.refresh_panes(host, &herdr).await;
            }
            Json(json!({"pane": {
                "paneId": reached.pane_id,
                "terminalId": reached.terminal_id,
                "tabId": reached.tab_id,
                "workspaceId": reached.workspace_id,
            }}))
            .into_response()
        }
        Err(reason) => Json(json!({"pane": null, "reason": reason})).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Keys {
    host_id: String,
}

/// Key bindings of the herdr that runs where this gateway runs. A machine reached through a
/// saved SSH profile is not read, so its answer is `unavailable` rather than a guess.
pub(super) async fn keys(
    State(app): State<Shared>,
    _: GatewayAccess,
    query: Result<Query<Keys>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return error(StatusCode::BAD_REQUEST, "invalid_herdr_keys_request");
    };
    if query.host_id != "local" {
        return match app.machines.route(&query.host_id) {
            Err(MachineError::Unknown) => error(StatusCode::NOT_FOUND, "unknown_host"),
            _ => Json(crate::herdr_keys::unavailable()).into_response(),
        };
    }
    let location = app.herdr_config.clone();
    match tokio::task::spawn_blocking(move || crate::herdr_keys::load(&location)).await {
        Ok(keys) => Json(keys).into_response(),
        Err(_) => Json(crate::herdr_keys::unavailable()).into_response(),
    }
}
