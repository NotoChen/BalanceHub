use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

use crate::upstream::GatewayProtocol;
use crate::usage::{extract_usage_from_value, ExtractedUsage};

/// 判断目标 OpenAI 模型是否属于推理系列（`o1` / `o3` / `o4` / `gpt-5`，不含 `gpt-5-chat*`）。
/// 这些模型在 OpenAI Chat Completions 接口中要求使用 `max_completion_tokens` 且拒绝自定义 `temperature` / `top_p`。
pub fn is_openai_reasoning_model(model: &str) -> bool {
    let trimmed = model.trim().to_ascii_lowercase();
    let base = trimmed.rsplit('/').next().unwrap_or(&trimmed);
    if base.starts_with("gpt-5-chat") {
        return false;
    }
    base == "o1"
        || base.starts_with("o1-")
        || base == "o3"
        || base.starts_with("o3-")
        || base == "o4"
        || base.starts_with("o4-")
        || base == "gpt-5"
        || base.starts_with("gpt-5-")
        || base.starts_with("gpt-5.")
}

/// 将 Anthropic Messages 请求体无损转换为 OpenAI Chat Completions 请求体。
/// 支持系统提示、多模态文本块、`tool_use` / `tool_result`、工具定义与 `tool_choice`。
pub fn translate_anthropic_to_openai_request(
    body: &[u8],
    target_model: &str,
) -> Result<Vec<u8>, String> {
    let input: Value =
        serde_json::from_slice(body).map_err(|err| format!("解析 Anthropic 请求体失败: {err}"))?;
    let Some(obj) = input.as_object() else {
        return Err("Anthropic 请求体必须是 JSON 对象".to_string());
    };

    let model = if !target_model.trim().is_empty() {
        target_model.trim().to_string()
    } else {
        obj.get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };

    let mut out_messages: Vec<Value> = Vec::new();

    // 1. system -> OpenAI system message
    if let Some(system) = obj.get("system") {
        let text = extract_text_from_anthropic_content(system);
        if !text.is_empty() {
            out_messages.push(json!({ "role": "system", "content": text }));
        }
    }

    // 2. messages -> OpenAI user / assistant / tool messages
    if let Some(messages) = obj.get("messages").and_then(Value::as_array) {
        for msg in messages {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
            let content = msg.get("content").unwrap_or(&Value::Null);
            match role {
                "assistant" => {
                    let mut text_parts: Vec<String> = Vec::new();
                    let mut tool_calls: Vec<Value> = Vec::new();
                    if let Some(s) = content.as_str() {
                        text_parts.push(s.to_string());
                    } else if let Some(blocks) = content.as_array() {
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str) {
                                Some("text") => {
                                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                                        text_parts.push(t.to_string());
                                    }
                                }
                                Some("tool_use") => {
                                    let id =
                                        block.get("id").and_then(Value::as_str).unwrap_or("call_0");
                                    let name =
                                        block.get("name").and_then(Value::as_str).unwrap_or("");
                                    let args = block
                                        .get("input")
                                        .map(|v| v.to_string())
                                        .unwrap_or_else(|| "{}".to_string());
                                    tool_calls.push(json!({
                                        "id": id,
                                        "type": "function",
                                        "function": {
                                            "name": name,
                                            "arguments": args
                                        }
                                    }));
                                }
                                _ => {}
                            }
                        }
                    }
                    let mut assistant_msg = Map::new();
                    assistant_msg
                        .insert("role".to_string(), Value::String("assistant".to_string()));
                    let joined = text_parts.join("\n");
                    if !joined.is_empty() || tool_calls.is_empty() {
                        assistant_msg.insert("content".to_string(), Value::String(joined));
                    } else {
                        assistant_msg.insert("content".to_string(), Value::Null);
                    }
                    if !tool_calls.is_empty() {
                        assistant_msg.insert("tool_calls".to_string(), Value::Array(tool_calls));
                    }
                    out_messages.push(Value::Object(assistant_msg));
                }
                _ => {
                    if let Some(blocks) = content.as_array() {
                        let mut text_parts: Vec<String> = Vec::new();
                        let mut multimodal_parts: Vec<Value> = Vec::new();
                        let mut has_media = false;
                        let mut tool_results: Vec<Value> = Vec::new();
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str) {
                                Some("tool_result") => {
                                    let tool_call_id = block
                                        .get("tool_use_id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("call_0");
                                    let mut result_text = block
                                        .get("content")
                                        .map(extract_text_from_anthropic_content)
                                        .unwrap_or_default();
                                    // 提取 tool_result.content 中嵌套的图片块（如 Claude Code 截图/视觉工具返回），
                                    // 并入后续 user 多模态消息，避免 OpenAI 中转站丢图。
                                    if let Some(result_blocks) =
                                        block.get("content").and_then(Value::as_array)
                                    {
                                        for rb in result_blocks {
                                            if rb.get("type").and_then(Value::as_str)
                                                == Some("image")
                                            {
                                                if let Some(img_part) =
                                                    anthropic_image_block_to_openai_part(rb)
                                                {
                                                    has_media = true;
                                                    multimodal_parts.push(img_part);
                                                }
                                            }
                                        }
                                    }
                                    if block.get("is_error").and_then(Value::as_bool) == Some(true)
                                    {
                                        if result_text.trim().is_empty() {
                                            result_text = "[tool_error]".to_string();
                                        } else if !result_text.starts_with("[tool_error]") {
                                            result_text = format!("[tool_error] {result_text}");
                                        }
                                    }
                                    tool_results.push(json!({
                                        "role": "tool",
                                        "tool_call_id": tool_call_id,
                                        "content": result_text
                                    }));
                                }
                                Some("text") => {
                                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                                        text_parts.push(t.to_string());
                                        multimodal_parts.push(json!({
                                            "type": "text",
                                            "text": t
                                        }));
                                    }
                                }
                                Some("image") => {
                                    if let Some(img_part) =
                                        anthropic_image_block_to_openai_part(block)
                                    {
                                        has_media = true;
                                        multimodal_parts.push(img_part);
                                    }
                                }
                                _ => {}
                            }
                        }
                        out_messages.extend(tool_results);
                        if has_media {
                            out_messages.push(json!({
                                "role": role,
                                "content": multimodal_parts
                            }));
                        } else if !text_parts.is_empty() {
                            out_messages.push(json!({
                                "role": role,
                                "content": text_parts.join("\n")
                            }));
                        }
                    } else {
                        out_messages.push(json!({
                            "role": role,
                            "content": extract_text_from_anthropic_content(content)
                        }));
                    }
                }
            }
        }
    }

    let is_reasoning = is_openai_reasoning_model(&model);
    let mut out = Map::new();
    out.insert("model".to_string(), Value::String(model));
    out.insert("messages".to_string(), Value::Array(out_messages));

    if let Some(max_tokens) = obj.get("max_tokens").and_then(Value::as_u64) {
        let key = if is_reasoning {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        out.insert(key.to_string(), json!(max_tokens));
    }
    if !is_reasoning {
        if let Some(temp) = obj.get("temperature") {
            out.insert("temperature".to_string(), temp.clone());
        }
        if let Some(top_p) = obj.get("top_p") {
            out.insert("top_p".to_string(), top_p.clone());
        }
    }
    if let Some(stops) = obj.get("stop_sequences") {
        out.insert("stop".to_string(), stops.clone());
    }
    // 借鉴 Magpie：将 Anthropic thinking 预算映射为 OpenAI reasoning_effort，保留思考意图。
    if let Some(thinking) = obj.get("thinking").and_then(Value::as_object) {
        match thinking.get("type").and_then(Value::as_str) {
            Some("enabled") => {
                let budget = thinking
                    .get("budget_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(10_240);
                let effort = if budget <= 4_096 {
                    "low"
                } else if budget <= 16_384 {
                    "medium"
                } else {
                    "high"
                };
                out.insert(
                    "reasoning_effort".to_string(),
                    Value::String(effort.to_string()),
                );
            }
            Some("adaptive") => {
                out.insert(
                    "reasoning_effort".to_string(),
                    Value::String("medium".to_string()),
                );
            }
            _ => {}
        }
    }

    let is_stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
    out.insert("stream".to_string(), Value::Bool(is_stream));
    if is_stream {
        out.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
    }

    // 3. tools
    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        let converted: Vec<Value> = tools
            .iter()
            .filter_map(|tool| {
                let name = tool.get("name").and_then(Value::as_str)?;
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let parameters = tool
                    .get("input_schema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                Some(json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": description,
                        "parameters": parameters
                    }
                }))
            })
            .collect();
        if !converted.is_empty() {
            out.insert("tools".to_string(), Value::Array(converted));
        }
    }

    // 4. tool_choice
    if let Some(choice) = obj.get("tool_choice").and_then(Value::as_object) {
        match choice.get("type").and_then(Value::as_str) {
            Some("auto") => {
                out.insert("tool_choice".to_string(), Value::String("auto".to_string()));
            }
            Some("none") => {
                out.insert("tool_choice".to_string(), Value::String("none".to_string()));
            }
            Some("any") => {
                out.insert(
                    "tool_choice".to_string(),
                    Value::String("required".to_string()),
                );
            }
            Some("tool") => {
                if let Some(name) = choice.get("name").and_then(Value::as_str) {
                    out.insert(
                        "tool_choice".to_string(),
                        json!({ "type": "function", "function": { "name": name } }),
                    );
                }
            }
            _ => {}
        }
        if choice
            .get("disable_parallel_tool_use")
            .and_then(Value::as_bool)
            == Some(true)
        {
            out.insert("parallel_tool_calls".to_string(), Value::Bool(false));
        }
    }

    serde_json::to_vec(&Value::Object(out))
        .map_err(|err| format!("序列化转换后的 OpenAI 请求失败: {err}"))
}

