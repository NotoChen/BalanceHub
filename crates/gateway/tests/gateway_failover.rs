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
        GatewayRoutingGroup, GatewayRoutingStrategy, Provider, ProviderAuth, ProviderAutomation,
        ProviderCapabilities, ProviderCli, ProviderIdentity, ProviderNotification,
        ProviderProtocol, ProviderProxy, ProviderQuota, ProviderRuntime, ProviderStatus,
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
                        "choices": [{"message": {"role": "assistant", "content": "hello from backup"}}]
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
                    let sse = "event: message_start\ndata: {\"type\":\"message_start\"}\n\ndata: [DONE]\n\n";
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
    data.providers = vec![
        make_provider("p-429", "Primary429", &upstream_429, "sk-primary", 50.0),
        make_provider("p-zero", "ZeroBalance", &upstream_zero, "sk-zero", 0.0),
        make_provider("p-ok", "BackupOK", &upstream_ok, "sk-backup-ok", 100.0),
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
                    enabled: true,
                },
                GatewayMember {
                    provider_id: "p-zero".to_string(),
                    api_key_local_id: None,
                    model_override: None,
                    enabled: true,
                },
                GatewayMember {
                    provider_id: "p-ok".to_string(),
                    api_key_local_id: None,
                    model_override: None,
                    enabled: true,
                },
            ],
        }],
        model_aliases: Vec::new(),
        failover: GatewayFailoverPolicy {
            max_attempts: 3,
            cooldown_429_secs: 60,
            cooldown_5xx_secs: 30,
            connect_timeout_secs: 5,
            read_timeout_secs: 15,
            skip_zero_balance: true,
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
    assert_eq!(latest_status.active_cooldowns.len(), 1);
    assert_eq!(latest_status.active_cooldowns[0].provider_id, "p-429");

    let logs = manager.recent_logs(10);
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0].protocol, "anthropicMessages");
    assert_eq!(logs[1].failover_count, 1);

    manager.stop().await;
}
