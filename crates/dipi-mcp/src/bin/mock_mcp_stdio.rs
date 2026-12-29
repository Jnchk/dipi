//! Minimal mock MCP stdio server used by integration tests.
use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn main() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let id = msg.get("id").cloned();
        if id.is_none() {
            continue; // notification
        }
        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}, "prompts": {}},
                    "serverInfo": {"name": "mock-stdio", "version": "1.0.0"},
                    "instructions": "Mock stdio server instructions\nSecond line"
                }
            }),
            "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            "tools/list" => json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"tools": [
                    {"name": "echo", "description": "Echo text", "inputSchema": {"type": "object", "properties": {"message": {"type": "string"}}, "required": ["message"]}},
                    {"name": "big_result", "description": "Large non-ASCII result", "inputSchema": {"type": "object", "properties": {"size": {"type": "number"}}}},
                    {"name": "slow", "description": "Sleep then echo", "inputSchema": {"type": "object", "properties": {"ms": {"type": "number"}}}},
                    {"name": "crash", "description": "Exit the server", "inputSchema": {"type": "object"}},
                    {"name": "fail", "description": "Return an isError tool result", "inputSchema": {"type": "object"}},
                    {"name": "rpc_error", "description": "Return a JSON-RPC error", "inputSchema": {"type": "object"}}
                ]}
            }),
            "tools/call" => {
                let params = msg.get("params").cloned().unwrap_or(json!({}));
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match name {
                    "echo" => {
                        let message = args.get("message").and_then(|v| v.as_str()).unwrap_or("");
                        json!({"jsonrpc": "2.0", "id": id, "result": {
                            "content": [{"type": "text", "text": format!("echo:{message}")}],
                            "structuredContent": {"message": message}
                        }})
                    }
                    "big_result" => {
                        let size =
                            args.get("size").and_then(|v| v.as_u64()).unwrap_or(30000) as usize;
                        let unit = "你好🌍";
                        let mut text = String::new();
                        while text.len() < size {
                            text.push_str(unit);
                        }
                        json!({"jsonrpc": "2.0", "id": id, "result": {
                            "content": [{"type": "text", "text": text}]
                        }})
                    }
                    "slow" => {
                        let ms = args.get("ms").and_then(|v| v.as_u64()).unwrap_or(500);
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                        json!({"jsonrpc": "2.0", "id": id, "result": {
                            "content": [{"type": "text", "text": "slow done"}]
                        }})
                    }
                    "crash" => {
                        std::process::exit(0);
                    }
                    "fail" => json!({"jsonrpc": "2.0", "id": id, "result": {
                        "content": [{"type": "text", "text": "tool failed"}],
                        "isError": true
                    }}),
                    "rpc_error" => {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "bad arguments"}})
                    }
                    other => {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown tool {other}")}})
                    }
                }
            }
            "prompts/list" => {
                let params = msg.get("params").cloned().unwrap_or(json!({}));
                if params.get("cursor").and_then(|v| v.as_str()) == Some("page-2") {
                    json!({"jsonrpc": "2.0", "id": id, "result": {
                        "prompts": [
                            {"name": "big", "title": "Big prompt", "description": "Huge output"},
                            {"name": "fail", "description": "Fails"}
                        ]
                    }})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "result": {
                        "nextCursor": "page-2",
                        "prompts": [
                            {"name": "greet", "title": "Greeting", "description": "Greeting prompt",
                             "arguments": [{"name": "name", "description": "Person to greet", "required": true}]},
                            {"name": "rich", "description": "Text, image and resource"}
                        ]
                    }})
                }
            }
            "prompts/get" => {
                let params = msg.get("params").cloned().unwrap_or(json!({}));
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match name {
                    "greet" => {
                        let who = args.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        json!({"jsonrpc": "2.0", "id": id, "result": {
                            "description": "Greeting result",
                            "messages": [{"role": "user", "content": {"type": "text", "text": format!("Hello {who}")}}]
                        }})
                    }
                    "rich" => json!({"jsonrpc": "2.0", "id": id, "result": {
                        "messages": [
                            {"role": "user", "content": {"type": "text", "text": "rich text"}},
                            {"role": "user", "content": {"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}},
                            {"role": "user", "content": {"type": "resource", "resource": {"uri": "mem://hello", "mimeType": "text/plain", "text": "resource text"}}}
                        ]
                    }}),
                    "big" => {
                        let text = "你好🌍".repeat(6000);
                        json!({"jsonrpc": "2.0", "id": id, "result": {
                            "messages": [{"role": "user", "content": {"type": "text", "text": text}}]
                        }})
                    }
                    "fail" => {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "prompt failed"}})
                    }
                    other => {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown prompt {other}")}})
                    }
                }
            }
            _ => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}})
            }
        };
        let text = serde_json::to_string(&response).unwrap();
        if writeln!(out, "{text}").is_err() || out.flush().is_err() {
            break;
        }
    }
}
