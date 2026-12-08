use balancehub_core::models::Provider;
use serde_json::Value;

use crate::upstream::GatewayProtocol;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
}

impl ExtractedUsage {
    pub fn merge_from(&mut self, other: &ExtractedUsage) {
        if let Some(v) = other.input_tokens {
            self.input_tokens = Some(v);
        }
        if let Some(v) = other.output_tokens {
            self.output_tokens = Some(v);
        }
        if let Some(v) = other.cached_tokens {
            self.cached_tokens = Some(v);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none() && self.output_tokens.is_none() && self.cached_tokens.is_none()
    }
}

/// 从非流式 JSON 响应体或单条 SSE JSON 事件中提取 Token 用量。
pub fn extract_usage_from_value(protocol: GatewayProtocol, value: &Value) -> ExtractedUsage {
    match protocol {
        GatewayProtocol::OpenAiChat | GatewayProtocol::OpenAiEmbeddings => {
            extract_openai_chat_usage(value)
        }
        GatewayProtocol::OpenAiResponses => extract_openai_responses_usage(value),
        GatewayProtocol::AnthropicMessages => extract_anthropic_usage(value),
        GatewayProtocol::GeminiGenerate => extract_gemini_usage(value),
    }
}

fn extract_gemini_usage(value: &Value) -> ExtractedUsage {
    let Some(meta) = value
        .get("usageMetadata")
        .or_else(|| value.get("usage_metadata"))
        .and_then(Value::as_object)
    else {
        return ExtractedUsage::default();
    };
    let input_tokens = meta
        .get("promptTokenCount")
        .or_else(|| meta.get("prompt_token_count"))
        .and_then(Value::as_u64);
    let output_tokens = meta
        .get("candidatesTokenCount")
        .or_else(|| meta.get("candidates_token_count"))
        .and_then(Value::as_u64);
    let cached_tokens = meta
        .get("cachedContentTokenCount")
        .or_else(|| meta.get("cached_content_token_count"))
        .and_then(Value::as_u64);
    ExtractedUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
    }
}

fn extract_openai_chat_usage(value: &Value) -> ExtractedUsage {
    let Some(usage) = value.get("usage").and_then(Value::as_object) else {
        return ExtractedUsage::default();
    };
    let input_tokens = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64);
    let output_tokens = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64);
    let cached_tokens = usage
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64);
    ExtractedUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
    }
}

fn extract_openai_responses_usage(value: &Value) -> ExtractedUsage {
    let usage = value
        .get("usage")
        .or_else(|| value.get("response").and_then(|r| r.get("usage")))
        .and_then(Value::as_object);
    let Some(usage) = usage else {
        return ExtractedUsage::default();
    };
    let input_tokens = usage
        .get("input_tokens")
        .or_else(|| usage.get("prompt_tokens"))
        .and_then(Value::as_u64);
    let output_tokens = usage
        .get("output_tokens")
        .or_else(|| usage.get("completion_tokens"))
        .and_then(Value::as_u64);
    let cached_tokens = usage
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64);
    ExtractedUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
    }
}

fn extract_anthropic_usage(value: &Value) -> ExtractedUsage {
    let usage = value
        .get("usage")
        .or_else(|| value.get("message").and_then(|m| m.get("usage")))
        .and_then(Value::as_object);
    let Some(usage) = usage else {
        return ExtractedUsage::default();
    };
    let input_tokens = usage.get("input_tokens").and_then(Value::as_u64);
    let output_tokens = usage.get("output_tokens").and_then(Value::as_u64);
    let cached_tokens = usage.get("cache_read_input_tokens").and_then(Value::as_u64);
    ExtractedUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
    }
}

/// 增量扫描 SSE 字节流中的 `data: {...}` 行，在不缓存整包正文的前提下提取最终 Token 用量。
pub struct SseUsageTracker {
    protocol: GatewayProtocol,
    pending: String,
    usage: ExtractedUsage,
}

impl SseUsageTracker {
    pub fn new(protocol: GatewayProtocol) -> Self {
        Self {
            protocol,
            pending: String::new(),
            usage: ExtractedUsage::default(),
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        self.pending.push_str(&String::from_utf8_lossy(chunk));
        while let Some(newline_idx) = self.pending.find('\n') {
            let line = self.pending[..newline_idx].trim().to_string();
            self.pending.drain(..=newline_idx);
            self.process_line(&line);
        }
        // 防御异常超长单行占用内存
        if self.pending.len() > 256 * 1024 {
            self.pending.clear();
        }
    }

    pub fn finish(&mut self) -> ExtractedUsage {
        let remaining = self.pending.trim().to_string();
        self.pending.clear();
        if !remaining.is_empty() {
            self.process_line(&remaining);
        }
        self.usage.clone()
    }

    fn process_line(&mut self, line: &str) {
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let trimmed = data.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return;
        }
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            let extracted = extract_usage_from_value(self.protocol, &value);
            self.usage.merge_from(&extracted);
        }
    }
}

/// 根据中转站已同步的真实模型价目表估算本次请求 USD 成本。
pub fn estimate_cost_usd(provider: &Provider, model: &str, usage: &ExtractedUsage) -> Option<f64> {
    let price = provider.capabilities.pricing.model(model)?;
    if let Some(per_request) = price.per_request {
        if per_request > 0.0 {
            return Some(per_request);
        }
    }
    if usage.is_empty() {
        return None;
    }
    let input_rate = price.input.unwrap_or(0.0);
    let output_rate = price.output.unwrap_or(0.0);
    if input_rate <= 0.0 && output_rate <= 0.0 {
        return None;
    }
    let total_input = usage.input_tokens.unwrap_or(0);
    let cached = usage.cached_tokens.unwrap_or(0).min(total_input);
    let uncached_input = total_input.saturating_sub(cached);
    let output = usage.output_tokens.unwrap_or(0);
    let cache_rate = price.cache_read.unwrap_or(input_rate);

    let cost = (uncached_input as f64 * input_rate
        + cached as f64 * cache_rate
        + output as f64 * output_rate)
        / 1_000_000.0;
    Some((cost * 1_000_000.0).round() / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tracks_anthropic_sse_usage_across_message_start_and_delta() {
        let mut tracker = SseUsageTracker::new(GatewayProtocol::AnthropicMessages);
        tracker.feed(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1200,\"cache_read_input_tokens\":400}}}\n\n",
        );
        tracker.feed(
            b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":350}}\n\n",
        );
        let usage = tracker.finish();
        assert_eq!(usage.input_tokens, Some(1200));
        assert_eq!(usage.cached_tokens, Some(400));
        assert_eq!(usage.output_tokens, Some(350));
    }

    #[test]
    fn extracts_openai_chat_usage_with_cached_tokens() {
        let val = json!({
            "usage": {
                "prompt_tokens": 2000,
                "completion_tokens": 500,
                "prompt_tokens_details": { "cached_tokens": 800 }
            }
        });
        let usage = extract_usage_from_value(GatewayProtocol::OpenAiChat, &val);
        assert_eq!(usage.input_tokens, Some(2000));
        assert_eq!(usage.output_tokens, Some(500));
        assert_eq!(usage.cached_tokens, Some(800));
    }
}
