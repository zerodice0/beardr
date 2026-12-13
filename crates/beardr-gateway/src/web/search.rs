//! `POST /api/pane/search`: find text in a pane's recent output.
//!
//! The request only reads. It never scrolls the pane, sends input, attaches or takes the
//! input right, so any authenticated client, including an observer, can search. Moving the
//! shared viewport to a result is a separate `scroll` message that only the writer may send.

use super::close::{machine_error, valid_id};
use super::*;
use crate::host::{ReadSource, ScrollMetrics, MAX_READ_LINES};

const MAX_QUERY_CHARS: usize = 200;
const MAX_MATCHES: usize = 100;
const MAX_LINE_CHARS: usize = 240;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
enum Source {
    /// The recent rows of the screen and scrollback.
    #[default]
    Scrollback,
    /// Only the rows the pane's viewport shows right now. Used to confirm a jump.
    Viewport,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Request {
    host_id: String,
    terminal_id: String,
    query: String,
    #[serde(default)]
    source: Source,
}

impl Request {
    fn valid(&self) -> bool {
        let query = self.query.trim();
        valid_id(&self.host_id)
            && valid_id(&self.terminal_id)
            && !query.is_empty()
            && query.chars().count() <= MAX_QUERY_CHARS
            && !query.chars().any(char::is_control)
    }
}

/// One matching display row. `row` is the index in the searched window, oldest first.
#[derive(Debug, PartialEq)]
struct Found {
    row: usize,
    text: String,
    /// Rows between this row and the bottom of the buffer (0 is the last row).
    from_bottom: u64,
    /// Scroll offset that shows the row near the middle of the viewport.
    offset_from_bottom: u64,
}

/// Case-insensitive substring search in display rows, newest match first.
fn find(
    rows: &[String],
    blank_below: u64,
    scroll: &ScrollMetrics,
    query: &str,
) -> (Vec<Found>, usize) {
    let needle = query.to_lowercase();
    let last = rows.len().saturating_sub(1);
    let mut total = 0;
    let mut found = Vec::new();
    for (row, text) in rows.iter().enumerate().rev() {
        if !text.to_lowercase().contains(&needle) {
            continue;
        }
        total += 1;
        if found.len() == MAX_MATCHES {
            continue;
        }
        let from_bottom = (last - row) as u64 + blank_below;
        // The viewport's bottom edge shows the row at `offset`, its top edge the row
        // `viewport_rows - 1` above it. Leave the result in the middle for context.
        let offset = from_bottom
            .saturating_sub((scroll.viewport_rows - 1) / 2)
            .min(scroll.max_offset);
        found.push(Found {
            row,
            text: crate::host::display_text(text, MAX_LINE_CHARS).unwrap_or_default(),
            from_bottom,
            offset_from_bottom: offset,
        });
    }
    (found, total)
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
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid_search"),
    };
    if uri.query().is_some() || !request.valid() {
        return error(StatusCode::BAD_REQUEST, "invalid_search");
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
    if let Err(failure) = app.touch(&access) {
        return failure.response();
    }
    if *app.stop.borrow() {
        return error(StatusCode::BAD_GATEWAY, "search_failed");
    }
    let pane = match herdr.pane_for_terminal(&request.terminal_id).await {
        Ok(Some(pane)) => pane,
        Ok(None) => return error(StatusCode::NOT_FOUND, "search_pane_not_found"),
        Err(_) => return error(StatusCode::BAD_GATEWAY, "search_failed"),
    };
    let source = match request.source {
        Source::Scrollback => ReadSource::Scrollback,
        Source::Viewport => ReadSource::Viewport,
    };
    let read = match herdr.read_screen(&pane.pane_id, source).await {
        Ok(read) => read,
        Err(err) if crate::host::pane_not_found(&err) => {
            return error(StatusCode::NOT_FOUND, "search_pane_not_found")
        }
        Err(_) => return error(StatusCode::BAD_GATEWAY, "search_failed"),
    };
    // Pane IDs are reused, and a machine can reconnect while herdr answers. The rows are
    // returned only if they still come from the terminal and the connection the client asked for.
    match read.terminal_id.as_deref() {
        Some(terminal) if terminal == request.terminal_id => {}
        Some(_) => return error(StatusCode::NOT_FOUND, "search_pane_not_found"),
        None => return error(StatusCode::BAD_GATEWAY, "search_failed"),
    }
    if host != "local" {
        match app.machines.route(host) {
            Ok(current) if current.socket == herdr.socket => {}
            Ok(_) => return error(StatusCode::NOT_FOUND, "search_pane_not_found"),
            Err(err) => return machine_error(err),
        }
    }
    if let Err(failure) = app.check_access(&access) {
        return failure.response();
    }
    let (found, total) = find(
        &read.rows,
        read.blank_below,
        &read.scroll,
        request.query.trim(),
    );
    let matches = found
        .iter()
        .map(|found| match request.source {
            Source::Scrollback => json!({
                "row": found.row,
                "text": found.text,
                "fromBottom": found.from_bottom,
                "offsetFromBottom": found.offset_from_bottom,
            }),
            Source::Viewport => json!({"row": found.row, "text": found.text}),
        })
        .collect::<Vec<_>>();
    Json(json!({
        "source": request.source_name(),
        "matches": matches,
        "total": total,
        "searchedRows": read.rows.len(),
        // herdr returns at most MAX_READ_LINES rows per read; older output is not searched.
        "complete": !read.truncated,
        "maxRows": MAX_READ_LINES,
        "scroll": {
            "offsetFromBottom": read.scroll.offset,
            "maxOffsetFromBottom": read.scroll.max_offset,
            "viewportRows": read.scroll.viewport_rows,
        },
    }))
    .into_response()
}

impl Request {
    fn source_name(&self) -> &'static str {
        match self.source {
            Source::Scrollback => "scrollback",
            Source::Viewport => "viewport",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scroll(offset: u64, max_offset: u64) -> ScrollMetrics {
        ScrollMetrics {
            offset,
            max_offset,
            viewport_rows: 40,
        }
    }

    #[test]
    fn matches_are_newest_first_case_insensitive_and_measured_from_the_bottom() {
        let rows: Vec<String> = ["Alpha", "beta", "ALPHA beta", "gamma"]
            .map(String::from)
            .to_vec();
        let (found, total) = find(&rows, 0, &scroll(0, 3), "alpha");
        assert_eq!(total, 2);
        assert_eq!(
            found
                .iter()
                .map(|f| (f.row, f.from_bottom))
                .collect::<Vec<_>>(),
            vec![(2, 1), (0, 3)]
        );
        // Blank rows below the last text row count towards the distance from the bottom.
        let (found, _) = find(&rows, 10, &scroll(0, 13), "gamma");
        assert_eq!(found[0].from_bottom, 10);
    }

    #[test]
    fn offsets_center_the_row_and_stay_inside_the_scrollback() {
        let rows: Vec<String> = (0..300).map(|i| format!("row {i}")).collect();
        // 300 rows and a 40-row viewport: the oldest row can only sit at the top edge.
        let metrics = scroll(0, 260);
        let (found, total) = find(&rows, 0, &metrics, "row 150 ");
        assert_eq!((found.len(), total), (0, 0));
        let (found, _) = find(&rows, 0, &metrics, "row 150");
        assert_eq!(found[0].from_bottom, 149);
        assert_eq!(found[0].offset_from_bottom, 149 - 19);
        let (found, _) = find(&rows, 0, &metrics, "row 0");
        assert_eq!(found[0].offset_from_bottom, 260);
        let (found, _) = find(&rows, 0, &metrics, "row 299");
        assert_eq!(found[0].offset_from_bottom, 0);
    }

    #[test]
    fn matches_are_capped_but_still_counted() {
        let rows: Vec<String> = (0..250).map(|_| "hit".to_owned()).collect();
        let (found, total) = find(&rows, 0, &scroll(0, 210), "hit");
        assert_eq!((found.len(), total), (MAX_MATCHES, 250));
        assert_eq!(found[0].row, 249);
    }

    #[test]
    fn request_rejects_blank_control_and_oversized_queries() {
        let request = |query: &str| Request {
            host_id: "local".into(),
            terminal_id: "t1".into(),
            query: query.into(),
            source: Source::Scrollback,
        };
        assert!(request(" needle ").valid());
        assert!(request("한글 검색").valid());
        assert!(!request("   ").valid());
        assert!(!request("a\u{1b}[31m").valid());
        assert!(!request("a\nb").valid());
        assert!(!request(&"x".repeat(MAX_QUERY_CHARS + 1)).valid());
    }
}
