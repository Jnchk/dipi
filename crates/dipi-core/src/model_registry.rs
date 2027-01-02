use crate::config::{Settings, expand_tilde_with_home, home_dir};
use dipi_ai::models::provider_env_vars;
use dipi_ai::types::{Model, ModelCost, ThinkingLevel};
use dipi_ai::{ProviderError, builtin_models};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct AuthEntry {
    pub api_key: Option<String>,
    pub access_token: Option<String>,
    pub base_url: Option<String>,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub model: Model,
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub struct ProviderSettings {
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub compat: Option<Value>,
}

pub struct ModelRegistry {
    pub models: Vec<Model>,
    pub provider_settings: BTreeMap<String, ProviderSettings>,
    pub auth: BTreeMap<String, AuthEntry>,
    pub diagnostics: Vec<String>,
    pub runtime_api_key: Option<String>,
    /// Server-owned configuration root (resolved agent dir). Relative paths and
    /// `!command` helpers resolve against this directory, never a session cwd.
    pub config_dir: PathBuf,
    /// Sanitized diagnostics for provider API key resolution failures.
    pub api_key_errors: BTreeMap<String, String>,
}

fn insert_header_ci(headers: &mut BTreeMap<String, String>, key: &str, value: String) {
    headers.retain(|existing, _| !existing.eq_ignore_ascii_case(key));
    headers.insert(key.to_string(), value);
}

fn merge_json_headers(existing: &mut Value, fresh: &Value) {
    let (Some(existing_map), Some(fresh_map)) = (existing.as_object_mut(), fresh.as_object())
    else {
        *existing = fresh.clone();
        return;
    };
    for (key, value) in fresh_map {
        existing_map.retain(|existing_key, _| !existing_key.eq_ignore_ascii_case(key));
        existing_map.insert(key.clone(), value.clone());
    }
}

fn lookup_config_env(name: &str) -> Option<String> {
    if name == "HOME" {
        if let Ok(value) = std::env::var("HOME")
            && !value.is_empty()
        {
            return Some(value);
        }
        return Some(home_dir().to_string_lossy().into_owned());
    }
    std::env::var(name).ok()
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Strip control sequences and redact likely secrets from diagnostic text.
fn redact_diagnostic(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let redacted = dipi_ai::redact::redact_sensitive(&cleaned);
    let joined = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut truncated: String = joined.chars().take(300).collect();
    if joined.chars().count() > 300 {
        truncated.push_str(" …");
    }
    truncated
}

impl ModelRegistry {
    /// Load models/auth using the server-owned agent/config directory.
    ///
    /// `$HOME`/`~` and `!command` helpers resolve from the server process
    /// environment and this directory; a session workspace cwd never affects
    /// credential/config resolution.
    pub fn load(agent_dir: &Path, runtime_api_key: Option<String>) -> Self {
        let mut reg = Self {
            models: builtin_models(),
            provider_settings: BTreeMap::new(),
            auth: BTreeMap::new(),
            diagnostics: Vec::new(),
            runtime_api_key,
            config_dir: agent_dir.to_path_buf(),
            api_key_errors: BTreeMap::new(),
        };
        reg.load_auth(agent_dir);
        let models_path = agent_dir.join("models.json");
        if models_path.exists() {
            reg.load_models_file(&models_path);
        }
        reg
    }

    fn resolve_provider_api_key(&mut self, provider: &str, raw: &str) -> Option<String> {
        self.resolve_provider_secret(provider, "API key", raw)
    }

    fn resolve_provider_secret(&mut self, provider: &str, kind: &str, raw: &str) -> Option<String> {
        match self.resolve_value_checked(raw) {
            Ok(resolved) => {
                let resolved = resolved.trim().to_string();
                if !resolved.is_empty() && !resolved.starts_with('$') {
                    Some(resolved)
                } else {
                    None
                }
            }
            Err(error) => {
                let diagnostic =
                    format!("Failed to resolve {kind} for provider \"{provider}\": {error}");
                self.diagnostics.push(diagnostic.clone());
                self.api_key_errors.insert(provider.to_string(), diagnostic);
                None
            }
        }
    }

    fn load_auth(&mut self, agent_dir: &Path) {
        let path = agent_dir.join("auth.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            self.diagnostics
                .push(format!("Failed to parse {}", path.display()));
            return;
        };
        let Some(obj) = value.as_object() else { return };
        for (provider, entry) in obj {
            let mut auth = AuthEntry::default();
            match entry {
                Value::String(key) => {
                    auth.api_key = self.resolve_provider_api_key(provider, key);
                }
                Value::Object(map) => {
                    if let Some(key) = map
                        .get("key")
                        .or_else(|| map.get("apiKey"))
                        .or_else(|| map.get("api_key"))
                        .and_then(|v| v.as_str())
                    {
                        auth.api_key = self.resolve_provider_api_key(provider, key);
                    }
                    if let Some(token) = map
                        .get("access")
                        .or_else(|| map.get("access_token"))
                        .or_else(|| map.get("accessToken"))
                        .or_else(|| map.get("token"))
                        .and_then(|v| v.as_str())
                    {
                        auth.access_token =
                            self.resolve_provider_secret(provider, "access token", token);
                    }
                    if let Some(base) = map.get("baseUrl").and_then(|v| v.as_str()) {
                        auth.base_url = Some(base.to_string());
                    }
                }
                _ => {}
            }
            if auth.api_key.is_some() || auth.access_token.is_some() {
                self.auth.insert(provider.clone(), auth);
            }
        }
    }

    fn load_models_file(&mut self, path: &Path) {
        let raw = match std::fs::read_to_string(path) {
            Ok(r) => r,
            Err(e) => {
                self.diagnostics.push(format!("{}: {e}", path.display()));
                return;
            }
        };
        let value: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                self.diagnostics.push(format!("{}: {e}", path.display()));
                return;
            }
        };
        let Some(providers) = value.get("providers").and_then(|v| v.as_object()) else {
            return;
        };
        for (provider, raw_provider) in providers {
            let Some(provider_obj) = raw_provider.as_object() else {
                self.diagnostics.push(format!(
                    "models.json provider \"{provider}\" must be an object"
                ));
                continue;
            };
            let base_url = match provider_obj.get("baseUrl").and_then(|v| v.as_str()) {
                Some(raw) => match self.resolve_value_checked(raw) {
                    Ok(resolved) => Some(resolved),
                    Err(error) => {
                        self.diagnostics.push(format!(
                            "models.json provider \"{provider}\": baseUrl resolution failed: {error}"
                        ));
                        None
                    }
                },
                None => None,
            };
            let api = provider_obj
                .get("api")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let api_key = provider_obj
                .get("apiKey")
                .and_then(|v| v.as_str())
                .and_then(|s| self.resolve_provider_api_key(provider, s));
            let mut headers = BTreeMap::new();
            if let Some(obj) = provider_obj.get("headers").and_then(|v| v.as_object()) {
                for (key, value) in obj {
                    let Some(raw) = value.as_str() else {
                        continue;
                    };
                    match self.resolve_value_checked(raw) {
                        Ok(resolved) => {
                            insert_header_ci(&mut headers, key, resolved);
                        }
                        Err(error) => self.diagnostics.push(format!(
                            "models.json provider \"{provider}\": header \"{key}\" resolution failed: {error}"
                        )),
                    }
                }
            }
            let compat = provider_obj.get("compat").cloned();
            let ps = ProviderSettings {
                api: api.clone(),
                base_url: base_url.clone(),
                api_key: api_key.clone(),
                headers: headers.clone(),
                compat: compat.clone(),
            };
            self.provider_settings.insert(provider.clone(), ps);

            // Apply provider-level baseUrl/api/compat/headers to existing built-in models.
            for model in self.models.iter_mut().filter(|m| &m.provider == provider) {
                if let Some(b) = &base_url {
                    model.base_url = b.clone();
                }
                if let Some(a) = &api {
                    model.api = a.clone();
                }
                if let Some(c) = &compat {
                    model.compat = Some(c.clone());
                }
                if !headers.is_empty() {
                    let mut merged = model.headers.clone().unwrap_or_default();
                    for (k, v) in &headers {
                        insert_header_ci(&mut merged, k, v.clone());
                    }
                    model.headers = Some(merged);
                }
            }

            if let Some(models) = provider_obj.get("models").and_then(|v| v.as_array()) {
                for entry in models {
                    let Some(obj) = entry.as_object() else {
                        self.diagnostics.push(format!(
                            "models.json provider \"{provider}\": model entry must be an object"
                        ));
                        continue;
                    };
                    let entry_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("chat");
                    if entry_type != "chat" {
                        continue;
                    }
                    let Some(id) = obj.get("id").and_then(|v| v.as_str()) else {
                        self.diagnostics.push(format!(
                            "models.json provider \"{provider}\": model id is required"
                        ));
                        continue;
                    };
                    let existing_idx = self
                        .models
                        .iter()
                        .position(|m| &m.provider == provider && m.id == id);
                    let mut model = if let Some(idx) = existing_idx {
                        self.models.remove(idx)
                    } else {
                        Model {
                            id: id.to_string(),
                            name: id.to_string(),
                            api: api.clone().unwrap_or_else(|| "openai-completions".into()),
                            provider: provider.clone(),
                            base_url: base_url
                                .clone()
                                .unwrap_or_else(|| "http://localhost:8080/v1".into()),
                            reasoning: false,
                            input: vec!["text".into()],
                            context_window: 128_000,
                            max_tokens: 16_384,
                            cost: ModelCost::default(),
                            headers: None,
                            compat: compat.clone(),
                            input_limits: None,
                            thinking_level_map: None,
                            sampling_params: None,
                            sampling_params_by_thinking_level: None,
                            prompt_cache: None,
                            extra: Default::default(),
                        }
                    };
                    self.apply_model_fields(
                        &mut model,
                        obj,
                        provider,
                        api.as_deref(),
                        base_url.as_deref(),
                        compat.as_ref(),
                        &headers,
                    );
                    self.models.push(model);
                }
            }

            if let Some(overrides) = provider_obj
                .get("modelOverrides")
                .and_then(|v| v.as_object())
            {
                for (id, over) in overrides {
                    let Some(obj) = over.as_object() else {
                        continue;
                    };
                    let Some(pos) = self
                        .models
                        .iter()
                        .position(|m| &m.provider == provider && &m.id == id)
                    else {
                        continue;
                    };
                    let mut base = serde_json::to_value(&self.models[pos]).unwrap_or(json!({}));
                    if let Some(base_obj) = base.as_object_mut() {
                        for (k, v) in obj {
                            if k == "baseUrl" {
                                let Some(raw) = v.as_str() else {
                                    self.diagnostics.push(format!(
                                        "models.json provider \"{provider}\": model override \"{id}\" baseUrl must be a string"
                                    ));
                                    continue;
                                };
                                match self.resolve_value_checked(raw) {
                                    Ok(resolved) => {
                                        base_obj.insert(k.clone(), json!(resolved));
                                    }
                                    Err(error) => self.diagnostics.push(format!(
                                        "models.json provider \"{provider}\": model override \"{id}\" baseUrl resolution failed: {error}"
                                    )),
                                }
                            } else if k == "headers" {
                                let Some(headers) = v.as_object() else {
                                    self.diagnostics.push(format!(
                                        "models.json provider \"{provider}\": model override \"{id}\" headers must be an object"
                                    ));
                                    continue;
                                };
                                let mut resolved = Map::new();
                                for (header, raw) in headers {
                                    let Some(raw) = raw.as_str() else {
                                        self.diagnostics.push(format!(
                                            "models.json provider \"{provider}\": model override \"{id}\" header \"{header}\" must be a string"
                                        ));
                                        continue;
                                    };
                                    match self.resolve_value_checked(raw) {
                                        Ok(value) => {
                                            resolved.insert(header.clone(), json!(value));
                                        }
                                        Err(error) => self.diagnostics.push(format!(
                                            "models.json provider \"{provider}\": model override \"{id}\" header \"{header}\" resolution failed: {error}"
                                        )),
                                    }
                                }
                                let resolved = Value::Object(resolved);
                                if let Some(existing) = base_obj.get_mut("headers") {
                                    merge_json_headers(existing, &resolved);
                                } else {
                                    base_obj.insert(k.clone(), resolved);
                                }
                            } else if k == "cost" || k == "compat" {
                                if let Some(existing) = base_obj.get_mut(k) {
                                    crate::config::deep_merge(existing, v);
                                } else {
                                    base_obj.insert(k.clone(), v.clone());
                                }
                            } else {
                                base_obj.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    match serde_json::from_value::<Model>(base) {
                        Ok(updated) => self.models[pos] = updated,
                        Err(error) => self.diagnostics.push(format!(
                            "models.json provider \"{provider}\": model override \"{id}\" is invalid: {error}"
                        )),
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_model_fields(
        &mut self,
        model: &mut Model,
        obj: &Map<String, Value>,
        provider: &str,
        provider_api: Option<&str>,
        provider_base_url: Option<&str>,
        provider_compat: Option<&Value>,
        provider_headers: &BTreeMap<String, String>,
    ) {
        if let Some(v) = obj.get("name").and_then(|v| v.as_str()) {
            model.name = v.to_string();
        }
        if let Some(v) = obj.get("api").and_then(|v| v.as_str()) {
            model.api = v.to_string();
        } else if let Some(a) = provider_api {
            model.api = a.to_string();
        }
        if let Some(v) = obj.get("baseUrl").and_then(|v| v.as_str()) {
            match self.resolve_value_checked(v) {
                Ok(resolved) => model.base_url = resolved,
                Err(error) => self.diagnostics.push(format!(
                    "models.json provider \"{provider}\": model \"{}\" baseUrl resolution failed: {error}",
                    model.id
                )),
            }
        } else if let Some(b) = provider_base_url {
            model.base_url = b.to_string();
        }
        if let Some(v) = obj.get("reasoning").and_then(|v| v.as_bool()) {
            model.reasoning = v;
        }
        if let Some(arr) = obj.get("input").and_then(|v| v.as_array()) {
            model.input = arr
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect();
        }
        if let Some(v) = obj.get("contextWindow").and_then(|v| v.as_u64()) {
            model.context_window = v;
        }
        if let Some(v) = obj.get("maxTokens").and_then(|v| v.as_u64()) {
            model.max_tokens = v;
        }
        if let Some(cost) = obj.get("cost").and_then(|v| v.as_object()) {
            if let Some(v) = cost.get("input").and_then(|v| v.as_f64()) {
                model.cost.input = v;
            }
            if let Some(v) = cost.get("output").and_then(|v| v.as_f64()) {
                model.cost.output = v;
            }
            if let Some(v) = cost.get("cacheRead").and_then(|v| v.as_f64()) {
                model.cost.cache_read = v;
            }
            if let Some(v) = cost.get("cacheWrite").and_then(|v| v.as_f64()) {
                model.cost.cache_write = v;
            }
        }
        if let Some(limits) = obj.get("inputLimits") {
            model.input_limits = Some(limits.clone());
        }
        if let Some(map) = obj.get("thinkingLevelMap").and_then(|v| v.as_object()) {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                out.insert(k.clone(), v.as_str().map(|s| s.to_string()));
            }
            model.thinking_level_map = Some(out);
        }
        if let Some(sp) = obj.get("samplingParams").and_then(|v| v.as_object()) {
            model.sampling_params = Some(sp.clone());
        }
        if let Some(sp) = obj
            .get("samplingParamsByThinkingLevel")
            .and_then(|v| v.as_object())
        {
            model.sampling_params_by_thinking_level = Some(sp.clone());
        }
        if let Some(pc) = obj.get("promptCache") {
            model.prompt_cache = Some(pc.clone());
        }
        if let Some(compat) = obj.get("compat") {
            match (provider_compat, obj.contains_key("compat")) {
                (Some(base), _) => {
                    let mut merged = base.clone();
                    crate::config::deep_merge(&mut merged, compat);
                    model.compat = Some(merged);
                }
                (None, _) => model.compat = Some(compat.clone()),
            }
        }
        let mut headers = provider_headers.clone();
        if let Some(map) = obj.get("headers").and_then(|v| v.as_object()) {
            for (key, value) in map {
                let Some(raw) = value.as_str() else {
                    continue;
                };
                match self.resolve_value_checked(raw) {
                    Ok(resolved) => {
                        insert_header_ci(&mut headers, key, resolved);
                    }
                    Err(error) => self.diagnostics.push(format!(
                        "models.json provider \"{provider}\": model \"{}\" header \"{key}\" resolution failed: {error}",
                        model.id
                    )),
                }
            }
        }
        if !headers.is_empty() {
            model.headers = Some(headers);
        }
        if let Some(Value::Object(map)) = obj.get("extra") {
            for (k, v) in map {
                model.extra.insert(k.clone(), v.clone());
            }
        }
    }

    /// Resolve a config value against the server-owned configuration context.
    /// `!command` runs in the server agent/config directory with the server
    /// home environment; `$HOME`/`${HOME}`/leading `~` use the server home.
    pub fn resolve_value_checked(&self, value: &str) -> Result<String, String> {
        if let Some(command) = value.strip_prefix('!') {
            let home = home_dir();
            let cwd = &self.config_dir;
            if !cwd.is_dir() {
                return Err(format!(
                    "command working directory does not exist: {}",
                    cwd.display()
                ));
            }
            let mut cmd = dipi_ai::util::shell_command(command);
            cmd.current_dir(cwd);
            cmd.env("HOME", &home);
            #[cfg(windows)]
            {
                cmd.env("USERPROFILE", &home);
            }
            let output = cmd
                .output()
                .map_err(|e| format!("failed to start command: {e}"))?;
            if !output.status.success() {
                let status = match output.status.code() {
                    Some(code) => format!("exit status {code}"),
                    None => "terminated by signal".to_string(),
                };
                let stderr = redact_diagnostic(&String::from_utf8_lossy(&output.stderr));
                if stderr.is_empty() {
                    return Err(format!("command failed ({status})"));
                }
                return Err(format!("command failed ({status}): {stderr}"));
            }
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
        }
        let value = if value == "~" || value.starts_with("~/") || value.starts_with("~\\") {
            expand_tilde_with_home(Path::new(value), &home_dir())
                .to_string_lossy()
                .into_owned()
        } else {
            value.to_string()
        };
        let mut out = String::new();
        let chars: Vec<char> = value.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] != '$' {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            if i + 1 >= chars.len() {
                out.push('$');
                break;
            }
            let next = chars[i + 1];
            if next == '$' || next == '!' {
                out.push(next);
                i += 2;
                continue;
            }
            if next == '{' {
                if let Some(rel) = chars[i + 2..].iter().position(|c| *c == '}') {
                    let end = i + 2 + rel;
                    let name: String = chars[i + 2..end].iter().collect();
                    if valid_env_name(&name) {
                        let Some(value) = lookup_config_env(&name) else {
                            return Err(format!("environment variable {name} is not set"));
                        };
                        out.push_str(&value);
                    } else {
                        let literal: String = chars[i..=end].iter().collect();
                        out.push_str(&literal);
                    }
                    i = end + 1;
                    continue;
                }
                out.push('$');
                i += 1;
                continue;
            }
            if next.is_ascii_alphabetic() || next == '_' {
                let mut end = i + 2;
                while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
                let name: String = chars[i + 1..end].iter().collect();
                let Some(value) = lookup_config_env(&name) else {
                    return Err(format!("environment variable {name} is not set"));
                };
                out.push_str(&value);
                i = end;
                continue;
            }
            out.push('$');
            i += 1;
        }
        Ok(out)
    }

    pub fn resolve_value(&self, value: &str) -> String {
        self.resolve_value_checked(value).unwrap_or_default()
    }

    pub fn provider_api_key(&self, provider: &str) -> Option<String> {
        if let Some(key) = &self.runtime_api_key
            && !key.trim().is_empty()
        {
            return Some(key.clone());
        }
        if let Some(auth) = self.auth.get(provider) {
            if let Some(k) = &auth.api_key
                && !k.is_empty()
                && !k.starts_with('$')
            {
                return Some(k.clone());
            }
            if let Some(t) = &auth.access_token {
                return Some(t.clone());
            }
        }
        if let Some(ps) = self.provider_settings.get(provider)
            && let Some(k) = &ps.api_key
            && !k.is_empty()
            && !k.starts_with('$')
        {
            return Some(k.clone());
        }
        for var in provider_env_vars(provider) {
            if let Ok(v) = std::env::var(var)
                && !v.trim().is_empty()
            {
                return Some(v);
            }
        }
        None
    }

    pub fn provider_headers(&self, provider: &str) -> BTreeMap<String, String> {
        let mut headers = BTreeMap::new();
        if let Some(ps) = self.provider_settings.get(provider) {
            for (k, v) in &ps.headers {
                insert_header_ci(&mut headers, k, v.clone());
            }
        }
        headers
    }

    pub fn has_auth(&self, provider: &str) -> bool {
        if self.provider_api_key(provider).is_some() {
            return true;
        }
        headers_have_auth(&self.provider_headers(provider))
    }

    pub fn model_has_auth(&self, model: &Model) -> bool {
        if self.provider_api_key(&model.provider).is_some() {
            return true;
        }
        if headers_have_auth(&self.provider_headers(&model.provider)) {
            return true;
        }
        model.headers.as_ref().is_some_and(headers_have_auth)
    }

    pub fn is_available(&self, model: &Model) -> bool {
        self.model_has_auth(model)
    }

    pub fn available_models(&self) -> Vec<Model> {
        self.models
            .iter()
            .filter(|m| self.is_available(m))
            .cloned()
            .collect()
    }

    pub fn find(&self, provider: &str, model_id: &str) -> Option<Model> {
        self.models
            .iter()
            .find(|m| m.provider == provider && m.id == model_id)
            .cloned()
    }

    pub fn resolve_model(
        &self,
        provider: Option<&str>,
        model_pattern: Option<&str>,
    ) -> Result<(Model, Option<ThinkingLevel>), String> {
        if let Some(pattern) = model_pattern {
            let (base_pattern, thinking) = split_thinking_suffix(pattern);
            let mut candidates: Vec<&Model> = self
                .models
                .iter()
                .filter(|m| provider.is_none_or(|p| m.provider == p))
                .collect();
            let exact: Vec<&Model> = candidates
                .iter()
                .copied()
                .filter(|m| {
                    m.id == base_pattern
                        || format!("{}/{}", m.provider, m.id) == base_pattern
                        || m.name.eq_ignore_ascii_case(base_pattern)
                })
                .collect();
            if !exact.is_empty() {
                let chosen = exact
                    .iter()
                    .find(|m| self.is_available(m))
                    .copied()
                    .unwrap_or(exact[0]);
                return Ok((chosen.clone(), thinking));
            }
            // Remove candidates that don't fuzzy match.
            let query = base_pattern.to_lowercase();
            candidates.retain(|m| {
                let id = m.id.to_lowercase();
                let name = m.name.to_lowercase();
                let combined = format!("{}/{}", m.provider.to_lowercase(), id);
                id.contains(&query)
                    || name.contains(&query)
                    || combined.contains(&query)
                    || fuzzy_subsequence(&query, &id)
                    || fuzzy_subsequence(&query, &name)
            });
            if !candidates.is_empty() {
                let chosen = candidates
                    .iter()
                    .find(|m| self.is_available(m))
                    .copied()
                    .unwrap_or(candidates[0]);
                return Ok((chosen.clone(), thinking));
            }
            return Err(format!("Model not found: {pattern}"));
        }
        Ok((self.default_model(provider)?, None))
    }

    pub fn default_model(&self, provider: Option<&str>) -> Result<Model, String> {
        let settings = Settings::default();
        self.default_model_with_settings(&settings, provider)
    }

    pub fn default_model_with_settings(
        &self,
        settings: &Settings,
        provider: Option<&str>,
    ) -> Result<Model, String> {
        let provider_filter = provider.or(settings.default_provider.as_deref());
        if let (Some(p), Some(m)) = (
            settings.default_provider.as_deref(),
            settings.default_model.as_deref(),
        ) && provider.is_none_or(|pf| pf == p)
            && let Some(model) = self.find(p, m)
        {
            return Ok(model);
        }
        if let Some(m) = settings.default_model.as_deref()
            && let Ok((model, _)) = self.resolve_model(provider_filter, Some(m))
        {
            return Ok(model);
        }
        if let Some(p) = provider_filter {
            if let Some(model) = self
                .models
                .iter()
                .find(|m| m.provider == p && self.is_available(m))
                .or_else(|| self.models.iter().find(|m| m.provider == p))
            {
                return Ok(model.clone());
            }
            return Err(format!("No models found for provider: {p}"));
        }
        if let Some(model) = self.available_models().into_iter().next() {
            return Ok(model);
        }
        self.models
            .first()
            .cloned()
            .ok_or_else(|| "No models available".to_string())
    }

    pub fn resolve_for_stream(&self, model: &Model) -> Result<ResolvedModel, ProviderError> {
        let api_key = self.provider_api_key(&model.provider);
        let mut headers = self.provider_headers(&model.provider);
        if let Some(mh) = &model.headers {
            for (k, v) in mh {
                insert_header_ci(&mut headers, k, v.clone());
            }
        }
        if api_key.is_none() && !headers_have_auth(&headers) {
            if let Some(error) = self.api_key_errors.get(&model.provider) {
                return Err(ProviderError::new(error.clone()).with_retryable(false));
            }
            return Err(ProviderError::new(format!(
                "No API key found for provider \"{}\"",
                model.provider
            )));
        }
        Ok(ResolvedModel {
            model: model.clone(),
            api_key,
            headers,
        })
    }

    /// Restrict the registry to models matching any `--models` scope pattern.
    /// Patterns are comma-free individual entries; `*` wildcard matching and
    /// case-insensitive substring matches on provider/id, id, and name are accepted.
    pub fn filter_models(&mut self, patterns: &[String]) {
        let scopes: Vec<String> = patterns
            .iter()
            .map(|pattern| pattern.trim().to_ascii_lowercase())
            .filter(|pattern| !pattern.is_empty())
            .collect();
        if scopes.is_empty() {
            return;
        }
        self.models.retain(|model| {
            let id = model.id.to_ascii_lowercase();
            let provider = model.provider.to_ascii_lowercase();
            let full = format!("{provider}/{id}");
            let name = model.name.to_ascii_lowercase();
            scopes.iter().any(|scope| {
                if scope.contains('*') {
                    crate::config::tool_pattern_match(scope, &full)
                        || crate::config::tool_pattern_match(scope, &id)
                        || crate::config::tool_pattern_match(scope, &name)
                } else {
                    full == *scope
                        || id == *scope
                        || id.contains(scope.as_str())
                        || name.contains(scope.as_str())
                        || full.contains(scope.as_str())
                }
            })
        });
    }

    pub fn list_model_lines(&self, search: Option<&str>) -> Vec<String> {
        let q = search.map(|s| s.to_lowercase());
        let mut lines = Vec::new();
        for model in &self.models {
            let line = format!(
                "{}/{}  {}  [{}]",
                model.provider, model.id, model.name, model.api
            );
            if let Some(q) = &q
                && !line.to_lowercase().contains(q)
            {
                continue;
            }
            lines.push(line);
        }
        lines
    }

    pub fn all_models(&self) -> Vec<Model> {
        self.models.clone()
    }
}

fn headers_have_auth(headers: &BTreeMap<String, String>) -> bool {
    headers.keys().any(|k| {
        k.eq_ignore_ascii_case("authorization")
            || k.eq_ignore_ascii_case("x-api-key")
            || k.eq_ignore_ascii_case("x-goog-api-key")
            || k.eq_ignore_ascii_case("api-key")
    })
}

fn split_thinking_suffix(pattern: &str) -> (&str, Option<ThinkingLevel>) {
    if let Some((base, suffix)) = pattern.rsplit_once(':')
        && let Some(level) = ThinkingLevel::parse(suffix)
    {
        return (base, Some(level));
    }
    (pattern, None)
}

fn fuzzy_subsequence(query: &str, target: &str) -> bool {
    let mut target_chars = target.chars();
    for q in query.chars() {
        if q.is_whitespace() || q == '-' || q == '_' || q == '/' {
            continue;
        }
        let mut found = false;
        for t in target_chars.by_ref() {
            if t == q {
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
    }
    true
}

pub fn resolve_session_model_settings(settings: &Settings, model: &Model) -> ThinkingLevel {
    let key = format!("{}/{}", model.provider, model.id);
    if let Some(level) = settings.model_thinking_levels.get(&key)
        && let Some(l) = ThinkingLevel::parse(level)
    {
        return model.clamp_thinking(l);
    }
    if let Some(level) = &settings.default_thinking_level
        && let Some(l) = ThinkingLevel::parse(level)
    {
        return model.clamp_thinking(l);
    }
    model.clamp_thinking(ThinkingLevel::Medium)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_models(agent_dir: &Path, provider: &str, api_key: &str) {
        std::fs::write(
            agent_dir.join("models.json"),
            json!({
                "providers": {
                    provider: {
                        "api": "openai-completions",
                        "baseUrl": "http://127.0.0.1:1/v1",
                        "apiKey": api_key,
                        "models": [{ "id": "test-model" }]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn command_api_key_resolves_in_agent_dir() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("server-agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(agent_dir.join("credential.txt"), "server-key\n").unwrap();
        let command = if cfg!(windows) {
            "!type credential.txt"
        } else {
            "!cat credential.txt"
        };
        write_models(&agent_dir, "test-provider", command);
        let registry = ModelRegistry::load(&agent_dir, None);
        assert_eq!(
            registry.provider_api_key("test-provider").as_deref(),
            Some("server-key")
        );
        let model = registry.find("test-provider", "test-model").unwrap();
        let resolved = registry.resolve_for_stream(&model).unwrap();
        assert_eq!(resolved.api_key.as_deref(), Some("server-key"));
        assert!(
            registry.diagnostics.is_empty(),
            "{:?}",
            registry.diagnostics
        );
    }

    #[test]
    fn session_cwd_is_not_part_of_registry_load() {
        // Compile-time signature guarantee: ModelRegistry::load takes only the
        // server agent dir and runtime API key, never a session workspace cwd.
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        write_models(&agent_dir, "test-provider", "plain-key");
        let registry = ModelRegistry::load(&agent_dir, None);
        assert_eq!(registry.config_dir, agent_dir);
        assert_eq!(
            registry.provider_api_key("test-provider").as_deref(),
            Some("plain-key")
        );
    }

    #[test]
    fn tilde_and_home_variables_use_server_home() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let registry = ModelRegistry::load(&agent_dir, None);
        let home = home_dir();
        let tilde = registry.resolve_value_checked("~/.dipi/cred").unwrap();
        assert_eq!(PathBuf::from(tilde), home.join(".dipi").join("cred"));
        let tilde_win = registry.resolve_value_checked("~\\dipi\\cred").unwrap();
        assert!(
            PathBuf::from(&tilde_win).starts_with(&home),
            "expected server home prefix: {tilde_win}"
        );
        let var = registry.resolve_value_checked("$HOME/key").unwrap();
        assert_eq!(PathBuf::from(var), home.join("key"));
        let braced = registry.resolve_value_checked("${HOME}/key").unwrap();
        assert_eq!(PathBuf::from(braced), home.join("key"));
    }

    #[test]
    fn command_failure_diagnostic_not_disguised_as_no_api_key() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        write_models(&agent_dir, "test-provider", "!exit 3");
        let registry = ModelRegistry::load(&agent_dir, None);
        assert!(registry.provider_api_key("test-provider").is_none());
        assert!(
            registry
                .diagnostics
                .iter()
                .any(|d| d.contains("Failed to resolve API key") && d.contains("exit status 3")),
            "{:?}",
            registry.diagnostics
        );
        let model = registry.find("test-provider", "test-model").unwrap();
        let err = registry.resolve_for_stream(&model).unwrap_err();
        assert!(
            err.message.contains("Failed to resolve API key"),
            "{}",
            err.message
        );
        assert!(err.message.contains("exit status 3"), "{}", err.message);
        assert!(!err.message.contains("No API key"), "{}", err.message);
        assert!(!err.retryable);
    }

    #[cfg(unix)]
    #[test]
    fn command_failure_stderr_is_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        write_models(
            &agent_dir,
            "test-provider",
            "!printf 'Authorization: Bearer abcdefghijklmnopqrstuvwxyz token sk-1234567890abcdef denied' >&2; exit 2",
        );
        let registry = ModelRegistry::load(&agent_dir, None);
        let err = registry.api_key_errors.get("test-provider").unwrap();
        assert!(err.contains("exit status 2"), "{err}");
        assert!(err.contains("<redacted>"), "{err}");
        assert!(!err.contains("sk-1234567890abcdef"), "{err}");
        assert!(!err.contains("abcdefghijklmnopqrstuvwxyz"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn command_runs_with_server_home_env() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        write_models(&agent_dir, "test-provider", "!printf '%s' \"$HOME\"");
        let registry = ModelRegistry::load(&agent_dir, None);
        let expected = home_dir().to_string_lossy().into_owned();
        assert_eq!(
            registry.provider_api_key("test-provider").as_deref(),
            Some(expected.as_str())
        );
    }
    #[test]
    fn model_scope_filter_restricts_resolution_and_listing() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("models.json"),
            json!({
                "providers": {
                    "test-provider": {
                        "api": "openai-completions",
                        "baseUrl": "http://127.0.0.1:1/v1",
                        "apiKey": "k",
                        "models": [
                            {"id": "alpha-model", "name": "Alpha"},
                            {"id": "beta-model", "name": "Beta"}
                        ]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let mut registry = ModelRegistry::load(&agent_dir, None);
        registry.filter_models(&["beta".to_string()]);
        assert!(registry.find("test-provider", "beta-model").is_some());
        assert!(registry.find("test-provider", "alpha-model").is_none());
        assert!(
            registry
                .resolve_model(Some("test-provider"), Some("alpha-model"))
                .is_err()
        );
        registry.filter_models(&["test-provider/*".to_string()]);
        assert!(registry.find("test-provider", "beta-model").is_some());
    }

    #[cfg(test)]
    mod header_auth_tests {
        use super::*;

        #[test]
        fn x_goog_api_key_provider_header_satisfies_auth() {
            let dir = tempfile::tempdir().unwrap();
            let agent_dir = dir.path().join("agent");
            std::fs::create_dir_all(&agent_dir).unwrap();
            std::fs::write(
                agent_dir.join("models.json"),
                json!({
                    "providers": {
                        "google-header": {
                            "api": "google-generative-ai",
                            "baseUrl": "http://127.0.0.1:1",
                            "headers": {"x-goog-api-key": "header-key"},
                            "models": [{"id": "gemini-header"}]
                        }
                    }
                })
                .to_string(),
            )
            .unwrap();
            let registry = ModelRegistry::load(&agent_dir, None);
            assert!(registry.has_auth("google-header"));
            let model = registry.find("google-header", "gemini-header").unwrap();
            assert!(registry.is_available(&model));
            let resolved = registry.resolve_for_stream(&model).unwrap();
            assert_eq!(
                resolved.headers.get("x-goog-api-key").map(String::as_str),
                Some("header-key")
            );
        }

        #[test]
        fn model_level_auth_header_satisfies_auth() {
            let dir = tempfile::tempdir().unwrap();
            let agent_dir = dir.path().join("agent");
            std::fs::create_dir_all(&agent_dir).unwrap();
            std::fs::write(
                agent_dir.join("models.json"),
                json!({
                    "providers": {
                        "model-header": {
                            "api": "openai-completions",
                            "baseUrl": "http://127.0.0.1:1",
                            "models": [{
                                "id": "model-auth",
                                "headers": {"Authorization": "Bearer model-key"}
                            }]
                        }
                    }
                })
                .to_string(),
            )
            .unwrap();
            let registry = ModelRegistry::load(&agent_dir, None);
            let model = registry.find("model-header", "model-auth").unwrap();
            assert!(registry.is_available(&model));
            let resolved = registry.resolve_for_stream(&model).unwrap();
            assert_eq!(
                resolved.headers.get("Authorization").map(String::as_str),
                Some("Bearer model-key")
            );
        }
    }
}

#[cfg(test)]
mod auth_token_resolution_tests {
    use super::*;

    #[test]
    fn auth_json_access_token_resolves_command_helper() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(agent_dir.join("token.txt"), "oauth-from-command\n").unwrap();
        let command = if cfg!(windows) {
            "!type token.txt"
        } else {
            "!cat token.txt"
        };
        std::fs::write(
            agent_dir.join("auth.json"),
            json!({"test-provider": {"access": command}}).to_string(),
        )
        .unwrap();
        let registry = ModelRegistry::load(&agent_dir, None);
        assert_eq!(
            registry.provider_api_key("test-provider").as_deref(),
            Some("oauth-from-command")
        );
        assert!(
            registry.diagnostics.is_empty(),
            "{:?}",
            registry.diagnostics
        );
    }

    #[test]
    fn empty_runtime_api_key_falls_back_to_auth_json() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("auth.json"),
            json!({"runtime-empty-test-provider": {"key": "auth-key"}}).to_string(),
        )
        .unwrap();
        let registry = ModelRegistry::load(&agent_dir, Some("   ".into()));
        assert_eq!(
            registry
                .provider_api_key("runtime-empty-test-provider")
                .as_deref(),
            Some("auth-key")
        );
        assert!(registry.has_auth("runtime-empty-test-provider"));
        let registry = ModelRegistry::load(&agent_dir, Some("runtime-key".into()));
        assert_eq!(
            registry
                .provider_api_key("runtime-empty-test-provider")
                .as_deref(),
            Some("runtime-key")
        );
    }

    #[test]
    fn auth_json_access_token_failure_is_reported_in_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("auth.json"),
            json!({"test-provider": {"access": "!exit 4"}}).to_string(),
        )
        .unwrap();
        let registry = ModelRegistry::load(&agent_dir, None);
        assert!(registry.provider_api_key("test-provider").is_none());
        let err = registry.api_key_errors.get("test-provider").unwrap();
        assert!(
            err.contains("Failed to resolve access token") && err.contains("exit status 4"),
            "{err}"
        );
    }
}

#[cfg(test)]
mod model_override_resolution_tests {
    use super::*;

    #[test]
    fn model_and_override_base_url_and_headers_resolve_references() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("models.json"),
            json!({
                "providers": {
                    "mock": {
                        "api": "openai-completions",
                        "apiKey": "key",
                        "baseUrl": "http://127.0.0.1:1",
                        "headers": {"x-provider": "provider-value"},
                        "models": [{
                            "id": "m1",
                            "baseUrl": "$MODEL_BASE_URL",
                            "headers": {"x-model": "$MODEL_HEADER"}
                        }],
                        "modelOverrides": {
                            "m1": {
                                "baseUrl": "$OVERRIDE_BASE_URL",
                                "headers": {"x-override": "$OVERRIDE_HEADER"}
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let registry = ModelRegistry {
            models: builtin_models(),
            provider_settings: BTreeMap::new(),
            auth: BTreeMap::new(),
            diagnostics: Vec::new(),
            runtime_api_key: None,
            config_dir: agent_dir.clone(),
            api_key_errors: BTreeMap::new(),
        };
        // SAFETY: single-threaded test setup before registry load uses env.
        unsafe {
            std::env::set_var("MODEL_BASE_URL", "http://127.0.0.1:2");
            std::env::set_var("MODEL_HEADER", "model-header-value");
            std::env::set_var("OVERRIDE_BASE_URL", "http://127.0.0.1:3");
            std::env::set_var("OVERRIDE_HEADER", "override-header-value");
        }
        let registry = {
            let mut reg = registry;
            reg.load_models_file(&agent_dir.join("models.json"));
            reg
        };
        unsafe {
            std::env::remove_var("MODEL_BASE_URL");
            std::env::remove_var("MODEL_HEADER");
            std::env::remove_var("OVERRIDE_BASE_URL");
            std::env::remove_var("OVERRIDE_HEADER");
        }
        assert!(
            registry.diagnostics.is_empty(),
            "{:?}",
            registry.diagnostics
        );
        let model = registry.find("mock", "m1").unwrap();
        assert_eq!(model.base_url, "http://127.0.0.1:3");
        let headers = model.headers.as_ref().unwrap();
        assert_eq!(
            headers.get("x-provider").map(String::as_str),
            Some("provider-value")
        );
        assert_eq!(
            headers.get("x-model").map(String::as_str),
            Some("model-header-value")
        );
        assert_eq!(
            headers.get("x-override").map(String::as_str),
            Some("override-header-value")
        );
    }

    #[test]
    fn unresolved_model_override_references_produce_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("models.json"),
            json!({
                "providers": {
                    "mock": {
                        "api": "openai-completions",
                        "apiKey": "key",
                        "baseUrl": "http://127.0.0.1:1",
                        "models": [{
                            "id": "m1",
                            "headers": {"x-model": "$DIPI_MODEL_UNDEFINED_TEST"}
                        }],
                        "modelOverrides": {
                            "m1": {
                                "baseUrl": "$DIPI_OVERRIDE_UNDEFINED_TEST",
                                "headers": {"x-override": "$DIPI_HEADER_UNDEFINED_TEST"}
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let mut reg = ModelRegistry::load(&agent_dir, None);
        reg.diagnostics.clear();
        reg.load_models_file(&agent_dir.join("models.json"));
        let joined = reg.diagnostics.join("\n");
        assert!(joined.contains("x-model"), "{joined}");
        assert!(joined.contains("baseUrl"), "{joined}");
        assert!(joined.contains("x-override"), "{joined}");
        let model = reg.find("mock", "m1").unwrap();
        assert_eq!(model.base_url, "http://127.0.0.1:1");
        assert!(
            !model
                .headers
                .as_ref()
                .is_some_and(|h| h.contains_key("x-model"))
        );
    }
}

#[cfg(test)]
mod provider_base_url_failure_tests {
    use super::*;

    #[test]
    fn failed_provider_base_url_resolution_does_not_clear_model_urls() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("models.json"),
            json!({
                "providers": {
                    "openai": {
                        "baseUrl": "$DIPI_PROVIDER_BASE_URL_UNDEFINED_TEST",
                        "models": [{"id": "custom-openai"}]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let registry = ModelRegistry::load(&agent_dir, None);
        let builtin = registry.find("openai", "gpt-4o").unwrap();
        assert_eq!(builtin.base_url, "https://api.openai.com/v1");
        let custom = registry.find("openai", "custom-openai").unwrap();
        assert_eq!(custom.base_url, "http://localhost:8080/v1");
        assert!(
            registry
                .diagnostics
                .iter()
                .any(|d| d.contains("baseUrl resolution failed")),
            "{:?}",
            registry.diagnostics
        );
    }
}

#[cfg(test)]
mod header_case_merge_tests {
    use super::*;

    #[test]
    fn model_headers_override_provider_headers_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("models.json"),
            json!({
                "providers": {
                    "mock": {
                        "api": "openai-completions",
                        "baseUrl": "http://127.0.0.1:1/v1",
                        "headers": {"authorization": "Bearer provider", "x-provider": "p"},
                        "models": [{
                            "id": "m1",
                            "headers": {"Authorization": "Bearer model"}
                        }],
                        "modelOverrides": {
                            "m1": {
                                "headers": {"AUTHORIZATION": "Bearer override"}
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let registry = ModelRegistry::load(&agent_dir, None);
        let model = registry.find("mock", "m1").unwrap();
        let headers = model.headers.as_ref().unwrap();
        assert_eq!(
            headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .count(),
            1,
            "{headers:?}"
        );
        assert_eq!(
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.as_str()),
            Some("Bearer override")
        );
        let resolved = registry.resolve_for_stream(&model).unwrap();
        assert_eq!(
            resolved
                .headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .count(),
            1,
            "{:?}",
            resolved.headers
        );
        assert_eq!(
            resolved
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.as_str()),
            Some("Bearer override")
        );
    }
}

#[cfg(test)]
mod session_model_thinking_tests {
    use super::*;

    #[test]
    fn per_model_thinking_level_is_clamped_to_model_support() {
        let model: Model = serde_json::from_value(json!({
            "id": "plain",
            "name": "Plain",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1",
            "reasoning": false
        }))
        .unwrap();
        let mut settings = Settings::default();
        settings
            .model_thinking_levels
            .insert("mock/plain".into(), "high".into());
        assert_eq!(
            resolve_session_model_settings(&settings, &model),
            ThinkingLevel::Off
        );
        let reasoning: Model = serde_json::from_value(json!({
            "id": "thinker",
            "name": "Thinker",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1",
            "reasoning": true,
            "thinkingLevelMap": {"high": null}
        }))
        .unwrap();
        settings
            .model_thinking_levels
            .insert("mock/thinker".into(), "high".into());
        assert_eq!(
            resolve_session_model_settings(&settings, &reasoning),
            ThinkingLevel::Medium
        );
    }
}
