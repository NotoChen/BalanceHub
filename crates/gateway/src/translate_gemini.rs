//! Gemini 原生协议（`/v1beta/models/{model}:generateContent` / `:streamGenerateContent`）
//! 与 OpenAI Chat Completions 之间的请求/响应及流式 SSE 双向翻译器。
//!
//! 让 Gemini CLI 及各类 Gemini SDK 可以直接通过 BalanceHub 本地网关透明共享全部 OpenAI 兼容中转站池。

use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::upstream::GatewayProtocol;
use crate::usage::{extract_usage_from_value, ExtractedUsage};

/// 将 Gemini `generateContent` / `streamGenerateContent` 请求体转换为 OpenAI Chat Completions 请求体。
pub fn translate_gemini_to_openai_request(
    body: &[u8],
    target_model: &str,
    is_stream: bool,
) -> Result<Vec<u8>, String> {
    let val: Value =
        serde_json::from_slice(body).map_err(|err| format!("解析 Gemini 请求 JSON 失败: {err}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "Gemini 请求体必须是 JSON 对象".to_string())?;

    let mut messages: Vec<Value> = Vec::new();

    if let Some(sys) = obj
        .get("systemInstruction")
        .or_else(|| obj.get("system_instruction"))
    {
        let sys_text = extract_parts_text(sys.get("parts").unwrap_or(sys));
        if !sys_text.is_empty() {
            messages.push(json!({ "role": "system", "content": sys_text }));
        }
    }

    let mut call_seq = 0usize;
    let mut last_call_id_by_name: HashMap<String, String> = HashMap::new();

    if let Some(contents) = obj.get("contents").and_then(Value::as_array) {
        for item in contents {
            let role = item
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("user")
                .trim();
            let parts = item
                .get("parts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            let mut text_segments: Vec<String> = Vec::new();
            let mut content_blocks: Vec<Value> = Vec::new();
            let mut has_multimodal = false;
            let mut tool_calls: Vec<Value> = Vec::new();
            let mut tool_responses: Vec<Value> = Vec::new();

            for part in &parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if !text.is_empty() {
                        text_segments.push(text.to_string());
                        content_blocks.push(json!({ "type": "text", "text": text }));
                    }
                    continue;
                }

                if let Some(inline) = part.get("inlineData").or_else(|| part.get("inline_data")) {
                    let mime = inline
                        .get("mimeType")
                        .or_else(|| inline.get("mime_type"))
                        .and_then(Value::as_str)
                        .unwrap_or("image/png");
                    if let Some(data) = inline.get("data").and_then(Value::as_str) {
                        has_multimodal = true;
                        content_blocks.push(json!({
                            "type": "image_url",
                            "image_url": { "url": format!("data:{mime};base64,{data}") }
                        }));
                    }
                    continue;
                }

                if let Some(fc) = part
                    .get("functionCall")
                    .or_else(|| part.get("function_call"))
                {
                    let name = fc
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    call_seq += 1;
                    let id = fc
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("call_gemini_{call_seq}"));
                    last_call_id_by_name.insert(name.clone(), id.clone());
                    let args_str = match fc.get("args") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => serde_json::to_string(other).unwrap_or_else(|_| "{}".into()),
                        None => "{}".to_string(),
                    };
                    tool_calls.push(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args_str,
                        }
                    }));
                    continue;
                }

                if let Some(fr) = part
                    .get("functionResponse")
                    .or_else(|| part.get("function_response"))
                {
                    let name = fr
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let call_id = fr
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .or_else(|| last_call_id_by_name.get(&name).cloned())
                        .unwrap_or_else(|| format!("call_gemini_{name}"));
                    let resp_str = match fr.get("response") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) => serde_json::to_string(other).unwrap_or_else(|_| "{}".into()),
                        None => "{}".to_string(),
                    };
                    tool_responses.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "content": resp_str,
                    }));
                }
            }

            if !tool_responses.is_empty() {
                messages.extend(tool_responses);
            }

            let openai_role = if role == "model" || role == "assistant" {
                "assistant"
            } else {
                "user"
            };

            if !tool_calls.is_empty() {
                let mut msg = Map::new();
                msg.insert("role".to_string(), Value::String("assistant".to_string()));
                if !text_segments.is_empty() {
                    msg.insert(
                        "content".to_string(),
                        Value::String(text_segments.join("\n")),
                    );
                } else {
                    msg.insert("content".to_string(), Value::Null);
                }
                msg.insert("tool_calls".to_string(), Value::Array(tool_calls));
                messages.push(Value::Object(msg));
            } else if has_multimodal {
                messages.push(json!({
                    "role": openai_role,
                    "content": content_blocks,
                }));
            } else if !text_segments.is_empty() {
                messages.push(json!({
                    "role": openai_role,
                    "content": text_segments.join("\n"),
                }));
            }
        }
    }

    let mut out = Map::new();
    out.insert("model".to_string(), Value::String(target_model.to_string()));
    out.insert("messages".to_string(), Value::Array(messages));
    out.insert("stream".to_string(), Value::Bool(is_stream));
    if is_stream {
        out.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
    }

    let is_reasoning = crate::translate::is_openai_reasoning_model(target_model);
    if let Some(gen_cfg) = obj
        .get("generationConfig")
        .or_else(|| obj.get("generation_config"))
        .and_then(Value::as_object)
    {
        if !is_reasoning {
            if let Some(temp) = gen_cfg.get("temperature") {
                out.insert("temperature".to_string(), temp.clone());
            }
            if let Some(top_p) = gen_cfg.get("topP").or_else(|| gen_cfg.get("top_p")) {
                out.insert("top_p".to_string(), top_p.clone());
            }
        }
        if let Some(max_tok) = gen_cfg
            .get("maxOutputTokens")
            .or_else(|| gen_cfg.get("max_output_tokens"))
        {
            let key = if is_reasoning {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            out.insert(key.to_string(), max_tok.clone());
        }
        if let Some(stops) = gen_cfg
            .get("stopSequences")
            .or_else(|| gen_cfg.get("stop_sequences"))
        {
            out.insert("stop".to_string(), stops.clone());
        }
    }

    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        let mut openai_tools: Vec<Value> = Vec::new();
        for tool in tools {
            if let Some(decls) = tool
                .get("functionDeclarations")
                .or_else(|| tool.get("function_declarations"))
                .and_then(Value::as_array)
            {
                for decl in decls {
                    let Some(name) = decl.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let mut func = Map::new();
                    func.insert("name".to_string(), Value::String(name.to_string()));
                    if let Some(desc) = decl.get("description").and_then(Value::as_str) {
                        func.insert("description".to_string(), Value::String(desc.to_string()));
                    }
                    if let Some(params) = decl.get("parameters") {
                        func.insert("parameters".to_string(), normalize_gemini_schema(params));
                    } else {
                        func.insert(
                            "parameters".to_string(),
                            json!({ "type": "object", "properties": {} }),
                        );
                    }
                    openai_tools.push(json!({
                        "type": "function",
                        "function": Value::Object(func),
                    }));
                }
            }
        }
        if !openai_tools.is_empty() {
            out.insert("tools".to_string(), Value::Array(openai_tools));
        }
    }

    serde_json::to_vec(&Value::Object(out))
        .map_err(|err| format!("序列化 OpenAI Chat 请求失败: {err}"))
}

