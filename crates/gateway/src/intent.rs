//! 借鉴 Magpie 意图分层路由的零延迟轻量任务分流判定。
//!
//! 对「无工具调用、无多模态附件、非深度思考、单轮/两轮短文本」的轻量请求（例如生成标题、
//! 简单问答、写提交说明等），在路由组配置了 `lightweight_model` 时自动分流到省钱小模型，
//! 不增加任何额外上游分类往返延迟；可通过请求头 `x-balancehub-no-offload: 1` 强制绕过。

use axum::http::HeaderMap;
use serde_json::Value;

use crate::upstream::GatewayProtocol;

pub fn default_lightweight_max_chars() -> u32 {
    400
}

fn header_disables_offload(headers: &HeaderMap) -> bool {
    headers
        .get("x-balancehub-no-offload")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            let trimmed = raw.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
}

fn has_non_empty_array(obj: &serde_json::Map<String, Value>, key: &str) -> bool {
    obj.get(key)
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
}

fn has_explicit_deep_reasoning(obj: &serde_json::Map<String, Value>) -> bool {
    // Anthropic extended thinking
    if let Some(thinking) = obj.get("thinking").and_then(Value::as_object) {
        if let Some(kind) = thinking.get("type").and_then(Value::as_str) {
            if !kind.eq_ignore_ascii_case("disabled") {
                return true;
            }
        }
    }
    // OpenAI Chat `reasoning_effort`
    if let Some(effort) = obj.get("reasoning_effort").and_then(Value::as_str) {
        let lower = effort.trim().to_ascii_lowercase();
        if !lower.is_empty() && lower != "none" && lower != "low" && lower != "minimal" {
            return true;
        }
    }
    // OpenAI Responses `reasoning.effort`
    if let Some(effort) = obj
        .get("reasoning")
        .and_then(Value::as_object)
        .and_then(|r| r.get("effort"))
        .and_then(Value::as_str)
    {
        let lower = effort.trim().to_ascii_lowercase();
        if !lower.is_empty() && lower != "none" && lower != "low" && lower != "minimal" {
            return true;
        }
    }
    false
}

/// 抽取文本块字符数；若包含工具块或图片/文档/音频等多模态内容则返回 `None`（拒绝降级）。
fn inspect_content_chars(content: &Value) -> Option<usize> {
    match content {
        Value::String(text) => Some(text.trim().chars().count()),
        Value::Array(items) => {
            let mut total = 0usize;
            for item in items {
                let obj = item.as_object()?;
                if let Some(kind) = obj.get("type").and_then(Value::as_str) {
                    match kind {
                        "text" | "input_text" | "output_text" => {
                            if let Some(text) = obj.get("text").and_then(Value::as_str) {
                                total += text.trim().chars().count();
                            }
                        }
                        // 工具块、图片、文档、音频等复杂内容一律不降级
                        _ => return None,
                    }
                } else if let Some(text) = obj.get("text").and_then(Value::as_str) {
                    // Gemini `parts: [{ text: "..." }]`
                    if obj.contains_key("inlineData")
                        || obj.contains_key("inline_data")
                        || obj.contains_key("fileData")
                        || obj.contains_key("file_data")
                        || obj.contains_key("functionCall")
                        || obj.contains_key("functionResponse")
                    {
                        return None;
                    }
                    total += text.trim().chars().count();
                } else {
                    return None;
                }
            }
            Some(total)
        }
        Value::Null => Some(0),
        _ => None,
    }
}

fn inspect_chat_or_anthropic_messages(messages: &[Value]) -> Option<(usize, usize)> {
    let mut non_system_turns = 0usize;
    let mut total_chars = 0usize;
    for msg in messages {
        let obj = msg.as_object()?;
        let role = obj
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if role == "system" || role == "developer" {
            continue;
        }
        if role == "tool" || role == "function" {
            return None;
        }
        if obj.contains_key("tool_calls") || obj.contains_key("function_call") {
            return None;
        }
        non_system_turns += 1;
        if non_system_turns > 2 {
            return None;
        }
        let content = obj.get("content").unwrap_or(&Value::Null);
        total_chars += inspect_content_chars(content)?;
    }
    Some((non_system_turns, total_chars))
}

fn inspect_responses_input(input: &Value) -> Option<(usize, usize)> {
    match input {
        Value::String(text) => Some((1, text.trim().chars().count())),
        Value::Array(items) => {
            let mut non_system_turns = 0usize;
            let mut total_chars = 0usize;
            for item in items {
                let obj = item.as_object()?;
                let item_type = obj.get("type").and_then(Value::as_str).unwrap_or("message");
                if item_type != "message" {
                    return None;
                }
                let role = obj
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("user")
                    .trim()
                    .to_ascii_lowercase();
                if role == "system" || role == "developer" {
                    continue;
                }
                non_system_turns += 1;
                if non_system_turns > 2 {
                    return None;
                }
                let content = obj.get("content").unwrap_or(&Value::Null);
                total_chars += inspect_content_chars(content)?;
            }
            Some((non_system_turns, total_chars))
        }
        _ => None,
    }
}

fn inspect_gemini_contents(contents: &[Value]) -> Option<(usize, usize)> {
    let mut non_system_turns = 0usize;
    let mut total_chars = 0usize;
    for entry in contents {
        let obj = entry.as_object()?;
        let role = obj
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user")
            .trim()
            .to_ascii_lowercase();
        if role == "system" {
            continue;
        }
        non_system_turns += 1;
        if non_system_turns > 2 {
            return None;
        }
        let parts = obj.get("parts")?;
        total_chars += inspect_content_chars(parts)?;
    }
    Some((non_system_turns, total_chars))
}

