//! OpenAI Responses API (`/v1/responses`, 如 Codex CLI) -> OpenAI Chat Completions (`/v1/chat/completions`)
//! 跨协议请求与流式/非流式响应互转模块。
//!
//! 典型场景：大量仅实现 `/v1/chat/completions` 的中转站无法直接承接 Codex CLI 的 `/v1/responses`，
//! 通过本模块可零改造透明转发文本、工具调用（`function_call` / `function_call_output`）、推理内容与 Token 用量。

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

use crate::{
    upstream::GatewayProtocol,
    usage::{extract_usage_from_value, ExtractedUsage},
};

/// 将 OpenAI Responses API 请求体转换为 OpenAI Chat Completions 请求体。
pub fn translate_responses_to_chat_request(
    body: &[u8],
    target_model: &str,
) -> Result<Vec<u8>, String> {
    let val: Value =
        serde_json::from_slice(body).map_err(|err| format!("解析 Responses 请求失败: {err}"))?;
    let Some(obj) = val.as_object() else {
        return Err("Responses 请求体必须为 JSON 对象".to_string());
    };

    let mut messages: Vec<Value> = Vec::new();

    if let Some(instructions) = obj
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        messages.push(json!({
            "role": "system",
            "content": instructions,
        }));
    }

    if let Some(input) = obj.get("input") {
        append_responses_input_to_messages(input, &mut messages);
    }

    let model = if !target_model.trim().is_empty() {
        target_model.trim().to_string()
    } else {
        obj.get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };

    let is_reasoning = crate::translate::is_openai_reasoning_model(&model);
    let mut out = Map::new();
    out.insert("model".to_string(), Value::String(model));
    out.insert("messages".to_string(), Value::Array(messages));

    if let Some(max_tokens) = obj
        .get("max_output_tokens")
        .or_else(|| obj.get("max_tokens"))
        .and_then(Value::as_u64)
    {
        let key = if is_reasoning {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        out.insert(key.to_string(), Value::from(max_tokens));
    }
    if !is_reasoning {
        if let Some(temp) = obj.get("temperature") {
            out.insert("temperature".to_string(), temp.clone());
        }
        if let Some(top_p) = obj.get("top_p") {
            out.insert("top_p".to_string(), top_p.clone());
        }
    }
    if let Some(effort) = obj
        .get("reasoning")
        .and_then(|r| r.get("effort"))
        .or_else(|| obj.get("reasoning_effort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(
            "reasoning_effort".to_string(),
            Value::String(effort.to_string()),
        );
    }
    if let Some(stream) = obj.get("stream").and_then(Value::as_bool) {
        out.insert("stream".to_string(), Value::Bool(stream));
        if stream {
            out.insert(
                "stream_options".to_string(),
                json!({ "include_usage": true }),
            );
        }
    }

    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        let mut chat_tools: Vec<Value> = Vec::new();
        for tool in tools {
            let tool_type = tool.get("type").and_then(Value::as_str).unwrap_or("");
            if tool_type == "function" {
                // Responses API 把 name/description/parameters 扁平放在顶层；
                // 也兼容已包在 function 字段里的写法。
                if let Some(func_obj) = tool.get("function").and_then(Value::as_object) {
                    chat_tools.push(json!({
                        "type": "function",
                        "function": Value::Object(func_obj.clone()),
                    }));
                } else if let Some(name) = tool.get("name").and_then(Value::as_str) {
                    let mut func = Map::new();
                    func.insert("name".to_string(), Value::String(name.to_string()));
                    if let Some(desc) = tool.get("description") {
                        func.insert("description".to_string(), desc.clone());
                    }
                    if let Some(params) = tool.get("parameters") {
                        func.insert("parameters".to_string(), params.clone());
                    }
                    chat_tools.push(json!({
                        "type": "function",
                        "function": Value::Object(func),
                    }));
                }
            }
        }
        if !chat_tools.is_empty() {
            out.insert("tools".to_string(), Value::Array(chat_tools));
        }
    }

    if let Some(choice) = obj.get("tool_choice") {
        if let Some(s) = choice.as_str() {
            out.insert("tool_choice".to_string(), Value::String(s.to_string()));
        } else if let Some(choice_obj) = choice.as_object() {
            if choice_obj.get("type").and_then(Value::as_str) == Some("function") {
                if let Some(name) = choice_obj.get("name").and_then(Value::as_str) {
                    out.insert(
                        "tool_choice".to_string(),
                        json!({ "type": "function", "function": { "name": name } }),
                    );
                }
            }
        }
    }

    if let Some(parallel) = obj.get("parallel_tool_calls").and_then(Value::as_bool) {
        out.insert("parallel_tool_calls".to_string(), Value::Bool(parallel));
    }
    if let Some(fmt) = obj
        .get("text")
        .and_then(|t| t.get("format"))
        .and_then(Value::as_object)
    {
        match fmt.get("type").and_then(Value::as_str) {
            Some("json_object") => {
                out.insert(
                    "response_format".to_string(),
                    json!({ "type": "json_object" }),
                );
            }
            Some("json_schema") => {
                let mut schema_obj = Map::new();
                schema_obj.insert(
                    "name".to_string(),
                    Value::String(
                        fmt.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("response_schema")
                            .to_string(),
                    ),
                );
                if let Some(schema) = fmt.get("schema") {
                    schema_obj.insert("schema".to_string(), schema.clone());
                }
                if let Some(strict) = fmt.get("strict") {
                    schema_obj.insert("strict".to_string(), strict.clone());
                }
                if let Some(desc) = fmt.get("description") {
                    schema_obj.insert("description".to_string(), desc.clone());
                }
                out.insert(
                    "response_format".to_string(),
                    json!({
                        "type": "json_schema",
                        "json_schema": Value::Object(schema_obj),
                    }),
                );
            }
            _ => {}
        }
    }

    serde_json::to_vec(&Value::Object(out)).map_err(|err| format!("序列化 Chat 请求失败: {err}"))
}

