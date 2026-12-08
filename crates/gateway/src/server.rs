use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use balancehub_core::{
    models::{GatewayBudgetAction, GatewayRequestRecord, GatewayUpstreamProtocol},
    state::CoreState,
    util::unix_millis,
};
use futures_util::stream;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{atomic::AtomicU64, Arc},
    time::Instant,
};

use crate::{
    router::{matches_model_pattern, resolve_model_alias, select_candidates},
    stream_aggregate::{upgrade_chat_request_to_stream, OpenAiSseAggregator},
    telemetry::{
        CacheTtlTracker, ConcurrencyTracker, CooldownStore, RpmTracker, StickySessionStore,
        TelemetryStore,
    },
    translate::{
        translate_anthropic_to_openai_request, translate_anthropic_to_openai_response,
        translate_openai_to_anthropic_request, translate_openai_to_anthropic_response,
        AnthropicToOpenAiSseTranslator, OpenAiToAnthropicSseTranslator,
    },
    translate_gemini::{
        translate_gemini_to_openai_request, translate_openai_to_gemini_response,
        OpenAiToGeminiSseTranslator,
    },
    translate_responses::{
        translate_chat_to_responses_response, translate_responses_to_chat_request,
        ChatToResponsesSseTranslator,
    },
    upstream::{
        build_upstream_client, build_upstream_headers, classify_upstream_failure,
        detect_fake_200_stream_error, prepare_passthrough_body, resolve_gemini_upstream_url,
        resolve_upstream_api_key, resolve_upstream_url, GatewayProtocol, UpstreamFailureKind,
    },
    usage::{estimate_cost_usd, extract_usage_from_value, SseUsageTracker},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TranslationDirection {
    None,
    AnthropicToOpenAi,
    OpenAiToAnthropic,
    ResponsesToOpenAiChat,
    GeminiToOpenAiChat,
}

const MAX_REQUEST_BODY_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone)]
pub struct GatewayAppState {
    pub core: Arc<CoreState>,
    pub cooldowns: Arc<CooldownStore>,
    pub sticky_sessions: Arc<StickySessionStore>,
    pub concurrency: Arc<ConcurrencyTracker>,
    pub rpm: Arc<RpmTracker>,
    pub cache_ttl: Arc<CacheTtlTracker>,
    pub telemetry: Arc<TelemetryStore>,
    pub rr_counter: Arc<AtomicU64>,
}

pub fn build_router(state: GatewayAppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/models", get(list_models))
        .route("/v1/models/{model_id}", get(get_model))
        .route("/v1/chat/completions", post(handle_openai_chat))
        .route("/v1/responses", post(handle_openai_responses))
        .route("/v1/embeddings", post(handle_openai_embeddings))
        .route("/v1/messages", post(handle_anthropic_messages))
        .route(
            "/v1/messages/count_tokens",
            post(handle_anthropic_count_tokens),
        )
        // Gemini 原生协议入口（兼容 Gemini CLI 与 Google GenAI SDK）
        .route("/v1beta/models", get(list_gemini_models))
        .route(
            "/v1beta/models/{model_action}",
            post(handle_gemini_generate),
        )
        // 分组专属虚拟入口：允许不同项目或 CLI 直接锁定某个路由组，无需改写模型名。
        .route("/g/{group_id}/v1/models", get(list_group_models))
        .route("/g/{group_id}/v1/models/{model_id}", get(get_group_model))
        .route(
            "/g/{group_id}/v1/chat/completions",
            post(handle_group_openai_chat),
        )
        .route(
            "/g/{group_id}/v1/responses",
            post(handle_group_openai_responses),
        )
        .route(
            "/g/{group_id}/v1/embeddings",
            post(handle_group_openai_embeddings),
        )
        .route(
            "/g/{group_id}/v1/messages",
            post(handle_group_anthropic_messages),
        )
        .route(
            "/g/{group_id}/v1/messages/count_tokens",
            post(handle_group_anthropic_count_tokens),
        )
        .route("/g/{group_id}/v1beta/models", get(list_group_gemini_models))
        .route(
            "/g/{group_id}/v1beta/models/{model_action}",
            post(handle_group_gemini_generate),
        )
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        .layer(middleware::from_fn(cors_middleware))
        .with_state(state)
}

const CORS_ALLOW_METHODS: &str = "GET, POST, OPTIONS";
const CORS_ALLOW_HEADERS: &str = "authorization, x-api-key, x-goog-api-key, content-type, anthropic-version, anthropic-beta, x-session-id, openai-beta, x-stainless-os, x-stainless-lang, x-stainless-runtime, x-stainless-runtime-version, x-stainless-package-version, x-stainless-arch, x-stainless-retry-count, x-stainless-timeout";
const CORS_EXPOSE_HEADERS: &str = "x-balancehub-provider, x-balancehub-provider-id, x-balancehub-group, x-balancehub-translated, x-balancehub-sticky, x-balancehub-fallback-chat, x-balancehub-stream-aggregated, x-balancehub-failovers, x-balancehub-budget-warning";

