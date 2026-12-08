use std::{
    env,
    ffi::OsString,
    fmt::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};

use crate::{host::Herdr, lan, machines, plugin, proxy};

#[derive(Clone, Copy, Debug)]
pub struct Issue {
    pub code: &'static str,
    fix: &'static str,
}

impl Issue {
    pub const fn with_fix(&self, fix: &'static str) -> Self {
        Self::new(self.code, fix)
    }

    pub const fn new(code: &'static str, fix: &'static str) -> Self {
        Self { code, fix }
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.fix)
    }
}

impl std::error::Error for Issue {}

pub const TS_INSTALL: Issue = Issue::new(
    "tailscale_not_installed",
    "Install Tailscale and start tailscaled.",
);
pub const TS_LOCAL: Issue = Issue::new(
    "tailscale_localapi_unavailable",
    "Start tailscaled and check the LocalAPI socket path and permissions.",
);
pub const TS_CLI: Issue = Issue::new(
    "tailscale_cli_unavailable",
    "Check the official Tailscale CLI and its `status --json` and `serve status --json` commands.",
);
pub const TS_CLI_APPLY: Issue = TS_APPLY.with_fix(
    "Check the selected CLI's `serve status` and confirm Tailscale Serve is enabled for this tailnet. If the official CLI offers an activation link, complete that step before retrying Phone setup. Do not reset existing listeners.",
);
pub const TS_LOGIN: Issue = Issue::new(
    "tailscale_logged_out",
    "Run tailscale up and finish signing in.",
);
pub const TS_HTTPS: Issue = Issue::new(
    "tailscale_https_unavailable",
    "Enable MagicDNS and HTTPS Certificates in the Tailscale admin console.",
);
pub const TS_WRITE: Issue = Issue::new(
    "tailscale_serve_permission",
    "Ask your administrator to allow this user to manage Tailscale Serve for a Unix socket.",
);
pub const TS_PORT: Issue = Issue::new(
    "tailscale_serve_port_unavailable",
    "Choose an unused BEARDR_HTTPS_PORT or review the existing Serve listeners.",
);
pub const TS_FUNNEL: Issue = Issue::new(
    "tailscale_funnel_enabled",
    "Disable Funnel for this gateway; use tailnet-only Tailscale Serve.",
);
pub const TS_CONFIG: Issue = Issue::new(
    "tailscale_serve_unreadable",
    "Check Tailscale LocalAPI access and review the Serve configuration.",
);
pub const TS_CHANGED: Issue = Issue::new(
    "tailscale_serve_changed",
    "Review the current Serve settings and reopen beardr: Phone setup in herdr.",
);
pub const TS_APPLY: Issue = Issue::new(
    "tailscale_serve_apply_failed",
    "Review Tailscale Serve settings and reopen beardr: Phone setup in herdr.",
);
pub const TS_ROUTE: Issue = Issue::new(
    "tailscale_serve_not_configured",
    "Open beardr: Phone setup in herdr and configure a tailnet-only route to this gateway.",
);
pub const TS_VERIFY: Issue = Issue::new(
    "tailscale_https_probe_failed",
    "Check Tailscale reachability, HTTPS certificates and the Serve route, then reopen beardr: Phone setup in herdr. In userspace-networking mode, the host may not be able to reach its own Tailscale IP.",
);
pub const PROXY_CONFIG: Issue = Issue::new(
    "proxy_settings_invalid",
    "Check the private gateway state and reconfigure the listener with beardr-gateway proxy enable.",
);
pub const PROXY_LISTENER: Issue = Issue::new(
    "proxy_listener_unavailable",
    "Check beardr-gateway proxy status and gateway.log. Verify that the upstream socket or loopback port can be bound.",
);
pub const PROXY_VERIFY: Issue = Issue::new(
    "proxy_https_probe_failed",
    "Check public DNS and the HTTPS certificate. Ensure the reverse proxy points to the reported upstream, preserves Host and query, and runs as the configured UID for Unix sockets.",
);
pub const LAN_ADDRESS: Issue = Issue::new(
    "lan_address_unavailable",
    "Connect the host to the same LAN as the phone and select an assigned private IPv4 address.",
);
pub const LAN_NETWORK: Issue = Issue::new(
    "lan_network_unavailable",
    "Check the host interfaces and IPv4 default routes before enabling LAN access again.",
);
pub const LAN_LISTENER: Issue = Issue::new(
    "lan_listener_unavailable",
    "Check beardr-gateway lan status and whether the running gateway supports app-only LAN access.",
);
pub const LAN_VERIFY: Issue = Issue::new(
    "lan_tls_probe_failed",
    "Check the reported address and TLS fingerprint. The host firewall or Wi-Fi isolation may block the phone even if the host probe succeeds.",
);
pub const FRONTEND: Issue = Issue::new(
    "frontend_build_missing",
    "For a plugin bundle, rerun ./scripts/install-plugin.sh from the plugin directory or reinstall the plugin. If running directly from a source checkout, run npm ci and npm run build in frontend/.",
);
pub const GATEWAY: Issue = Issue::new(
    "gateway_not_running",
    "Start the gateway with the herdr plugin or beardr-gateway start.",
);
pub const CONFIG: Issue = Issue::new(
    "plugin_config_invalid",
    "Check the plugin settings directory ownership and the env file contents and mode (0600).",
);
pub const STATE: Issue = Issue::new(
    "plugin_state_invalid",
    "Use a protected, user-owned state path and give private gateway directories mode 0700.",
);
pub const HERDR: Issue = Issue::new(
    "herdr_version_unsupported",
    "Install a supported herdr 0.9.x build and check the herdr executable path.",
);
pub const BUILD: Issue = Issue::new(
    "gateway_fingerprint_mismatch",
    "The running gateway uses a different or unknown build. In herdr, run `beardr: Stop gateway`, wait for it to stop, then run `beardr: Start gateway`. \
     From the CLI, run `herdr plugin action invoke stop --plugin io.github.zerodice0.beardr`, wait for it to stop, then run `herdr plugin action invoke start --plugin io.github.zerodice0.beardr`. \
     If you run the gateway directly, run `stop` and then `start` with the current gateway executable.",
);
pub const MACHINES: Issue = Issue::new(
    "machine_policy_invalid",
    "Check BEARDR_ALLOWED_MACHINES and the running gateway status.",
);