fn anthropic_image_block_to_openai_part(block: &Value) -> Option<Value> {
    let source = block.get("source")?.as_object()?;
    let kind = source.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "base64" {
        let data = source.get("data").and_then(Value::as_str)?;
        let media_type = source
            .get("media_type")
            .and_then(Value::as_str)
            .unwrap_or("image/png");
        Some(json!({
            "type": "image_url",
            "image_url": {
                "url": format!("data:{media_type};base64,{data}")
            }
        }))
    } else if kind == "url" {
        let url = source.get("url").and_then(Value::as_str)?;
        Some(json!({
            "type": "image_url",
            "image_url": { "url": url }
        }))
    } else {
        None
    }
}

fn extract_text_from_anthropic_content(value: &Value) -> String {
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    if let Some(arr) = value.as_array() {
        return arr
            .iter()
            .filter_map(|block| {
                if let Some(s) = block.as_str() {
                    Some(s.to_string())
                } else if block.get("type").and_then(Value::as_str) == Some("text") {
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

fn map_stop_reason(reason: Option<&str>) -> &'static str {
    match reason {
        Some("tool_calls") | Some("function_call") => "tool_use",
        Some("length") => "max_tokens",
        _ => "end_turn",
    }
}

/// 将非流式 OpenAI Chat Completions 响应转换为 Anthropic Messages 响应，同时返回提取的用量。
pub fn translate_openai_to_anthropic_response(
    body: &[u8],
    requested_model: &str,
) -> Result<(Vec<u8>, ExtractedUsage), String> {
    let val: Value =
        serde_json::from_slice(body).map_err(|err| format!("解析 OpenAI 响应体失败: {err}"))?;
    let usage = extract_usage_from_value(GatewayProtocol::OpenAiChat, &val);

    let id = val
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("msg_balancehub")
        .to_string();
    let model = val
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(requested_model)
        .to_string();

    let choice = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let finish_reason = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str);
    let message = choice.and_then(|c| c.get("message"));

    let mut content_blocks: Vec<Value> = Vec::new();
    if let Some(reasoning) = message.and_then(|m| {
        m.get("reasoning_content")
            .or_else(|| m.get("reasoning"))
            .and_then(Value::as_str)
    }) {
        if !reasoning.is_empty() {
            content_blocks.push(json!({ "type": "thinking", "thinking": reasoning }));
        }
    }
    if let Some(text) = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
    {
        if !text.is_empty() {
            content_blocks.push(json!({ "type": "text", "text": text }));
        }
    }
    if let Some(calls) = message
        .and_then(|m| m.get("tool_calls"))
        .and_then(Value::as_array)
    {
        for call in calls {
            let call_id = call.get("id").and_then(Value::as_str).unwrap_or("toolu_0");
            let name = call
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let args_raw = call
                .get("function")
                .and_then(|f| f.get("arguments"))
                .and_then(Value::as_str)
                .unwrap_or("{}");
            let input_val: Value =
                serde_json::from_str(args_raw).unwrap_or_else(|_| json!({ "raw": args_raw }));
            content_blocks.push(json!({
                "type": "tool_use",
                "id": call_id,
                "name": name,
                "input": input_val
            }));
        }
    }

    let cached_input = usage.cached_tokens.unwrap_or(0);
    // Anthropic 协议的 `input_tokens` 为未命中缓存的新增输入；OpenAI `prompt_tokens` 已含缓存，需扣除以免 Claude Code 重复计数。
    let uncached_input = usage.input_tokens.unwrap_or(0).saturating_sub(cached_input);
    let anthropic = json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content_blocks,
        "stop_reason": map_stop_reason(finish_reason),
        "stop_sequence": Value::Null,
        "usage": {
            "input_tokens": uncached_input,
            "output_tokens": usage.output_tokens.unwrap_or(0),
            "cache_read_input_tokens": cached_input
        }
    });

    let encoded = serde_json::to_vec(&anthropic)
        .map_err(|err| format!("序列化 Anthropic 响应失败: {err}"))?;
    Ok((encoded, usage))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBlock {
    Thinking(usize),
    Text(usize),
    ToolUse(usize),
}

/// 有状态流式翻译器：把 OpenAI Chat Completions SSE 块实时翻译为规范 Anthropic Messages SSE 事件流。
pub struct OpenAiToAnthropicSseTranslator {
    model: String,
    pending: String,
    started: bool,
    finished: bool,
    next_block_index: usize,
    active_block: Option<ActiveBlock>,
    tool_blocks: BTreeMap<usize, usize>,
    stop_reason: &'static str,
    usage: ExtractedUsage,
}

impl OpenAiToAnthropicSseTranslator {
    pub fn new(model: String) -> Self {
        Self {
            model,
            pending: String::new(),
            started: false,
            finished: false,
            next_block_index: 0,
            active_block: None,
            tool_blocks: BTreeMap::new(),
            stop_reason: "end_turn",
            usage: ExtractedUsage::default(),
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.pending.push_str(&String::from_utf8_lossy(chunk));
        let mut out = String::new();
        while let Some(idx) = self.pending.find('\n') {
            let line = self.pending[..idx].trim().to_string();
            self.pending.drain(..=idx);
            self.process_line(&line, &mut out);
        }
        out.into_bytes()
    }

    pub fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        let mut out = String::new();
        let remaining = self.pending.trim().to_string();
        self.pending.clear();
        if !remaining.is_empty() {
            self.process_line(&remaining, &mut out);
        }
        if !self.finished {
            self.emit_finish(&mut out);
        }
        (out.into_bytes(), self.usage.clone())
    }

    fn ensure_started(&mut self, msg_id: &str, out: &mut String) {
        if self.started {
            return;
        }
        self.started = true;
        push_sse(
            out,
            "message_start",
            &json!({
                "type": "message_start",
                "message": {
                    "id": msg_id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": {
                        "input_tokens": self.usage.input_tokens.unwrap_or(0),
                        "output_tokens": 0
                    }
                }
            }),
        );
    }

    fn close_active_block(&mut self, out: &mut String) {
        if let Some(active) = self.active_block.take() {
            let idx = match active {
                ActiveBlock::Thinking(i) | ActiveBlock::Text(i) | ActiveBlock::ToolUse(i) => i,
            };
            push_sse(
                out,
                "content_block_stop",
                &json!({ "type": "content_block_stop", "index": idx }),
            );
        }
    }

    fn emit_finish(&mut self, out: &mut String) {
        if self.finished {
            return;
        }
        self.finished = true;
        if !self.started {
            self.ensure_started("msg_balancehub", out);
        }
        self.close_active_block(out);
        let cached_input = self.usage.cached_tokens.unwrap_or(0);
        let uncached_input = self
            .usage
            .input_tokens
            .unwrap_or(0)
            .saturating_sub(cached_input);
        push_sse(
            out,
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": {
                    "stop_reason": self.stop_reason,
                    "stop_sequence": Value::Null
                },
                "usage": {
                    "input_tokens": uncached_input,
                    "output_tokens": self.usage.output_tokens.unwrap_or(0),
                    "cache_read_input_tokens": cached_input
                }
            }),
        );
        push_sse(out, "message_stop", &json!({ "type": "message_stop" }));
    }

    fn process_line(&mut self, line: &str, out: &mut String) {
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let trimmed = data.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "[DONE]" {
            self.emit_finish(out);
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };

        let chunk_usage = extract_usage_from_value(GatewayProtocol::OpenAiChat, &val);
        self.usage.merge_from(&chunk_usage);

        let msg_id = val
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("msg_balancehub");
        if let Some(m) = val
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.model = m.to_string();
        }
        self.ensure_started(msg_id, out);

        let Some(choice) = val
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
        else {
            return;
        };

        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.stop_reason = map_stop_reason(Some(reason));
        }

        let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
            return;
        };

        // 1. reasoning_content / reasoning -> Anthropic thinking_delta
        if let Some(thinking) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
        {
            if !thinking.is_empty() {
                let block_idx = match self.active_block {
                    Some(ActiveBlock::Thinking(idx)) => idx,
                    _ => {
                        self.close_active_block(out);
                        let idx = self.next_block_index;
                        self.next_block_index += 1;
                        self.active_block = Some(ActiveBlock::Thinking(idx));
                        push_sse(
                            out,
                            "content_block_start",
                            &json!({
                                "type": "content_block_start",
                                "index": idx,
                                "content_block": { "type": "thinking", "thinking": "" }
                            }),
                        );
                        idx
                    }
                };
                push_sse(
                    out,
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": block_idx,
                        "delta": { "type": "thinking_delta", "thinking": thinking }
                    }),
                );
            }
        }

        // 2. content -> Anthropic text_delta
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            if !text.is_empty() {
                let block_idx = match self.active_block {
                    Some(ActiveBlock::Text(idx)) => idx,
                    _ => {
                        self.close_active_block(out);
                        let idx = self.next_block_index;
                        self.next_block_index += 1;
                        self.active_block = Some(ActiveBlock::Text(idx));
                        push_sse(
                            out,
                            "content_block_start",
                            &json!({
                                "type": "content_block_start",
                                "index": idx,
                                "content_block": { "type": "text", "text": "" }
                            }),
                        );
                        idx
                    }
                };
                push_sse(
                    out,
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": block_idx,
                        "delta": { "type": "text_delta", "text": text }
                    }),
                );
            }
        }

        // 3. tool_calls -> Anthropic tool_use + input_json_delta
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let tool_slot = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let block_idx = if let Some(&existing) = self.tool_blocks.get(&tool_slot) {
                    existing
                } else {
                    self.close_active_block(out);
                    let idx = self.next_block_index;
                    self.next_block_index += 1;
                    self.tool_blocks.insert(tool_slot, idx);
                    self.active_block = Some(ActiveBlock::ToolUse(idx));
                    let call_id = call.get("id").and_then(Value::as_str).unwrap_or("toolu_0");
                    let name = call
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    push_sse(
                        out,
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": idx,
                            "content_block": {
                                "type": "tool_use",
                                "id": call_id,
                                "name": name,
                                "input": {}
                            }
                        }),
                    );
                    idx
                };

                if let Some(args_delta) = call
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(Value::as_str)
                {
                    if !args_delta.is_empty() {
                        push_sse(
                            out,
                            "content_block_delta",
                            &json!({
                                "type": "content_block_delta",
                                "index": block_idx,
                                "delta": {
                                    "type": "input_json_delta",
                                    "partial_json": args_delta
                                }
                            }),
                        );
                    }
                }
            }
        }
    }
}

