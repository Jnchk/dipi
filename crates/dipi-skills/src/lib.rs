//! Skill discovery, frontmatter parsing, prompt formatting, and prompt templates.

use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_NAME_LENGTH: usize = 64;
pub const MAX_DESCRIPTION_LENGTH: usize = 1024;

#[derive(Debug, Clone, PartialEq)]

pub struct Skill {
    pub name: String,
    pub description: String,
    pub file_path: PathBuf,
    pub disable_model_invocation: bool,
    pub source: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct LoadSkillsResult {
    pub skills: Vec<Skill>,
    pub diagnostics: Vec<Diagnostic>,
}

mod discovery;
mod format;
mod frontmatter;
mod templates;

pub use discovery::{LoadSkillsOptions, load_skills, load_skills_from_dir};
pub use format::{escape_xml, expand_skill_command, format_skills_for_prompt, resolve_path};
pub use frontmatter::{
    extract_frontmatter, normalize_newlines, parse_frontmatter, parse_yaml_subset, strip_bom,
    strip_frontmatter, validate_description, validate_name,
};
pub use templates::{
    PromptTemplate, expand_prompt_template, load_prompt_templates, parse_command_args,
    substitute_args,
};

#[cfg(test)]
mod tests;