#[derive(Default)]
pub(crate) struct Checks {
    failed: bool,
    pub(crate) output: String,
}

impl Checks {
    pub(crate) fn exit_code(&self) -> i32 {
        i32::from(self.failed)
    }

    fn report<T>(&mut self, item: &str, result: Result<T>, fallback: Issue) -> Option<T> {
        match result {
            Ok(value) => {
                writeln!(self.output, "{item}: ok").unwrap();
                Some(value)
            }
            Err(err) => {
                self.failed = true;
                let issue = err.downcast_ref::<Issue>().unwrap_or(&fallback);
                writeln!(self.output, "{item}: {issue}").unwrap();
                None
            }
        }
    }

    fn serve_permission(&mut self, result: Result<()>, https_verified: bool) {
        const ITEM: &str = "tailscale_serve_permission";
        if https_verified {
            if let Err(error) = &result {
                let issue = error.downcast_ref::<Issue>().unwrap_or(&TS_WRITE);
                writeln!(self.output, "{ITEM}: warning: {issue}").unwrap();
                return;
            }
        }
        self.report(ITEM, result, TS_WRITE);
    }
}

fn doctor_state(
    home: &Path,
    key: &std::ffi::OsStr,
    plugin_dir: Option<&Path>,
    get: &impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<PathBuf> {
    let override_path = plugin::state_override(get)?;
    let state = crate::state_path(home, key, override_path.as_deref())?;
    crate::check_private_directory(&state)?;
    if let Some(dir) = plugin_dir.filter(|_| override_path.is_none()) {
        ensure!(dir.is_absolute(), STATE);
        crate::check_private_directory(&crate::secure_child(&dir.join("beardr-private"))?)?;
    }
    Ok(state)
}

pub async fn doctor() -> i32 {
    let checks = doctor_with(|key| env::var_os(key), plugin::verify_phone_url).await;
    print!("{}", checks.output);
    checks.exit_code()
}

pub(crate) async fn doctor_with(
    var: impl Fn(&str) -> Option<OsString>,
    verify: impl AsyncFnOnce(&plugin::PhoneEndpoint, &Path, &Path) -> Result<()>,
) -> Checks {
    let mut checks = Checks::default();
    let home = var("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let settings = home.as_deref().map(plugin::plugin_env_path);
    let values = checks
        .report(
            "plugin_config",
            (|| {
                ensure!(home.is_some(), CONFIG);
                plugin::settings(settings.as_deref())
            })(),
            CONFIG,
        )
        .unwrap_or_default();
    let get = |key: &str| var(key).or_else(|| values.get(key).map(Into::into));
    let binary = get("BEARDR_HERDR_BIN")
        .or_else(|| var("HERDR_BIN_PATH"))
        .unwrap_or_else(|| "herdr".into());
    checks.report(
        "herdr_version",
        Herdr::binary_version_warning(&binary)
            .await
            .map_or(Ok(()), |_| Err(HERDR.into())),
        HERDR,
    );
    let executable = crate::resolved_executable();
    let installed = executable.as_deref().and_then(plugin::installed_root);
    let root = var("HERDR_PLUGIN_ROOT")
        .map(PathBuf::from)
        .or_else(|| installed.clone())
        .or_else(|| env::current_dir().ok());
    let plugin_dir = var("HERDR_PLUGIN_STATE_DIR")
        .or_else(|| var("HERDR_PLUGIN_CONFIG_DIR"))
        .map(PathBuf::from)
        .or_else(|| {
            installed
                .and(home.as_deref())
                .map(plugin::default_plugin_state_dir)
        });
    let mut key = plugin_dir
        .as_ref()
        .map(|dir| dir.as_os_str().to_owned())
        .or_else(|| get("BEARDR_HERDR_SOCKET"))
        .or_else(|| var("HERDR_SOCKET_PATH"));
    if key.is_none() && get("BEARDR_STATE_DIR").is_none() {
        key = plugin::herdr_server_socket(&binary).await.ok();
    }
    let state = checks.report(
        "plugin_state",
        (|| {
            let home = home.as_deref().context(STATE)?;
            let key = key
                .as_deref()
                .or_else(|| root.as_deref().map(Path::as_os_str))
                .context(STATE)?;
            doctor_state(home, key, plugin_dir.as_deref(), &get)
        })(),
        STATE,
    );
    let running = checks.report(
        "gateway_running",
        async {
            let socket = state.as_ref().context(GATEWAY)?.join("ctl.sock");
            let status = crate::ask_at(&socket, "status").await?;
            ensure!(plugin::is_running(&status), GATEWAY);
            Ok(status)
        }
        .await,
        GATEWAY,
    );
    let owner_auth = running
        .as_deref()
        .and_then(crate::owner_auth::reported_status)
        .unwrap_or(if running.is_some() {
            "unknown (check the running gateway version)"
        } else {
            "unknown (gateway is not running or not reachable)"
        });
    write!(checks.output, "owner_auto_auth: {owner_auth}").unwrap();
    if owner_auth == "enabled" {
        write!(checks.output, "; warning: {}", crate::owner_auth::RISK).unwrap();
    }
    writeln!(checks.output).unwrap();
    checks.report(
        "gateway_fingerprint",
        async {
            let status = running
                .as_deref()
                .and_then(plugin::running_status)
                .context(GATEWAY)?;
            ensure!(status.0 == crate::fingerprint().await?, BUILD);
            Ok(())
        }
        .await,
        BUILD,
    );
    if !crate::push::relay_http::configured()
        || running
            .as_deref()
            .is_some_and(|status| status.contains(crate::push::relay_http::ABSENT))
    {
        writeln!(
            checks.output,
            "app_push_relay: {}",
            crate::push::relay_http::ABSENT
        )
        .unwrap();
    } else {
        writeln!(checks.output, "app_push_relay: configured in this build").unwrap();
    }
    let dist = get("BEARDR_DIST_DIR")
        .map(PathBuf::from)
        .or_else(|| executable.as_deref().and_then(plugin::bundled_dist))
        .or_else(|| root.map(|root| root.join("frontend/dist")));
    checks.report(
        "frontend_build",
        (|| {
            let dist = dist.as_deref().context(FRONTEND)?;
            ensure!(
                dist.is_absolute() && dist.join("index.html").is_file(),
                FRONTEND
            );
            Ok(())
        })(),
        FRONTEND,
    );
    let policy = machines::Policy {
        file: settings,
        env_override: var(machines::ALLOW),
        saved: state.as_ref().map(|state| state.join("machines.json")),
    };
    checks.report(
        "machine_policy",
        (|| {
            policy.read()?;
            ensure!(
                !running.as_deref().is_some_and(|status| status
                    .lines()
                    .skip(1)
                    .any(|line| line.starts_with("Machine policy error:"))),
                MACHINES
            );
            Ok(())
        })(),
        MACHINES,
    );

    let addresses = lan::addresses();
    match &addresses {
        Ok(addresses) if !addresses.is_empty() => {
            let addresses = addresses
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(checks.output, "lan_addresses: {addresses}").unwrap();
        }
        Ok(_) => writeln!(checks.output, "lan_addresses: warning: {LAN_ADDRESS}").unwrap(),
        Err(_) => writeln!(checks.output, "lan_addresses: warning: {LAN_NETWORK}").unwrap(),
    }
    let mut lan_enabled = false;
    if let Some(state) = state.as_ref().filter(|_| running.is_some()) {
        match lan::status_at(&state.join("ctl.sock")).await {
            Ok(status) => {
                writeln!(checks.output, "lan_listener: {status}").unwrap();
                if let Some(endpoint) = status.endpoint() {
                    lan_enabled = true;
                    writeln!(checks.output, "lan_reachability: warning: {}", lan::RISK).unwrap();
                    checks.report(
                        "lan_address",
                        (|| {
                            ensure!(
                                addresses.as_ref().is_ok_and(
                                    |addresses| addresses.contains(endpoint.address.ip())
                                ),
                                LAN_ADDRESS
                            );
                            Ok(())
                        })(),
                        LAN_ADDRESS,
                    );
                    checks.report("lan_tls_probe", endpoint.probe().await, LAN_VERIFY);
                }
            }
            Err(_) => writeln!(checks.output, "lan_listener: warning: {LAN_LISTENER}").unwrap(),
        }
    } else {
        writeln!(
            checks.output,
            "lan_listener: disabled (gateway is not running or not reachable)"
        )
        .unwrap();
    }

    let custom = state.as_ref().and_then(|state| match proxy::load(state) {
        Ok(None) => {
            writeln!(checks.output, "proxy_listener: disabled").unwrap();
            None
        }
        result => checks
            .report("proxy_settings", result, PROXY_CONFIG)
            .flatten(),
    });
    if let (Some(setup), Some(state)) = (&custom, &state) {
        let control = state.join("ctl.sock");
        if let Some(target) = checks.report("proxy_upstream", setup.target(state), PROXY_CONFIG) {
            writeln!(checks.output, "proxy_target: {} via {target}", setup.origin).unwrap();
        }
        if let Some(Some(warning)) = checks.report(
            "proxy_socket_path",
            setup.access_warning(state),
            PROXY_CONFIG,
        ) {
            writeln!(checks.output, "proxy_socket_path: warning: {warning}").unwrap();
        }
        if setup.uses_tcp() {
            writeln!(checks.output, "proxy_tcp: warning: {}", proxy::TCP_RISK).unwrap();
        }
        let ready = async {
            ensure!(running.is_some(), GATEWAY);
            ensure!(
                proxy::status_at(&control).await?.as_ref() == Some(setup),
                PROXY_LISTENER
            );
            Ok(())
        }
        .await;
        if checks
            .report("proxy_listener", ready, PROXY_LISTENER)
            .is_some()
        {
            checks.report(
                "proxy_https_probe",
                async {
                    plugin::verify_proxy_url(
                        &setup.origin,
                        dist.as_deref().context(FRONTEND)?,
                        &control,
                    )
                    .await
                }
                .await,
                PROXY_VERIFY,
            );
        }
    }
    let saved_cli = state
        .as_deref()
        .is_some_and(crate::serve_cli::saved_on_macos);
    if let Some(state) = state
        .as_ref()
        .filter(|_| !saved_cli && (custom.is_some() || lan_enabled))
    {
        // Tailscale is optional when LAN or a custom domain is active.
        let have_serve = match plugin::ServeAddressConfig::load(&get) {
            Ok(serve) => plugin::lookup_listener(&serve, &state.join("http.sock"))
                .await
                .ok()
                .flatten()
                .is_some(),
            Err(_) => false,
        };
        if !have_serve {
            let path = if custom.is_some() {
                "a proxy path"
            } else {
                "the LAN path"
            };
            writeln!(
                checks.output,
                "tailscale_serve: not detected (optional with {path})"
            )
            .unwrap();
            return checks;
        }
    }

    let serve = checks.report(
        "tailscale_settings",
        plugin::ServeAddressConfig::load(&get),
        CONFIG,
    );
    if let Some(serve) = &serve {
        let disabled = running.as_deref().and_then(|status| {
            status
                .lines()
                .find(|line| line.starts_with("Serve CLI: disabled"))
        });
        if let Some(line) = disabled {
            checks.failed = true;
            writeln!(checks.output, "{line}").unwrap();
        }
        let cli = match crate::serve_cli::Cli::select_for_setup(serve, state.as_deref()) {
            Ok(cli) => cli,
            Err(error) => {
                checks.report::<()>("tailscale_cli", Err(error), TS_CLI);
                if saved_cli && disabled.is_none() {
                    writeln!(
                        checks.output,
                        "tailscale_loopback: warning: saved Serve CLI settings found. {}",
                        crate::serve_cli::UNAVAILABLE_RISK
                    )
                    .unwrap();
                }
                return checks;
            }
        };
        if let Some(cli) = cli {
            writeln!(
                checks.output,
                "tailscale_mode: {}; CLI: {:?}",
                crate::serve_cli::MODE,
                cli.path()
            )
            .unwrap();
            writeln!(
                checks.output,
                "tailscale_loopback: warning: {}",
                crate::serve_cli::RISK
            )
            .unwrap();
            let plan = checks.report(
                "tailscale_cli",
                async { cli.plan(state.as_deref().context(STATE)?, serve.port).await }.await,
                TS_CLI,
            );
            if let Some(plan) = plan {
                let configured = checks
                    .report(
                        "tailscale_serve",
                        if plan.update.is_none() {
                            Ok(())
                        } else {
                            Err(TS_ROUTE.into())
                        },
                        TS_ROUTE,
                    )
                    .is_some();
                if configured && disabled.is_none() {
                    checks.report(
                        "tailscale_https_probe",
                        async {
                            ensure!(running.is_some(), GATEWAY);
                            plugin::verify_serve_cli_url(
                                &plan.endpoint,
                                dist.as_deref().context(FRONTEND)?,
                                &state.as_deref().context(STATE)?.join("ctl.sock"),
                            )
                            .await
                        }
                        .await,
                        TS_VERIFY,
                    );
                }
            }
            return checks;
        }
    }
    let status = checks.report(
        "tailscale_localapi",
        async { plugin::tailscale_status(&serve.as_ref().context(TS_LOCAL)?.local).await }.await,
        TS_LOCAL,
    );
    checks.report(
        "tailscale_login",
        (|| {
            ensure!(
                status.as_ref().context(TS_LOCAL)?.backend_state == "Running",
                TS_LOGIN
            );
            Ok(())
        })(),
        TS_LOGIN,
    );
    let host = checks.report(
        "tailscale_https",
        (|| {
            let status = status.as_ref().context(TS_LOCAL)?;
            let host = plugin::tailscale_host(status)?;
            plugin::check_https(status, &host)?;
            Ok(host)
        })(),
        TS_HTTPS,
    );
    let plan = checks.report(
        "tailscale_serve_port",
        async {
            plugin::serve_plan(
                serve.as_ref().context(TS_CONFIG)?,
                &state.as_ref().context(STATE)?.join("http.sock"),
                status.as_ref().context(TS_LOCAL)?,
                host.context(TS_HTTPS)?,
            )
            .await
        }
        .await,
        TS_PORT,
    );
    let mut https_verified = false;
    if let Some(plan) = plan {
        if checks
            .report(
                "tailscale_serve",
                if plan.update.is_none() {
                    Ok(())
                } else {
                    Err(TS_ROUTE.into())
                },
                TS_ROUTE,
            )
            .is_some()
        {
            https_verified = checks
                .report(
                    "tailscale_https_probe",
                    async {
                        ensure!(running.is_some(), GATEWAY);
                        verify(
                            &plan.endpoint,
                            dist.as_deref().context(FRONTEND)?,
                            &state.as_ref().context(STATE)?.join("ctl.sock"),
                        )
                        .await
                    }
                    .await,
                    TS_VERIFY,
                )
                .is_some();
        }
    }
    let permission =
        async { plugin::check_serve_write(&serve.as_ref().context(TS_LOCAL)?.local).await }.await;
    checks.serve_permission(permission, https_verified);
    checks
}
