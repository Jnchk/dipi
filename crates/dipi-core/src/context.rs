use crate::config::expand_tilde;
use dipi_ai::types::{Model, SystemMessage, now_ms};
use dipi_skills::{
    LoadSkillsOptions, LoadSkillsResult, PromptTemplate, Skill, expand_prompt_template,
    expand_skill_command, format_skills_for_prompt, load_prompt_templates, load_skills,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ContextFile {
    pub path: PathBuf,
    pub content: String,
}

#[derive(Debug, Clone, Default)]
pub struct ResourceLoaderOptions {
    pub cwd: PathBuf,
    pub agent_dir: PathBuf,
    pub include_context_files: bool,
    pub include_skills: bool,
    pub include_prompt_templates: bool,
    pub include_project: bool,
    pub skill_paths: Vec<PathBuf>,
    pub prompt_paths: Vec<PathBuf>,
    pub extra_append_system_prompt: Vec<String>,
    pub system_prompt_override: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedResources {
    pub context_files: Vec<ContextFile>,
    pub skills: Vec<Skill>,
    pub skill_diagnostics: Vec<dipi_skills::Diagnostic>,
    pub prompt_templates: Vec<PromptTemplate>,
    pub system_prompt_override: Option<String>,
    pub append_system_prompt: Option<String>,
}

pub struct ResourceLoader {
    pub options: ResourceLoaderOptions,
    pub resources: LoadedResources,
}

impl ResourceLoader {
    pub fn new(options: ResourceLoaderOptions) -> Self {
        let mut loader = Self {
            options,
            resources: LoadedResources::default(),
        };
        loader.reload();
        loader
    }

    pub fn reload(&mut self) {
        let mut resources = LoadedResources::default();
        if self.options.include_context_files {
            resources.context_files = load_context_files(
                &self.options.agent_dir,
                &self.options.cwd,
                self.options.include_project,
            );
        }
        if self.options.include_skills {
            let result: LoadSkillsResult = load_skills(&LoadSkillsOptions {
                cwd: self.options.cwd.clone(),
                agent_dir: self.options.agent_dir.clone(),
                skill_paths: self.options.skill_paths.clone(),
                include_defaults: true,
                include_project: self.options.include_project,
            });
            resources.skills = result.skills;
            resources.skill_diagnostics = result.diagnostics;
        }
        if self.options.include_prompt_templates {
            resources.prompt_templates = load_prompt_templates(
                &self.options.cwd,
                &self.options.agent_dir,
                &self.options.prompt_paths,
                true,
                self.options.include_project,
            );
        }
        // SYSTEM.md / APPEND_SYSTEM.md: project file takes precedence over agent-dir file.
        let mut system_paths = Vec::new();
        if self.options.include_project {
            system_paths.push(self.options.cwd.join(".dipi").join("SYSTEM.md"));
        }
        system_paths.push(self.options.agent_dir.join("SYSTEM.md"));
        let mut system = read_first_nonempty(&system_paths);
        if let Some(override_prompt) = &self.options.system_prompt_override {
            system = Some(resolve_prompt_arg(override_prompt, &self.options.cwd));
        }
        resources.system_prompt_override = system;
        let mut append_parts = Vec::new();
        let project_append = self.options.include_project.then(|| {
            std::fs::read_to_string(self.options.cwd.join(".dipi").join("APPEND_SYSTEM.md")).ok()
        });
        if let Some(Some(project_append)) = project_append {
            append_parts.push(project_append);
        } else if let Ok(agent_append) =
            std::fs::read_to_string(self.options.agent_dir.join("APPEND_SYSTEM.md"))
        {
            append_parts.push(agent_append);
        }
        append_parts.extend(self.options.extra_append_system_prompt.iter().cloned());
        let append = append_parts
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        resources.append_system_prompt = if append.is_empty() {
            None
        } else {
            Some(append)
        };
        self.resources = resources;
    }

    pub fn skills(&self) -> &[Skill] {
        &self.resources.skills
    }

    pub fn prompt_templates(&self) -> &[PromptTemplate] {
        &self.resources.prompt_templates
    }

    pub fn expand_input(&self, text: &str) -> String {
        // Built-in commands are dispatched before this. Skills win over prompt
        // templates with the same name (ponytail-style installs ship both), and
        // the command list emits skills first so the TUI tags them `[skill]`.
        if let Some(expanded) = expand_skill_command(&self.resources.skills, text) {
            return expanded;
        }
        expand_prompt_template(text, &self.resources.prompt_templates)
    }

    pub fn commands_json(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for skill in &self.resources.skills {
            out.push(json!({
                "name": skill.name,
                "description": skill.description,
                "source": "skill",
                "sourceInfo": {
                    "path": skill.file_path.to_string_lossy(),
                    "source": "local",
                    "scope": skill.scope,
                    "origin": "top-level"
                }
            }));
        }
        for template in &self.resources.prompt_templates {
            out.push(json!({
                "name": template.name,
                "description": template.description,
                "source": "prompt",
                "sourceInfo": {
                    "path": template.file_path.to_string_lossy(),
                    "source": "local",
                    "scope": template.scope,
                    "origin": "top-level"
                }
            }));
        }
        out
    }

    pub fn skill_lines_for_prompt(&self, selected_tools: &[String]) -> Option<String> {
        let reader = if selected_tools.iter().any(|t| t == "read") {
            Some("read")
        } else if selected_tools.iter().any(|t| t == "bash") {
            Some("bash")
        } else {
            None
        }?;
        if self.resources.skills.is_empty() {
            return None;
        }
        let text = format_skills_for_prompt(&self.resources.skills, reader);
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    }
}

fn read_first_nonempty(paths: &[PathBuf]) -> Option<String> {
    for path in paths {
        if let Ok(content) = std::fs::read_to_string(path)
            && !content.trim().is_empty()
        {
            return Some(content);
        }
    }
    None
}

fn find_in_dir(dir: &Path) -> Option<PathBuf> {
    for name in [
        "AGENTS.override.md",
        "AGENTS.md",
        "AGENTS.MD",
        "CLAUDE.md",
        "CLAUDE.MD",
    ] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn load_context_files(agent_dir: &Path, cwd: &Path, include_project: bool) -> Vec<ContextFile> {
    let mut files = Vec::new();
    if let Some(path) = find_in_dir(agent_dir)
        && let Ok(content) = std::fs::read_to_string(&path)
        && !content.trim().is_empty()
    {
        files.push(ContextFile { path, content });
    }
    if !include_project {
        return files;
    }
    // Working directory and ancestors, root first so more specific files come later.
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut current = Some(cwd.to_path_buf());
    while let Some(dir) = current {
        dirs.push(dir.clone());
        current = dir.parent().map(|p| p.to_path_buf());
    }
    dirs.reverse();
    for dir in dirs {
        if dir == agent_dir {
            continue;
        }
        if let Some(path) = find_in_dir(&dir)
            && let Ok(content) = std::fs::read_to_string(&path)
            && !content.trim().is_empty()
            && !files.iter().any(|f| f.path == path)
        {
            files.push(ContextFile { path, content });
        }
    }
    files
}

pub fn render_project_context(files: &[ContextFile]) -> String {
    let mut lines = vec!["Project-specific instructions and guidelines:".to_string()];
    for file in files {
        lines.push(format!(
            "<project_instructions path=\"{}\">\n{}\n</project_instructions>",
            dipi_ai::util::escape_xml(&file.path.to_string_lossy()),
            file.content
        ));
    }
    lines.join("\n\n")
}

pub fn build_rules(
    selected_tools: &[String],
    guidelines_by_tool: &BTreeMap<String, Vec<String>>,
) -> String {
    let mut rules: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |rule: String| {
        let normalized = rule.trim().to_string();
        if normalized.is_empty() || !seen.insert(normalized.clone()) {
            return;
        }
        rules.push(normalized);
    };
    let has_bash = selected_tools.iter().any(|t| t == "bash");
    let has_powershell = selected_tools.iter().any(|t| t == "powershell");
    let has_grep = selected_tools.iter().any(|t| t == "grep");
    let has_find = selected_tools.iter().any(|t| t == "find");
    let has_ls = selected_tools.iter().any(|t| t == "ls");
    if (has_bash || has_powershell) && !has_grep && !has_find && !has_ls {
        if has_bash && has_powershell {
            add("Use bash or PowerShell for file operations like listing, searching, and finding files".into());
        } else if has_powershell {
            add(
                "Use PowerShell for file operations like listing, searching, and finding files"
                    .into(),
            );
        } else {
            add("Use bash for file operations like ls, rg, find".into());
        }
    }
    for name in selected_tools {
        if let Some(list) = guidelines_by_tool.get(name) {
            for rule in list {
                add(rule.clone());
            }
        }
    }
    add("Be concise in your responses".into());
    add("Show file paths clearly when working with files".into());
    rules
        .into_iter()
        .map(|r| format!("- {r}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct SystemPromptInput<'a> {
    pub cwd: &'a Path,
    pub selected_tools: &'a [String],
    pub tool_snippets: &'a BTreeMap<String, String>,
    pub tool_guidelines: &'a BTreeMap<String, Vec<String>>,
    pub resources: &'a LoadedResources,
    pub model: Option<&'a Model>,
    pub mcp_section: Option<String>,
}

/// Build SystemMessage sections in the standard ordered shape.
pub fn build_system_prompt(input: &SystemPromptInput<'_>) -> SystemMessage {
    let mut raw: Vec<(String, String)> = Vec::new();
    let custom = input.resources.system_prompt_override.clone();
    if let Some(custom) = custom {
        raw.push(("preamble".into(), custom));
    } else {
        raw.push((
            "preamble".into(),
            "You are a coding assistant running inside dipi, a coding agent harness. Help users inspect files, run commands, and modify code.".into(),
        ));
        let visible_tools: Vec<&String> = input
            .selected_tools
            .iter()
            .filter(|name| input.tool_snippets.contains_key(*name))
            .collect();
        let tools = if visible_tools.is_empty() {
            "(none)".to_string()
        } else {
            visible_tools
                .iter()
                .map(|name| format!("- {name}: {}", input.tool_snippets[*name]))
                .collect::<Vec<_>>()
                .join("\n")
        };
        raw.push((
            "tools".into(),
            format!("{tools}\n\nAdditional tools may be available."),
        ));
        raw.push((
            "rules".into(),
            build_rules(input.selected_tools, input.tool_guidelines),
        ));
        raw.push((
            "docs".into(),
            "dipi documentation (read only when the user asks about the harness itself, its SDK, extensions, themes, skills, or TUI):\n- Use the local project documentation if present; this is the dipi coding agent.".into(),
        ));
    }
    if let Some(append) = &input.resources.append_system_prompt {
        raw.push(("addendum".into(), append.clone()));
    }
    if !input.resources.context_files.is_empty() {
        raw.push((
            "project_context".into(),
            render_project_context(&input.resources.context_files),
        ));
    }
    if let Some(skills) = skills_prompt_for(input.resources, input.selected_tools) {
        raw.push(("skills".into(), skills));
    }
    if let Some(mcp) = &input.mcp_section
        && !mcp.trim().is_empty()
    {
        raw.push(("mcp_servers".into(), mcp.clone()));
    }
    if let Some(model) = input.model {
        let details = if model.name == model.id {
            format!("provider: {}", model.provider)
        } else {
            format!("id: {}, provider: {}", model.id, model.provider)
        };
        raw.push((
            "model".into(),
            format!("You are powered by the model {} ({details}).", model.name),
        ));
    }
    raw.push(("cwd".into(), input.cwd.to_string_lossy().replace('\\', "/")));

    let mut sections = Map::new();
    for (name, content) in raw {
        let value = if name == "preamble" {
            content
        } else {
            format!("<{name}>\n{content}\n</{name}>")
        };
        sections.insert(name, Value::String(value));
    }
    SystemMessage {
        content: Some(Value::String(String::new())),
        sections: Some(sections),
        tools_added: None,
        tools_removed: None,
        timestamp: now_ms(),
    }
}

fn skills_prompt_for(resources: &LoadedResources, selected_tools: &[String]) -> Option<String> {
    if resources.skills.is_empty() {
        return None;
    }
    let reader = if selected_tools.iter().any(|t| t == "read") {
        Some("read")
    } else if selected_tools.iter().any(|t| t == "bash") {
        Some("bash")
    } else {
        None
    }?;
    let text = format_skills_for_prompt(&resources.skills, reader);
    if text.trim().is_empty() {
        None
    } else {
        Some(text.trim().to_string())
    }
}

pub fn system_prompt_text(message: &SystemMessage) -> String {
    crate::messages::system_message_text(message)
}

/// Resolve CLI `--system-prompt` / `--append-system-prompt` file-or-text.
pub fn resolve_prompt_arg(value: &str, cwd: &Path) -> String {
    let candidate = if Path::new(value).is_absolute() {
        PathBuf::from(value)
    } else {
        cwd.join(expand_tilde(Path::new(value)))
    };
    if candidate.is_file()
        && let Ok(content) = std::fs::read_to_string(&candidate)
    {
        return content;
    }
    value.to_string()
}

pub fn make_system_message(
    system_prompt_override: Option<&str>,
    sections: Map<String, Value>,
) -> SystemMessage {
    match system_prompt_override {
        Some(text) => SystemMessage::with_text(text),
        None => SystemMessage {
            content: Some(Value::String(String::new())),
            sections: Some(sections),
            tools_added: None,
            tools_removed: None,
            timestamp: now_ms(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_context_escapes_path_attributes() {
        let rendered = render_project_context(&[ContextFile {
            path: PathBuf::from(r#"C:\tmp\a&b<"c>.md"#),
            content: "body".into(),
        }]);
        assert!(
            rendered.contains("<project_instructions path=\"C:\\tmp\\a&amp;b&lt;&quot;c&gt;.md\">"),
            "{rendered}"
        );
        assert!(!rendered.contains("a&b<\""), "{rendered}");
    }

    #[test]
    fn context_files_system_prompt_and_skills() {
        let root = std::env::temp_dir().join(format!(
            "dipi-context-test-{}-{}",
            std::process::id(),
            dipi_ai::now_ms()
        ));
        let agent_dir = root.join("agent");
        let cwd = root.join("project");
        std::fs::create_dir_all(agent_dir.join("skills/user-skill")).unwrap();
        std::fs::create_dir_all(cwd.join(".dipi/skills/proj-skill")).unwrap();
        std::fs::create_dir_all(cwd.join("sub")).unwrap();
        std::fs::write(agent_dir.join("AGENTS.md"), "AGENT INSTRUCTIONS").unwrap();
        std::fs::write(cwd.join("AGENTS.md"), "PROJECT AGENTS").unwrap();
        std::fs::write(cwd.join("AGENTS.override.md"), "PROJECT OVERRIDE").unwrap();
        std::fs::write(agent_dir.join("SYSTEM.md"), "CUSTOM SYSTEM PROMPT").unwrap();
        std::fs::write(agent_dir.join("APPEND_SYSTEM.md"), "APPENDED RULE").unwrap();
        std::fs::write(
            agent_dir.join("skills/user-skill/SKILL.md"),
            "---\nname: user-skill\ndescription: User skill description\n---\nUser skill body",
        )
        .unwrap();
        std::fs::write(
            cwd.join(".dipi/skills/proj-skill/SKILL.md"),
            "---\nname: proj-skill\ndescription: Project skill description\ndisable-model-invocation: false\n---\nProject skill body",
        )
        .unwrap();
        std::fs::create_dir_all(agent_dir.join("prompts")).unwrap();
        std::fs::write(
            agent_dir.join("prompts/greet.md"),
            "---\ndescription: Greet someone\n---\nHello $1 from $@",
        )
        .unwrap();
        std::fs::write(
            agent_dir.join("prompts/user-skill.md"),
            "---\ndescription: Template duplicate\n---\nTemplate body",
        )
        .unwrap();
        let mut loader = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            include_context_files: true,
            include_skills: true,
            include_prompt_templates: true,
            include_project: true,
            ..Default::default()
        });
        assert_eq!(loader.resources.skills.len(), 2);
        let expanded = loader.expand_input("/greet Alice Bob");
        assert_eq!(expanded, "Hello Alice from Alice Bob");
        let skill_expanded = loader.expand_input("/user-skill with args");
        assert!(skill_expanded.contains("<skill name=\"user-skill\""));
        assert!(skill_expanded.contains("User skill body"));
        assert!(skill_expanded.ends_with("with args"));
        let commands = loader.commands_json();
        let user_skill = commands
            .iter()
            .find(|c| c.get("name").and_then(|v| v.as_str()) == Some("user-skill"))
            .unwrap();
        assert_eq!(user_skill["source"], "skill");
        let mut snippets = BTreeMap::new();
        snippets.insert("read".into(), "Read file contents".into());
        let mut guidelines = BTreeMap::new();
        guidelines.insert("read".into(), vec!["Use read.".into()]);
        let selected = vec!["read".to_string(), "bash".to_string()];
        let model = dipi_ai::models::builtin_models()
            .into_iter()
            .next()
            .unwrap();
        let prompt = build_system_prompt(&SystemPromptInput {
            cwd: &cwd,
            selected_tools: &selected,
            tool_snippets: &snippets,
            tool_guidelines: &guidelines,
            resources: &loader.resources,
            model: Some(&model),
            mcp_section: Some("- mock: mock server".into()),
        });
        let text = crate::messages::system_message_text(&prompt);
        assert!(text.starts_with("CUSTOM SYSTEM PROMPT"));
        assert!(text.contains("APPENDED RULE"));
        assert!(text.contains("PROJECT OVERRIDE"));
        assert!(!text.contains("PROJECT AGENTS"));
        assert!(text.contains("AGENT INSTRUCTIONS"));
        assert!(text.contains("<name>user-skill</name>"));
        assert!(text.contains("<name>proj-skill</name>"));
        assert!(text.contains("<cwd>"));
        assert!(text.contains("<mcp_servers>"));
        // Disable model invocation excludes from prompt but keeps /skill command.
        let mut res = loader.resources.clone();
        res.skills[0].disable_model_invocation = true;
        let prompt2 = build_system_prompt(&SystemPromptInput {
            cwd: &cwd,
            selected_tools: &selected,
            tool_snippets: &snippets,
            tool_guidelines: &guidelines,
            resources: &res,
            model: None,
            mcp_section: None,
        });
        let text2 = crate::messages::system_message_text(&prompt2);
        assert!(!text2.contains("<name>user-skill</name>"));
        assert!(text2.contains("<name>proj-skill</name>"));
        let _ = std::fs::remove_dir_all(root);
        let _ = &mut loader;
    }

    #[test]
    fn include_project_false_excludes_project_resources() {
        let root = std::env::temp_dir().join(format!(
            "dipi-context-no-project-{}-{}",
            std::process::id(),
            dipi_ai::now_ms()
        ));
        let agent_dir = root.join("agent");
        let cwd = root.join("project");
        std::fs::create_dir_all(agent_dir.join("skills/user-skill")).unwrap();
        std::fs::create_dir_all(agent_dir.join("prompts")).unwrap();
        std::fs::create_dir_all(cwd.join(".dipi/skills/proj-skill")).unwrap();
        std::fs::create_dir_all(cwd.join(".dipi/prompts")).unwrap();
        std::fs::write(agent_dir.join("AGENTS.md"), "AGENT CONTEXT").unwrap();
        std::fs::write(cwd.join("AGENTS.md"), "PROJECT CONTEXT").unwrap();
        std::fs::write(agent_dir.join("SYSTEM.md"), "AGENT SYSTEM").unwrap();
        std::fs::write(agent_dir.join("APPEND_SYSTEM.md"), "AGENT APPEND").unwrap();
        std::fs::write(cwd.join(".dipi/SYSTEM.md"), "PROJECT SYSTEM").unwrap();
        std::fs::write(cwd.join(".dipi/APPEND_SYSTEM.md"), "PROJECT APPEND").unwrap();
        std::fs::write(
            agent_dir.join("skills/user-skill/SKILL.md"),
            "---\nname: user-skill\ndescription: User skill\n---\nUser body",
        )
        .unwrap();
        std::fs::write(
            cwd.join(".dipi/skills/proj-skill/SKILL.md"),
            "---\nname: proj-skill\ndescription: Project skill\n---\nProject body",
        )
        .unwrap();
        std::fs::write(
            agent_dir.join("prompts/user.md"),
            "---\ndescription: User prompt\n---\nuser",
        )
        .unwrap();
        std::fs::write(
            cwd.join(".dipi/prompts/proj.md"),
            "---\ndescription: Project prompt\n---\nproj",
        )
        .unwrap();
        let loader = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            include_context_files: true,
            include_skills: true,
            include_prompt_templates: true,
            include_project: false,
            ..Default::default()
        });
        let r = &loader.resources;
        assert!(r.skills.iter().any(|s| s.name == "user-skill"));
        assert!(!r.skills.iter().any(|s| s.name == "proj-skill"));
        assert!(r.prompt_templates.iter().any(|t| t.name == "user"));
        assert!(!r.prompt_templates.iter().any(|t| t.name == "proj"));
        assert_eq!(r.system_prompt_override.as_deref(), Some("AGENT SYSTEM"));
        assert_eq!(r.append_system_prompt.as_deref(), Some("AGENT APPEND"));
        assert_eq!(r.context_files.len(), 1);
        assert_eq!(r.context_files[0].content, "AGENT CONTEXT");

        let loader_with_project = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            include_context_files: true,
            include_skills: true,
            include_prompt_templates: true,
            include_project: true,
            ..Default::default()
        });
        let rp = &loader_with_project.resources;
        assert!(rp.skills.iter().any(|s| s.name == "proj-skill"));
        assert!(rp.prompt_templates.iter().any(|t| t.name == "proj"));
        assert_eq!(rp.system_prompt_override.as_deref(), Some("PROJECT SYSTEM"));
        assert_eq!(rp.append_system_prompt.as_deref(), Some("PROJECT APPEND"));
        assert!(
            rp.context_files
                .iter()
                .any(|f| f.content == "PROJECT CONTEXT")
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