fn append_responses_input_to_messages(input: &Value, messages: &mut Vec<Value>) {
    match input {
        Value::String(text) => {
            messages.push(json!({ "role": "user", "content": text }));
        }
        Value::Array(items) => {
            for item in items {
                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                match item_type {
                    "function_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("call_1");
                        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                        let arguments = item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}");
                        let call_obj = json!({
                            "id": call_id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": arguments,
                            }
                        });
                        // Codex CLI 在单轮并行调用多个工具时会在 input 中连续输出多个 function_call
                        // （有时紧接在一条 assistant 文本说明之后）。合并到同一条 assistant.tool_calls 中，
                        // 避免 OpenAI / DeepSeek 上游因连续多条 assistant 消息报 400。
                        let merged_into_prev = messages
                            .last_mut()
                            .and_then(Value::as_object_mut)
                            .filter(|prev| {
                                prev.get("role").and_then(Value::as_str) == Some("assistant")
                            })
                            .map(|prev| {
                                if let Some(arr) =
                                    prev.get_mut("tool_calls").and_then(Value::as_array_mut)
                                {
                                    arr.push(call_obj.clone());
                                } else {
                                    prev.insert(
                                        "tool_calls".to_string(),
                                        Value::Array(vec![call_obj.clone()]),
                                    );
                                }
                            })
                            .is_some();
                        if !merged_into_prev {
                            messages.push(json!({
                                "role": "assistant",
                                "content": Value::Null,
                                "tool_calls": [call_obj],
                            }));
                        }
                    }
                    "function_call_output" => {
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .unwrap_or("call_1");
                        let output_text = extract_responses_tool_output_text(item.get("output"));
                        messages.push(json!({
                            "role": "tool",
                            "tool_call_id": call_id,
                            "content": output_text,
                        }));
                    }
                    "reasoning" => {
                        // 历史推理摘要无需重新作为独立消息发给 Chat API，避免兼容性问题。
                    }
                    _ => {
                        let role = match item.get("role").and_then(Value::as_str).unwrap_or("user")
                        {
                            "developer" => "system",
                            other => other,
                        };
                        let content = convert_responses_content(item.get("content"));
                        messages.push(json!({
                            "role": role,
                            "content": content,
                        }));
                    }
                }
            }
        }
        other => {
            messages.push(json!({ "role": "user", "content": other.to_string() }));
        }
    }
}

