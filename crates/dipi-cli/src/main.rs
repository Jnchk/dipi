#[cfg(unix)]
use dipi_cli::backend;
use dipi_cli::cli::{CliArgs, VERSION, help_text, parse_args};
use dipi_cli::modes;
use dipi_cli::runtime;
#[cfg(unix)]
use dipi_cli::server;
#[cfg(unix)]
use dipi_cli::tui;
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::Arc;

fn main() {
    dipi_ai::install_crypto_provider();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to create Tokio runtime");
    let code = runtime.block_on(async_main());
    std::process::exit(code);
}

async fn async_main() -> i32 {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.first().map(|s| s.as_str()) == Some("gui") {
        eprintln!("Error: the desktop GUI has been removed. Use `dipi` for the terminal UI.");
        return 1;
    }
    if raw_args.first().map(|s| s.as_str()) == Some("serve") {
        #[cfg(unix)]
        {
            return server::run_serve(&raw_args[1..]).await;
        }
        #[cfg(not(unix))]
        {
            eprintln!(
                "Error: `dipi serve` (Unix socket daemon) is not available on Windows yet. Use `-p` / `--mode json` / `--mode rpc`, or connect a remote client to a Unix/Linux `dipi serve --http` endpoint."
            );
            return 1;
        }
    }
    let args = parse_args(&raw_args);
    if !args.diagnostics.is_empty() {
        let mut has_error = false;
        for (level, message) in &args.diagnostics {
            if level == "error" {
                has_error = true;
                eprintln!("Error: {message}");
            } else if level == "warning" {
                eprintln!("Warning: {message}");
            }
        }
        if has_error {
            return 1;
        }
    }
    if args.help {
        println!("{}", help_text());
        return 0;
    }
    if args.version {
        println!("{VERSION}");
        return 0;
    }
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Error: cannot determine current directory: {e}");
            return 1;
        }
    };
    if args.mode.as_deref() == Some("rpc") && !args.file_args.is_empty() {
        eprintln!("Error: @file arguments are not supported in RPC mode");
        return 1;
    }
    if args.fork.is_some()
        && (args.session.is_some() || args.continue_session || args.resume || args.no_session)
    {
        eprintln!(
            "Error: --fork cannot be combined with --session, --continue, --resume, or --no-session"
        );
        return 1;
    }
    if args.session_id.is_some() && (args.session.is_some() || args.continue_session || args.resume)
    {
        eprintln!("Error: --session-id cannot be combined with --session, --continue, or --resume");
        return 1;
    }
    if args.provider.is_some() && args.model.is_none() {
        eprintln!("Error: --provider requires --model");
        return 1;
    }
    if args.api_key.is_some() && args.model.is_none() && args.models.is_none() {
        eprintln!("Error: --api-key requires a model selected through --model or --models");
        return 1;
    }

    if let Some(export_input) = &args.export {
        let input_path =
            dipi_core::config::normalize_path(std::path::Path::new(export_input), &cwd);
        let agent_dir = resolve_agent_dir(&args, &cwd);
        let manager =
            match dipi_core::session::SessionManager::open(&input_path, &agent_dir, None, false) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("Error: {e}");
                    return 1;
                }
            };
        let output = args
            .messages
            .first()
            .map(|m| dipi_core::config::normalize_path(std::path::Path::new(m), &cwd));
        match dipi_core::session::export_session_html(&manager, output.as_deref()) {
            Ok(path) => {
                println!("Exported to: {}", path.display());
                return 0;
            }
            Err(e) => {
                eprintln!("Error: {e}");
                return 1;
            }
        }
    }

    if let Some(search) = &args.list_models {
        let agent_dir = resolve_agent_dir(&args, &cwd);
        let registry =
            dipi_core::model_registry::ModelRegistry::load(&agent_dir, &cwd, args.api_key.clone());
        for line in registry.list_model_lines(search.as_deref()) {
            println!("{line}");
        }
        return 0;
    }

    // Resolve app mode before reading stdin.
    let stdin_tty = modes::stdin_is_tty();
    let stdout_tty = modes::stdout_is_tty();
    let app_mode = if args.mode.as_deref() == Some("rpc") {
        "rpc"
    } else if args.mode.as_deref() == Some("json") {
        "json"
    } else if args.print || !stdin_tty || !stdout_tty {
        "print"
    } else {
        "interactive"
    };

    // Interactive TUI is a thin client of an external dipi serve daemon; it
    // never spawns a server process or falls back to an embedded session.
    if app_mode == "interactive" {
        #[cfg(unix)]
        {
            let plan = match modes::build_prompt_plan(
                args.messages.clone(),
                &args.file_args,
                None,
                &cwd,
            ) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error: {e}");
                    return 1;
                }
            };
            let socket = backend::default_socket_path();
            let explicit_session = args.continue_session
                || args.resume
                || args.session.is_some()
                || args.session_id.is_some()
                || args.fork.is_some()
                || args.no_session
                || args.name.is_some();
            let has_initial_prompt =
                plan.initial_message.is_some() || !plan.additional_messages.is_empty();
            let attached = explicit_session || has_initial_prompt;
            let init = if attached {
                backend::connect_remote_session(&args, &cwd, &socket).await
            } else {
                backend::connect_remote_unattached(&args, &cwd, &socket).await
            };
            let init = match init {
                Ok(init) => init,
                Err(e) => {
                    eprintln!("Error: {e}");
                    return 1;
                }
            };
            for diag in &init.diagnostics {
                eprintln!("Warning: {diag}");
            }
            return tui::run_tui(init.backend, plan, attached, cwd).await;
        }
        #[cfg(not(unix))]
        {
            eprintln!(
                "Error: the terminal TUI is not available on Windows yet. Use `-p` / `--mode json` / `--mode rpc`, or connect a remote client to a Unix/Linux `dipi serve --http` endpoint."
            );
            return 1;
        }
    }

    let setup = match runtime::setup(&args, cwd.clone()).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error: {e}");
            return 1;
        }
    };
    for diag in &setup.diagnostics {
        eprintln!("Warning: {diag}");
    }
    let session = setup.session;

    // Apply initial session name without emitting an event before protocol startup.
    if let Some(name) = &args.name {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            let mut manager = session.session.lock().await;
            let _ = manager.append_session_info(Some(trimmed));
        }
    }

    // Provide protocol-safe stdout for RPC/JSON; warnings already went to stderr.
    match app_mode {
        "rpc" => modes::run_rpc_mode(session).await,
        "json" | "print" => {
            let stdin_content = if app_mode == "json" || app_mode == "print" {
                modes::read_piped_stdin()
            } else {
                None
            };
            let plan = match modes::build_prompt_plan(
                args.messages.clone(),
                &args.file_args,
                stdin_content,
                &cwd,
            ) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error: {e}");
                    return 1;
                }
            };
            if app_mode == "json" {
                modes::run_json_mode(session, plan).await
            } else {
                modes::run_print_mode(session, plan).await
            }
        }
        _ => 1,
    }
}

fn resolve_agent_dir(args: &CliArgs, cwd: &std::path::Path) -> PathBuf {
    if let Some(dir) = &args.agent_dir {
        dipi_core::config::normalize_path(dir, cwd)
    } else if let Some(env) = std::env::var_os("PI_CODING_AGENT_DIR") {
        dipi_core::config::normalize_path(std::path::Path::new(&env), cwd)
    } else {
        dipi_core::config::default_agent_dir()
    }
}

#[cfg(unix)]
#[allow(dead_code)]
fn _unused(_: Arc<()>) {}
