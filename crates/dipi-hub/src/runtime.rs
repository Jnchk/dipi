use dipi_ai::types::ThinkingLevel;
use dipi_client::cli::CliArgs;
use dipi_core::agent::{AgentSession, AgentSessionConfig, EventBus};
use dipi_core::config::{AppPaths, Settings, load_settings, normalize_path};
use dipi_core::context::{ResourceLoader, ResourceLoaderOptions, resolve_prompt_arg};
use dipi_core::extensions::NoopExtensionHost;
use dipi_core::model_registry::ModelRegistry;
use dipi_core::tools_registry::resolve_tool_selection;
use dipi_mcp::{McpManager, load_mcp_config, resolve_servers};
use dipi_session::{SessionManager, find_most_recent_session, resolve_session_path};
use dipi_skills::resolve_path as resolve_skill_path;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct SetupOutput {
    pub session: Arc<AgentSession>,
    pub diagnostics: Vec<String>,
}

fn resolve_settings_paths(
    paths: Option<&Vec<String>>,
    cwd: &Path,
    agent_dir: &Path,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(list) = paths {
        for raw in list {
            let p = PathBuf::from(raw);
            let candidate = if p.is_absolute() {
                p
            } else if raw.starts_with("~/") || raw.starts_with("~\\") || raw == "~" {
                resolve_skill_path(&p, cwd)
            } else if cwd.join(&p).exists() {
                cwd.join(&p)
            } else if agent_dir.join(&p).exists() {
                agent_dir.join(&p)
            } else {
                cwd.join(&p)
            };
            out.push(candidate);
        }
    }
    out
}

fn find_session_by_id(
    agent_dir: &Path,
    custom_session_dir: Option<&Path>,
    cwd: &Path,
    id: &str,
) -> Option<PathBuf> {
    // Exact ID lookup among session files in the current/default storage and all agent sessions.
    let candidates = resolve_session_path(id, agent_dir, custom_session_dir, cwd);
    if let Some(path) = candidates
        && let Some(info) = dipi_session::parse_session_info(&path)
        && info.id == id
    {
        return Some(path);
    }
    let dirs = if let Some(custom) = custom_session_dir {
        vec![custom.to_path_buf()]
    } else {
        vec![agent_dir.join("sessions")]
    };
    for dir in dirs {
        for path in dipi_session::list_session_files(&dir) {
            if let Some(info) = dipi_session::parse_session_info(&path)
                && info.id == id
            {
                return Some(path);
            }
        }
    }
    None
}

fn thinking_from_session(session: &SessionManager) -> Option<ThinkingLevel> {
    let path = session.build_path(None);
    for entry in path.iter().rev() {
        if entry.kind == "thinking_level_change"
            && let Some(level) = entry
                .get_str("thinkingLevel")
                .and_then(ThinkingLevel::parse)
        {
            return Some(level);
        }
    }
    session
        .header
        .extra
        .get("thinkingLevel")
        .and_then(|v| v.as_str())
        .and_then(ThinkingLevel::parse)
}

