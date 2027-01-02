//! Browser session auth for the HTTP listener (2A: token -> HttpOnly cookie).
//!
//! Browsers cannot set an `Authorization` header on `WebSocket` connections and
//! the static Web UI is served by nginx, so a browser first exchanges the serve
//! token for an HttpOnly session cookie via `POST /auth/login`. Tickets live in
//! memory only (a serve restart invalidates them) and expire after 12 hours of
//! inactivity (sliding renewal on cookie-authenticated requests).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

pub const SESSION_COOKIE: &str = "dipi_session";
pub const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// Maximum number of live browser tickets kept in memory.
pub const MAX_TICKETS: usize = 1024;
/// Largest accepted `/auth/login` request body.
pub const MAX_LOGIN_BODY_BYTES: usize = 8 * 1024;

/// In-memory ticket table keyed by opaque session ticket.
#[derive(Debug)]
pub struct AuthState {
    ttl: Duration,
    tickets: Mutex<HashMap<String, Instant>>,
}

impl Default for AuthState {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthState {
    pub fn new() -> Self {
        Self::with_ttl(SESSION_TTL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            tickets: Mutex::new(HashMap::new()),
        }
    }

    /// Create a new session ticket (32 random bytes as hex), pruning expired
    /// entries and evicting the least recently used ticket when at capacity.
    pub fn issue(&self) -> String {
        self.issue_at(Instant::now())
    }

    pub fn issue_at(&self, now: Instant) -> String {
        let ticket = new_ticket();
        let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        self.prune_locked(&mut tickets, now);
        if tickets.len() >= MAX_TICKETS
            && let Some(oldest) = tickets
                .iter()
                .min_by_key(|(_, last_seen)| **last_seen)
                .map(|(key, _)| key.clone())
        {
            tickets.remove(&oldest);
        }
        tickets.insert(ticket.clone(), now);
        ticket
    }

    /// Validate a ticket and slide its expiry forward.
    pub fn validate(&self, ticket: &str) -> bool {
        self.validate_at(ticket, Instant::now())
    }

    pub fn validate_at(&self, ticket: &str, now: Instant) -> bool {
        let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&last_seen) = tickets.get(ticket) else {
            return false;
        };
        if now.saturating_duration_since(last_seen) >= self.ttl {
            tickets.remove(ticket);
            return false;
        }
        tickets.insert(ticket.to_string(), now);
        true
    }

    /// Remove a ticket (logout).
    pub fn revoke(&self, ticket: &str) {
        let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        tickets.remove(ticket);
    }

    pub fn len(&self) -> usize {
        let tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        tickets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn prune_locked(&self, tickets: &mut HashMap<String, Instant>, now: Instant) {
        tickets.retain(|_, last_seen| now.saturating_duration_since(*last_seen) < self.ttl);
    }
}

/// 32 random bytes rendered as 64 lowercase hex characters.
fn new_ticket() -> String {
    let mut out = String::with_capacity(64);
    for _ in 0..2 {
        out.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    out
}

/// Length-aware constant-time byte comparison.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max = a.len().max(b.len());
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0) as usize;
        let y = b.get(i).copied().unwrap_or(0) as usize;
        diff |= x ^ y;
    }
    diff == 0
}

