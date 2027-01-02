use dipi_client::backend;
use dipi_client::cli::{CliArgs, VERSION, help_text, parse_args};
use dipi_client::modes;
use dipi_client::tui_config::{load_or_create_tui_config, resolve_remote_token};
use dipi_tui as tui;
use std::path::PathBuf;
use std::time::Duration;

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
    if raw_args.first().map(|s| s.as_str()) == Some("doctor") {
        return dipi_cli::doctor::run_doctor(&raw_args[1..]).await;
    }
    if raw_args.first().map(|s| s.as_str()) == Some("serve") {
        return dipi_serve::run_serve(&raw_args[1..]).await;
    }
    let args = parse_args(&raw_args);
    if !args.diagnostics.is_empty() {
        let mut has_error = false;
        for (level, message) in &args.diagnostics {
            if level == "error" {
                has_error = true;
                eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(message));
            } else if level == "warning" {
                eprintln!("Warning: {}", dipi_ai::redact::redact_sensitive(message));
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
    let early_agent_dir = resolve_agent_dir(&args, &cwd);
    dipi_client::debug_log::init_global(Some(&early_agent_dir), args.verbose);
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
        let manager = match dipi_session::SessionManager::open(&input_path, &agent_dir, None, false)
        {
            Ok(m) => m,
            Err(e) => {
                eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
                return 1;
            }
        };
        let output = args
            .messages
            .first()
            .map(|m| dipi_core::config::normalize_path(std::path::Path::new(m), &cwd));
        match dipi_session::export_session_html(&manager, output.as_deref()) {
            Ok(path) => {
                println!("Exported to: {}", path.display());
                return 0;
            }
            Err(e) => {
                eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
                return 1;
            }
        }
    }

    if let Some(search) = &args.list_models {
        let agent_dir = resolve_agent_dir(&args, &cwd);
        let mut registry =
            dipi_core::model_registry::ModelRegistry::load(&agent_dir, args.api_key.clone());
        if let Some(patterns) = &args.models {
            registry.filter_models(patterns);
        }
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

    // Interactive TUI is a thin client of an external dipi serve daemon. It
    // connects to a configured remote host or the local endpoint and, when
    // tui.json allows it, auto-starts a local daemon if none is listening.
    if app_mode == "interactive" {
        let plan =
            match modes::build_prompt_plan(args.messages.clone(), &args.file_args, None, &cwd) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
                    return 1;
                }
            };
        let agent_dir = resolve_agent_dir(&args, &cwd);
        let (tui_config, config_diags) = load_or_create_tui_config(&agent_dir);
        for diag in &config_diags {
            eprintln!("Warning: {}", dipi_ai::redact::redact_sensitive(diag));
        }
        let socket = backend::default_socket_path();
        let host = tui_config.effective_host(args.host.as_deref());
        let (token, token_diags) = resolve_remote_token(
            args.token.as_deref(),
            std::env::var("DIPI_SERVE_TOKEN").ok().as_deref(),
            tui_config.token.as_deref(),
        );
        for diag in &token_diags {
            eprintln!("Warning: {}", dipi_ai::redact::redact_sensitive(diag));
        }
        let auto_local = tui_config.should_auto_start_local(host.is_some());
        let reconnect = tui::TuiReconnect {
            args: args.clone(),
            cwd: cwd.clone(),
            host: host.clone(),
            socket: socket.clone(),
            token: token.clone(),
            agent_dir: agent_dir.clone(),
            auto_start_serve: auto_local,
        };
        if let Some(host) = host.as_deref()
            && let Err(e) = dipi_client::ws::parse_host_url(host)
        {
            eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
            return 1;
        }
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
        if let Some(host) = host.as_deref() {
            if auto_local
                && backend::try_connect_local(&socket).await.is_none()
                && let Err(e) = backend::start_local_serve(&socket, Some(&agent_dir))
            {
                eprintln!("Warning: {}", dipi_ai::redact::redact_sensitive(&e));
            }
            let init = if attached {
                backend::connect_remote_host_session(&args, &cwd, host, token.as_deref()).await
            } else {
                backend::connect_remote_host_unattached(&args, &cwd, host, token.as_deref()).await
            };
            let init = match init {
                Ok(init) => init,
                Err(e) => {
                    eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
                    return 1;
                }
            };
            for diag in &init.diagnostics {
                eprintln!("Warning: {}", dipi_ai::redact::redact_sensitive(diag));
            }
            return tui::run_tui(
                init.backend,
                plan,
                attached,
                cwd,
                agent_dir,
                Some(reconnect),
            )
            .await;
        }
        if auto_local && backend::try_connect_local(&socket).await.is_none() {
            if let Err(e) = backend::start_local_serve(&socket, Some(&agent_dir)) {
                eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
                return 1;
            }
            if !backend::wait_for_local_serve(&socket, Duration::from_secs(10)).await {
                eprintln!(
                    "Error: failed to start dipi serve automatically at {} (run `dipi serve` manually or disable autoStartServe in tui.json)",
                    socket.display()
                );
                return 1;
            }
        }
        let init = if attached {
            backend::connect_remote_session(&args, &cwd, &socket).await
        } else {
            backend::connect_remote_unattached(&args, &cwd, &socket).await
        };
        let init = match init {
            Ok(init) => init,
            Err(e) => {
                if !auto_local {
                    eprintln!(
                        "Error: {} (autoStartServe is disabled in tui.json)",
                        dipi_ai::redact::redact_sensitive(&e)
                    );
                } else {
                    eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
                }
                return 1;
            }
        };
        for diag in &init.diagnostics {
            eprintln!("Warning: {}", dipi_ai::redact::redact_sensitive(diag));
        }
        return tui::run_tui(
            init.backend,
            plan,
            attached,
            cwd,
            agent_dir,
            Some(reconnect),
        )
        .await;
    }

    let setup = match dipi_hub::runtime::setup(&args, cwd.clone()).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
            return 1;
        }
    };
    for diag in &setup.diagnostics {
        eprintln!("Warning: {}", dipi_ai::redact::redact_sensitive(diag));
    }
    let session = setup.session;

    // Apply initial session name without emitting an event before protocol startup.
    if let Some(name) = &args.name {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            let result = {
                let mut manager = session.session.lock().await;
                manager.append_session_info(Some(trimmed)).map(|_| ())
            };
            if let Err(e) = result {
                eprintln!(
                    "Error: failed to persist session name: {}",
                    dipi_ai::redact::redact_sensitive(&e)
                );
                return 1;
            }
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
                    eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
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
    } else if let Some(env) = std::env::var_os("DIPI_AGENT_DIR") {
        dipi_core::config::normalize_path(std::path::Path::new(&env), cwd)
    } else {
        dipi_core::config::default_agent_dir()
    }
}
