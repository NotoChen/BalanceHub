use axum::http::HeaderMap;
use balancehub_core::{
    models::{AppSettings, Provider},
    network::{build_gateway_client_with_proxy, resolve_proxy},
};
use reqwest::header::{HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayProtocol {
    OpenAiChat,
    OpenAiResponses,
    OpenAiEmbeddings,
    AnthropicMessages,
    GeminiGenerate,
}

impl GatewayProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openaiChat",
            Self::OpenAiResponses => "openaiResponses",
            Self::OpenAiEmbeddings => "openaiEmbeddings",
            Self::AnthropicMessages => "anthropicMessages",
            Self::GeminiGenerate => "geminiGenerate",
        }
    }

    pub fn upstream_path(self) -> &'static str {
        match self {
            Self::OpenAiChat => "/v1/chat/completions",
            Self::OpenAiResponses => "/v1/responses",
            Self::OpenAiEmbeddings => "/v1/embeddings",
            Self::AnthropicMessages => "/v1/messages",
            Self::GeminiGenerate => "/v1beta/models",
        }
    }
}

/// 解析中转站的实际调用凭据（优先成员指定的本地 Key，其次默认 API Key，再次 OAuth Access Token）。
pub fn resolve_upstream_api_key(
    provider: &Provider,
    api_key_local_id: Option<&str>,
) -> Option<String> {
    if let Some(local_id) = api_key_local_id {
        if let Some(option) =
            provider.auth.api_key_options.iter().find(|opt| {
                opt.local_id == local_id && opt.key_available && !opt.key.trim().is_empty()
            })
        {
            return Some(option.key.trim().to_string());
        }
    }
    let primary = provider.auth.api_key.trim();
    if !primary.is_empty() {
        return Some(primary.to_string());
    }
    if let Some(option) = provider
        .auth
        .api_key_options
        .iter()
        .find(|opt| opt.key_available && !opt.key.trim().is_empty())
    {
        return Some(option.key.trim().to_string());
    }
    if provider.auth.oauth.is_some() {
        let token = provider.auth.access_token.trim();
        if !token.is_empty() {
            return Some(token.to_string());
        }
    }
    None
}

/// 拼接规范的上游推理端点 URL，兼容中转站地址已带 `/v1` 或不带 `/v1` 的常见写法。
pub fn resolve_upstream_url(base_url: &str, protocol: GatewayProtocol) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let path = protocol.upstream_path();
    if let Some(without_v1) = trimmed.strip_suffix("/v1") {
        format!("{without_v1}{path}")
    } else {
        format!("{trimmed}{path}")
    }
}

/// 拼接 Gemini 原生推理端点 URL（`/v1beta/models/{model}:generateContent` 或 `:streamGenerateContent?alt=sse`）。
pub fn resolve_gemini_upstream_url(base_url: &str, target_model: &str, is_stream: bool) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let root = trimmed
        .strip_suffix("/v1beta")
        .or_else(|| trimmed.strip_suffix("/v1"))
        .unwrap_or(trimmed);
    let model = target_model.trim().trim_start_matches("models/");
    if is_stream {
        format!("{root}/v1beta/models/{model}:streamGenerateContent?alt=sse")
    } else {
        format!("{root}/v1beta/models/{model}:generateContent")
    }
}

pub fn build_upstream_client(
    settings: &AppSettings,
    provider: &Provider,
) -> Result<reqwest::Client, String> {
    let proxy = resolve_proxy(settings, provider);
    build_gateway_client_with_proxy(
        proxy,
        settings.gateway.failover.connect_timeout_secs,
        settings.gateway.failover.read_timeout_secs,
    )
}

