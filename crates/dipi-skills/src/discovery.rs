use super::*;

fn load_skill_from_file(
    file_path: &Path,
    source: &str,
    scope: &str,
) -> (Option<Skill>, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let is_declared = file_path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md");
    let raw = match fs::read_to_string(file_path) {
        Ok(s) => s,
        Err(e) => {
            diagnostics.push(Diagnostic {
                kind: "warning".into(),
                message: e.to_string(),
                path: file_path.to_path_buf(),
            });
            return (None, diagnostics);
        }
    };
    let (frontmatter, _body) = match parse_frontmatter(&raw) {
        Ok(v) => v,
        Err(e) => {
            if is_declared {
                diagnostics.push(Diagnostic {
                    kind: "warning".into(),
                    message: e.to_string(),
                    path: file_path.to_path_buf(),
                });
            }
            return (None, diagnostics);
        }
    };
    let description = frontmatter
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let has_description = !description.trim().is_empty();
    if !is_declared && !has_description {
        return (None, diagnostics);
    }
    for err in validate_description(&description) {
        diagnostics.push(Diagnostic {
            kind: "warning".into(),
            message: err,
            path: file_path.to_path_buf(),
        });
    }
    let parent_name = file_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("skill")
        .to_string();
    let name = frontmatter
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or(parent_name);
    for err in validate_name(&name) {
        diagnostics.push(Diagnostic {
            kind: "warning".into(),
            message: err,
            path: file_path.to_path_buf(),
        });
    }
    if !has_description {
        return (None, diagnostics);
    }
    let disable = frontmatter
        .get("disable-model-invocation")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    (
        Some(Skill {
            name,
            description,
            file_path: file_path.to_path_buf(),
            disable_model_invocation: disable,
            source: source.to_string(),
            scope: scope.to_string(),
        }),
        diagnostics,
    )
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn should_skip_entry(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules"
}

fn load_skills_from_dir_internal(
    dir: &Path,
    source: &str,
    scope: &str,
    include_root_files: bool,
    visited: &mut HashSet<PathBuf>,
    out: &mut LoadSkillsResult,
) {
    if !dir.exists() {
        return;
    }
    let canon = canonical(dir);
    if !visited.insert(canon) {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();

    // If this directory itself contains SKILL.md, it is a skill root and we do not recurse.
    for child in &children {
        if child.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
            let is_file = fs::metadata(child).map(|m| m.is_file()).unwrap_or(false)
                || !fs::metadata(child).map(|m| m.is_dir()).unwrap_or(false)
                    && fs::read_link(child).is_ok();
            if is_file {
                let (skill, diags) = load_skill_from_file(child, source, scope);
                if let Some(s) = skill {
                    out.skills.push(s);
                }
                out.diagnostics.extend(diags);
                return;
            }
        }
    }

    for child in children {
        let Some(name) = child
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
        else {
            continue;
        };
        if should_skip_entry(&name) {
            continue;
        }
        let meta = match fs::metadata(&child) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.is_dir() {
            let sub_canon = canonical(&child);
            if visited.contains(&sub_canon) {
                continue;
            }
            load_skills_from_dir_internal(&child, source, scope, false, visited, out);
        } else if meta.is_file() && include_root_files && name.ends_with(".md") {
            let (skill, diags) = load_skill_from_file(&child, source, scope);
            if let Some(s) = skill {
                out.skills.push(s);
            }
            out.diagnostics.extend(diags);
        }
    }
}

pub fn load_skills_from_dir(dir: &Path, source: &str, scope: &str) -> LoadSkillsResult {
    let mut out = LoadSkillsResult::default();
    let mut visited = HashSet::new();
    load_skills_from_dir_internal(dir, source, scope, true, &mut visited, &mut out);
    out
}

fn repo_root(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

fn agents_skill_dirs(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut current = Some(cwd.to_path_buf());
    let root = repo_root(cwd);
    while let Some(dir) = current {
        let candidate = dir.join(".agents").join("skills");
        if candidate.is_dir() {
            dirs.push(candidate);
        }
        if let Some(r) = &root
            && dir == *r
        {
            break;
        }
        current = dir.parent().map(|p| p.to_path_buf());
    }
    dirs
}

#[derive(Debug, Clone, Default)]
pub struct LoadSkillsOptions {
    pub cwd: PathBuf,
    pub agent_dir: PathBuf,
    pub skill_paths: Vec<PathBuf>,
    pub include_defaults: bool,
    pub include_project: bool,
}

pub fn load_skills(options: &LoadSkillsOptions) -> LoadSkillsResult {
    let cwd = options.cwd.clone();
    let agent_dir = options.agent_dir.clone();
    let skill_map = std::sync::Mutex::new(HashMap::<String, Skill>::new());
    let order = std::sync::Mutex::new(Vec::<String>::new());
    let real_paths = std::sync::Mutex::new(HashSet::<PathBuf>::new());
    let mut diagnostics = Vec::new();

    let add = |result: LoadSkillsResult, diagnostics: &mut Vec<Diagnostic>| {
        diagnostics.extend(result.diagnostics);
        for skill in result.skills {
            let real = canonical(&skill.file_path);
            if real_paths.lock().unwrap().contains(&real) {
                continue;
            }
            let mut map = skill_map.lock().unwrap();
            if let Some(existing) = map.get(&skill.name) {
                diagnostics.push(Diagnostic {
                    kind: "collision".into(),
                    message: format!("name \"{}\" collision", skill.name),
                    path: Path::new(&existing.file_path).to_path_buf(),
                });
                continue;
            }
            real_paths.lock().unwrap().insert(real);
            let skill_name = skill.name.clone();
            map.insert(skill_name.clone(), skill);
            order.lock().unwrap().push(skill_name);
        }
    };

    if options.include_defaults {
        add(
            load_skills_from_dir(&agent_dir.join("skills"), "user", "user"),
            &mut diagnostics,
        );
        if let Some(home) = dipi_ai::util::home_dir() {
            add(
                load_skills_from_dir(&home.join(".agents").join("skills"), "local", "user"),
                &mut diagnostics,
            );
        }
        if options.include_project {
            add(
                load_skills_from_dir(&cwd.join(".dipi").join("skills"), "project", "project"),
                &mut diagnostics,
            );
            for dir in agents_skill_dirs(&cwd) {
                add(
                    load_skills_from_dir(&dir, "local", "project"),
                    &mut diagnostics,
                );
            }
        }
    }

    for raw in &options.skill_paths {
        let resolved = resolve_path(raw, &cwd);
        if !resolved.exists() {
            diagnostics.push(Diagnostic {
                kind: "warning".into(),
                message: "skill path does not exist".into(),
                path: resolved,
            });
            continue;
        }
        let meta = match fs::metadata(&resolved) {
            Ok(m) => m,
            Err(e) => {
                diagnostics.push(Diagnostic {
                    kind: "warning".into(),
                    message: e.to_string(),
                    path: resolved,
                });
                continue;
            }
        };
        let source = if resolved.starts_with(agent_dir.join("skills")) {
            "user"
        } else if resolved.starts_with(cwd.join(".dipi").join("skills")) {
            "project"
        } else {
            "path"
        };
        let scope = match source {
            "user" => "user",
            "project" => "project",
            _ => "temporary",
        };
        if meta.is_dir() {
            add(
                load_skills_from_dir(&resolved, source, scope),
                &mut diagnostics,
            );
        } else if meta.is_file() && resolved.extension().and_then(|e| e.to_str()) == Some("md") {
            let (skill, diags) = load_skill_from_file(&resolved, source, scope);
            let result = LoadSkillsResult {
                skills: skill.into_iter().collect(),
                diagnostics: diags,
            };
            add(result, &mut diagnostics);
        } else {
            diagnostics.push(Diagnostic {
                kind: "warning".into(),
                message: "skill path is not a markdown file".into(),
                path: resolved,
            });
        }
    }

    let map = skill_map.into_inner().unwrap();
    let names = order.into_inner().unwrap();
    let skills = names
        .into_iter()
        .filter_map(|n| map.get(&n).cloned())
        .collect();
    LoadSkillsResult {
        skills,
        diagnostics,
    }
}
