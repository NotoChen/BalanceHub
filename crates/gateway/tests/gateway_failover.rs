use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
    Json, Router,
};
use balancehub_core::{
    models::{
        AppData, AuthMode, GatewayConfig, GatewayFailoverPolicy, GatewayMember,
        GatewayRoutingGroup, GatewayRoutingStrategy, GatewayUpstreamProtocol, Provider,
        ProviderAuth, ProviderAutomation, ProviderCapabilities, ProviderCli, ProviderIdentity,
        ProviderModelPrice, ProviderNotification, ProviderPricingSource, ProviderProtocol,
        ProviderProxy, ProviderQuota, ProviderRuntime, ProviderStatus,
    },
    state::CoreState,
};
use balancehub_gateway::GatewayManager;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;

fn make_provider(id: &str, name: &str, base_url: &str, api_key: &str, available: f64) -> Provider {
    Provider {
        revision: 1,
        identity: ProviderIdentity {
            id: id.to_string(),
            name: name.to_string(),
            base_url: base_url.to_string(),
            protocol: ProviderProtocol::NewApi,
            remark: String::new(),
            display_name: String::new(),
            username: String::new(),
            user_id: String::new(),
            site_logo: String::new(),
            backup_urls: Vec::new(),
        },
        auth: ProviderAuth {
            mode: AuthMode::ApiKey,
            api_key: api_key.to_string(),
            ..ProviderAuth::default()
        },
        quota: ProviderQuota {
            available,
            used: 0.0,
            known: true,
            total_known: true,
            scope: Default::default(),
            unlimited: false,
            per_unit: 1.0,
            display_type: "USD".to_string(),
            currency_symbol: "$".to_string(),
            currency_exchange_rate: 1.0,
            group: String::new(),
            windows: Vec::new(),
        },
        capabilities: ProviderCapabilities::default(),
        cli: ProviderCli::default(),
        automation: ProviderAutomation {
            refresh_interval: 0,
            check_in_time: String::new(),
            check_in_method: Default::default(),
            auto_shield: false,
            turnstile_mode: Default::default(),
            last_synced_at: None,
            last_checked_in_at: None,
            last_check_in_user: String::new(),
            check_in_records: Vec::new(),
        },
        liveness: serde_json::from_value(json!({})).unwrap(),
        proxy: ProviderProxy {
            mode: Default::default(),
            url: String::new(),
        },
        notification: ProviderNotification {
            mode: Default::default(),
            channel_ids: Vec::new(),
        },
        runtime: ProviderRuntime {
            enabled: true,
            status: ProviderStatus::Ok,
            error_message: None,
            consecutive_failures: 0,
            cooldown_until: None,
            cooldown_reason: None,
            credential_rejected: false,
        },
        request: Default::default(),
        quota_spec: Default::default(),
        model_config: Default::default(),
    }
}

async fn spawn_mock_upstream(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://127.0.0.1:{}", addr.port())
}

