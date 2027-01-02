use super::*;

pub use dipi_ai::util::escape_xml;

/// Format available skills for the system prompt.
pub fn format_skills_for_prompt(skills: &[Skill], file_read_tool: &str) -> String {
    let visible: Vec<&Skill> = skills
        .iter()
        .filter(|s| !s.disable_model_invocation)
        .collect();
    if visible.is_empty() {
        return String::new();
    }
    let instruction = match file_read_tool {
        "read" => "Use the read tool to load a skill's file when the task matches its description.",
        "bash" => "Use bash to load a skill's file when the task matches its description.",
        _ => "Load a skill's file when the task matches its description.",
    };
    let mut lines = vec![
        "\n\nThe following skills provide specialized instructions for specific tasks.".to_string(),
        instruction.to_string(),
        "Resolve relative paths against the skill's directory (parent of SKILL.md). Use absolute paths in tool calls.".to_string(),
        String::new(),
        "<available_skills>".to_string(),
    ];
    for skill in visible {
        lines.push("  <skill>".into());
        lines.push(format!("    <name>{}</name>", escape_xml(&skill.name)));
        lines.push(format!(
            "    <description>{}</description>",
            escape_xml(&skill.description)
        ));
        lines.push(format!(
            "    <location>{}</location>",
            escape_xml(&skill.file_path.to_string_lossy())
        ));
        lines.push("  </skill>".into());
    }
    lines.push("</available_skills>".into());
    lines.join("\n")
}

/// Expand `~` and resolve relative to cwd.
pub fn resolve_path(path: impl AsRef<Path>, cwd: &Path) -> PathBuf {
    let expanded = dipi_ai::util::expand_tilde(path.as_ref());
    if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    }
}

/// Load the skill instructions for `/name [args]` invocation.
pub fn expand_skill_command(skills: &[Skill], input: &str) -> Option<String> {
    let trimmed = input.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(i) => (&rest[..i], rest[i..].trim()),
        None => (rest, ""),
    };
    let skill = skills.iter().find(|s| s.name == name)?;
    let raw = fs::read_to_string(&skill.file_path).ok()?;
    let content = strip_frontmatter(&raw);
    let mut block = format!(
        "<skill name=\"{}\" location=\"{}\">\n{}\n</skill>",
        escape_xml(&skill.name),
        escape_xml(&skill.file_path.to_string_lossy()),
        content
    );
    if !args.is_empty() {
        block.push_str("\n\n");
        block.push_str(args);
    }
    Some(block)
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn resolve_path_keeps_tilde_paths_inside_home() {
        let cwd = Path::new("/workspace/project");
        if let Some(home) = dipi_ai::util::home_dir() {
            assert_eq!(resolve_path("~//etc/passwd", cwd), home.join("etc/passwd"));
            assert_eq!(resolve_path("~", cwd), home);
            assert_eq!(resolve_path("~/notes", cwd), home.join("notes"));
        }
        assert_eq!(resolve_path("skills/demo", cwd), cwd.join("skills/demo"));
        assert_eq!(resolve_path("/abs/demo", cwd), PathBuf::from("/abs/demo"));
    }
}
