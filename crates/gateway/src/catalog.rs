//! 网关基础 HTTP 中间件、本地鉴权、健康检查与 OpenAI / Gemini 模型目录端点。

use axum::{
    body::Body,
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

use crate::{
    router::{matches_model_pattern, resolve_model_alias},
    server::GatewayAppState,
    upstream::GatewayProtocol,
};

const CORS_ALLOW_METHODS: &str = "GET, POST, OPTIONS";
const CORS_ALLOW_HEADERS: &str = "authorization, x-api-key, x-goog-api-key, content-type, anthropic-version, anthropic-beta, x-session-id, x-balancehub-no-offload, openai-beta, x-stainless-os, x-stainless-lang, x-stainless-runtime, x-stainless-runtime-version, x-stainless-package-version, x-stainless-arch, x-stainless-retry-count, x-stainless-timeout";
const CORS_EXPOSE_HEADERS: &str = "x-balancehub-request-id, x-balancehub-provider, x-balancehub-provider-id, x-balancehub-group, x-balancehub-translated, x-balancehub-sticky, x-balancehub-fallback-chat, x-balancehub-stream-aggregated, x-balancehub-masked, x-balancehub-failovers, x-balancehub-budget-warning, x-balancehub-group-budget-warning, x-balancehub-intent-offloaded, x-balancehub-offloaded-model, x-balancehub-count-tokens-source";

pub async fn cors_middleware(req: Request, next: Next) -> Response {
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.trim().is_empty())
        .and_then(|v| HeaderValue::from_str(v).ok())
        .unwrap_or_else(|| HeaderValue::from_static("*"));

    let mut resp = if req.method() == Method::OPTIONS {
        Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::NO_CONTENT.into_response())
    } else {
        next.run(req).await
    };

    let headers = resp.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static(CORS_ALLOW_METHODS),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(CORS_ALLOW_HEADERS),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static(CORS_EXPOSE_HEADERS),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("86400"),
    );
    resp
}

pub async fn health(State(state): State<GatewayAppState>) -> impl IntoResponse {
    let counts = state.telemetry.counters();
    let today_cost_usd = state.telemetry.rolling_24h_cost_usd();
    let budget_exceeded = {
        let data = state.core.data.read().unwrap_or_else(|e| e.into_inner());
        data.settings
            .gateway
            .failover
            .daily_budget_usd
            .filter(|limit| limit.is_finite() && *limit > 0.0)
            .is_some_and(|limit| today_cost_usd >= limit)
    };
    Json(json!({
        "ok": true,
        "service": "balancehub-gateway",
        "version": env!("CARGO_PKG_VERSION"),
        "totalRequests": counts.total,
        "successRequests": counts.success,
        "failedRequests": counts.failed,
        "inFlightRequests": state.concurrency.total_in_flight(),
        "activeCooldowns": state.cooldowns.snapshot(&HashMap::new()).len(),
        "activeStickySessions": state.sticky_sessions.active_count(),
        "todayCostUsd": (today_cost_usd * 1_000_000.0).round() / 1_000_000.0,
        "budgetExceeded": budget_exceeded,
    }))
}

pub fn is_local_auth_valid(headers: &HeaderMap, expected_key: &str) -> bool {
    is_local_auth_valid_with_query(headers, None, expected_key)
}

pub fn is_local_auth_valid_with_query(
    headers: &HeaderMap,
    query_key: Option<&str>,
    expected_key: &str,
) -> bool {
    let expected = expected_key.trim();
    if expected.is_empty() {
        return true;
    }
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
        })
        .map(str::trim);
    let x_api_key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    let x_goog_api_key = headers
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    let q_key = query_key.map(str::trim).filter(|v| !v.is_empty());

    bearer == Some(expected)
        || x_api_key == Some(expected)
        || x_goog_api_key == Some(expected)
        || q_key == Some(expected)
}

pub fn unauthorized_response() -> Response {
    json_error(
        StatusCode::UNAUTHORIZED,
        "BalanceHub 本地网关鉴权失败：请检查本地访问密钥",
    )
}

pub fn json_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "message": message,
                "type": "balancehub_gateway_error",
            }
        })),
    )
        .into_response()
}

/// 按调用方协议格式返回网关自生成的错误响应（401 鉴权 / 429 预算熔断 / 503 无节点 / 502 全链路失败），
/// 确保 Claude Code（Anthropic SDK）、Gemini CLI（Google GenAI SDK）与 OpenAI SDK 均能原生解析并展示错误。
pub fn protocol_json_error(
    protocol: GatewayProtocol,
    status: StatusCode,
    message: &str,
) -> Response {
    let code = status.as_u16();
    let payload = match protocol {
        GatewayProtocol::AnthropicMessages => {
            let err_type = match code {
                400 => "invalid_request_error",
                401 => "authentication_error",
                403 => "permission_error",
                404 => "not_found_error",
                429 => "rate_limit_error",
                503 | 529 => "overloaded_error",
                _ => "api_error",
            };
            json!({
                "type": "error",
                "error": {
                    "type": err_type,
                    "message": message,
                }
            })
        }
        GatewayProtocol::GeminiGenerate => {
            let grpc_status = match code {
                400 => "INVALID_ARGUMENT",
                401 => "UNAUTHENTICATED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RESOURCE_EXHAUSTED",
                503 | 529 => "UNAVAILABLE",
                _ => "INTERNAL",
            };
            json!({
                "error": {
                    "code": code,
                    "message": message,
                    "status": grpc_status,
                }
            })
        }
        GatewayProtocol::OpenAiChat
        | GatewayProtocol::OpenAiResponses
        | GatewayProtocol::OpenAiEmbeddings => {
            let err_type = match code {
                400 => "invalid_request_error",
                401 => "authentication_error",
                403 => "permission_error",
                404 => "not_found_error",
                429 => "rate_limit_error",
                _ => "server_error",
            };
            json!({
                "error": {
                    "message": message,
                    "type": err_type,
                    "code": err_type,
                }
            })
        }
    };
    (status, Json(payload)).into_response()
}

