use super::*;
use crate::host::HerdrRejected;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Target {
    Pane {
        host_id: String,
        pane_id: String,
        terminal_id: String,
    },
    Tab {
        host_id: String,
        tab_id: String,
        terminal_ids: Vec<String>,
    },
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl Target {
    fn host(&self) -> &str {
        match self {
            Self::Pane { host_id, .. } | Self::Tab { host_id, .. } => host_id,
        }
    }

    fn valid(&self) -> bool {
        valid_id(self.host())
            && match self {
                Self::Pane {
                    pane_id,
                    terminal_id,
                    ..
                } => valid_id(pane_id) && valid_id(terminal_id),
                Self::Tab {
                    tab_id,
                    terminal_ids,
                    ..
                } => {
                    valid_id(tab_id)
                        && !terminal_ids.is_empty()
                        && terminal_ids.iter().all(|id| valid_id(id))
                        && terminal_ids.iter().collect::<BTreeSet<_>>().len() == terminal_ids.len()
                }
            }
    }

    fn terminals(&self) -> Vec<&str> {
        match self {
            Self::Pane { terminal_id, .. } => vec![terminal_id],
            Self::Tab { terminal_ids, .. } => terminal_ids.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Deserialize)]
struct Snapshot<'a> {
    #[serde(borrow)]
    panes: Vec<Pane<'a>>,
    #[serde(borrow)]
    tabs: Vec<Tab<'a>>,
    #[serde(borrow)]
    workspaces: Vec<Workspace<'a>>,
}

#[derive(Deserialize)]
struct Pane<'a> {
    pane_id: &'a str,
    terminal_id: &'a str,
    tab_id: &'a str,
}

#[derive(Deserialize, PartialEq)]
struct Tab<'a> {
    tab_id: &'a str,
    workspace_id: &'a str,
}

#[derive(Deserialize)]
struct Workspace<'a> {
    workspace_id: &'a str,
    #[serde(borrow)]
    worktree: Option<Worktree<'a>>,
}

#[derive(Deserialize)]
struct Worktree<'a> {
    repo_key: &'a str,
    is_linked_worktree: bool,
}

#[derive(Debug, PartialEq)]
enum Refusal {
    Missing,
    Changed,
    Group,
    Unavailable,
}

impl Refusal {
    fn response(self) -> Response {
        let (status, code) = match self {
            Self::Missing => (StatusCode::NOT_FOUND, "close_target_not_found"),
            Self::Changed => (StatusCode::CONFLICT, "close_target_changed"),
            Self::Group => (StatusCode::CONFLICT, "close_requires_herdr"),
            Self::Unavailable => (StatusCode::BAD_GATEWAY, "herdr_close_failed"),
        };
        error(status, code)
    }
}

impl Snapshot<'_> {
    fn verify(&self, target: &Target) -> Result<(&'static str, Value), Refusal> {
        let (tab_id, removes_tab, rpc) = match target {
            Target::Pane {
                pane_id,
                terminal_id,
                ..
            } => {
                let pane = self
                    .panes
                    .iter()
                    .find(|p| p.pane_id == pane_id)
                    .ok_or(Refusal::Missing)?;
                if pane.terminal_id != terminal_id {
                    return Err(Refusal::Changed);
                }
                let alone = !self
                    .panes
                    .iter()
                    .any(|p| p.tab_id == pane.tab_id && p.pane_id != pane_id);
                (
                    pane.tab_id,
                    alone,
                    ("pane.close", json!({"pane_id": pane.pane_id})),
                )
            }
            Target::Tab { tab_id, .. } => {
                let tab = self
                    .tabs
                    .iter()
                    .find(|t| t.tab_id == tab_id)
                    .ok_or(Refusal::Missing)?;
                let actual: BTreeSet<_> = self
                    .panes
                    .iter()
                    .filter(|p| p.tab_id == tab.tab_id)
                    .map(|p| p.terminal_id)
                    .collect();
                if actual != target.terminals().into_iter().collect() {
                    return Err(Refusal::Changed);
                }
                (
                    tab.tab_id,
                    true,
                    ("tab.close", json!({"tab_id": tab.tab_id})),
                )
            }
        };
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.tab_id == tab_id)
            .ok_or(Refusal::Unavailable)?;
        if removes_tab
            && !self
                .tabs
                .iter()
                .any(|other| other != tab && other.workspace_id == tab.workspace_id)
        {
            let workspace = self
                .workspaces
                .iter()
                .find(|ws| ws.workspace_id == tab.workspace_id)
                .ok_or(Refusal::Unavailable)?;
            // A last pane/tab can implicitly close a whole workspace group, even when
            // herdr is configured not to ask for confirmation. Never request that here.
            if let Some(parent) = workspace
                .worktree
                .as_ref()
                .filter(|worktree| !worktree.is_linked_worktree)
            {
                let siblings = self
                    .workspaces
                    .iter()
                    .filter(|other| other.workspace_id != workspace.workspace_id)
                    .filter_map(|other| other.worktree.as_ref())
                    .filter(|worktree| worktree.repo_key == parent.repo_key)
                    .collect::<Vec<_>>();
                // Multiple main checkouts mean herdr closes only the selected main workspace.
                if !siblings.is_empty()
                    && siblings.iter().all(|worktree| worktree.is_linked_worktree)
                {
                    return Err(Refusal::Group);
                }
            }
        }
        Ok(rpc)
    }
}

