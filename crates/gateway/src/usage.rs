use balancehub_core::models::Provider;
use serde_json::Value;

use crate::upstream::GatewayProtocol;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedUsage {
    /// 跨协议统一口径的总输入 Token（含缓存读取与缓存写入，确保 `cached_tokens <= input_tokens`）。
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

impl ExtractedUsage {
    pub fn merge_from(&mut self, other: &ExtractedUsage) {
        if let Some(v) = other.input_tokens {
            self.input_tokens = Some(self.input_tokens.map_or(v, |prev| prev.max(v)));
        }
        if let Some(v) = other.output_tokens {
            self.output_tokens = Some(self.output_tokens.map_or(v, |prev| prev.max(v)));
        }
        if let Some(v) = other.cached_tokens {
            self.cached_tokens = Some(self.cached_tokens.map_or(v, |prev| prev.max(v)));
        }
        if let Some(v) = other.cache_write_tokens {
            self.cache_write_tokens = Some(self.cache_write_tokens.map_or(v, |prev| prev.max(v)));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cached_tokens.is_none()
            && self.cache_write_tokens.is_none()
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
    let candidates_tokens = meta
        .get("candidatesTokenCount")
        .or_else(|| meta.get("candidates_token_count"))
        .and_then(Value::as_u64);
    // Gemini 2.5 Pro/Flash 将思考输出单独计入 `thoughtsTokenCount` 并按输出单价计费，
    // 需与 `candidatesTokenCount` 叠加以免严重低估输出 Token 与预算消费。
    let thoughts_tokens = meta
        .get("thoughtsTokenCount")
        .or_else(|| meta.get("thoughts_token_count"))
        .and_then(Value::as_u64);
    let output_tokens = if candidates_tokens.is_some() || thoughts_tokens.is_some() {
        Some(
            candidates_tokens
                .unwrap_or(0)
                .saturating_add(thoughts_tokens.unwrap_or(0)),
        )
    } else {
        None
    };
    let cached_tokens = meta
        .get("cachedContentTokenCount")
        .or_else(|| meta.get("cached_content_token_count"))
        .and_then(Value::as_u64);
    ExtractedUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
        cache_write_tokens: None,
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
        .or_else(|| usage.get("prompt_cache_hit_tokens"))
        .and_then(Value::as_u64);
    ExtractedUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
        cache_write_tokens: None,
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
        cache_write_tokens: None,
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
    // Anthropic 协议中 `input_tokens` 仅统计未命中缓存的新增输入，`cache_read_input_tokens` 与
    // `cache_creation_input_tokens` 需叠加才是完整输入总量；此处归一化为与 OpenAI/Gemini 一致的总输入口径。
    let raw_uncached = usage.get("input_tokens").and_then(Value::as_u64);
    let output_tokens = usage.get("output_tokens").and_then(Value::as_u64);
    let cached_tokens = usage.get("cache_read_input_tokens").and_then(Value::as_u64);
    let cache_write_tokens = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64);
    let input_tokens =
        if raw_uncached.is_some() || cached_tokens.is_some() || cache_write_tokens.is_some() {
            Some(
                raw_uncached
                    .unwrap_or(0)
                    .saturating_add(cached_tokens.unwrap_or(0))
                    .saturating_add(cache_write_tokens.unwrap_or(0)),
            )
        } else {
            None
        };
    ExtractedUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
        cache_write_tokens,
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

    pub fn snapshot(&self) -> ExtractedUsage {
        self.usage.clone()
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

fn default_cache_read_rate(model: &str, input_rate: f64) -> f64 {
    let lower = model.trim().to_ascii_lowercase();
    if lower.contains("claude") {
        // Anthropic Prompt Cache 读取为 0.1x 标准输入价
        input_rate * 0.10
    } else if lower.contains("gemini") {
        // Gemini 上下文缓存读取约 0.25x 标准输入价
        input_rate * 0.25
    } else {
        // OpenAI / DeepSeek / 常见兼容模型缓存读取普遍为 0.5x
        input_rate * 0.50
    }
}

/// 根据中转站已同步的真实模型价目表估算本次请求 USD 成本（区分未缓存输入、缓存读取与缓存写入）。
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
    let cache_write = usage
        .cache_write_tokens
        .unwrap_or(0)
        .min(total_input.saturating_sub(cached));
    let uncached_input = total_input
        .saturating_sub(cached)
        .saturating_sub(cache_write);
    let output = usage.output_tokens.unwrap_or(0);
    let cache_read_rate = price
        .cache_read
        .unwrap_or_else(|| default_cache_read_rate(model, input_rate));
    let cache_write_rate = price.cache_write.unwrap_or(input_rate * 1.25);

    let cost = (uncached_input as f64 * input_rate
        + cached as f64 * cache_read_rate
        + cache_write as f64 * cache_write_rate
        + output as f64 * output_rate)
        / 1_000_000.0;
    Some((cost * 1_000_000.0).round() / 1_000_000.0)
}

/// 估算本次请求因命中 Prompt Cache 节省的费用（USD）。
pub fn estimate_cache_saved_usd(
    provider: &Provider,
    model: &str,
    usage: &ExtractedUsage,
) -> Option<f64> {
    let cached = usage.cached_tokens.filter(|v| *v > 0)?;
    let price = provider.capabilities.pricing.model(model)?;
    if price.per_request.is_some_and(|v| v > 0.0) {
        return None;
    }
    let input_rate = price.input.filter(|v| v.is_finite() && *v > 0.0)?;
    let cache_read_rate = price
        .cache_read
        .unwrap_or_else(|| default_cache_read_rate(model, input_rate));
    let unit_saving = (input_rate - cache_read_rate).max(0.0);
    if unit_saving <= 0.0 {
        return None;
    }
    let saved = (cached as f64 * unit_saving) / 1_000_000.0;
    Some((saved * 1_000_000.0).round() / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use balancehub_core::models::{GatewayConfig, ProviderModelPrice};
    use serde_json::json;

    #[test]
    fn tracks_anthropic_sse_usage_across_message_start_and_delta() {
        let mut tracker = SseUsageTracker::new(GatewayProtocol::AnthropicMessages);
        tracker.feed(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1200,\"cache_read_input_tokens\":400,\"cache_creation_input_tokens\":100}}}\n\n",
        );
        tracker.feed(
            b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":350}}\n\n",
        );
        let usage = tracker.finish();
        assert_eq!(usage.input_tokens, Some(1700));
        assert_eq!(usage.cached_tokens, Some(400));
        assert_eq!(usage.cache_write_tokens, Some(100));
        assert_eq!(usage.output_tokens, Some(350));
    }

    #[test]
    fn estimates_anthropic_cache_read_write_cost_and_savings_accurately() {
        let mut provider = Provider::local_gateway_virtual(&GatewayConfig::default());
        provider.capabilities.pricing.models.insert(
            "claude-sonnet-4-5".to_string(),
            ProviderModelPrice {
                input: Some(3.0),
                output: Some(15.0),
                cache_read: Some(0.3),
                cache_write: Some(3.75),
                ..Default::default()
            },
        );
        // Anthropic 原生高缓存命中轮次：未缓存 50 + 缓存读 18,000 + 缓存写 2,000 -> 总输入 20,050
        let val = json!({
            "usage": {
                "input_tokens": 50,
                "cache_read_input_tokens": 18000,
                "cache_creation_input_tokens": 2000,
                "output_tokens": 300
            }
        });
        let usage = extract_usage_from_value(GatewayProtocol::AnthropicMessages, &val);
        assert_eq!(usage.input_tokens, Some(20050));
        assert_eq!(usage.cached_tokens, Some(18000));
        assert_eq!(usage.cache_write_tokens, Some(2000));
        // 50*3 + 18000*0.3 + 2000*3.75 + 300*15 = 150 + 5400 + 7500 + 4500 = 17550 / 1e6 = $0.01755
        let cost = estimate_cost_usd(&provider, "claude-sonnet-4-5", &usage).unwrap();
        assert!((cost - 0.01755).abs() < 1e-6, "got {cost}");
        // 节省：18000 * (3.0 - 0.3) / 1e6 = $0.0486
        let saved = estimate_cache_saved_usd(&provider, "claude-sonnet-4-5", &usage).unwrap();
        assert!((saved - 0.0486).abs() < 1e-6, "got {saved}");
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

        // DeepSeek 原生顶层 prompt_cache_hit_tokens 口径兼容
        let deepseek_val = json!({
            "usage": {
                "prompt_tokens": 1200,
                "completion_tokens": 200,
                "prompt_cache_hit_tokens": 900
            }
        });
        let ds_usage = extract_usage_from_value(GatewayProtocol::OpenAiChat, &deepseek_val);
        assert_eq!(ds_usage.cached_tokens, Some(900));

        // Gemini 2.5 thoughtsTokenCount 叠加计入总输出 Token
        let gemini_val = json!({
            "usageMetadata": {
                "promptTokenCount": 1000,
                "candidatesTokenCount": 300,
                "thoughtsTokenCount": 1200,
                "cachedContentTokenCount": 400
            }
        });
        let gem_usage = extract_usage_from_value(GatewayProtocol::GeminiGenerate, &gemini_val);
        assert_eq!(gem_usage.input_tokens, Some(1000));
        assert_eq!(gem_usage.output_tokens, Some(1500));
        assert_eq!(gem_usage.cached_tokens, Some(400));
    }
}
