use super::*;
#[cfg(unix)]
use std::os::unix::fs::symlink;

#[allow(dead_code)]
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "dipi-skills-test-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn empty_and_unclosed_frontmatter_do_not_panic() {
    let (yaml, body) = parse_frontmatter("---\n---\nbody\n").unwrap();
    assert_eq!(yaml.len(), 0);
    assert_eq!(body, "body");
    let (yaml, body) = parse_frontmatter("---\n---").unwrap();
    assert_eq!(yaml.len(), 0);
    assert_eq!(body, "");
    let (yaml, body) = parse_frontmatter("---\nname: x\nno closing").unwrap();
    assert!(yaml.is_empty());
    assert_eq!(body, "---\nname: x\nno closing");
    let (yaml, body) = parse_frontmatter("---").unwrap();
    assert!(yaml.is_empty());
    assert_eq!(body, "---");
}

#[test]
fn frontmatter_and_validation() {
    let (fm, body) = parse_frontmatter("---\nname: \"my-skill\"\ndescription: Hello world\ndisable-model-invocation: true\n---\nBody line\n").unwrap();
    assert_eq!(fm.get("name").unwrap(), "my-skill");
    assert_eq!(fm.get("description").unwrap(), "Hello world");
    assert_eq!(
        fm.get("disable-model-invocation").unwrap(),
        &Value::Bool(true)
    );
    assert_eq!(body, "Body line");
    assert!(
        validate_name("Good")
            .iter()
            .any(|e| e.contains("invalid characters"))
    );
    assert!(
        validate_name("bad--name")
            .iter()
            .any(|e| e.contains("consecutive"))
    );
    assert!(!validate_description("").is_empty());

    let (fm, _) = parse_frontmatter(
        r#"---
description: "line\nnext\t\"quoted\" back\\slash"
---
"#,
    )
    .unwrap();
    assert_eq!(
        fm.get("description").unwrap().as_str().unwrap(),
        "line\nnext\t\"quoted\" back\\slash"
    );
    let (fm, _) = parse_frontmatter(
        r#"---
description: "literal\\nstays"
---
"#,
    )
    .unwrap();
    assert_eq!(
        fm.get("description").unwrap().as_str().unwrap(),
        "literal\\nstays"
    );
}

#[test]
fn frontmatter_inline_comments_preserve_booleans_and_quotes() {
    let (fm, _) = parse_frontmatter(
        "---\nname: \"my-skill\" # quoted name\ndescription: \"Use carefully\" # important\ndisable-model-invocation: true # do not expose\nplain: value # trailing\nhashed: a#b\n---\nBody\n",
    )
    .unwrap();
    assert_eq!(fm.get("name").unwrap(), "my-skill");
    assert_eq!(fm.get("description").unwrap(), "Use carefully");
    assert_eq!(
        fm.get("disable-model-invocation").unwrap(),
        &Value::Bool(true)
    );
    assert_eq!(fm.get("plain").unwrap(), "value");
    assert_eq!(fm.get("hashed").unwrap(), "a#b");
}

#[cfg(unix)]
#[test]
fn discovery_symlinks_collisions_and_commands() {
    let root = temp_dir("discovery");
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    let external = root.join("external-skill");
    std::fs::create_dir_all(&external).unwrap();
    std::fs::write(
        external.join("SKILL.md"),
        "---\nname: ext\ndescription: External skill\n---\nExternal body",
    )
    .unwrap();
    let skills = agent_dir.join("skills");
    std::fs::create_dir_all(&skills).unwrap();
    symlink(&external, skills.join("ext-link")).unwrap();
    // duplicate name in another dir should lose and produce collision diagnostic
    let other = root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join("SKILL.md"),
        "---\nname: ext\ndescription: Duplicate\n---\nDup",
    )
    .unwrap();
    let res = load_skills(&LoadSkillsOptions {
        cwd: cwd.clone(),
        agent_dir: agent_dir.clone(),
        skill_paths: vec![other],
        include_defaults: true,
        include_project: true,
    });
    assert_eq!(res.skills.len(), 1);
    assert_eq!(res.skills[0].name, "ext");
    assert!(res.diagnostics.iter().any(|d| d.kind == "collision"));
    let expanded = expand_skill_command(&res.skills, "/ext do it").unwrap();
    assert!(expanded.contains("<skill name=\"ext\""));
    assert!(expanded.ends_with("do it"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn prompt_template_arg_substitution() {
    let args = parse_command_args("one \"two words\" 'three'");
    assert_eq!(args, vec!["one", "two words", "three"]);
    assert_eq!(
        substitute_args("$1 $2 $@", &args),
        "one two words one two words three"
    );
    assert_eq!(
        substitute_args("${1:-default} ${@:2}", &args),
        "one two words three"
    );
    assert_eq!(substitute_args("${9:-fallback}", &args), "fallback");
    assert_eq!(substitute_args("$0 ${0:-fallback}", &args), " fallback");
}

#[test]
fn loads_real_machine_skill_directory_read_only() {
    let Some(home) = dipi_ai::util::home_dir() else {
        return;
    };
    let agent_dir = home.join(".dipi");
    let skills_dir = agent_dir.join("skills");
    if !skills_dir.exists() {
        return;
    }
    let cwd = std::env::temp_dir();
    let result = load_skills(&LoadSkillsOptions {
        cwd,
        agent_dir,
        skill_paths: vec![],
        include_defaults: true,
        include_project: true,
    });
    // On this machine the user skill directory contains symlinked skill directories
    // (diagram-design, gorden-ppt-skill); at minimum loading must succeed without panics.
    assert!(
        result
            .skills
            .iter()
            .all(|s| !s.name.is_empty() && !s.description.is_empty())
    );
    if skills_dir.symlink_metadata().is_ok() {
        let has_entries = std::fs::read_dir(&skills_dir)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false);
        if has_entries {
            assert!(
                !result.skills.is_empty(),
                "expected symlinked machine skills to load: {:?}",
                result.diagnostics
            );
        }
    }
}

#[test]
fn skill_command_escapes_xml_attributes() {
    let mut path = std::env::temp_dir();
    path.push("evil\"<&>.md");
    let skill = Skill {
        name: "quote-skill".into(),
        description: "desc".into(),
        file_path: path.clone(),
        disable_model_invocation: false,
        source: "test".into(),
        scope: "temporary".into(),
    };
    let content = format!("# body{}\n", "");
    std::fs::write(
        &path,
        format!("---\nname: quote-skill\ndescription: desc\n---\n{content}"),
    )
    .unwrap();
    let expanded = expand_skill_command(&[skill], "/quote-skill arg").unwrap();
    assert!(
        expanded.contains("<skill name=\"quote-skill\""),
        "{expanded}"
    );
    assert!(expanded.contains("&quot;"), "{expanded}");
    assert!(expanded.contains("&lt;"), "{expanded}");
    assert!(expanded.contains("&amp;"), "{expanded}");
    assert!(!expanded.contains("evil\"<&>.md"), "{expanded}");
    let _ = std::fs::remove_file(&path);
}
