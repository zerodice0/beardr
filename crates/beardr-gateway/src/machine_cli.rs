use std::io::{self, IsTerminal, Write};

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};

use crate::{
    ask,
    machines::{MachineError, ShareRow, SHARE_WARNING},
    web::App,
    Config,
};

pub fn is_management(command: &str) -> bool {
    command.starts_with("machines-") || command.starts_with("devices-")
}

pub async fn control(app: &App, command: &str) -> Option<String> {
    let command = command.strip_suffix('\n')?;
    if !is_management(command) {
        return None;
    }
    let (action, id) = command.split_once(' ').unwrap_or((command, ""));
    let result = match action {
        "machines-list" if id.is_empty() => app.sharing.list().await.map(|rows| json!(rows)),
        "machines-check" => app
            .sharing
            .check(&app.machines, id, false)
            .await
            .map(|_| json!(true)),
        "machines-share" => match app.sharing.check(&app.machines, id, true).await {
            Ok(checked) => app
                .sharing
                .share(&app.machines, checked)
                .map(|()| json!(true)),
            Err(error) => Err(error),
        },
        "machines-unshare" => app.sharing.unshare(&app.machines, id).map(|()| json!(true)),
        "devices-list" if id.is_empty() => Ok(json!(app.auth.lock().unwrap().devices())),
        "devices-promote" | "devices-demote" => {
            let mut auth = app.auth.lock().unwrap();
            return Some(match auth.set_admin(id, action == "devices-promote") {
                Ok(true) => json!({"result": true}),
                Ok(false) => json!({"error": {"code":"device_not_found", "help":"Use a paired device ID from beardr-gateway devices list."}}),
                Err(_) => json!({"error": {"code":"pairing_unavailable", "help":"Check gateway device storage."}}),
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
                } else if row.shared {
                    "shared"
                } else {
                    "not shared"
                };
                let legacy = if row.legacy { "; legacy allowlist" } else { "" };
                println!("{}  {:?}  ({status}{legacy})", row.id, row.label);
                let readiness = if row.enabled {
                    request(config, &format!("machines-check {}", row.id))
                        .await
                        .map(|_| "ok".into())
                        .unwrap_or_else(|error| format!("{error:#}"))
                } else {
                    format!(
                        "{}: {}",
                        MachineError::Disabled.code(),
                        MachineError::Disabled.help()
                    )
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
                serde_json::from_value(request(config, "machines-list").await?)?;
            let row = resolve(&rows, &name)?;
            if action == "share" {
                ensure!(
                    io::stdin().is_terminal(),
                    "Sharing requires an interactive terminal."
                );
                println!("{SHARE_WARNING}");
                print!("Share {:?}? Type yes to confirm: ", row.label);
                io::stdout().flush()?;
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                if answer.trim() != "yes" {
                    println!("Sharing was not changed.");
                    return Ok(());
                }
            }
            request(config, &format!("machines-{action} {}", row.id)).await?;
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
            serde_json::to_string_pretty(&request(config, "devices-list").await?)?
        ),
        (Some(action @ ("promote" | "demote")), Some(id), None) => {
            ensure!(
                id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "Use a paired device ID from beardr-gateway devices list."
            );
            request(config, &format!("devices-{action} {id}")).await?;
            println!(
                "Device administrator mark {}.",
                if action == "promote" {
                    "enabled"
                } else {
                    "removed"
                }
            );
        }
        _ => bail!("usage: beardr-gateway devices [list|promote <device ID>|demote <device ID>]"),
    }
    Ok(())
}
