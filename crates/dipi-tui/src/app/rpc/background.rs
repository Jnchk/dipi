use super::*;

impl TuiApp {
    pub(crate) fn new_bg_tag(&mut self, kind: &str, context: Option<String>) -> String {
        self.bg_seq += 1;
        let tag = format!("{kind}#{}", self.bg_seq);
        if let Some(context) = context {
            self.bg_context.insert(tag.clone(), context);
        }
        tag
    }

    pub(crate) fn spawn_bg(
        &mut self,
        kind: &str,
        command: &str,
        args: Value,
        context: Option<String>,
    ) -> bool {
        let tag = self.new_bg_tag(kind, context);
        self.spawn_bg_for_tag(tag, command, args)
    }

    pub(crate) fn spawn_bg_for_tag(&mut self, tag: String, command: &str, args: Value) -> bool {
        let Some(tx) = self.out_tx.clone() else {
            self.bg_context.remove(&tag);
            self.bg_session.remove(&tag);
            return false;
        };
        spawn_backend_rpc(&tx, &self.backend, tag, command, args);
        true
    }

    pub(crate) fn spawn_session_bg(
        &mut self,
        kind: &str,
        command: &str,
        args: Value,
        context: Option<String>,
    ) -> bool {
        let mut obj = match args {
            Value::Null => serde_json::Map::new(),
            Value::Object(map) => map,
            _ => return false,
        };
        let session_id = if let Some(existing) = obj
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            existing
        } else {
            if self.current_session_id.is_empty() {
                return false;
            }
            let sid = self.current_session_id.clone();
            obj.insert("sessionId".into(), json!(sid));
            sid
        };
        let tag = self.new_bg_tag(kind, context);
        self.bg_session.insert(tag.clone(), session_id);
        self.spawn_bg_for_tag(tag, command, Value::Object(obj))
    }
}
