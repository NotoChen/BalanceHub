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
}

impl GatewayProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openaiChat",
            Self::OpenAiResponses => "openaiResponses",
            Self::OpenAiEmbeddings => "openaiEmbeddings",
            Self::AnthropicMessages => "anthropicMessages",
        }
    }

    pub fn upstream_path(self) -> &'static str {
        match self {
            Self::OpenAiChat => "/v1/chat/completions",
            Self::OpenAiResponses => "/v1/responses",
            Self::OpenAiEmbeddings => "/v1/embeddings",
            Self::AnthropicMessages => "/v1/messages",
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
///    自动补齐 `include_usage: true`，确保用量统计与 24h 预算护栏能够采集流式 Token。
pub fn prepare_passthrough_body(
    body: &[u8],
    protocol: GatewayProtocol,
    original_model: &str,
    target_model: &str,
    is_stream: bool,
) -> Vec<u8> {
    let need_model_rewrite = original_model != target_model && !target_model.trim().is_empty();
    let need_usage_opt = protocol == GatewayProtocol::OpenAiChat && is_stream;
    if !need_model_rewrite && !need_usage_opt {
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
    if !mutated {
        return body.to_vec();
    }
    serde_json::to_vec(&json).unwrap_or_else(|_| body.to_vec())
}

pub fn should_failover_status(status: u16) -> bool {
    status == 429 || status == 401 || status == 402 || status == 403 || status >= 500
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
        );
        let kept_val: Value = serde_json::from_slice(&kept).unwrap();
        assert_eq!(kept_val["stream_options"]["include_usage"], false);
    }
}
