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

pub fn resolve_gemini_count_tokens_url(base_url: &str, target_model: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let root = trimmed
        .strip_suffix("/v1beta")
        .or_else(|| trimmed.strip_suffix("/v1"))
        .unwrap_or(trimmed);
    let model = target_model.trim().trim_start_matches("models/");
    format!("{root}/v1beta/models/{model}:countTokens")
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
    let api_key = api_key.trim();
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    match protocol {
        GatewayProtocol::AnthropicMessages => {
            let is_anthropic_oauth = api_key.starts_with("sk-ant-oat");
            if is_anthropic_oauth {
                if let Ok(value) = HeaderValue::from_str(&format!("Bearer {api_key}")) {
                    headers.insert(AUTHORIZATION, value);
                }
            } else if let Ok(value) = HeaderValue::from_str(api_key) {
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
            let incoming_beta = incoming
                .get("anthropic-beta")
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.trim().is_empty())
                .and_then(|beta| sanitize_anthropic_beta_header(beta, api_key));
            let final_beta = if is_anthropic_oauth {
                match incoming_beta {
                    Some(existing)
                        if existing
                            .split(',')
                            .any(|t| t.trim().eq_ignore_ascii_case("oauth-2025-04-20")) =>
                    {
                        Some(existing)
                    }
                    Some(existing) => Some(format!("oauth-2025-04-20,{existing}")),
                    None => Some("oauth-2025-04-20".to_string()),
                }
            } else {
                incoming_beta
            };
            if let Some(beta_val) = final_beta {
                if let Ok(value) = HeaderValue::from_str(&beta_val) {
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
            if matches!(
                protocol,
                GatewayProtocol::OpenAiChat | GatewayProtocol::OpenAiResponses
            ) {
                if let Some(beta) = incoming
                    .get("openai-beta")
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                {
                    if let Ok(value) = HeaderValue::from_str(beta) {
                        headers.insert(HeaderName::from_static("openai-beta"), value);
                    }
                }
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

/// 净化 Anthropic `anthropic-beta` 请求头（借鉴 Magpie `anthropic.go`）：
/// 当使用普通 API Key（非 `sk-ant-oat*` OAuth 令牌）向上游中转站转发时，
/// 自动剔除仅限 Claude OAuth 使用的 `oauth-*` beta 标记，避免中转站返回 HTTP 400 Invalid beta flag。
pub fn sanitize_anthropic_beta_header(raw: &str, api_key: &str) -> Option<String> {
    let is_oauth_token = api_key.trim().starts_with("sk-ant-oat");
    let mut kept: Vec<&str> = Vec::new();
    for flag in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let lower = flag.to_ascii_lowercase();
        if !is_oauth_token && lower.starts_with("oauth-") {
            continue;
        }
        if !kept
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(flag))
        {
            kept.push(flag);
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(","))
    }
}

/// 跨协议 OpenAI → Anthropic 注入 `cache_control` 断点后，确保上游请求头携带 `prompt-caching-2024-07-31`。
pub fn ensure_prompt_caching_beta_header(headers: &mut reqwest::header::HeaderMap) {
    let existing = headers
        .get("anthropic-beta")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if existing.split(',').any(|flag| {
        flag.trim()
            .to_ascii_lowercase()
            .starts_with("prompt-caching-")
    }) {
        return;
    }
    let next = if existing.is_empty() {
        "prompt-caching-2024-07-31".to_string()
    } else {
        format!("{existing},prompt-caching-2024-07-31")
    };
    if let Ok(val) = HeaderValue::from_str(&next) {
        headers.insert(HeaderName::from_static("anthropic-beta"), val);
    }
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
            !(block_type == "redacted_thinking" && strip_all_thinking)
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

/// 上游错误语义分类（借鉴 Magpie `fallback.go`）：区分限流、额度耗尽、单模型缺渠道、单节点能力上限、鉴权、服务端错误与不可重试的客户端错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamFailureKind {
    ClientNonRetryable,
    /// 单节点上下文窗口 / 工具数量 / 图片大小 / 不支持的参数上限（如 400 `prompt is too long`）：
    /// 立即切换下一候选站尝试，但不对原节点施加全局冷却，也不误伤该站点的常规中小请求。
    UpstreamLimitExceeded,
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
    .any(|needle| text.contains(needle))
        || (text.contains("not_found_error") && text.contains("model"))
        || (text.contains("model:") && text.contains("not found"))
        || (text.contains("models/") && text.contains("not found"))
        || (text.contains("the model") && text.contains("does not exist"));

    let looks_like_upstream_limit = [
        "context_length_exceeded",
        "maximum context length",
        "prompt is too long",
        "input is too long",
        "too many tokens",
        "too many tools",
        "image exceeds",
        "unsupported parameter",
        "上下文长度超限",
        "超出最大上下文",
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
    if looks_like_upstream_limit && matches!(status, 400 | 413 | 422) {
        return UpstreamFailureKind::UpstreamLimitExceeded;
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

/// 借鉴 Magpie Issue #3184 与国内中转站实战经验：识别非流式 HTTP 200 假成功响应：
/// 1. 0 字节空响应或纯空白；
/// 2. Cloudflare / WAF / Nginx 网关返回 200 HTML 拦截页；
/// 3. JSON 顶层仅含 `error` 且无正常模型载荷（`choices` / `content` / `output` / `candidates` / `data`）。
pub fn detect_fake_200_non_stream_body(body: &[u8]) -> Option<(UpstreamFailureKind, String)> {
    let raw = std::str::from_utf8(body).ok();
    let trimmed = raw.map(str::trim).unwrap_or("");
    if body.is_empty() || (raw.is_some() && trimmed.is_empty()) {
        return Some((
            UpstreamFailureKind::ServerError,
            "上游返回 HTTP 200 空响应".to_string(),
        ));
    }
    let head = trimmed
        .chars()
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    if head.starts_with("<!doctype html") || head.starts_with("<html") || head.starts_with("<head")
    {
        return Some((
            UpstreamFailureKind::ServerError,
            "上游返回 HTTP 200 HTML 异常/拦截页".to_string(),
        ));
    }
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
            let has_valid_payload = obj.contains_key("choices")
                || obj.contains_key("content")
                || obj.contains_key("output")
                || obj.contains_key("candidates")
                || obj.contains_key("data")
                || obj.contains_key("input_tokens");
            let has_error = obj.get("error").is_some_and(|v| !v.is_null());
            if has_error && !has_valid_payload {
                let kind = match classify_upstream_failure(500, body) {
                    UpstreamFailureKind::ClientNonRetryable => UpstreamFailureKind::ServerError,
                    other => other,
                };
                return Some((kind, "上游返回 HTTP 200 JSON 错误包".to_string()));
            }
        }
    }
    None
}

/// 从上游 429/503/529 响应头解析重试等待秒数（范围裁剪至 3..=900 秒）：
/// 1. `Retry-After`（数值秒或 RFC 2822 HTTP-date）
/// 2. `anthropic-ratelimit-requests-reset` / `anthropic-ratelimit-tokens-reset`（RFC 3339 UTC 时间戳）
/// 3. `x-ratelimit-reset-requests` / `x-ratelimit-reset-tokens`（OpenAI 时长语法如 `1m30s`、`12s`、`500ms`）
pub fn parse_retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let now_secs = (balancehub_core::util::unix_millis() / 1000) as i64;
    parse_retry_after_secs_at(headers, now_secs)
}

fn parse_retry_after_secs_at(headers: &reqwest::header::HeaderMap, now_secs: i64) -> Option<u64> {
    if let Some(raw) = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(parsed) = raw.parse::<f64>() {
            if parsed.is_finite() && parsed > 0.0 {
                return Some((parsed.ceil() as u64).clamp(3, 900));
            }
        }
        if let Some(target_secs) = parse_http_date_utc(raw) {
            let delta = target_secs - now_secs;
            if delta > 0 {
                return Some((delta as u64).clamp(3, 900));
            }
        }
    }

    for name in [
        "anthropic-ratelimit-requests-reset",
        "anthropic-ratelimit-tokens-reset",
    ] {
        if let Some(raw) = headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(target_secs) = parse_rfc3339_utc(raw) {
                let delta = target_secs - now_secs;
                if delta > 0 {
                    return Some((delta as u64).clamp(3, 900));
                }
            }
        }
    }

    for name in ["x-ratelimit-reset-requests", "x-ratelimit-reset-tokens"] {
        if let Some(raw) = headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(secs) = parse_go_duration_secs(raw) {
                if secs > 0 {
                    return Some(secs.clamp(3, 900));
                }
            }
        }
    }

    None
}

fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1970..=9999).contains(&year) {
        return None;
    }
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + (day as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn parse_hms(raw: &str) -> Option<(u32, u32, u32)> {
    let main = raw.split('.').next()?;
    let mut parts = main.split(':');
    let h = parts.next()?.parse::<u32>().ok()?;
    let m = parts.next()?.parse::<u32>().ok()?;
    let s = parts.next()?.parse::<u32>().ok()?;
    if h > 23 || m > 59 || s > 60 {
        return None;
    }
    Some((h, m, s.min(59)))
}

fn parse_rfc3339_utc(raw: &str) -> Option<i64> {
    let trimmed = raw
        .strip_suffix('Z')
        .or_else(|| raw.strip_suffix('z'))
        .or_else(|| raw.strip_suffix("+00:00"))
        .or_else(|| raw.strip_suffix("-00:00"))?;
    let (date_part, time_part) = trimmed
        .split_once('T')
        .or_else(|| trimmed.split_once('t'))?;
    let mut d = date_part.split('-');
    let year = d.next()?.parse::<i64>().ok()?;
    let month = d.next()?.parse::<u32>().ok()?;
    let day = d.next()?.parse::<u32>().ok()?;
    let (h, m, s) = parse_hms(time_part)?;
    let days = days_from_civil(year, month, day)?;
    Some(days * 86_400 + (h as i64) * 3600 + (m as i64) * 60 + (s as i64))
}

fn parse_http_date_utc(raw: &str) -> Option<i64> {
    let after_comma = raw.split_once(',').map(|(_, rest)| rest).unwrap_or(raw);
    let tokens: Vec<&str> = after_comma.split_whitespace().collect();
    if tokens.len() < 4 {
        return None;
    }
    let day = tokens[0].parse::<u32>().ok()?;
    let month = match tokens[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year = tokens[2].parse::<i64>().ok()?;
    let (h, m, s) = parse_hms(tokens[3])?;
    let days = days_from_civil(year, month, day)?;
    Some(days * 86_400 + (h as i64) * 3600 + (m as i64) * 60 + (s as i64))
}

fn parse_go_duration_secs(raw: &str) -> Option<u64> {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut total_secs = 0.0f64;
    let mut matched = false;

    while i < bytes.len() {
        let num_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let val = raw[num_start..i].parse::<f64>().ok()?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &raw[unit_start..i];
        let mult = match unit {
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            _ => return None,
        };
        total_secs += val * mult;
        matched = true;
    }

    if !matched || !total_secs.is_finite() || total_secs <= 0.0 {
        return None;
    }
    Some(total_secs.ceil() as u64)
}

/// 从上游 429/529 错误正文解析建议等待秒数（兜底代理层剥离 `Retry-After` 头时的场景，范围裁剪至 3..=900 秒）：
/// 1. JSON 数值字段：`retry_after` / `retryAfter` / `error.retry_after` / `error.retryAfter`
/// 2. Google Gemini `google.rpc.RetryInfo`：`error.details[*].retryDelay`（如 `"38s"`）
/// 3. 自然语言提示：`"Please try again in 12.5s"` / `"try again in 1m10s"` / `"try again in 20 seconds"` / `"请在 15 秒后重试"`
pub fn parse_retry_after_from_body(body: &[u8]) -> Option<u64> {
    if body.is_empty() {
        return None;
    }
    let slice = &body[..body.len().min(4096)];
    if let Ok(val) = serde_json::from_slice::<Value>(slice) {
        for candidate in [
            val.get("retry_after"),
            val.get("retryAfter"),
            val.pointer("/error/retry_after"),
            val.pointer("/error/retryAfter"),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(secs) = parse_json_retry_value(candidate) {
                return Some(secs.clamp(3, 900));
            }
        }
        if let Some(details) = val.pointer("/error/details").and_then(Value::as_array) {
            for item in details {
                if let Some(delay) = item.get("retryDelay") {
                    if let Some(secs) = parse_json_retry_value(delay) {
                        return Some(secs.clamp(3, 900));
                    }
                }
            }
        }
    }

    let text = std::str::from_utf8(slice).ok()?;
    let lower = text.to_ascii_lowercase();
    for marker in ["try again in ", "retry in ", "retry after ", "wait "] {
        if let Some(idx) = lower.find(marker) {
            let tail = lower[idx + marker.len()..].trim_start();
            if let Some(secs) = parse_leading_duration_or_seconds(tail) {
                return Some(secs.clamp(3, 900));
            }
        }
    }
    if let Some(idx) = text.find("请在") {
        let tail = text[idx + "请在".len()..].trim_start();
        if let Some(secs) = parse_leading_chinese_seconds(tail) {
            return Some(secs.clamp(3, 900));
        }
    }
    None
}

fn parse_json_retry_value(v: &Value) -> Option<u64> {
    if let Some(num) = v.as_f64() {
        if num.is_finite() && num > 0.0 {
            return Some(num.ceil() as u64);
        }
    }
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(num) = s.parse::<f64>() {
            if num.is_finite() && num > 0.0 {
                return Some(num.ceil() as u64);
            }
        }
        if let Some(secs) = parse_go_duration_secs(s) {
            return Some(secs);
        }
    }
    None
}

fn parse_leading_duration_or_seconds(tail: &str) -> Option<u64> {
    let raw_token: String = tail
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
        .collect();
    let token = raw_token.trim_end_matches('.');
    if token.is_empty() {
        return None;
    }
    if let Some(secs) = parse_go_duration_secs(token) {
        return Some(secs);
    }
    let num = token.parse::<f64>().ok()?;
    if !num.is_finite() || num <= 0.0 {
        return None;
    }
    let rest = tail[token.len()..].trim_start();
    if rest.starts_with("second") || rest.starts_with("sec") {
        return Some(num.ceil() as u64);
    }
    if rest.starts_with("minute") || rest.starts_with("min") {
        return Some((num * 60.0).ceil() as u64);
    }
    if rest.starts_with("millisecond") {
        return Some((num / 1000.0).ceil().max(1.0) as u64);
    }
    None
}

fn parse_leading_chinese_seconds(tail: &str) -> Option<u64> {
    let num_str: String = tail
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if num_str.is_empty() {
        return None;
    }
    let num = num_str.parse::<f64>().ok()?;
    if !num.is_finite() || num <= 0.0 {
        return None;
    }
    let rest = tail[num_str.len()..].trim_start();
    if rest.starts_with('秒') {
        return Some(num.ceil() as u64);
    }
    if rest.starts_with("分钟") {
        return Some((num * 60.0).ceil() as u64);
    }
    None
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
            classify_upstream_failure(
                400,
                br#"{"error":{"code":"context_length_exceeded","message":"prompt is too long: 150000 tokens"}}"#
            ),
            UpstreamFailureKind::UpstreamLimitExceeded
        );
        assert!(UpstreamFailureKind::UpstreamLimitExceeded.should_failover());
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

    #[test]
    fn parses_retry_after_http_date_anthropic_rfc3339_and_openai_duration() {
        let now = parse_rfc3339_utc("2026-12-08T02:00:00Z").unwrap();

        let mut h1 = reqwest::header::HeaderMap::new();
        h1.insert(
            reqwest::header::RETRY_AFTER,
            HeaderValue::from_static("Tue, 08 Dec 2026 02:00:45 GMT"),
        );
        assert_eq!(parse_retry_after_secs_at(&h1, now), Some(45));

        let mut h2 = reqwest::header::HeaderMap::new();
        h2.insert(
            HeaderName::from_static("anthropic-ratelimit-requests-reset"),
            HeaderValue::from_static("2026-12-08T02:01:30Z"),
        );
        assert_eq!(parse_retry_after_secs_at(&h2, now), Some(90));

        let mut h3 = reqwest::header::HeaderMap::new();
        h3.insert(
            HeaderName::from_static("x-ratelimit-reset-requests"),
            HeaderValue::from_static("1m15s"),
        );
        assert_eq!(parse_retry_after_secs_at(&h3, now), Some(75));

        let mut h4 = reqwest::header::HeaderMap::new();
        h4.insert(
            HeaderName::from_static("x-ratelimit-reset-tokens"),
            HeaderValue::from_static("400ms"),
        );
        assert_eq!(parse_retry_after_secs_at(&h4, now), Some(3));
    }

    #[test]
    fn parses_retry_after_from_openai_gemini_and_relay_bodies() {
        assert_eq!(
            parse_retry_after_from_body(br#"{"error":{"retry_after":27}}"#),
            Some(27)
        );
        assert_eq!(
            parse_retry_after_from_body(
                br#"{"error":{"code":429,"details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"38s"}]}}"#
            ),
            Some(38)
        );
        assert_eq!(
            parse_retry_after_from_body(
                br#"{"error":{"message":"Rate limit reached for gpt-4o. Please try again in 1m10s."}}"#
            ),
            Some(70)
        );
        assert_eq!(
            parse_retry_after_from_body(
                br#"{"error":{"message":"Rate limit reached. Please try again in 12.5s."}}"#
            ),
            Some(13)
        );
        assert_eq!(
            parse_retry_after_from_body(
                br#"{"error":{"message":"Too many requests, please retry in 14 seconds"}}"#
            ),
            Some(14)
        );
        assert_eq!(
            parse_retry_after_from_body(
                r#"{"error":{"message":"请求过于频繁，请在 15 秒后重试"}}"#.as_bytes()
            ),
            Some(15)
        );
        assert_eq!(
            parse_retry_after_from_body(br#"{"error":{"message":"invalid api key"}}"#),
            None
        );
    }

    #[test]
    fn sanitizes_oauth_only_anthropic_beta_for_api_keys_and_appends_prompt_caching() {
        let raw = "oauth-2025-04-20, interleaved-thinking-2025-05-14, fine-grained-tool-streaming-2025-05-14";
        assert_eq!(
            sanitize_anthropic_beta_header(raw, "sk-relay-key").as_deref(),
            Some("interleaved-thinking-2025-05-14,fine-grained-tool-streaming-2025-05-14")
        );
        assert_eq!(
            sanitize_anthropic_beta_header(raw, "sk-ant-oat01-xyz").as_deref(),
            Some("oauth-2025-04-20,interleaved-thinking-2025-05-14,fine-grained-tool-streaming-2025-05-14")
        );
        assert_eq!(
            sanitize_anthropic_beta_header("oauth-2025-04-20", "sk-relay-key"),
            None
        );

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            HeaderName::from_static("anthropic-beta"),
            HeaderValue::from_static("interleaved-thinking-2025-05-14"),
        );
        ensure_prompt_caching_beta_header(&mut headers);
        assert_eq!(
            headers.get("anthropic-beta").and_then(|v| v.to_str().ok()),
            Some("interleaved-thinking-2025-05-14,prompt-caching-2024-07-31")
        );
        ensure_prompt_caching_beta_header(&mut headers);
        assert_eq!(
            headers.get("anthropic-beta").and_then(|v| v.to_str().ok()),
            Some("interleaved-thinking-2025-05-14,prompt-caching-2024-07-31")
        );

        // Anthropic OAuth Token（含首尾空白）自动改走 Bearer 鉴权并补齐 oauth-2025-04-20 beta 标记
        let oauth_headers = build_upstream_headers(
            &axum::http::HeaderMap::new(),
            GatewayProtocol::AnthropicMessages,
            "  sk-ant-oat01-secret  ",
        );
        assert!(oauth_headers.get("x-api-key").is_none());
        assert_eq!(
            oauth_headers
                .get(AUTHORIZATION)
                .and_then(|v| v.to_str().ok()),
            Some("Bearer sk-ant-oat01-secret")
        );
        assert_eq!(
            oauth_headers
                .get("anthropic-beta")
                .and_then(|v| v.to_str().ok()),
            Some("oauth-2025-04-20")
        );

        // OpenAI Chat / Responses 保留调用方 `openai-beta` 请求头
        let mut incoming_openai = axum::http::HeaderMap::new();
        incoming_openai.insert(
            axum::http::header::HeaderName::from_static("openai-beta"),
            axum::http::HeaderValue::from_static("responses=v1"),
        );
        let openai_headers = build_upstream_headers(
            &incoming_openai,
            GatewayProtocol::OpenAiResponses,
            "sk-openai-key",
        );
        assert_eq!(
            openai_headers
                .get("openai-beta")
                .and_then(|v| v.to_str().ok()),
            Some("responses=v1")
        );
    }

    #[test]
    fn detects_fake_200_non_stream_empty_html_and_json_error_bodies() {
        assert!(matches!(
            detect_fake_200_non_stream_body(b""),
            Some((UpstreamFailureKind::ServerError, _))
        ));
        assert!(matches!(
            detect_fake_200_non_stream_body(b"   \n\t "),
            Some((UpstreamFailureKind::ServerError, _))
        ));
        assert!(matches!(
            detect_fake_200_non_stream_body(
                b"<!DOCTYPE html><html><body>Just a moment...</body></html>"
            ),
            Some((UpstreamFailureKind::ServerError, _))
        ));
        assert!(matches!(
            detect_fake_200_non_stream_body(
                r#"{"error":{"message":"当前分组无可用渠道","type":"new_api_error"}}"#.as_bytes()
            ),
            Some((UpstreamFailureKind::ModelUnavailable, _))
        ));
        assert!(matches!(
            detect_fake_200_non_stream_body(
                r#"{"error":{"message":"余额不足，请充值"}}"#.as_bytes()
            ),
            Some((UpstreamFailureKind::QuotaExhausted, _))
        ));
        // 合法模型响应绝不误判
        assert!(detect_fake_200_non_stream_body(
            br#"{"id":"chatcmpl-1","choices":[{"message":{"role":"assistant","content":"ok"}}]}"#
        )
        .is_none());
    }
}
