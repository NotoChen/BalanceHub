//! 非流式请求转上游流式拉取与聚合器（借鉴 Magpie 防长请求读超时设计）。
//!
//! 许多中转站或 CDN（如 Cloudflare 100s 限制）对非流式长推理请求容易在首字前直接断开连接。
//! 开启 `stream_for_non_stream` 后，网关向上游自动发起 `stream: true` SSE 拉取，
//! 再于内存流式聚合为标准非流式 OpenAI Chat Completions JSON 响应返回给调用方。

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

use crate::upstream::GatewayProtocol;
use crate::usage::{extract_usage_from_value, ExtractedUsage};

#[derive(Default)]
struct AggToolCall {
    id: String,
    name: String,
    arguments: String,
}

/// 聚合上游 OpenAI Chat Completions SSE 块为单个完整非流式 JSON 响应。
pub struct OpenAiSseAggregator {
    buffer: String,
    id: String,
    model: String,
    created: u64,
    content: String,
    reasoning: String,
    finish_reason: String,
    tool_calls: BTreeMap<usize, AggToolCall>,
    usage: ExtractedUsage,
    seen_valid_event: bool,
    upstream_error: Option<String>,
}

impl OpenAiSseAggregator {
    pub fn new(fallback_model: &str) -> Self {
        Self {
            buffer: String::new(),
            id: "chatcmpl-balancehub".to_string(),
            model: fallback_model.to_string(),
            created: 0,
            content: String::new(),
            reasoning: String::new(),
            finish_reason: "stop".to_string(),
            tool_calls: BTreeMap::new(),
            usage: ExtractedUsage::default(),
            seen_valid_event: false,
            upstream_error: None,
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        self.buffer.push_str(&String::from_utf8_lossy(chunk));
        while let Some(pos) = self.buffer.find('\n') {
            let line = self.buffer[..pos].trim_end_matches('\r').to_string();
            self.buffer.drain(..=pos);
            self.process_line(&line);
        }
    }

    pub fn finish(mut self) -> Result<(Vec<u8>, ExtractedUsage), String> {
        if !self.buffer.trim().is_empty() {
            let rem = std::mem::take(&mut self.buffer);
            self.process_line(rem.trim());
        }
        if let Some(err) = self.upstream_error {
            return Err(format!("聚合流收到上游错误事件: {err}"));
        }
        if !self.seen_valid_event {
            return Err("聚合流式响应未收到任何有效数据事件".to_string());
        }

        let mut message = Map::new();
        message.insert("role".to_string(), Value::String("assistant".to_string()));
        if !self.reasoning.is_empty() {
            message.insert(
                "reasoning_content".to_string(),
                Value::String(self.reasoning),
            );
        }
        if !self.tool_calls.is_empty() {
            message.insert(
                "content".to_string(),
                if self.content.is_empty() {
                    Value::Null
                } else {
                    Value::String(self.content)
                },
            );
            let calls: Vec<Value> = self
                .tool_calls
                .into_iter()
                .map(|(idx, tc)| {
                    json!({
                        "id": if tc.id.is_empty() { format!("call_agg_{idx}") } else { tc.id },
                        "type": "function",
                        "function": {
                            "name": tc.name,
                            "arguments": if tc.arguments.is_empty() { "{}".to_string() } else { tc.arguments },
                        }
                    })
                })
                .collect();
            message.insert("tool_calls".to_string(), Value::Array(calls));
        } else {
            message.insert("content".to_string(), Value::String(self.content));
        }

        let mut root = Map::new();
        root.insert("id".to_string(), Value::String(self.id));
        root.insert(
            "object".to_string(),
            Value::String("chat.completion".to_string()),
        );
        root.insert("created".to_string(), json!(self.created));
        root.insert("model".to_string(), Value::String(self.model));
        root.insert(
            "choices".to_string(),
            json!([{
                "index": 0,
                "message": Value::Object(message),
                "finish_reason": self.finish_reason,
            }]),
        );

        if !self.usage.is_empty() {
            let prompt = self.usage.input_tokens.unwrap_or(0);
            let completion = self.usage.output_tokens.unwrap_or(0);
            let mut usage_obj = Map::new();
            usage_obj.insert("prompt_tokens".to_string(), json!(prompt));
            usage_obj.insert("completion_tokens".to_string(), json!(completion));
            usage_obj.insert("total_tokens".to_string(), json!(prompt + completion));
            if let Some(cached) = self.usage.cached_tokens {
                usage_obj.insert(
                    "prompt_tokens_details".to_string(),
                    json!({ "cached_tokens": cached }),
                );
            }
            root.insert("usage".to_string(), Value::Object(usage_obj));
        }

        let encoded = serde_json::to_vec(&Value::Object(root))
            .map_err(|err| format!("聚合流式响应序列化失败: {err}"))?;
        Ok((encoded, self.usage))
    }

    fn process_line(&mut self, line: &str) {
        let trimmed = line.trim();
        let Some(data_str) = trimmed.strip_prefix("data:") else {
            return;
        };
        let payload = data_str.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        let Ok(val) = serde_json::from_str::<Value>(payload) else {
            return;
        };

        if let Some(err_val) = val.get("error").filter(|v| !v.is_null()) {
            let msg = err_val
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| err_val.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| err_val.to_string());
            self.upstream_error = Some(msg);
            return;
        }

        if let Some(id) = val
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.id = id.to_string();
        }
        if let Some(model) = val
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.model = model.to_string();
        }
        if let Some(created) = val.get("created").and_then(Value::as_u64) {
            self.created = created;
        }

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
        self.seen_valid_event = true;

        if let Some(fr) = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.finish_reason = fr.to_string();
        }

        let Some(delta) = choice.get("delta") else {
            return;
        };
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            self.content.push_str(text);
        }
        if let Some(reasoning) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
        {
            self.reasoning.push_str(reasoning);
        }
        if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
            for tc in tcs {
                let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let entry = self.tool_calls.entry(idx).or_default();
                if let Some(id) = tc
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    entry.id = id.to_string();
                }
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
}

