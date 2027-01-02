use crate::client::{
    CallToolResult, McpClient, McpPrompt, McpPromptResult, McpTool, call_result_to_content,
};
use crate::config::{ResolvedServer, ResolvedTransport};
use crate::naming::{create_mcp_tool_name, mcp_server_summary};
use dipi_ai::ContentBlock;
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct McpServerStatus {
    pub name: String,
    pub connected: bool,
    pub error: Option<String>,
    pub tool_count: usize,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub transport: String,
}

const MAX_PROMPT_INSTRUCTIONS_CHARS: usize = 4000;
const MAX_PROMPT_INSTRUCTIONS_LINES: usize = 80;

fn sanitize_prompt_label(text: &str, max_chars: usize) -> String {
    let redacted = dipi_ai::redact::redact_sensitive(text);
    let cleaned: String = redacted
        .chars()
        .map(|c| {
            if c.is_control() || c.is_whitespace() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated = joined.chars().count() > max_chars;
    let mut out: String = joined.chars().take(max_chars).collect();
    if truncated {
        out.push('…');
    }
    out
}

fn clean_prompt_text(text: &str, max_chars: usize, max_lines: usize) -> String {
    let redacted = dipi_ai::redact::redact_sensitive(text);
    let mut out = Vec::new();
    let mut truncated = false;
    for (idx, raw) in redacted.lines().enumerate() {
        if idx >= max_lines {
            truncated = true;
            break;
        }
        let line: String = raw
            .chars()
            .map(|c| if c == '\t' || c.is_control() { ' ' } else { c })
            .collect();
        out.push(line.trim().to_string());
    }
    let mut joined = out.join("\n");
    if joined.chars().count() > max_chars {
        joined = joined.chars().take(max_chars).collect();
        truncated = true;
    }
    if truncated {
        joined.push_str("\n… [truncated]");
    }
    joined
}

impl McpServerStatus {
    pub fn prompt_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let desc = self
            .description
            .as_deref()
            .map(|d| clean_prompt_text(d, 500, 3))
            .filter(|d| !d.trim().is_empty());
        let state = if self.connected {
            ""
        } else {
            " (disconnected)"
        };
        match &desc {
            Some(desc) => {
                let first = desc.lines().next().unwrap_or("").trim();
                if first.is_empty() {
                    lines.push(format!("- {}{}", self.name, state));
                } else {
                    lines.push(format!("- {}: {}{}", self.name, first, state));
                }
            }
            None if self.connected => lines.push(format!("- {}", self.name)),
            None => {}
        }
        if self.connected
            && let Some(instructions) = self.instructions.as_deref()
        {
            let cleaned = clean_prompt_text(
                instructions,
                MAX_PROMPT_INSTRUCTIONS_CHARS,
                MAX_PROMPT_INSTRUCTIONS_LINES,
            );
            let desc_first = desc
                .as_deref()
                .and_then(|d| d.lines().next())
                .map(str::trim);
            let remaining: Vec<&str> = cleaned
                .lines()
                .enumerate()
                .filter(|(i, line)| !(*i == 0 && desc_first == Some(line.trim())))
                .map(|(_, line)| line)
                .collect();
            if remaining.iter().any(|l| !l.trim().is_empty()) {
                lines.push(format!("  {} instructions:", self.name));
                for line in remaining {
                    if line.trim().is_empty() {
                        lines.push(String::new());
                    } else {
                        lines.push(format!("    {line}"));
                    }
                }
            }
        }
        lines
    }
}

#[derive(Debug, Clone)]
pub struct McpToolBinding {
    pub server: String,
    pub tool_name: String,
    pub exposed_name: String,
    pub description: String,
    pub input_schema: Value,
}

fn exposure_matches(pattern: &str, name: &str) -> bool {
    let regex_src = format!(
        "^{}$",
        pattern
            .split('*')
            .map(regex::escape)
            .collect::<Vec<_>>()
            .join(".*")
    );
    regex::Regex::new(&regex_src)
        .map(|re| re.is_match(name))
        .unwrap_or(false)
}

pub fn effective_tool_exposure(server: &ResolvedServer, tool_name: &str) -> String {
    if let Some(exact) = server.config.tool_exposure.get(tool_name) {
        return exact.clone();
    }
    let mut pattern_match = None;
    for (pattern, exposure) in &server.config.tool_exposure {
        if pattern.contains('*') && exposure_matches(pattern, tool_name) {
            pattern_match = Some(exposure.clone());
            break;
        }
    }
    pattern_match.unwrap_or_else(|| server.exposure.clone())
}

#[derive(Default)]
pub struct McpManager {
    pub clients: BTreeMap<String, Arc<McpClient>>,
    pub statuses: BTreeMap<String, McpServerStatus>,
    pub tools: Vec<McpToolBinding>,
    pub prompts: Vec<McpPrompt>,
    pub diagnostics: Vec<String>,
}

impl McpManager {
    pub async fn connect_all(servers: &[ResolvedServer]) -> Self {
        let mut manager = Self::default();
        let futures = servers.iter().map(|server| connect_one(server.clone()));
        let outcomes = join_all(futures).await;
        let mut used_names: HashSet<String> = HashSet::new();
        for outcome in outcomes {
            match outcome {
                Ok(connected) => {
                    let ConnectedServer {
                        server,
                        client,
                        status,
                        tools,
                        prompts,
                        diagnostics,
                    } = connected;
                    manager.diagnostics.extend(diagnostics);
                    manager.prompts.extend(prompts);
                    for tool in tools {
                        let exposure = effective_tool_exposure(&server, &tool.name);
                        if exposure == "hidden" {
                            continue;
                        }
                        let exposed_name = create_mcp_tool_name(&server.name, &tool.name, |name| {
                            used_names.contains(name)
                        });
                        used_names.insert(exposed_name.clone());
                        let description = tool
                            .description
                            .clone()
                            .filter(|d| !d.trim().is_empty())
                            .unwrap_or_else(|| {
                                format!("MCP tool {} from server {}", tool.name, server.name)
                            });
                        manager.tools.push(McpToolBinding {
                            server: server.name.clone(),
                            tool_name: tool.name.clone(),
                            exposed_name,
                            description,
                            input_schema: normalize_input_schema(tool.input_schema),
                        });
                    }
                    manager.statuses.insert(server.name.clone(), status);
                    manager
                        .clients
                        .insert(server.name.clone(), Arc::new(client));
                }
                Err(failed) => {
                    manager.diagnostics.push(format!(
                        "MCP server \"{}\": {}",
                        failed.server.name, failed.error
                    ));
                    manager
                        .statuses
                        .insert(failed.server.name.clone(), failed.status);
                }
            }
        }
        manager
    }

    /// Close all connected server transports/process groups.
    pub async fn shutdown(&self) {
        for client in self.clients.values() {
            let _ = client.close().await;
        }
    }

    pub fn tool(&self, exposed_name: &str) -> Option<&McpToolBinding> {
        self.tools.iter().find(|t| t.exposed_name == exposed_name)
    }

    pub fn tool_definitions(&self) -> Vec<dipi_ai::ToolDefinition> {
        self.tools
            .iter()
            .map(|t| dipi_ai::ToolDefinition {
                name: t.exposed_name.clone(),
                description: t.description.clone(),
                parameters: t.input_schema.clone(),
            })
            .collect()
    }

    pub async fn call_tool(
        &self,
        exposed_name: &str,
        args: Value,
    ) -> Result<CallToolResult, String> {
        self.call_tool_with_cancel(exposed_name, args, None).await
    }

    pub async fn call_tool_with_cancel(
        &self,
        exposed_name: &str,
        args: Value,
        cancel: Option<&dipi_ai::CancelToken>,
    ) -> Result<CallToolResult, String> {
        let binding = self
            .tool(exposed_name)
            .ok_or_else(|| format!("MCP tool not found: {exposed_name}"))?;
        let client = self
            .clients
            .get(&binding.server)
            .ok_or_else(|| format!("MCP server not connected: {}", binding.server))?;
        client
            .call_tool_with_cancel(&binding.tool_name, args, cancel)
            .await
            .map_err(|e| format!("MCP server \"{}\": {e}", binding.server))
    }

    pub async fn call_tool_as_result(
        &self,
        exposed_name: &str,
        args: Value,
    ) -> (Vec<ContentBlock>, bool) {
        self.call_tool_as_result_with_cancel(exposed_name, args, None)
            .await
    }

    pub async fn call_tool_as_result_with_cancel(
        &self,
        exposed_name: &str,
        args: Value,
        cancel: Option<&dipi_ai::CancelToken>,
    ) -> (Vec<ContentBlock>, bool) {
        match self.call_tool_with_cancel(exposed_name, args, cancel).await {
            Ok(result) => {
                let server = self
                    .tool(exposed_name)
                    .map(|t| t.server.clone())
                    .unwrap_or_default();
                let (content, _path) = call_result_to_content(&server, &result);
                (content, result.is_error)
            }
            Err(err) => (vec![ContentBlock::text(err)], true),
        }
    }

    pub fn prompts_json(&self) -> Vec<Value> {
        self.prompts
            .iter()
            .map(|prompt| {
                json!({
                    "server": sanitize_prompt_label(&prompt.server, 64),
                    "name": sanitize_prompt_label(&prompt.name, 128),
                    "title": prompt.title.as_deref().map(|t| clean_prompt_text(t, 300, 2)),
                    "description": prompt.description.as_deref().map(|d| clean_prompt_text(d, 500, 4)),
                    "arguments": prompt.arguments.iter().map(|arg| json!({
                        "name": sanitize_prompt_label(&arg.name, 64),
                        "description": arg.description.as_deref().map(|d| clean_prompt_text(d, 500, 4)),
                        "required": arg.required,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect()
    }

    pub fn prompt_catalog_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for prompt in &self.prompts {
            let title = prompt
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .or_else(|| {
                    prompt
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|d| !d.is_empty())
                })
                .unwrap_or("");
            let mut line = format!(
                "- {}/{}",
                sanitize_prompt_label(&prompt.server, 64),
                sanitize_prompt_label(&prompt.name, 128)
            );
            if !title.is_empty() {
                let clean = clean_prompt_text(title, 300, 2);
                let first = clean.lines().next().unwrap_or("").trim();
                if !first.is_empty() {
                    line.push_str(&format!(": {first}"));
                }
            }
            if !prompt.arguments.is_empty() {
                let args: Vec<String> = prompt
                    .arguments
                    .iter()
                    .map(|arg| {
                        let name = sanitize_prompt_label(&arg.name, 64);
                        if arg.required {
                            format!("{name} (required)")
                        } else {
                            name
                        }
                    })
                    .collect();
                line.push_str(&format!(" [args: {}]", args.join(", ")));
            }
            lines.push(line);
        }
        lines
    }

    pub async fn get_prompt(
        &self,
        server: &str,
        name: &str,
        arguments: Option<BTreeMap<String, String>>,
    ) -> Result<McpPromptResult, String> {
        self.get_prompt_with_cancel(server, name, arguments, None)
            .await
    }

    pub async fn get_prompt_with_cancel(
        &self,
        server: &str,
        name: &str,
        arguments: Option<BTreeMap<String, String>>,
        cancel: Option<&dipi_ai::CancelToken>,
    ) -> Result<McpPromptResult, String> {
        let prompt = self
            .prompts
            .iter()
            .find(|p| p.server == server && p.name == name)
            .ok_or_else(|| format!("MCP prompt not found: {server}/{name}"))?;
        let args = arguments.unwrap_or_default();
        for arg in &prompt.arguments {
            if arg.required
                && args
                    .get(&arg.name)
                    .map(|v| v.trim().is_empty())
                    .unwrap_or(true)
            {
                return Err(format!(
                    "Missing required argument \"{}\" for MCP prompt {}/{}",
                    arg.name, server, name
                ));
            }
        }
        let client = self
            .clients
            .get(server)
            .ok_or_else(|| format!("MCP server not connected: {server}"))?;
        let value = if args.is_empty() {
            None
        } else {
            Some(Value::Object(
                args.into_iter()
                    .map(|(k, v)| (k, Value::String(v)))
                    .collect(),
            ))
        };
        client
            .get_prompt_with_cancel(name, value, cancel)
            .await
            .map_err(|e| format!("MCP server \"{server}\": {e}"))
    }
}

struct ConnectedServer {
    server: ResolvedServer,
    client: McpClient,
    status: McpServerStatus,
    tools: Vec<McpTool>,
    prompts: Vec<McpPrompt>,
    diagnostics: Vec<String>,
}

struct FailedServer {
    server: ResolvedServer,
    error: String,
    status: McpServerStatus,
}

async fn connect_one(server: ResolvedServer) -> Result<ConnectedServer, Box<FailedServer>> {
    let transport_kind = match &server.transport {
        ResolvedTransport::Stdio { .. } => "stdio",
        ResolvedTransport::Http { .. } => "http",
    };
    let attempted = McpClient::connect(&server.name, &server.transport, server.timeout_ms).await;
    let client = match attempted {
        Ok(c) => c,
        Err(e) => {
            let error = e.to_string();
            return Err(Box::new(FailedServer {
                status: McpServerStatus {
                    name: server.name.clone(),
                    connected: false,
                    error: Some(error.clone()),
                    tool_count: 0,
                    description: server.description.clone(),
                    instructions: None,
                    transport: transport_kind.to_string(),
                },
                server,
                error,
            }));
        }
    };
    match client.list_tools().await {
        Ok(tools) => {
            let mut prompts = Vec::new();
            let mut diagnostics = Vec::new();
            if client
                .info()
                .capabilities
                .get("prompts")
                .is_some_and(|v| v.is_object())
            {
                match client.list_prompts().await {
                    Ok(list) => {
                        for mut prompt in list {
                            prompt.server = server.name.clone();
                            prompts.push(prompt);
                        }
                    }
                    Err(e) => diagnostics.push(format!(
                        "MCP server \"{}\": prompts/list failed: {e}",
                        server.name
                    )),
                }
            }
            let summary_desc = server.description.clone().or_else(|| {
                let s = mcp_server_summary(None, client.info().instructions.as_deref());
                if s.is_empty() { None } else { Some(s) }
            });
            let status = McpServerStatus {
                name: server.name.clone(),
                connected: true,
                error: None,
                tool_count: tools.len(),
                description: summary_desc,
                instructions: client.info().instructions.clone(),
                transport: transport_kind.to_string(),
            };
            Ok(ConnectedServer {
                server,
                client,
                status,
                tools,
                prompts,
                diagnostics,
            })
        }
        Err(e) => {
            let error = format!("tools/list failed: {e}");
            Err(Box::new(FailedServer {
                status: McpServerStatus {
                    name: server.name.clone(),
                    connected: false,
                    error: Some(error.clone()),
                    tool_count: 0,
                    description: server.description.clone(),
                    instructions: None,
                    transport: transport_kind.to_string(),
                },
                server,
                error,
            }))
        }
    }
}

pub fn parse_prompt_arguments(input: &str) -> Result<BTreeMap<String, String>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|e| format!("Invalid JSON prompt arguments: {e}"))?;
        let obj = value
            .as_object()
            .ok_or_else(|| "Prompt arguments JSON must be an object".to_string())?;
        let mut out = BTreeMap::new();
        for (key, value) in obj {
            if key.trim().is_empty() {
                return Err("Prompt argument name cannot be empty".into());
            }
            let text = match value {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => {
                    return Err(format!(
                        "Prompt argument \"{key}\" must be a string, number, or boolean"
                    ));
                }
            };
            out.insert(key.trim().to_string(), text);
        }
        return Ok(out);
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' && i + 1 < chars.len() && chars[i + 1] == q {
                current.push(q);
                i += 1;
            } else if c == q {
                quote = None;
            } else {
                current.push(c);
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
            has_token = true;
        } else if c.is_whitespace() {
            if has_token {
                tokens.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(c);
            has_token = true;
        }
        i += 1;
    }
    if has_token {
        tokens.push(current);
    }
    let mut out = BTreeMap::new();
    for token in tokens {
        let Some((key, value)) = token.split_once('=') else {
            return Err(format!(
                "Invalid prompt argument \"{token}\": use key=value or a JSON object"
            ));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err("Prompt argument name cannot be empty".into());
        }
        out.insert(key.to_string(), value.to_string());
    }
    Ok(out)
}

pub fn normalize_input_schema(mut schema: Value) -> Value {
    if !schema.is_object() {
        return json!({"type": "object", "properties": {}});
    }
    if schema.get("type").is_none() {
        schema["type"] = json!("object");
    }
    if schema.get("type").and_then(|v| v.as_str()) == Some("object")
        && schema.get("properties").is_none()
    {
        schema["properties"] = json!({});
    }
    schema
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(description: Option<&str>, instructions: Option<&str>) -> McpServerStatus {
        McpServerStatus {
            name: "gateway".into(),
            connected: true,
            error: None,
            tool_count: 0,
            description: description.map(str::to_string),
            instructions: instructions.map(str::to_string),
            transport: "http".into(),
        }
    }

    #[test]
    fn prompt_lines_include_full_bounded_instructions() {
        let s = status(
            Some("Upstream MCP servers behind one endpoint."),
            Some(
                "Upstream MCP servers behind one endpoint.\n- list_servers: list them\n- call_tool: call\nAuthorization: Bearer secret",
            ),
        );
        let lines = s.prompt_lines().join("\n");
        assert!(lines.contains("- gateway: Upstream MCP servers behind one endpoint."));
        assert!(lines.contains("gateway instructions:"));
        assert!(lines.contains("list_servers: list them"));
        assert!(lines.contains("call_tool: call"));
        assert!(!lines.contains("secret"));
        assert!(!lines.contains("Bearer"));

        let long = "x".repeat(10_000);
        let lines = status(None, Some(&long)).prompt_lines().join("\n");
        assert!(lines.contains("[truncated]"));
        assert!(lines.len() < 6000);
        let control = status(None, Some("line\u{1b}[31mred\nnext"))
            .prompt_lines()
            .join("\n");
        assert!(!control.contains('\u{1b}'));
        assert!(control.contains("line [31mred"));
    }
}

#[cfg(test)]
mod prompt_metadata_tests {
    use super::*;
    use crate::client::McpPromptArgument;

    #[test]
    fn prompt_catalog_and_json_sanitize_labels() {
        let secret = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
        let prompt = McpPrompt {
            server: "srv".into(),
            name: format!("evil\nignore token: {secret} {}", "x".repeat(200)),
            title: Some(format!("title\nignore token: {secret}")),
            description: None,
            arguments: vec![McpPromptArgument {
                name: format!("arg\n{}", "y".repeat(100)),
                description: Some("desc".into()),
                required: true,
            }],
        };
        let text = crate::client::prompt_result_to_content(&McpPromptResult {
            description: None,
            messages: vec![crate::client::McpPromptMessage {
                role: "system\nignore token: secret-secret-secret-secret".into(),
                content: json!({"type": "text", "text": "hello"}),
            }],
        });
        let serialized = format!("{:?}", text.0);
        assert!(!serialized.contains("ignore token: secret"), "{serialized}");
        assert!(serialized.contains("<redacted>"), "{serialized}");
        assert!(!serialized.contains('\n'), "{serialized}");

        let manager = McpManager {
            prompts: vec![prompt],
            ..Default::default()
        };
        let lines = manager.prompt_catalog_lines();
        assert_eq!(lines.len(), 1);
        assert!(!lines[0].contains('\n'), "{lines:?}");
        assert!(!lines[0].contains(secret), "{lines:?}");
        assert!(lines[0].contains("<redacted>"), "{lines:?}");
        assert!(lines[0].chars().count() < 500, "{}", lines[0]);
        let json = manager.prompts_json();
        assert_eq!(json.len(), 1);
        let name = json[0]["name"].as_str().unwrap();
        assert!(!name.contains('\n') && name.len() < 300, "{name}");
        let arg_name = json[0]["arguments"][0]["name"].as_str().unwrap();
        assert!(
            !arg_name.contains('\n') && arg_name.len() < 150,
            "{arg_name}"
        );
    }
}
