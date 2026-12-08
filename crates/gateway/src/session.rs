//! 会话亲和指纹（Prompt-Cache 粘性路由）与本地 Token 估算辅助模块。

use axum::http::HeaderMap;
use serde_json::Value;

use crate::upstream::GatewayProtocol;

fn accumulate_json_text(value: &Value, chars: &mut usize) {
    match value {
        Value::String(s) => *chars += s.chars().count(),
        Value::Array(items) => {
            for item in items {
                accumulate_json_text(item, chars);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "text"
                        | "content"
                        | "parts"
                        | "thinking"
                        | "name"
                        | "description"
                        | "input"
                        | "args"
                        | "response"
                ) {
                    accumulate_json_text(v, chars);
                }
            }
        }
        _ => {}
    }
}

/// 本地确定性估算 Anthropic 输入 Token 数（作为 `/v1/messages/count_tokens` 跨协议或上游不支持时的回退）。
pub fn estimate_anthropic_input_tokens(body: &Value) -> u64 {
    let mut total_chars = 0usize;
    if let Some(sys) = body.get("system") {
        accumulate_json_text(sys, &mut total_chars);
    }
    if let Some(messages) = body.get("messages") {
        accumulate_json_text(messages, &mut total_chars);
    }
    if let Some(tools) = body.get("tools") {
        accumulate_json_text(tools, &mut total_chars);
    }
    // 中英混合文本按 ~3.2 字符/token 估算，保守向上取整，至少返回 1。
    ((total_chars as f64 / 3.2).ceil() as u64).max(1)
}

/// 本地确定性估算 Gemini 输入 Token 数（作为 `/v1beta/models/{model}:countTokens` 跨协议或上游不支持时的回退）。
pub fn estimate_gemini_input_tokens(body: &Value) -> u64 {
    let mut total_chars = 0usize;
    if let Some(sys) = body
        .get("systemInstruction")
        .or_else(|| body.get("system_instruction"))
    {
        accumulate_json_text(sys, &mut total_chars);
    }
    if let Some(contents) = body.get("contents") {
        accumulate_json_text(contents, &mut total_chars);
    }
    if let Some(gen_req) = body.get("generateContentRequest") {
        accumulate_json_text(gen_req, &mut total_chars);
    }
    if let Some(tools) = body.get("tools") {
        accumulate_json_text(tools, &mut total_chars);
    }
    ((total_chars as f64 / 3.2).ceil() as u64).max(1)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn extract_first_text(value: &Value, max_bytes: usize) -> String {
    let mut out = String::new();
    match value {
        Value::String(s) => out.push_str(s),
        Value::Array(items) => {
            for item in items {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    out.push_str(text);
                } else if let Some(s) = item.as_str() {
                    out.push_str(s);
                }
                if out.len() >= max_bytes {
                    break;
                }
            }
        }
        _ => {}
    }
    if out.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out
}

/// 剥离常见编码 Agent 注入在首条用户消息中的模板化环境块（如 `<system-reminder>`、`<environment_context>`），
/// 避免不同会话因共享相同工作区前导文本导致粘性指纹碰撞（借鉴 Magpie Issue #3938 修复思路）。
pub fn strip_agent_boilerplate(input: &str) -> String {
    let mut current = input.to_string();
    for (open, close) in [
        ("<system-reminder>", "</system-reminder>"),
        ("<environment_context>", "</environment_context>"),
        ("<ide_opened_file>", "</ide_opened_file>"),
    ] {
        while let Some(start) = current.find(open) {
            if let Some(rel_end) = current[start..].find(close) {
                let end = start + rel_end + close.len();
                current.replace_range(start..end, " ");
            } else {
                break;
            }
        }
    }
    current.trim().to_string()
}

