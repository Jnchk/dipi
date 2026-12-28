//! Best-effort secret redaction for logs, diagnostics, and error messages.
//!
//! Never include API keys, bearer/Authorization tokens, access tokens, or
//! base64 attachment payloads in logs. This helper replaces likely secrets with
//! `<redacted>` while leaving normal prose and short identifiers intact.

const REDACTED: &str = "<redacted>";

fn is_sensitive_field(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "authorization"
            | "x-api-key"
            | "api-key"
            | "api_key"
            | "apikey"
            | "token"
            | "access_token"
            | "accesstoken"
            | "password"
            | "secret"
            | "client_secret"
            | "data"
    )
}

fn parse_quoted(chars: &[char], start: usize) -> Option<(String, usize)> {
    // `start` points at the opening quote; returns inner text and index after close.
    if chars.get(start) != Some(&'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = start + 1;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            if let Some(next) = chars.get(i + 1) {
                out.push(*next);
                i += 2;
                continue;
            }
            return None;
        }
        if c == '"' {
            return Some((out, i + 1));
        }
        out.push(c);
        i += 1;
    }
    None
}

fn redact_json_fields(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] != '"' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let Some((key, after_key)) = parse_quoted(&chars, i) else {
            out.push(chars[i]);
            i += 1;
            continue;
        };
        if !is_sensitive_field(&key) {
            out.push('"');
            out.push_str(&key);
            out.push('"');
            i = after_key;
            continue;
        }
        let mut j = after_key;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if chars.get(j) != Some(&':') {
            out.push('"');
            out.push_str(&key);
            out.push('"');
            i = after_key;
            continue;
        }
        j += 1;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        out.push('"');
        out.push_str(&key);
        out.push('"');
        // Preserve spacing between key and colon/value.
        for c in &chars[after_key..j] {
            out.push(*c);
        }
        if chars.get(j) == Some(&'"') {
            if let Some((_value, after_value)) = parse_quoted(&chars, j) {
                out.push('"');
                out.push_str(REDACTED);
                out.push('"');
                i = after_value;
                continue;
            }
        }
        // Unquoted value until delimiter.
        let mut k = j;
        while k < chars.len()
            && !matches!(chars[k], ',' | '}' | ']' | '\n' | '\r')
            && !chars[k].is_whitespace()
        {
            k += 1;
        }
        if k > j {
            out.push_str(REDACTED);
            i = k;
            continue;
        }
        out.push_str(REDACTED);
        i = j;
    }
    out
}

fn starts_with_ignore_case(chars: &[char], at: usize, needle: &str) -> bool {
    let mut idx = at;
    for want in needle.chars() {
        let Some(got) = chars.get(idx) else {
            return false;
        };
        if got.to_ascii_lowercase() != want.to_ascii_lowercase() {
            return false;
        }
        idx += 1;
    }
    true
}