/// 将非流式 OpenAI Chat 请求体升级为 `stream: true` + `stream_options.include_usage: true`。
pub fn upgrade_chat_request_to_stream(body: &[u8]) -> Option<Vec<u8>> {
    let mut val: Value = serde_json::from_slice(body).ok()?;
    let map = val.as_object_mut()?;
    map.insert("stream".to_string(), Value::Bool(true));
    map.insert(
        "stream_options".to_string(),
        json!({ "include_usage": true }),
    );
    serde_json::to_vec(&val).ok()
}

/// 将非流式 Anthropic `/v1/messages` 请求体升级为 `stream: true`。
pub fn upgrade_anthropic_request_to_stream(body: &[u8]) -> Option<Vec<u8>> {
    let mut val: Value = serde_json::from_slice(body).ok()?;
    let map = val.as_object_mut()?;
    map.insert("stream".to_string(), Value::Bool(true));
    serde_json::to_vec(&val).ok()
}

enum AnthropicAggBlock {
    Text(String),
    Thinking {
        thinking: String,
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    ToolUse {
        id: String,
        name: String,
        input_json: String,
        initial_input: Option<Value>,
    },
}

/// 聚合上游 Anthropic Messages SSE 事件流为单个标准非流式 JSON 响应。
pub struct AnthropicSseAggregator {
    buffer: String,
    id: String,
    model: String,
    role: String,
    stop_reason: Option<String>,
    stop_sequence: Option<String>,
    blocks: BTreeMap<usize, AnthropicAggBlock>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
    usage: ExtractedUsage,
    seen_valid_event: bool,
    upstream_error: Option<String>,
}

impl AnthropicSseAggregator {
    pub fn new(fallback_model: &str) -> Self {
        Self {
            buffer: String::new(),
            id: "msg_balancehub".to_string(),
            model: fallback_model.to_string(),
            role: "assistant".to_string(),
            stop_reason: None,
            stop_sequence: None,
            blocks: BTreeMap::new(),
            input_tokens: 0,
            output_tokens: 0,
            cache_read_input_tokens: 0,
            cache_creation_input_tokens: 0,
            usage: ExtractedUsage::default(),
            seen_valid_event: false,
            upstream_error: None,
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        self.buffer.push_str(&String::from_utf8_lossy(chunk));
        while let Some(pos) = self.buffer.find('\n') {
            let line = self.buffer[..pos].trim_end_matches('\r').to_string();
            self.buffer.drain(..=pos);
            self.process_line(&line);
        }
    }

    pub fn finish(mut self) -> Result<(Vec<u8>, ExtractedUsage), String> {
        if !self.buffer.trim().is_empty() {
            let rem = std::mem::take(&mut self.buffer);
            self.process_line(rem.trim());
        }
        if let Some(err) = self.upstream_error {
            return Err(format!("聚合流收到上游错误事件: {err}"));
        }
        if !self.seen_valid_event {
            return Err("聚合流式响应未收到任何有效数据事件".to_string());
        }

        let content: Vec<Value> = self
            .blocks
            .into_values()
            .map(|block| match block {
                AnthropicAggBlock::Text(text) => json!({
                    "type": "text",
                    "text": text,
                }),
                AnthropicAggBlock::Thinking {
                    thinking,
                    signature,
                } => {
                    let mut obj = Map::new();
                    obj.insert("type".to_string(), Value::String("thinking".to_string()));
                    obj.insert("thinking".to_string(), Value::String(thinking));
                    if !signature.is_empty() {
                        obj.insert("signature".to_string(), Value::String(signature));
                    }
                    Value::Object(obj)
                }
                AnthropicAggBlock::RedactedThinking { data } => json!({
                    "type": "redacted_thinking",
                    "data": data,
                }),
                AnthropicAggBlock::ToolUse {
                    id,
                    name,
                    input_json,
                    initial_input,
                } => {
                    let input = if !input_json.trim().is_empty() {
                        serde_json::from_str::<Value>(&input_json)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}))
                    } else {
                        initial_input
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}))
                    };
                    json!({
                        "type": "tool_use",
                        "id": if id.is_empty() { "toolu_agg".to_string() } else { id },
                        "name": name,
                        "input": input,
                    })
                }
            })
            .collect();

        let mut usage_obj = Map::new();
        usage_obj.insert("input_tokens".to_string(), Value::from(self.input_tokens));
        usage_obj.insert("output_tokens".to_string(), Value::from(self.output_tokens));
        if self.cache_read_input_tokens > 0 {
            usage_obj.insert(
                "cache_read_input_tokens".to_string(),
                Value::from(self.cache_read_input_tokens),
            );
        }
        if self.cache_creation_input_tokens > 0 {
            usage_obj.insert(
                "cache_creation_input_tokens".to_string(),
                Value::from(self.cache_creation_input_tokens),
            );
        }

        let stop_reason = self.stop_reason.unwrap_or_else(|| "end_turn".to_string());
        let root = json!({
            "id": self.id,
            "type": "message",
            "role": self.role,
            "model": self.model,
            "content": content,
            "stop_reason": stop_reason,
            "stop_sequence": self.stop_sequence,
            "usage": Value::Object(usage_obj),
        });

        let bytes = serde_json::to_vec(&root).map_err(|e| format!("序列化聚合响应失败: {e}"))?;
        Ok((bytes, self.usage))
    }

    fn merge_usage_object(&mut self, usage: &Value) {
        if let Some(v) = usage.get("input_tokens").and_then(Value::as_u64) {
            self.input_tokens = v;
        }
        if let Some(v) = usage.get("output_tokens").and_then(Value::as_u64) {
            self.output_tokens = v;
        }
        if let Some(v) = usage.get("cache_read_input_tokens").and_then(Value::as_u64) {
            self.cache_read_input_tokens = v;
        }
        if let Some(v) = usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
        {
            self.cache_creation_input_tokens = v;
        }
    }

    fn process_line(&mut self, line: &str) {
        let trimmed = line.trim();
        let Some(data) = trimmed
            .strip_prefix("data:")
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "[DONE]")
        else {
            return;
        };
        let Ok(val) = serde_json::from_str::<Value>(data) else {
            return;
        };

        let chunk_usage = extract_usage_from_value(GatewayProtocol::AnthropicMessages, &val);
        if !chunk_usage.is_empty() {
            self.usage.merge_from(&chunk_usage);
        }

        let event_type = val.get("type").and_then(Value::as_str).unwrap_or("");
        if event_type == "error" || val.get("error").is_some_and(|v| !v.is_null()) {
            let msg = val
                .get("error")
                .and_then(|e| {
                    e.get("message")
                        .and_then(Value::as_str)
                        .or_else(|| e.as_str())
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| val.to_string());
            self.upstream_error = Some(msg);
            return;
        }
        match event_type {
            "message_start" => {
                self.seen_valid_event = true;
                if let Some(msg) = val.get("message") {
                    if let Some(id) = msg
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        self.id = id.to_string();
                    }
                    if let Some(model) = msg
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        self.model = model.to_string();
                    }
                    if let Some(role) = msg
                        .get("role")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        self.role = role.to_string();
                    }
                    if let Some(usage) = msg.get("usage") {
                        self.merge_usage_object(usage);
                    }
                }
            }
            "content_block_start" => {
                self.seen_valid_event = true;
                let idx = val
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or_else(|| self.blocks.len());
                let Some(cb) = val.get("content_block") else {
                    return;
                };
                let cb_type = cb.get("type").and_then(Value::as_str).unwrap_or("");
                let block = match cb_type {
                    "text" => AnthropicAggBlock::Text(
                        cb.get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    ),
                    "thinking" => AnthropicAggBlock::Thinking {
                        thinking: cb
                            .get("thinking")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        signature: cb
                            .get("signature")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    },
                    "redacted_thinking" => AnthropicAggBlock::RedactedThinking {
                        data: cb
                            .get("data")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    },
                    "tool_use" => AnthropicAggBlock::ToolUse {
                        id: cb
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        name: cb
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        input_json: String::new(),
                        initial_input: cb.get("input").cloned(),
                    },
                    _ => return,
                };
                self.blocks.insert(idx, block);
            }
            "content_block_delta" => {
                let idx = val
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(0);
                let Some(delta) = val.get("delta") else {
                    return;
                };
                let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or("");
                match delta_type {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            let entry = self
                                .blocks
                                .entry(idx)
                                .or_insert_with(|| AnthropicAggBlock::Text(String::new()));
                            if let AnthropicAggBlock::Text(buf) = entry {
                                buf.push_str(text);
                            }
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta.get("thinking").and_then(Value::as_str) {
                            let entry = self.blocks.entry(idx).or_insert_with(|| {
                                AnthropicAggBlock::Thinking {
                                    thinking: String::new(),
                                    signature: String::new(),
                                }
                            });
                            if let AnthropicAggBlock::Thinking { thinking: buf, .. } = entry {
                                buf.push_str(thinking);
                            }
                        }
                    }
                    "signature_delta" => {
                        if let Some(sig) = delta.get("signature").and_then(Value::as_str) {
                            if let Some(AnthropicAggBlock::Thinking { signature, .. }) =
                                self.blocks.get_mut(&idx)
                            {
                                signature.push_str(sig);
                            }
                        }
                    }
                    "input_json_delta" => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            if let Some(AnthropicAggBlock::ToolUse { input_json, .. }) =
                                self.blocks.get_mut(&idx)
                            {
                                input_json.push_str(partial);
                            }
                        }
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(delta) = val.get("delta") {
                    if let Some(sr) = delta
                        .get("stop_reason")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        self.stop_reason = Some(sr.to_string());
                    }
                    if let Some(seq) = delta.get("stop_sequence").and_then(Value::as_str) {
                        self.stop_sequence = Some(seq.to_string());
                    }
                }
                if let Some(usage) = val.get("usage") {
                    self.merge_usage_object(usage);
                }
            }
            _ => {}
        }
    }
}

