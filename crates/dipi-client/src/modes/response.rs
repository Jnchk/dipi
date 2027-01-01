use super::*;

pub fn response_success(id: Option<Value>, command: &str, data: Option<Value>) -> Value {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), id);
    }
    map.insert("type".into(), json!("response"));
    map.insert("command".into(), json!(command));
    map.insert("success".into(), json!(true));
    if let Some(data) = data {
        map.insert("data".into(), data);
    }
    Value::Object(map)
}

pub fn response_error(id: Option<Value>, command: &str, error: impl Into<String>) -> Value {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), id);
    }
    map.insert("type".into(), json!("response"));
    map.insert("command".into(), json!(command));
    map.insert("success".into(), json!(false));
    map.insert("error".into(), json!(error.into()));
    Value::Object(map)
}

/// Shared prompt payload size validation used by prompt/steer/follow_up.
pub(crate) fn validate_prompt_request(message: &str, value: &Value) -> Result<(), String> {
    crate::presentation::attachments::validate_prompt_payload(message, value.get("images"))
}

pub(crate) fn parse_images(value: Option<&Value>) -> Result<Vec<ContentBlock>, String> {
    let Some(images) = value.and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for image in images {
        let data = image.get("data").and_then(|v| v.as_str()).unwrap_or("");
        let mime = image
            .get("mimeType")
            .or_else(|| image.get("mime_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("image/png");
        if data.is_empty() {
            return Err("Image content requires base64 data".into());
        }
        out.push(ContentBlock::Image {
            data: data.to_string(),
            mime_type: mime.to_string(),
        });
    }
    Ok(out)
}

pub(crate) fn as_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}