fn extract_parts_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_string(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string(),
        Value::Object(map) => map
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

/// Gemini JSON Schema 常用大写类型（`OBJECT`/`STRING`/`ARRAY`），递归规范化为标准小写 JSON Schema。
fn normalize_gemini_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if k == "type" {
                    if let Some(t) = v.as_str() {
                        out.insert(k.clone(), Value::String(t.to_ascii_lowercase()));
                        continue;
                    }
                }
                out.insert(k.clone(), normalize_gemini_schema(v));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(normalize_gemini_schema).collect()),
        other => other.clone(),
    }
}

fn map_openai_finish_to_gemini(reason: Option<&str>) -> &'static str {
    match reason.unwrap_or("stop") {
        "length" => "MAX_TOKENS",
        "content_filter" => "SAFETY",
        _ => "STOP",
    }
}

fn build_gemini_usage_metadata(usage: &ExtractedUsage) -> Value {
    let prompt = usage.input_tokens.unwrap_or(0);
    let cand = usage.output_tokens.unwrap_or(0);
    let mut meta = Map::new();
    meta.insert("promptTokenCount".to_string(), json!(prompt));
    meta.insert("candidatesTokenCount".to_string(), json!(cand));
    meta.insert("totalTokenCount".to_string(), json!(prompt + cand));
    if let Some(cached) = usage.cached_tokens {
        meta.insert("cachedContentTokenCount".to_string(), json!(cached));
    }
    Value::Object(meta)
}