/// Extract a cookie value from a `Cookie` request header.
pub fn cookie_value(header: &str, name: &str) -> Option<String> {
    for part in header.split(';') {
        let part = part.trim();
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        if key.trim() == name {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Session ticket from the request headers (`Cookie: dipi_session=...`).
pub fn session_ticket(headers: &HashMap<String, String>) -> Option<String> {
    headers
        .get("cookie")
        .and_then(|header| cookie_value(header, SESSION_COOKIE))
}

/// `Set-Cookie` value that issues/refreshes the browser session ticket.
pub fn set_cookie_header(ticket: &str, max_age_secs: u64) -> String {
    format!(
        "{SESSION_COOKIE}={ticket}; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age={max_age_secs}"
    )
}

/// `Set-Cookie` value that clears the browser session cookie.
pub fn clear_cookie_header() -> String {
    format!("{SESSION_COOKIE}=; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=0")
}

/// Pull the `token` field out of a JSON or form-encoded login body.
pub fn parse_login_token(body: &[u8], content_type: Option<&str>) -> Result<String, String> {
    let is_form = content_type
        .map(|ct| {
            ct.to_ascii_lowercase()
                .contains("application/x-www-form-urlencoded")
        })
        .unwrap_or(false);
    if is_form {
        let text = std::str::from_utf8(body).map_err(|_| "invalid form body".to_string())?;
        for pair in text.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            if key == "token" {
                let token = form_decode(value);
                if token.is_empty() {
                    return Err("missing token".to_string());
                }
                return Ok(token);
            }
        }
        return Err("missing token".to_string());
    }
    let value: Value = serde_json::from_slice(body).map_err(|_| "invalid JSON body".to_string())?;
    let token = value
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if token.is_empty() {
        return Err("missing token".to_string());
    }
    Ok(token.to_string())
}

fn form_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_compares_values_and_lengths() {
        assert!(constant_time_eq(b"secret-token", b"secret-token"));
        assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
        assert!(!constant_time_eq(b"secret-token", b"secret-token-longer"));
        let base = b"token";
        let mut extended = base.to_vec();
        extended.extend(std::iter::repeat_n(0u8, 256));
        assert!(!constant_time_eq(base, &extended));
        assert!(constant_time_eq(b"", b""));
        assert!(!constant_time_eq(b"", b"x"));
    }

    #[test]
    fn tickets_issue_validate_and_revoke() {
        let auth = AuthState::new();
        let first = auth.issue();
        let second = auth.issue();
        assert_eq!(first.len(), 64);
        assert_ne!(first, second);
        assert!(auth.validate(&first));
        assert!(auth.validate(&second));
        assert!(!auth.validate("not-a-ticket"));
        auth.revoke(&first);
        assert!(!auth.validate(&first));
        assert!(auth.validate(&second));
        assert_eq!(auth.len(), 1);
    }

    #[test]
    fn tickets_expire_after_ttl_and_touch_slides_window() {
        let auth = AuthState::with_ttl(Duration::from_secs(60));
        let start = Instant::now();
        let ticket = auth.issue_at(start);
        assert!(auth.validate_at(&ticket, start + Duration::from_secs(59)));
        // Sliding renewal: last_seen moved to +59s, so +100s is still inside.
        assert!(auth.validate_at(&ticket, start + Duration::from_secs(100)));
        // Idle for >= ttl expires and removes the ticket.
        assert!(!auth.validate_at(&ticket, start + Duration::from_secs(160)));
        assert!(auth.is_empty());
    }

    #[test]
    fn ticket_table_is_bounded_and_evicts_oldest() {
        let auth = AuthState::with_ttl(Duration::from_secs(60));
        let start = Instant::now();
        let mut tickets = Vec::new();
        for i in 0..(MAX_TICKETS + 5) {
            tickets.push(auth.issue_at(start + Duration::from_millis(i as u64)));
        }
        assert_eq!(auth.len(), MAX_TICKETS);
        assert!(!auth.validate_at(&tickets[0], start + Duration::from_secs(1)));
        let newest = tickets.last().unwrap();
        assert!(auth.validate_at(newest, start + Duration::from_secs(1)));
    }

    #[test]
    fn cookie_parsing_handles_mixed_cookies_and_whitespace() {
        assert_eq!(
            cookie_value("foo=1; dipi_session=abc123; bar=2", SESSION_COOKIE),
            Some("abc123".to_string())
        );
        assert_eq!(
            cookie_value("dipi_session=first; dipi_session=second", SESSION_COOKIE),
            Some("first".to_string())
        );
        assert_eq!(cookie_value("foo=1; bar=2", SESSION_COOKIE), None);
        assert_eq!(cookie_value("dipi_session=", SESSION_COOKIE), None);
        let mut headers = HashMap::new();
        headers.insert(
            "cookie".to_string(),
            "theme=dark; dipi_session=ticket-value".to_string(),
        );
        assert_eq!(session_ticket(&headers), Some("ticket-value".to_string()));
    }

    #[test]
    fn set_cookie_attributes_match_spec() {
        let header = set_cookie_header("abc", 43_200);
        assert_eq!(
            header,
            "dipi_session=abc; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=43200"
        );
        assert_eq!(
            clear_cookie_header(),
            "dipi_session=; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=0"
        );
    }

    #[test]
    fn login_body_parses_json_and_form() {
        assert_eq!(
            parse_login_token(br#"{"token":"s3cret"}"#, Some("application/json")).unwrap(),
            "s3cret"
        );
        assert_eq!(
            parse_login_token(
                b"token=s3cret%2B1&x=2",
                Some("application/x-www-form-urlencoded")
            )
            .unwrap(),
            "s3cret+1"
        );
        assert!(parse_login_token(br#"{"token":""}"#, Some("application/json")).is_err());
        assert!(parse_login_token(b"{}", None).is_err());
        assert!(parse_login_token(b"not json", None).is_err());
        assert!(parse_login_token(b"x=1", Some("application/x-www-form-urlencoded")).is_err());
    }
}