async fn cors_middleware(req: Request, next: Next) -> Response {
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

async fn health() -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "service": "balancehub-gateway",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

fn is_local_auth_valid(headers: &HeaderMap, expected_key: &str) -> bool {
    is_local_auth_valid_with_query(headers, None, expected_key)
}

fn is_local_auth_valid_with_query(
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

fn unauthorized_response() -> Response {
    json_error(
        StatusCode::UNAUTHORIZED,
        "BalanceHub 本地网关鉴权失败：请检查本地访问密钥",
    )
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

async fn list_models(State(state): State<GatewayAppState>, headers: HeaderMap) -> Response {
    list_models_impl(state, headers, None).await
}

async fn list_group_models(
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

    let trimmed = model_id.trim();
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

async fn get_model(
    State(state): State<GatewayAppState>,
    Path(model_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    get_model_impl(state, headers, model_id, None).await
}

async fn get_group_model(
    State(state): State<GatewayAppState>,
    Path((group_id, model_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    get_model_impl(state, headers, model_id, Some(group_id)).await
}

async fn handle_openai_chat(
    State(state): State<GatewayAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_inference(state, headers, body, GatewayProtocol::OpenAiChat, None).await
}

async fn handle_group_openai_chat(
    State(state): State<GatewayAppState>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_inference(
        state,
        headers,
        body,
        GatewayProtocol::OpenAiChat,
        Some(group_id),
    )
    .await
}

async fn handle_openai_responses(
    State(state): State<GatewayAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_inference(state, headers, body, GatewayProtocol::OpenAiResponses, None).await
}

async fn handle_group_openai_responses(
    State(state): State<GatewayAppState>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_inference(
        state,
        headers,
        body,
        GatewayProtocol::OpenAiResponses,
        Some(group_id),
    )
    .await
}

async fn handle_openai_embeddings(
    State(state): State<GatewayAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_inference(
        state,
        headers,
        body,
        GatewayProtocol::OpenAiEmbeddings,
        None,
    )
    .await
}

async fn handle_group_openai_embeddings(
    State(state): State<GatewayAppState>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_inference(
        state,
        headers,
        body,
        GatewayProtocol::OpenAiEmbeddings,
        Some(group_id),
    )
    .await
}

async fn handle_anthropic_messages(
    State(state): State<GatewayAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_inference(
        state,
        headers,
        body,
        GatewayProtocol::AnthropicMessages,
        None,
    )
    .await
}

async fn handle_group_anthropic_messages(
    State(state): State<GatewayAppState>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_inference(
        state,
        headers,
        body,
        GatewayProtocol::AnthropicMessages,
        Some(group_id),
    )
    .await
}

/// 兼容 Claude Code 的 `/v1/messages/count_tokens`：优先透传至原生 Anthropic 节点，
/// 若命中跨协议上游或上游未实现该接口（404/405/501），则无缝回退至确定性本地估算，避免客户端报错。
async fn handle_anthropic_count_tokens(
    State(state): State<GatewayAppState>,
    incoming_headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_anthropic_count_tokens(state, incoming_headers, body, None).await
}

async fn handle_group_anthropic_count_tokens(
    State(state): State<GatewayAppState>,
    Path(group_id): Path<String>,
    incoming_headers: HeaderMap,
    body: Bytes,
) -> Response {
    forward_anthropic_count_tokens(state, incoming_headers, body, Some(group_id)).await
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
                "supportedGenerationMethods": ["generateContent", "streamGenerateContent"],
            })
        })
        .collect();
    Json(json!({ "models": payload })).into_response()
}

async fn list_gemini_models(
    State(state): State<GatewayAppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    list_gemini_models_impl(state, headers, query, None).await
}

async fn list_group_gemini_models(
    State(state): State<GatewayAppState>,
    Path(group_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    list_gemini_models_impl(state, headers, query, Some(group_id)).await
}

fn parse_gemini_model_action(model_action: &str) -> Option<(String, bool)> {
    let trimmed = model_action.trim().trim_start_matches("models/");
    if let Some(model) = trimmed.strip_suffix(":streamGenerateContent") {
        let m = model.trim();
        return (!m.is_empty()).then(|| (m.to_string(), true));
    }
    if let Some(model) = trimmed.strip_suffix(":generateContent") {
        let m = model.trim();
        return (!m.is_empty()).then(|| (m.to_string(), false));
    }
    None
}

async fn handle_gemini_generate(
    State(state): State<GatewayAppState>,
    Path(model_action): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((model, is_stream)) = parse_gemini_model_action(&model_action) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "不支持的 Gemini 端点动作（仅支持 :generateContent 与 :streamGenerateContent）",
        );
    };
    let stream_flag = is_stream || query.get("alt").map(String::as_str) == Some("sse");
    forward_inference_with_overrides(
        state,
        headers,
        body,
        GatewayProtocol::GeminiGenerate,
        None,
        InferenceOverrides {
            model: Some(model),
            stream: Some(stream_flag),
            query_api_key: query.get("key").cloned(),
        },
    )
    .await
}

async fn handle_group_gemini_generate(
    State(state): State<GatewayAppState>,
    Path((group_id, model_action)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((model, is_stream)) = parse_gemini_model_action(&model_action) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "不支持的 Gemini 端点动作（仅支持 :generateContent 与 :streamGenerateContent）",
        );
    };
    let stream_flag = is_stream || query.get("alt").map(String::as_str) == Some("sse");
    forward_inference_with_overrides(
        state,
        headers,
        body,
        GatewayProtocol::GeminiGenerate,
        Some(group_id),
        InferenceOverrides {
            model: Some(model),
            stream: Some(stream_flag),
            query_api_key: query.get("key").cloned(),
        },
    )
    .await
}

async fn forward_anthropic_count_tokens(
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

fn estimate_anthropic_input_tokens(body: &Value) -> u64 {
    fn accumulate_text(value: &Value, chars: &mut usize) {
        match value {
            Value::String(s) => *chars += s.chars().count(),
            Value::Array(items) => {
                for item in items {
                    accumulate_text(item, chars);
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    if matches!(
                        k.as_str(),
                        "text" | "content" | "thinking" | "name" | "description" | "input"
                    ) {
                        accumulate_text(v, chars);
                    }
                }
            }
            _ => {}
        }
    }

    let mut total_chars = 0usize;
    if let Some(sys) = body.get("system") {
        accumulate_text(sys, &mut total_chars);
    }
    if let Some(messages) = body.get("messages") {
        accumulate_text(messages, &mut total_chars);
    }
    if let Some(tools) = body.get("tools") {
        accumulate_text(tools, &mut total_chars);
    }
    // 中英混合文本按 ~3.2 字符/token 估算，保守向上取整，至少返回 1。
    ((total_chars as f64 / 3.2).ceil() as u64).max(1)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn extract_first_text(value: &Value, max_bytes: usize) -> String {
    let mut out = String::new();
    match value {
        Value::String(s) => out.push_str(s),
        Value::Array(items) => {
            for item in items {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    out.push_str(text);
                } else if let Some(s) = item.as_str() {
                    out.push_str(s);
                }
                if out.len() >= max_bytes {
                    break;
                }
            }
        }
        _ => {}
    }
    if out.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out
}

/// 剥离常见编码 Agent 注入在首条用户消息中的模板化环境块（如 `<system-reminder>`、`<environment_context>`），
/// 避免不同会话因共享相同工作区前导文本导致粘性指纹碰撞（借鉴 Magpie Issue #3938 修复思路）。
fn strip_agent_boilerplate(input: &str) -> String {
    let mut current = input.to_string();
    for (open, close) in [
        ("<system-reminder>", "</system-reminder>"),
        ("<environment_context>", "</environment_context>"),
        ("<ide_opened_file>", "</ide_opened_file>"),
    ] {
        while let Some(start) = current.find(open) {
            if let Some(rel_end) = current[start..].find(close) {
                let end = start + rel_end + close.len();
                current.replace_range(start..end, " ");
            } else {
                break;
            }
        }
    }
    current.trim().to_string()
}

/// 提取稳定的会话亲和键，用于 Prompt-Cache 粘性路由。
fn extract_session_key(
    headers: &HeaderMap,
    body: Option<&Value>,
    protocol: GatewayProtocol,
    resolved_model: &str,
    forced_group_id: Option<&str>,
) -> Option<String> {
    let scope = forced_group_id.unwrap_or("*");
    for header_name in [
        "x-session-id",
        "x-claude-session-id",
        "session-id",
        "session_id",
        "x-conversation-id",
    ] {
        if let Some(value) = headers
            .get(header_name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(format!(
                "hdr:{scope}:{}:{resolved_model}:{value}",
                protocol.as_str()
            ));
        }
    }

    let body = body?;
    if let Some(cache_key) = body
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(format!(
            "pck:{scope}:{}:{resolved_model}:{cache_key}",
            protocol.as_str()
        ));
    }
    if let Some(user_id) = body
        .get("metadata")
        .and_then(|m| m.get("user_id"))
        .and_then(Value::as_str)
        .or_else(|| body.get("user").and_then(Value::as_str))
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(format!(
            "usr:{scope}:{}:{resolved_model}:{user_id}",
            protocol.as_str()
        ));
    }

    // 兜底：剥离环境样板后基于 system + 首条实质性 user 消息构造确定性会话指纹。
    let mut seed = String::new();
    seed.push_str(scope);
    seed.push('|');
    seed.push_str(protocol.as_str());
    seed.push('|');
    seed.push_str(resolved_model);
    seed.push('|');
    if let Some(sys) = body.get("system") {
        seed.push_str(&extract_first_text(sys, 256));
    } else if let Some(instructions) = body.get("instructions") {
        seed.push_str(&extract_first_text(instructions, 256));
    }
    seed.push('|');
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for msg in messages
            .iter()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        {
            if let Some(content) = msg.get("content") {
                let raw = extract_first_text(content, 512);
                let cleaned = strip_agent_boilerplate(&raw);
                if !cleaned.is_empty() {
                    let mut end = cleaned.len().min(256);
                    while end > 0 && !cleaned.is_char_boundary(end) {
                        end -= 1;
                    }
                    seed.push_str(&cleaned[..end]);
                    break;
                }
            }
        }
    } else if let Some(input) = body.get("input") {
        let raw = extract_first_text(input, 512);
        let cleaned = strip_agent_boilerplate(&raw);
        let mut end = cleaned.len().min(256);
        while end > 0 && !cleaned.is_char_boundary(end) {
            end -= 1;
        }
        seed.push_str(&cleaned[..end]);
    }

    if seed.len() <= scope.len() + protocol.as_str().len() + resolved_model.len() + 4 {
        return None;
    }
    Some(format!("fp:{:016x}", fnv1a_64(seed.as_bytes())))
}

/// 包装已预检首块字节的上游流，并在静默超过 15 秒时输出 SSE `: keepalive\n\n` 心跳（借鉴 Magpie `keepQuiet`）。
struct BufferedUpstreamResponse {
    first_chunk: Option<Bytes>,
    resp: reqwest::Response,
}

enum StreamReadOutcome {
    Chunk(Bytes),
    Keepalive,
    Eof,
    Error(reqwest::Error),
}