fn extract_responses_tool_output_text(output: Option<&Value>) -> String {
    match output {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            let texts: Vec<&str> = parts
                .iter()
                .filter_map(|part| {
                    let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(kind, "input_text" | "output_text" | "text") {
                        part.get("text").and_then(Value::as_str)
                    } else {
                        None
                    }
                })
                .collect();
            if !texts.is_empty() && texts.len() == parts.len() {
                texts.join("\n")
            } else {
                Value::Array(parts.clone()).to_string()
            }
        }
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn convert_responses_content(content: Option<&Value>) -> Value {
    let Some(content) = content else {
        return Value::String(String::new());
    };
    match content {
        Value::String(s) => Value::String(s.clone()),
        Value::Array(parts) => {
            let mut has_image = false;
            let mut chat_parts: Vec<Value> = Vec::new();
            let mut plain_text = String::new();
            for part in parts {
                let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                match ptype {
                    "input_text" | "output_text" | "text" => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            if !plain_text.is_empty() {
                                plain_text.push('\n');
                            }
                            plain_text.push_str(t);
                            chat_parts.push(json!({ "type": "text", "text": t }));
                        }
                    }
                    "input_image" => {
                        let url = part.get("image_url").and_then(|v| {
                            v.as_str().or_else(|| v.get("url").and_then(Value::as_str))
                        });
                        if let Some(url) = url {
                            has_image = true;
                            chat_parts.push(json!({
                                "type": "image_url",
                                "image_url": { "url": url }
                            }));
                        }
                    }
                    _ => {}
                }
            }
            if has_image {
                Value::Array(chat_parts)
            } else {
                Value::String(plain_text)
            }
        }
        other => Value::String(other.to_string()),
    }
}

fn responses_usage_json(usage: &ExtractedUsage) -> Value {
    let input = usage.input_tokens.unwrap_or(0);
    let output = usage.output_tokens.unwrap_or(0);
    let mut obj = json!({
        "input_tokens": input,
        "output_tokens": output,
        "total_tokens": input.saturating_add(output),
    });
    if let Some(cached) = usage.cached_tokens {
        if let Some(map) = obj.as_object_mut() {
            map.insert(
                "input_tokens_details".to_string(),
                json!({ "cached_tokens": cached }),
            );
        }
    }
    obj
}