#[tokio::test]
async fn gateway_fails_over_on_429_skips_zero_balance_and_streams_sse() {
    // 1. 节点 A：返回 429 限流
    let upstream_429 = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error": {"message": "rate limited"}})),
            )
        }),
    ))
    .await;

    // 2. 节点 B：余额为 0，应直接跳过不发起请求
    let upstream_zero = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": {"message": "should not be called"}})),
            )
        }),
    ))
    .await;

    // 3. 节点 C：正常返回 OpenAI JSON 和 Anthropic SSE
    let upstream_ok = spawn_mock_upstream(
        Router::new()
            .route(
                "/v1/chat/completions",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert_eq!(auth, "Bearer sk-backup-ok");
                    Json(json!({
                        "id": "chatcmpl-backup",
                        "model": body["model"],
                        "choices": [{"message": {"role": "assistant", "content": "hello from backup"}}],
                        "usage": {"prompt_tokens": 1000, "completion_tokens": 500}
                    }))
                }),
            )
            .route(
                "/v1/messages",
                post(|headers: HeaderMap| async move {
                    let api_key = headers
                        .get("x-api-key")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert_eq!(api_key, "sk-backup-ok");
                    let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":2000,\"cache_read_input_tokens\":500}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":400}}\n\ndata: [DONE]\n\n";
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                }),
            ),
    )
    .await;

    // 找一个空闲端口用于本地网关
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = probe.local_addr().unwrap().port();
    drop(probe);

    let mut data = AppData::default();
    data.settings.proxy_mode = balancehub_core::models::ProxyMode::NoProxy;
    let mut backup_provider =
        make_provider("p-ok", "BackupOK", &upstream_ok, "sk-backup-ok", 100.0);
    backup_provider.capabilities.pricing.mark_loaded(
        ProviderPricingSource::NewApi,
        std::collections::BTreeMap::from([(
            "gpt-5".to_string(),
            ProviderModelPrice {
                input: Some(2.0),
                output: Some(10.0),
                ..ProviderModelPrice::default()
            },
        )]),
        std::collections::BTreeMap::new(),
        String::new(),
        Default::default(),
    );
    data.providers = vec![
        make_provider("p-429", "Primary429", &upstream_429, "sk-primary", 50.0),
        make_provider("p-zero", "ZeroBalance", &upstream_zero, "sk-zero", 0.0),
        backup_provider,
    ];
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-test-secret".to_string(),
        default_group_id: Some("grp-main".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-main".to_string(),
            name: "主力测试池".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["*".to_string()],
            members: vec![
                GatewayMember {
                    provider_id: "p-429".to_string(),
                    api_key_local_id: None,
                    model_override: None,
                    upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                    enabled: true,
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "p-zero".to_string(),
                    api_key_local_id: None,
                    model_override: None,
                    upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                    enabled: true,
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "p-ok".to_string(),
                    api_key_local_id: None,
                    model_override: None,
                    upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                    enabled: true,
                    ..GatewayMember::default()
                },
            ],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            max_attempts: 3,
            cooldown_429_secs: 60,
            cooldown_5xx_secs: 30,
            connect_timeout_secs: 5,
            read_timeout_secs: 15,
            skip_zero_balance: true,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("网关应启动成功");
    assert!(status.running);

    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 鉴权失败应返回 401
    let unauth = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer wrong-key")
        .json(&json!({"model": "gpt-5", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 2. OpenAI 请求：主节点 429 -> 跳过零余额节点 -> 自动切到 BackupOK 成功
    let ok_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-test-secret")
        .json(&json!({"model": "gpt-5", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(
        ok_resp
            .headers()
            .get("x-balancehub-provider")
            .and_then(|v| v.to_str().ok()),
        Some("BackupOK")
    );
    assert_eq!(
        ok_resp
            .headers()
            .get("x-balancehub-failovers")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let payload: Value = ok_resp.json().await.unwrap();
    assert_eq!(
        payload["choices"][0]["message"]["content"],
        "hello from backup"
    );

    // 3. Primary429 此时已进入冷却，接下来的 Anthropic 流式请求应直接命中 BackupOK
    let stream_resp = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "bh-gw-test-secret")
        .json(&json!({"model": "claude-sonnet-4-5", "stream": true, "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(stream_resp.status(), StatusCode::OK);
    let text = stream_resp.text().await.unwrap();
    assert!(text.contains("message_start"));

    let latest_status = manager.status();
    assert_eq!(latest_status.total_requests, 2);
    assert_eq!(latest_status.success_requests, 2);
    assert_eq!(latest_status.failover_requests, 1);
    assert_eq!(latest_status.total_input_tokens, 3500);
    assert_eq!(latest_status.total_output_tokens, 900);
    assert_eq!(latest_status.total_cached_tokens, 500);
    assert!(latest_status.total_cost_usd > 0.006);
    assert_eq!(latest_status.active_cooldowns.len(), 1);
    assert_eq!(latest_status.active_cooldowns[0].provider_id, "p-429");

    let logs = manager.recent_logs(10);
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0].protocol, "anthropicMessages");
    assert_eq!(logs[0].input_tokens, Some(2500));
    assert_eq!(logs[0].output_tokens, Some(400));
    assert_eq!(logs[0].cached_tokens, Some(500));
    assert_eq!(logs[1].failover_count, 1);
    assert_eq!(logs[1].input_tokens, Some(1000));
    assert_eq!(logs[1].output_tokens, Some(500));
    assert!(logs[1].estimated_cost_usd.unwrap_or(0.0) > 0.006);

    manager.stop().await;
}

#[tokio::test]
async fn gateway_translates_anthropic_messages_to_openai_chat_streaming_and_non_streaming() {
    let openai_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(
                headers.get("authorization").and_then(|v| v.to_str().ok()),
                Some("Bearer sk-openai-only")
            );
            assert_eq!(body["model"], "deepseek-reasoner");
            if body["stream"].as_bool().unwrap_or(false) {
                let sse = concat!(
                    "data: {\"id\":\"chatcmpl-s1\",\"model\":\"deepseek-reasoner\",\"choices\":[{\"delta\":{\"reasoning_content\":\"think...\"}}]}\n\n",
                    "data: {\"id\":\"chatcmpl-s1\",\"model\":\"deepseek-reasoner\",\"choices\":[{\"delta\":{\"content\":\"done!\"}}]}\n\n",
                    "data: {\"id\":\"chatcmpl-s1\",\"model\":\"deepseek-reasoner\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":300,\"completion_tokens\":80}}\n\n",
                    "data: [DONE]\n\n"
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            } else {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": "chatcmpl-ns1",
                            "model": "deepseek-reasoner",
                            "choices": [{
                                "message": {
                                    "role": "assistant",
                                    "content": "translated reply"
                                },
                                "finish_reason": "stop"
                            }],
                            "usage": {"prompt_tokens": 120, "completion_tokens": 30}
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }
        }),
    ))
    .await;

    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = probe.local_addr().unwrap().port();
    drop(probe);

    let mut data = AppData::default();
    data.settings.proxy_mode = balancehub_core::models::ProxyMode::NoProxy;
    data.providers = vec![make_provider(
        "p-openai",
        "OpenAIOnly",
        &openai_upstream,
        "sk-openai-only",
        80.0,
    )];
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-xproto".to_string(),
        default_group_id: Some("grp-x".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-x".to_string(),
            name: "Claude跑DeepSeek".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["claude-*".to_string()],
            members: vec![GatewayMember {
                provider_id: "p-openai".to_string(),
                api_key_local_id: None,
                model_override: Some("deepseek-reasoner".to_string()),
                upstream_protocol: GatewayUpstreamProtocol::OpenAiChat,
                enabled: true,
                ..GatewayMember::default()
            }],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy::default(),
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 非流式 Anthropic 请求 -> OpenAI 上游 -> Anthropic JSON 响应
    let ns_resp = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "bh-gw-xproto")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 256,
            "system": "Be brief",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ns_resp.status(), StatusCode::OK);
    assert_eq!(
        ns_resp
            .headers()
            .get("x-balancehub-translated")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let ns_json: Value = ns_resp.json().await.unwrap();
    assert_eq!(ns_json["type"], "message");
    assert_eq!(ns_json["content"][0]["text"], "translated reply");
    assert_eq!(ns_json["usage"]["input_tokens"], 120);
    assert_eq!(ns_json["usage"]["output_tokens"], 30);

    // 2. 流式 Anthropic 请求 -> OpenAI SSE 上游 -> Anthropic SSE (thinking_delta + text_delta)
    let stream_resp = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "bh-gw-xproto")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 256,
            "stream": true,
            "messages": [{"role": "user", "content": "think"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stream_resp.status(), StatusCode::OK);
    let sse_text = stream_resp.text().await.unwrap();
    assert!(sse_text.contains("event: message_start"));
    assert!(sse_text.contains("thinking_delta"));
    assert!(sse_text.contains("text_delta"));
    assert!(sse_text.contains("event: message_stop"));

    let logs = manager.recent_logs(10);
    assert_eq!(logs.len(), 2);
    assert!(logs[0].translated);
    assert_eq!(logs[0].input_tokens, Some(300));
    assert_eq!(logs[0].output_tokens, Some(80));
    assert!(logs[1].translated);

    manager.stop().await;
}

#[tokio::test]
async fn gateway_translates_openai_chat_to_anthropic_messages_and_previews_route() {
    let anthropic_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/messages",
        post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(
                headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                Some("sk-anthropic-only")
            );
            assert_eq!(body["model"], "claude-sonnet-4-5");
            assert_eq!(body["system"], "Be terse");
            if body["stream"].as_bool().unwrap_or(false) {
                let sse = concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":400,\"cache_read_input_tokens\":100}}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello codex\"}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"run_cmd\",\"input\":{}}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"cmd\\\":\\\"ls\\\"}\"}}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":90}}\n\n",
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            } else {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": "msg_ns_1",
                            "type": "message",
                            "role": "assistant",
                            "model": "claude-sonnet-4-5",
                            "content": [{"type": "text", "text": "from claude"}],
                            "stop_reason": "end_turn",
                            "usage": {"input_tokens": 150, "output_tokens": 40}
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }
        }),
    ))
    .await;

    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = probe.local_addr().unwrap().port();
    drop(probe);

    let mut data = AppData::default();
    data.settings.proxy_mode = balancehub_core::models::ProxyMode::NoProxy;
    let mut anth_provider = make_provider(
        "p-anth",
        "AnthropicRelay",
        &anthropic_upstream,
        "sk-anthropic-only",
        60.0,
    );
    anth_provider.capabilities.available_models = vec!["claude-sonnet-4-5".to_string()];
    data.providers = vec![anth_provider];
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-rev".to_string(),
        default_group_id: Some("grp-rev".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-rev".to_string(),
            name: "Codex跑Claude".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["claude-*".to_string()],
            members: vec![GatewayMember {
                provider_id: "p-anth".to_string(),
                api_key_local_id: None,
                model_override: None,
                upstream_protocol: GatewayUpstreamProtocol::AnthropicMessages,
                enabled: true,
                ..GatewayMember::default()
            }],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: vec![balancehub_core::models::GatewayModelAlias {
            from: "codex-default".to_string(),
            to: "claude-sonnet-4-5".to_string(),
        }],
        failover: GatewayFailoverPolicy::default(),
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.unwrap();

    // 1. 路由预演应解析别名并标出跨协议转换
    let preview = manager.preview_route("codex-default", Some("openaiChat"));
    assert_eq!(preview.resolved_model, "claude-sonnet-4-5");
    assert_eq!(preview.group_name.as_deref(), Some("Codex跑Claude"));
    assert_eq!(preview.candidates.len(), 1);
    assert!(preview.candidates[0].will_translate);

    // 2. 连通性自测应返回 ok 且汇聚模型
    let health = manager.probe_health().await;
    assert!(health.ok);
    assert!(health.model_count >= 2);

    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 3. 非流式 OpenAI Chat 请求 -> Anthropic 上游 -> OpenAI JSON 响应
    let ns_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-rev")
        .json(&json!({
            "model": "codex-default",
            "messages": [
                {"role": "system", "content": "Be terse"},
                {"role": "user", "content": "ping"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ns_resp.status(), StatusCode::OK);
    let ns_json: Value = ns_resp.json().await.unwrap();
    assert_eq!(ns_json["choices"][0]["message"]["content"], "from claude");
    assert_eq!(ns_json["usage"]["prompt_tokens"], 150);
    assert_eq!(ns_json["usage"]["completion_tokens"], 40);

    // 4. 流式 OpenAI Chat 请求 -> Anthropic SSE -> OpenAI SSE（含文本、tool_calls 与 usage）
    let s_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-rev")
        .json(&json!({
            "model": "codex-default",
            "stream": true,
            "messages": [
                {"role": "system", "content": "Be terse"},
                {"role": "user", "content": "list files"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(s_resp.status(), StatusCode::OK);
    let sse = s_resp.text().await.unwrap();
    assert!(sse.contains("hello codex"));
    assert!(sse.contains("run_cmd"));
    assert!(sse.contains("tool_calls"));
    assert!(sse.contains("data: [DONE]"));

    let logs = manager.recent_logs(10);
    assert_eq!(logs.len(), 2);
    assert!(logs[0].translated);
    assert_eq!(logs[0].input_tokens, Some(500));
    assert_eq!(logs[0].output_tokens, Some(90));
    assert_eq!(logs[0].cached_tokens, Some(100));

    manager.stop().await;
}

#[tokio::test]
async fn gateway_sticky_session_count_tokens_and_analytics_persistence() {
    let upstream_a = spawn_mock_upstream(
        Router::new()
            .route(
                "/v1/messages",
                post(|| async {
                    Json(json!({
                        "id": "msg_a",
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-sonnet-4-5",
                        "content": [{"type": "text", "text": "from-a"}],
                        "stop_reason": "end_turn",
                        "usage": {"input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 500}
                    }))
                }),
            )
            .route(
                "/v1/messages/count_tokens",
                post(|| async { Json(json!({ "input_tokens": 777 })) }),
            ),
    )
    .await;

    let upstream_b = spawn_mock_upstream(Router::new().route(
        "/v1/messages",
        post(|| async {
            Json(json!({
                "id": "msg_b",
                "type": "message",
                "role": "assistant",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "from-b"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 80, "output_tokens": 15}
            }))
        }),
    ))
    .await;

    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = probe.local_addr().unwrap().port();
    drop(probe);

    let mut data = AppData {
        providers: vec![
            make_provider("node-a", "节点A", &upstream_a, "sk-a", 10.0),
            make_provider("node-b", "节点B", &upstream_b, "sk-b", 10.0),
        ],
        ..Default::default()
    };
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-sticky".to_string(),
        default_group_id: Some("rr".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "rr".to_string(),
            name: "轮询组".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::RoundRobin,
            model_patterns: vec!["claude-*".to_string()],
            members: vec![
                GatewayMember {
                    provider_id: "node-a".to_string(),
                    api_key_local_id: None,
                    model_override: None,
                    upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                    enabled: true,
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "node-b".to_string(),
                    api_key_local_id: None,
                    model_override: None,
                    upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                    enabled: true,
                    ..GatewayMember::default()
                },
            ],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            sticky_session_ttl_secs: 120,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 同一 x-session-id 在 RoundRobin 策略下连续 3 次请求均粘滞到同一节点
    let mut first_provider = String::new();
    for turn in 0..3 {
        let resp = client
            .post(format!("{}/v1/messages", status.base_url))
            .header("x-api-key", "bh-gw-sticky")
            .header("x-session-id", "sess-cache-001")
            .json(&json!({
                "model": "claude-sonnet-4-5",
                "max_tokens": 64,
                "messages": [{"role": "user", "content": format!("turn {turn}")}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let provider = resp
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_string();
        let sticky_hdr = resp
            .headers()
            .get("x-balancehub-sticky")
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        if turn == 0 {
            first_provider = provider;
            assert_eq!(sticky_hdr, None);
        } else {
            assert_eq!(provider, first_provider);
            assert_eq!(sticky_hdr.as_deref(), Some("1"));
        }
    }

    // 2. /v1/messages/count_tokens 命中原生上游（或未实现时回退本地估算）
    let ct_resp = client
        .post(format!("{}/v1/messages/count_tokens", status.base_url))
        .header("x-api-key", "bh-gw-sticky")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "system": "You are a helpful coding assistant.",
            "messages": [{"role": "user", "content": "Count my tokens please."}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ct_resp.status(), StatusCode::OK);
    let ct_json: Value = ct_resp.json().await.unwrap();
    assert!(ct_json["input_tokens"].as_u64().unwrap_or(0) > 0);

    // 3. 验证聚合报表（粘性命中次数、缓存命中率、按模型与中转站分组）
    let analytics = manager.analytics(Some(24));
    assert_eq!(analytics.total_requests, 3);
    assert_eq!(analytics.success_requests, 3);
    assert_eq!(analytics.sticky_hit_requests, 2);
    assert_eq!(analytics.by_model.len(), 1);
    assert_eq!(analytics.by_provider.len(), 1);
    assert_eq!(analytics.hourly_series.len(), 24);

    // 4. 验证 JSONL 持久化落盘与重启恢复
    let temp_jsonl = std::env::temp_dir().join(format!(
        "balancehub-gw-telemetry-{}.jsonl",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&temp_jsonl);
    {
        let store = balancehub_gateway::telemetry::TelemetryStore::with_persistence_path(Some(
            temp_jsonl.clone(),
        ));
        for rec in manager.recent_logs(10) {
            store.record(rec);
        }
        assert_eq!(store.counters().total, 3);
    }
    {
        let reloaded = balancehub_gateway::telemetry::TelemetryStore::with_persistence_path(Some(
            temp_jsonl.clone(),
        ));
        assert_eq!(reloaded.counters().total, 3);
        assert_eq!(reloaded.recent(10).len(), 3);
        reloaded.clear_logs();
        assert_eq!(reloaded.counters().total, 0);
        assert!(!temp_jsonl.exists());
    }

    manager.stop().await;
}

#[tokio::test]
async fn gateway_weighted_rr_concurrency_limit_and_recommendations() {
    use tokio::sync::Notify;

    let release_slow = Arc::new(Notify::new());
    let release_slow_handler = Arc::clone(&release_slow);
    let entered_slow = Arc::new(Notify::new());
    let entered_slow_handler = Arc::clone(&entered_slow);

    let upstream_a = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let release = Arc::clone(&release_slow_handler);
            let entered = Arc::clone(&entered_slow_handler);
            async move {
                if body["messages"][0]["content"] == "hold-slot" {
                    entered.notify_one();
                    release.notified().await;
                }
                Json(json!({
                    "id": "cmpl_a",
                    "object": "chat.completion",
                    "model": "gpt-4o",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "from-a"},
                        "finish_reason": "stop"
                    }],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                }))
            }
        }),
    ))
    .await;

    let upstream_b = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "id": "cmpl_b",
                "object": "chat.completion",
                "model": "gpt-4o",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "from-b"},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5}
            }))
        }),
    ))
    .await;

    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = probe.local_addr().unwrap().port();
    drop(probe);

    let mut provider_a = make_provider("node-a", "节点A", &upstream_a, "sk-a", 60.0);
    provider_a.capabilities.available_models =
        vec!["claude-sonnet-4-5".to_string(), "gpt-4o".to_string()];
    let mut provider_b = make_provider("node-b", "节点B", &upstream_b, "sk-b", 12.0);
    provider_b.capabilities.available_models = vec!["gpt-4o".to_string()];

    let data = AppData {
        providers: vec![provider_a, provider_b],
        settings: balancehub_core::models::AppSettings {
            gateway: GatewayConfig {
                enabled: true,
                bind_host: "127.0.0.1".to_string(),
                port: gw_port,
                api_key: "bh-gw-weight".to_string(),
                default_group_id: Some("weighted".to_string()),
                routing_groups: vec![GatewayRoutingGroup {
                    id: "weighted".to_string(),
                    name: "加权限流组".to_string(),
                    enabled: true,
                    strategy: GatewayRoutingStrategy::RoundRobin,
                    model_patterns: vec!["gpt-*".to_string()],
                    members: vec![
                        GatewayMember {
                            provider_id: "node-a".to_string(),
                            api_key_local_id: None,
                            model_override: None,
                            upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                            weight: 3,
                            max_concurrency: 1,
                            max_rpm: 0,
                            enabled: true,
                        },
                        GatewayMember {
                            provider_id: "node-b".to_string(),
                            api_key_local_id: None,
                            model_override: None,
                            upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                            weight: 1,
                            max_concurrency: 4,
                            max_rpm: 0,
                            enabled: true,
                        },
                    ],
                    ..GatewayRoutingGroup::default()
                }],
                model_aliases: Vec::new(),
                failover: GatewayFailoverPolicy {
                    sticky_session_ttl_secs: 0,
                    notify_on_failover: false,
                    ..GatewayFailoverPolicy::default()
                },
            },
            ..Default::default()
        },
        ..Default::default()
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 验证加权轮询（weight 3:1 -> 4 次请求精确命中 3 次 node-a、1 次 node-b）
    let mut hits_a = 0usize;
    let mut hits_b = 0usize;
    for idx in 0..4 {
        let resp = client
            .post(format!("{}/v1/chat/completions", status.base_url))
            .header("authorization", "Bearer bh-gw-weight")
            .json(&json!({
                "model": "gpt-4o",
                "messages": [{"role": "user", "content": format!("req-{idx}")}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let hit = resp
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok())
            .unwrap();
        if hit == "node-a" {
            hits_a += 1;
        } else if hit == "node-b" {
            hits_b += 1;
        }
    }
    assert_eq!((hits_a, hits_b), (3, 1));

    // 2. 验证单节点并发限流：node-a (max_concurrency=1) 被慢请求占用时，并发请求自动溢出至 node-b
    let base_url = status.base_url.clone();
    let slow_client = client.clone();
    let slow_task = tokio::spawn(async move {
        let resp = slow_client
            .post(format!("{base_url}/v1/chat/completions"))
            .header("authorization", "Bearer bh-gw-weight")
            .json(&json!({
                "model": "gpt-4o",
                "messages": [{"role": "user", "content": "hold-slot"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    });

    entered_slow.notified().await;
    assert_eq!(manager.status().in_flight_requests, 1);

    let overflow_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-weight")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "concurrent-overflow"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(overflow_resp.status(), StatusCode::OK);
    assert_eq!(
        overflow_resp
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-b")
    );

    release_slow.notify_one();
    slow_task.await.unwrap();
    assert_eq!(manager.status().in_flight_requests, 0);

    // 3. 验证智能推荐路由组生成（Claude 池 + OpenAI 池 + 全局兜底池，且按余额赋予权重）
    let recommended = manager.recommend_groups();
    assert_eq!(recommended.len(), 3);
    assert_eq!(recommended[0].id, "rec-claude");
    assert_eq!(recommended[0].members.len(), 1);
    assert_eq!(recommended[0].members[0].weight, 3);
    assert_eq!(recommended[1].id, "rec-openai");
    assert_eq!(recommended[1].members.len(), 2);
    assert_eq!(recommended[2].id, "rec-all");

    // 4. 验证日消费预算护栏（先注入一条 $1.50 消费记录，再将日预算设为 $1.00 测试 WarnOnly 与 Block）
    let mut priced_provider = make_provider("node-price", "计价站", &upstream_b, "sk-p", 20.0);
    priced_provider.capabilities.pricing.models.insert(
        "gpt-4o".to_string(),
        balancehub_core::models::ProviderModelPrice {
            input: Some(1000.0),
            output: Some(1000.0),
            ..Default::default()
        },
    );
    {
        let mut guard = manager.core().data.write().unwrap();
        guard.providers.push(priced_provider);
        guard.settings.gateway.routing_groups[0].members = vec![GatewayMember {
            provider_id: "node-price".to_string(),
            enabled: true,
            ..GatewayMember::default()
        }];
        guard.settings.gateway.failover.daily_budget_usd = Some(0.01);
        guard.settings.gateway.failover.budget_action =
            balancehub_core::models::GatewayBudgetAction::WarnOnly;
    }

    // 第一次触发计费（15 tokens * $1000/1M = $0.015 > $0.01 上限）
    let warm_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-weight")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "spend"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(warm_resp.status(), StatusCode::OK);
    assert!(manager.status().budget_exceeded);

    // WarnOnly 模式：放行并附带 x-balancehub-budget-warning: 1
    let warn_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-weight")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "warn-check"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(warn_resp.status(), StatusCode::OK);
    assert_eq!(
        warn_resp
            .headers()
            .get("x-balancehub-budget-warning")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );

    // Block 模式：直接返回 HTTP 429 拦截
    {
        let mut guard = manager.core().data.write().unwrap();
        guard.settings.gateway.failover.budget_action =
            balancehub_core::models::GatewayBudgetAction::Block;
    }
    let blocked_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-weight")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "should-block"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked_resp.status(), StatusCode::TOO_MANY_REQUESTS);

    manager.stop().await;
}

#[tokio::test]
async fn gateway_translates_openai_responses_to_openai_chat_streaming_and_non_streaming() {
    let chat_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            assert_eq!(body["model"], "deepseek-chat");
            assert_eq!(body["messages"][0]["role"], "system");
            assert_eq!(body["messages"][0]["content"], "You are Codex");
            if body["stream"].as_bool().unwrap_or(false) {
                let sse = concat!(
                    "data: {\"id\":\"cmpl_s\",\"model\":\"deepseek-chat\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done \"}}]}\n\n",
                    "data: {\"id\":\"cmpl_s\",\"model\":\"deepseek-chat\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_42\",\"type\":\"function\",\"function\":{\"name\":\"exec\",\"arguments\":\"{\\\"cmd\\\":\\\"pwd\\\"}\"}}]}}]}\n\n",
                    "data: {\"id\":\"cmpl_s\",\"model\":\"deepseek-chat\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":220,\"completion_tokens\":35}}\n\n",
                    "data: [DONE]\n\n"
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            } else {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "id": "cmpl_ns",
                            "model": "deepseek-chat",
                            "choices": [{
                                "index": 0,
                                "message": {
                                    "role": "assistant",
                                    "content": "codex reply",
                                    "tool_calls": [{
                                        "id": "call_1",
                                        "type": "function",
                                        "function": {"name": "read", "arguments": "{\"path\":\"lib.rs\"}"}
                                    }]
                                },
                                "finish_reason": "tool_calls"
                            }],
                            "usage": {"prompt_tokens": 110, "completion_tokens": 25}
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }
        }),
    ))
    .await;

    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = probe.local_addr().unwrap().port();
    drop(probe);

    let data = AppData {
        providers: vec![make_provider(
            "p-chat",
            "仅Chat站",
            &chat_upstream,
            "sk-c",
            20.0,
        )],
        settings: balancehub_core::models::AppSettings {
            gateway: GatewayConfig {
                enabled: true,
                bind_host: "127.0.0.1".to_string(),
                port: gw_port,
                api_key: "bh-gw-resp".to_string(),
                default_group_id: Some("codex".to_string()),
                routing_groups: vec![GatewayRoutingGroup {
                    id: "codex".to_string(),
                    name: "Codex 转 Chat 池".to_string(),
                    enabled: true,
                    strategy: GatewayRoutingStrategy::Priority,
                    model_patterns: vec!["gpt-*".to_string()],
                    members: vec![GatewayMember {
                        provider_id: "p-chat".to_string(),
                        model_override: Some("deepseek-chat".to_string()),
                        upstream_protocol: GatewayUpstreamProtocol::OpenAiChat,
                        enabled: true,
                        ..GatewayMember::default()
                    }],
                    ..GatewayRoutingGroup::default()
                }],
                model_aliases: Vec::new(),
                failover: GatewayFailoverPolicy {
                    notify_on_failover: false,
                    ..GatewayFailoverPolicy::default()
                },
            },
            ..Default::default()
        },
        ..Default::default()
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 路由预演标记 openaiResponses -> OpenAiChat 为跨协议互转
    let preview = manager.preview_route("gpt-5-codex", Some("openaiResponses"));
    assert_eq!(preview.candidates.len(), 1);
    assert!(preview.candidates[0].will_translate);

    // 2. 非流式 Responses -> Chat -> Responses JSON
    let ns_resp = client
        .post(format!("{}/v1/responses", status.base_url))
        .header("authorization", "Bearer bh-gw-resp")
        .json(&json!({
            "model": "gpt-5-codex",
            "instructions": "You are Codex",
            "input": "check lib.rs"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ns_resp.status(), StatusCode::OK);
    assert_eq!(
        ns_resp
            .headers()
            .get("x-balancehub-translated")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let ns_json: Value = ns_resp.json().await.unwrap();
    assert_eq!(ns_json["object"], "response");
    assert_eq!(ns_json["output_text"], "codex reply");
    assert_eq!(ns_json["output"][1]["type"], "function_call");
    assert_eq!(ns_json["output"][1]["name"], "read");
    assert_eq!(ns_json["usage"]["input_tokens"], 110);

    // 3. 流式 Responses -> Chat SSE -> Responses SSE
    let s_resp = client
        .post(format!("{}/v1/responses", status.base_url))
        .header("authorization", "Bearer bh-gw-resp")
        .json(&json!({
            "model": "gpt-5-codex",
            "instructions": "You are Codex",
            "stream": true,
            "input": "run pwd"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(s_resp.status(), StatusCode::OK);
    let sse = s_resp.text().await.unwrap();
    assert!(sse.contains("event: response.created"));
    assert!(sse.contains("event: response.output_text.delta"));
    assert!(sse.contains("event: response.function_call_arguments.delta"));
    assert!(sse.contains("event: response.completed"));

    let logs = manager.recent_logs(5);
    assert_eq!(logs.len(), 2);
    assert!(logs[0].translated);
    assert_eq!(logs[0].input_tokens, Some(220));
    assert_eq!(logs[0].output_tokens, Some(35));

    manager.stop().await;
}

#[tokio::test]
async fn gateway_group_scoped_endpoint_embeddings_responses_auto_fallback_and_single_unblock() {
    // 节点 A 仅实现 /v1/chat/completions 与 /v1/embeddings，不实现 /v1/responses（自动返回 404）
    let chat_only_node = spawn_mock_upstream(
        Router::new()
            .route(
                "/v1/chat/completions",
                post(|| async {
                    Json(json!({
                        "id": "cmpl_fb",
                        "model": "gpt-4o",
                        "choices": [{
                            "index": 0,
                            "message": {"role": "assistant", "content": "auto-fallback-ok"},
                            "finish_reason": "stop"
                        }],
                        "usage": {"prompt_tokens": 50, "completion_tokens": 12}
                    }))
                }),
            )
            .route(
                "/v1/embeddings",
                post(|| async {
                    Json(json!({
                        "object": "list",
                        "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3]}],
                        "model": "text-embedding-3-small",
                        "usage": {"prompt_tokens": 8, "total_tokens": 8}
                    }))
                }),
            ),
    )
    .await;

    let special_node = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "id": "cmpl_special",
                "model": "gpt-4o",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "from-special-group"},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5}
            }))
        }),
    ))
    .await;

    let flakey_node = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async { (StatusCode::TOO_MANY_REQUESTS, "rate limited") }),
    ))
    .await;

    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_port = probe.local_addr().unwrap().port();
    drop(probe);

    let data = AppData {
        providers: vec![
            make_provider("node-chat", "仅Chat站", &chat_only_node, "sk-1", 10.0),
            make_provider("node-special", "专属组站", &special_node, "sk-2", 10.0),
            make_provider("node-429", "限流站", &flakey_node, "sk-3", 10.0),
        ],
        settings: balancehub_core::models::AppSettings {
            gateway: GatewayConfig {
                enabled: true,
                bind_host: "127.0.0.1".to_string(),
                port: gw_port,
                api_key: "bh-gw-stagea".to_string(),
                default_group_id: Some("grp-default".to_string()),
                routing_groups: vec![
                    GatewayRoutingGroup {
                        id: "grp-default".to_string(),
                        name: "默认组".to_string(),
                        enabled: true,
                        strategy: GatewayRoutingStrategy::Priority,
                        model_patterns: vec!["*".to_string()],
                        members: vec![GatewayMember {
                            provider_id: "node-chat".to_string(),
                            upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                            enabled: true,
                            ..GatewayMember::default()
                        }],
                        ..GatewayRoutingGroup::default()
                    },
                    GatewayRoutingGroup {
                        id: "grp-special".to_string(),
                        name: "项目专属组".to_string(),
                        enabled: true,
                        strategy: GatewayRoutingStrategy::Priority,
                        model_patterns: vec!["never-match-*".to_string()],
                        members: vec![
                            GatewayMember {
                                provider_id: "node-429".to_string(),
                                enabled: true,
                                ..GatewayMember::default()
                            },
                            GatewayMember {
                                provider_id: "node-special".to_string(),
                                enabled: true,
                                ..GatewayMember::default()
                            },
                        ],
                        ..GatewayRoutingGroup::default()
                    },
                ],
                model_aliases: Vec::new(),
                failover: GatewayFailoverPolicy {
                    notify_on_failover: false,
                    ..GatewayFailoverPolicy::default()
                },
            },
            ..Default::default()
        },
        ..Default::default()
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. Passthrough 模式下 /v1/responses 遇到 404 自动降级转译至 /v1/chat/completions
    let fb_resp = client
        .post(format!("{}/v1/responses", status.base_url))
        .header("authorization", "Bearer bh-gw-stagea")
        .json(&json!({ "model": "gpt-4o", "input": "hello" }))
        .send()
        .await
        .unwrap();
    assert_eq!(fb_resp.status(), StatusCode::OK);
    assert_eq!(
        fb_resp
            .headers()
            .get("x-balancehub-fallback-chat")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let fb_json: Value = fb_resp.json().await.unwrap();
    assert_eq!(fb_json["output_text"], "auto-fallback-ok");

    // 2. /v1/embeddings 透传与用量采集
    let emb_resp = client
        .post(format!("{}/v1/embeddings", status.base_url))
        .header("authorization", "Bearer bh-gw-stagea")
        .json(&json!({ "model": "text-embedding-3-small", "input": "balancehub" }))
        .send()
        .await
        .unwrap();
    assert_eq!(emb_resp.status(), StatusCode::OK);
    let emb_json: Value = emb_resp.json().await.unwrap();
    assert_eq!(emb_json["data"][0]["embedding"][0], 0.1);

    // 3. /g/{group_id}/v1/chat/completions 严格锁定 grp-special（先触发 node-429 冷却再切到 node-special）
    let grp_resp = client
        .post(format!(
            "{}/g/grp-special/v1/chat/completions",
            status.base_url
        ))
        .header("authorization", "Bearer bh-gw-stagea")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(grp_resp.status(), StatusCode::OK);
    assert_eq!(
        grp_resp
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-special")
    );

    // 4. 验证单节点解封 clear_provider_cooldown
    assert_eq!(manager.status().active_cooldowns.len(), 1);
    assert_eq!(manager.status().active_cooldowns[0].provider_id, "node-429");
    manager.clear_provider_cooldown("node-429");
    assert!(manager.status().active_cooldowns.is_empty());

    manager.stop().await;
}

#[tokio::test]
async fn gateway_rpm_limit_retry_after_and_single_model_endpoint() {
    let node_a_url = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async move {
            Json(json!({
                "id": "chatcmpl-rpm-a",
                "object": "chat.completion",
                "model": "gpt-4o",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "from-node-a" },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8 }
            }))
        }),
    ))
    .await;

    let node_b_url = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async move {
            Json(json!({
                "id": "chatcmpl-rpm-b",
                "object": "chat.completion",
                "model": "gpt-4o",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "from-node-b" },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8 }
            }))
        }),
    ))
    .await;

    let node_retry_after_url = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async move {
            Response::builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .header("content-type", "application/json")
                .header("retry-after", "5")
                .body(Body::from(r#"{"error":{"message":"rate limit"}}"#))
                .unwrap()
        }),
    ))
    .await;

    let mut data = AppData::default();
    let mut node_a = make_provider("node-a", "Node A", &node_a_url, "sk-a", 100.0);
    node_a.capabilities.available_models = vec!["gpt-4o".to_string()];
    let mut node_b = make_provider("node-b", "Node B", &node_b_url, "sk-b", 100.0);
    node_b.capabilities.available_models = vec!["gpt-4o".to_string()];
    let mut node_ra = make_provider(
        "node-ra",
        "Node RetryAfter",
        &node_retry_after_url,
        "sk-ra",
        100.0,
    );
    node_ra.capabilities.available_models = vec!["claude-sonnet-4-5".to_string()];

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    data.providers = vec![node_a, node_b, node_ra];
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-rpm".to_string(),
        default_group_id: Some("grp-rpm".to_string()),
        routing_groups: vec![
            GatewayRoutingGroup {
                id: "grp-rpm".to_string(),
                name: "RPM 测试池".to_string(),
                enabled: true,
                strategy: GatewayRoutingStrategy::Priority,
                model_patterns: vec!["gpt-*".to_string()],
                members: vec![
                    GatewayMember {
                        provider_id: "node-a".to_string(),
                        max_rpm: 1,
                        enabled: true,
                        ..GatewayMember::default()
                    },
                    GatewayMember {
                        provider_id: "node-b".to_string(),
                        max_rpm: 10,
                        enabled: true,
                        ..GatewayMember::default()
                    },
                ],
                ..GatewayRoutingGroup::default()
            },
            GatewayRoutingGroup {
                id: "grp-ra".to_string(),
                name: "RetryAfter 池".to_string(),
                enabled: true,
                strategy: GatewayRoutingStrategy::Priority,
                model_patterns: vec!["claude-*".to_string()],
                members: vec![
                    GatewayMember {
                        provider_id: "node-ra".to_string(),
                        enabled: true,
                        ..GatewayMember::default()
                    },
                    GatewayMember {
                        provider_id: "node-b".to_string(),
                        enabled: true,
                        ..GatewayMember::default()
                    },
                ],
                ..GatewayRoutingGroup::default()
            },
        ],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            cooldown_429_secs: 120,
            sticky_session_ttl_secs: 0,
            notify_on_failover: false,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 第一发命中 node-a（消耗掉 max_rpm=1 的配额）
    let first = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-rpm")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "one"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(
        first
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-a")
    );

    // 2. 第二发在 60 秒内立刻超过 node-a 的 RPM 上限，路由自动降权并直达 node-b
    let preview = manager.preview_route("gpt-4o", Some("openaiChat"));
    assert_eq!(preview.candidates[0].provider_id, "node-b");
    let node_a_preview = preview
        .candidates
        .iter()
        .find(|c| c.provider_id == "node-a")
        .unwrap();
    assert_eq!(node_a_preview.max_rpm, 1);
    assert_eq!(node_a_preview.current_rpm, 1);

    let second = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-rpm")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "two"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(
        second
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-b")
    );

    // 3. 上游返回 429 + Retry-After: 5 时，优先按 5 秒冷却而非默认的 120 秒
    let ra_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-rpm")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ra_resp.status(), StatusCode::OK);
    let cooldowns = manager.status().active_cooldowns;
    let ra_cd = cooldowns
        .iter()
        .find(|c| c.provider_id == "node-ra")
        .expect("node-ra should be in cooldown");
    assert!(
        ra_cd.remaining_secs <= 6,
        "expected Retry-After cooldown <= 6s, got {}",
        ra_cd.remaining_secs
    );
    assert!(
        ra_cd.reason.contains("Retry-After 5s"),
        "unexpected cooldown reason: {}",
        ra_cd.reason
    );

    // 验证实时节点健康矩阵 node_health 完整反映 RPM、24h 请求与冷却状态
    let live_status = manager.status();
    let health_a = live_status
        .node_health
        .iter()
        .find(|n| n.provider_id == "node-a")
        .expect("node-a should appear in node_health");
    assert_eq!(health_a.max_rpm, 1);
    assert_eq!(health_a.current_rpm, 1);
    assert_eq!(health_a.recent_requests, 1);
    assert_eq!(health_a.recent_success_rate, Some(1.0));
    let health_ra = live_status
        .node_health
        .iter()
        .find(|n| n.provider_id == "node-ra")
        .expect("node-ra should appear in node_health");
    assert!(health_ra.cooled_remaining_secs.is_some());

    // 4. GET /v1/models/{id} 与 /g/{group_id}/v1/models/{id} 兼容单模型查询
    let model_ok = client
        .get(format!("{}/v1/models/gpt-4o", status.base_url))
        .header("authorization", "Bearer bh-gw-rpm")
        .send()
        .await
        .unwrap();
    assert_eq!(model_ok.status(), StatusCode::OK);
    let model_json: Value = model_ok.json().await.unwrap();
    assert_eq!(model_json["id"], "gpt-4o");
    assert_eq!(model_json["object"], "model");
    assert!(model_json["created"].as_i64().unwrap_or(0) > 0);

    // 4b. 含斜杠的 Magpie 虚拟路由模型 `group/<id>` 与 Gemini 单模型元数据查询
    let group_model_ok = client
        .get(format!("{}/v1/models/group/grp-ra", status.base_url))
        .header("authorization", "Bearer bh-gw-rpm")
        .send()
        .await
        .unwrap();
    assert_eq!(group_model_ok.status(), StatusCode::OK);
    let group_model_json: Value = group_model_ok.json().await.unwrap();
    assert_eq!(group_model_json["id"], "group/grp-ra");

    let gemini_model_ok = client
        .get(format!("{}/v1beta/models/gpt-4o", status.base_url))
        .header("x-goog-api-key", "bh-gw-rpm")
        .send()
        .await
        .unwrap();
    assert_eq!(gemini_model_ok.status(), StatusCode::OK);
    let gemini_model_json: Value = gemini_model_ok.json().await.unwrap();
    assert_eq!(gemini_model_json["name"], "models/gpt-4o");
    assert!(gemini_model_json["supportedGenerationMethods"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m == "countTokens"));

    let model_missing = client
        .get(format!("{}/v1/models/unknown-model-xyz", status.base_url))
        .header("authorization", "Bearer bh-gw-rpm")
        .send()
        .await
        .unwrap();
    assert_eq!(model_missing.status(), StatusCode::NOT_FOUND);

    // 5. OPTIONS CORS 预检无需鉴权即返回 204 及完整放行头，兼容浏览器端 AI 客户端
    let cors_resp = client
        .request(
            reqwest::Method::OPTIONS,
            format!("{}/v1/chat/completions", status.base_url),
        )
        .header("origin", "http://localhost:3000")
        .send()
        .await
        .unwrap();
    assert_eq!(cors_resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        cors_resp
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("http://localhost:3000")
    );
    assert!(cors_resp
        .headers()
        .get("access-control-expose-headers")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("x-balancehub-provider-id"));

    // 6. 验证 GatewayManager::test_route 端到端实测探针（返回命中节点与回复摘要）
    let route_test = manager
        .test_route("gpt-4o", Some("openaiChat"), Some("grp-rpm"))
        .await;
    assert!(route_test.ok, "test_route failed: {:?}", route_test.error);
    assert_eq!(route_test.status_code, 200);
    assert_eq!(route_test.provider_id.as_deref(), Some("node-b"));
    assert_eq!(route_test.reply_preview.as_deref(), Some("from-node-b"));

    manager.stop().await;
}

