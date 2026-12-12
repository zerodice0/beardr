use std::{
    io::{self, BufRead, IsTerminal, Write},
    sync::Arc,
};

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};

use crate::{
    ask,
    machines::{Destination, MachineError, Readiness, ShareRow, SHARE_WARNING},
    web::App,
    Config,
};

pub fn is_management(command: &str) -> bool {
    command.starts_with("machines-")
        || command.starts_with("devices-")
        || command.starts_with("owner-auth-")
        || command == "app-clock-confirm"
}

pub async fn control(app: &Arc<App>, command: &str) -> Option<String> {
    let command = command.strip_suffix('\n')?;
    if !is_management(command) {
        return None;
    }
    let (action, id) = command.split_once(' ').unwrap_or((command, ""));
    let result = match action {
        "machines-list" | "machines-catalog" if id.is_empty() => {
            app.sharing.fresh_catalog(&app.machines).await;
            app.sharing
                .list(&app.machines, action == "machines-list")
                .map(|rows| json!(rows))
        }
        "machines-check" => app
            .sharing
            .check(&app.machines, id, None)
            .await
            .map(|_| json!(true)),
        "machines-share" => {
            let mut parts = id.split_ascii_whitespace();
            match (parts.next(), parts.next(), parts.next(), parts.next()) {
                (Some(id), Some(target), Some(session), None) => {
                    let destination = Destination {
                        target: target.into(),
                        session: session.into(),
                    };
                    match app
                        .sharing
                        .check(&app.machines, id, Some(destination))
                        .await
                    {
                        Ok(checked) => app
                            .sharing
                            .share(app.machines.clone(), checked, |commit| commit())
                            .await
                            .map(|()| json!(true)),
                        Err(error) => Err(error),
                    }
                }
                _ => Err(MachineError::TargetChanged),
            }
        }
        "machines-unshare" => app
            .sharing
            .unshare(app.machines.clone(), id, |commit| commit())
            .await
            .map(|()| json!(true)),
        "devices-list" if id.is_empty() => Ok(json!(app.devices(&app.auth.lock().unwrap()))),
        "devices-promote" | "devices-demote" | "devices-revoke" => {
            let mut auth = app.auth.lock().unwrap();
            let result = if crate::app_auth::profile::hex_form(id, 32) {
                if action == "devices-revoke" {
                    app.revoke_app(id)
                } else {
                    return Some(json!({"error":{"code":"device_admin_unsupported","help":"Only paired web browsers can manage other devices."}}).to_string());
                }
            } else if action == "devices-revoke" {
                app.revoke_device(&mut auth, id)
            } else {
                auth.set_admin(id, action == "devices-promote")
            };
            return Some(match result {
                Ok(true) => json!({"result": true}),
                Ok(false) => json!({"error": {"code":"device_not_found", "help":"Use a paired device ID from beardr-gateway devices list."}}),
                Err(_) => json!({"error": {"code":"pairing_unavailable", "help":"Check gateway device storage."}}),
            }.to_string());
        }
        "app-clock-confirm" if id.is_empty() => {
            return Some(if app.app_auth.lock().unwrap().confirm_clock() {
                json!({"result":true})
            } else {
                json!({"error":{"code":"app_auth_unavailable","help":"Check server UTC against a trusted clock and check app device storage."}})
            }.to_string());
        }
        "owner-auth-status" if id.is_empty() => Ok(json!(app.owner_auth.enabled())),
        "owner-auth-enable" | "owner-auth-disable" if id.is_empty() => {
            let enabled = action == "owner-auth-enable";
            return Some(match app.set_owner_auth(enabled).await {
                Ok(()) => json!({"result":enabled}),
                Err(err) => {
                    let help = if enabled {
                        "Owner auto-auth was not enabled. Check gateway state storage before restarting."
                    } else {
                        "Owner auto-auth is disabled in the running gateway, but could turn back on after a restart. Fix gateway state storage and run owner-auth disable again before restarting."
                    };
                    eprintln!("Warning: could not save the owner auto-auth change: {err:#}. {help}");
                    json!({"error":{"code":"owner_auth_storage_unavailable", "help":help}})
                }
            }.to_string());
        }
        _ => return None,
    };
    Some(
        match result {
            Ok(value) => json!({"result": value}),
            Err(error) => json!({"error": error.report()}),
        }
        .to_string(),
    )
}

