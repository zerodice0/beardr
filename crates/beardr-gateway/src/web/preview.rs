//! `GET /api/pane/preview`: the visible screen of one pane, read without attaching.
//!
//! The read never attaches, takes input, changes focus or resizes the pane. It is open to any
//! caller that may list panes or attach as an observer. Remote hosts are read over their
//! existing connection.

use tokio::sync::Semaphore;

use super::close::{machine_error, valid_id};
use super::*;
use crate::host::HerdrRejected;

/// Most lines of the screen returned, counted from the last non-blank line.
const MAX_LINES: usize = 12;
/// Longest line in characters. A preview is a glance, not a copy of the pane.
const MAX_LINE_CHARS: usize = 160;
const MAX_BYTES: usize = 4096;
/// Reads running at once across all clients and hosts.
pub(super) const CONCURRENT_READS: usize = 6;

pub(crate) fn slots() -> Semaphore {
    Semaphore::new(CONCURRENT_READS)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Preview {
    host_id: String,
    pane_id: String,
    terminal_id: String,
}

/// Printable text only: control characters other than line breaks are dropped, tabs become a
/// space, and blank lines at both ends are removed before the cut to the last lines.
fn clip(text: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| {
            line.chars()
                .filter_map(|c| match c {
                    '\t' => Some(' '),
                    c if c.is_control() => None,
                    c => Some(c),
                })
                .take(MAX_LINE_CHARS)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect();
    let end = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(0, |i| i + 1);
    let start = lines[..end]
        .iter()
        .position(|line| !line.is_empty())
        .unwrap_or(end)
        .max(end.saturating_sub(MAX_LINES));
    let mut out = lines[start..end].join("\n");
    if out.len() > MAX_BYTES {
        let mut cut = MAX_BYTES;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out
}

fn failed(err: &anyhow::Error) -> Response {
    if let Some(reply) = err.downcast_ref::<HerdrRejected>() {
        if reply.unknown_method {
            return error(StatusCode::BAD_GATEWAY, "herdr_preview_unsupported");
        }
        if reply.code == "pane_not_found" {
            return error(StatusCode::NOT_FOUND, "preview_target_not_found");
        }
    }
    error(StatusCode::BAD_GATEWAY, "preview_failed")
}

pub(super) async fn handle(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
    query: Result<Query<Preview>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(request)) = query else {
        return error(StatusCode::BAD_REQUEST, "invalid_preview_request");
    };
    if ![&request.host_id, &request.pane_id, &request.terminal_id]
        .into_iter()
        .all(|id| valid_id(id))
    {
        return error(StatusCode::BAD_REQUEST, "invalid_preview_request");
    }
    let host = request.host_id.as_str();
    let herdr = if host == "local" {
        app.herdr.clone()
    } else {
        match app.machines.route(host) {
            Ok(herdr) => herdr,
            Err(err) => return machine_error(err),
        }
    };
    let Ok(_slot) = app.preview_slots.try_acquire() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "preview_busy");
    };
    if *app.stop.borrow() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "preview_unavailable");
    }
    // Pane IDs are reused. Check that the ID still names the terminal the client is looking at.
    match herdr
        .input_pane(&request.pane_id, &request.terminal_id)
        .await
    {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::CONFLICT, "preview_target_changed"),
        Err(err) => return failed(&err),
    }
    let reply = match herdr
        .rpc(
            "pane.read",
            json!({"pane_id": request.pane_id, "source": "visible", "format": "text", "strip_ansi": true}),
        )
        .await
    {
        Ok(reply) => reply,
        Err(err) => return failed(&err),
    };
    // herdr 0.9.5 wraps the result: {"type":"pane_read","read":{"text":…,"revision":…}}. Its
    // `revision` stayed 0 while the screen changed, so it is not used to skip answers.
    let Some(text) = reply["read"]["text"].as_str() else {
        return error(StatusCode::BAD_GATEWAY, "preview_failed");
    };
    if host != "local" {
        match app.machines.route(host) {
            Ok(current) if current.socket == herdr.socket => {}
            Ok(_) => return error(StatusCode::CONFLICT, "preview_target_changed"),
            Err(err) => return machine_error(err),
        }
    }
    // A device revoked while herdr was answering gets no screen contents.
    if let Err(failure) = app.check_access(&access) {
        return failure.response();
    }
    Json(json!({"text": clip(text)})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_keeps_the_last_lines_and_drops_controls() {
        let screen = format!(
            "\n  \n{}bell\x07\n\tdone  \n\n\n",
            (1..=20).map(|n| format!("line {n}\n")).collect::<String>()
        );
        let out = clip(&screen);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines[MAX_LINES - 1], " done");
        assert_eq!(lines[MAX_LINES - 2], "bell");
        assert!(!out.contains('\u{7}'));
        assert_eq!(clip("\n\n"), "");
        assert_eq!(clip("a\n\nb"), "a\n\nb");
        let wide = "界".repeat(MAX_LINE_CHARS + 50);
        assert_eq!(clip(&wide).chars().count(), MAX_LINE_CHARS);
        let tall = format!("{}\n", "x".repeat(MAX_LINE_CHARS)).repeat(MAX_LINES);
        assert!(clip(&tall).len() <= MAX_BYTES);
    }
}