fn collect_available_models(
    data: &balancehub_core::models::AppData,
    forced_group_id: Option<&str>,
) -> BTreeSet<String> {
    let mut models = BTreeSet::new();
    for alias in &data.settings.gateway.model_aliases {
        if !alias.from.trim().is_empty() {
            models.insert(alias.from.trim().to_string());
        }
    }
    // 暴露已启用路由组的 Magpie 虚拟路由模型 `group/<id>` 及成员覆写模型，
    // 方便 Cursor / OpenCode / Cherry Studio 等客户端直接从 `/v1/models` 下拉选用路由组。
    for group in &data.settings.gateway.routing_groups {
        if !group.enabled || group.members.is_empty() {
            continue;
        }
        if let Some(target_gid) = forced_group_id.map(str::trim).filter(|s| !s.is_empty()) {
            if group.id != target_gid {
                continue;
            }
        } else if !group.id.trim().is_empty() {
            models.insert(format!("group/{}", group.id.trim()));
        }
        for member in &group.members {
            if member.enabled {
                if let Some(ov) = member
                    .model_override
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    models.insert(ov.to_string());
                }
            }
        }
    }

    let scoped_provider_ids: Option<BTreeSet<&str>> = forced_group_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|group_id| {
            data.settings
                .gateway
                .routing_groups
                .iter()
                .find(|g| g.id == group_id)
                .map(|g| {
                    g.members
                        .iter()
                        .filter(|m| m.enabled)
                        .map(|m| m.provider_id.as_str())
                        .collect()
                })
        });

    for provider in &data.providers {
        if !provider.runtime.enabled {
            continue;
        }
        if let Some(ref allowed) = scoped_provider_ids {
            if !allowed.contains(provider.identity.id.as_str()) {
                continue;
            }
        }
        for model in &provider.capabilities.available_models {
            let trimmed = model.trim();
            if !trimmed.is_empty() {
                models.insert(trimmed.to_string());
            }
        }
    }
    models
}

async fn list_models_impl(
    state: GatewayAppState,
    headers: HeaderMap,
    forced_group_id: Option<String>,
) -> Response {
    let data = state
        .core
        .data
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !is_local_auth_valid(&headers, &data.settings.gateway.api_key) {
        return unauthorized_response();
    }

    let models = collect_available_models(&data, forced_group_id.as_deref());
    let payload: Vec<Value> = models
        .into_iter()
        .map(|id| {
            json!({
                "id": id,
                "object": "model",
                "created": 1700000000,
                "owned_by": "balancehub-gateway",
            })
        })
        .collect();

    Json(json!({
        "object": "list",
        "data": payload,
    }))
    .into_response()
}

pub async fn list_models(State(state): State<GatewayAppState>, headers: HeaderMap) -> Response {
    list_models_impl(state, headers, None).await
}

pub async fn list_group_models(
    State(state): State<GatewayAppState>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    list_models_impl(state, headers, Some(group_id)).await
}

async fn get_model_impl(
    state: GatewayAppState,
    headers: HeaderMap,
    model_id: String,
    forced_group_id: Option<String>,
) -> Response {
    let data = state
        .core
        .data
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !is_local_auth_valid(&headers, &data.settings.gateway.api_key) {
        return unauthorized_response();
    }

    let trimmed = model_id.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return json_error(StatusCode::NOT_FOUND, "模型 ID 不能为空");
    }

    let models = collect_available_models(&data, forced_group_id.as_deref());
    let resolved = resolve_model_alias(&data.settings.gateway, trimmed);
    let matches_group = data.settings.gateway.routing_groups.iter().any(|group| {
        if !group.enabled {
            return false;
        }
        if let Some(target_gid) = forced_group_id.as_deref() {
            if group.id != target_gid {
                return false;
            }
        }
        group
            .model_patterns
            .iter()
            .any(|pattern| matches_model_pattern(pattern, &resolved))
    });

    if models.contains(trimmed) || models.contains(&resolved) || matches_group {
        Json(json!({
            "id": trimmed,
            "object": "model",
            "created": 1700000000,
            "owned_by": "balancehub-gateway",
        }))
        .into_response()
    } else {
        json_error(
            StatusCode::NOT_FOUND,
            &format!("本地网关未找到模型：{trimmed}"),
        )
    }
}