async fn request(config: &Config, command: &str) -> Result<Value> {
    let reply = ask(config, command)
        .await
        .context("could not contact the running beardr gateway")?;
    let mut body: Value = serde_json::from_str(&reply)
        .context("invalid gateway reply; check the running gateway version")?;
    if let Some(result) = body.get_mut("result") {
        return Ok(result.take());
    }
    let error = &body["error"];
    bail!(
        "{}: {}",
        error["code"].as_str().unwrap_or("invalid_reply"),
        error["help"]
            .as_str()
            .unwrap_or("Check the running gateway version.")
    );
}

fn resolve<'a>(rows: &'a [ShareRow], name: &str) -> Result<&'a ShareRow> {
    if let Some(row) = rows.iter().find(|row| row.id == name) {
        return Ok(row);
    }
    let mut matches = rows.iter().filter(|row| row.label == name);
    let row = matches.next().context(MachineError::Unknown.help())?;
    if matches.next().is_some() {
        bail!(
            "{}: {}",
            MachineError::Ambiguous.code(),
            MachineError::Ambiguous.help()
        );
    }
    Ok(row)
}

pub async fn machines(config: &Config, mut args: impl Iterator<Item = String>) -> Result<()> {
    match (args.next().as_deref(), args.next(), args.next()) {
        (Some("list"), None, None) => {
            let rows: Vec<ShareRow> =
                serde_json::from_value(request(config, "machines-list").await?)?;
            if rows.is_empty() {
                println!("No saved herdr machines.");
            }
            for row in rows {
                let status = if !row.enabled {
                    "disabled or not found"
                } else if row.needs_approval {
                    "approval required"
                } else if row.shared {
                    "shared"
                } else {
                    "not shared"
                };
                let source = match (row.legacy, row.saved) {
                    (true, true) => "; BEARDR_ALLOWED_MACHINES and machines.json",
                    (true, false) => "; BEARDR_ALLOWED_MACHINES",
                    (false, true) => "; machines.json",
                    (false, false) => "",
                };
                println!("{}  {:?}  ({status}{source})", row.id, row.label);
                let readiness = match row.readiness {
                    Readiness::Unchecked => "not checked".into(),
                    Readiness::Pending => "checking; rerun machines list for the result".into(),
                    Readiness::Ready => "ok".into(),
                    Readiness::Failed { code, help } => format!("{code}: {help}"),
                };
                println!("  readiness: {readiness}");
            }
        }
        (Some("unshare"), Some(id), None) if crate::machines::profile_id(&id) => {
            request(config, &format!("machines-unshare {id}")).await?;
            println!("Unshared {id}");
        }
        (Some(action @ ("share" | "unshare")), Some(name), None) => {
            let rows: Vec<ShareRow> =
                serde_json::from_value(request(config, "machines-catalog").await?)?;
            let row = resolve(&rows, &name)?;
            if action == "share" {
                ensure!(
                    io::stdin().is_terminal(),
                    "Sharing requires an interactive terminal."
                );
                let dest = row.destination.as_ref().context(
                    "Enable the profile and select a valid SSH target and named session first.",
                )?;
                println!("{SHARE_WARNING}");
                if row.legacy {
                    println!("BEARDR_ALLOWED_MACHINES controls this share. Approval lasts until the gateway restarts and does not change machines.json.");
                }
                if row.destination_changed {
                    println!("The SSH target or named session changed.");
                } else if row.needs_approval {
                    println!("The SSH target and named session have not been approved yet.");
                }
                print!(
                    "Share {:?} (SSH target {:?}, named session {:?})? Type yes to confirm: ",
                    row.label, dest.target, dest.session
                );
                io::stdout().flush()?;
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                if answer.trim() != "yes" {
                    println!("Sharing was not changed.");
                    return Ok(());
                }
                request(
                    config,
                    &format!("machines-share {} {} {}", row.id, dest.target, dest.session),
                )
                .await?;
            } else {
                request(config, &format!("machines-unshare {}", row.id)).await?;
            }
            println!(
                "{} {:?}",
                if action == "share" {
                    "Shared"
                } else {
                    "Unshared"
                },
                row.label
            );
        }
        _ => bail!("usage: beardr-gateway machines [list|share <name or ID>|unshare <name or ID>]"),
    }
    Ok(())
}

