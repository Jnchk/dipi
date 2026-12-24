use crate::client::{CallToolResult, McpClient, McpTool, call_result_to_content};
use crate::config::{ResolvedServer, ResolvedTransport, VALID_EXPOSURES};
use crate::naming::{create_mcp_tool_name, mcp_server_summary};
use dipi_ai::ContentBlock;
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct McpServerStatus {
    pub name: String,
    pub connected: bool,
    pub error: Option<String>,
    pub tool_count: usize,
    pub exposure: String,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub source_path: PathBuf,
    pub scope: String,
    pub transport: String,
    pub server_info: Option<String>,
    pub stderr_tail: String,
}

impl McpServerStatus {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "connected": self.connected,
            "error": self.error,
            "toolCount": self.tool_count,
            "exposure": self.exposure,
            "description": self.description,
            "source": self.scope,
            "transport": self.transport,
            "serverInfo": self.server_info,
        })
    }
}

#[derive(Debug, Clone)]
pub struct McpToolBinding {
    pub server: String,
    pub tool_name: String,
    pub exposed_name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub annotations: Value,
    pub exposure: String,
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
    pub diagnostics: Vec<String>,
    pub log_path: Option<PathBuf>,
}

impl McpManager {
    pub async fn connect_all(servers: &[ResolvedServer], log_path: Option<PathBuf>) -> Self {
        let mut manager = Self {
            log_path: log_path.clone(),
            ..Default::default()
        };
        let futures = servers.iter().map(|server| {
            let server = server.clone();
            let log_path = log_path.clone();
            async move { connect_one(server, log_path).await }
        });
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
                    } = connected;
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
                            output_schema: tool.output_schema,
                            annotations: tool.annotations.unwrap_or(Value::Null),
                            exposure,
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
        let binding = self
            .tool(exposed_name)
            .ok_or_else(|| format!("MCP tool not found: {exposed_name}"))?;
        let client = self
            .clients
            .get(&binding.server)
            .ok_or_else(|| format!("MCP server not connected: {}", binding.server))?;
        client
            .call_tool(&binding.tool_name, args)
            .await
            .map_err(|e| format!("MCP server \"{}\": {e}", binding.server))
    }

    pub async fn call_tool_as_result(
        &self,
        exposed_name: &str,
        args: Value,
    ) -> (Vec<ContentBlock>, bool) {
        match self.call_tool(exposed_name, args).await {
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

    pub fn has_resource_capability(&self) -> bool {
        self.clients.values().any(|c| {
            c.info()
                .capabilities
                .get("resources")
                .is_some_and(|v| v.is_object())
        })
    }

    pub async fn list_all_resources(&self, server_filter: Option<&str>) -> Vec<Value> {
        let mut out = Vec::new();
        for (name, client) in &self.clients {
            if let Some(filter) = server_filter
                && filter != name
            {
                continue;
            }
            if client.info().capabilities.get("resources").is_none() {
                continue;
            }
            if let Ok(resources) = client.list_resources().await {
                for mut r in resources {
                    let uri = r.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                    if uri.starts_with("ui://") {
                        continue;
                    }
                    if let Some(obj) = r.as_object_mut() {
                        obj.insert("server".into(), json!(name));
                    }
                    out.push(r);
                }
            }
        }
        out
    }

    pub async fn list_all_resource_templates(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for (name, client) in &self.clients {
            if client.info().capabilities.get("resources").is_none() {
                continue;
            }
            if let Ok(templates) = client.list_resource_templates().await {
                for mut t in templates {
                    if let Some(obj) = t.as_object_mut() {
                        obj.insert("server".into(), json!(name));
                    }
                    out.push(t);
                }
            }
        }
        out
    }

    pub async fn read_resource(&self, server: &str, uri: &str) -> Result<Value, String> {
        let client = self
            .clients
            .get(server)
            .ok_or_else(|| format!("MCP server not connected: {server}"))?;
        client
            .read_resource(uri)
            .await
            .map_err(|e| format!("MCP server \"{server}\": {e}"))
    }

    pub async fn list_all_prompts(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for (name, client) in &self.clients {
            if client.info().capabilities.get("prompts").is_none() {
                continue;
            }
            if let Ok(prompts) = client.list_prompts().await {
                for mut p in prompts {
                    if let Some(obj) = p.as_object_mut() {
                        obj.insert("server".into(), json!(name));
                    }
                    out.push(p);
                }
            }
        }
        out
    }

    pub async fn shutdown(&mut self) {
        let clients: Vec<Arc<McpClient>> = self.clients.values().cloned().collect();
        for client in clients {
            // Clients are shared behind Arc; terminating the child happens on drop. Spawn a
            // best-effort SIGTERM by dropping our references when possible.
            let _ = client.info();
        }
        self.clients.clear();
    }
}

struct ConnectedServer {
    server: ResolvedServer,
    client: McpClient,
    status: McpServerStatus,
    tools: Vec<McpTool>,
}

struct FailedServer {
    server: ResolvedServer,
    error: String,
    status: McpServerStatus,
}

async fn connect_one(
    server: ResolvedServer,
    log_path: Option<PathBuf>,
) -> Result<ConnectedServer, Box<FailedServer>> {
    let transport_kind = match &server.transport {
        ResolvedTransport::Stdio { .. } => "stdio",
        ResolvedTransport::Http { .. } => "http",
    };
    let attempted =
        McpClient::connect(&server.name, &server.transport, server.timeout_ms, log_path).await;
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
                    exposure: server.exposure.clone(),
                    description: server.description.clone(),
                    instructions: None,
                    source_path: server.source_path.clone(),
                    scope: server.scope.clone(),
                    transport: transport_kind.to_string(),
                    server_info: None,
                    stderr_tail: String::new(),
                },
                server,
                error,
            }));
        }
    };
    match client.list_tools().await {
        Ok(tools) => {
            let summary_desc = server.description.clone().or_else(|| {
                let s = mcp_server_summary(None, client.info().instructions.as_deref());
                if s.is_empty() { None } else { Some(s) }
            });
            let status = McpServerStatus {
                name: server.name.clone(),
                connected: true,
                error: None,
                tool_count: tools.len(),
                exposure: server.exposure.clone(),
                description: summary_desc,
                instructions: client.info().instructions.clone(),
                source_path: server.source_path.clone(),
                scope: server.scope.clone(),
                transport: transport_kind.to_string(),
                server_info: Some(format!("{} {}", client.info().name, client.info().version)),
                stderr_tail: client.stderr_tail(),
            };
            Ok(ConnectedServer {
                server,
                client,
                status,
                tools,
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
                    exposure: server.exposure.clone(),
                    description: server.description.clone(),
                    instructions: None,
                    source_path: server.source_path.clone(),
                    scope: server.scope.clone(),
                    transport: transport_kind.to_string(),
                    server_info: None,
                    stderr_tail: String::new(),
                },
                server,
                error,
            }))
        }
    }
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

pub fn validate_exposure_name(value: &str) -> bool {
    VALID_EXPOSURES.contains(&value)
}