fn redact_line_secrets(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < chars.len() {
        // Header/query `name: value` or `name=value` forms.
        let mut matched = None;
        for key in [
            "authorization",
            "x-api-key",
            "api-key",
            "api_key",
            "apikey",
            "access_token",
            "token",
            "password",
        ] {
            if starts_with_ignore_case(&chars, i, key) {
                let boundary_before = i == 0
                    || matches!(
                        chars[i - 1],
                        ' ' | '\t' | '"' | '\'' | '{' | ',' | '&' | '?' | ';'
                    );
                let after = i + key.chars().count();
                let mut j = after;
                while j < chars.len() && chars[j] == ' ' {
                    j += 1;
                }
                if boundary_before && matches!(chars.get(j), Some(':' | '=')) {
                    matched = Some((after, j, key));
                    break;
                }
            }
        }
        if let Some((after_key, sep, key)) = matched {
            let mut value_start = sep + 1;
            while value_start < chars.len() && chars[value_start] == ' ' {
                value_start += 1;
            }
            let mut end = value_start;
            let quoted = matches!(chars.get(end), Some('"' | '\''));
            let quote = chars.get(end).copied();
            let header_like = matches!(
                key,
                "authorization" | "x-api-key" | "api-key" | "api_key" | "apikey" | "password"
            );
            if quoted {
                end += 1;
                while end < chars.len() && Some(chars[end]) != quote {
                    end += 1;
                }
            } else if header_like {
                while end < chars.len() && !matches!(chars[end], '\r' | '\n') {
                    end += 1;
                }
            } else {
                while end < chars.len()
                    && !matches!(
                        chars[end],
                        '&' | ',' | '}' | ']' | ' ' | '\t' | '\r' | '\n' | '"' | '\''
                    )
                {
                    end += 1;
                }
            }
            if end > value_start + usize::from(quoted) {
                out.extend(&chars[i..after_key]);
                out.extend(&chars[after_key..value_start]);
                if quoted {
                    out.push('"');
                    out.push_str(REDACTED);
                    out.push('"');
                    i = (end + 1).min(chars.len());
                } else {
                    out.push_str(REDACTED);
                    i = end;
                }
                continue;
            }
        }
        // Bearer <token>
        if starts_with_ignore_case(&chars, i, "bearer ") {
            let token_start = i + "bearer ".len();
            let mut end = token_start;
            while end < chars.len()
                && !matches!(
                    chars[end],
                    ' ' | '\t' | '\r' | '\n' | '"' | '\'' | ',' | '}'
                )
            {
                end += 1;
            }
            if end > token_start {
                out.extend(&chars[i..token_start]);
                out.push_str(REDACTED);
                i = end;
                continue;
            }
        }
        // Data URI base64 payload.
        if starts_with_ignore_case(&chars, i, ";base64,") {
            let prefix_len = ";base64,".chars().count();
            out.extend(&chars[i..i + prefix_len]);
            let mut end = i + prefix_len;
            while end < chars.len()
                && (chars[end].is_ascii_alphanumeric()
                    || matches!(chars[end], '+' | '/' | '=' | '-' | '_'))
            {
                end += 1;
            }
            if end > i + prefix_len {
                out.push_str(REDACTED);
                i = end;
                continue;
            }
        }
        // Long opaque token-like runs (API keys, base64 payloads).
        let c = chars[i];
        if c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-') {
            let mut end = i + 1;
            while end < chars.len()
                && (chars[end].is_ascii_alphanumeric()
                    || matches!(chars[end], '+' | '/' | '=' | '_' | '-'))
            {
                end += 1;
            }
            let token: String = chars[i..end].iter().collect();
            let long_token = token.len() >= 32
                && (token.chars().any(|c| c.is_ascii_digit()) || token.starts_with("sk-"));
            if long_token && !token.contains("http") {
                out.push_str(REDACTED);
            } else {
                out.extend(chars[i..end].iter());
            }
            i = end;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Redact likely secrets (Authorization/Bearer tokens, API keys, access tokens,
/// attachment base64 payloads) from log or error text.
pub fn redact_sensitive(input: &str) -> String {
    let first = redact_json_fields(input);
    first
        .split('\n')
        .map(redact_line_secrets)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_headers_keys_and_base64_while_keeping_text() {
        let header = "Authorization: Bearer secret-token-123\nGET /health ok";
        let out = redact_sensitive(header);
        assert!(!out.contains("secret-token-123"), "{out}");
        assert!(out.contains("<redacted>"), "{out}");
        assert!(out.contains("GET /health ok"), "{out}");

        let json = r#"{"apiKey":"sk-abc1234567890","headers":{"Authorization":"Bearer tok"},"data":"QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo=","name":"demo"}"#;
        let out = redact_sensitive(json);
        assert!(!out.contains("sk-abc1234567890"), "{out}");
        assert!(!out.contains("Bearer tok"), "{out}");
        assert!(
            !out.contains("QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo="),
            "{out}"
        );
        assert!(out.contains("\"name\":\"demo\""), "{out}");

        let url = "https://example.test/x?token=secret123&ok=1";
        let out = redact_sensitive(url);
        assert!(!out.contains("secret123"), "{out}");
        assert!(out.contains("ok=1"), "{out}");

        let data_uri = "data:image/png;base64,AAAAABBBBCCCCDDDDEEEEFFFFGGGGHHHH";
        let out = redact_sensitive(data_uri);
        assert!(!out.contains("AAAAABBBB"), "{out}");
        assert!(out.contains("data:image/png;base64,<redacted>"), "{out}");

        let normal = "normal log message with /tmp/path and 123 tokens";
        assert_eq!(redact_sensitive(normal), normal);
    }
}