/// 判断当前请求是否满足路由组的轻量意图分流条件。
pub fn should_offload_to_lightweight(
    headers: &HeaderMap,
    parsed_body: Option<&Value>,
    protocol: GatewayProtocol,
    current_model: &str,
    lightweight_model: &str,
    max_chars: u32,
) -> bool {
    let lw = lightweight_model.trim();
    if lw.is_empty() || lw.eq_ignore_ascii_case(current_model.trim()) {
        return false;
    }
    if header_disables_offload(headers) {
        return false;
    }
    if matches!(protocol, GatewayProtocol::OpenAiEmbeddings) {
        return false;
    }
    let Some(obj) = parsed_body.and_then(Value::as_object) else {
        return false;
    };
    if has_non_empty_array(obj, "tools") || has_non_empty_array(obj, "functions") {
        return false;
    }
    if has_explicit_deep_reasoning(obj) {
        return false;
    }

    let limit = max_chars.clamp(64, 4000) as usize;
    let summary = match protocol {
        GatewayProtocol::OpenAiChat | GatewayProtocol::AnthropicMessages => obj
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|msgs| inspect_chat_or_anthropic_messages(msgs)),
        GatewayProtocol::OpenAiResponses => obj.get("input").and_then(inspect_responses_input),
        GatewayProtocol::GeminiGenerate => obj
            .get("contents")
            .and_then(Value::as_array)
            .and_then(|contents| inspect_gemini_contents(contents)),
        GatewayProtocol::OpenAiEmbeddings => None,
    };

    match summary {
        Some((turns, chars)) => turns >= 1 && chars > 0 && chars <= limit,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use serde_json::json;

    #[test]
    fn offloads_short_non_tool_turns_across_protocols() {
        let headers = HeaderMap::new();
        let chat = json!({
            "model": "claude-opus-4-6",
            "messages": [
                {"role": "system", "content": "You are a helpful assistant with long rules..."},
                {"role": "user", "content": "请用一句话总结 git rebase 和 merge 的区别"}
            ]
        });
        assert!(should_offload_to_lightweight(
            &headers,
            Some(&chat),
            GatewayProtocol::OpenAiChat,
            "claude-opus-4-6",
            "claude-haiku-4-5",
            400,
        ));

        let anthropic = json!({
            "model": "claude-sonnet-4-5",
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "Generate a concise title for this chat"}]}
            ]
        });
        assert!(should_offload_to_lightweight(
            &headers,
            Some(&anthropic),
            GatewayProtocol::AnthropicMessages,
            "claude-sonnet-4-5",
            "claude-haiku-4-5",
            400,
        ));

        let responses = json!({
            "model": "gpt-5.4",
            "input": "hello world"
        });
        assert!(should_offload_to_lightweight(
            &headers,
            Some(&responses),
            GatewayProtocol::OpenAiResponses,
            "gpt-5.4",
            "gpt-4o-mini",
            400,
        ));

        let gemini = json!({
            "contents": [{"role": "user", "parts": [{"text": "翻译：hello"}]}]
        });
        assert!(should_offload_to_lightweight(
            &headers,
            Some(&gemini),
            GatewayProtocol::GeminiGenerate,
            "gemini-2.5-pro",
            "gemini-2.5-flash",
            400,
        ));
    }

    #[test]
    fn refuses_offload_when_tools_thinking_media_multiturn_long_or_opted_out() {
        let headers = HeaderMap::new();
        let with_tools = json!({
            "messages": [{"role": "user", "content": "read main.rs"}],
            "tools": [{"type": "function", "function": {"name": "read_file"}}]
        });
        assert!(!should_offload_to_lightweight(
            &headers,
            Some(&with_tools),
            GatewayProtocol::OpenAiChat,
            "gpt-5",
            "gpt-4o-mini",
            400,
        ));

        let with_thinking = json!({
            "messages": [{"role": "user", "content": "prove Fermat"}],
            "thinking": {"type": "enabled", "budget_tokens": 4096}
        });
        assert!(!should_offload_to_lightweight(
            &headers,
            Some(&with_thinking),
            GatewayProtocol::AnthropicMessages,
            "claude-opus-4-6",
            "claude-haiku-4-5",
            400,
        ));

        let with_image = json!({
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": "describe"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,xxx"}}
                ]
            }]
        });
        assert!(!should_offload_to_lightweight(
            &headers,
            Some(&with_image),
            GatewayProtocol::OpenAiChat,
            "gpt-5",
            "gpt-4o-mini",
            400,
        ));

        let multi_turn = json!({
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "user", "content": "continue"}
            ]
        });
        assert!(!should_offload_to_lightweight(
            &headers,
            Some(&multi_turn),
            GatewayProtocol::OpenAiChat,
            "gpt-5",
            "gpt-4o-mini",
            400,
        ));

        let mut opt_out = HeaderMap::new();
        opt_out.insert("x-balancehub-no-offload", HeaderValue::from_static("1"));
        let simple = json!({"messages": [{"role": "user", "content": "hi"}]});
        assert!(!should_offload_to_lightweight(
            &opt_out,
            Some(&simple),
            GatewayProtocol::OpenAiChat,
            "gpt-5",
            "gpt-4o-mini",
            400,
        ));
    }
}