/// 统一非流式转流式拉取聚合器分发枚举（支持 OpenAI Chat 与 Anthropic Messages）。
pub enum StreamAggregator {
    OpenAi(OpenAiSseAggregator),
    Anthropic(AnthropicSseAggregator),
}

impl StreamAggregator {
    pub fn feed(&mut self, chunk: &[u8]) {
        match self {
            Self::OpenAi(agg) => agg.feed(chunk),
            Self::Anthropic(agg) => agg.feed(chunk),
        }
    }

    pub fn finish(self) -> Result<(Vec<u8>, ExtractedUsage), String> {
        match self {
            Self::OpenAi(agg) => agg.finish(),
            Self::Anthropic(agg) => agg.finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregates_openai_sse_chunks_with_reasoning_tools_and_usage() {
        let mut agg = OpenAiSseAggregator::new("deepseek-reasoner");
        agg.feed(
            b"data: {\"id\":\"chatcmpl-99\",\"created\":1700000123,\"model\":\"deepseek-reasoner\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"plan \"},\"finish_reason\":null}]}\n\n",
        );
        agg.feed(
            b"data: {\"id\":\"chatcmpl-99\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"done\",\"content\":\"Final answer\"},\"finish_reason\":null}]}\n\n",
        );
        agg.feed(
            b"data: {\"id\":\"chatcmpl-99\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":30,\"completion_tokens\":12,\"prompt_tokens_details\":{\"cached_tokens\":15}}}\n\ndata: [DONE]\n\n",
        );

        let (raw, usage) = agg.finish().unwrap();
        let val: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(val["id"], "chatcmpl-99");
        assert_eq!(val["object"], "chat.completion");
        assert_eq!(
            val["choices"][0]["message"]["reasoning_content"],
            "plan done"
        );
        assert_eq!(val["choices"][0]["message"]["content"], "Final answer");
        assert_eq!(val["choices"][0]["finish_reason"], "stop");
        assert_eq!(val["usage"]["prompt_tokens_details"]["cached_tokens"], 15);
        assert_eq!(usage.input_tokens, Some(30));
        assert_eq!(usage.output_tokens, Some(12));
        assert_eq!(usage.cached_tokens, Some(15));
    }

    #[test]
    fn aggregates_anthropic_sse_with_thinking_tools_and_cache_usage() {
        let mut agg = AnthropicSseAggregator::new("claude-sonnet-4-5");
        agg.feed(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_77\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"content\":[],\"usage\":{\"input_tokens\":120,\"cache_read_input_tokens\":600,\"cache_creation_input_tokens\":40,\"output_tokens\":1}}}\n\n",
        );
        agg.feed(
            b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        );
        agg.feed(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Step 1 \"}}\n\n",
        );
        agg.feed(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_xyz\"}}\n\n",
        );
        agg.feed(
            b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        );
        agg.feed(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me check.\"}}\n\n",
        );
        agg.feed(
            b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"get_weather\",\"input\":{}}}\n\n",
        );
        agg.feed(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"city\\\":\\\"Tokyo\\\"}\"}}\n\n",
        );
        agg.feed(
            b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":48}}\n\n",
        );

        let (raw, usage) = agg.finish().unwrap();
        let val: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(val["id"], "msg_77");
        assert_eq!(val["type"], "message");
        assert_eq!(val["stop_reason"], "tool_use");
        assert_eq!(val["content"][0]["type"], "thinking");
        assert_eq!(val["content"][0]["thinking"], "Step 1 ");
        assert_eq!(val["content"][0]["signature"], "sig_xyz");
        assert_eq!(val["content"][1]["text"], "Let me check.");
        assert_eq!(val["content"][2]["name"], "get_weather");
        assert_eq!(val["content"][2]["input"]["city"], "Tokyo");
        assert_eq!(val["usage"]["input_tokens"], 120);
        assert_eq!(val["usage"]["output_tokens"], 48);
        assert_eq!(val["usage"]["cache_read_input_tokens"], 600);
        assert_eq!(usage.output_tokens, Some(48));
        assert_eq!(usage.cached_tokens, Some(600));
    }

    #[test]
    fn aggregators_reject_empty_keepalive_streams_and_inband_sse_errors() {
        let mut empty_oai = OpenAiSseAggregator::new("gpt-4o");
        empty_oai.feed(b": keepalive\n\n");
        assert!(empty_oai.finish().is_err());

        let mut err_oai = OpenAiSseAggregator::new("gpt-4o");
        err_oai.feed(b"data: {\"error\":{\"message\":\"upstream overloaded\"}}\n\n");
        let oai_err = err_oai.finish().unwrap_err();
        assert!(oai_err.contains("upstream overloaded"));

        let mut empty_ant = AnthropicSseAggregator::new("claude-sonnet-4-5");
        empty_ant.feed(b": ping\n\n");
        assert!(empty_ant.finish().is_err());

        let mut err_ant = AnthropicSseAggregator::new("claude-sonnet-4-5");
        err_ant.feed(
            b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
        );
        let ant_err = err_ant.finish().unwrap_err();
        assert!(ant_err.contains("Overloaded"));
    }
}