fn push_sse(out: &mut String, event: &str, data: &Value) {
    out.push_str("event: ");
    out.push_str(event);
    out.push('\n');
    out.push_str("data: ");
    out.push_str(&data.to_string());
    out.push_str("\n\n");
}

/// 将 OpenAI Chat Completions 请求体转换为 Anthropic Messages 请求体。
/// 支持 system/developer 消息、user/assistant 文本、`tool_calls` → `tool_use`、`tool` → `tool_result`、
/// `tools` 定义与 `tool_choice`。
pub fn translate_openai_to_anthropic_request(
    body: &[u8],
    target_model: &str,
) -> Result<Vec<u8>, String> {
    let input: Value =
        serde_json::from_slice(body).map_err(|err| format!("解析 OpenAI 请求体失败: {err}"))?;
    let Some(obj) = input.as_object() else {
        return Err("OpenAI 请求体必须是 JSON 对象".to_string());
    };

    let model = if !target_model.trim().is_empty() {
        target_model.trim().to_string()
    } else {
        obj.get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };

    let mut system_parts: Vec<String> = Vec::new();
    let mut out_messages: Vec<Value> = Vec::new();

    if let Some(messages) = obj.get("messages").and_then(Value::as_array) {
        for msg in messages {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("user");
            let content = msg.get("content").unwrap_or(&Value::Null);
            match role {
                "system" | "developer" => {
                    let text = extract_text_from_openai_content(content);
                    if !text.is_empty() {
                        // 借鉴 Magpie Issue #7738/#7204：仅在对话开头将 system/developer 提升至顶层 system；
                        // 若出现在多轮对话中途（如编码 Agent 注入的上下文提醒），原地转为 user 文本块，
                        // 避免篡改顶层 system 导致 Anthropic Prompt Cache 整段前缀失效。
                        if out_messages.is_empty() {
                            system_parts.push(text);
                        } else {
                            let block = json!({ "type": "text", "text": text });
                            if let Some(last) = out_messages.last_mut() {
                                if last.get("role").and_then(Value::as_str) == Some("user") {
                                    if let Some(arr) =
                                        last.get_mut("content").and_then(Value::as_array_mut)
                                    {
                                        arr.push(block);
                                        continue;
                                    }
                                }
                            }
                            out_messages.push(json!({ "role": "user", "content": [block] }));
                        }
                    }
                }
                "tool" => {
                    let tool_use_id = msg
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .unwrap_or("toolu_0");
                    let text = extract_text_from_openai_content(content);
                    let block = json!({
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": text
                    });
                    // Anthropic 要求连续的 tool_result 归入同一条 user 消息。
                    if let Some(last) = out_messages.last_mut() {
                        if last.get("role").and_then(Value::as_str) == Some("user") {
                            if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut)
                            {
                                arr.push(block);
                                continue;
                            }
                        }
                    }
                    out_messages.push(json!({ "role": "user", "content": [block] }));
                }
                "assistant" => {
                    let mut blocks: Vec<Value> = Vec::new();
                    let text = extract_text_from_openai_content(content);
                    if !text.is_empty() {
                        blocks.push(json!({ "type": "text", "text": text }));
                    }
                    if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
                        for call in calls {
                            let id = call.get("id").and_then(Value::as_str).unwrap_or("toolu_0");
                            let name = call
                                .get("function")
                                .and_then(|f| f.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let args_raw = call
                                .get("function")
                                .and_then(|f| f.get("arguments"))
                                .and_then(Value::as_str)
                                .unwrap_or("{}");
                            let input_val: Value =
                                serde_json::from_str(args_raw).unwrap_or_else(|_| json!({}));
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": id,
                                "name": name,
                                "input": input_val
                            }));
                        }
                    }
                    if blocks.is_empty() {
                        blocks.push(json!({ "type": "text", "text": "" }));
                    }
                    out_messages.push(json!({ "role": "assistant", "content": blocks }));
                }
                _ => {
                    let mut user_blocks: Vec<Value> = Vec::new();
                    if let Some(items) = content.as_array() {
                        for item in items {
                            match item.get("type").and_then(Value::as_str) {
                                Some("text") | Some("input_text") => {
                                    if let Some(t) = item.get("text").and_then(Value::as_str) {
                                        user_blocks.push(json!({ "type": "text", "text": t }));
                                    }
                                }
                                Some("image_url") => {
                                    let url = item
                                        .get("image_url")
                                        .and_then(|v| {
                                            v.as_str()
                                                .or_else(|| v.get("url").and_then(Value::as_str))
                                        })
                                        .unwrap_or("")
                                        .trim();
                                    if let Some(rest) = url.strip_prefix("data:") {
                                        if let Some((meta, b64)) = rest.split_once(";base64,") {
                                            let media_type = if meta.trim().is_empty() {
                                                "image/png"
                                            } else {
                                                meta.trim()
                                            };
                                            user_blocks.push(json!({
                                                "type": "image",
                                                "source": {
                                                    "type": "base64",
                                                    "media_type": media_type,
                                                    "data": b64
                                                }
                                            }));
                                        }
                                    } else if !url.is_empty() {
                                        user_blocks.push(json!({
                                            "type": "image",
                                            "source": {
                                                "type": "url",
                                                "url": url
                                            }
                                        }));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    if user_blocks.is_empty() {
                        let text = extract_text_from_openai_content(content);
                        user_blocks.push(json!({ "type": "text", "text": text }));
                    }
                    if let Some(last) = out_messages.last_mut() {
                        if last.get("role").and_then(Value::as_str) == Some("user") {
                            if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut)
                            {
                                arr.extend(user_blocks);
                                continue;
                            }
                        }
                    }
                    out_messages.push(json!({ "role": "user", "content": user_blocks }));
                }
            }
        }
    }

    let mut out = Map::new();
    out.insert("model".to_string(), Value::String(model));
    out.insert("messages".to_string(), Value::Array(out_messages));
    let mut max_tokens = obj
        .get("max_completion_tokens")
        .or_else(|| obj.get("max_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(4096);

    // 借鉴 Magpie：将 OpenAI reasoning_effort 映射为 Anthropic extended thinking，并保障 max_tokens > budget_tokens。
    let mut thinking_enabled = false;
    if let Some(effort) = obj
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        let budget = match effort.to_ascii_lowercase().as_str() {
            "minimal" | "low" => Some(4_096u64),
            "medium" => Some(10_240u64),
            "high" | "xhigh" | "max" => Some(24_576u64),
            _ => None,
        };
        if let Some(budget_tokens) = budget {
            if max_tokens <= budget_tokens {
                max_tokens = budget_tokens.saturating_add(4_096);
            }
            out.insert(
                "thinking".to_string(),
                json!({
                    "type": "enabled",
                    "budget_tokens": budget_tokens,
                }),
            );
            thinking_enabled = true;
        }
    }
    out.insert("max_tokens".to_string(), json!(max_tokens));

    if !system_parts.is_empty() {
        let joined_system = system_parts.join("\n\n");
        // 借鉴 Magpie 跨协议缓存断点注入：长系统提示词自动附加 Anthropic ephemeral 缓存断点，提高跨协议命中率。
        if joined_system.len() >= 2048 {
            out.insert(
                "system".to_string(),
                json!([{
                    "type": "text",
                    "text": joined_system,
                    "cache_control": { "type": "ephemeral" },
                }]),
            );
        } else {
            out.insert("system".to_string(), Value::String(joined_system));
        }
    }
    if !thinking_enabled {
        if let Some(temp) = obj.get("temperature") {
            out.insert("temperature".to_string(), temp.clone());
        }
        if let Some(top_p) = obj.get("top_p") {
            out.insert("top_p".to_string(), top_p.clone());
        }
    }
    if let Some(stop) = obj.get("stop") {
        if let Some(s) = stop.as_str() {
            out.insert("stop_sequences".to_string(), json!([s]));
        } else if stop.is_array() {
            out.insert("stop_sequences".to_string(), stop.clone());
        }
    }
    let is_stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
    out.insert("stream".to_string(), Value::Bool(is_stream));

    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        let mut converted: Vec<Value> = tools
            .iter()
            .filter_map(|tool| {
                let func = tool.get("function").unwrap_or(tool);
                let name = func.get("name").and_then(Value::as_str)?;
                let description = func
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let input_schema = func
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                Some(json!({
                    "name": name,
                    "description": description,
                    "input_schema": input_schema
                }))
            })
            .collect();
        if !converted.is_empty() {
            // 工具集较大（>= 3 个工具）时在最后一个工具定义注入 ephemeral 缓存断点，显著降低 Agent 多轮工具调用开销。
            if converted.len() >= 3 {
                if let Some(last_obj) = converted.last_mut().and_then(Value::as_object_mut) {
                    last_obj.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
                }
            }
            out.insert("tools".to_string(), Value::Array(converted));
        }
    }

    let disable_parallel = obj.get("parallel_tool_calls").and_then(Value::as_bool) == Some(false);
    let mut anthropic_tool_choice: Option<Map<String, Value>> = None;
    if let Some(choice) = obj.get("tool_choice") {
        if let Some(s) = choice.as_str() {
            match s {
                "auto" => {
                    let mut m = Map::new();
                    m.insert("type".to_string(), Value::String("auto".to_string()));
                    anthropic_tool_choice = Some(m);
                }
                "none" => {
                    let mut m = Map::new();
                    m.insert("type".to_string(), Value::String("none".to_string()));
                    anthropic_tool_choice = Some(m);
                }
                "required" => {
                    let mut m = Map::new();
                    m.insert("type".to_string(), Value::String("any".to_string()));
                    anthropic_tool_choice = Some(m);
                }
                _ => {}
            }
        } else if let Some(name) = choice
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
        {
            let mut m = Map::new();
            m.insert("type".to_string(), Value::String("tool".to_string()));
            m.insert("name".to_string(), Value::String(name.to_string()));
            anthropic_tool_choice = Some(m);
        }
    } else if disable_parallel && out.contains_key("tools") {
        let mut m = Map::new();
        m.insert("type".to_string(), Value::String("auto".to_string()));
        anthropic_tool_choice = Some(m);
    }
    if let Some(mut tc) = anthropic_tool_choice {
        if disable_parallel && tc.get("type").and_then(Value::as_str) != Some("none") {
            tc.insert("disable_parallel_tool_use".to_string(), Value::Bool(true));
        }
        out.insert("tool_choice".to_string(), Value::Object(tc));
    }

    serde_json::to_vec(&Value::Object(out))
        .map_err(|err| format!("序列化转换后的 Anthropic 请求失败: {err}"))
}