/// 将非流式 OpenAI Chat Completions 响应转换为 OpenAI Responses API 响应对象。
pub fn translate_chat_to_responses_response(
    raw: &[u8],
    fallback_model: &str,
) -> Result<(Vec<u8>, ExtractedUsage), String> {
    let val: Value = serde_json::from_slice(raw)
        .map_err(|err| format!("解析上游 OpenAI Chat 响应失败: {err}"))?;
    let usage = extract_usage_from_value(GatewayProtocol::OpenAiChat, &val);

    let resp_id = val
        .get("id")
        .and_then(Value::as_str)
        .map(|id| format!("resp_{id}"))
        .unwrap_or_else(|| "resp_balancehub".to_string());
    let model = val
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or(fallback_model);

    let choice = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let message = choice.and_then(|c| c.get("message"));

    let mut output_items: Vec<Value> = Vec::new();
    let mut output_text_joined = String::new();

    if let Some(reasoning) = message
        .and_then(|m| {
            m.get("reasoning_content")
                .or_else(|| m.get("reasoning"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty())
    {
        output_items.push(json!({
            "id": format!("rs_{resp_id}"),
            "type": "reasoning",
            "status": "completed",
            "summary": [{ "type": "summary_text", "text": reasoning }],
        }));
    }

    if let Some(content) = message.and_then(|m| m.get("content")) {
        let text = match content {
            Value::String(s) => s.clone(),
            Value::Array(arr) => arr
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        };
        if !text.is_empty() {
            output_text_joined.push_str(&text);
            output_items.push(json!({
                "id": format!("msg_{resp_id}"),
                "type": "message",
                "status": "completed",
                "role": "assistant",
                "content": [{
                    "type": "output_text",
                    "text": text,
                    "annotations": [],
                }],
            }));
        }
    }

    if let Some(tool_calls) = message
        .and_then(|m| m.get("tool_calls"))
        .and_then(Value::as_array)
    {
        for (idx, tc) in tool_calls.iter().enumerate() {
            let call_id = tc
                .get("id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("call_{idx}"));
            let name = tc
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let arguments = tc
                .get("function")
                .and_then(|f| f.get("arguments"))
                .and_then(Value::as_str)
                .unwrap_or("{}");
            output_items.push(json!({
                "id": format!("fc_{call_id}"),
                "type": "function_call",
                "status": "completed",
                "call_id": call_id,
                "name": name,
                "arguments": arguments,
            }));
        }
    }

    let response = json!({
        "id": resp_id,
        "object": "response",
        "status": "completed",
        "model": model,
        "output": output_items,
        "output_text": output_text_joined,
        "usage": responses_usage_json(&usage),
    });

    let encoded =
        serde_json::to_vec(&response).map_err(|err| format!("序列化 Responses 响应失败: {err}"))?;
    Ok((encoded, usage))
}

#[derive(Debug, Default)]
struct PendingToolCall {
    output_index: usize,
    item_id: String,
    call_id: String,
    name: String,
    arguments: String,
    started: bool,
}

/// 增量将 OpenAI Chat Completions SSE 流翻译为 OpenAI Responses API SSE 事件流。
pub struct ChatToResponsesSseTranslator {
    model: String,
    response_id: String,
    started: bool,
    finished: bool,
    next_output_index: usize,
    message_output_index: Option<usize>,
    message_item_id: String,
    message_text: String,
    reasoning_text: String,
    tool_calls: BTreeMap<usize, PendingToolCall>,
    buffer: String,
    usage: ExtractedUsage,
}

impl ChatToResponsesSseTranslator {
    pub fn new(model: String) -> Self {
        Self {
            model,
            response_id: "resp_balancehub".to_string(),
            started: false,
            finished: false,
            next_output_index: 0,
            message_output_index: None,
            message_item_id: "msg_balancehub".to_string(),
            message_text: String::new(),
            reasoning_text: String::new(),
            tool_calls: BTreeMap::new(),
            buffer: String::new(),
            usage: ExtractedUsage::default(),
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut out = String::new();
        self.buffer.push_str(&String::from_utf8_lossy(chunk));
        while let Some(pos) = self.buffer.find('\n') {
            let line = self.buffer[..pos].trim_end_matches('\r').to_string();
            self.buffer.drain(..=pos);
            self.process_line(&line, &mut out);
        }
        out.into_bytes()
    }

    pub fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        let mut out = String::new();
        if !self.buffer.trim().is_empty() {
            let line = std::mem::take(&mut self.buffer);
            self.process_line(line.trim(), &mut out);
        }
        self.emit_completed(&mut out);
        (out.into_bytes(), self.usage.clone())
    }

    fn ensure_started(&mut self, raw_id: &str, out: &mut String) {
        if self.started {
            return;
        }
        self.started = true;
        self.response_id = format!("resp_{raw_id}");
        self.message_item_id = format!("msg_{raw_id}");
        let base = json!({
            "id": self.response_id,
            "object": "response",
            "status": "in_progress",
            "model": self.model,
            "output": [],
        });
        push_sse(
            out,
            "response.created",
            &json!({ "type": "response.created", "response": base }),
        );
        push_sse(
            out,
            "response.in_progress",
            &json!({ "type": "response.in_progress", "response": base }),
        );
    }

    fn ensure_message_item(&mut self, out: &mut String) -> usize {
        if let Some(idx) = self.message_output_index {
            return idx;
        }
        let idx = self.next_output_index;
        self.next_output_index += 1;
        self.message_output_index = Some(idx);
        push_sse(
            out,
            "response.output_item.added",
            &json!({
                "type": "response.output_item.added",
                "output_index": idx,
                "item": {
                    "id": self.message_item_id,
                    "type": "message",
                    "status": "in_progress",
                    "role": "assistant",
                    "content": [],
                }
            }),
        );
        push_sse(
            out,
            "response.content_part.added",
            &json!({
                "type": "response.content_part.added",
                "item_id": self.message_item_id,
                "output_index": idx,
                "content_index": 0,
                "part": { "type": "output_text", "text": "", "annotations": [] }
            }),
        );
        idx
    }

    fn emit_completed(&mut self, out: &mut String) {
        if self.finished {
            return;
        }
        self.ensure_started("balancehub", out);
        self.finished = true;

        let mut final_outputs: Vec<(usize, Value)> = Vec::new();

        if let Some(msg_idx) = self.message_output_index {
            push_sse(
                out,
                "response.output_text.done",
                &json!({
                    "type": "response.output_text.done",
                    "item_id": self.message_item_id,
                    "output_index": msg_idx,
                    "content_index": 0,
                    "text": self.message_text,
                }),
            );
            push_sse(
                out,
                "response.content_part.done",
                &json!({
                    "type": "response.content_part.done",
                    "item_id": self.message_item_id,
                    "output_index": msg_idx,
                    "content_index": 0,
                    "part": { "type": "output_text", "text": self.message_text, "annotations": [] }
                }),
            );
            let item = json!({
                "id": self.message_item_id,
                "type": "message",
                "status": "completed",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": self.message_text, "annotations": [] }],
            });
            push_sse(
                out,
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "output_index": msg_idx,
                    "item": item,
                }),
            );
            final_outputs.push((msg_idx, item));
        }

        for tc in self.tool_calls.values() {
            push_sse(
                out,
                "response.function_call_arguments.done",
                &json!({
                    "type": "response.function_call_arguments.done",
                    "item_id": tc.item_id,
                    "output_index": tc.output_index,
                    "arguments": tc.arguments,
                }),
            );
            let item = json!({
                "id": tc.item_id,
                "type": "function_call",
                "status": "completed",
                "call_id": tc.call_id,
                "name": tc.name,
                "arguments": tc.arguments,
            });
            push_sse(
                out,
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "output_index": tc.output_index,
                    "item": item,
                }),
            );
            final_outputs.push((tc.output_index, item));
        }

        final_outputs.sort_by_key(|(idx, _)| *idx);
        let mut output_array: Vec<Value> = Vec::new();
        if !self.reasoning_text.is_empty() {
            output_array.push(json!({
                "id": format!("rs_{}", self.response_id),
                "type": "reasoning",
                "status": "completed",
                "summary": [{ "type": "summary_text", "text": self.reasoning_text }],
            }));
        }
        output_array.extend(final_outputs.into_iter().map(|(_, v)| v));

        push_sse(
            out,
            "response.completed",
            &json!({
                "type": "response.completed",
                "response": {
                    "id": self.response_id,
                    "object": "response",
                    "status": "completed",
                    "model": self.model,
                    "output": output_array,
                    "output_text": self.message_text,
                    "usage": responses_usage_json(&self.usage),
                }
            }),
        );
    }

    fn process_line(&mut self, line: &str, out: &mut String) {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            return;
        };
        if data.is_empty() {
            return;
        }
        if data == "[DONE]" {
            self.emit_completed(out);
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(data) else {
            return;
        };

        let chunk_usage = extract_usage_from_value(GatewayProtocol::OpenAiChat, &val);
        self.usage.merge_from(&chunk_usage);

        let raw_id = val
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("balancehub");
        if let Some(m) = val
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.model = m.to_string();
        }
        self.ensure_started(raw_id, out);

        let Some(delta) = val
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("delta"))
            .and_then(Value::as_object)
        else {
            return;
        };

        if let Some(reasoning) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.reasoning_text.push_str(reasoning);
            push_sse(
                out,
                "response.reasoning_summary_text.delta",
                &json!({
                    "type": "response.reasoning_summary_text.delta",
                    "delta": reasoning,
                }),
            );
        }

        if let Some(text) = delta
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let msg_idx = self.ensure_message_item(out);
            self.message_text.push_str(text);
            push_sse(
                out,
                "response.output_text.delta",
                &json!({
                    "type": "response.output_text.delta",
                    "item_id": self.message_item_id,
                    "output_index": msg_idx,
                    "content_index": 0,
                    "delta": text,
                }),
            );
        }

        if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for tc in tool_calls {
                let tc_idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let entry = self.tool_calls.entry(tc_idx).or_insert_with(|| {
                    let output_index = self.next_output_index;
                    self.next_output_index += 1;
                    PendingToolCall {
                        output_index,
                        item_id: format!("fc_{tc_idx}"),
                        call_id: format!("call_{tc_idx}"),
                        name: String::new(),
                        arguments: String::new(),
                        started: false,
                    }
                });
                if let Some(id) = tc
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    entry.call_id = id.to_string();
                    entry.item_id = format!("fc_{id}");
                }
                if let Some(name) = tc
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    entry.name = name.to_string();
                }
                if !entry.started {
                    entry.started = true;
                    push_sse(
                        out,
                        "response.output_item.added",
                        &json!({
                            "type": "response.output_item.added",
                            "output_index": entry.output_index,
                            "item": {
                                "id": entry.item_id,
                                "type": "function_call",
                                "status": "in_progress",
                                "call_id": entry.call_id,
                                "name": entry.name,
                                "arguments": "",
                            }
                        }),
                    );
                }
                if let Some(arg_delta) = tc
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    entry.arguments.push_str(arg_delta);
                    push_sse(
                        out,
                        "response.function_call_arguments.delta",
                        &json!({
                            "type": "response.function_call_arguments.delta",
                            "item_id": entry.item_id,
                            "output_index": entry.output_index,
                            "delta": arg_delta,
                        }),
                    );
                }
            }
        }
    }
}

