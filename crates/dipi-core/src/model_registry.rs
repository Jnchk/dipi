use crate::config::{Settings, normalize_path};
use dipi_ai::models::provider_env_vars;
use dipi_ai::types::{Model, ModelCost, ThinkingLevel};
use dipi_ai::{ProviderError, builtin_models};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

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
    pub auth_header: bool,
}

pub struct ModelRegistry {
    pub models: Vec<Model>,
    pub provider_settings: BTreeMap<String, ProviderSettings>,
    pub auth: BTreeMap<String, AuthEntry>,
    pub diagnostics: Vec<String>,
    pub runtime_api_key: Option<String>,
}

fn config_shell_command(command: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        let shell = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        let mut cmd = std::process::Command::new(shell);
        cmd.arg("/C").arg(command);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}

impl ModelRegistry {
    pub fn load(agent_dir: &Path, cwd: &Path, runtime_api_key: Option<String>) -> Self {
        let mut reg = Self {
            models: builtin_models(),
            provider_settings: BTreeMap::new(),
            auth: BTreeMap::new(),
            diagnostics: Vec::new(),
            runtime_api_key,
        };
        reg.load_auth(agent_dir);
        let models_path = agent_dir.join("models.json");
        if models_path.exists() {
            reg.load_models_file(&models_path, cwd);
        }
        reg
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
                Value::String(key) => auth.api_key = Some(key.clone()),
                Value::Object(map) => {
                    if let Some(key) = map
                        .get("key")
                        .or_else(|| map.get("apiKey"))
                        .or_else(|| map.get("api_key"))
                        .and_then(|v| v.as_str())
                    {
                        auth.api_key = Some(key.to_string());
                    }
                    if let Some(token) = map
                        .get("access")
                        .or_else(|| map.get("access_token"))
                        .or_else(|| map.get("accessToken"))
                        .or_else(|| map.get("token"))
                        .and_then(|v| v.as_str())
                    {
                        auth.access_token = Some(token.to_string());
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

    fn load_models_file(&mut self, path: &Path, cwd: &Path) {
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
            let base_url = provider_obj
                .get("baseUrl")
                .and_then(|v| v.as_str())
                .map(|s| self.resolve_value(s, cwd));
            let api = provider_obj
                .get("api")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let api_key = provider_obj
                .get("apiKey")
                .and_then(|v| v.as_str())
                .map(|s| self.resolve_value(s, cwd));
            let headers =
                parse_headers(provider_obj.get("headers"), |v| self.resolve_value(v, cwd));
            let compat = provider_obj.get("compat").cloned();
            let auth_header = provider_obj
                .get("authHeader")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let ps = ProviderSettings {
                api: api.clone(),
                base_url: base_url.clone(),
                api_key: api_key.clone(),
                headers: headers.clone(),
                compat: compat.clone(),
                auth_header,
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
                        merged.insert(k.clone(), v.clone());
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
                        cwd,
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
                    if let Some(model) = self
                        .models
                        .iter_mut()
                        .find(|m| &m.provider == provider && &m.id == id)
                    {
                        let mut base = serde_json::to_value(&*model).unwrap_or(json!({}));
                        if let Some(base_obj) = base.as_object_mut() {
                            for (k, v) in obj {
                                if k == "cost" || k == "headers" || k == "compat" {
                                    if let Some(existing) = base_obj.get_mut(k) {
                                        deep_merge_value(existing, v);
                                    } else {
                                        base_obj.insert(k.clone(), v.clone());
                                    }
                                } else {
                                    base_obj.insert(k.clone(), v.clone());
                                }
                            }
                        }
                        if let Ok(updated) = serde_json::from_value::<Model>(base) {
                            *model = updated;
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_model_fields(
        &self,
        model: &mut Model,
        obj: &Map<String, Value>,
        provider: &str,
        provider_api: Option<&str>,
        provider_base_url: Option<&str>,
        provider_compat: Option<&Value>,
        provider_headers: &BTreeMap<String, String>,
        cwd: &Path,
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
            model.base_url = self.resolve_value(v, cwd);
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
                    deep_merge_value(&mut merged, compat);
                    model.compat = Some(merged);
                }
                (None, _) => model.compat = Some(compat.clone()),
            }
        }
        let mut headers = provider_headers.clone();
        let h = parse_headers(obj.get("headers"), |v| self.resolve_value(v, cwd));
        for (k, v) in h {
            headers.insert(k, v);
        }
        if !headers.is_empty() {
            model.headers = Some(headers);
        }
        if let Some(extra_obj) = obj.get("extra") {
            let _ = extra_obj;
        }
        if let Some(Value::Object(map)) = obj.get("extra").or(None) {
            for (k, v) in map {
                model.extra.insert(k.clone(), v.clone());
            }
        }
        let _ = provider;
    }

    pub fn resolve_value(&self, value: &str, cwd: &Path) -> String {
        if let Some(command) = value.strip_prefix('!') {
            let output = config_shell_command(command).current_dir(cwd).output();
            if let Ok(out) = output
                && out.status.success()
            {
                return String::from_utf8_lossy(&out.stdout).trim().to_string();
            }
            return String::new();
        }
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
                    if let Ok(v) = std::env::var(&name) {
                        out.push_str(&v);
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
                if let Ok(v) = std::env::var(&name) {
                    out.push_str(&v);
                } else {
                    // Preserve unresolved reference like Pi's config resolver (undefined causes failure).
                    let literal: String = chars[i..end].iter().collect();
                    out.push_str(&literal);
                }
                i = end;
                continue;
            }
            out.push('$');
            i += 1;
        }
        out
    }

    pub fn provider_api_key(&self, provider: &str) -> Option<String> {
        if let Some(key) = &self.runtime_api_key {
            return Some(key.clone());
        }
        if let Some(auth) = self.auth.get(provider) {
            if let Some(k) = &auth.api_key {
                let resolved = self.resolve_value(k, Path::new("."));
                if !resolved.is_empty() && !resolved.starts_with('$') {
                    return Some(resolved);
                }
            }
            if let Some(t) = &auth.access_token {
                return Some(t.clone());
            }
        }
        if let Some(ps) = self.provider_settings.get(provider)
            && let Some(k) = &ps.api_key
        {
            let resolved = self.resolve_value(k, Path::new("."));
            if !resolved.is_empty() && !resolved.starts_with('$') {
                return Some(resolved);
            }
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
                headers.insert(k.clone(), v.clone());
            }
        }
        headers
    }

    pub fn has_auth(&self, provider: &str) -> bool {
        if self.provider_api_key(provider).is_some() {
            return true;
        }
        let headers = self.provider_headers(provider);
        headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case("x-api-key"))
    }

    pub fn is_available(&self, model: &Model) -> bool {
        self.has_auth(&model.provider)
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
        if api_key.is_none() && !self.has_auth(&model.provider) {
            return Err(ProviderError::new(format!(
                "No API key found for provider \"{}\"",
                model.provider
            )));
        }
        let mut headers = self.provider_headers(&model.provider);
        if let Some(mh) = &model.headers {
            for (k, v) in mh {
                headers.insert(k.clone(), v.clone());
            }
        }
        Ok(ResolvedModel {
            model: model.clone(),
            api_key,
            headers,
        })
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

    pub fn validate_models_file_schema(raw: &Value) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        let Some(providers) = raw.get("providers").and_then(|v| v.as_object()) else {
            errors.push("providers object is required".into());
            return Err(errors);
        };
        let mut seen_providers = HashSet::new();
        for (name, provider) in providers {
            if !seen_providers.insert(name.clone()) {
                errors.push(format!("duplicate provider {name}"));
            }
            if !provider.is_object() {
                errors.push(format!("provider \"{name}\" must be an object"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn parse_headers(
    value: Option<&Value>,
    resolve: impl Fn(&str) -> String,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(obj) = value.and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                out.insert(k.clone(), resolve(s));
            }
        }
    }
    out
}

fn deep_merge_value(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                if let Some(existing) = b.get_mut(k) {
                    deep_merge_value(existing, v);
                } else {
                    b.insert(k.clone(), v.clone());
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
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
        return l;
    }
    if let Some(level) = &settings.default_thinking_level
        && let Some(l) = ThinkingLevel::parse(level)
    {
        return model.clamp_thinking(l);
    }
    model.clamp_thinking(ThinkingLevel::Medium)
}

pub fn resolve_relative(path: &str, base: &Path) -> std::path::PathBuf {
    let expanded = crate::config::expand_tilde(Path::new(path));
    normalize_path(&expanded, base)
}

pub fn default_agent_dir() -> std::path::PathBuf {
    crate::config::default_agent_dir()
}