fn extract_text_from_openai_content(value: &Value) -> String {
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    if let Some(arr) = value.as_array() {
        return arr
            .iter()
            .filter_map(|part| {
                if let Some(s) = part.as_str() {
                    Some(s.to_string())
                } else if part.get("type").and_then(Value::as_str) == Some("text") {
                    part.get("text")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

fn map_anthropic_stop_to_openai(reason: Option<&str>) -> &'static str {
    match reason {
        Some("tool_use") => "tool_calls",
        Some("max_tokens") => "length",
        _ => "stop",
    }
}

/// 将非流式 Anthropic Messages 响应转换为 OpenAI Chat Completions 响应。
pub fn translate_anthropic_to_openai_response(
    body: &[u8],
    requested_model: &str,
) -> Result<(Vec<u8>, ExtractedUsage), String> {
    let val: Value =
        serde_json::from_slice(body).map_err(|err| format!("解析 Anthropic 响应体失败: {err}"))?;
    let usage = extract_usage_from_value(GatewayProtocol::AnthropicMessages, &val);

    let id = val
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("chatcmpl_balancehub");
    let model = val
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(requested_model);

    let mut text_parts: Vec<String> = Vec::new();
    let mut reasoning_parts: Vec<String> = Vec::new();
    let mut tool_calls: Vec<Value> = Vec::new();

    if let Some(blocks) = val.get("content").and_then(Value::as_array) {
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                        text_parts.push(t.to_string());
                    }
                }
                Some("thinking") => {
                    if let Some(t) = block.get("thinking").and_then(Value::as_str) {
                        reasoning_parts.push(t.to_string());
                    }
                }
                Some("tool_use") => {
                    let call_id = block.get("id").and_then(Value::as_str).unwrap_or("call_0");
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = block
                        .get("input")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "{}".to_string());
                    tool_calls.push(json!({
                        "id": call_id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args
                        }
                    }));
                }
                _ => {}
            }
        }
    }

    let mut message = Map::new();
    message.insert("role".to_string(), Value::String("assistant".to_string()));
    let content_text = text_parts.join("");
    if !content_text.is_empty() || tool_calls.is_empty() {
        message.insert("content".to_string(), Value::String(content_text));
    } else {
        message.insert("content".to_string(), Value::Null);
    }
    if !reasoning_parts.is_empty() {
        message.insert(
            "reasoning_content".to_string(),
            Value::String(reasoning_parts.join("")),
        );
    }
    if !tool_calls.is_empty() {
        message.insert("tool_calls".to_string(), Value::Array(tool_calls));
    }

    let finish_reason =
        map_anthropic_stop_to_openai(val.get("stop_reason").and_then(Value::as_str));
    let input_tokens = usage.input_tokens.unwrap_or(0);
    let output_tokens = usage.output_tokens.unwrap_or(0);

    let openai = json!({
        "id": id,
        "object": "chat.completion",
        "model": model,
        "choices": [{
            "index": 0,
            "message": Value::Object(message),
            "finish_reason": finish_reason
        }],
        "usage": {
            "prompt_tokens": input_tokens,
            "completion_tokens": output_tokens,
            "total_tokens": input_tokens + output_tokens,
            "prompt_tokens_details": {
                "cached_tokens": usage.cached_tokens.unwrap_or(0)
            }
        }
    });

    let encoded =
        serde_json::to_vec(&openai).map_err(|err| format!("序列化 OpenAI 响应失败: {err}"))?;
    Ok((encoded, usage))
}