impl BufferedUpstreamResponse {
    async fn next_chunk_or_keepalive(&mut self) -> StreamReadOutcome {
        if let Some(chunk) = self.first_chunk.take() {
            return StreamReadOutcome::Chunk(chunk);
        }
        match tokio::time::timeout(std::time::Duration::from_secs(15), self.resp.chunk()).await {
            Ok(Ok(Some(chunk))) => StreamReadOutcome::Chunk(chunk),
            Ok(Ok(None)) => StreamReadOutcome::Eof,
            Ok(Err(err)) => StreamReadOutcome::Error(err),
            Err(_) => StreamReadOutcome::Keepalive,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_upstream_cooldown(
    state: &GatewayAppState,
    data: &balancehub_core::models::AppData,
    provider_id: &str,
    provider_name: &str,
    target_model: &str,
    kind: UpstreamFailureKind,
    retry_after_secs: Option<u64>,
    reason: String,
) {
    let failover = &data.settings.gateway.failover;
    let cooldown_secs = match kind {
        UpstreamFailureKind::QuotaExhausted => failover.cooldown_429_secs.max(180),
        UpstreamFailureKind::RateLimited => retry_after_secs.unwrap_or(failover.cooldown_429_secs),
        UpstreamFailureKind::ModelUnavailable => 120,
        UpstreamFailureKind::AuthError | UpstreamFailureKind::ServerError => {
            failover.cooldown_5xx_secs
        }
        UpstreamFailureKind::ClientNonRetryable => return,
    };

    if kind == UpstreamFailureKind::ModelUnavailable {
        // 单模型缺渠道仅做 (节点, 模型) 级短冷却，不影响该站点其他模型和粘性会话。
        state.cooldowns.record_model_failure(
            provider_id,
            target_model,
            cooldown_secs,
            reason.clone(),
        );
    } else {
        state
            .cooldowns
            .record_failure(provider_id, cooldown_secs, reason.clone());
        state.sticky_sessions.invalidate_provider(provider_id);
    }

    if failover.notify_on_failover && kind != UpstreamFailureKind::ModelUnavailable {
        let settings_clone = data.settings.clone();
        let throttle_key = format!("gateway:cooldown:{provider_id}");
        let title = format!("BalanceHub 本地网关节点冷却：{provider_name}");
        let body = format!(
            "节点 **{provider_name}** 在转发模型 `{target_model}` 时触发 **{reason}**，已自动冷却 {cooldown_secs} 秒并切换下一健康节点。"
        );
        tokio::spawn(async move {
            let _ = balancehub_core::services::notifications::send_throttled_system_notification(
                &settings_clone,
                &throttle_key,
                title,
                body,
            )
            .await;
        });
    }
}

#[derive(Default)]
struct InferenceOverrides {
    model: Option<String>,
    stream: Option<bool>,
    query_api_key: Option<String>,
}

async fn forward_inference(
    state: GatewayAppState,
    incoming_headers: HeaderMap,
    body: Bytes,
    protocol: GatewayProtocol,
    forced_group_id: Option<String>,
) -> Response {
    forward_inference_with_overrides(
        state,
        incoming_headers,
        body,
        protocol,
        forced_group_id,
        InferenceOverrides::default(),
    )
    .await
}

async fn forward_inference_with_overrides(
    state: GatewayAppState,
    incoming_headers: HeaderMap,
    body: Bytes,
    protocol: GatewayProtocol,
    forced_group_id: Option<String>,
    overrides: InferenceOverrides,
) -> Response {
    let started = Instant::now();
    let timestamp_ms = unix_millis() as i64;
    let request_id = format!(
        "gw-{timestamp_ms}-{}",
        started.elapsed().as_nanos() % 10_000
    );

    let data = state
        .core
        .data
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !is_local_auth_valid_with_query(
        &incoming_headers,
        overrides.query_api_key.as_deref(),
        &data.settings.gateway.api_key,
    ) {
        return unauthorized_response();
    }

    let parsed_body = serde_json::from_slice::<Value>(&body).ok();
    let requested_model = overrides
        .model
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| {
            parsed_body
                .as_ref()
                .and_then(|v| v.get("model"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        });
    let is_stream = overrides.stream.unwrap_or_else(|| {
        parsed_body
            .as_ref()
            .and_then(|v| v.get("stream"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });

    // 24 小时滚动日预算护栏：超限时发送节流通知；若策略为 Block 则直接返回 HTTP 429 熔断保护。
    let mut budget_warning = false;
    if let Some(daily_limit) = data
        .settings
        .gateway
        .failover
        .daily_budget_usd
        .filter(|limit| limit.is_finite() && *limit > 0.0)
    {
        let spent_24h = state.telemetry.rolling_24h_cost_usd();
        if spent_24h >= daily_limit {
            budget_warning = true;
            if data.settings.gateway.failover.notify_on_failover {
                let settings_clone = data.settings.clone();
                let title = "BalanceHub 本地网关触发日预算上限".to_string();
                let body = format!(
                    "近 24 小时估算消费 **${spent_24h:.4}** 已达到日预算上限 **${daily_limit:.2}**（动作：{}）。",
                    if matches!(
                        data.settings.gateway.failover.budget_action,
                        GatewayBudgetAction::Block
                    ) {
                        "熔断拦截"
                    } else {
                        "仅告警提醒"
                    }
                );
                tokio::spawn(async move {
                    let _ =
                        balancehub_core::services::notifications::send_throttled_system_notification(
                            &settings_clone,
                            "gateway:daily-budget-exceeded",
                            title,
                            body,
                        )
                        .await;
                });
            }
            if matches!(
                data.settings.gateway.failover.budget_action,
                GatewayBudgetAction::Block
            ) {
                let error = format!(
                    "已触发本地网关 24 小时预算上限（已消费 ${spent_24h:.4} / 上限 ${daily_limit:.2}），可在网关设置中调高预算或切为仅告警"
                );
                state.telemetry.record(GatewayRequestRecord {
                    id: request_id,
                    timestamp_ms,
                    protocol: protocol.as_str().to_string(),
                    requested_model: requested_model.clone(),
                    resolved_model: resolve_model_alias(&data.settings.gateway, &requested_model),
                    group_id: None,
                    group_name: None,
                    provider_id: None,
                    provider_name: None,
                    status_code: StatusCode::TOO_MANY_REQUESTS.as_u16(),
                    ttft_ms: None,
                    duration_ms: started.elapsed().as_millis() as u64,
                    failover_count: 0,
                    failover_chain: Vec::new(),
                    stream: is_stream,
                    translated: false,
                    sticky_hit: false,
                    input_tokens: None,
                    output_tokens: None,
                    cached_tokens: None,
                    estimated_cost_usd: None,
                    error: Some(error.clone()),
                });
                return json_error(StatusCode::TOO_MANY_REQUESTS, &error);
            }
        }
    }

    let sticky_ttl_secs = data.settings.gateway.failover.sticky_session_ttl_secs;
    let resolved_for_session = resolve_model_alias(&data.settings.gateway, &requested_model);
    let session_key = if sticky_ttl_secs > 0 {
        extract_session_key(
            &incoming_headers,
            parsed_body.as_ref(),
            protocol,
            &resolved_for_session,
            forced_group_id.as_deref(),
        )
    } else {
        None
    };
    let sticky_provider_id = session_key
        .as_deref()
        .and_then(|key| state.sticky_sessions.lookup(key));

    let plan = select_candidates(
        &data,
        &requested_model,
        &state.cooldowns,
        Some(&state.concurrency),
        Some(&state.rpm),
        &state.rr_counter,
        sticky_provider_id.as_deref(),
        forced_group_id.as_deref(),
    );

    if plan.candidates.is_empty() {
        let error =
            "没有可用的健康中转站节点（请检查已启用中转站、API Key 或路由组配置）".to_string();
        state.telemetry.record(GatewayRequestRecord {
            id: request_id,
            timestamp_ms,
            protocol: protocol.as_str().to_string(),
            requested_model: plan.requested_model,
            resolved_model: plan.resolved_model,
            group_id: plan.group_id,
            group_name: plan.group_name,
            provider_id: None,
            provider_name: None,
            status_code: StatusCode::SERVICE_UNAVAILABLE.as_u16(),
            ttft_ms: None,
            duration_ms: started.elapsed().as_millis() as u64,
            failover_count: 0,
            failover_chain: Vec::new(),
            stream: is_stream,
            translated: false,
            sticky_hit: false,
            input_tokens: None,
            output_tokens: None,
            cached_tokens: None,
            estimated_cost_usd: None,
            error: Some(error.clone()),
        });
        return json_error(StatusCode::SERVICE_UNAVAILABLE, &error);
    }

    let max_attempts =
        (data.settings.gateway.failover.max_attempts.max(1) as usize).min(plan.candidates.len());
    let mut failover_chain: Vec<String> = Vec::new();
    let mut last_status = StatusCode::BAD_GATEWAY;
    let mut last_error_body: Option<Bytes> = None;
    let mut last_error_content_type: Option<HeaderValue> = None;
    let mut last_error_message = String::new();
    let mut last_provider_id: Option<String> = None;
    let mut last_provider_name: Option<String> = None;
    let mut last_target_model = plan.resolved_model.clone();

    for (attempt_idx, candidate) in plan.candidates.iter().take(max_attempts).enumerate() {
        let provider = &candidate.provider;
        let provider_id = provider.identity.id.clone();
        let provider_name = provider.display_label();
        last_provider_id = Some(provider_id.clone());
        last_provider_name = Some(provider_name.clone());
        last_target_model = candidate.target_model.clone();

        let Some(in_flight_guard) = state
            .concurrency
            .try_acquire(&provider_id, candidate.max_concurrency)
        else {
            failover_chain.push(format!(
                "{provider_name}(并发上限 {})",
                candidate.max_concurrency
            ));
            last_status = StatusCode::TOO_MANY_REQUESTS;
            last_error_message = format!(
                "中转站 {provider_name} 已达并发上限 {}",
                candidate.max_concurrency
            );
            continue;
        };

        if !state.rpm.try_acquire(&provider_id, candidate.max_rpm) {
            drop(in_flight_guard);
            failover_chain.push(format!("{provider_name}(RPM上限 {})", candidate.max_rpm));
            last_status = StatusCode::TOO_MANY_REQUESTS;
            last_error_message = format!(
                "中转站 {provider_name} 已达每分钟请求上限 {}",
                candidate.max_rpm
            );
            continue;
        }

        let Some(api_key) =
            resolve_upstream_api_key(provider, candidate.api_key_local_id.as_deref())
        else {
            failover_chain.push(format!("{provider_name}(无可用密钥)"));
            last_error_message = format!("中转站 {provider_name} 缺少可用凭据");
            continue;
        };

        let client = match build_upstream_client(&data.settings, provider) {
            Ok(client) => client,
            Err(err) => {
                failover_chain.push(format!("{provider_name}(代理初始化失败)"));
                last_error_message = err;
                continue;
            }
        };

        let mut translation = match (protocol, candidate.upstream_protocol) {
            (GatewayProtocol::AnthropicMessages, GatewayUpstreamProtocol::OpenAiChat) => {
                TranslationDirection::AnthropicToOpenAi
            }
            (GatewayProtocol::OpenAiChat, GatewayUpstreamProtocol::AnthropicMessages) => {
                TranslationDirection::OpenAiToAnthropic
            }
            (GatewayProtocol::OpenAiResponses, GatewayUpstreamProtocol::OpenAiChat) => {
                TranslationDirection::ResponsesToOpenAiChat
            }
            (GatewayProtocol::GeminiGenerate, GatewayUpstreamProtocol::OpenAiChat) => {
                TranslationDirection::GeminiToOpenAiChat
            }
            _ => TranslationDirection::None,
        };
        let mut is_translated = translation != TranslationDirection::None;
        let mut effective_protocol = match translation {
            TranslationDirection::AnthropicToOpenAi
            | TranslationDirection::ResponsesToOpenAiChat
            | TranslationDirection::GeminiToOpenAiChat => GatewayProtocol::OpenAiChat,
            TranslationDirection::OpenAiToAnthropic => GatewayProtocol::AnthropicMessages,
            TranslationDirection::None => protocol,
        };

        let url = if effective_protocol == GatewayProtocol::GeminiGenerate {
            resolve_gemini_upstream_url(
                &provider.identity.base_url,
                &candidate.target_model,
                is_stream,
            )
        } else {
            resolve_upstream_url(&provider.identity.base_url, effective_protocol)
        };
        let upstream_headers =
            build_upstream_headers(&incoming_headers, effective_protocol, &api_key);
        let payload = match translation {
            TranslationDirection::AnthropicToOpenAi => {
                match translate_anthropic_to_openai_request(&body, &candidate.target_model) {
                    Ok(translated_body) => translated_body,
                    Err(err) => {
                        failover_chain.push(format!("{provider_name}(协议转换失败)"));
                        last_status = StatusCode::BAD_REQUEST;
                        last_error_message = err;
                        continue;
                    }
                }
            }
            TranslationDirection::OpenAiToAnthropic => {
                match translate_openai_to_anthropic_request(&body, &candidate.target_model) {
                    Ok(translated_body) => translated_body,
                    Err(err) => {
                        failover_chain.push(format!("{provider_name}(协议转换失败)"));
                        last_status = StatusCode::BAD_REQUEST;
                        last_error_message = err;
                        continue;
                    }
                }
            }
            TranslationDirection::ResponsesToOpenAiChat => {
                match translate_responses_to_chat_request(&body, &candidate.target_model) {
                    Ok(translated_body) => translated_body,
                    Err(err) => {
                        failover_chain.push(format!("{provider_name}(协议转换失败)"));
                        last_status = StatusCode::BAD_REQUEST;
                        last_error_message = err;
                        continue;
                    }
                }
            }
            TranslationDirection::GeminiToOpenAiChat => {
                match translate_gemini_to_openai_request(&body, &candidate.target_model, is_stream)
                {
                    Ok(translated_body) => translated_body,
                    Err(err) => {
                        failover_chain.push(format!("{provider_name}(协议转换失败)"));
                        last_status = StatusCode::BAD_REQUEST;
                        last_error_message = err;
                        continue;
                    }
                }
            }
            TranslationDirection::None => prepare_passthrough_body(
                &body,
                protocol,
                &requested_model,
                &candidate.target_model,
                is_stream,
                attempt_idx > 0,
            ),
        };

        let mut upstream_stream_aggregate = false;
        let payload = if !is_stream
            && protocol == GatewayProtocol::OpenAiChat
            && translation == TranslationDirection::None
            && data.settings.gateway.failover.stream_for_non_stream
        {
            if let Some(upgraded) = upgrade_chat_request_to_stream(&payload) {
                upstream_stream_aggregate = true;
                upgraded
            } else {
                payload
            }
        } else {
            payload
        };

        let mut response = match client
            .post(&url)
            .headers(upstream_headers)
            .body(payload)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                let reason = format!("网络异常: {err}");
                state.cooldowns.record_failure(
                    &provider_id,
                    data.settings.gateway.failover.cooldown_5xx_secs,
                    reason.clone(),
                );
                state.sticky_sessions.invalidate_provider(&provider_id);
                failover_chain.push(format!("{provider_name}(连接异常)"));
                last_status = StatusCode::BAD_GATEWAY;
                last_error_message = reason;
                last_error_body = None;
                continue;
            }
        };

        let mut status_u16 = response.status().as_u16();
        let mut auto_fallback_chat = false;

        // 当 Codex / OpenAI Responses 或 Gemini 原生透传请求遇到上游未实现（404/405/501）时，
        // 自动在同一节点降级转译至 /v1/chat/completions，实现真正零配置兼容。
        if matches!(
            protocol,
            GatewayProtocol::OpenAiResponses | GatewayProtocol::GeminiGenerate
        ) && translation == TranslationDirection::None
            && matches!(status_u16, 404 | 405 | 501)
        {
            let fallback_payload_res = if protocol == GatewayProtocol::GeminiGenerate {
                translate_gemini_to_openai_request(&body, &candidate.target_model, is_stream)
            } else {
                translate_responses_to_chat_request(&body, &candidate.target_model)
            };
            if let Ok(fallback_payload) = fallback_payload_res {
                let fallback_url =
                    resolve_upstream_url(&provider.identity.base_url, GatewayProtocol::OpenAiChat);
                let fallback_headers = build_upstream_headers(
                    &incoming_headers,
                    GatewayProtocol::OpenAiChat,
                    &api_key,
                );
                if let Ok(fb_resp) = client
                    .post(&fallback_url)
                    .headers(fallback_headers)
                    .body(fallback_payload)
                    .send()
                    .await
                {
                    response = fb_resp;
                    status_u16 = response.status().as_u16();
                    translation = if protocol == GatewayProtocol::GeminiGenerate {
                        TranslationDirection::GeminiToOpenAiChat
                    } else {
                        TranslationDirection::ResponsesToOpenAiChat
                    };
                    is_translated = true;
                    effective_protocol = GatewayProtocol::OpenAiChat;
                    auto_fallback_chat = true;
                }
            }
        }

        let status = StatusCode::from_u16(status_u16).unwrap_or(StatusCode::BAD_GATEWAY);
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok());

        let mut response_opt = Some(response);
        let mut pre_read_error_body: Option<Bytes> = None;
        if !status.is_success() {
            let err_resp = response_opt.take().expect("response present");
            let retry_after_secs = if status_u16 == 429 {
                parse_retry_after_secs(err_resp.headers())
            } else {
                None
            };
            let err_bytes = err_resp.bytes().await.unwrap_or_default();
            let failure_kind = classify_upstream_failure(status_u16, &err_bytes);
            if failure_kind.should_failover() {
                let reason = match (failure_kind, retry_after_secs) {
                    (UpstreamFailureKind::RateLimited, Some(secs)) => {
                        format!("HTTP {status_u16} (Retry-After {secs}s)")
                    }
                    (UpstreamFailureKind::QuotaExhausted, _) => {
                        format!("HTTP {status_u16} (额度/配额耗尽)")
                    }
                    (UpstreamFailureKind::ModelUnavailable, _) => {
                        format!("HTTP {status_u16} (模型无可用渠道)")
                    }
                    _ => format!("HTTP {status_u16}"),
                };
                apply_upstream_cooldown(
                    &state,
                    &data,
                    &provider_id,
                    &provider_name,
                    &candidate.target_model,
                    failure_kind,
                    retry_after_secs,
                    reason.clone(),
                );
                let chain_tag = match failure_kind {
                    UpstreamFailureKind::QuotaExhausted => format!("{provider_name}(额度不足)"),
                    UpstreamFailureKind::ModelUnavailable => format!("{provider_name}(无此模型)"),
                    _ => format!("{provider_name}({status_u16})"),
                };
                failover_chain.push(chain_tag);
                last_status = status;
                last_error_message = format!("{provider_name} 返回 {reason}");
                last_error_body = Some(err_bytes);
                last_error_content_type = content_type;
                continue;
            }
            pre_read_error_body = Some(err_bytes);
        }

        let upstream_is_sse = content_type
            .as_ref()
            .and_then(|v| v.to_str().ok())
            .map(|ct| ct.contains("text/event-stream"))
            .unwrap_or(false);
        let should_aggregate_stream =
            status.is_success() && upstream_stream_aggregate && upstream_is_sse;
        let response_is_stream = status.is_success() && (is_stream || upstream_is_sse);

        // 若为流式成功响应，在提交 HTTP 200 响应头前预检首块字节：
        // 若上游吐出假 200 错误事件或 0 字节 EOF，仍可零感知切换到下一健康节点（借鉴 Magpie）。
        let buffered_stream_resp = if response_is_stream {
            let mut stream_resp = response_opt.take().expect("response present");
            match stream_resp.chunk().await {
                Ok(Some(first_chunk)) => {
                    if let Some((fake_kind, fake_reason)) =
                        detect_fake_200_stream_error(&first_chunk)
                    {
                        apply_upstream_cooldown(
                            &state,
                            &data,
                            &provider_id,
                            &provider_name,
                            &candidate.target_model,
                            fake_kind,
                            None,
                            fake_reason.clone(),
                        );
                        failover_chain.push(format!("{provider_name}(假200流错)"));
                        last_status = StatusCode::BAD_GATEWAY;
                        last_error_message = format!("{provider_name} 返回 {fake_reason}");
                        last_error_body = Some(first_chunk);
                        last_error_content_type = content_type;
                        continue;
                    }
                    Some(BufferedUpstreamResponse {
                        first_chunk: Some(first_chunk),
                        resp: stream_resp,
                    })
                }
                Ok(None) => {
                    let reason = "上游 200 空流 (0 字节 EOF)".to_string();
                    apply_upstream_cooldown(
                        &state,
                        &data,
                        &provider_id,
                        &provider_name,
                        &candidate.target_model,
                        UpstreamFailureKind::ServerError,
                        None,
                        reason.clone(),
                    );
                    failover_chain.push(format!("{provider_name}(空流EOF)"));
                    last_status = StatusCode::BAD_GATEWAY;
                    last_error_message = format!("{provider_name} {reason}");
                    last_error_body = None;
                    continue;
                }
                Err(err) => {
                    let reason = format!("首包读取中断: {err}");
                    apply_upstream_cooldown(
                        &state,
                        &data,
                        &provider_id,
                        &provider_name,
                        &candidate.target_model,
                        UpstreamFailureKind::ServerError,
                        None,
                        reason.clone(),
                    );
                    failover_chain.push(format!("{provider_name}(首包异常)"));
                    last_status = StatusCode::BAD_GATEWAY;
                    last_error_message = format!("{provider_name} {reason}");
                    last_error_body = None;
                    continue;
                }
            }
        } else {
            None
        };

        // 成功命中上游（或收到不可重试的客户端参数错误），记录健康态并提交响应。
        if status.is_success() {
            state
                .cooldowns
                .record_success(&provider_id, Some(&candidate.target_model));
            if let Some(key) = session_key.as_deref() {
                state
                    .sticky_sessions
                    .pin(key, &provider_id, sticky_ttl_secs);
            }
        }
        let sticky_hit = plan.sticky_hit && attempt_idx == 0;

        let ttft_ms = started.elapsed().as_millis() as u64;
        let failover_count = attempt_idx as u8;

        let mut builder = Response::builder().status(status);
        if should_aggregate_stream {
            builder = builder.header("content-type", HeaderValue::from_static("application/json"));
            builder = builder.header(
                "x-balancehub-stream-aggregated",
                HeaderValue::from_static("1"),
            );
        } else if is_translated {
            builder = builder.header(
                "content-type",
                if response_is_stream {
                    HeaderValue::from_static("text/event-stream; charset=utf-8")
                } else {
                    HeaderValue::from_static("application/json")
                },
            );
            builder = builder.header("x-balancehub-translated", HeaderValue::from_static("1"));
            if auto_fallback_chat {
                builder =
                    builder.header("x-balancehub-fallback-chat", HeaderValue::from_static("1"));
            }
        } else if let Some(ct) = content_type {
            builder = builder.header("content-type", ct);
        }
        if let Ok(v) = HeaderValue::from_str(&provider_id) {
            builder = builder.header("x-balancehub-provider-id", v);
        }
        if let Ok(v) = HeaderValue::from_str(&provider_name) {
            builder = builder.header("x-balancehub-provider", v);
        } else if let Ok(v) = HeaderValue::from_str(&provider_id) {
            builder = builder.header("x-balancehub-provider", v);
        }
        if sticky_hit {
            builder = builder.header("x-balancehub-sticky", HeaderValue::from_static("1"));
        }
        if budget_warning {
            builder = builder.header("x-balancehub-budget-warning", HeaderValue::from_static("1"));
        }
        if failover_count > 0 {
            if let Ok(v) = HeaderValue::from_str(&failover_count.to_string()) {
                builder = builder.header("x-balancehub-failovers", v);
            }
        }

        if should_aggregate_stream {
            if let Some(mut buffered_resp) = buffered_stream_resp {
                let mut aggregator = OpenAiSseAggregator::new(&candidate.target_model);
                let mut read_error: Option<String> = None;
                loop {
                    match buffered_resp.next_chunk_or_keepalive().await {
                        StreamReadOutcome::Chunk(chunk) => aggregator.feed(&chunk),
                        StreamReadOutcome::Keepalive => continue,
                        StreamReadOutcome::Eof => break,
                        StreamReadOutcome::Error(err) => {
                            read_error = Some(format!("聚合流式读取中断: {err}"));
                            break;
                        }
                    }
                }
                if let Some(err_msg) = read_error {
                    state.telemetry.record(GatewayRequestRecord {
                        id: request_id,
                        timestamp_ms,
                        protocol: protocol.as_str().to_string(),
                        requested_model: plan.requested_model,
                        resolved_model: candidate.target_model.clone(),
                        group_id: plan.group_id,
                        group_name: plan.group_name,
                        provider_id: Some(provider_id),
                        provider_name: Some(provider_name),
                        status_code: StatusCode::BAD_GATEWAY.as_u16(),
                        ttft_ms: Some(ttft_ms),
                        duration_ms: started.elapsed().as_millis() as u64,
                        failover_count,
                        failover_chain,
                        stream: false,
                        translated: false,
                        sticky_hit,
                        input_tokens: None,
                        output_tokens: None,
                        cached_tokens: None,
                        estimated_cost_usd: None,
                        error: Some(err_msg.clone()),
                    });
                    return json_error(StatusCode::BAD_GATEWAY, &err_msg);
                }
                match aggregator.finish() {
                    Ok((agg_bytes, usage)) => {
                        let estimated_cost_usd =
                            estimate_cost_usd(provider, &candidate.target_model, &usage);
                        state.cache_ttl.observe(
                            &provider_id,
                            session_key.as_deref(),
                            usage.input_tokens,
                            usage.cached_tokens,
                        );
                        state.telemetry.record(GatewayRequestRecord {
                            id: request_id,
                            timestamp_ms,
                            protocol: protocol.as_str().to_string(),
                            requested_model: plan.requested_model,
                            resolved_model: candidate.target_model.clone(),
                            group_id: plan.group_id,
                            group_name: plan.group_name,
                            provider_id: Some(provider_id),
                            provider_name: Some(provider_name),
                            status_code: status_u16,
                            ttft_ms: Some(ttft_ms),
                            duration_ms: started.elapsed().as_millis() as u64,
                            failover_count,
                            failover_chain,
                            stream: false,
                            translated: false,
                            sticky_hit,
                            input_tokens: usage.input_tokens,
                            output_tokens: usage.output_tokens,
                            cached_tokens: usage.cached_tokens,
                            estimated_cost_usd,
                            error: None,
                        });
                        return builder.body(Body::from(agg_bytes)).unwrap_or_else(|_| {
                            json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建聚合响应失败")
                        });
                    }
                    Err(err_msg) => {
                        return json_error(StatusCode::BAD_GATEWAY, &err_msg);
                    }
                }
            }
        }

        if let Some(buffered_resp) = buffered_stream_resp {
            // 流式透传或跨协议流式翻译：边读边吐（含 15s SSE 心跳保活），在流结束时落盘耗时、Token 与估算费用。
            let telemetry = Arc::clone(&state.telemetry);
            let cache_ttl = Arc::clone(&state.cache_ttl);
            let session_key_for_cache = session_key.clone();
            let provider_snapshot = provider.clone();
            let resolved_model_for_cost = candidate.target_model.clone();
            let record_base = GatewayRequestRecord {
                id: request_id,
                timestamp_ms,
                protocol: protocol.as_str().to_string(),
                requested_model: plan.requested_model,
                resolved_model: candidate.target_model.clone(),
                group_id: plan.group_id,
                group_name: plan.group_name,
                provider_id: Some(provider_id),
                provider_name: Some(provider_name),
                status_code: status_u16,
                ttft_ms: Some(ttft_ms),
                duration_ms: ttft_ms,
                failover_count,
                failover_chain,
                stream: true,
                translated: is_translated,
                sticky_hit,
                input_tokens: None,
                output_tokens: None,
                cached_tokens: None,
                estimated_cost_usd: None,
                error: None,
            };

            if translation == TranslationDirection::AnthropicToOpenAi {
                let translator =
                    OpenAiToAnthropicSseTranslator::new(if !requested_model.is_empty() {
                        requested_model.clone()
                    } else {
                        candidate.target_model.clone()
                    });
                let body_stream = stream::unfold(
                    (
                        buffered_resp,
                        translator,
                        Some((record_base, in_flight_guard)),
                        telemetry,
                        provider_snapshot,
                        resolved_model_for_cost,
                        started,
                    ),
                    |(
                        mut resp,
                        mut translator,
                        mut record_opt,
                        telemetry,
                        provider_snap,
                        cost_model,
                        started,
                    )| async move {
                        loop {
                            match resp.next_chunk_or_keepalive().await {
                                StreamReadOutcome::Chunk(chunk) => {
                                    let out = translator.feed(&chunk);
                                    if out.is_empty() {
                                        continue;
                                    }
                                    return Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from(out)),
                                        (
                                            resp,
                                            translator,
                                            record_opt,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                                StreamReadOutcome::Keepalive => {
                                    return Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from_static(
                                            b": keepalive\n\n",
                                        )),
                                        (
                                            resp,
                                            translator,
                                            record_opt,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                                StreamReadOutcome::Eof => {
                                    let (tail, usage) = translator.finish();
                                    if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                        rec.duration_ms = started.elapsed().as_millis() as u64;
                                        rec.input_tokens = usage.input_tokens;
                                        rec.output_tokens = usage.output_tokens;
                                        rec.cached_tokens = usage.cached_tokens;
                                        rec.estimated_cost_usd =
                                            estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                        telemetry.record(rec);
                                    }
                                    if !tail.is_empty() {
                                        return Some((
                                            Ok::<Bytes, std::io::Error>(Bytes::from(tail)),
                                            (
                                                resp,
                                                translator,
                                                None,
                                                telemetry,
                                                provider_snap,
                                                cost_model,
                                                started,
                                            ),
                                        ));
                                    }
                                    return None;
                                }
                                StreamReadOutcome::Error(err) => {
                                    let (_, usage) = translator.finish();
                                    if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                        rec.duration_ms = started.elapsed().as_millis() as u64;
                                        rec.input_tokens = usage.input_tokens;
                                        rec.output_tokens = usage.output_tokens;
                                        rec.cached_tokens = usage.cached_tokens;
                                        rec.estimated_cost_usd =
                                            estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                        rec.error = Some(format!("流式读取中断: {err}"));
                                        telemetry.record(rec);
                                    }
                                    return Some((
                                        Err(std::io::Error::other(err)),
                                        (
                                            resp,
                                            translator,
                                            None,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                            }
                        }
                    },
                );
                return builder
                    .body(Body::from_stream(body_stream))
                    .unwrap_or_else(|_| {
                        json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建跨协议流式响应失败")
                    });
            }

            if translation == TranslationDirection::OpenAiToAnthropic {
                let translator =
                    AnthropicToOpenAiSseTranslator::new(if !requested_model.is_empty() {
                        requested_model.clone()
                    } else {
                        candidate.target_model.clone()
                    });
                let body_stream = stream::unfold(
                    (
                        buffered_resp,
                        translator,
                        Some((record_base, in_flight_guard)),
                        telemetry,
                        provider_snapshot,
                        resolved_model_for_cost,
                        started,
                    ),
                    |(
                        mut resp,
                        mut translator,
                        mut record_opt,
                        telemetry,
                        provider_snap,
                        cost_model,
                        started,
                    )| async move {
                        loop {
                            match resp.next_chunk_or_keepalive().await {
                                StreamReadOutcome::Chunk(chunk) => {
                                    let out = translator.feed(&chunk);
                                    if out.is_empty() {
                                        continue;
                                    }
                                    return Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from(out)),
                                        (
                                            resp,
                                            translator,
                                            record_opt,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                                StreamReadOutcome::Keepalive => {
                                    return Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from_static(
                                            b": keepalive\n\n",
                                        )),
                                        (
                                            resp,
                                            translator,
                                            record_opt,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                                StreamReadOutcome::Eof => {
                                    let (tail, usage) = translator.finish();
                                    if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                        rec.duration_ms = started.elapsed().as_millis() as u64;
                                        rec.input_tokens = usage.input_tokens;
                                        rec.output_tokens = usage.output_tokens;
                                        rec.cached_tokens = usage.cached_tokens;
                                        rec.estimated_cost_usd =
                                            estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                        telemetry.record(rec);
                                    }
                                    if !tail.is_empty() {
                                        return Some((
                                            Ok::<Bytes, std::io::Error>(Bytes::from(tail)),
                                            (
                                                resp,
                                                translator,
                                                None,
                                                telemetry,
                                                provider_snap,
                                                cost_model,
                                                started,
                                            ),
                                        ));
                                    }
                                    return None;
                                }
                                StreamReadOutcome::Error(err) => {
                                    let (_, usage) = translator.finish();
                                    if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                        rec.duration_ms = started.elapsed().as_millis() as u64;
                                        rec.input_tokens = usage.input_tokens;
                                        rec.output_tokens = usage.output_tokens;
                                        rec.cached_tokens = usage.cached_tokens;
                                        rec.estimated_cost_usd =
                                            estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                        rec.error = Some(format!("流式读取中断: {err}"));
                                        telemetry.record(rec);
                                    }
                                    return Some((
                                        Err(std::io::Error::other(err)),
                                        (
                                            resp,
                                            translator,
                                            None,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                            }
                        }
                    },
                );
                return builder
                    .body(Body::from_stream(body_stream))
                    .unwrap_or_else(|_| {
                        json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建跨协议流式响应失败")
                    });
            }

            if translation == TranslationDirection::ResponsesToOpenAiChat {
                let translator =
                    ChatToResponsesSseTranslator::new(if !requested_model.is_empty() {
                        requested_model.clone()
                    } else {
                        candidate.target_model.clone()
                    });
                let body_stream = stream::unfold(
                    (
                        buffered_resp,
                        translator,
                        Some((record_base, in_flight_guard)),
                        telemetry,
                        provider_snapshot,
                        resolved_model_for_cost,
                        started,
                    ),
                    |(
                        mut resp,
                        mut translator,
                        mut record_opt,
                        telemetry,
                        provider_snap,
                        cost_model,
                        started,
                    )| async move {
                        loop {
                            match resp.next_chunk_or_keepalive().await {
                                StreamReadOutcome::Chunk(chunk) => {
                                    let out = translator.feed(&chunk);
                                    if out.is_empty() {
                                        continue;
                                    }
                                    return Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from(out)),
                                        (
                                            resp,
                                            translator,
                                            record_opt,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                                StreamReadOutcome::Keepalive => {
                                    return Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from_static(
                                            b": keepalive\n\n",
                                        )),
                                        (
                                            resp,
                                            translator,
                                            record_opt,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                                StreamReadOutcome::Eof => {
                                    let (tail, usage) = translator.finish();
                                    if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                        rec.duration_ms = started.elapsed().as_millis() as u64;
                                        rec.input_tokens = usage.input_tokens;
                                        rec.output_tokens = usage.output_tokens;
                                        rec.cached_tokens = usage.cached_tokens;
                                        rec.estimated_cost_usd =
                                            estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                        telemetry.record(rec);
                                    }
                                    if !tail.is_empty() {
                                        return Some((
                                            Ok::<Bytes, std::io::Error>(Bytes::from(tail)),
                                            (
                                                resp,
                                                translator,
                                                None,
                                                telemetry,
                                                provider_snap,
                                                cost_model,
                                                started,
                                            ),
                                        ));
                                    }
                                    return None;
                                }
                                StreamReadOutcome::Error(err) => {
                                    let (_, usage) = translator.finish();
                                    if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                        rec.duration_ms = started.elapsed().as_millis() as u64;
                                        rec.input_tokens = usage.input_tokens;
                                        rec.output_tokens = usage.output_tokens;
                                        rec.cached_tokens = usage.cached_tokens;
                                        rec.estimated_cost_usd =
                                            estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                        rec.error = Some(format!("流式读取中断: {err}"));
                                        telemetry.record(rec);
                                    }
                                    return Some((
                                        Err(std::io::Error::other(err)),
                                        (
                                            resp,
                                            translator,
                                            None,
                                            telemetry,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                            }
                        }
                    },
                );
                return builder
                    .body(Body::from_stream(body_stream))
                    .unwrap_or_else(|_| {
                        json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建跨协议流式响应失败")
                    });
            }

            if translation == TranslationDirection::GeminiToOpenAiChat {
                let translator = OpenAiToGeminiSseTranslator::new();
                let body_stream = stream::unfold(
                    (
                        buffered_resp,
                        translator,
                        Some((record_base, in_flight_guard)),
                        telemetry,
                        cache_ttl,
                        session_key_for_cache,
                        provider_snapshot,
                        resolved_model_for_cost,
                        started,
                    ),
                    |(
                        mut resp,
                        mut translator,
                        mut record_opt,
                        telemetry,
                        cache_ttl,
                        session_key_opt,
                        provider_snap,
                        cost_model,
                        started,
                    )| async move {
                        loop {
                            match resp.next_chunk_or_keepalive().await {
                                StreamReadOutcome::Chunk(chunk) => {
                                    let out = translator.feed(&chunk);
                                    if out.is_empty() {
                                        continue;
                                    }
                                    return Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from(out)),
                                        (
                                            resp,
                                            translator,
                                            record_opt,
                                            telemetry,
                                            cache_ttl,
                                            session_key_opt,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                                StreamReadOutcome::Keepalive => {
                                    return Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from_static(
                                            b": keepalive\n\n",
                                        )),
                                        (
                                            resp,
                                            translator,
                                            record_opt,
                                            telemetry,
                                            cache_ttl,
                                            session_key_opt,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                                StreamReadOutcome::Eof => {
                                    let (tail, usage) = translator.finish();
                                    if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                        rec.duration_ms = started.elapsed().as_millis() as u64;
                                        rec.input_tokens = usage.input_tokens;
                                        rec.output_tokens = usage.output_tokens;
                                        rec.cached_tokens = usage.cached_tokens;
                                        rec.estimated_cost_usd =
                                            estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                        cache_ttl.observe(
                                            &provider_snap.identity.id,
                                            session_key_opt.as_deref(),
                                            usage.input_tokens,
                                            usage.cached_tokens,
                                        );
                                        telemetry.record(rec);
                                    }
                                    if !tail.is_empty() {
                                        return Some((
                                            Ok::<Bytes, std::io::Error>(Bytes::from(tail)),
                                            (
                                                resp,
                                                translator,
                                                None,
                                                telemetry,
                                                cache_ttl,
                                                session_key_opt,
                                                provider_snap,
                                                cost_model,
                                                started,
                                            ),
                                        ));
                                    }
                                    return None;
                                }
                                StreamReadOutcome::Error(err) => {
                                    let (_, usage) = translator.finish();
                                    if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                        rec.duration_ms = started.elapsed().as_millis() as u64;
                                        rec.input_tokens = usage.input_tokens;
                                        rec.output_tokens = usage.output_tokens;
                                        rec.cached_tokens = usage.cached_tokens;
                                        rec.estimated_cost_usd =
                                            estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                        rec.error = Some(format!("流式读取中断: {err}"));
                                        telemetry.record(rec);
                                    }
                                    return Some((
                                        Err(std::io::Error::other(err)),
                                        (
                                            resp,
                                            translator,
                                            None,
                                            telemetry,
                                            cache_ttl,
                                            session_key_opt,
                                            provider_snap,
                                            cost_model,
                                            started,
                                        ),
                                    ));
                                }
                            }
                        }
                    },
                );
                return builder
                    .body(Body::from_stream(body_stream))
                    .unwrap_or_else(|_| {
                        json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建跨协议流式响应失败")
                    });
            }

            let tracker = SseUsageTracker::new(effective_protocol);
            let body_stream = stream::unfold(
                (
                    buffered_resp,
                    tracker,
                    Some((record_base, in_flight_guard)),
                    telemetry,
                    cache_ttl,
                    session_key_for_cache,
                    provider_snapshot,
                    resolved_model_for_cost,
                    started,
                ),
                |(
                    mut resp,
                    mut tracker,
                    mut record_opt,
                    telemetry,
                    cache_ttl,
                    session_key_opt,
                    provider_snap,
                    cost_model,
                    started,
                )| async move {
                    match resp.next_chunk_or_keepalive().await {
                        StreamReadOutcome::Chunk(chunk) => {
                            tracker.feed(&chunk);
                            Some((
                                Ok::<Bytes, std::io::Error>(chunk),
                                (
                                    resp,
                                    tracker,
                                    record_opt,
                                    telemetry,
                                    cache_ttl,
                                    session_key_opt,
                                    provider_snap,
                                    cost_model,
                                    started,
                                ),
                            ))
                        }
                        StreamReadOutcome::Keepalive => Some((
                            Ok::<Bytes, std::io::Error>(Bytes::from_static(b": keepalive\n\n")),
                            (
                                resp,
                                tracker,
                                record_opt,
                                telemetry,
                                cache_ttl,
                                session_key_opt,
                                provider_snap,
                                cost_model,
                                started,
                            ),
                        )),
                        StreamReadOutcome::Eof => {
                            let usage = tracker.finish();
                            if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                rec.duration_ms = started.elapsed().as_millis() as u64;
                                rec.input_tokens = usage.input_tokens;
                                rec.output_tokens = usage.output_tokens;
                                rec.cached_tokens = usage.cached_tokens;
                                rec.estimated_cost_usd =
                                    estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                cache_ttl.observe(
                                    &provider_snap.identity.id,
                                    session_key_opt.as_deref(),
                                    usage.input_tokens,
                                    usage.cached_tokens,
                                );
                                telemetry.record(rec);
                            }
                            None
                        }
                        StreamReadOutcome::Error(err) => {
                            let usage = tracker.finish();
                            if let Some((mut rec, _in_flight_guard)) = record_opt.take() {
                                rec.duration_ms = started.elapsed().as_millis() as u64;
                                rec.input_tokens = usage.input_tokens;
                                rec.output_tokens = usage.output_tokens;
                                rec.cached_tokens = usage.cached_tokens;
                                rec.estimated_cost_usd =
                                    estimate_cost_usd(&provider_snap, &cost_model, &usage);
                                rec.error = Some(format!("流式读取中断: {err}"));
                                telemetry.record(rec);
                            }
                            Some((
                                Err(std::io::Error::other(err)),
                                (
                                    resp,
                                    tracker,
                                    None,
                                    telemetry,
                                    cache_ttl,
                                    session_key_opt,
                                    provider_snap,
                                    cost_model,
                                    started,
                                ),
                            ))
                        }
                    }
                },
            );

            return builder
                .body(Body::from_stream(body_stream))
                .unwrap_or_else(|_| {
                    json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建流式响应失败")
                });
        }

        let raw_bytes = match pre_read_error_body {
            Some(bytes) => bytes,
            None => match response_opt.take().expect("response present").bytes().await {
                Ok(bytes) => bytes,
                Err(err) => {
                    let err_msg = format!("读取上游响应体失败: {err}");
                    state.telemetry.record(GatewayRequestRecord {
                        id: request_id,
                        timestamp_ms,
                        protocol: protocol.as_str().to_string(),
                        requested_model: plan.requested_model,
                        resolved_model: candidate.target_model.clone(),
                        group_id: plan.group_id,
                        group_name: plan.group_name,
                        provider_id: Some(provider_id),
                        provider_name: Some(provider_name),
                        status_code: StatusCode::BAD_GATEWAY.as_u16(),
                        ttft_ms: Some(ttft_ms),
                        duration_ms: started.elapsed().as_millis() as u64,
                        failover_count,
                        failover_chain,
                        stream: false,
                        translated: is_translated,
                        sticky_hit,
                        input_tokens: None,
                        output_tokens: None,
                        cached_tokens: None,
                        estimated_cost_usd: None,
                        error: Some(err_msg.clone()),
                    });
                    return json_error(StatusCode::BAD_GATEWAY, &err_msg);
                }
            },
        };

        let (final_bytes, usage) = if is_translated && status.is_success() {
            let translated = match translation {
                TranslationDirection::AnthropicToOpenAi => {
                    translate_openai_to_anthropic_response(&raw_bytes, &requested_model)
                }
                TranslationDirection::OpenAiToAnthropic => {
                    translate_anthropic_to_openai_response(&raw_bytes, &requested_model)
                }
                TranslationDirection::ResponsesToOpenAiChat => {
                    translate_chat_to_responses_response(&raw_bytes, &requested_model)
                }
                TranslationDirection::GeminiToOpenAiChat => {
                    translate_openai_to_gemini_response(&raw_bytes)
                }
                TranslationDirection::None => unreachable!(),
            };
            match translated {
                Ok((encoded, extracted)) => (Bytes::from(encoded), extracted),
                Err(err) => {
                    state.telemetry.record(GatewayRequestRecord {
                        id: request_id,
                        timestamp_ms,
                        protocol: protocol.as_str().to_string(),
                        requested_model: plan.requested_model,
                        resolved_model: candidate.target_model.clone(),
                        group_id: plan.group_id,
                        group_name: plan.group_name,
                        provider_id: Some(provider_id),
                        provider_name: Some(provider_name),
                        status_code: StatusCode::BAD_GATEWAY.as_u16(),
                        ttft_ms: Some(ttft_ms),
                        duration_ms: started.elapsed().as_millis() as u64,
                        failover_count,
                        failover_chain,
                        stream: false,
                        translated: true,
                        sticky_hit,
                        input_tokens: None,
                        output_tokens: None,
                        cached_tokens: None,
                        estimated_cost_usd: None,
                        error: Some(err.clone()),
                    });
                    return json_error(StatusCode::BAD_GATEWAY, &err);
                }
            }
        } else {
            let extracted = serde_json::from_slice::<Value>(&raw_bytes)
                .map(|val| extract_usage_from_value(effective_protocol, &val))
                .unwrap_or_default();
            (raw_bytes, extracted)
        };

        let estimated_cost_usd = estimate_cost_usd(provider, &candidate.target_model, &usage);
        if status.is_success() {
            state.cache_ttl.observe(
                &provider_id,
                session_key.as_deref(),
                usage.input_tokens,
                usage.cached_tokens,
            );
        }

        state.telemetry.record(GatewayRequestRecord {
            id: request_id,
            timestamp_ms,
            protocol: protocol.as_str().to_string(),
            requested_model: plan.requested_model,
            resolved_model: candidate.target_model.clone(),
            group_id: plan.group_id,
            group_name: plan.group_name,
            provider_id: Some(provider_id),
            provider_name: Some(provider_name),
            status_code: status_u16,
            ttft_ms: Some(ttft_ms),
            duration_ms: started.elapsed().as_millis() as u64,
            failover_count,
            failover_chain,
            stream: false,
            translated: is_translated,
            sticky_hit,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cached_tokens: usage.cached_tokens,
            estimated_cost_usd,
            error: if status.is_success() {
                None
            } else {
                Some(format!("上游返回 HTTP {status_u16}"))
            },
        });

        drop(in_flight_guard);
        return builder
            .body(Body::from(final_bytes))
            .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建响应失败"));
    }

    // 所有候选节点均尝试失败。
    if data.settings.gateway.failover.notify_on_failover {
        let settings_clone = data.settings.clone();
        let throttle_key = format!("gateway:outage:{last_target_model}");
        let chain_summary = failover_chain.join(" -> ");
        let title = format!("BalanceHub 本地网关全部节点失败：{last_target_model}");
        let body = format!(
            "模型 `{last_target_model}` 全部候选节点均转发失败。\n\n- 尝试链路：{chain_summary}\n- 最后错误：{last_error_message}"
        );
        tokio::spawn(async move {
            let _ = balancehub_core::services::notifications::send_throttled_system_notification(
                &settings_clone,
                &throttle_key,
                title,
                body,
            )
            .await;
        });
    }
    state.telemetry.record(GatewayRequestRecord {
        id: request_id,
        timestamp_ms,
        protocol: protocol.as_str().to_string(),
        requested_model: plan.requested_model,
        resolved_model: last_target_model,
        group_id: plan.group_id,
        group_name: plan.group_name,
        provider_id: last_provider_id,
        provider_name: last_provider_name,
        status_code: last_status.as_u16(),
        ttft_ms: None,
        duration_ms: started.elapsed().as_millis() as u64,
        failover_count: failover_chain.len().saturating_sub(1) as u8,
        failover_chain,
        stream: is_stream,
        translated: false,
        sticky_hit: false,
        input_tokens: None,
        output_tokens: None,
        cached_tokens: None,
        estimated_cost_usd: None,
        error: Some(last_error_message.clone()),
    });

    if let Some(body) = last_error_body {
        let mut builder = Response::builder().status(last_status);
        if let Some(ct) = last_error_content_type {
            builder = builder.header("content-type", ct);
        }
        return builder
            .body(Body::from(body))
            .unwrap_or_else(|_| json_error(last_status, &last_error_message));
    }
    json_error(last_status, &last_error_message)
}

/// 从上游 429 响应中解析 `Retry-After`（数值秒，支持整数或小数），范围裁剪至 3..=900 秒。
fn parse_retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if raw.is_empty() {
        return None;
    }
    let parsed = raw.parse::<f64>().ok()?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return None;
    }
    Some((parsed.ceil() as u64).clamp(3, 900))
}

fn json_error(status: StatusCode, message: &str) -> Response {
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
