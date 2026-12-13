//! `POST /api/approval`: answers an approval request that the pi extension raised.
//!
//! The gateway does not decide whether a request is valid. The extension that raised it does:
//! it accepts a decision only while the request is the one it is waiting on, and only once.
//! This handler adds the gateway's own conditions: the caller is an authenticated device, the
//! pane is a local pane that still exists, and no other device holds the input lease of its
//! terminal. No key is ever sent to the pane and the input lease is never taken.

use super::close::{machine_error, valid_id};
use super::*;
use crate::{
    approval::{self, Decision, Outcome},
    terminal::InputHolder,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Request {
    host_id: String,
    pane_id: String,
    request_id: String,
    decision: String,
}

/// The lease check, kept apart so every holder state has one answer.
fn may_decide(holder: &InputHolder, access: &Access) -> bool {
    match holder {
        InputHolder::Free => true,
        InputHolder::By(owner) => owner == access,
        InputHolder::Unknown => false,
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
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid_approval"),
    };
    let decision = Decision::parse(&request.decision);
    let (Some(decision), true) = (
        decision,
        uri.query().is_none()
            && valid_id(&request.host_id)
            && valid_id(&request.pane_id)
            && approval::valid_request_id(&request.request_id),
    ) else {
        return error(StatusCode::BAD_REQUEST, "invalid_approval");
    };
    // The extension serves a Unix socket on the gateway's own machine only.
    if request.host_id != "local" {
        match app.machines.route(&request.host_id) {
            Ok(_) => return error(StatusCode::CONFLICT, "approval_host_unsupported"),
            Err(err) => return machine_error(err),
        }
    }
    if let Err(failure) = app.touch(&access) {
        return failure.response();
    }
    let Some(directory) = approval::directory() else {
        return error(StatusCode::CONFLICT, "approval_unavailable");
    };
    let herdr = app.herdr.clone();
    let pane = match herdr.panes().await {
        Ok(panes) => panes
            .into_iter()
            .find(|pane| pane.pane_id == request.pane_id),
        Err(_) => return error(StatusCode::BAD_GATEWAY, "approval_pane_unreadable"),
    };
    let Some(pane) = pane else {
        return error(StatusCode::NOT_FOUND, "approval_pane_not_found");
    };
    let holder = app
        .terminals
        .input_holder(("local", &herdr), &pane.terminal_id)
        .await;
    if !may_decide(&holder, &access) {
        return error(StatusCode::CONFLICT, "approval_input_held");
    }
    if *app.stop.borrow() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "approval_unavailable");
    }
    if let Err(failure) = app.check_access(&access) {
        return failure.response();
    }
    let socket = approval::socket_path(&directory, &herdr.socket, &pane.pane_id);
    // A decision is delivered once. The extension replies `stale` for anything it no longer
    // waits on, so a retry after an unclear outcome cannot approve a different request.
    match approval::decide(&socket, &request.request_id, decision).await {
        Outcome::Applied => Json(json!({"decision": request.decision})).into_response(),
        Outcome::Stale => error(StatusCode::CONFLICT, "approval_stale"),
        Outcome::Unavailable => error(StatusCode::CONFLICT, "approval_unavailable"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_holder_or_a_free_lease_may_decide() {
        let device = Access::Device("a".into());
        let other = Access::AppDevice("a".into());
        assert!(may_decide(&InputHolder::Free, &device));
        assert!(may_decide(&InputHolder::By(device.clone()), &device));
        assert!(!may_decide(&InputHolder::By(other), &device));
        assert!(!may_decide(&InputHolder::Unknown, &device));
    }
}