pub async fn devices(config: &Config, mut args: impl Iterator<Item = String>) -> Result<()> {
    match (args.next().as_deref(), args.next(), args.next()) {
        (Some("list"), None, None) => println!(
            "{}",
            terminal_json(&request(config, "devices-list").await?)?
        ),
        (Some(action @ ("promote" | "demote" | "revoke")), Some(id), None) => {
            ensure!(
                (id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit())) || crate::app_auth::profile::hex_form(&id, 32),
                "Use a paired device ID from beardr-gateway devices list."
            );
            request(config, &format!("devices-{action} {id}")).await?;
            match action {
                "revoke" => println!("Revoked device {id}."),
                "promote" => println!("Device administrator mark enabled."),
                _ => println!("Device administrator mark removed."),
            }
        }
        _ => bail!("usage: beardr-gateway devices [list|promote <device ID>|demote <device ID>|revoke <device ID>]"),
    }
    Ok(())
}

pub async fn app_clock(config: &Config, mut args: impl Iterator<Item = String>) -> Result<()> {
    ensure!(
        args.next().as_deref() == Some("confirm") && args.next().is_none(),
        "usage: beardr-gateway app-clock confirm"
    );
    ensure!(
        io::stdin().is_terminal(),
        "Clock confirmation requires an interactive terminal."
    );
    println!("Confirm only after checking current server UTC against a trusted source. A corrected time clamps future app device timestamps to the current UTC. An incorrect time can permanently expire app devices.");
    print!("Type yes to confirm: ");
    io::stdout().flush()?;
    let mut response = String::new();
    io::stdin().read_line(&mut response)?;
    if response.trim() == "yes" {
        request(config, "app-clock-confirm").await?;
        println!("Server clock confirmed.");
    }
    Ok(())
}

pub async fn owner_auth(config: &Config, mut args: impl Iterator<Item = String>) -> Result<()> {
    let action = match (args.next().as_deref(), args.next()) {
        (Some("status"), None) => {
            let reply = ask(config, "status")
                .await
                .context("could not contact the running beardr gateway")?;
            let state = crate::owner_auth::reported_status(&reply)
                .context("owner auto-auth status unavailable; check the running gateway version")?;
            println!("{}{state}", crate::owner_auth::STATUS_PREFIX);
            if state == "enabled" {
                println!("Warning: {}", crate::owner_auth::RISK);
            }
            return Ok(());
        }
        (Some("disable"), None) => "disable",
        (Some("enable"), None) => {
            if !confirm_owner_auth(
                io::stdin().is_terminal(),
                io::stdin().lock(),
                io::stdout().lock(),
            )? {
                println!("Owner auto-auth was not changed.");
                return Ok(());
            }
            "enable"
        }
        _ => bail!("usage: beardr-gateway owner-auth [status|enable|disable]"),
    };
    let enabled: bool =
        serde_json::from_value(request(config, &format!("owner-auth-{action}")).await?)?;
    let state = if enabled { "enabled" } else { "disabled" };
    println!("{}{state}.", crate::owner_auth::STATUS_PREFIX);
    println!("Applied to the running gateway; no restart needed.");
    if action == "disable" {
        println!(
            "Automatically authenticated connections are closed. Paired connections stay open."
        );
    }
    Ok(())
}

fn confirm_owner_auth(
    terminal: bool,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<bool> {
    ensure!(
        terminal,
        "Enabling owner auto-auth requires an interactive terminal."
    );
    writeln!(output, "Warning: {} Only enable this if you trust those devices and their apps. This setting persists across restarts.", crate::owner_auth::RISK)?;
    write!(
        output,
        "Enable Tailscale owner auto-auth? Type yes to confirm: "
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(answer.trim() == "yes")
}

#[test]
fn enable_requires_a_tty_and_explicit_yes() {
    let mut output = Vec::new();
    assert!(confirm_owner_auth(false, &b"yes\n"[..], &mut output).is_err());
    assert!(output.is_empty());
    for answer in ["no\n", "YES\n", "\n", ""] {
        assert!(!confirm_owner_auth(true, answer.as_bytes(), &mut output).unwrap());
    }
    assert!(confirm_owner_auth(true, &b"yes\n"[..], &mut output).unwrap());
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("phones and other computers"));
    assert!(output.contains("persists across restarts"));
}

fn terminal_json(value: &Value) -> Result<String> {
    use std::fmt::Write as _;
    let json = serde_json::to_string_pretty(value)?;
    let mut safe = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '\u{007f}'..='\u{009f}'
            | '\u{061c}'
            | '\u{200e}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{206f}' => write!(safe, "\\u{:04x}", ch as u32)?,
            _ => safe.push(ch),
        }
    }
    Ok(safe)
}

#[test]
fn device_labels_are_inert_in_terminal_json() {
    let label = json!([{"label": "hello\u{009b}\u{202e}\u{001b}"}]);
    let text = terminal_json(&label).unwrap();
    assert!(text.contains(r"hello\u009b\u202e\u001b"));
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), label);
}