/// 有状态流式翻译器：把 Anthropic Messages SSE 事件流实时翻译为 OpenAI Chat Completions SSE 块。
pub struct AnthropicToOpenAiSseTranslator {
    id: String,
    model: String,
    pending: String,
    finished: bool,
    sent_role: bool,
    next_tool_index: usize,
    block_to_tool_index: BTreeMap<usize, usize>,
    finish_reason: &'static str,
    usage: ExtractedUsage,
}

impl AnthropicToOpenAiSseTranslator {
    pub fn new(model: String) -> Self {
        Self {
            id: "chatcmpl_balancehub".to_string(),
            model,
            pending: String::new(),
            finished: false,
            sent_role: false,
            next_tool_index: 0,
            block_to_tool_index: BTreeMap::new(),
            finish_reason: "stop",
            usage: ExtractedUsage::default(),
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.pending.push_str(&String::from_utf8_lossy(chunk));
        let mut out = String::new();
        while let Some(idx) = self.pending.find('\n') {
            let line = self.pending[..idx].trim().to_string();
            self.pending.drain(..=idx);
            self.process_line(&line, &mut out);
        }
        out.into_bytes()
    }

    pub fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        let mut out = String::new();
        let remaining = self.pending.trim().to_string();
        self.pending.clear();
        if !remaining.is_empty() {
            self.process_line(&remaining, &mut out);
        }
        if !self.finished {
            self.emit_done(&mut out);
        }
        (out.into_bytes(), self.usage.clone())
    }

