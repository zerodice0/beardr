use super::*;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

const PANE: &str = "w12:p3";
const TERMINAL: &str = "term_0123456789abcde";

fn event() -> String {
    json!({"id":"0123456789abcdef0123456789abcdef", "kind":"disabled", "provider":"anthropic",
           "pane": PANE, "terminal": TERMINAL})
    .to_string()
}

#[tokio::test]
async fn cli_confines_the_request_to_one_bounded_event_in_its_own_pane() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr");
    let _listener = UnixListener::bind(&socket).unwrap();
    let line = event();
    let full = format!("{line:<MAX_JSON$}");
    let request = command(&socket, PANE, &format!("{full}\n")).unwrap();
    assert!(request.len() < 384);
    assert!(!request.contains(dir.path().to_str().unwrap()));
    assert!(command(&socket, "w12:p4", &format!("{line}\n")).is_err());
    for invalid in [
        line.clone(),
        format!("{full} \n"),
        format!("{line}\nstop\n"),
        format!("{line}\r\n"),
        format!("{{\"email\":\"private\",{}}}\n", &line[1..line.len() - 1]),
    ] {
        assert!(command(&socket, PANE, &invalid).is_err());
    }
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&socket, &alias).unwrap();
    assert!(command(&alias, PANE, &format!("{line}\n")).is_err());
}

async fn reply(listener: &UnixListener, method: &str, result: Value) {
    let (mut conn, _) = listener.accept().await.unwrap();
    let mut line = String::new();
    BufReader::new(&mut conn)
        .read_line(&mut line)
        .await
        .unwrap();
    let request: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(request["method"], method);
    if method == "pane.get" {
        assert_eq!(request["params"], json!({"pane_id":PANE}));
    }
    let response = json!({"id":request["id"], "result":result});
    conn.write_all(format!("{response}\n").as_bytes())
        .await
        .unwrap();
}

#[tokio::test]
async fn control_only_accepts_the_current_local_terminal_and_deduplicates_reports() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr");
    let other = dir.path().join("other");
    let herdr = UnixListener::bind(&socket).unwrap();
    let _other = UnixListener::bind(&other).unwrap();
    let app = crate::web::tests::default_app(dir.path(), socket.clone());
    let ctl = dir.path().join("ctl.sock");
    let (listener, _binding) = crate::bind(ctl.clone()).unwrap();
    let worker = tokio::spawn(crate::control(listener, app.clone(), "running".into()));
    let line = format!("{}\n", event());
    let foreign = command(&other, PANE, &line).unwrap();
    let request = command(&socket, PANE, &line).unwrap();
    assert_eq!(crate::ask_at(&ctl, &foreign).await.unwrap(), "invalid");
    let extra = request.replace('{', "{\"accountId\":\"never-echo\",");
    assert_eq!(crate::ask_at(&ctl, &extra).await.unwrap(), "invalid");
    for (info, expected) in [
        (Value::Null, "invalid"),
        (json!({"pane_id":PANE, "terminal_id":"term_new"}), "invalid"),
        (
            json!({"pane_id":"w1:p1", "terminal_id":TERMINAL}),
            "invalid",
        ),
        (json!({"pane_id":PANE, "terminal_id":TERMINAL}), "ok"),
        (json!({"pane_id":PANE, "terminal_id":TERMINAL}), "ok"),
    ] {
        let (response, ()) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(
                crate::ask_at(&ctl, &request),
                reply(&herdr, "pane.get", json!({"pane":info})),
            )
        })
        .await
        .unwrap();
        assert_eq!(response.unwrap(), expected);
    }
    let payloads = app.push.notifications.take_omp_for_test();
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["machine_id"], "local");
    assert_eq!(payloads[0]["pane_id"], PANE);
    assert!(!payloads[0].to_string().contains(TERMINAL));
    worker.abort();
    let _ = worker.await;
}

#[tokio::test]
async fn delayed_summary_survives_a_reused_pane_without_a_click_target() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("herdr");
    let herdr = UnixListener::bind(&socket).unwrap();
    let app = crate::web::tests::default_app(dir.path(), socket);
    let mut policy = Alerts::load(dir.path()).unwrap();
    let started = now() - 1810;
    for index in 1..=3 {
        let input = serde_json::from_value(json!({
            "kind":"spawn", "provider":"anthropic", "pane":PANE, "terminal":TERMINAL,
            "id":format!("{index:032x}"), "from":"anthropic/sonnet", "to":"openai/gpt"
        }))
        .unwrap();
        policy.record(input, started + index).unwrap();
    }
    let service = Service::load(dir.path());
    let result = json!({"panes":[{"pane_id":PANE, "terminal_id":"term_new",
                                  "workspace_id":"w12", "tab_id":"w12:t1"}]});
    let receive = async {
        reply(&herdr, "pane.list", result).await;
        loop {
            if let Some(payload) = app.push.notifications.take_omp_for_test().pop() {
                return payload;
            }
            tokio::task::yield_now().await;
        }
    };
    let payload = tokio::select! {
        _ = service.flush(&app) => panic!("alert worker stopped"),
        payload = tokio::time::timeout(Duration::from_secs(3), receive) => payload.unwrap(),
    };
    assert!(payload["title"].as_str().unwrap().contains("추가 2건"));
    assert!(payload["machine_id"].is_null() && payload["pane_id"].is_null());
    assert!(Alerts::load(dir.path()).unwrap().next_due().is_none());
}
