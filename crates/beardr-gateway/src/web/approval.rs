//! `POST /api/approval/preview` and `POST /api/approval`: show and answer an approval request
//! that the pi extension raised.
//!
//! The gateway does not decide whether a request is valid. The extension that raised it does:
//! it accepts a decision only while the request is the one it is waiting on, and only once.
//! This handler adds the gateway's own conditions: the caller is an authenticated device, the
//! pane is a local pane that still exists, and no other device holds the input lease of its
//! terminal. No key is ever sent to the pane and the input lease is never taken.
//!
//! A decision names the request's review token, which `preview` returns together with the
//! complete content of the request. Content the extension cannot show whole gets no token.

use super::close::{machine_error, valid_id};
use super::*;
use crate::{
    approval::{self, Decision, Outcome, Review},
    terminal::InputHolder,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Request {
    host_id: String,
    pane_id: String,
    request_id: String,
    review_token: String,
    decision: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PreviewRequest {
    host_id: String,
    pane_id: String,
    request_id: String,
}

/// The lease check, kept apart so every holder state has one answer.
fn may_decide(holder: &InputHolder, access: &Access) -> bool {
    match holder {
        InputHolder::Free => true,
        InputHolder::By(owner) => owner == access,
        InputHolder::Unknown => false,
    }
}

/// What both handlers check before they talk to the extension: the host is this machine, the
/// caller may still act, the pane exists and no other device holds its input lease. Returns
/// the pane's approval socket. `well_formed` is the caller's own format check of the body.
async fn target(
    app: &Shared,
    access: &Access,
    uri: &Uri,
    ids: (&str, &str, &str),
    well_formed: bool,
) -> Result<std::path::PathBuf, Response> {
    let (host_id, pane_id, request_id) = ids;
    if !(well_formed
        && uri.query().is_none()
        && valid_id(host_id)
        && valid_id(pane_id)
        && approval::valid_request_id(request_id))
    {
        return Err(error(StatusCode::BAD_REQUEST, "invalid_approval"));
    }
    // The extension serves a Unix socket on the gateway's own machine only.
    if host_id != "local" {
        return Err(match app.machines.route(host_id) {
            Ok(_) => error(StatusCode::CONFLICT, "approval_host_unsupported"),
            Err(err) => machine_error(err),
        });
    }
    app.touch(access).map_err(|failure| failure.response())?;
    let Some(directory) = approval::directory() else {
        return Err(error(StatusCode::CONFLICT, "approval_unavailable"));
    };
    let herdr = app.herdr.clone();
    let pane = match herdr.panes().await {
        Ok(panes) => panes.into_iter().find(|pane| pane.pane_id == pane_id),
        Err(_) => return Err(error(StatusCode::BAD_GATEWAY, "approval_pane_unreadable")),
    };
    let Some(pane) = pane else {
        return Err(error(StatusCode::NOT_FOUND, "approval_pane_not_found"));
    };
    let holder = app
        .terminals
        .input_holder(("local", &herdr), &pane.terminal_id)
        .await;
    if !may_decide(&holder, access) {
        return Err(error(StatusCode::CONFLICT, "approval_input_held"));
    }
    if *app.stop.borrow() {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "approval_unavailable",
        ));
    }
    app.check_access(access)
        .map_err(|failure| failure.response())?;
    Ok(approval::socket_path(
        &directory,
        &herdr.socket,
        &pane.pane_id,
    ))
}

/// `POST /api/approval/preview`: the tool and the complete content of one request, with the
/// token that a decision on it must carry. Nothing is logged and nothing is sent to the pane.
pub(super) async fn preview(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
    uri: Uri,
    input: Result<TimedJson<PreviewRequest>, Response>,
) -> Response {
    let request = match input {
        Ok(TimedJson(request)) => request,
        Err(response) if response.status() == StatusCode::REQUEST_TIMEOUT => return response,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid_approval"),
    };
    let ids = (
        request.host_id.as_str(),
        request.pane_id.as_str(),
        request.request_id.as_str(),
    );
    let socket = match target(&app, &access, &uri, ids, true).await {
        Ok(socket) => socket,
        Err(response) => return response,
    };
    match approval::describe(&socket, &request.request_id).await {
        Review::Described(description) => Json(json!({
            "requestId": description.request_id,
            "tool": description.tool,
            "detail": description.detail,
            "expiresAtMs": description.expires_at_ms,
            "reviewToken": description.review_token,
        }))
        .into_response(),
        Review::Stale => error(StatusCode::CONFLICT, "approval_stale"),
        Review::Unreviewable => error(StatusCode::CONFLICT, "approval_unreviewable"),
        Review::Unavailable => error(StatusCode::CONFLICT, "approval_unavailable"),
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
    let ids = (
        request.host_id.as_str(),
        request.pane_id.as_str(),
        request.request_id.as_str(),
    );
    let well_formed = decision.is_some() && approval::valid_review_token(&request.review_token);
    let socket = match target(&app, &access, &uri, ids, well_formed).await {
        Ok(socket) => socket,
        Err(response) => return response,
    };
    let Some(decision) = decision else {
        return error(StatusCode::BAD_REQUEST, "invalid_approval");
    };
    // A decision is delivered once. The extension replies `stale` for anything it no longer
    // waits on, so a retry after an unclear outcome cannot approve a different request.
    match approval::decide(
        &socket,
        &request.request_id,
        &request.review_token,
        decision,
    )
    .await
    {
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
