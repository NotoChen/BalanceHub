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
}