/// 提取稳定的会话亲和键，用于 Prompt-Cache 粘性路由。
pub fn extract_session_key(
    headers: &HeaderMap,
    body: Option<&Value>,
    protocol: GatewayProtocol,
    resolved_model: &str,
    forced_group_id: Option<&str>,
) -> Option<String> {
    let scope = forced_group_id.unwrap_or("*");
    for header_name in [
        "x-session-id",
        "x-claude-session-id",
        "session-id",
        "session_id",
        "x-conversation-id",
    ] {
        if let Some(value) = headers
            .get(header_name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(format!(
                "hdr:{scope}:{}:{resolved_model}:{value}",
                protocol.as_str()
            ));
        }
    }

    let body = body?;
    if let Some(cache_key) = body
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(format!(
            "pck:{scope}:{}:{resolved_model}:{cache_key}",
            protocol.as_str()
        ));
    }
    if let Some(user_id) = body
        .get("metadata")
        .and_then(|m| m.get("user_id"))
        .and_then(Value::as_str)
        .or_else(|| body.get("user").and_then(Value::as_str))
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(format!(
            "usr:{scope}:{}:{resolved_model}:{user_id}",
            protocol.as_str()
        ));
    }

    // 兜底：剥离环境样板后基于 system + 首条实质性 user 消息构造确定性会话指纹。
    let mut seed = String::new();
    seed.push_str(scope);
    seed.push('|');
    seed.push_str(protocol.as_str());
    seed.push('|');
    seed.push_str(resolved_model);
    seed.push('|');
    if let Some(sys) = body.get("system") {
        seed.push_str(&extract_first_text(sys, 256));
    } else if let Some(instructions) = body.get("instructions") {
        seed.push_str(&extract_first_text(instructions, 256));
    } else if let Some(sys) = body
        .get("systemInstruction")
        .or_else(|| body.get("system_instruction"))
    {
        let parts = sys.get("parts").unwrap_or(sys);
        seed.push_str(&extract_first_text(parts, 256));
    }
    seed.push('|');
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for msg in messages
            .iter()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        {
            if let Some(content) = msg.get("content") {
                let raw = extract_first_text(content, 512);
                let cleaned = strip_agent_boilerplate(&raw);
                if !cleaned.is_empty() {
                    let mut end = cleaned.len().min(256);
                    while end > 0 && !cleaned.is_char_boundary(end) {
                        end -= 1;
                    }
                    seed.push_str(&cleaned[..end]);
                    break;
                }
            }
        }
    } else if let Some(input) = body.get("input") {
        let raw = extract_first_text(input, 512);
        let cleaned = strip_agent_boilerplate(&raw);
        let mut end = cleaned.len().min(256);
        while end > 0 && !cleaned.is_char_boundary(end) {
            end -= 1;
        }
        seed.push_str(&cleaned[..end]);
    } else if let Some(contents) = body.get("contents").and_then(Value::as_array) {
        for item in contents
            .iter()
            .filter(|c| c.get("role").and_then(Value::as_str).unwrap_or("user") == "user")
        {
            if let Some(parts) = item.get("parts") {
                let raw = extract_first_text(parts, 512);
                let cleaned = strip_agent_boilerplate(&raw);
                if !cleaned.is_empty() {
                    let mut end = cleaned.len().min(256);
                    while end > 0 && !cleaned.is_char_boundary(end) {
                        end -= 1;
                    }
                    seed.push_str(&cleaned[..end]);
                    break;
                }
            }
        }
    }

    if seed.len() <= scope.len() + protocol.as_str().len() + resolved_model.len() + 4 {
        return None;
    }
    Some(format!("fp:{:016x}", fnv1a_64(seed.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn boilerplate_stripping_avoids_cross_session_fingerprint_collisions() {
        let headers = HeaderMap::new();
        let body_a = json!({
            "system": "You are Claude Code.",
            "messages": [{
                "role": "user",
                "content": "<system-reminder>Workspace /repo/a</system-reminder>\nFix bug Alpha"
            }]
        });
        let body_b = json!({
            "system": "You are Claude Code.",
            "messages": [{
                "role": "user",
                "content": "<system-reminder>Workspace /repo/a</system-reminder>\nImplement feature Beta"
            }]
        });
        let key_a = extract_session_key(
            &headers,
            Some(&body_a),
            GatewayProtocol::AnthropicMessages,
            "claude-sonnet-4-5",
            None,
        );
        let key_b = extract_session_key(
            &headers,
            Some(&body_b),
            GatewayProtocol::AnthropicMessages,
            "claude-sonnet-4-5",
            None,
        );
        assert!(key_a.is_some() && key_b.is_some());
        assert_ne!(key_a, key_b);
    }

    #[test]
    fn gemini_session_fingerprint_and_token_estimation_work_consistently() {
        let headers = HeaderMap::new();
        let body = json!({
            "systemInstruction": { "parts": [{ "text": "You are Gemini CLI." }] },
            "contents": [{ "role": "user", "parts": [{ "text": "Explain Rust lifetimes briefly." }] }]
        });
        let key = extract_session_key(
            &headers,
            Some(&body),
            GatewayProtocol::GeminiGenerate,
            "gemini-2.5-pro",
            Some("grp-1"),
        );
        assert!(key.as_deref().is_some_and(|k| k.starts_with("fp:")));
        assert!(estimate_gemini_input_tokens(&body) >= 10);
    }
}