#[tokio::test]
async fn gateway_magpie_semantic_failover_first_chunk_peek_thinking_sanitize_and_drain() {
    // 1) 上游 A：对 claude-opus-4-6 返回 404 "无可用渠道"（模型级短冷却），但对 gpt-4o 正常返回 200；
    //    对流式 claude-stream 返回假 200 + `data: {"error": ...}` 首包。
    let node_a_url = spawn_mock_upstream(
        Router::new()
            .route(
                "/v1/chat/completions",
                post(|Json(body): Json<Value>| async move {
                    let model = body["model"].as_str().unwrap_or("");
                    if model == "claude-opus-4-6" {
                        return Response::builder()
                            .status(StatusCode::NOT_FOUND)
                            .header("content-type", "application/json")
                            .body(Body::from(
                                r#"{"error":{"message":"当前分组模型无可用渠道"}}"#,
                            ))
                            .unwrap();
                    }
                    if model == "quota-400-test" {
                        return Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .header("content-type", "application/json")
                            .body(Body::from(
                                r#"{"error":{"message":"You're out of extra usage"}}"#,
                            ))
                            .unwrap();
                    }
                    if model == "fake-200-sse" {
                        return Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(
                                "data: {\"error\":{\"message\":\"server is overloaded\"}}\n\n",
                            ))
                            .unwrap();
                    }
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "id": "chatcmpl-node-a",
                                "object": "chat.completion",
                                "model": model,
                                "choices": [{
                                    "index": 0,
                                    "message": { "role": "assistant", "content": "ok-from-a" },
                                    "finish_reason": "stop"
                                }],
                                "usage": { "prompt_tokens": 4, "completion_tokens": 2, "total_tokens": 6 }
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }),
            )
            .route(
                "/v1/messages",
                post(|| async move {
                    Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"error":{"message":"You're out of extra usage"}}"#,
                        ))
                        .unwrap()
                }),
            ),
    )
    .await;

    // 2) 上游 B（备份健康节点）：验证 Anthropic 故障转移时 thinking 块已被剥离，且处理假 200 SSE 切换
    let node_b_url = spawn_mock_upstream(
        Router::new()
            .route(
                "/v1/chat/completions",
                post(|Json(body): Json<Value>| async move {
                    let is_stream = body["stream"].as_bool().unwrap_or(false);
                    if is_stream {
                        let sse = concat!(
                            "data: {\"id\":\"chatcmpl-b\",\"object\":\"chat.completion.chunk\",\"model\":\"fake-200-sse\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"recovered-sse\"},\"finish_reason\":null}]}\n\n",
                            "data: {\"id\":\"chatcmpl-b\",\"object\":\"chat.completion.chunk\",\"model\":\"fake-200-sse\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":3,\"total_tokens\":9}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        return Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(sse))
                            .unwrap();
                    }
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "id": "chatcmpl-node-b",
                                "object": "chat.completion",
                                "model": body["model"].as_str().unwrap_or("gpt-4o"),
                                "choices": [{
                                    "index": 0,
                                    "message": { "role": "assistant", "content": "ok-from-b" },
                                    "finish_reason": "stop"
                                }],
                                "usage": { "prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8 }
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }),
            )
            .route(
                "/v1/messages",
                post(|Json(body): Json<Value>| async move {
                    // 断言故障转移后的请求里不再包含来自原节点的签名 thinking 块
                    let has_thinking = body["messages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|m| m["content"].as_array().into_iter().flatten())
                        .any(|b| b["type"].as_str() == Some("thinking"));
                    if has_thinking {
                        return Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .header("content-type", "application/json")
                            .body(Body::from(
                                r#"{"error":{"message":"Invalid signature in thinking block"}}"#,
                            ))
                            .unwrap();
                    }
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "id": "msg_b",
                                "type": "message",
                                "role": "assistant",
                                "model": "claude-sonnet-4-5",
                                "content": [{ "type": "text", "text": "sanitized-ok" }],
                                "stop_reason": "end_turn",
                                "usage": { "input_tokens": 10, "output_tokens": 4 }
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }),
            ),
    )
    .await;

    let mut data = AppData::default();
    let node_small = make_provider("node-small", "Small $3.5", &node_b_url, "sk-s", 3.5);
    let node_large = make_provider("node-large", "Large $80", &node_a_url, "sk-l", 80.0);
    let node_a = make_provider("node-a", "Node A", &node_a_url, "sk-a", 50.0);
    let node_b = make_provider("node-b", "Node B", &node_b_url, "sk-b", 50.0);
    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    data.providers = vec![node_a, node_b, node_large, node_small];
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-magpie".to_string(),
        default_group_id: Some("grp-main".to_string()),
        routing_groups: vec![
            GatewayRoutingGroup {
                id: "grp-main".to_string(),
                name: "语义容灾池".to_string(),
                enabled: true,
                strategy: GatewayRoutingStrategy::Priority,
                model_patterns: vec![
                    "claude-*".to_string(),
                    "gpt-*".to_string(),
                    "fake-200-*".to_string(),
                    "quota-400-*".to_string(),
                ],
                members: vec![
                    GatewayMember {
                        provider_id: "node-a".to_string(),
                        enabled: true,
                        ..GatewayMember::default()
                    },
                    GatewayMember {
                        provider_id: "node-b".to_string(),
                        enabled: true,
                        ..GatewayMember::default()
                    },
                ],
                ..GatewayRoutingGroup::default()
            },
            GatewayRoutingGroup {
                id: "grp-drain".to_string(),
                name: "Drain 余额消耗池".to_string(),
                enabled: true,
                strategy: GatewayRoutingStrategy::Drain,
                model_patterns: vec!["drain-*".to_string()],
                members: vec![
                    GatewayMember {
                        provider_id: "node-large".to_string(),
                        enabled: true,
                        ..GatewayMember::default()
                    },
                    GatewayMember {
                        provider_id: "node-small".to_string(),
                        enabled: true,
                        ..GatewayMember::default()
                    },
                ],
                ..GatewayRoutingGroup::default()
            },
        ],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            sticky_session_ttl_secs: 0,
            notify_on_failover: false,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 模型级缺渠道 404 触发切换至 node-b，但 node-a 对 gpt-4o 仍保持健康未冷却！
    let model_miss = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-magpie")
        .json(&json!({
            "model": "claude-opus-4-6",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(model_miss.status(), StatusCode::OK);
    assert_eq!(
        model_miss
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-b")
    );
    // 同一节点 node-a 对 gpt-4o 不受 claude-opus-4-6 模型级冷却影响，依旧首选 node-a！
    let other_model = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-magpie")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(other_model.status(), StatusCode::OK);
    assert_eq!(
        other_model
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-a")
    );

    // 2. 假 200 SSE 错误首包预检：node-a 返回 200 + `data: {"error":...}`，在提交响应头前无缝切到 node-b！
    let sse_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-magpie")
        .json(&json!({
            "model": "fake-200-sse",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_eq!(
        sse_resp
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-b")
    );
    let sse_text = sse_resp.text().await.unwrap();
    assert!(sse_text.contains("recovered-sse"));

    // 3. 解除 node-a 冷却后，验证 HTTP 400 "You're out of extra usage" 触发 Anthropic 切换并自动清洗 thinking 块！
    manager.clear_cooldowns();
    let anth_resp = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "bh-gw-magpie")
        .header("anthropic-version", "2023-06-01")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 64,
            "messages": [
                {"role": "user", "content": "step 1"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "prior thoughts", "signature": "foreign_sig"},
                    {"type": "text", "text": "done 1"}
                ]},
                {"role": "user", "content": "step 2"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(anth_resp.status(), StatusCode::OK);
    assert_eq!(
        anth_resp
            .headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-b")
    );
    let anth_json: Value = anth_resp.json().await.unwrap();
    assert_eq!(anth_json["content"][0]["text"], "sanitized-ok");

    // 4. 验证 Drain 策略优先命中余额最小的 node-small ($3.5) 而非排在前面的 node-large ($80)
    let drain_preview = manager.preview_route("drain-gpt", Some("openaiChat"));
    assert_eq!(drain_preview.candidates[0].provider_id, "node-small");
    assert_eq!(drain_preview.candidates[1].provider_id, "node-large");

    manager.stop().await;
}

#[tokio::test]
async fn gateway_gemini_native_auto_fallback_streaming_and_passive_cache_ttl() {
    // 仅实现 OpenAI Chat 的中转站（/v1beta/models/... 返回 404），验证 Gemini 入口自动降级转译 + SSE + 缓存观测
    let openai_only_url = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            let is_stream = body["stream"].as_bool().unwrap_or(false);
            if is_stream {
                let sse = concat!(
                    "data: {\"id\":\"chatcmpl-g1\",\"object\":\"chat.completion.chunk\",\"model\":\"gemini-2.5-pro\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello Gemini SSE\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"chatcmpl-g1\",\"object\":\"chat.completion.chunk\",\"model\":\"gemini-2.5-pro\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1024,\"completion_tokens\":8,\"prompt_tokens_details\":{\"cached_tokens\":800}}}\n\n",
                    "data: [DONE]\n\n"
                );
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap();
            }
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "chatcmpl-g0",
                        "object": "chat.completion",
                        "model": body["model"].as_str().unwrap_or("gemini-2.5-pro"),
                        "choices": [{
                            "index": 0,
                            "message": { "role": "assistant", "content": "Hello Gemini JSON" },
                            "finish_reason": "stop"
                        }],
                        "usage": {
                            "prompt_tokens": 1200,
                            "completion_tokens": 6,
                            "total_tokens": 1206,
                            "prompt_tokens_details": { "cached_tokens": 900 }
                        }
                    })
                    .to_string(),
                ))
                .unwrap()
        }),
    ))
    .await;

    let mut data = AppData::default();
    let mut node = make_provider("node-gem", "Gemini Relay", &openai_only_url, "sk-g", 40.0);
    node.capabilities.available_models = vec!["gemini-2.5-pro".to_string()];
    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    data.providers = vec![node];
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-gemini".to_string(),
        default_group_id: Some("grp-gem".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-gem".to_string(),
            name: "Gemini 池".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["gemini-*".to_string()],
            members: vec![GatewayMember {
                provider_id: "node-gem".to_string(),
                enabled: true,
                ..GatewayMember::default()
            }],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            sticky_session_ttl_secs: 300,
            notify_on_failover: false,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. GET /v1beta/models?key=... 支持 query key 鉴权
    let list_resp = client
        .get(format!(
            "{}/v1beta/models?key=bh-gw-gemini",
            status.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: Value = list_resp.json().await.unwrap();
    assert_eq!(list_json["models"][0]["name"], "models/gemini-2.5-pro");

    // 2. 非流式 :generateContent 自动回退至 OpenAI Chat 并转译为 Gemini candidates 格式
    let gen_resp = client
        .post(format!(
            "{}/v1beta/models/gemini-2.5-pro:generateContent",
            status.base_url
        ))
        .header("x-goog-api-key", "bh-gw-gemini")
        .header("x-session-id", "gem-sess-1")
        .json(&json!({
            "contents": [{ "role": "user", "parts": [{ "text": "Say hi" }] }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(gen_resp.status(), StatusCode::OK);
    assert_eq!(
        gen_resp
            .headers()
            .get("x-balancehub-fallback-chat")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let gen_json: Value = gen_resp.json().await.unwrap();
    assert_eq!(
        gen_json["candidates"][0]["content"]["parts"][0]["text"],
        "Hello Gemini JSON"
    );
    assert_eq!(gen_json["usageMetadata"]["cachedContentTokenCount"], 900);

    // 间隔 1.1 秒发送同会话流式 :streamGenerateContent?alt=sse，触发被动 Prompt-Cache TTL 观测！
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let sse_resp = client
        .post(format!(
            "{}/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse",
            status.base_url
        ))
        .header("x-goog-api-key", "bh-gw-gemini")
        .header("x-session-id", "gem-sess-1")
        .json(&json!({
            "contents": [{ "role": "user", "parts": [{ "text": "Stream hi" }] }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let sse_text = sse_resp.text().await.unwrap();
    assert!(sse_text.contains("Hello Gemini SSE"));
    assert!(sse_text.contains("\"cachedContentTokenCount\":800"));

    // 3. 验证实时节点健康矩阵已记录被动 Prompt-Cache 命中率与实测 TTL 下界 (>= 1s)
    let live = manager.status();
    let nh = live
        .node_health
        .iter()
        .find(|n| n.provider_id == "node-gem")
        .expect("node-gem should be in node_health");
    assert_eq!(nh.cache_hit_rate, Some(1.0));
    assert!(
        nh.observed_cache_ttl_secs.unwrap_or(0) >= 1,
        "expected observed_cache_ttl_secs >= 1, got {:?}",
        nh.observed_cache_ttl_secs
    );

    // 4. 验证 test_route 支持 geminiGenerate 端到端实测
    let rt = manager
        .test_route("gemini-2.5-pro", Some("geminiGenerate"), Some("grp-gem"))
        .await;
    assert!(rt.ok, "gemini test_route failed: {:?}", rt.error);
    assert_eq!(rt.reply_preview.as_deref(), Some("Hello Gemini JSON"));

    // 5. 开启 stream_for_non_stream 后，非流式 Chat 自动向上游发起 SSE 拉取并聚合回 JSON
    {
        let mut guard = manager.core().data.write().unwrap();
        guard.settings.gateway.failover.stream_for_non_stream = true;
    }
    let agg_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-gemini")
        .json(&json!({
            "model": "gemini-2.5-pro",
            "stream": false,
            "messages": [{"role": "user", "content": "Aggregate me"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(agg_resp.status(), StatusCode::OK);
    assert_eq!(
        agg_resp
            .headers()
            .get("x-balancehub-stream-aggregated")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let agg_json: Value = agg_resp.json().await.unwrap();
    assert_eq!(
        agg_json["choices"][0]["message"]["content"],
        "Hello Gemini SSE"
    );
    assert_eq!(
        agg_json["usage"]["prompt_tokens_details"]["cached_tokens"],
        800
    );

    manager.stop().await;
}

#[tokio::test]
async fn gateway_lane_spill_preserves_warm_sticky_pin() {
    let slot_entered = Arc::new(tokio::sync::Notify::new());
    let slot_release = Arc::new(tokio::sync::Notify::new());
    let slot_entered_up = Arc::clone(&slot_entered);
    let slot_release_up = Arc::clone(&slot_release);

    let node_a_url = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let slot_entered = Arc::clone(&slot_entered_up);
            let slot_release = Arc::clone(&slot_release_up);
            async move {
                let text = body["messages"][0]["content"].as_str().unwrap_or("");
                if text == "hold-slot" {
                    slot_entered.notify_one();
                    slot_release.notified().await;
                }
                Json(json!({
                    "id": "chatcmpl-node-a",
                    "object": "chat.completion",
                    "model": "gpt-4o",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "from-a"}, "finish_reason": "stop"}]
                }))
            }
        }),
    ))
    .await;

    let node_b_url = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "id": "chatcmpl-node-b",
                "object": "chat.completion",
                "model": "gpt-4o",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "from-b"}, "finish_reason": "stop"}]
            }))
        }),
    ))
    .await;

    let mut data = AppData {
        providers: vec![
            make_provider("node-a", "主缓存站 A", &node_a_url, "sk-a", 100.0),
            make_provider("node-b", "溢出兜底站 B", &node_b_url, "sk-b", 100.0),
        ],
        ..AppData::default()
    };
    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-lane-spill".to_string(),
        default_group_id: Some("grp-lane".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-lane".to_string(),
            name: "并发溢出测试池".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::RoundRobin,
            model_patterns: vec!["gpt-*".to_string()],
            members: vec![
                GatewayMember {
                    provider_id: "node-a".to_string(),
                    max_concurrency: 1,
                    enabled: true,
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "node-b".to_string(),
                    max_concurrency: 0,
                    enabled: true,
                    ..GatewayMember::default()
                },
            ],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            sticky_session_ttl_secs: 300,
            notify_on_failover: false,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let base_url = status.base_url.clone();

    // 1. 首请求命中 node-a，建立热缓存粘性绑定 (lane-sess-1 -> node-a)
    let r1 = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header("authorization", "Bearer bh-gw-lane-spill")
        .header("x-session-id", "lane-sess-1")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "warmup"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(
        r1.headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-a")
    );

    // 2. 第二发并发占满 node-a 的唯一并发槽位 (max_concurrency = 1)
    let hold_client = client.clone();
    let hold_url = format!("{base_url}/v1/chat/completions");
    let hold_task = tokio::spawn(async move {
        hold_client
            .post(hold_url)
            .header("authorization", "Bearer bh-gw-lane-spill")
            .header("x-session-id", "lane-sess-1")
            .json(&json!({
                "model": "gpt-4o",
                "messages": [{"role": "user", "content": "hold-slot"}]
            }))
            .send()
            .await
            .unwrap()
    });
    slot_entered.notified().await;

    // 3. 在 node-a 槽位被占用期间，同会话的第三发并发溢出到 node-b；
    //    因为 node-a 仍健康（未冷却），不应把热粘性改写到 node-b！
    let r3 = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header("authorization", "Bearer bh-gw-lane-spill")
        .header("x-session-id", "lane-sess-1")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "spill"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::OK);
    assert_eq!(
        r3.headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-b")
    );

    // 4. 释放 node-a 并发槽位并等待请求 2 正常收尾
    slot_release.notify_one();
    let r2 = hold_task.await.unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    assert_eq!(
        r2.headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-a")
    );
    assert_eq!(
        r2.headers()
            .get("x-balancehub-sticky")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );

    // 5. 槽位空闲后的下一请求应自动回到仍保热缓存的 node-a，并再次命中 sticky！
    let r4 = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header("authorization", "Bearer bh-gw-lane-spill")
        .header("x-session-id", "lane-sess-1")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "after-spill"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r4.status(), StatusCode::OK);
    assert_eq!(
        r4.headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("node-a"),
        "lane spillover should preserve warm sticky pin on healthy node-a"
    );
    assert_eq!(
        r4.headers()
            .get("x-balancehub-sticky")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );

    manager.stop().await;
}

