use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    middleware,
    response::Response,
    routing::{get, post},
    Router,
};
use balancehub_core::{
    models::{GatewayBudgetAction, GatewayRequestRecord, GatewayUpstreamProtocol},
    state::CoreState,
    util::unix_millis,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{atomic::AtomicU64, Arc},
    time::Instant,
};

use crate::{
    catalog::{
        cors_middleware, get_group_model, get_model, health, is_local_auth_valid,
        is_local_auth_valid_with_query, json_error, list_gemini_models, list_group_gemini_models,
        list_group_models, list_models, unauthorized_response,
    },
    intent::should_offload_to_lightweight,
    masking::{mask_request_body, PromptMaskSession},
    router::{resolve_model_alias, select_candidates},
    session::{estimate_anthropic_input_tokens, estimate_gemini_input_tokens, extract_session_key},
    stream_aggregate::{
        upgrade_anthropic_request_to_stream, upgrade_chat_request_to_stream,
        AnthropicSseAggregator, OpenAiSseAggregator, StreamAggregator,
    },
    streaming::{
        build_passthrough_sse_body, build_translated_sse_body, BufferedUpstreamResponse,
        ChainedSseTranslator, SseStreamContext, StreamReadOutcome,
    },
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
        detect_fake_200_non_stream_body, detect_fake_200_stream_error,
        ensure_prompt_caching_beta_header, parse_retry_after_from_body, parse_retry_after_secs,
        prepare_passthrough_body, resolve_gemini_count_tokens_url, resolve_gemini_upstream_url,
        resolve_upstream_api_key, resolve_upstream_url, GatewayProtocol, UpstreamFailureKind,
    },
    usage::{estimate_cache_saved_usd, estimate_cost_usd, extract_usage_from_value},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TranslationDirection {
    None,
    AnthropicToOpenAi,
    OpenAiToAnthropic,
    ResponsesToOpenAiChat,
    ResponsesToAnthropic,
    GeminiToOpenAiChat,
    GeminiToAnthropic,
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

enum GeminiEndpointAction {
    Generate { model: String, is_stream: bool },
    CountTokens { model: String },
}

fn parse_gemini_model_action(model_action: &str) -> Option<GeminiEndpointAction> {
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

async fn handle_gemini_generate(
    State(state): State<GatewayAppState>,
    Path(model_action): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match parse_gemini_model_action(&model_action) {
        Some(GeminiEndpointAction::Generate { model, is_stream }) => {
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
        Some(GeminiEndpointAction::CountTokens { model }) => {
            forward_gemini_count_tokens(
                state,
                headers,
                body,
                model,
                None,
                query.get("key").cloned(),
            )
            .await
        }
        None => json_error(
            StatusCode::NOT_FOUND,
            "不支持的 Gemini 端点动作（支持 :generateContent、:streamGenerateContent 与 :countTokens）",
        ),
    }
}

async fn handle_group_gemini_generate(
    State(state): State<GatewayAppState>,
    Path((group_id, model_action)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match parse_gemini_model_action(&model_action) {
        Some(GeminiEndpointAction::Generate { model, is_stream }) => {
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
        Some(GeminiEndpointAction::CountTokens { model }) => {
            forward_gemini_count_tokens(
                state,
                headers,
                body,
                model,
                Some(group_id),
                query.get("key").cloned(),
            )
            .await
        }
        None => json_error(
            StatusCode::NOT_FOUND,
            "不支持的 Gemini 端点动作（支持 :generateContent、:streamGenerateContent 与 :countTokens）",
        ),
    }
}

/// 兼容 Gemini CLI / Google GenAI SDK 的 `/v1beta/models/{model}:countTokens`：
/// 优先透传原生 Gemini 节点，跨协议或上游不支持时自动回退至本地确定性估算。
async fn forward_gemini_count_tokens(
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
        UpstreamFailureKind::UpstreamLimitExceeded | UpstreamFailureKind::ClientNonRetryable => {
            return;
        }
    };

    if kind == UpstreamFailureKind::ModelUnavailable {
        // 单模型缺渠道仅做 (节点, 模型) 级短冷却，不影响该站点其他模型和粘性会话。
        state.cooldowns.record_model_failure(
            provider_id,
            target_model,
            cooldown_secs,
            reason.clone(),
        );
    } else if kind == UpstreamFailureKind::RateLimited && retry_after_secs.is_some() {
        state
            .cooldowns
            .record_exact_cooldown(provider_id, cooldown_secs, reason.clone());
        state.sticky_sessions.invalidate_provider(provider_id);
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
                    intent_offloaded: false,
                    input_tokens: None,
                    output_tokens: None,
                    cached_tokens: None,
                    estimated_cost_usd: None,
                    cache_saved_usd: None,
                    error: Some(error.clone()),
                });
                return json_error(StatusCode::TOO_MANY_REQUESTS, &error);
            }
        }
    }

    let (body, mask_session): (Bytes, Option<PromptMaskSession>) =
        if data.settings.gateway.failover.prompt_masking {
            match mask_request_body(&body) {
                Some((masked, session)) => (Bytes::from(masked), Some(session)),
                None => (body, None),
            }
        } else {
            (body, None)
        };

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

    let mut plan = select_candidates(
        &data,
        &requested_model,
        &state.cooldowns,
        Some(&state.concurrency),
        Some(&state.rpm),
        &state.rr_counter,
        sticky_provider_id.as_deref(),
        forced_group_id.as_deref(),
    );

    let mut group_budget_warning = false;
    let mut intent_offloaded = false;
    let mut offloaded_model_name: Option<String> = None;

    if let Some(group) = plan.group_id.as_deref().and_then(|gid| {
        data.settings
            .gateway
            .routing_groups
            .iter()
            .find(|g| g.id == gid)
    }) {
        // 单路由组 24 小时滚动预算护栏（复用全局 budget_action：仅告警提醒或 429 熔断拦截）。
        if let Some(group_limit) = group
            .daily_budget_usd
            .filter(|limit| limit.is_finite() && *limit > 0.0)
        {
            let group_spent_24h = state.telemetry.rolling_24h_group_cost_usd(&group.id);
            if group_spent_24h >= group_limit {
                group_budget_warning = true;
                let group_label = if group.name.trim().is_empty() {
                    group.id.clone()
                } else {
                    group.name.clone()
                };
                if data.settings.gateway.failover.notify_on_failover {
                    let settings_clone = data.settings.clone();
                    let throttle_key = format!("gateway:group-budget:{}", group.id);
                    let title = format!("BalanceHub 路由组「{group_label}」触发 24h 预算上限");
                    let body = format!(
                        "路由组 **{group_label}** 近 24 小时估算消费 **${group_spent_24h:.4}** 已达到上限 **${group_limit:.2}**（动作：{}）。",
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
                        let _ = balancehub_core::services::notifications::send_throttled_system_notification(
                            &settings_clone,
                            &throttle_key,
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
                        "路由组「{group_label}」已触发 24 小时预算上限（已消费 ${group_spent_24h:.4} / 上限 ${group_limit:.2}），可在路由组中调高预算或切为仅告警"
                    );
                    state.telemetry.record(GatewayRequestRecord {
                        id: request_id,
                        timestamp_ms,
                        protocol: protocol.as_str().to_string(),
                        requested_model: plan.requested_model,
                        resolved_model: plan.resolved_model,
                        group_id: Some(group.id.clone()),
                        group_name: Some(group_label),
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
                        intent_offloaded: false,
                        input_tokens: None,
                        output_tokens: None,
                        cached_tokens: None,
                        estimated_cost_usd: None,
                        cache_saved_usd: None,
                        error: Some(error.clone()),
                    });
                    return json_error(StatusCode::TOO_MANY_REQUESTS, &error);
                }
            }
        }

        // 借鉴 Magpie 意图分层路由：满足「无工具、无多模态、非深度思考、单/两轮短文本」时零延迟省钱分流。
        if let Some(lw_raw) = group
            .lightweight_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if should_offload_to_lightweight(
                &incoming_headers,
                parsed_body.as_ref(),
                protocol,
                &plan.resolved_model,
                lw_raw,
                group.lightweight_max_chars,
            ) {
                let offloaded_target = resolve_model_alias(&data.settings.gateway, lw_raw);
                let mut offloaded_plan = select_candidates(
                    &data,
                    &offloaded_target,
                    &state.cooldowns,
                    Some(&state.concurrency),
                    Some(&state.rpm),
                    &state.rr_counter,
                    sticky_provider_id.as_deref(),
                    Some(group.id.as_str()),
                );
                if !offloaded_plan.candidates.is_empty() {
                    offloaded_plan.requested_model = plan.requested_model.clone();
                    for cand in &mut offloaded_plan.candidates {
                        cand.target_model = offloaded_target.clone();
                    }
                    plan = offloaded_plan;
                    intent_offloaded = true;
                    offloaded_model_name = Some(offloaded_target);
                }
            }
        }
    }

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
            intent_offloaded,
            input_tokens: None,
            output_tokens: None,
            cached_tokens: None,
            estimated_cost_usd: None,
            cache_saved_usd: None,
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
            (GatewayProtocol::OpenAiResponses, GatewayUpstreamProtocol::AnthropicMessages) => {
                TranslationDirection::ResponsesToAnthropic
            }
            (GatewayProtocol::GeminiGenerate, GatewayUpstreamProtocol::OpenAiChat) => {
                TranslationDirection::GeminiToOpenAiChat
            }
            (GatewayProtocol::GeminiGenerate, GatewayUpstreamProtocol::AnthropicMessages) => {
                TranslationDirection::GeminiToAnthropic
            }
            _ => TranslationDirection::None,
        };
        let mut is_translated = translation != TranslationDirection::None;
        let mut effective_protocol = match translation {
            TranslationDirection::AnthropicToOpenAi
            | TranslationDirection::ResponsesToOpenAiChat
            | TranslationDirection::GeminiToOpenAiChat => GatewayProtocol::OpenAiChat,
            TranslationDirection::OpenAiToAnthropic
            | TranslationDirection::ResponsesToAnthropic
            | TranslationDirection::GeminiToAnthropic => GatewayProtocol::AnthropicMessages,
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
        let mut upstream_headers =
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
                    Ok(translated_body) => {
                        if translated_body
                            .windows(b"\"cache_control\"".len())
                            .any(|w| w == b"\"cache_control\"")
                        {
                            ensure_prompt_caching_beta_header(&mut upstream_headers);
                        }
                        translated_body
                    }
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
            TranslationDirection::ResponsesToAnthropic => {
                match translate_responses_to_chat_request(&body, &candidate.target_model).and_then(
                    |chat_body| {
                        translate_openai_to_anthropic_request(&chat_body, &candidate.target_model)
                    },
                ) {
                    Ok(translated_body) => {
                        if translated_body
                            .windows(b"\"cache_control\"".len())
                            .any(|w| w == b"\"cache_control\"")
                        {
                            ensure_prompt_caching_beta_header(&mut upstream_headers);
                        }
                        translated_body
                    }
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
            TranslationDirection::GeminiToAnthropic => {
                match translate_gemini_to_openai_request(&body, &candidate.target_model, is_stream)
                    .and_then(|chat_body| {
                        translate_openai_to_anthropic_request(&chat_body, &candidate.target_model)
                    }) {
                    Ok(translated_body) => {
                        if translated_body
                            .windows(b"\"cache_control\"".len())
                            .any(|w| w == b"\"cache_control\"")
                        {
                            ensure_prompt_caching_beta_header(&mut upstream_headers);
                        }
                        translated_body
                    }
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
            && translation == TranslationDirection::None
            && data.settings.gateway.failover.stream_for_non_stream
        {
            let upgraded = match protocol {
                GatewayProtocol::OpenAiChat => upgrade_chat_request_to_stream(&payload),
                GatewayProtocol::AnthropicMessages => upgrade_anthropic_request_to_stream(&payload),
                _ => None,
            };
            if let Some(upgraded) = upgraded {
                upstream_stream_aggregate = true;
                upgraded
            } else {
                payload
            }
        } else {
            payload
        };

        let response = match client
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
        let mut content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok());
        let mut response_opt = Some(response);
        let mut pre_read_error_body: Option<Bytes> = None;
        let mut auto_fallback_chat = false;

        // 当 Claude (/v1/messages)、Codex (/v1/responses) 或 Gemini 原生透传请求遇到上游未实现该端点
        // （405/501，或 404 且非 model_not_found/配额/限流等语义错误）时，
        // 自动在同一节点降级转译至 /v1/chat/completions，实现真正零配置兼容。
        if matches!(
            protocol,
            GatewayProtocol::AnthropicMessages
                | GatewayProtocol::OpenAiResponses
                | GatewayProtocol::GeminiGenerate
        ) && translation == TranslationDirection::None
            && matches!(status_u16, 404 | 405 | 501)
        {
            let mut should_fallback = true;
            if status_u16 == 404 {
                let probe_bytes = response_opt
                    .take()
                    .expect("response present")
                    .bytes()
                    .await
                    .unwrap_or_default();
                let probe_kind = classify_upstream_failure(404, &probe_bytes);
                if matches!(
                    probe_kind,
                    UpstreamFailureKind::ModelUnavailable
                        | UpstreamFailureKind::QuotaExhausted
                        | UpstreamFailureKind::RateLimited
                        | UpstreamFailureKind::AuthError
                ) {
                    should_fallback = false;
                }
                pre_read_error_body = Some(probe_bytes);
            }
            if should_fallback {
                let fallback_payload_res = match protocol {
                    GatewayProtocol::AnthropicMessages => {
                        translate_anthropic_to_openai_request(&body, &candidate.target_model)
                    }
                    GatewayProtocol::GeminiGenerate => translate_gemini_to_openai_request(
                        &body,
                        &candidate.target_model,
                        is_stream,
                    ),
                    GatewayProtocol::OpenAiResponses => {
                        translate_responses_to_chat_request(&body, &candidate.target_model)
                    }
                    _ => Err("不支持自动回退".to_string()),
                };
                if let Ok(fallback_payload) = fallback_payload_res {
                    let fallback_url = resolve_upstream_url(
                        &provider.identity.base_url,
                        GatewayProtocol::OpenAiChat,
                    );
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
                        status_u16 = fb_resp.status().as_u16();
                        content_type = fb_resp
                            .headers()
                            .get(reqwest::header::CONTENT_TYPE)
                            .and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok());
                        response_opt = Some(fb_resp);
                        pre_read_error_body = None;
                        translation = match protocol {
                            GatewayProtocol::AnthropicMessages => {
                                TranslationDirection::AnthropicToOpenAi
                            }
                            GatewayProtocol::GeminiGenerate => {
                                TranslationDirection::GeminiToOpenAiChat
                            }
                            GatewayProtocol::OpenAiResponses => {
                                TranslationDirection::ResponsesToOpenAiChat
                            }
                            _ => TranslationDirection::None,
                        };
                        is_translated = true;
                        effective_protocol = GatewayProtocol::OpenAiChat;
                        auto_fallback_chat = true;
                    }
                }
            }
        }

        let status = StatusCode::from_u16(status_u16).unwrap_or(StatusCode::BAD_GATEWAY);

        if !status.is_success() {
            let (err_bytes, retry_after_secs) =
                if let Some(cached_bytes) = pre_read_error_body.take() {
                    (cached_bytes, None)
                } else {
                    let err_resp = response_opt.take().expect("response present");
                    let retry_after = if matches!(status_u16, 429 | 503 | 529) {
                        parse_retry_after_secs(err_resp.headers())
                    } else {
                        None
                    };
                    (err_resp.bytes().await.unwrap_or_default(), retry_after)
                };
            let failure_kind = classify_upstream_failure(status_u16, &err_bytes);
            let retry_after_secs = retry_after_secs.or_else(|| {
                if failure_kind == UpstreamFailureKind::RateLimited {
                    parse_retry_after_from_body(&err_bytes)
                } else {
                    None
                }
            });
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
                    (UpstreamFailureKind::UpstreamLimitExceeded, _) => {
                        format!("HTTP {status_u16} (上下文/参数上限切换)")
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
                    UpstreamFailureKind::UpstreamLimitExceeded => {
                        format!("{provider_name}(超限切换)")
                    }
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
                    Some(BufferedUpstreamResponse::new(
                        Some(first_chunk),
                        stream_resp,
                    ))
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

        // 若为非流式成功响应，同样在提交前预读并校验正文（借鉴 Magpie Issue #3184）：
        // 拦截 0 字节空响应、Cloudflare/WAF 返回的 200 HTML 异常页，以及中转站假 200 JSON 错误包，
        // 自动冷却并无缝切换到下一健康节点。
        let mut pre_read_non_stream_body: Option<Bytes> = None;
        if status.is_success() && !response_is_stream {
            match response_opt.take().expect("response present").bytes().await {
                Ok(bytes) => {
                    if let Some((fake_kind, fake_reason)) = detect_fake_200_non_stream_body(&bytes)
                    {
                        let retry_after = if fake_kind == UpstreamFailureKind::RateLimited {
                            parse_retry_after_from_body(&bytes)
                        } else {
                            None
                        };
                        apply_upstream_cooldown(
                            &state,
                            &data,
                            &provider_id,
                            &provider_name,
                            &candidate.target_model,
                            fake_kind,
                            retry_after,
                            fake_reason.clone(),
                        );
                        failover_chain.push(format!("{provider_name}(假200异常)"));
                        last_status = StatusCode::BAD_GATEWAY;
                        last_error_message = format!("{provider_name} {fake_reason}");
                        last_error_body = if bytes.is_empty() { None } else { Some(bytes) };
                        last_error_content_type = content_type;
                        continue;
                    }
                    pre_read_non_stream_body = Some(bytes);
                }
                Err(err) => {
                    let reason = format!("读取上游响应体失败: {err}");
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
                    failover_chain.push(format!("{provider_name}(读体异常)"));
                    last_status = StatusCode::BAD_GATEWAY;
                    last_error_message = format!("{provider_name} {reason}");
                    last_error_body = None;
                    continue;
                }
            }
        }

        // 成功命中上游（或收到不可重试的客户端参数错误），记录健康态并提交响应。
        if status.is_success() {
            state
                .cooldowns
                .record_success(&provider_id, Some(&candidate.target_model));
            if let Some(key) = session_key.as_deref() {
                // 借鉴 Magpie Issue #9058：若原本绑定的粘性节点仍健康未冷却、仅因并发/RPM 短暂满载而溢出，
                // 则保留原节点粘性绑定以保护热 Prompt Cache；原节点已冷却或首次绑定时才写入新绑定。
                let preserve_existing_warm_pin = sticky_provider_id
                    .as_deref()
                    .filter(|pinned| *pinned != provider_id.as_str())
                    .is_some_and(|pinned| {
                        state
                            .cooldowns
                            .remaining_ms_for(pinned, &candidate.target_model)
                            .is_none()
                    });
                if !preserve_existing_warm_pin {
                    state
                        .sticky_sessions
                        .pin(key, &provider_id, sticky_ttl_secs);
                }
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
        if let Ok(v) = HeaderValue::from_str(&request_id) {
            builder = builder.header("x-balancehub-request-id", v);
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
        if group_budget_warning {
            builder = builder.header(
                "x-balancehub-group-budget-warning",
                HeaderValue::from_static("1"),
            );
        }
        if intent_offloaded {
            builder = builder.header(
                "x-balancehub-intent-offloaded",
                HeaderValue::from_static("1"),
            );
            if let Some(ref model_name) = offloaded_model_name {
                if let Ok(v) = HeaderValue::from_str(model_name) {
                    builder = builder.header("x-balancehub-offloaded-model", v);
                }
            }
        }
        if failover_count > 0 {
            if let Ok(v) = HeaderValue::from_str(&failover_count.to_string()) {
                builder = builder.header("x-balancehub-failovers", v);
            }
        }
        if let Some(ref session) = mask_session {
            if let Ok(v) = HeaderValue::from_str(&session.masked_count().to_string()) {
                builder = builder.header("x-balancehub-masked", v);
            }
        }

        if should_aggregate_stream {
            if let Some(mut buffered_resp) = buffered_stream_resp {
                let mut aggregator = match protocol {
                    GatewayProtocol::AnthropicMessages => StreamAggregator::Anthropic(
                        AnthropicSseAggregator::new(&candidate.target_model),
                    ),
                    _ => {
                        StreamAggregator::OpenAi(OpenAiSseAggregator::new(&candidate.target_model))
                    }
                };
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
                        intent_offloaded,
                        input_tokens: None,
                        output_tokens: None,
                        cached_tokens: None,
                        estimated_cost_usd: None,
                        cache_saved_usd: None,
                        error: Some(err_msg.clone()),
                    });
                    return json_error(StatusCode::BAD_GATEWAY, &err_msg);
                }
                match aggregator.finish() {
                    Ok((agg_bytes, usage)) => {
                        let estimated_cost_usd =
                            estimate_cost_usd(provider, &candidate.target_model, &usage);
                        let cache_saved_usd =
                            estimate_cache_saved_usd(provider, &candidate.target_model, &usage);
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
                            intent_offloaded,
                            input_tokens: usage.input_tokens,
                            output_tokens: usage.output_tokens,
                            cached_tokens: usage.cached_tokens,
                            estimated_cost_usd,
                            cache_saved_usd,
                            error: None,
                        });
                        let agg_bytes = match mask_session.as_ref() {
                            Some(session) => session.unmask_json_bytes(&agg_bytes),
                            None => agg_bytes,
                        };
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
            let stream_ctx = SseStreamContext {
                record_base: GatewayRequestRecord {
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
                    intent_offloaded,
                    input_tokens: None,
                    output_tokens: None,
                    cached_tokens: None,
                    estimated_cost_usd: None,
                    cache_saved_usd: None,
                    error: None,
                },
                in_flight_guard,
                telemetry: Arc::clone(&state.telemetry),
                cache_ttl: Arc::clone(&state.cache_ttl),
                session_key: session_key.clone(),
                provider_snapshot: provider.clone(),
                resolved_model_for_cost: candidate.target_model.clone(),
                started,
                mask_session: mask_session.clone(),
            };

            let display_model = if !requested_model.is_empty() {
                requested_model.clone()
            } else {
                candidate.target_model.clone()
            };
            let body = match translation {
                TranslationDirection::AnthropicToOpenAi => build_translated_sse_body(
                    buffered_resp,
                    OpenAiToAnthropicSseTranslator::new(display_model),
                    stream_ctx,
                ),
                TranslationDirection::OpenAiToAnthropic => build_translated_sse_body(
                    buffered_resp,
                    AnthropicToOpenAiSseTranslator::new(display_model),
                    stream_ctx,
                ),
                TranslationDirection::ResponsesToOpenAiChat => build_translated_sse_body(
                    buffered_resp,
                    ChatToResponsesSseTranslator::new(display_model),
                    stream_ctx,
                ),
                TranslationDirection::ResponsesToAnthropic => build_translated_sse_body(
                    buffered_resp,
                    ChainedSseTranslator::new(
                        AnthropicToOpenAiSseTranslator::new(display_model.clone()),
                        ChatToResponsesSseTranslator::new(display_model),
                    ),
                    stream_ctx,
                ),
                TranslationDirection::GeminiToOpenAiChat => build_translated_sse_body(
                    buffered_resp,
                    OpenAiToGeminiSseTranslator::new(),
                    stream_ctx,
                ),
                TranslationDirection::GeminiToAnthropic => build_translated_sse_body(
                    buffered_resp,
                    ChainedSseTranslator::new(
                        AnthropicToOpenAiSseTranslator::new(display_model),
                        OpenAiToGeminiSseTranslator::new(),
                    ),
                    stream_ctx,
                ),
                TranslationDirection::None => {
                    build_passthrough_sse_body(buffered_resp, effective_protocol, stream_ctx)
                }
            };

            return builder.body(body).unwrap_or_else(|_| {
                json_error(StatusCode::INTERNAL_SERVER_ERROR, "构建流式响应失败")
            });
        }

        let raw_bytes = match pre_read_error_body.or(pre_read_non_stream_body) {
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
                        intent_offloaded,
                        input_tokens: None,
                        output_tokens: None,
                        cached_tokens: None,
                        estimated_cost_usd: None,
                        cache_saved_usd: None,
                        error: Some(err_msg.clone()),
                    });
                    return json_error(StatusCode::BAD_GATEWAY, &err_msg);
                }
            },
        };

        let (final_bytes, usage) = if is_translated && status.is_success() {
            let translated =
                match translation {
                    TranslationDirection::AnthropicToOpenAi => {
                        translate_openai_to_anthropic_response(&raw_bytes, &requested_model)
                    }
                    TranslationDirection::OpenAiToAnthropic => {
                        translate_anthropic_to_openai_response(&raw_bytes, &requested_model)
                    }
                    TranslationDirection::ResponsesToOpenAiChat => {
                        translate_chat_to_responses_response(&raw_bytes, &requested_model)
                    }
                    TranslationDirection::ResponsesToAnthropic => {
                        translate_anthropic_to_openai_response(&raw_bytes, &requested_model)
                            .and_then(|(chat_bytes, anthropic_usage)| {
                                translate_chat_to_responses_response(&chat_bytes, &requested_model)
                                    .map(|(encoded, _)| (encoded, anthropic_usage))
                            })
                    }
                    TranslationDirection::GeminiToOpenAiChat => {
                        translate_openai_to_gemini_response(&raw_bytes)
                    }
                    TranslationDirection::GeminiToAnthropic => {
                        translate_anthropic_to_openai_response(&raw_bytes, &requested_model)
                            .and_then(|(chat_bytes, anthropic_usage)| {
                                translate_openai_to_gemini_response(&chat_bytes)
                                    .map(|(encoded, _)| (encoded, anthropic_usage))
                            })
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
                        intent_offloaded,
                        input_tokens: None,
                        output_tokens: None,
                        cached_tokens: None,
                        estimated_cost_usd: None,
                        cache_saved_usd: None,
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
        let cache_saved_usd = estimate_cache_saved_usd(provider, &candidate.target_model, &usage);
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
            intent_offloaded,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cached_tokens: usage.cached_tokens,
            estimated_cost_usd,
            cache_saved_usd,
            error: if status.is_success() {
                None
            } else {
                Some(format!("上游返回 HTTP {status_u16}"))
            },
        });

        let final_bytes = match mask_session.as_ref() {
            Some(session) => Bytes::from(session.unmask_json_bytes(&final_bytes)),
            None => final_bytes,
        };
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
    let err_request_id = request_id.clone();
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
        intent_offloaded,
        input_tokens: None,
        output_tokens: None,
        cached_tokens: None,
        estimated_cost_usd: None,
        cache_saved_usd: None,
        error: Some(last_error_message.clone()),
    });

    if let Some(body) = last_error_body {
        let mut builder = Response::builder().status(last_status);
        if let Ok(v) = HeaderValue::from_str(&err_request_id) {
            builder = builder.header("x-balancehub-request-id", v);
        }
        if let Some(ct) = last_error_content_type {
            builder = builder.header("content-type", ct);
        }
        return builder
            .body(Body::from(body))
            .unwrap_or_else(|_| json_error(last_status, &last_error_message));
    }
    let mut err_resp = json_error(last_status, &last_error_message);
    if let Ok(v) = HeaderValue::from_str(&err_request_id) {
        err_resp.headers_mut().insert("x-balancehub-request-id", v);
    }
    err_resp
}