pub async fn get_model(
    State(state): State<GatewayAppState>,
    Path(model_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    get_model_impl(state, headers, model_id, None).await
}

pub async fn get_group_model(
    State(state): State<GatewayAppState>,
    Path((group_id, model_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    get_model_impl(state, headers, model_id, Some(group_id)).await
}

async fn list_gemini_models_impl(
    state: GatewayAppState,
    headers: HeaderMap,
    query: HashMap<String, String>,
    forced_group_id: Option<String>,
) -> Response {
    let data = state
        .core
        .data
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !is_local_auth_valid_with_query(
        &headers,
        query.get("key").map(String::as_str),
        &data.settings.gateway.api_key,
    ) {
        return unauthorized_response();
    }
    let models = collect_available_models(&data, forced_group_id.as_deref());
    let payload: Vec<Value> = models
        .into_iter()
        .map(|id| {
            json!({
                "name": format!("models/{id}"),
                "displayName": id,
                "supportedGenerationMethods": [
                    "generateContent",
                    "streamGenerateContent",
                    "countTokens"
                ],
            })
        })
        .collect();
    Json(json!({ "models": payload })).into_response()
}

pub async fn list_gemini_models(
    State(state): State<GatewayAppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    list_gemini_models_impl(state, headers, query, None).await
}

pub async fn list_group_gemini_models(
    State(state): State<GatewayAppState>,
    Path(group_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    list_gemini_models_impl(state, headers, query, Some(group_id)).await
}

async fn get_gemini_model_impl(
    state: GatewayAppState,
    headers: HeaderMap,
    query: HashMap<String, String>,
    model_id: String,
    forced_group_id: Option<String>,
) -> Response {
    let data = state
        .core
        .data
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !is_local_auth_valid_with_query(
        &headers,
        query.get("key").map(String::as_str),
        &data.settings.gateway.api_key,
    ) {
        return unauthorized_response();
    }

    let trimmed = model_id
        .trim()
        .trim_start_matches('/')
        .trim_start_matches("models/");
    if trimmed.is_empty() {
        return json_error(StatusCode::NOT_FOUND, "模型 ID 不能为空");
    }

    let models = collect_available_models(&data, forced_group_id.as_deref());
    let resolved = resolve_model_alias(&data.settings.gateway, trimmed);
    let matches_group = data.settings.gateway.routing_groups.iter().any(|group| {
        if !group.enabled {
            return false;
        }
        if let Some(target_gid) = forced_group_id.as_deref() {
            if group.id != target_gid {
                return false;
            }
        }
        group
            .model_patterns
            .iter()
            .any(|pattern| matches_model_pattern(pattern, &resolved))
    });

    if models.contains(trimmed) || models.contains(&resolved) || matches_group {
        Json(json!({
            "name": format!("models/{trimmed}"),
            "displayName": trimmed,
            "supportedGenerationMethods": [
                "generateContent",
                "streamGenerateContent",
                "countTokens"
            ],
        }))
        .into_response()
    } else {
        json_error(
            StatusCode::NOT_FOUND,
            &format!("本地网关未找到 Gemini 模型：{trimmed}"),
        )
    }
}

pub async fn get_gemini_model(
    State(state): State<GatewayAppState>,
    Path(model_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    get_gemini_model_impl(state, headers, query, model_id, None).await
}

pub async fn get_group_gemini_model(
    State(state): State<GatewayAppState>,
    Path((group_id, model_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    get_gemini_model_impl(state, headers, query, model_id, Some(group_id)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    #[tokio::test]
    async fn formats_gateway_errors_using_protocol_native_envelopes() {
        let anth = protocol_json_error(
            GatewayProtocol::AnthropicMessages,
            StatusCode::TOO_MANY_REQUESTS,
            "预算超限",
        );
        assert_eq!(anth.status(), StatusCode::TOO_MANY_REQUESTS);
        let anth_body: Value =
            serde_json::from_slice(&to_bytes(anth.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(anth_body["type"], "error");
        assert_eq!(anth_body["error"]["type"], "rate_limit_error");
        assert_eq!(anth_body["error"]["message"], "预算超限");

        let gem = protocol_json_error(
            GatewayProtocol::GeminiGenerate,
            StatusCode::SERVICE_UNAVAILABLE,
            "无健康节点",
        );
        assert_eq!(gem.status(), StatusCode::SERVICE_UNAVAILABLE);
        let gem_body: Value =
            serde_json::from_slice(&to_bytes(gem.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(gem_body["error"]["code"], 503);
        assert_eq!(gem_body["error"]["status"], "UNAVAILABLE");
        assert_eq!(gem_body["error"]["message"], "无健康节点");

        let oa = protocol_json_error(
            GatewayProtocol::OpenAiChat,
            StatusCode::UNAUTHORIZED,
            "鉴权失败",
        );
        let oa_body: Value =
            serde_json::from_slice(&to_bytes(oa.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(oa_body["error"]["type"], "authentication_error");
        assert_eq!(oa_body["error"]["code"], "authentication_error");
    }
}
