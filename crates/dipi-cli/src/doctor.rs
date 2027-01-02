//! `dipi doctor`: environment, config, provider, MCP, serve, and terminal checks.

use dipi_client::backend;
use dipi_client::debug_log::DebugLogSink;
use dipi_client::local_ipc;
use dipi_client::terminal_caps::{ColorDepth, TerminalCapabilities};
use std::path::PathBuf;
use std::time::Duration;

fn doctor_help() -> &'static str {
    "dipi doctor - check local dipi configuration and environment

Usage:
  dipi doctor [--agent-dir <dir>] [--socket <path>]

Checks the agent config directory, settings/models config, default model and
provider credentials, MCP configuration, local serve endpoint/token file,
terminal capabilities, and debug logging status. Exits 0 when no checks fail.
"
}

fn color_depth_label(depth: ColorDepth) -> &'static str {
    match depth {
        ColorDepth::Mono => "mono",
        ColorDepth::Ansi16 => "16",
        ColorDepth::Ansi256 => "256",
        ColorDepth::TrueColor => "truecolor",
    }
}

pub async fn run_doctor(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{}", doctor_help());
        return 0;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut agent_dir: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--agent-dir" => {
                if i + 1 >= args.len() {
                    eprintln!("Error: --agent-dir requires a value");
                    return 1;
                }
                i += 1;
                agent_dir = Some(dipi_core::config::normalize_path(
                    std::path::Path::new(&args[i]),
                    &cwd,
                ));
            }
            "--socket" => {
                if i + 1 >= args.len() {
                    eprintln!("Error: --socket requires a value");
                    return 1;
                }
                i += 1;
                socket = Some(PathBuf::from(&args[i]));
            }
            other => {
                eprintln!("Error: unknown doctor option: {other}");
                return 1;
            }
        }
        i += 1;
    }
    let agent_dir = agent_dir
        .or_else(|| {
            dipi_core::config::env_path("DIPI_AGENT_DIR")
                .map(|raw| dipi_core::config::normalize_path(&raw, &cwd))
        })
        .unwrap_or_else(dipi_core::config::default_agent_dir);
    let socket = socket.unwrap_or_else(backend::default_socket_path);

    let mut failed = false;
    let line = |status: &str, message: String| {
        println!("[{status}] {message}");
    };

    // 1. Agent config directory.
    if !agent_dir.exists() {
        line(
            "warn",
            format!(
                "agent dir: {} (not found; created on first run)",
                agent_dir.display()
            ),
        );
    } else {
        let probe = agent_dir.join(format!(".dipi-doctor-probe-{}", std::process::id()));
        let writable = std::fs::write(&probe, b"ok").is_ok();
        let _ = std::fs::remove_file(&probe);
        if writable {
            line(
                "ok",
                format!("agent dir: {} (writable)", agent_dir.display()),
            );
        } else {
            failed = true;
            line(
                "fail",
                format!("agent dir: {} (not writable)", agent_dir.display()),
            );
        }
    }

    // 2. Settings + provider/model config.
    let (settings, settings_diags) = dipi_core::config::load_settings(&agent_dir, &cwd, false);
    if settings_diags.is_empty() {
        line(
            "ok",
            format!(
                "settings: {} (provider={}, model={})",
                agent_dir.join("settings.json").display(),
                settings.default_provider.as_deref().unwrap_or("default"),
                settings.default_model.as_deref().unwrap_or("default")
            ),
        );
    } else {
        failed = true;
        for diag in settings_diags {
            line(
                "fail",
                format!("settings: {}", dipi_ai::redact::redact_sensitive(&diag)),
            );
        }
    }
    let registry = dipi_core::model_registry::ModelRegistry::load(&agent_dir, None);
    for diag in &registry.diagnostics {
        failed = true;
        line(
            "fail",
            format!("models config: {}", dipi_ai::redact::redact_sensitive(diag)),
        );
    }
    match registry.default_model_with_settings(&settings, None) {
        Ok(model) => {
            line(
                "ok",
                format!(
                    "default model: {}/{} ({}) [{}]",
                    model.provider, model.id, model.name, model.api
                ),
            );
            match registry.resolve_for_stream(&model) {
                Ok(_) => line(
                    "ok",
                    format!("provider credentials: {} resolved", model.provider),
                ),
                Err(err) => {
                    failed = true;
                    line(
                        "fail",
                        format!(
                            "provider credentials: {}",
                            dipi_ai::redact::redact_sensitive(&err.message)
                        ),
                    );
                }
            }
        }
        Err(err) => {
            failed = true;
            line(
                "fail",
                format!("default model: {}", dipi_ai::redact::redact_sensitive(&err)),
            );
        }
    }

    // 3. MCP configuration (load plus value/reference resolution).
    let mcp = dipi_mcp::load_mcp_config(&agent_dir, &cwd, false);
    let (resolved_servers, mcp_diagnostics) =
        dipi_mcp::resolve_servers(&mcp, &cwd, &std::collections::BTreeMap::new());
    let enabled_servers: Vec<String> = mcp.servers.keys().cloned().collect();
    if mcp_diagnostics.is_empty() {
        let names: Vec<String> = resolved_servers
            .iter()
            .map(|server| server.name.clone())
            .collect();
        line(
            "ok",
            format!(
                "MCP: {} configured server(s){}",
                enabled_servers.len(),
                if names.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", names.join(", "))
                }
            ),
        );
    } else {
        failed = true;
        for diag in &mcp_diagnostics {
            line(
                "fail",
                format!("MCP: {}", dipi_ai::redact::redact_sensitive(diag)),
            );
        }
    }

    // 4. Local serve endpoint and token file.
    let token_path = local_ipc::token_path_for_socket(&socket);
    if token_path.exists() {
        line(
            "ok",
            format!("token file: {} (present)", token_path.display()),
        );
    } else {
        line(
            "info",
            format!(
                "token file: {} (not present; generated by `dipi serve --http` when no --token/DIPI_SERVE_TOKEN is set)",
                token_path.display()
            ),
        );
    }
    let connected =
        tokio::time::timeout(Duration::from_secs(2), backend::try_connect_local(&socket))
            .await
            .ok()
            .flatten()
            .is_some();
    if connected {
        line(
            "ok",
            format!("local serve: listening at {}", socket.display()),
        );
    } else {
        line(
            "warn",
            format!(
                "local serve: not running at {} (start with `dipi serve` or let the TUI auto-start it)",
                socket.display()
            ),
        );
    }

    // 5. Terminal capabilities and debug logging.
    let caps = TerminalCapabilities::detect_from_env();
    line(
        "ok",
        format!(
            "terminal: color={}, sync_output={}, bracketed_paste={}, mouse={}, osc52={}, osc8={}{}",
            color_depth_label(caps.color_depth),
            if caps.synchronized_output {
                "on"
            } else {
                "off"
            },
            if caps.bracketed_paste { "on" } else { "off" },
            if caps.mouse { "on" } else { "off" },
            if caps.osc52 { "on" } else { "off" },
            if caps.osc8 { "on" } else { "off" },
            if std::env::var("NO_COLOR").is_ok_and(|value| !value.is_empty()) {
                " (NO_COLOR)"
            } else {
                ""
            }
        ),
    );
    match DebugLogSink::from_env(Some(&agent_dir), false).target_description() {
        Some(location) => line("ok", format!("debug log: enabled -> {location}")),
        None => line(
            "info",
            format!(
                "debug log: disabled (set DIPI_DEBUG_LOG=1 for {}, `stderr`, or a file path)",
                agent_dir.join("logs").join("debug.jsonl").display()
            ),
        ),
    }

    if failed { 1 } else { 0 }
}