#[tokio::test]
async fn gateway_anthropic_stream_for_non_stream_aggregates_thinking_tools_and_cache() {
    let seen_stream = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen_stream_up = Arc::clone(&seen_stream);

    let anthropic_url = spawn_mock_upstream(Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<Value>| {
            let seen_stream = Arc::clone(&seen_stream_up);
            async move {
                let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
                seen_stream.store(is_stream, std::sync::atomic::Ordering::SeqCst);
                let sse = concat!(
                    "event: message_start\n",
                    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_agg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"content\":[],\"usage\":{\"input_tokens\":200,\"cache_read_input_tokens\":950,\"output_tokens\":1}}}\n\n",
                    "event: content_block_start\n",
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
                    "event: content_block_delta\n",
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Reasoning... \"}}\n\n",
                    "event: content_block_delta\n",
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_ant_1\"}}\n\n",
                    "event: content_block_start\n",
                    "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                    "event: content_block_delta\n",
                    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Aggregated Anthropic OK\"}}\n\n",
                    "event: message_delta\n",
                    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":32}}\n\n",
                    "event: message_stop\n",
                    "data: {\"type\":\"message_stop\"}\n\n"
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream; charset=utf-8")
                    .body(Body::from(sse))
                    .unwrap()
            }
        }),
    ))
    .await;

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let data = AppData {
        providers: vec![make_provider(
            "node-ant",
            "Anthropic 聚合站",
            &anthropic_url,
            "sk-ant",
            50.0,
        )],
        settings: balancehub_core::models::AppSettings {
            gateway: GatewayConfig {
                enabled: true,
                bind_host: "127.0.0.1".to_string(),
                port: gw_port,
                api_key: "bh-gw-ant-agg".to_string(),
                default_group_id: None,
                routing_groups: Vec::new(),
                model_aliases: Vec::new(),
                failover: GatewayFailoverPolicy {
                    stream_for_non_stream: true,
                    notify_on_failover: false,
                    ..GatewayFailoverPolicy::default()
                },
            },
            ..Default::default()
        },
        ..AppData::default()
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let resp = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "bh-gw-ant-agg")
        .header("anthropic-version", "2023-06-01")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 128,
            "stream": false,
            "messages": [{"role": "user", "content": "Think and reply"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        seen_stream.load(std::sync::atomic::Ordering::SeqCst),
        "upstream should receive stream=true"
    );
    assert_eq!(
        resp.headers()
            .get("x-balancehub-stream-aggregated")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["id"], "msg_agg_1");
    assert_eq!(body["type"], "message");
    assert_eq!(body["stop_reason"], "end_turn");
    assert_eq!(body["content"][0]["type"], "thinking");
    assert_eq!(body["content"][0]["thinking"], "Reasoning... ");
    assert_eq!(body["content"][0]["signature"], "sig_ant_1");
    assert_eq!(body["content"][1]["text"], "Aggregated Anthropic OK");
    assert_eq!(body["usage"]["cache_read_input_tokens"], 950);
    assert_eq!(body["usage"]["output_tokens"], 32);

    // 验证遥测与被动 Prompt-Cache 命中率已正确落盘
    let live = manager.status();
    let nh = live
        .node_health
        .iter()
        .find(|n| n.provider_id == "node-ant")
        .expect("node-ant should appear in node_health");
    assert_eq!(nh.cache_hit_rate, Some(1.0));

    manager.stop().await;
}