pub async fn setup(args: &CliArgs, cwd: PathBuf) -> Result<SetupOutput, String> {
    let mut diagnostics = Vec::new();
    let cwd = normalize_path(&cwd, &cwd);
    let agent_dir = if let Some(dir) = &args.agent_dir {
        normalize_path(dir, &cwd)
    } else if let Some(env) = std::env::var_os("DIPI_AGENT_DIR") {
        normalize_path(Path::new(&env), &cwd)
    } else {
        dipi_core::config::default_agent_dir()
    };
    let include_project = !args.no_approve;
    let (settings, settings_diags): (Settings, Vec<String>) =
        load_settings(&agent_dir, &cwd, include_project);
    diagnostics.extend(settings_diags);

    // Custom session directory precedence: CLI > env > setting.
    let custom_session_dir: Option<PathBuf> = if let Some(dir) = &args.session_dir {
        Some(normalize_path(dir, &cwd))
    } else if let Some(env) = std::env::var_os("DIPI_SESSION_DIR") {
        Some(normalize_path(Path::new(&env), &cwd))
    } else {
        settings
            .session_dir
            .as_ref()
            .map(|dir| normalize_path(Path::new(dir), &cwd))
    };

    // Session selection.
    let mut session = if args.no_session {
        SessionManager::create(
            &cwd,
            &agent_dir,
            None,
            false,
            args.session_id.as_deref(),
            None,
        )?
    } else if let Some(fork_query) = &args.fork {
        let source =
            resolve_session_path(fork_query, &agent_dir, custom_session_dir.as_deref(), &cwd)
                .ok_or_else(|| format!("Cannot fork: session not found: {fork_query}"))?;
        SessionManager::fork_from_file(
            &source,
            &cwd,
            &agent_dir,
            custom_session_dir.as_deref(),
            args.session_id.as_deref(),
        )?
    } else if let Some(query) = &args.session {
        let path = resolve_session_path(query, &agent_dir, custom_session_dir.as_deref(), &cwd)
            .ok_or_else(|| format!("Session not found: {query}"))?;
        SessionManager::open(&path, &agent_dir, custom_session_dir.as_deref(), true)?
    } else if let Some(id) = &args.session_id {
        if let Some(path) = find_session_by_id(&agent_dir, custom_session_dir.as_deref(), &cwd, id)
        {
            SessionManager::open(&path, &agent_dir, custom_session_dir.as_deref(), true)?
        } else {
            SessionManager::create(
                &cwd,
                &agent_dir,
                custom_session_dir.as_deref(),
                true,
                Some(id),
                None,
            )?
        }
    } else if args.continue_session || args.resume {
        if let Some(path) =
            find_most_recent_session(&agent_dir, custom_session_dir.as_deref(), &cwd)
        {
            SessionManager::open(&path, &agent_dir, custom_session_dir.as_deref(), true)?
        } else {
            SessionManager::create(
                &cwd,
                &agent_dir,
                custom_session_dir.as_deref(),
                true,
                None,
                None,
            )?
        }
    } else {
        SessionManager::create(
            &cwd,
            &agent_dir,
            custom_session_dir.as_deref(),
            true,
            None,
            None,
        )?
    };

    let session_cwd = session.cwd.clone();
    let mut registry = ModelRegistry::load(&agent_dir, args.api_key.clone());
    if let Some(patterns) = &args.models {
        registry.filter_models(patterns);
    }
    let registry = Arc::new(registry);
    diagnostics.extend(registry.diagnostics.clone());

    let context = session.build_session_context(None);
    let mut model_from_selection = None;
    let mut cli_model_thinking: Option<ThinkingLevel> = None;
    if let Some(pattern) = &args.model {
        let (model, thinking) = registry.resolve_model(args.provider.as_deref(), Some(pattern))?;
        cli_model_thinking = thinking;
        model_from_selection = Some(model);
    } else if let Some(provider) = &args.provider {
        model_from_selection = Some(registry.resolve_model(Some(provider), None)?.0);
    } else if let Some((provider, model_id)) = &context.model {
        if let Some(model) = registry.find(provider, model_id) {
            model_from_selection = Some(model);
        } else {
            diagnostics.push(format!(
                "Could not restore model {provider}/{model_id}. Using default model."
            ));
        }
    }
    let model = match model_from_selection {
        Some(model) => model,
        None => registry.default_model_with_settings(&settings, None)?,
    };
    let thinking = if let Some(level) = args.thinking {
        level
    } else if let Some(level) = cli_model_thinking {
        level
    } else if let Some(level) = thinking_from_session(&session) {
        level
    } else {
        dipi_core::model_registry::resolve_session_model_settings(&settings, &model)
    };
    let thinking = model.clamp_thinking(thinking);

    // Resource loader.
    let mut skill_paths: Vec<PathBuf> =
        resolve_settings_paths(settings.skills.as_ref(), &session_cwd, &agent_dir);
    for p in &args.skills {
        skill_paths.push(resolve_skill_path(p, &session_cwd));
    }
    let mut prompt_paths: Vec<PathBuf> =
        resolve_settings_paths(settings.prompts.as_ref(), &session_cwd, &agent_dir);
    for p in &args.prompt_templates {
        prompt_paths.push(resolve_skill_path(p, &session_cwd));
    }
    let append_prompts: Vec<String> = args
        .append_system_prompt
        .iter()
        .map(|v| resolve_prompt_arg(v, &session_cwd))
        .collect();
    let system_override = args
        .system_prompt
        .as_ref()
        .map(|v| resolve_prompt_arg(v, &session_cwd));
    let resource_loader = ResourceLoader::new(ResourceLoaderOptions {
        cwd: session_cwd.clone(),
        agent_dir: agent_dir.clone(),
        include_context_files: !args.no_context_files,
        include_skills: !args.no_skills,
        include_prompt_templates: !args.no_prompt_templates,
        include_project,
        skill_paths,
        prompt_paths,
        extra_append_system_prompt: append_prompts,
        system_prompt_override: system_override,
    });
    for diag in &resource_loader.resources.skill_diagnostics {
        diagnostics.push(format!("{}: {}", diag.path.display(), diag.message));
    }

    // MCP servers.
    let mcp_manager: Arc<McpManager> = if args.no_mcp {
        Arc::new(McpManager::default())
    } else {
        let loaded = load_mcp_config(&agent_dir, &session_cwd, include_project);
        diagnostics.extend(loaded.diagnostics.clone());
        let (servers, resolve_diags) = resolve_servers(&loaded, &session_cwd, &BTreeMap::new());
        diagnostics.extend(resolve_diags);
        let manager = McpManager::connect_all(&servers).await;
        diagnostics.extend(manager.diagnostics.clone());
        Arc::new(manager)
    };

    let mcp_tool_names: Vec<String> = mcp_manager
        .tools
        .iter()
        .map(|t| t.exposed_name.clone())
        .collect();
    let selection = resolve_tool_selection(dipi_core::tools_registry::ToolSelectionInput {
        settings: &settings,
        cli_tools: args.tools.as_deref(),
        exclude_tools: args.exclude_tools.as_deref(),
        no_builtin_tools: args.no_builtin_tools,
        no_tools: args.no_tools,
        mcp_tools: &mcp_tool_names,
    });

    // Make sure session storage path reflects settings.agent_dir if opened session has custom dir semantics.
    let paths = AppPaths {
        agent_dir: agent_dir.clone(),
        cwd: session_cwd,
        session_dir: custom_session_dir,
        no_session: args.no_session,
    };
    let agent = AgentSession::new(AgentSessionConfig {
        paths,
        settings,
        registry,
        resources: resource_loader,
        session: std::mem::replace(
            &mut session,
            SessionManager::create(&cwd, &agent_dir, None, false, None, None)?,
        ),
        model,
        thinking_level: thinking,
        mcp: mcp_manager,
        selection,
        events: EventBus::default(),
        extensions: Arc::new(NoopExtensionHost),
        cli_tools: args.tools.clone(),
        exclude_tools: args.exclude_tools.clone(),
        no_builtin_tools: args.no_builtin_tools,
        no_tools: args.no_tools,
        no_mcp: args.no_mcp,
    })
    .await;
    agent.refresh_system_message().await?;
    let diagnostics = diagnostics
        .into_iter()
        .map(|d| dipi_ai::redact::redact_sensitive(&d))
        .collect();
    Ok(SetupOutput {
        session: agent,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_session_by_id_ignores_symlink_loops_and_finds_nested_sessions() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let session =
            SessionManager::create(&cwd, &agent_dir, None, true, Some("abc123"), None).unwrap();
        let expected = session.session_file.clone().unwrap();
        #[cfg(unix)]
        {
            let sessions_dir = agent_dir.join("sessions");
            std::os::unix::fs::symlink(&sessions_dir, sessions_dir.join("loop")).unwrap();
        }
        let found = find_session_by_id(&agent_dir, None, &cwd, "abc123").expect("session path");
        assert_eq!(found, expected);
    }
}

#[cfg(test)]
mod exact_id_tests {
    use super::*;

    #[test]
    fn explicit_session_id_lookup_rejects_prefix_matches() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("project");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let session =
            SessionManager::create(&cwd, &agent_dir, None, true, Some("abc123"), None).unwrap();
        let expected = session.session_file.clone().unwrap();
        assert!(find_session_by_id(&agent_dir, None, &cwd, "abc").is_none());
        assert_eq!(
            find_session_by_id(&agent_dir, None, &cwd, "abc123"),
            Some(expected)
        );
    }
}