fn push_sse(out: &mut String, event: &str, data: &Value) {
    out.push_str("event: ");
    out.push_str(event);
    out.push_str("\ndata: ");
    out.push_str(&data.to_string());
    out.push_str("\n\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_responses_request_with_tools_and_outputs() {
        let raw = json!({
            "model": "gpt-5-codex",
            "instructions": "Be concise",
            "max_output_tokens": 512,
            "stream": true,
            "input": [
                { "role": "user", "content": [{ "type": "input_text", "text": "list files" }] },
                { "type": "function_call", "call_id": "call_1", "name": "shell", "arguments": "{\"cmd\":\"ls\"}" },
                { "type": "function_call_output", "call_id": "call_1", "output": "README.md" }
            ],
            "tools": [
                {
                    "type": "function",
                    "name": "shell",
                    "description": "run shell",
                    "parameters": { "type": "object", "properties": {} }
                }
            ]
        });
        let converted = translate_responses_to_chat_request(
            serde_json::to_vec(&raw).unwrap().as_slice(),
            "deepseek-chat",
        )
        .unwrap();
        let val: Value = serde_json::from_slice(&converted).unwrap();
        assert_eq!(val["model"], "deepseek-chat");
        assert_eq!(val["max_tokens"], 512);
        assert_eq!(val["messages"][0]["role"], "system");
        assert_eq!(val["messages"][1]["content"], "list files");
        assert_eq!(
            val["messages"][2]["tool_calls"][0]["function"]["name"],
            "shell"
        );
        assert_eq!(val["messages"][3]["role"], "tool");
        assert_eq!(val["tools"][0]["function"]["name"], "shell");
    }

    #[test]
    fn translates_chat_sse_stream_into_responses_sse_events() {
        let mut tr = ChatToResponsesSseTranslator::new("gpt-5-codex".to_string());
        let chunk = concat!(
            "data: {\"id\":\"cmpl_1\",\"model\":\"deepseek-chat\",\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
            "data: {\"id\":\"cmpl_1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_x\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"id\":\"cmpl_1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"cmpl_1\",\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":25}}\n\n",
            "data: [DONE]\n\n"
        );
        let out1 = tr.feed(chunk.as_bytes());
        let (out2, usage) = tr.finish();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out1),
            String::from_utf8_lossy(&out2)
        );
        assert!(text.contains("event: response.created"));
        assert!(text.contains("event: response.output_text.delta"));
        assert!(text.contains("event: response.function_call_arguments.delta"));
        assert!(text.contains("event: response.completed"));
        assert_eq!(usage.input_tokens, Some(100));
        assert_eq!(usage.output_tokens, Some(25));
    }

    #[test]
    fn translates_responses_input_image_string_and_object_url_forms() {
        let raw = json!({
            "model": "gpt-5-codex",
            "input": [{
                "role": "user",
                "content": [
                    { "type": "input_text", "text": "describe both images" },
                    { "type": "input_image", "image_url": "data:image/png;base64,AAA" },
                    { "type": "input_image", "image_url": { "url": "https://example.com/b.png" } }
                ]
            }]
        });
        let converted = translate_responses_to_chat_request(
            serde_json::to_vec(&raw).unwrap().as_slice(),
            "gpt-4o",
        )
        .unwrap();
        let val: Value = serde_json::from_slice(&converted).unwrap();
        let parts = val["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AAA");
        assert_eq!(parts[2]["type"], "image_url");
        assert_eq!(parts[2]["image_url"]["url"], "https://example.com/b.png");
    }

    #[test]
    fn merges_parallel_function_calls_forwards_reasoning_effort_and_extracts_array_tool_output() {
        let raw = json!({
            "model": "gpt-5-codex",
            "reasoning": { "effort": "high" },
            "parallel_tool_calls": false,
            "text": {
                "format": {
                    "type": "json_schema",
                    "name": "plan_output",
                    "strict": true,
                    "schema": { "type": "object", "properties": { "ok": { "type": "boolean" } } }
                }
            },
            "input": [
                { "role": "user", "content": "read two files" },
                { "role": "assistant", "content": [{ "type": "output_text", "text": "Reading both." }] },
                { "type": "function_call", "call_id": "call_a", "name": "read", "arguments": "{\"path\":\"a.rs\"}" },
                { "type": "function_call", "call_id": "call_b", "name": "read", "arguments": "{\"path\":\"b.rs\"}" },
                { "type": "function_call_output", "call_id": "call_a", "output": [{ "type": "input_text", "text": "alpha" }, { "type": "input_text", "text": "line2" }] },
                { "type": "function_call_output", "call_id": "call_b", "output": "beta" }
            ]
        });
        let converted = translate_responses_to_chat_request(
            serde_json::to_vec(&raw).unwrap().as_slice(),
            "o3-mini",
        )
        .unwrap();
        let val: Value = serde_json::from_slice(&converted).unwrap();
        assert_eq!(val["reasoning_effort"], "high");
        assert_eq!(val["parallel_tool_calls"], false);
        assert_eq!(val["response_format"]["type"], "json_schema");
        assert_eq!(val["response_format"]["json_schema"]["name"], "plan_output");
        assert_eq!(val["response_format"]["json_schema"]["strict"], true);
        let msgs = val["messages"].as_array().unwrap();
        // user + 单条合并后的 assistant(含文本+两条 tool_calls) + 两条 tool = 4 条
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["content"], "Reading both.");
        let tcs = msgs[1]["tool_calls"].as_array().unwrap();
        assert_eq!(tcs.len(), 2);
        assert_eq!(tcs[0]["id"], "call_a");
        assert_eq!(tcs[1]["id"], "call_b");
        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["content"], "alpha\nline2");
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(msgs[3]["content"], "beta");

        // 流式翻译支持 reasoning 字段并在 response.completed.output 中保留 reasoning 摘要项
        let mut tr = ChatToResponsesSseTranslator::new("o3-mini".to_string());
        let sse = concat!(
            "data: {\"id\":\"cmpl_r\",\"choices\":[{\"delta\":{\"reasoning\":\"step 1\"}}]}\n\n",
            "data: {\"id\":\"cmpl_r\",\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let out = String::from_utf8(tr.feed(sse.as_bytes())).unwrap();
        assert!(out.contains("event: response.reasoning_summary_text.delta"));
        assert!(out.contains("\"type\":\"reasoning\""));
        assert!(out.contains("step 1"));
    }
}