#[tokio::test]
async fn gateway_prompt_masking_hides_secrets_upstream_and_unmasks_streaming_and_json() {
    let seen_upstream_prompt = Arc::new(std::sync::Mutex::new(String::new()));
    let seen_up = Arc::clone(&seen_upstream_prompt);

    let upstream_url = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let seen_up = Arc::clone(&seen_up);
            async move {
                let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
                let prompt = body["messages"][0]["content"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                *seen_up.lock().unwrap() = prompt.clone();

                if is_stream {
                    let chunks: Vec<Result<axum::body::Bytes, std::io::Error>> = vec![
                        Ok(axum::body::Bytes::from_static(
                            b"data: {\"id\":\"cmpl-1\",\"choices\":[{\"delta\":{\"content\":\"Echo [BH_MA\"}}]}\n\n",
                        )),
                        Ok(axum::body::Bytes::from_static(
                            b"data: {\"id\":\"cmpl-1\",\"choices\":[{\"delta\":{\"content\":\"SK_1] & [BH_MASK_2]\"}}]}\n\ndata: [DONE]\n\n",
                        )),
                    ];
                    let body_stream = futures_util::stream::iter(chunks);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream; charset=utf-8")
                        .body(Body::from_stream(body_stream))
                        .unwrap()
                } else {
                    axum::response::IntoResponse::into_response(Json(json!({
                        "id": "cmpl-json-1",
                        "object": "chat.completion",
                        "model": "gpt-4o",
                        "choices": [{
                            "index": 0,
                            "message": { "role": "assistant", "content": format!("Got: {prompt}") },
                            "finish_reason": "stop"
                        }]
                    })))
                }
            }
        }),
    ))
    .await;

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let data = AppData {
        providers: vec![make_provider(
            "node-mask",
            "隐私脱敏站",
            &upstream_url,
            "sk-up",
            50.0,
        )],
        settings: balancehub_core::models::AppSettings {
            gateway: GatewayConfig {
                enabled: true,
                bind_host: "127.0.0.1".to_string(),
                port: gw_port,
                api_key: "bh-gw-mask-test".to_string(),
                default_group_id: None,
                routing_groups: Vec::new(),
                model_aliases: Vec::new(),
                failover: GatewayFailoverPolicy {
                    prompt_masking: true,
                    notify_on_failover: false,
                    ..GatewayFailoverPolicy::default()
                },
            },
            ..Default::default()
        },
        ..AppData::default()
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let secret_key = "sk-proj-SuperSecretToken1234567890";
    let secret_email = "devops@internal.example";
    let user_msg = format!("Use {secret_key} and notify {secret_email}");

    let json_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-mask-test")
        .json(&json!({
            "model": "gpt-4o",
            "stream": false,
            "messages": [{"role": "user", "content": user_msg}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(json_resp.status(), StatusCode::OK);
    assert_eq!(
        json_resp
            .headers()
            .get("x-balancehub-masked")
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );
    let seen = seen_upstream_prompt.lock().unwrap().clone();
    assert!(!seen.contains(secret_key), "upstream must not see real key");
    assert!(
        !seen.contains(secret_email),
        "upstream must not see real email"
    );
    assert!(seen.contains("[BH_MASK_1]") && seen.contains("[BH_MASK_2]"));

    let restored_json: Value = json_resp.json().await.unwrap();
    let reply = restored_json["choices"][0]["message"]["content"]
        .as_str()
        .unwrap();
    assert!(reply.contains(secret_key));
    assert!(reply.contains(secret_email));

    let sse_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-mask-test")
        .json(&json!({
            "model": "gpt-4o",
            "stream": true,
            "messages": [{"role": "user", "content": user_msg}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_eq!(
        sse_resp
            .headers()
            .get("x-balancehub-masked")
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );
    let sse_text = sse_resp.text().await.unwrap();
    assert!(
        sse_text.contains(secret_key),
        "split SSE chunk should restore secret key, got: {sse_text}"
    );
    assert!(
        sse_text.contains(secret_email),
        "SSE stream should restore email, got: {sse_text}"
    );

    manager.stop().await;
}

#[tokio::test]
async fn gateway_intent_offload_and_per_group_budget_guardrail() {
    let seen_models: Arc<std::sync::Mutex<Vec<String>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_models_for_mock = Arc::clone(&seen_models);

    let mock_app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(payload): Json<Value>| {
            let seen = Arc::clone(&seen_models_for_mock);
            async move {
                let model = payload
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                seen.lock().unwrap().push(model.clone());
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "chatcmpl-intent",
                        "object": "chat.completion",
                        "model": model,
                        "choices": [{
                            "index": 0,
                            "message": {"role": "assistant", "content": "ok"},
                            "finish_reason": "stop"
                        }],
                        "usage": {
                            "prompt_tokens": 100000,
                            "completion_tokens": 10000,
                            "total_tokens": 110000
                        }
                    })),
                )
            }
        }),
    );
    let mock_url = spawn_mock_upstream(mock_app).await;

    let mut provider = make_provider("p-budget", "计费主站", &mock_url, "sk-budget", 100.0);
    provider.capabilities.pricing.models.insert(
        "gpt-4o-mini".to_string(),
        ProviderModelPrice {
            input: Some(1.0),
            output: Some(2.0),
            ..Default::default()
        },
    );
    provider.capabilities.pricing.models.insert(
        "gpt-5".to_string(),
        ProviderModelPrice {
            input: Some(5.0),
            output: Some(15.0),
            ..Default::default()
        },
    );

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let mut data = AppData {
        providers: vec![provider],
        ..AppData::default()
    };
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-intent-budget".to_string(),
        default_group_id: Some("grp-capped".to_string()),
        routing_groups: vec![
            GatewayRoutingGroup {
                id: "grp-capped".to_string(),
                name: "限额主力组".to_string(),
                enabled: true,
                strategy: GatewayRoutingStrategy::Priority,
                model_patterns: vec!["gpt-5".to_string()],
                members: vec![GatewayMember {
                    provider_id: "p-budget".to_string(),
                    enabled: true,
                    ..GatewayMember::default()
                }],
                lightweight_model: Some("gpt-4o-mini".to_string()),
                lightweight_max_chars: 400,
                daily_budget_usd: Some(0.05),
            },
            GatewayRoutingGroup {
                id: "grp-free".to_string(),
                name: "无上限组".to_string(),
                enabled: true,
                strategy: GatewayRoutingStrategy::Priority,
                model_patterns: vec!["other-*".to_string()],
                members: vec![GatewayMember {
                    provider_id: "p-budget".to_string(),
                    enabled: true,
                    ..GatewayMember::default()
                }],
                ..GatewayRoutingGroup::default()
            },
        ],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            notify_on_failover: false,
            sticky_session_ttl_secs: 0,
            budget_action: balancehub_core::models::GatewayBudgetAction::Block,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 轻量短文本无工具请求自动分流至 gpt-4o-mini，并携带响应头与遥测标记
    let offload_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-intent-budget")
        .json(&json!({
            "model": "gpt-5",
            "messages": [{"role": "user", "content": "生成一个简短标题"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(offload_resp.status(), StatusCode::OK);
    assert_eq!(
        offload_resp
            .headers()
            .get("x-balancehub-intent-offloaded")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(
        offload_resp
            .headers()
            .get("x-balancehub-offloaded-model")
            .and_then(|v| v.to_str().ok()),
        Some("gpt-4o-mini")
    );
    assert_eq!(seen_models.lock().unwrap().as_slice(), &["gpt-4o-mini"]);

    // 2. 第一笔请求估算消费 = 0.1M * $1 + 0.01M * $2 = $0.12 >= $0.05，
    //    故 grp-capped 下一笔请求应被单组 24h 预算护栏熔断返回 429
    let blocked_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-intent-budget")
        .json(&json!({
            "model": "gpt-5",
            "tools": [{"type": "function", "function": {"name": "search"}}],
            "messages": [{"role": "user", "content": "search docs"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let blocked_body = blocked_resp.text().await.unwrap();
    assert!(blocked_body.contains("限额主力组"));

    // 3. 另一路由组 grp-free（通过 Magpie `group/grp-free/other-1` 模型语法指定）不受 grp-capped 预算限制
    let other_resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-intent-budget")
        .json(&json!({
            "model": "group/grp-free/other-1",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(other_resp.status(), StatusCode::OK);
    assert!(other_resp
        .headers()
        .get("x-balancehub-intent-offloaded")
        .is_none());
    assert_eq!(
        seen_models.lock().unwrap().last().map(String::as_str),
        Some("other-1")
    );

    // 4. 状态快照包含按组汇总的 24h 消费，日志记录包含 intent_offloaded = true
    let live_status = manager.status();
    let capped_spend = live_status
        .group_spend_24h
        .get("grp-capped")
        .copied()
        .unwrap_or(0.0);
    assert!(
        capped_spend >= 0.1,
        "expected >= 0.10 USD, got {capped_spend}"
    );
    let logs = manager.recent_logs(10);
    assert!(logs
        .iter()
        .any(|r| r.intent_offloaded && r.resolved_model == "gpt-4o-mini"));

    manager.stop().await;
}

#[tokio::test]
async fn gateway_non_stream_fake_200_empty_html_and_json_error_failover() {
    let empty_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Body::empty())
                .unwrap()
        }),
    ))
    .await;

    let html_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/html")
                .body(Body::from(
                    "<!DOCTYPE html><html><body>Just a moment...</body></html>",
                ))
                .unwrap()
        }),
    ))
    .await;

    let fake_json_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "error": {
                        "message": "当前分组无可用渠道",
                        "type": "new_api_error"
                    }
                })),
            )
        }),
    ))
    .await;

    let ok_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "id": "chatcmpl-real-ok",
                    "object": "chat.completion",
                    "model": "gpt-4o",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "survived fake 200s"},
                        "finish_reason": "stop"
                    }],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                })),
            )
        }),
    ))
    .await;

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let mut data = AppData {
        providers: vec![
            make_provider("p-empty", "空包站", &empty_upstream, "sk-1", 10.0),
            make_provider("p-html", "拦截页站", &html_upstream, "sk-2", 10.0),
            make_provider(
                "p-fakejson",
                "假200错误站",
                &fake_json_upstream,
                "sk-3",
                10.0,
            ),
            make_provider("p-ok", "真实正常站", &ok_upstream, "sk-4", 10.0),
        ],
        ..AppData::default()
    };
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-fake200".to_string(),
        default_group_id: Some("grp-f200".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-f200".to_string(),
            name: "假200容灾池".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["*".to_string()],
            members: vec![
                GatewayMember {
                    provider_id: "p-empty".to_string(),
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "p-html".to_string(),
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "p-fakejson".to_string(),
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "p-ok".to_string(),
                    ..GatewayMember::default()
                },
            ],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            max_attempts: 4,
            notify_on_failover: false,
            sticky_session_ttl_secs: 0,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-fake200")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "ping"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-balancehub-failovers")
            .and_then(|v| v.to_str().ok()),
        Some("3")
    );
    assert_eq!(
        resp.headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("p-ok")
    );
    assert!(resp.headers().get("x-balancehub-request-id").is_some());
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "survived fake 200s"
    );

    manager.stop().await;
}

