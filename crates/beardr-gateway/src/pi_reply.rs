//! Recognize pi's rendered rows only. Never query session files or send keys.
use crate::host::Herdr;
use anyhow::Result;
use serde_json::json;

#[derive(Debug)]
pub struct NotFound;

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pi reply not found")
    }
}
impl std::error::Error for NotFound {}

// None means the pane ID changed; the normal input path resolves it again.
pub async fn jump(herdr: &Herdr, pane: &str, terminal: &str) -> Result<Option<u64>> {
    let Some(before) = herdr.input_pane(pane, terminal).await? else {
        return Ok(None);
    };
    if before["agent"] != "pi" {
        return Err(NotFound.into());
    }
    let scroll = &before["scroll"];
    let height = scroll["viewport_rows"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or(NotFound)?;
    let max = scroll["max_offset_from_bottom"].as_u64().ok_or(NotFound)?;
    let recent = herdr
        .rpc(
            "pane.read",
            json!({
                "pane_id":pane, "format":"ansi", "source":"recent", "lines":1000
            }),
        )
        .await?;
    let read = &recent["read"];
    let revision = read["revision"].as_u64().ok_or(NotFound)?;
    if before["revision"] != revision {
        return Err(NotFound.into());
    }
    let text = read["text"].as_str().ok_or(NotFound)?;
    let (start, count) = reply(text, height).ok_or(NotFound)?;
    // herdr drops trailing empty rows. When older rows were dropped too,
    // only the live viewport supplies an unambiguous bottom reference.
    let target = if read["truncated"].as_bool().ok_or(NotFound)? {
        if scroll["offset_from_bottom"] != 0 {
            return Err(NotFound.into());
        }
        let visible = herdr
            .rpc(
                "pane.read",
                json!({
                    "pane_id":pane, "format":"ansi", "source":"visible"
                }),
            )
            .await?;
        let visible = &visible["read"];
        if visible["revision"] != revision || visible["truncated"] != false {
            return Err(NotFound.into());
        }
        let tail = visible["text"].as_str().ok_or(NotFound)?;
        offset_from_visible(text, tail, count - start, height).ok_or(NotFound)?
    } else {
        if count > max.saturating_add(height) {
            return Err(NotFound.into());
        }
        max.saturating_sub(start)
    };
    // A resize, new output, or a change of foreground app invalidates our coordinates.
    let Some(after) = herdr.input_pane(pane, terminal).await? else {
        return Ok(None);
    };
    if target > max
        || after["agent"] != "pi"
        || after["scroll"] != *scroll
        || after["revision"] != revision
    {
        return Err(NotFound.into());
    }
    Ok(Some(herdr.scroll_to(pane, target).await?))
}

fn offset_from_visible(text: &str, tail: &str, remaining: u64, height: u64) -> Option<u64> {
    let prefix = text.strip_suffix(tail)?;
    if tail.trim().is_empty() || !prefix.is_empty() && !prefix.ends_with('\n') {
        return None;
    }
    let shown = tail.lines().count() as u64;
    (shown <= height).then(|| remaining.saturating_sub(shown))
}

// herdr reconstructs SGR, but not pi's OSC 133 markers or italic styling.
// Match only known pi dark/light panels, never infer roles from prose.
const USER: [&str; 2] = ["\x1b[48;2;33;59;73m", "\x1b[48;2;223;231;236m"];
const TOOL: [&str; 4] = [
    "\x1b[48;2;37;65;49m",
    "\x1b[48;2;91;40;42m",
    "\x1b[48;2;222;233;225m",
    "\x1b[48;2;238;226;225m",
];
const THINKING: [&str; 2] = ["\x1b[38;2;150;160;164m", "\x1b[38;2;124;134;140m"];
const ERROR: [&str; 2] = ["\x1b[38;2;234;127;129m", "\x1b[38;2;200;37;61m"];

fn plain(line: &str) -> Option<String> {
    let mut parts = line.split('\x1b');
    let mut out = parts.next()?.to_owned();
    for part in parts {
        let (params, rest) = part.strip_prefix('[')?.split_once('m')?;
        if !params.bytes().all(|c| c.is_ascii_digit() || c == b';') {
            return None;
        }
        out.push_str(rest);
    }
    Some(out)
}

fn reply(text: &str, height: u64) -> Option<(u64, u64)> {
    let lines: Vec<_> = text.lines().collect();
    let count = lines.len();
    let border = |line: &&str| {
        plain(line).is_some_and(|s| s.chars().count() >= 8 && s.chars().all(|c| c == '─'))
    };
    let bottom = lines.iter().rposition(border)?;
    let top = lines[..bottom].iter().rposition(border)?;
    if !(2..=(height.saturating_mul(3) / 10).max(5) + 1).contains(&((bottom - top) as u64))
        || (count - top) as u64 > height
    {
        return None;
    }
    let chat = &lines[..top];
    let last = chat
        .iter()
        .rposition(|s| USER.iter().any(|bg| s.contains(bg)))?;
    let bg = USER.iter().find(|bg| chat[last].contains(**bg))?;
    let first = chat[..last]
        .iter()
        .rposition(|s| !s.contains(*bg))
        .map_or(0, |i| i + 1);
    if last < first + 2
        || !plain(chat[first])?.trim().is_empty()
        || !plain(chat[last])?.trim().is_empty()
        || !chat[first + 1..last]
            .iter()
            .any(|s| plain(s).is_some_and(|s| !s.trim().is_empty()))
    {
        return None;
    }
    // Intermediate assistant/tool rounds are not the final answer. pi puts a
    // spacer before the assistant and between thinking and Markdown blocks.
    let mut start = None;
    let mut gap = false;
    for (i, line) in chat.iter().enumerate().skip(last + 1) {
        if TOOL.iter().any(|bg| line.contains(bg)) {
            start = None;
            gap = false;
            continue;
        }
        if line.contains("\x1b[48;") || ERROR.iter().any(|fg| line.contains(fg)) {
            return None;
        }
        let row = plain(line)?;
        if row.trim().is_empty() {
            gap = true;
            continue;
        }
        if THINKING.iter().any(|fg| line.contains(fg)) {
            if start.is_some() {
                return None;
            }
            gap = false;
        } else if start.is_none() {
            if !gap || !row.starts_with(' ') {
                return None;
            }
            start = Some(i as u64);
        }
    }
    Some((start?, count as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    // Abridged herdr 0.9.5 `recent` ANSI from pi 1.10.0's UserMessageComponent
    // and AssistantMessageComponent with synthetic Korean messages.
    const ASK: &str = "\x1b[0m\x1b[48;2;33;59;73m          \x1b[0m\r\n\
        \x1b[0m\x1b[48;2;33;59;73m \x1b[0m\x1b[38;2;222;224;225m\x1b[48;2;33;59;73m질문\x1b[0m\x1b[48;2;33;59;73m     \x1b[0m\r\n\
        \x1b[0m\x1b[48;2;33;59;73m          \x1b[0m\r\n";
    const EDIT: &str = "\r\n──────────\r\n\r\n──────────\r\nfooter";
    const ANSWER: &str =
        "\r\n \x1b[0m\x1b[38;2;150;160;164m생각\x1b[0m\r\n\r\n 답변\r\n\r\n 내용\r\n";

    #[test]
    fn finds_final_markdown_after_thinking_and_tools() {
        let chat = format!("{ASK}{ANSWER}{EDIT}");
        assert_eq!(reply(&chat, 10), Some((6, 14)));
        let tool = "\x1b[48;2;37;65;49m tool \x1b[0m\r\n";
        let multi = format!("{ASK}{ANSWER}{ASK}{ANSWER}{tool}{ANSWER}{EDIT}");
        assert_eq!(reply(&multi, 10), Some((22, 30)));
        assert_eq!(
            reply(
                &chat
                    .replace(USER[0], USER[1])
                    .replace(THINKING[0], THINKING[1]),
                10
            ),
            Some((6, 14))
        );
    }

    #[test]
    fn does_not_fall_back_to_previous_output_or_editor() {
        for chat in [
            format!("{ANSWER}{EDIT}"),
            format!("{ASK}\r\n \x1b[48;2;52;56;58m waiting\x1b[0m{EDIT}"),
            format!("{ASK}{ANSWER}{ASK}{EDIT}"),
            format!("{ASK}{ANSWER}"),
            format!("{ASK}{ANSWER}{EDIT}").replace(USER[0], ""),
            format!("{ASK}\r\n \x1b[38;2;150;160;164m생각\x1b[0m{EDIT}"),
            format!("{ASK}\r\n \x1b[38;2;234;127;129mError: ...\x1b[0m{EDIT}"),
            format!("{ASK}{ANSWER}\x1b[48;2;58;48;85m notice\x1b[0m{EDIT}"),
            format!("{ASK}{ANSWER}\x1b[48;2;37;65;49m tool\x1b[0m{EDIT}"),
        ] {
            assert_eq!(reply(&chat, 10), None, "{chat:?}");
        }
    }

    #[tokio::test]
    async fn scrolls_only_for_a_stable_pi_pane_with_a_reply() {
        for (agent, body, changed, expected) in [
            ("pi", ANSWER, false, Some(4)),
            ("pi", ANSWER, true, None),
            ("pi", "", false, None),
            ("shell", ANSWER, false, None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("rpc");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let herdr = Herdr {
                socket,
                binary: "herdr".into(),
                label: "test".into(),
                remote: None,
                tab_focus: Default::default(),
            };
            let server = tokio::spawn(async move {
                let mut info = json!({"pane":{"agent":agent,"terminal_id":"t","revision":3,"scroll":{"max_offset_from_bottom":10,"viewport_rows":10,"offset_from_bottom":2}}});
                let mut read = false;
                while let Ok((stream, _)) = listener.accept().await {
                    let mut stream = BufReader::new(stream);
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let result = match request["method"].as_str().unwrap() {
                        "pane.get" => info.clone(),
                        "pane.read" => {
                            assert_eq!(agent, "pi");
                            assert_eq!(request["params"]["format"], "ansi");
                            read = true;
                            if changed {
                                info["pane"]["revision"] = 4.into();
                            }
                            json!({"read":{"revision":3,"text":format!("{ASK}{body}{EDIT}"),"truncated":false}})
                        }
                        "pane.scroll" => {
                            assert!(read);
                            assert_eq!(request["params"]["offset_from_bottom"], expected.unwrap());
                            json!({"pane":{"scroll":{"offset_from_bottom":4}}})
                        }
                        _ => panic!("unexpected request"),
                    };
                    let response = json!({"id":"beardr","result":result});
                    stream
                        .get_mut()
                        .write_all(format!("{response}\n").as_bytes())
                        .await
                        .unwrap();
                }
            });
            match jump(&herdr, "p", "t").await {
                Ok(pos) => assert_eq!(pos, expected),
                Err(err) => assert!(expected.is_none() && err.is::<NotFound>(), "{err:?}"),
            }
            server.abort();
            assert!(server.await.unwrap_err().is_cancelled());
        }
    }

    #[test]
    fn uses_only_complete_visible_rows_when_recent_is_truncated() {
        let tail = "after\r\nfooter";
        let recent = format!("answer\r\nmore\r\n{tail}");
        assert_eq!(offset_from_visible(&recent, tail, 4, 3), Some(2));
        assert_eq!(offset_from_visible(&recent, tail, 1, 3), Some(0));
        for invalid in ["", "ter", "more", "new\r\nfooter", recent.as_str()] {
            assert_eq!(offset_from_visible(&recent, invalid, 4, 3), None);
        }
    }
}