    fn emit_chunk(&mut self, delta: Value, finish_reason: Option<&str>, out: &mut String) {
        let chunk = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "model": self.model,
            "choices": [{
                "index": 0,
                "delta": delta,
                "finish_reason": finish_reason
            }]
        });
        out.push_str("data: ");
        out.push_str(&chunk.to_string());
        out.push_str("\n\n");
    }

    fn emit_done(&mut self, out: &mut String) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.emit_chunk(json!({}), Some(self.finish_reason), out);
        if !self.usage.is_empty() {
            let input = self.usage.input_tokens.unwrap_or(0);
            let output = self.usage.output_tokens.unwrap_or(0);
            let usage_chunk = json!({
                "id": self.id,
                "object": "chat.completion.chunk",
                "model": self.model,
                "choices": [],
                "usage": {
                    "prompt_tokens": input,
                    "completion_tokens": output,
                    "total_tokens": input + output,
                    "prompt_tokens_details": {
                        "cached_tokens": self.usage.cached_tokens.unwrap_or(0)
                    }
                }
            });
            out.push_str("data: ");
            out.push_str(&usage_chunk.to_string());
            out.push_str("\n\n");
        }
        out.push_str("data: [DONE]\n\n");
    }

    fn process_line(&mut self, line: &str, out: &mut String) {
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let trimmed = data.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };

        let chunk_usage = extract_usage_from_value(GatewayProtocol::AnthropicMessages, &val);
        self.usage.merge_from(&chunk_usage);

        match val.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(msg) = val.get("message") {
                    if let Some(id) = msg.get("id").and_then(Value::as_str) {
                        self.id = id.to_string();
                    }
                    if let Some(m) = msg
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        self.model = m.to_string();
                    }
                }
                if !self.sent_role {
                    self.sent_role = true;
                    self.emit_chunk(json!({ "role": "assistant" }), None, out);
                }
            }
            Some("content_block_start") => {
                let block_idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(block) = val.get("content_block") {
                    if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let tool_idx = self.next_tool_index;
                        self.next_tool_index += 1;
                        self.block_to_tool_index.insert(block_idx, tool_idx);
                        let call_id = block.get("id").and_then(Value::as_str).unwrap_or("call_0");
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                        self.emit_chunk(
                            json!({
                                "tool_calls": [{
                                    "index": tool_idx,
                                    "id": call_id,
                                    "type": "function",
                                    "function": { "name": name, "arguments": "" }
                                }]
                            }),
                            None,
                            out,
                        );
                    }
                }
            }
            Some("content_block_delta") => {
                let block_idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                self.emit_chunk(json!({ "content": text }), None, out);
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                                self.emit_chunk(
                                    json!({ "reasoning_content": thinking }),
                                    None,
                                    out,
                                );
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                            {
                                let tool_idx = self
                                    .block_to_tool_index
                                    .get(&block_idx)
                                    .copied()
                                    .unwrap_or(0);
                                self.emit_chunk(
                                    json!({
                                        "tool_calls": [{
                                            "index": tool_idx,
                                            "function": { "arguments": partial }
                                        }]
                                    }),
                                    None,
                                    out,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("message_delta") => {
                if let Some(reason) = val
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    self.finish_reason = map_anthropic_stop_to_openai(Some(reason));
                }
            }
            Some("message_stop") => {
                self.emit_done(out);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_anthropic_tools_and_streaming_chunks_to_anthropic_sse() {
        let req = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 1024,
            "stream": true,
            "system": "You are concise.",
            "messages": [{"role": "user", "content": "check weather"}],
            "tools": [{
                "name": "get_weather",
                "description": "Fetch weather",
                "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}}
            }]
        });
        let openai_bytes =
            translate_anthropic_to_openai_request(&serde_json::to_vec(&req).unwrap(), "gpt-5")
                .unwrap();
        let openai: Value = serde_json::from_slice(&openai_bytes).unwrap();
        assert_eq!(openai["model"], "gpt-5");
        assert_eq!(openai["messages"][0]["role"], "system");
        assert_eq!(openai["tools"][0]["function"]["name"], "get_weather");
        assert_eq!(openai["stream_options"]["include_usage"], true);

        let mut translator = OpenAiToAnthropicSseTranslator::new("claude-sonnet-4-5".to_string());
        let out1 = String::from_utf8(translator.feed(
            b"data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"delta\":{\"content\":\"Checking\"}}]}\n\n",
        ))
        .unwrap();
        let out2 = String::from_utf8(translator.feed(
            b"data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\":\\\"Tokyo\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":25}}\n\ndata: [DONE]\n\n",
        ))
        .unwrap();
        let (tail, usage) = translator.finish();
        let combined = format!("{out1}{out2}{}", String::from_utf8(tail).unwrap());
        assert!(combined.contains("event: message_start"));
        assert!(combined.contains("text_delta"));
        assert!(combined.contains("\"type\":\"tool_use\""));
        assert!(combined.contains("input_json_delta"));
        assert!(combined.contains("\"stop_reason\":\"tool_use\""));
        assert!(combined.contains("event: message_stop"));
        assert_eq!(usage.input_tokens, Some(100));
        assert_eq!(usage.output_tokens, Some(25));
    }

    #[test]
    fn maps_reasoning_effort_bidirectionally_and_injects_anthropic_cache_breakpoints() {
        let anth_req = json!({
            "model": "claude-opus-4-6",
            "max_tokens": 32000,
            "thinking": { "type": "enabled", "budget_tokens": 20000 },
            "messages": [{"role": "user", "content": "solve"}]
        });
        let oa_bytes =
            translate_anthropic_to_openai_request(&serde_json::to_vec(&anth_req).unwrap(), "o3")
                .unwrap();
        let oa_val: Value = serde_json::from_slice(&oa_bytes).unwrap();
        assert_eq!(oa_val["reasoning_effort"], "high");

        let long_sys = "You are a senior Rust architect. ".repeat(80);
        let oa_req = json!({
            "model": "gpt-5",
            "reasoning_effort": "medium",
            "temperature": 0.7,
            "max_tokens": 2048,
            "messages": [
                {"role": "system", "content": long_sys},
                {"role": "user", "content": "review"}
            ],
            "tools": [
                {"type": "function", "function": {"name": "t1", "parameters": {"type": "object"}}},
                {"type": "function", "function": {"name": "t2", "parameters": {"type": "object"}}},
                {"type": "function", "function": {"name": "t3", "parameters": {"type": "object"}}}
            ]
        });
        let anth_bytes = translate_openai_to_anthropic_request(
            &serde_json::to_vec(&oa_req).unwrap(),
            "claude-sonnet-4-5",
        )
        .unwrap();
        let anth_val: Value = serde_json::from_slice(&anth_bytes).unwrap();
        assert_eq!(anth_val["thinking"]["type"], "enabled");
        assert_eq!(anth_val["thinking"]["budget_tokens"], 10240);
        assert!(anth_val["max_tokens"].as_u64().unwrap() > 10240);
        assert!(anth_val.get("temperature").is_none());
        assert_eq!(anth_val["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(anth_val["tools"][2]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn openai_reasoning_models_use_max_completion_tokens_and_omit_sampling_params() {
        assert!(is_openai_reasoning_model("gpt-5"));
        assert!(is_openai_reasoning_model("openai/gpt-5.4-codex"));
        assert!(is_openai_reasoning_model("o3-mini"));
        assert!(is_openai_reasoning_model("o4-mini"));
        assert!(!is_openai_reasoning_model("gpt-5-chat-latest"));
        assert!(!is_openai_reasoning_model("gpt-4o"));
        assert!(!is_openai_reasoning_model("deepseek-reasoner"));

        let req = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 4096,
            "temperature": 0.6,
            "top_p": 0.9,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let reasoning_bytes =
            translate_anthropic_to_openai_request(&serde_json::to_vec(&req).unwrap(), "gpt-5")
                .unwrap();
        let reasoning_val: Value = serde_json::from_slice(&reasoning_bytes).unwrap();
        assert_eq!(reasoning_val["max_completion_tokens"], 4096);
        assert!(reasoning_val.get("max_tokens").is_none());
        assert!(reasoning_val.get("temperature").is_none());
        assert!(reasoning_val.get("top_p").is_none());

        let classic_bytes = translate_anthropic_to_openai_request(
            &serde_json::to_vec(&req).unwrap(),
            "gpt-5-chat-latest",
        )
        .unwrap();
        let classic_val: Value = serde_json::from_slice(&classic_bytes).unwrap();
        assert_eq!(classic_val["max_tokens"], 4096);
        assert_eq!(classic_val["temperature"], 0.6);
        assert_eq!(classic_val["top_p"], 0.9);
    }

    #[test]
    fn mid_conversation_system_message_does_not_mutate_cached_system_prefix() {
        let oa_req = json!({
            "model": "claude-sonnet-4-5",
            "messages": [
                {"role": "system", "content": "Stable leading system prompt"},
                {"role": "user", "content": "Turn 1 question"},
                {"role": "assistant", "content": "Turn 1 answer"},
                {"role": "system", "content": "Mid-turn reminder: file changed"},
                {"role": "user", "content": "Turn 2 question"}
            ]
        });
        let anth_bytes = translate_openai_to_anthropic_request(
            &serde_json::to_vec(&oa_req).unwrap(),
            "claude-sonnet-4-5",
        )
        .unwrap();
        let anth_val: Value = serde_json::from_slice(&anth_bytes).unwrap();
        // 顶层 system 只含开头稳定提示词，不含中途提醒，保护 Prompt Cache 前缀
        let sys_str = anth_val["system"].to_string();
        assert!(sys_str.contains("Stable leading system prompt"));
        assert!(!sys_str.contains("Mid-turn reminder"));
        // 中途 system 提醒原地保留在消息历史中并合并到后续 user 轮次
        let msgs = anth_val["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        let turn2 = msgs[2].to_string();
        assert!(turn2.contains("Mid-turn reminder"));
        assert!(turn2.contains("Turn 2 question"));
    }

    #[test]
    fn translates_multimodal_images_bidirectionally_and_avoids_anthropic_cache_double_count() {
        // 1. Anthropic base64 + URL image -> OpenAI image_url
        let anth_img_req = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 512,
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": "describe these"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "QUJD"}},
                    {"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}}
                ]
            }]
        });
        let oa_bytes = translate_anthropic_to_openai_request(
            &serde_json::to_vec(&anth_img_req).unwrap(),
            "gpt-4o",
        )
        .unwrap();
        let oa_val: Value = serde_json::from_slice(&oa_bytes).unwrap();
        let oa_parts = oa_val["messages"][0]["content"].as_array().unwrap();
        assert_eq!(oa_parts.len(), 3);
        assert_eq!(oa_parts[0]["text"], "describe these");
        assert_eq!(oa_parts[1]["type"], "image_url");
        assert_eq!(
            oa_parts[1]["image_url"]["url"],
            "data:image/jpeg;base64,QUJD"
        );
        assert_eq!(oa_parts[2]["image_url"]["url"], "https://example.com/a.png");

        // 2. OpenAI image_url (data URI + URL) -> Anthropic image blocks
        let anth_roundtrip =
            translate_openai_to_anthropic_request(&oa_bytes, "claude-sonnet-4-5").unwrap();
        let anth_rt_val: Value = serde_json::from_slice(&anth_roundtrip).unwrap();
        let anth_parts = anth_rt_val["messages"][0]["content"].as_array().unwrap();
        assert_eq!(anth_parts.len(), 3);
        assert_eq!(anth_parts[1]["type"], "image");
        assert_eq!(anth_parts[1]["source"]["type"], "base64");
        assert_eq!(anth_parts[1]["source"]["media_type"], "image/jpeg");
        assert_eq!(anth_parts[1]["source"]["data"], "QUJD");
        assert_eq!(anth_parts[2]["source"]["type"], "url");
        assert_eq!(anth_parts[2]["source"]["url"], "https://example.com/a.png");

        // 3. OpenAI prompt_tokens(2000)含 cached(1500) -> Anthropic wire input_tokens=500 + cache_read=1500
        let oa_resp = json!({
            "id": "chatcmpl-cache",
            "model": "gpt-4o",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "ok"},
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 2000,
                "completion_tokens": 100,
                "prompt_tokens_details": {"cached_tokens": 1500}
            }
        });
        let (anth_resp_bytes, usage) = translate_openai_to_anthropic_response(
            &serde_json::to_vec(&oa_resp).unwrap(),
            "claude-sonnet-4-5",
        )
        .unwrap();
        let anth_resp: Value = serde_json::from_slice(&anth_resp_bytes).unwrap();
        assert_eq!(anth_resp["usage"]["input_tokens"], 500);
        assert_eq!(anth_resp["usage"]["cache_read_input_tokens"], 1500);
        assert_eq!(usage.input_tokens, Some(2000));
        assert_eq!(usage.cached_tokens, Some(1500));
    }

    #[test]
    fn preserves_tool_choice_none_parallel_flags_and_tool_result_images() {
        // 1. Anthropic tool_result 含图片 + is_error + tool_choice(none / disable_parallel_tool_use)
        let anth_req = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 1024,
            "tool_choice": { "type": "auto", "disable_parallel_tool_use": true },
            "messages": [
                {
                    "role": "assistant",
                    "content": [{ "type": "tool_use", "id": "tu_1", "name": "screenshot", "input": {} }]
                },
                {
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "tu_1",
                        "is_error": true,
                        "content": [
                            { "type": "text", "text": "captured with warning" },
                            {
                                "type": "image",
                                "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw==" }
                            }
                        ]
                    }]
                }
            ]
        });
        let oa_bytes = translate_anthropic_to_openai_request(
            &serde_json::to_vec(&anth_req).unwrap(),
            "gpt-4o",
        )
        .unwrap();
        let oa_val: Value = serde_json::from_slice(&oa_bytes).unwrap();
        assert_eq!(oa_val["tool_choice"], "auto");
        assert_eq!(oa_val["parallel_tool_calls"], false);
        assert_eq!(oa_val["messages"][1]["role"], "tool");
        assert_eq!(
            oa_val["messages"][1]["content"],
            "[tool_error] captured with warning"
        );
        assert_eq!(oa_val["messages"][2]["role"], "user");
        assert_eq!(
            oa_val["messages"][2]["content"][0]["image_url"]["url"],
            "data:image/png;base64,iVBORw=="
        );

        // 2. Anthropic tool_choice: none -> OpenAI "none"
        let anth_none = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 256,
            "tool_choice": { "type": "none" },
            "messages": [{ "role": "user", "content": "summarize" }]
        });
        let oa_none: Value = serde_json::from_slice(
            &translate_anthropic_to_openai_request(
                &serde_json::to_vec(&anth_none).unwrap(),
                "gpt-4o",
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(oa_none["tool_choice"], "none");

        // 3. OpenAI tool_choice: none & parallel_tool_calls: false -> Anthropic
        let oa_req = json!({
            "model": "gpt-4o",
            "tool_choice": "auto",
            "parallel_tool_calls": false,
            "tools": [{ "type": "function", "function": { "name": "ping", "parameters": {} } }],
            "messages": [{ "role": "user", "content": "hi" }]
        });
        let anth_out: Value = serde_json::from_slice(
            &translate_openai_to_anthropic_request(
                &serde_json::to_vec(&oa_req).unwrap(),
                "claude-sonnet-4-5",
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(anth_out["tool_choice"]["type"], "auto");
        assert_eq!(anth_out["tool_choice"]["disable_parallel_tool_use"], true);

        let oa_none_req = json!({
            "model": "gpt-4o",
            "tool_choice": "none",
            "messages": [{ "role": "user", "content": "hi" }]
        });
        let anth_none_out: Value = serde_json::from_slice(
            &translate_openai_to_anthropic_request(
                &serde_json::to_vec(&oa_none_req).unwrap(),
                "claude-sonnet-4-5",
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(anth_none_out["tool_choice"]["type"], "none");
    }
}