#[tokio::test]
async fn gateway_codex_and_gemini_to_anthropic_and_gemini_count_tokens() {
    use axum::response::IntoResponse;
    use std::sync::Mutex;

    let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_for_route = Arc::clone(&seen_bodies);

    let anthropic_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/messages",
        post(move |Json(req): Json<Value>| {
            let seen = Arc::clone(&seen_for_route);
            async move {
                seen.lock().unwrap().push(req.clone());
                let is_stream = req.get("stream").and_then(Value::as_bool).unwrap_or(false);
                if is_stream {
                    let sse = concat!(
                        "event: message_start\n",
                        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_ant_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"content\":[],\"usage\":{\"input_tokens\":20,\"cache_read_input_tokens\":80,\"output_tokens\":0}}}\n\n",
                        "event: content_block_start\n",
                        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello from Claude\"}}\n\n",
                        "event: content_block_stop\n",
                        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\n",
                        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":12}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "msg_ant_sync",
                            "type": "message",
                            "role": "assistant",
                            "model": "claude-sonnet-4-5",
                            "content": [{ "type": "text", "text": "Codex on Claude OK" }],
                            "stop_reason": "end_turn",
                            "usage": {
                                "input_tokens": 30,
                                "cache_read_input_tokens": 70,
                                "output_tokens": 15
                            }
                        })),
                    )
                        .into_response()
                }
            }
        }),
    ))
    .await;

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let mut data = AppData {
        providers: vec![make_provider(
            "p-claude",
            "Claude 上游站",
            &anthropic_upstream,
            "sk-ant-test",
            20.0,
        )],
        ..AppData::default()
    };
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-mesh".to_string(),
        default_group_id: Some("grp-mesh".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-mesh".to_string(),
            name: "全协议转Claude池".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["*".to_string()],
            members: vec![GatewayMember {
                provider_id: "p-claude".to_string(),
                model_override: Some("claude-sonnet-4-5".to_string()),
                upstream_protocol: GatewayUpstreamProtocol::AnthropicMessages,
                ..GatewayMember::default()
            }],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            max_attempts: 2,
            notify_on_failover: false,
            sticky_session_ttl_secs: 60,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. Codex /v1/responses 非流式（含 reasoning.effort）转 Anthropic /v1/messages
    let sync_resp = client
        .post(format!("{}/v1/responses", status.base_url))
        .header("authorization", "Bearer bh-gw-mesh")
        .json(&json!({
            "model": "gpt-5-codex",
            "instructions": "Be terse",
            "reasoning": { "effort": "medium" },
            "input": "Say hi"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sync_resp.status(), StatusCode::OK);
    assert_eq!(
        sync_resp
            .headers()
            .get("x-balancehub-translated")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let sync_body: Value = sync_resp.json().await.unwrap();
    assert_eq!(sync_body["object"], "response");
    assert_eq!(sync_body["output_text"], "Codex on Claude OK");

    // 验证上游收到的 Anthropic 请求已将 reasoning.effort 映射为 extended thinking
    {
        let recorded = seen_bodies.lock().unwrap();
        assert_eq!(recorded[0]["thinking"]["type"], "enabled");
        assert_eq!(recorded[0]["thinking"]["budget_tokens"], 10240);
    }

    // 2. Codex /v1/responses 流式 SSE 转 Anthropic /v1/messages
    let stream_resp = client
        .post(format!("{}/v1/responses", status.base_url))
        .header("authorization", "Bearer bh-gw-mesh")
        .json(&json!({
            "model": "gpt-5-codex",
            "stream": true,
            "input": "Stream hi"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stream_resp.status(), StatusCode::OK);
    let stream_text = stream_resp.text().await.unwrap();
    assert!(stream_text.contains("event: response.output_text.delta"));
    assert!(stream_text.contains("Hello from Claude"));
    assert!(stream_text.contains("event: response.completed"));

    // 3. Gemini /v1beta/models/...:streamGenerateContent 转 Anthropic /v1/messages
    let gemini_resp = client
        .post(format!(
            "{}/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse",
            status.base_url
        ))
        .header("x-goog-api-key", "bh-gw-mesh")
        .json(&json!({
            "contents": [{ "role": "user", "parts": [{ "text": "Hi from Gemini CLI" }] }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(gemini_resp.status(), StatusCode::OK);
    let gemini_text = gemini_resp.text().await.unwrap();
    assert!(gemini_text.contains("Hello from Claude"));
    assert!(gemini_text.contains("\"finishReason\":\"STOP\""));

    // 4. Gemini :countTokens 跨协议自动本地回退估算
    let count_resp = client
        .post(format!(
            "{}/v1beta/models/gemini-2.5-pro:countTokens",
            status.base_url
        ))
        .header("x-goog-api-key", "bh-gw-mesh")
        .json(&json!({
            "contents": [{ "role": "user", "parts": [{ "text": "Count these tokens accurately please." }] }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(count_resp.status(), StatusCode::OK);
    assert_eq!(
        count_resp
            .headers()
            .get("x-balancehub-count-tokens-source")
            .and_then(|v| v.to_str().ok()),
        Some("local-estimate")
    );
    let count_body: Value = count_resp.json().await.unwrap();
    assert!(count_body["totalTokens"].as_u64().unwrap_or(0) >= 8);

    // 验证全链路遥测记录保留了 Anthropic 缓存读 Token（80 / 70）
    let logs = manager.recent_logs(10);
    assert!(logs.iter().any(|r| r.cached_tokens == Some(70)));
    assert!(logs.iter().any(|r| r.cached_tokens == Some(80)));

    manager.stop().await;
}

#[tokio::test]
async fn gateway_anthropic_passthrough_auto_fallback_to_chat_and_skips_model_not_found_404() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 节点 1：原生支持 /v1/messages 但该模型不存在（返回语义 404 model_not_found），
    // 绝不能白发一次 /v1/chat/completions 回退，而是直接故障转移到节点 2。
    let node1_chat_hits = Arc::new(AtomicUsize::new(0));
    let node1_chat_hits_route = Arc::clone(&node1_chat_hits);
    let model_missing_upstream = spawn_mock_upstream(
        Router::new()
            .route(
                "/v1/messages",
                post(|| async {
                    (
                        StatusCode::NOT_FOUND,
                        Json(json!({
                            "type": "error",
                            "error": {
                                "type": "not_found_error",
                                "message": "model: claude-opus-4-6 not found"
                            }
                        })),
                    )
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move || {
                    let hits = Arc::clone(&node1_chat_hits_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            Json(json!({
                                "id": "should-not-hit",
                                "choices": [{"index": 0, "message": {"role": "assistant", "content": "wrong"}, "finish_reason": "stop"}]
                            })),
                        )
                    }
                }),
            ),
    )
    .await;

    // 节点 2：纯 OpenAI 中转站，未实现 /v1/messages（返回 404 Invalid URL），
    // 但实现了 /v1/chat/completions；透传节点应自动在同一站降级转译成功。
    let openai_only_upstream = spawn_mock_upstream(
        Router::new()
            .route(
                "/v1/messages",
                post(|| async {
                    (
                        StatusCode::NOT_FOUND,
                        Json(json!({
                            "error": {
                                "message": "Invalid URL (POST /v1/messages)",
                                "type": "invalid_request_error"
                            }
                        })),
                    )
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "chatcmpl-fb-ok",
                            "object": "chat.completion",
                            "model": "claude-opus-4-6",
                            "choices": [{
                                "index": 0,
                                "message": {"role": "assistant", "content": "Claude auto-fallback OK"},
                                "finish_reason": "stop"
                            }],
                            "usage": {"prompt_tokens": 12, "completion_tokens": 6, "total_tokens": 18}
                        })),
                    )
                }),
            ),
    )
    .await;

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let mut data = AppData {
        providers: vec![
            make_provider("p-miss", "缺模型站", &model_missing_upstream, "sk-1", 10.0),
            make_provider(
                "p-oaonly",
                "纯OpenAI站",
                &openai_only_upstream,
                "sk-2",
                10.0,
            ),
        ],
        ..AppData::default()
    };
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-anth-fb".to_string(),
        default_group_id: Some("grp-anth-fb".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-anth-fb".to_string(),
            name: "零配置Claude池".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["*".to_string()],
            members: vec![
                GatewayMember {
                    provider_id: "p-miss".to_string(),
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "p-oaonly".to_string(),
                    ..GatewayMember::default()
                },
            ],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            max_attempts: 3,
            notify_on_failover: false,
            sticky_session_ttl_secs: 0,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let resp = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "bh-gw-anth-fb")
        .header("anthropic-version", "2023-06-01")
        .json(&json!({
            "model": "claude-opus-4-6",
            "max_tokens": 128,
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("p-oaonly")
    );
    assert_eq!(
        resp.headers()
            .get("x-balancehub-fallback-chat")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(
        resp.headers()
            .get("x-balancehub-translated")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(
        node1_chat_hits.load(Ordering::SeqCst),
        0,
        "model_not_found 404 must failover directly instead of wasting a chat fallback"
    );
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["content"][0]["text"], "Claude auto-fallback OK");

    manager.stop().await;
}

#[tokio::test]
async fn gateway_stream_for_non_stream_recovers_mid_stream_drop_and_emits_request_id_on_429() {
    use futures_util::stream;

    // 上游 1：收到 stream:true 后先吐一个有效首包通过预检，随即中途连接重置断开；
    // 因聚合模式尚未向下游提交任何字节，网关应自动冷却并无缝切换至上游 2。
    let flaky_stream_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let chunks: Vec<Result<axum::body::Bytes, std::io::Error>> = vec![
                Ok(axum::body::Bytes::from_static(
                    b"data: {\"id\":\"cmpl_drop\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n",
                )),
                Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "upstream mid-stream reset",
                )),
            ];
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream::iter(chunks)))
                .unwrap()
        }),
    ))
    .await;

    let healthy_stream_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let sse = concat!(
                "data: {\"id\":\"cmpl_recovered\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"recovered cleanly\"}}]}\n\n",
                "data: {\"id\":\"cmpl_recovered\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4,\"total_tokens\":14}}\n\n",
                "data: [DONE]\n\n"
            );
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from(sse))
                .unwrap()
        }),
    ))
    .await;

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let mut data = AppData {
        providers: vec![
            make_provider("p-drop", "中途断流站", &flaky_stream_upstream, "sk-1", 10.0),
            make_provider(
                "p-recover",
                "恢复健康站",
                &healthy_stream_upstream,
                "sk-2",
                10.0,
            ),
        ],
        ..AppData::default()
    };
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-agg-drop".to_string(),
        default_group_id: Some("grp-agg".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-agg".to_string(),
            name: "流式聚合容灾池".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["*".to_string()],
            members: vec![
                GatewayMember {
                    provider_id: "p-drop".to_string(),
                    ..GatewayMember::default()
                },
                GatewayMember {
                    provider_id: "p-recover".to_string(),
                    ..GatewayMember::default()
                },
            ],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            max_attempts: 3,
            stream_for_non_stream: true,
            notify_on_failover: false,
            sticky_session_ttl_secs: 0,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. 非流式请求转上游流式聚合：上游 1 中途断流后自动切换上游 2 成功聚合返回
    let resp = client
        .post(format!("{}/v1/chat/completions", status.base_url))
        .header("authorization", "Bearer bh-gw-agg-drop")
        .json(&json!({
            "model": "gpt-4o",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-balancehub-provider-id")
            .and_then(|v| v.to_str().ok()),
        Some("p-recover")
    );
    assert_eq!(
        resp.headers()
            .get("x-balancehub-failovers")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(
        resp.headers()
            .get("x-balancehub-stream-aggregated")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "recovered cleanly"
    );

    // 2. Anthropic /v1/messages 401 鉴权失败返回 Anthropic 原生错误信封并附带 x-balancehub-request-id
    let unauth = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "wrong-key")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    assert!(unauth.headers().get("x-balancehub-request-id").is_some());
    let unauth_body: Value = unauth.json().await.unwrap();
    assert_eq!(unauth_body["type"], "error");
    assert_eq!(unauth_body["error"]["type"], "authentication_error");

    manager.stop().await;
}

#[tokio::test]
async fn gateway_sse_client_disconnect_records_partial_usage_and_frees_concurrency() {
    use axum::body::Bytes;
    use futures_util::stream;

    let slow_anthropic_upstream = spawn_mock_upstream(Router::new().route(
        "/v1/messages",
        post(|| async {
            let sse_stream = stream::unfold(0u8, |step| async move {
                match step {
                    0 => {
                        let first = concat!(
                            "event: message_start\n",
                            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_abort\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"content\":[],\"usage\":{\"input_tokens\":500,\"cache_read_input_tokens\":2000,\"output_tokens\":0}}}\n\n",
                            "event: content_block_delta\n",
                            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n"
                        );
                        Some((Ok::<Bytes, std::io::Error>(Bytes::from_static(first.as_bytes())), 1))
                    }
                    1 => {
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let second = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" more\"}}\n\n";
                        Some((Ok::<Bytes, std::io::Error>(Bytes::from_static(second.as_bytes())), 2))
                    }
                    2 => {
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let done = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
                        Some((Ok::<Bytes, std::io::Error>(Bytes::from_static(done.as_bytes())), 3))
                    }
                    _ => None,
                }
            });
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(sse_stream))
                .unwrap()
        }),
    ))
    .await;

    let gw_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let mut data = AppData {
        providers: vec![make_provider(
            "p-claude-slot",
            "单并发 Claude 站",
            &slow_anthropic_upstream,
            "sk-claude-slot",
            10.0,
        )],
        ..AppData::default()
    };
    data.settings.gateway = GatewayConfig {
        enabled: true,
        bind_host: "127.0.0.1".to_string(),
        port: gw_port,
        api_key: "bh-gw-abort".to_string(),
        default_group_id: Some("grp-abort".to_string()),
        routing_groups: vec![GatewayRoutingGroup {
            id: "grp-abort".to_string(),
            name: "断连测试池".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: vec!["*".to_string()],
            members: vec![GatewayMember {
                provider_id: "p-claude-slot".to_string(),
                upstream_protocol: GatewayUpstreamProtocol::AnthropicMessages,
                max_concurrency: 1,
                ..GatewayMember::default()
            }],
            ..GatewayRoutingGroup::default()
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            max_attempts: 1,
            notify_on_failover: false,
            sticky_session_ttl_secs: 0,
            ..GatewayFailoverPolicy::default()
        },
    };

    let core = Arc::new(CoreState::new(data));
    let manager = GatewayManager::new(core);
    let status = manager.start().await.expect("gateway should start");
    let client = reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()
        .unwrap();

    // 1. 发起流式请求，读到首块含 `message_start` 用量的 SSE 后立即主动断开客户端连接
    let mut resp = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "bh-gw-abort")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 128,
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let first_chunk = resp.chunk().await.unwrap().expect("first SSE chunk");
    assert!(String::from_utf8_lossy(&first_chunk).contains("message_start"));
    drop(resp);

    // 2. 等待服务端检测到写断连并触发 SseStreamFinalizer::Drop 落盘遥测、释放唯一并发槽
    let mut abort_logged = false;
    for _ in 0..30 {
        let logs = manager.recent_logs(10);
        if let Some(rec) = logs.first() {
            if rec
                .error
                .as_deref()
                .unwrap_or("")
                .contains("客户端中断流式连接")
            {
                assert_eq!(rec.input_tokens, Some(2500));
                assert_eq!(rec.cached_tokens, Some(2000));
                abort_logged = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        abort_logged,
        "client mid-stream disconnect must record partial usage and abort error in telemetry"
    );

    // 3. 验证唯一的 max_concurrency=1 槽位已立即释放，紧接着的新请求可直接命中该站成功完成
    let next_resp = client
        .post(format!("{}/v1/messages", status.base_url))
        .header("x-api-key", "bh-gw-abort")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 128,
            "stream": true,
            "messages": [{"role": "user", "content": "second"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(next_resp.status(), StatusCode::OK);
    let full_text = next_resp.text().await.unwrap();
    assert!(full_text.contains("message_stop"));

    manager.stop().await;
}