pub fn build_upstream_headers(
    incoming: &HeaderMap,
    protocol: GatewayProtocol,
    api_key: &str,
) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    match protocol {
        GatewayProtocol::AnthropicMessages => {
            if let Ok(value) = HeaderValue::from_str(api_key) {
                headers.insert(HeaderName::from_static("x-api-key"), value);
            }
            // 保留调用方指定的 anthropic-version / anthropic-beta，缺失版本时给安全默认值。
            let version = incoming
                .get("anthropic-version")
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.trim().is_empty())
                .unwrap_or("2023-06-01");
            if let Ok(value) = HeaderValue::from_str(version) {
                headers.insert(HeaderName::from_static("anthropic-version"), value);
            }
            if let Some(beta) = incoming
                .get("anthropic-beta")
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.trim().is_empty())
            {
                if let Ok(value) = HeaderValue::from_str(beta) {
                    headers.insert(HeaderName::from_static("anthropic-beta"), value);
                }
            }
        }
        GatewayProtocol::OpenAiChat
        | GatewayProtocol::OpenAiResponses
        | GatewayProtocol::OpenAiEmbeddings => {
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {api_key}")) {
                headers.insert(AUTHORIZATION, value);
            }
        }
        GatewayProtocol::GeminiGenerate => {
            if let Ok(value) = HeaderValue::from_str(api_key) {
                headers.insert(HeaderName::from_static("x-goog-api-key"), value);
            }
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {api_key}")) {
                headers.insert(AUTHORIZATION, value);
            }
        }
    }

    if let Some(accept) = incoming
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.trim().is_empty())
    {
        if let Ok(value) = HeaderValue::from_str(accept) {
            headers.insert(reqwest::header::ACCEPT, value);
        }
    }
    headers
}

/// 为同协议透传请求准备最终请求体：
/// 1. 当路由别名或成员覆写了模型名时，无损替换 `model` 字段；
/// 2. 当为流式 OpenAI Chat 请求且调用方未显式关闭 `stream_options.include_usage` 时，
///    自动补齐 `include_usage: true`，确保用量统计与 24h 预算护栏能够采集流式 Token；
/// 3. 当为 Anthropic Messages 请求时，自动清理空 `thinking` 块；若处于故障转移（`is_failover`），
///    进一步剥离跨节点带签名的 `thinking`/`redacted_thinking` 块，避免备份节点因签名不匹配返回 400（借鉴 Magpie）。
pub fn prepare_passthrough_body(
    body: &[u8],
    protocol: GatewayProtocol,
    original_model: &str,
    target_model: &str,
    is_stream: bool,
    is_failover: bool,
) -> Vec<u8> {
    let need_model_rewrite = original_model != target_model && !target_model.trim().is_empty();
    let need_usage_opt = protocol == GatewayProtocol::OpenAiChat && is_stream;
    let need_anthropic_sanitize = protocol == GatewayProtocol::AnthropicMessages;
    if !need_model_rewrite && !need_usage_opt && !need_anthropic_sanitize {
        return body.to_vec();
    }
    let Ok(mut json) = serde_json::from_slice::<Value>(body) else {
        return body.to_vec();
    };
    let Some(map) = json.as_object_mut() else {
        return body.to_vec();
    };
    let mut mutated = false;
    if need_model_rewrite {
        map.insert("model".to_string(), Value::String(target_model.to_string()));
        mutated = true;
    }
    if need_usage_opt {
        match map.get_mut("stream_options") {
            Some(Value::Object(opts)) if !opts.contains_key("include_usage") => {
                opts.insert("include_usage".to_string(), Value::Bool(true));
                mutated = true;
            }
            None => {
                let mut opts = serde_json::Map::new();
                opts.insert("include_usage".to_string(), Value::Bool(true));
                map.insert("stream_options".to_string(), Value::Object(opts));
                mutated = true;
            }
            _ => {}
        }
    }
    if need_anthropic_sanitize && sanitize_anthropic_thinking_blocks(map, is_failover) {
        mutated = true;
    }
    if !mutated {
        return body.to_vec();
    }
    serde_json::to_vec(&json).unwrap_or_else(|_| body.to_vec())
}

