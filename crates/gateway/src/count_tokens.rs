//! Anthropic `/v1/messages/count_tokens` 与 Gemini `/v1beta/models/{model}:countTokens` 端点处理。
//!
//! 优先透传至原生同协议健康节点；当命中跨协议节点或上游未实现（404/405/501 等）时，
//! 无缝回退至确定性本地估算，保障 Claude Code 与 Gemini CLI 上下文计量零报错。

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::Response,
};
use balancehub_core::models::GatewayUpstreamProtocol;
use serde_json::{json, Value};

use crate::{
    catalog::{
        is_local_auth_valid, is_local_auth_valid_with_query, json_error, unauthorized_response,
    },
    router::select_candidates,
    server::GatewayAppState,
    session::{estimate_anthropic_input_tokens, estimate_gemini_input_tokens},
    upstream::{
        build_upstream_client, build_upstream_headers, prepare_passthrough_body,
        resolve_gemini_count_tokens_url, resolve_upstream_api_key, resolve_upstream_url,
        GatewayProtocol,
    },
};

pub enum GeminiEndpointAction {
    Generate { model: String, is_stream: bool },
    CountTokens { model: String },
}

pub fn parse_gemini_model_action(model_action: &str) -> Option<GeminiEndpointAction> {
    let trimmed = model_action.trim().trim_start_matches("models/");
    if let Some(model) = trimmed.strip_suffix(":streamGenerateContent") {
        let m = model.trim();
        return (!m.is_empty()).then(|| GeminiEndpointAction::Generate {
            model: m.to_string(),
            is_stream: true,
        });
    }
    if let Some(model) = trimmed.strip_suffix(":generateContent") {
        let m = model.trim();
        return (!m.is_empty()).then(|| GeminiEndpointAction::Generate {
            model: m.to_string(),
            is_stream: false,
        });
    }
    if let Some(model) = trimmed.strip_suffix(":countTokens") {
        let m = model.trim();
        return (!m.is_empty()).then(|| GeminiEndpointAction::CountTokens {
            model: m.to_string(),
        });
    }
    None
}

/// 兼容 Gemini CLI / Google GenAI SDK 的 `/v1beta/models/{model}:countTokens`。
pub async fn forward_gemini_count_tokens(
    state: GatewayAppState,
    incoming_headers: HeaderMap,
    body: Bytes,
    requested_model: String,
    forced_group_id: Option<String>,
    query_api_key: Option<String>,
) -> Response {
    let data = state
        .core
        .data
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !is_local_auth_valid_with_query(
        &incoming_headers,
        query_api_key.as_deref(),
        &data.settings.gateway.api_key,
    ) {
        return unauthorized_response();
    }

    let plan = select_candidates(
        &data,
        &requested_model,
        &state.cooldowns,
        Some(&state.concurrency),
        Some(&state.rpm),
        &state.rr_counter,
        None,
        forced_group_id.as_deref(),
    );

    for candidate in plan.candidates.iter().take(2) {
        if candidate.upstream_protocol != GatewayUpstreamProtocol::Passthrough {
            continue;
        }
        let provider = &candidate.provider;
        let Some(api_key) =
            resolve_upstream_api_key(provider, candidate.api_key_local_id.as_deref())
        else {
            continue;
        };
        let Ok(client) = build_upstream_client(&data.settings, provider) else {
            continue;
        };
        let url =
            resolve_gemini_count_tokens_url(&provider.identity.base_url, &candidate.target_model);
        let upstream_headers =
            build_upstream_headers(&incoming_headers, GatewayProtocol::GeminiGenerate, &api_key);
        if let Ok(resp) = client
            .post(&url)
            .headers(upstream_headers)
            .body(body.clone())
            .send()
            .await
        {
            let status_u16 = resp.status().as_u16();
            if (200..300).contains(&status_u16) {
                if let Ok(raw) = resp.bytes().await {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", HeaderValue::from_static("application/json"))
                        .header(
                            "x-balancehub-count-tokens-source",
                            HeaderValue::from_static("upstream"),
                        )
                        .body(Body::from(raw))
                        .unwrap_or_else(|_| {
                            json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建响应失败")
                        });
                }
            }
        }
    }

    let estimated = serde_json::from_slice::<Value>(&body)
        .ok()
        .as_ref()
        .map(estimate_gemini_input_tokens)
        .unwrap_or(1);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", HeaderValue::from_static("application/json"))
        .header(
            "x-balancehub-count-tokens-source",
            HeaderValue::from_static("local-estimate"),
        )
        .body(Body::from(json!({ "totalTokens": estimated }).to_string()))
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建响应失败"))
}

/// 兼容 Claude Code 的 `/v1/messages/count_tokens`。
pub async fn forward_anthropic_count_tokens(
    state: GatewayAppState,
    incoming_headers: HeaderMap,
    body: Bytes,
    forced_group_id: Option<String>,
) -> Response {
    let data = state
        .core
        .data
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !is_local_auth_valid(&incoming_headers, &data.settings.gateway.api_key) {
        return unauthorized_response();
    }

    let parsed_body = serde_json::from_slice::<Value>(&body).ok();
    let requested_model = parsed_body
        .as_ref()
        .and_then(|v| v.get("model"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let plan = select_candidates(
        &data,
        &requested_model,
        &state.cooldowns,
        Some(&state.concurrency),
        Some(&state.rpm),
        &state.rr_counter,
        None,
        forced_group_id.as_deref(),
    );

    for candidate in plan.candidates.iter().take(2) {
        if candidate.upstream_protocol != GatewayUpstreamProtocol::Passthrough {
            continue;
        }
        let provider = &candidate.provider;
        let Some(api_key) =
            resolve_upstream_api_key(provider, candidate.api_key_local_id.as_deref())
        else {
            continue;
        };
        let Ok(client) = build_upstream_client(&data.settings, provider) else {
            continue;
        };
        let messages_url = resolve_upstream_url(
            &provider.identity.base_url,
            GatewayProtocol::AnthropicMessages,
        );
        let url = format!("{messages_url}/count_tokens");
        let upstream_headers = build_upstream_headers(
            &incoming_headers,
            GatewayProtocol::AnthropicMessages,
            &api_key,
        );
        let payload = prepare_passthrough_body(
            &body,
            GatewayProtocol::AnthropicMessages,
            &requested_model,
            &candidate.target_model,
            false,
            false,
        );

        if let Ok(resp) = client
            .post(&url)
            .headers(upstream_headers)
            .body(payload)
            .send()
            .await
        {
            let status_u16 = resp.status().as_u16();
            if (200..300).contains(&status_u16) {
                if let Ok(raw) = resp.bytes().await {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", HeaderValue::from_static("application/json"))
                        .header(
                            "x-balancehub-count-tokens-source",
                            HeaderValue::from_static("upstream"),
                        )
                        .body(Body::from(raw))
                        .unwrap_or_else(|_| {
                            json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建响应失败")
                        });
                }
            }
        }
    }

    let estimated = parsed_body
        .as_ref()
        .map(estimate_anthropic_input_tokens)
        .unwrap_or(1);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", HeaderValue::from_static("application/json"))
        .header(
            "x-balancehub-count-tokens-source",
            HeaderValue::from_static("local-estimate"),
        )
        .body(Body::from(json!({ "input_tokens": estimated }).to_string()))
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建响应失败"))
}