/// 将 OpenAI Chat Completions 非流式响应转换为 Gemini `generateContent` JSON 响应。
pub fn translate_openai_to_gemini_response(
    body: &[u8],
) -> Result<(Vec<u8>, ExtractedUsage), String> {
    let val: Value =
        serde_json::from_slice(body).map_err(|err| format!("解析 OpenAI 响应 JSON 失败: {err}"))?;
    let usage = extract_usage_from_value(GatewayProtocol::OpenAiChat, &val);

    let choice = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let message = choice.and_then(|c| c.get("message"));
    let finish_reason = map_openai_finish_to_gemini(
        choice
            .and_then(|c| c.get("finish_reason"))
            .and_then(Value::as_str),
    );

    let mut parts: Vec<Value> = Vec::new();
    if let Some(reasoning) = message
        .and_then(|m| {
            m.get("reasoning_content")
                .or_else(|| m.get("reasoning"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty())
    {
        parts.push(json!({ "text": reasoning, "thought": true }));
    }
    if let Some(content) = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        parts.push(json!({ "text": content }));
    }
    if let Some(tool_calls) = message
        .and_then(|m| m.get("tool_calls"))
        .and_then(Value::as_array)
    {
        for tc in tool_calls {
            let func = tc.get("function");
            let name = func
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let args_raw = func
                .and_then(|f| f.get("arguments"))
                .and_then(Value::as_str)
                .unwrap_or("{}");
            let args_val: Value = serde_json::from_str(args_raw).unwrap_or_else(|_| json!({}));
            parts.push(json!({
                "functionCall": {
                    "name": name,
                    "args": args_val,
                }
            }));
        }
    }
    if parts.is_empty() {
        parts.push(json!({ "text": "" }));
    }

    let gemini = json!({
        "candidates": [{
            "index": 0,
            "content": {
                "role": "model",
                "parts": parts,
            },
            "finishReason": finish_reason,
        }],
        "usageMetadata": build_gemini_usage_metadata(&usage),
    });

    let encoded = serde_json::to_vec(&gemini)
        .map_err(|err| format!("序列化 Gemini 响应 JSON 失败: {err}"))?;
    Ok((encoded, usage))
}

#[derive(Default)]
struct PendingToolCall {
    name: String,
    arguments: String,
}

/// 将 OpenAI Chat Completions 流式 SSE 块实时翻译为 Gemini `streamGenerateContent?alt=sse` 事件流。
pub struct OpenAiToGeminiSseTranslator {
    buffer: String,
    usage: ExtractedUsage,
    tool_calls: HashMap<usize, PendingToolCall>,
    finish_reason: Option<String>,
    emitted_final: bool,
}

impl OpenAiToGeminiSseTranslator {
    pub fn new() -> Self {
        Self {
            buffer: String::new(),
            usage: ExtractedUsage::default(),
            tool_calls: HashMap::new(),
            finish_reason: None,
            emitted_final: false,
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.buffer.push_str(&String::from_utf8_lossy(chunk));
        let mut out = Vec::new();
        while let Some(pos) = self.buffer.find('\n') {
            let line = self.buffer[..pos].trim_end_matches('\r').to_string();
            self.buffer.drain(..=pos);
            self.process_line(&line, &mut out);
        }
        out
    }

    pub fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        let mut out = Vec::new();
        if !self.buffer.trim().is_empty() {
            let rem = std::mem::take(&mut self.buffer);
            self.process_line(rem.trim(), &mut out);
        }
        if !self.emitted_final {
            self.emit_final_frame(&mut out);
        }
        (out, self.usage.clone())
    }

    fn process_line(&mut self, line: &str, out: &mut Vec<u8>) {
        let trimmed = line.trim();
        let Some(data_str) = trimmed.strip_prefix("data:") else {
            return;
        };
        let payload = data_str.trim();
        if payload.is_empty() {
            return;
        }
        if payload == "[DONE]" {
            if !self.emitted_final {
                self.emit_final_frame(out);
            }
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(payload) else {
            return;
        };

        let chunk_usage = extract_usage_from_value(GatewayProtocol::OpenAiChat, &val);
        if !chunk_usage.is_empty() {
            self.usage.merge_from(&chunk_usage);
        }

        let Some(choice) = val
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
        else {
            return;
        };

        if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(fr.to_string());
        }

        let mut parts: Vec<Value> = Vec::new();
        if let Some(delta) = choice.get("delta") {
            if let Some(reasoning) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                parts.push(json!({ "text": reasoning, "thought": true }));
            }
            if let Some(content) = delta
                .get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                parts.push(json!({ "text": content }));
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                for tc in tcs {
                    let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let entry = self.tool_calls.entry(idx).or_default();
                    if let Some(func) = tc.get("function") {
                        if let Some(name) = func.get("name").and_then(Value::as_str) {
                            entry.name.push_str(name);
                        }
                        if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                            entry.arguments.push_str(args);
                        }
                    }
                }
            }
        }

        if !parts.is_empty() {
            let frame = json!({
                "candidates": [{
                    "index": 0,
                    "content": {
                        "role": "model",
                        "parts": parts,
                    }
                }]
            });
            out.extend_from_slice(format!("data: {frame}\n\n").as_bytes());
        }
    }

    fn emit_final_frame(&mut self, out: &mut Vec<u8>) {
        self.emitted_final = true;
        let mut parts: Vec<Value> = Vec::new();
        if !self.tool_calls.is_empty() {
            let mut indices: Vec<usize> = self.tool_calls.keys().copied().collect();
            indices.sort_unstable();
            for idx in indices {
                if let Some(tc) = self.tool_calls.remove(&idx) {
                    let args_val: Value =
                        serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                    parts.push(json!({
                        "functionCall": {
                            "name": if tc.name.is_empty() { "tool".to_string() } else { tc.name },
                            "args": args_val,
                        }
                    }));
                }
            }
        }
        let finish_reason = map_openai_finish_to_gemini(self.finish_reason.as_deref());
        let mut candidate = Map::new();
        candidate.insert("index".to_string(), json!(0));
        if !parts.is_empty() {
            candidate.insert(
                "content".to_string(),
                json!({ "role": "model", "parts": parts }),
            );
        }
        candidate.insert("finishReason".to_string(), json!(finish_reason));
        let frame = json!({
            "candidates": [Value::Object(candidate)],
            "usageMetadata": build_gemini_usage_metadata(&self.usage),
        });
        out.extend_from_slice(format!("data: {frame}\n\n").as_bytes());
    }
}