/// 清理 Anthropic `messages` 中的空 `thinking` 块；在跨节点故障转移时剥离外部 `thinking`/`redacted_thinking` 块防止签名 400。
fn sanitize_anthropic_thinking_blocks(
    root: &mut serde_json::Map<String, Value>,
    strip_all_thinking: bool,
) -> bool {
    let Some(Value::Array(messages)) = root.get_mut("messages") else {
        return false;
    };
    let mut changed = false;
    for msg in messages.iter_mut() {
        let Some(content_val) = msg.get_mut("content") else {
            continue;
        };
        let Value::Array(blocks) = content_val else {
            continue;
        };
        let before = blocks.len();
        blocks.retain(|block| {
            let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
            if block_type == "thinking" {
                if strip_all_thinking {
                    return false;
                }
                let text = block.get("thinking").and_then(Value::as_str).unwrap_or("");
                return !text.trim().is_empty();
            }
            if block_type == "redacted_thinking" && strip_all_thinking {
                return false;
            }
            true
        });
        if blocks.len() != before {
            changed = true;
            if blocks.is_empty() {
                blocks.push(serde_json::json!({ "type": "text", "text": "..." }));
            }
        }
    }
    changed
}

/// 上游错误语义分类（借鉴 Magpie `fallback.go`）：区分限流、额度耗尽、单模型缺渠道、鉴权、服务端错误与不可重试的客户端错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamFailureKind {
    ClientNonRetryable,
    RateLimited,
    QuotaExhausted,
    ModelUnavailable,
    AuthError,
    ServerError,
}

impl UpstreamFailureKind {
    pub fn should_failover(self) -> bool {
        !matches!(self, Self::ClientNonRetryable)
    }
}

/// 基于 HTTP 状态码与上游错误正文综合判定故障语义，避免把 `"out of extra usage"`、`"余额不足"`、
/// `"无可用渠道"` 等中转站非标准 400/404 误判为不可切换的客户端参数错误。
pub fn classify_upstream_failure(status: u16, body: &[u8]) -> UpstreamFailureKind {
    let text = String::from_utf8_lossy(&body[..body.len().min(2048)]).to_ascii_lowercase();

    let looks_like_quota = [
        "insufficient_quota",
        "quota exceeded",
        "exceeded your current quota",
        "out of extra usage",
        "credit balance is too low",
        "insufficient balance",
        "insufficient_user_quota",
        "余额不足",
        "额度不足",
        "额度已用尽",
        "配额不足",
        "billing hard limit",
    ]
    .iter()
    .any(|needle| text.contains(needle));

    let looks_like_rate = [
        "rate_limit",
        "rate limit",
        "too many requests",
        "overloaded_error",
        "server is overloaded",
        "requests per minute",
        "tokens per minute",
        "请求过于频繁",
        "并发上限",
        "负载过高",
    ]
    .iter()
    .any(|needle| text.contains(needle));

    let looks_like_model_missing = [
        "model_not_found",
        "model not found",
        "no available channel",
        "does not exist or you do not have access",
        "无可用渠道",
        "不支持该模型",
        "当前分组负载已饱和",
    ]
    .iter()
    .any(|needle| text.contains(needle));

    if status == 402 || looks_like_quota {
        return UpstreamFailureKind::QuotaExhausted;
    }
    if status == 429 || status == 529 || looks_like_rate {
        return UpstreamFailureKind::RateLimited;
    }
    if looks_like_model_missing && matches!(status, 400 | 403 | 404 | 500 | 502 | 503) {
        return UpstreamFailureKind::ModelUnavailable;
    }
    if status == 401 || status == 403 {
        return UpstreamFailureKind::AuthError;
    }
    if status == 408 || status >= 500 {
        return UpstreamFailureKind::ServerError;
    }
    UpstreamFailureKind::ClientNonRetryable
}

