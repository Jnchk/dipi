use crate::config::{Settings, tool_pattern_match};
use dipi_ai::ToolDefinition;
use dipi_tools::{Tool, ToolContext, ToolResult, UpdateCallback, all_builtin_tools};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone)]
pub struct ToolRegistry {
    pub builtins: HashMap<String, Arc<dyn Tool>>,
    pub order: Vec<String>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        let mut builtins = HashMap::new();
        let mut order = Vec::new();
        for tool in all_builtin_tools() {
            let name = tool.name().to_string();
            order.push(name.clone());
            builtins.insert(name, Arc::from(tool));
        }
        Self { builtins, order }
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.builtins.get(name).cloned()
    }

    pub fn tool_definition(&self, name: &str) -> Option<ToolDefinition> {
        self.get(name).map(|tool| ToolDefinition {
            name: tool.name().to_string(),
            description: tool.description().to_string(),
            parameters: tool.parameters(),
        })
    }

    pub fn tool_snippets(
        &self,
        active: &[String],
        mcp_descriptions: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for name in active {
            if let Some(tool) = self.get(name) {
                map.insert(name.clone(), tool.prompt_snippet().to_string());
            } else if let Some(desc) = mcp_descriptions.get(name) {
                let snippet = desc
                    .lines()
                    .next()
                    .unwrap_or(desc)
                    .chars()
                    .take(120)
                    .collect::<String>();
                map.insert(name.clone(), snippet);
            }
        }
        map
    }

    pub fn tool_guidelines(&self, active: &[String]) -> BTreeMap<String, Vec<String>> {
        let mut map = BTreeMap::new();
        for name in active {
            if let Some(tool) = self.get(name) {
                let guidelines = tool.guidelines();
                if !guidelines.is_empty() {
                    map.insert(name.clone(), guidelines);
                }
            }
        }
        map
    }

    pub async fn execute(
        &self,
        name: &str,
        args: serde_json::Value,
        ctx: &ToolContext,
        cancel: dipi_ai::CancelToken,
        on_update: Option<UpdateCallback>,
    ) -> ToolResult {
        let Some(tool) = self.get(name) else {
            return ToolResult::error(format!("Tool {name} not found"));
        };
        if cancel.is_cancelled() {
            return ToolResult::error("Operation aborted");
        }
        let prepared = tool.prepare_arguments(args);
        match tool.execute(prepared, ctx, cancel, on_update).await {
            Ok(mut result) => {
                if result.details.is_none() && result.is_error {
                    result.details = Some(serde_json::json!({}));
                }
                result
            }
            Err(err) => ToolResult::error(err),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ToolSelection {
    pub builtin_active: Vec<String>,
    pub mcp_active: Vec<String>,
    pub all_declared: Vec<String>,
}

pub struct ToolSelectionInput<'a> {
    pub settings: &'a Settings,
    pub cli_tools: Option<&'a [String]>,
    pub exclude_tools: Option<&'a [String]>,
    pub no_builtin_tools: bool,
    pub no_tools: bool,
    pub mcp_tools: &'a [String],
}

pub fn resolve_tool_selection(input: ToolSelectionInput<'_>) -> ToolSelection {
    if input.no_tools {
        return ToolSelection::default();
    }
    let registry = ToolRegistry::new();
    let all_builtin_names = registry.order.clone();
    let mut builtin_active = settings_default_tools(input.settings, &all_builtin_names);
    let mut mcp_active: Vec<String> = input.mcp_tools.to_vec();
    let mut mcp_filtered = false;

    if let Some(entries) = input.cli_tools {
        let entries: Vec<String> = entries
            .iter()
            .flat_map(|s| s.split(','))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let has_mcp = entries
            .iter()
            .any(|e| e.trim_start_matches(['+', '-']).starts_with("mcp__"));
        if has_mcp {
            mcp_filtered = true;
        }
        let only_modifiers = entries
            .iter()
            .all(|e| e.starts_with('+') || e.starts_with('-'));
        if only_modifiers {
            apply_tool_modifiers(&entries, &all_builtin_names, &mut builtin_active);
            if has_mcp {
                apply_mcp_entries(&entries, input.mcp_tools, &mut mcp_active);
            }
        } else {
            let plain: Vec<String> = entries
                .iter()
                .filter(|e| !e.starts_with('+') && !e.starts_with('-'))
                .cloned()
                .collect();
            let mut new_builtin = Vec::new();
            for entry in &plain {
                for name in &all_builtin_names {
                    if tool_pattern_match(entry, name) && !new_builtin.contains(name) {
                        new_builtin.push(name.clone());
                    }
                }
            }
            builtin_active = new_builtin;
            apply_tool_modifiers(&entries, &all_builtin_names, &mut builtin_active);
            if has_mcp {
                apply_mcp_entries(&entries, input.mcp_tools, &mut mcp_active);
            }
        }
        if !mcp_filtered {
            mcp_active = input.mcp_tools.to_vec();
        }
    }
    if input.no_builtin_tools {
        builtin_active.clear();
    }
    if let Some(excludes) = input.exclude_tools {
        let patterns: Vec<String> = excludes
            .iter()
            .flat_map(|s| s.split(','))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        builtin_active.retain(|name| !patterns.iter().any(|p| tool_pattern_match(p, name)));
        mcp_active.retain(|name| !patterns.iter().any(|p| tool_pattern_match(p, name)));
    }
    // Dedupe preserving order.
    let mut seen = HashSet::new();
    builtin_active.retain(|n| seen.insert(n.clone()));
    let mut seen_mcp = HashSet::new();
    mcp_active.retain(|n| seen_mcp.insert(n.clone()));
    let mut all_declared = builtin_active.clone();
    all_declared.extend(mcp_active.iter().cloned());
    ToolSelection {
        builtin_active,
        mcp_active,
        all_declared,
    }
}

fn settings_default_tools(settings: &Settings, all_builtins: &[String]) -> Vec<String> {
    let inherited: Vec<String> = vec![
        "read".into(),
        "bash".into(),
        "edit".into(),
        "write".into(),
        "cd".into(),
        "ask_user".into(),
        "mcp_get_prompt".into(),
    ];
    let Some(entries) = settings.default_tools.as_deref() else {
        return inherited;
    };
    let has_plain = entries
        .iter()
        .any(|e| !e.starts_with('+') && !e.starts_with('-'));
    let expand = |pattern: &str| -> Vec<String> {
        if pattern.contains('*') {
            all_builtins
                .iter()
                .filter(|name| tool_pattern_match(pattern, name))
                .cloned()
                .collect()
        } else if all_builtins.iter().any(|n| n == pattern) {
            vec![pattern.to_string()]
        } else {
            Vec::new()
        }
    };
    let mut list = if has_plain {
        let mut out = Vec::new();
        for entry in entries
            .iter()
            .filter(|e| !e.starts_with('+') && !e.starts_with('-'))
        {
            for name in expand(entry) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        out
    } else {
        inherited
    };
    for entry in entries {
        if let Some(pattern) = entry.strip_prefix('+') {
            for name in expand(pattern) {
                if !list.contains(&name) {
                    list.push(name);
                }
            }
        } else if let Some(pattern) = entry.strip_prefix('-') {
            if pattern.contains('*') {
                list.retain(|name| !tool_pattern_match(pattern, name));
            } else {
                list.retain(|name| name != pattern);
            }
        }
    }
    list
}

fn apply_tool_modifiers(entries: &[String], all_builtins: &[String], active: &mut Vec<String>) {
    for entry in entries {
        if let Some(name) = entry.strip_prefix('+') {
            if name.contains('*') {
                for b in all_builtins {
                    if tool_pattern_match(name, b) && !active.contains(b) {
                        active.push(b.clone());
                    }
                }
            } else if all_builtins.contains(&name.to_string()) && !active.iter().any(|a| a == name)
            {
                active.push(name.to_string());
            }
        } else if let Some(name) = entry.strip_prefix('-') {
            if name.contains('*') {
                active.retain(|a| !tool_pattern_match(name, a));
            } else {
                active.retain(|a| a != name);
            }
        }
    }
}

fn apply_mcp_entries(entries: &[String], all_mcp: &[String], active: &mut Vec<String>) {
    let has_plain = entries
        .iter()
        .any(|entry| !entry.starts_with('+') && !entry.starts_with('-'));
    let plain_mcp_patterns: Vec<&str> = entries
        .iter()
        .filter(|entry| !entry.starts_with('+') && !entry.starts_with('-'))
        .map(String::as_str)
        .filter(|entry| entry.starts_with("mcp__"))
        .collect();
    *active = if has_plain && !plain_mcp_patterns.is_empty() {
        all_mcp
            .iter()
            .filter(|name| {
                plain_mcp_patterns
                    .iter()
                    .any(|pattern| tool_pattern_match(pattern, name))
            })
            .cloned()
            .collect()
    } else {
        all_mcp.to_vec()
    };
    for entry in entries {
        if let Some(pattern) = entry.strip_prefix('+') {
            if pattern.starts_with("mcp__") {
                for name in all_mcp {
                    if tool_pattern_match(pattern, name) && !active.contains(name) {
                        active.push(name.clone());
                    }
                }
            }
        } else if let Some(pattern) = entry.strip_prefix('-') {
            if pattern.starts_with("mcp__") {
                active.retain(|name| !tool_pattern_match(pattern, name));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_tools_are_registered_but_not_enabled_by_default() {
        let registry = ToolRegistry::new();
        for name in dipi_tools::session::SESSION_TOOL_NAMES {
            assert!(registry.order.iter().any(|n| n == name), "missing {name}");
        }
        let settings = Settings::default();
        let mcp: Vec<String> = Vec::new();
        let selection = resolve_tool_selection(ToolSelectionInput {
            settings: &settings,
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: false,
            no_tools: false,
            mcp_tools: &mcp,
        });
        assert!(
            !selection
                .builtin_active
                .iter()
                .any(|n| n.starts_with("session_")),
            "session tools must be off by default: {:?}",
            selection.builtin_active
        );
        let enabled_settings = Settings {
            default_tools: Some(vec!["+session_*".into()]),
            ..Default::default()
        };
        let selection = resolve_tool_selection(ToolSelectionInput {
            settings: &enabled_settings,
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: false,
            no_tools: false,
            mcp_tools: &mcp,
        });
        for name in dipi_tools::session::SESSION_TOOL_NAMES {
            assert!(
                selection.builtin_active.iter().any(|n| n == name),
                "explicitly enabled tool missing: {name}"
            );
        }
    }
    #[test]
    fn mcp_tool_modifiers_select_and_remove_only_matching_tools() {
        let mcp = vec![
            "mcp__foo__a".to_string(),
            "mcp__foo__b".to_string(),
            "mcp__bar__c".to_string(),
        ];
        let selection = resolve_tool_selection(ToolSelectionInput {
            settings: &Settings::default(),
            cli_tools: Some(&["mcp__foo__a".to_string(), "+session_*".to_string()]),
            exclude_tools: None,
            no_builtin_tools: false,
            no_tools: false,
            mcp_tools: &mcp,
        });
        assert_eq!(selection.mcp_active, vec!["mcp__foo__a".to_string()]);
        assert!(
            selection
                .builtin_active
                .iter()
                .any(|name| name == "session_send")
        );
        assert!(
            !selection
                .mcp_active
                .iter()
                .any(|name| name.starts_with("mcp__bar__"))
        );

        let selection = resolve_tool_selection(ToolSelectionInput {
            settings: &Settings::default(),
            cli_tools: Some(&["-mcp__foo__*".to_string()]),
            exclude_tools: None,
            no_builtin_tools: false,
            no_tools: false,
            mcp_tools: &mcp,
        });
        assert_eq!(selection.mcp_active, vec!["mcp__bar__c".to_string()]);
    }
}