impl Default for OpenAiToGeminiSseTranslator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_gemini_request_with_tools_and_streaming_response() {
        let req = json!({
            "systemInstruction": { "parts": [{ "text": "You are concise." }] },
            "contents": [
                { "role": "user", "parts": [{ "text": "Check weather in Tokyo" }] },
                { "role": "model", "parts": [{ "functionCall": { "name": "get_weather", "args": { "city": "Tokyo" } } }] },
                { "role": "user", "parts": [{ "functionResponse": { "name": "get_weather", "response": { "temp": 22 } } }] }
            ],
            "tools": [{
                "functionDeclarations": [{
                    "name": "get_weather",
                    "description": "Get city weather",
                    "parameters": {
                        "type": "OBJECT",
                        "properties": { "city": { "type": "STRING" } },
                        "required": ["city"]
                    }
                }]
            }],
            "generationConfig": { "maxOutputTokens": 128, "temperature": 0.2 }
        });
        let raw = serde_json::to_vec(&req).unwrap();
        let translated = translate_gemini_to_openai_request(&raw, "gemini-2.5-pro", true).unwrap();
        let parsed: Value = serde_json::from_slice(&translated).unwrap();
        assert_eq!(parsed["model"], "gemini-2.5-pro");
        assert_eq!(parsed["stream"], true);
        assert_eq!(parsed["max_tokens"], 128);
        assert_eq!(parsed["messages"][0]["role"], "system");
        assert_eq!(parsed["messages"][2]["role"], "assistant");
        assert_eq!(
            parsed["messages"][2]["tool_calls"][0]["function"]["name"],
            "get_weather"
        );
        assert_eq!(parsed["messages"][3]["role"], "tool");
        assert_eq!(
            parsed["tools"][0]["function"]["parameters"]["type"],
            "object"
        );

        let mut sse = OpenAiToGeminiSseTranslator::new();
        let chunk1 = b"data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think\",\"content\":\"Sunny 22C\"},\"finish_reason\":null}]}\n\n";
        let chunk2 = b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":18,\"completion_tokens\":6,\"prompt_tokens_details\":{\"cached_tokens\":10}}}\n\ndata: [DONE]\n\n";
        let out1 = String::from_utf8(sse.feed(chunk1)).unwrap();
        let out2 = String::from_utf8(sse.feed(chunk2)).unwrap();
        let (tail, usage) = sse.finish();
        assert!(tail.is_empty());
        assert!(out1.contains("\"thought\":true"));
        assert!(out1.contains("Sunny 22C"));
        assert!(out2.contains("\"finishReason\":\"STOP\""));
        assert!(out2.contains("\"cachedContentTokenCount\":10"));
        assert_eq!(usage.input_tokens, Some(18));
        assert_eq!(usage.output_tokens, Some(6));
        assert_eq!(usage.cached_tokens, Some(10));
    }
}