/// 识别部分中转站返回 HTTP 200 SSE 却在首包吐出错误 JSON / `event: error` 的假成功流。
pub fn detect_fake_200_stream_error(first_chunk: &[u8]) -> Option<(UpstreamFailureKind, String)> {
    let raw = std::str::from_utf8(&first_chunk[..first_chunk.len().min(2048)]).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("\"choices\"")
        || trimmed.contains("\"content_block_")
        || trimmed.contains("\"message_start\"")
        || trimmed.contains("\"response.created\"")
    {
        return None;
    }
    let looks_like_error_frame = trimmed.starts_with("{\"error\"")
        || trimmed.starts_with("data: {\"error\"")
        || trimmed.starts_with("event: error");
    if !looks_like_error_frame {
        return None;
    }
    let kind = match classify_upstream_failure(500, trimmed.as_bytes()) {
        UpstreamFailureKind::ClientNonRetryable => UpstreamFailureKind::ServerError,
        other => other,
    };
    Some((kind, "上游 200 流首包返回错误事件".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_url_avoids_duplicate_v1_segment() {
        assert_eq!(
            resolve_upstream_url("https://relay.example.com/v1", GatewayProtocol::OpenAiChat),
            "https://relay.example.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_upstream_url(
                "https://relay.example.com/",
                GatewayProtocol::AnthropicMessages
            ),
            "https://relay.example.com/v1/messages"
        );
        assert_eq!(
            resolve_upstream_url(
                "https://relay.example.com/v1/",
                GatewayProtocol::OpenAiResponses
            ),
            "https://relay.example.com/v1/responses"
        );
    }

    #[test]
    fn passthrough_body_injects_stream_usage_and_rewrites_model_safely() {
        let raw = br#"{"model":"alias-gpt","stream":true,"messages":[]}"#;
        let out = prepare_passthrough_body(
            raw,
            GatewayProtocol::OpenAiChat,
            "alias-gpt",
            "gpt-4o",
            true,
            false,
        );
        let parsed: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(parsed["model"], "gpt-4o");
        assert_eq!(parsed["stream_options"]["include_usage"], true);

        let explicit_false =
            br#"{"model":"gpt-4o","stream":true,"stream_options":{"include_usage":false}}"#;
        let kept = prepare_passthrough_body(
            explicit_false,
            GatewayProtocol::OpenAiChat,
            "gpt-4o",
            "gpt-4o",
            true,
            false,
        );
        let kept_val: Value = serde_json::from_slice(&kept).unwrap();
        assert_eq!(kept_val["stream_options"]["include_usage"], false);
    }

    #[test]
    fn classifies_quota_400_model_missing_and_sanitizes_thinking_on_failover() {
        assert_eq!(
            classify_upstream_failure(400, br#"{"error":{"message":"You're out of extra usage"}}"#),
            UpstreamFailureKind::QuotaExhausted
        );
        assert_eq!(
            classify_upstream_failure(
                404,
                r#"{"error":{"message":"当前模型无可用渠道"}}"#.as_bytes()
            ),
            UpstreamFailureKind::ModelUnavailable
        );
        assert_eq!(
            classify_upstream_failure(400, br#"{"error":{"message":"invalid json syntax"}}"#),
            UpstreamFailureKind::ClientNonRetryable
        );

        let anth = br#"{"model":"claude-sonnet-4-5","messages":[{"role":"assistant","content":[{"type":"thinking","thinking":"","signature":"s0"},{"type":"thinking","thinking":"deep","signature":"s1"},{"type":"text","text":"answer"}]}]}"#;
        let normal = prepare_passthrough_body(
            anth,
            GatewayProtocol::AnthropicMessages,
            "claude-sonnet-4-5",
            "claude-sonnet-4-5",
            false,
            false,
        );
        let normal_val: Value = serde_json::from_slice(&normal).unwrap();
        assert_eq!(
            normal_val["messages"][0]["content"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let failover = prepare_passthrough_body(
            anth,
            GatewayProtocol::AnthropicMessages,
            "claude-sonnet-4-5",
            "claude-sonnet-4-5",
            false,
            true,
        );
        let failover_val: Value = serde_json::from_slice(&failover).unwrap();
        let blocks = failover_val["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
    }
}
