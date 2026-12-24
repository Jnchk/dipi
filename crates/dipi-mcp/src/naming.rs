use sha2::{Digest, Sha256};

const MAX_TOOL_NAME_LENGTH: usize = 64;

/// `mcp__<server>__<tool>` sanitized and shortened with a hash suffix when too long or taken.
pub fn create_mcp_tool_name(server: &str, tool: &str, is_taken: impl Fn(&str) -> bool) -> String {
    let raw = format!("mcp__{server}__{tool}");
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.len() <= MAX_TOOL_NAME_LENGTH && !is_taken(&sanitized) {
        return sanitized;
    }
    let mut hasher = Sha256::new();
    hasher.update(server.as_bytes());
    hasher.update([0u8]);
    hasher.update(tool.as_bytes());
    let digest = hasher.finalize();
    let hash: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    let cut = MAX_TOOL_NAME_LENGTH - hash.len() - 1;
    format!("{}_{}", &sanitized[..sanitized.len().min(cut)], hash)
}

pub fn mcp_namespace(server: &str) -> String {
    format!("mcp__{}", server.replace('-', "_"))
}

pub fn mcp_server_summary(description: Option<&str>, instructions: Option<&str>) -> String {
    let source = description
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| instructions.map(|s| s.trim()).filter(|s| !s.is_empty()))
        .unwrap_or("");
    if source.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = source.lines().map(|l| l.trim()).collect();
    lines
        .iter()
        .find(|line| !line.is_empty() && !line.ends_with(':'))
        .or_else(|| lines.first())
        .copied()
        .unwrap_or("")
        .to_string()
}

pub fn normalize_server_name(name: &str) -> String {
    name.replace('-', "_")
}