fn machine_error(err: MachineError) -> Response {
    let status = if err == MachineError::Unknown {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_GATEWAY
    };
    error(status, err.code())
}

fn rpc_error(err: anyhow::Error) -> Response {
    if let Some(machine) = err.downcast_ref::<MachineError>() {
        return machine_error(*machine);
    }
    match err
        .downcast_ref::<HerdrRejected>()
        .map(|reply| reply.code.as_str())
    {
        Some("pane_not_found" | "tab_not_found") => Refusal::Missing.response(),
        Some("confirmation_required") => Refusal::Group.response(),
        _ => Refusal::Unavailable.response(),
    }
}

pub(super) async fn handle(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
    uri: Uri,
    input: Result<TimedJson<Target>, Response>,
) -> Response {
    let target = match input {
        Ok(TimedJson(target)) => target,
        Err(response) if response.status() == StatusCode::REQUEST_TIMEOUT => return response,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid_close_target"),
    };
    if uri.query().is_some() || !target.valid() {
        return error(StatusCode::BAD_REQUEST, "invalid_close_target");
    }
    let host = target.host();
    let herdr = if host == "local" {
        app.herdr.clone()
    } else {
        match app.machines.route(host) {
            Ok(herdr) => herdr,
            Err(err) => return machine_error(err),
        }
    };
    // Serialize snapshot + close for all clients of this herdr connection.
    let _guard = herdr.tab_focus.lock().await;
    if let Err(failure) = app.check_access(&access) {
        return failure.response();
    }
    if *app.stop.borrow() {
        return Refusal::Unavailable.response();
    }
    let reply = match herdr.rpc("session.snapshot", json!({})).await {
        Ok(reply) => reply,
        Err(err) => return rpc_error(err),
    };
    let Ok(snapshot) = Snapshot::deserialize(&reply["snapshot"]) else {
        return Refusal::Unavailable.response();
    };
    let (method, params) = match snapshot.verify(&target) {
        Ok(rpc) => rpc,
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
        return Refusal::Unavailable.response();
    }
    if let Err(failure) = app.touch(&access) {
        return failure.response();
    }
    // Once sent, a timeout cannot tell us whether herdr acted. Do not retry.
    match herdr.rpc(method, params).await {
        Ok(_) => {
            app.machines
                .remove_closed_panes(host, &herdr, &target.terminals());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(err) => rpc_error(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_pane_or_tab_cannot_implicitly_close_worktree_siblings() {
        let mut reply = json!({
            "workspaces": [
                {"workspace_id": "main", "worktree": {"repo_key": "repo", "is_linked_worktree": false}},
                {"workspace_id": "linked", "worktree": {"repo_key": "repo", "is_linked_worktree": true}}
            ],
            "tabs": [{"workspace_id": "main", "tab_id": "tab"}],
            "panes": [{"pane_id": "pane", "terminal_id": "terminal", "tab_id": "tab"}]
        });
        let targets = [
            json!({"kind": "pane", "hostId": "local", "paneId": "pane", "terminalId": "terminal"}),
            json!({"kind": "tab", "hostId": "local", "tabId": "tab", "terminalIds": ["terminal"]}),
        ]
        .map(|target| serde_json::from_value::<Target>(target).unwrap());
        for target in &targets {
            assert_eq!(
                Snapshot::deserialize(&reply).unwrap().verify(target),
                Err(Refusal::Group)
            );
        }
        reply["workspaces"][1]["worktree"]["is_linked_worktree"] = json!(false);
        for target in &targets {
            assert!(Snapshot::deserialize(&reply)
                .unwrap()
                .verify(target)
                .is_ok());
        }
    }
}
