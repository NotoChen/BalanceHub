//! BalanceHub 内置本地智能路由与自动故障转移网关。
//!
//! 桌面端（`src-tauri`）与无界面服务端（`crates/server`）共用同一套实现：
//! - 对外暴露 OpenAI Chat、OpenAI Responses 与 Anthropic Messages 本地回环端点；
//! - 复用 `balancehub-core` 的中转站凭据、余额、测活健康度、价目表与代理客户端；
//! - 在首字节吐出前遇到 `429` / `5xx` / 连接异常时自动冷却并无缝切换备用节点。

pub mod api;
pub mod catalog;
pub mod count_tokens;
pub mod intent;
pub mod masking;
pub mod router;
pub mod server;
pub mod session;
pub mod stream_aggregate;
pub mod streaming;
pub mod telemetry;
pub mod translate;
pub mod translate_gemini;
pub mod translate_responses;
pub mod upstream;
pub mod usage;

use balancehub_core::{
    models::{
        GatewayAnalytics, GatewayConfig, GatewayHealthProbeResult, GatewayNodeHealth,
        GatewayRequestRecord, GatewayRoutePreview, GatewayRoutePreviewCandidate,
        GatewayRouteTestResult, GatewayRoutingGroup, GatewayStatus, GatewayUpstreamProtocol,
    },
    state::CoreState,
    util::unix_millis,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use tokio::sync::oneshot;

use crate::telemetry::{
    CacheTtlTracker, ConcurrencyTracker, CooldownStore, RpmTracker, StickySessionStore,
    TelemetryStore,
};

struct RunningServer {
    bind_host: String,
    port: u16,
    started_at_ms: i64,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join_handle: tokio::task::JoinHandle<()>,
}

/// 进程内本地网关生命周期与运行时观测管理器。
pub struct GatewayManager {
    core: Arc<CoreState>,
    runtime: Mutex<Option<RunningServer>>,
    last_error: Mutex<Option<String>>,
    cooldowns: Arc<CooldownStore>,
    sticky_sessions: Arc<StickySessionStore>,
    concurrency: Arc<ConcurrencyTracker>,
    rpm: Arc<RpmTracker>,
    cache_ttl: Arc<CacheTtlTracker>,
    telemetry: Arc<TelemetryStore>,
    rr_counter: Arc<AtomicU64>,
}

impl GatewayManager {
    pub fn new(core: Arc<CoreState>) -> Self {
        Self {
            core,
            runtime: Mutex::new(None),
            last_error: Mutex::new(None),
            cooldowns: Arc::new(CooldownStore::default()),
            sticky_sessions: Arc::new(StickySessionStore::default()),
            concurrency: Arc::new(ConcurrencyTracker::default()),
            rpm: Arc::new(RpmTracker::default()),
            cache_ttl: Arc::new(CacheTtlTracker::default()),
            telemetry: Arc::new(TelemetryStore::with_host_persistence()),
            rr_counter: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 按当前配置启动网关；若已在相同监听地址运行则直接返回当前状态。
    pub async fn start(&self) -> Result<GatewayStatus, String> {
        let config = self.current_config();
        let bind_addr = format!("{}:{}", config.bind_host, config.port);

        // 若已在相同地址运行，直接返回状态。
        {
            let guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(running) = guard.as_ref() {
                if running.bind_host == config.bind_host
                    && running.port == config.port
                    && !running.join_handle.is_finished()
                {
                    drop(guard);
                    return Ok(self.status());
                }
            }
        }

        // 先停止旧监听，避免端口冲突。
        self.stop().await;

        let listener = tokio::net::TcpListener::bind(&bind_addr)
            .await
            .map_err(|err| {
                let message = format!("无法监听本地网关地址 {bind_addr}: {err}");
                *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message.clone());
                message
            })?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| format!("读取本地网关监听端口失败: {err}"))?;

        let app_state = server::GatewayAppState {
            core: Arc::clone(&self.core),
            cooldowns: Arc::clone(&self.cooldowns),
            sticky_sessions: Arc::clone(&self.sticky_sessions),
            concurrency: Arc::clone(&self.concurrency),
            rpm: Arc::clone(&self.rpm),
            cache_ttl: Arc::clone(&self.cache_ttl),
            telemetry: Arc::clone(&self.telemetry),
            rr_counter: Arc::clone(&self.rr_counter),
        };
        let app = server::build_router(app_state);
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let join_handle = tokio::spawn(async move {
            let result = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
            if let Err(err) = result {
                log::error!("BalanceHub 本地网关运行异常退出: {err}");
            }
        });

        let started_at_ms = unix_millis() as i64;
        {
            let mut guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(RunningServer {
                bind_host: config.bind_host.clone(),
                port: local_addr.port(),
                started_at_ms,
                shutdown_tx: Some(shutdown_tx),
                join_handle,
            });
        }
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;

        log::info!(
            "BalanceHub 本地网关已启动: http://{}:{}",
            config.bind_host,
            local_addr.port()
        );
        Ok(self.status())
    }

    pub async fn stop(&self) -> GatewayStatus {
        let running = {
            let mut guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(mut server) = running {
            if let Some(tx) = server.shutdown_tx.take() {
                let _ = tx.send(());
            }
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(2), server.join_handle).await;
            log::info!("BalanceHub 本地网关已停止");
        }
        self.status()
    }

    pub async fn sync_with_config(&self) -> Result<GatewayStatus, String> {
        let config = self.current_config();
        if config.enabled {
            self.start().await
        } else {
            Ok(self.stop().await)
        }
    }

    pub fn status(&self) -> GatewayStatus {
        let config = self.current_config();
        let (running, bind_host, port, started_at_ms) = {
            let guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(server) if !server.join_handle.is_finished() => (
                    true,
                    server.bind_host.clone(),
                    server.port,
                    Some(server.started_at_ms),
                ),
                _ => (false, config.bind_host.clone(), config.port, None),
            }
        };
        let last_error = self
            .last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (provider_names, providers_snapshot) = {
            let data = self.core.data.read().unwrap_or_else(|e| e.into_inner());
            let names = data
                .providers
                .iter()
                .map(|p| (p.identity.id.clone(), p.display_label()))
                .collect::<std::collections::HashMap<_, _>>();
            (names, data.providers.clone())
        };
        let active_cooldowns = self.cooldowns.snapshot(&provider_names);
        let cooldown_map: std::collections::HashMap<String, (u64, String)> = active_cooldowns
            .iter()
            .map(|c| (c.provider_id.clone(), (c.remaining_secs, c.reason.clone())))
            .collect();
        let recent_metrics = self.telemetry.recent_provider_metrics(24 * 3600 * 1000);
        let node_health =
            self.build_node_health(&config, &providers_snapshot, &cooldown_map, &recent_metrics);
        let counts = self.telemetry.counters();
        let today_cost_usd = self.telemetry.rolling_24h_cost_usd();
        let group_spend_24h = self.telemetry.rolling_24h_group_costs_usd();
        let budget_exceeded = config
            .failover
            .daily_budget_usd
            .filter(|limit| limit.is_finite() && *limit > 0.0)
            .is_some_and(|limit| today_cost_usd >= limit);
        let host_url = if bind_host.contains(':') && !bind_host.starts_with('[') {
            format!("[{bind_host}]")
        } else {
            bind_host.clone()
        };
        GatewayStatus {
            running,
            enabled: config.enabled,
            bind_host,
            port,
            base_url: format!("http://{host_url}:{port}"),
            api_key: config.api_key,
            started_at_ms,
            last_error,
            total_requests: counts.total,
            success_requests: counts.success,
            failover_requests: counts.failover,
            failed_requests: counts.failed,
            total_input_tokens: counts.input_tokens,
            total_output_tokens: counts.output_tokens,
            total_cached_tokens: counts.cached_tokens,
            total_cost_usd: counts.cost_usd,
            today_cost_usd,
            budget_exceeded,
            active_sticky_sessions: self.sticky_sessions.active_count(),
            in_flight_requests: self.concurrency.total_in_flight(),
            active_cooldowns,
            node_health,
            group_spend_24h,
        }
    }

    fn build_node_health(
        &self,
        config: &GatewayConfig,
        providers: &[balancehub_core::models::Provider],
        cooldown_map: &std::collections::HashMap<String, (u64, String)>,
        recent_metrics: &std::collections::HashMap<String, telemetry::ProviderRecentMetrics>,
    ) -> Vec<GatewayNodeHealth> {
        let provider_by_id: std::collections::HashMap<&str, &balancehub_core::models::Provider> =
            providers
                .iter()
                .map(|p| (p.identity.id.as_str(), p))
                .collect();

        // 收集已启用路由组中的成员配置（合并所属组名与最严格限流阈值）。
        struct NodeSpec {
            group_names: Vec<String>,
            max_concurrency: u16,
            max_rpm: u32,
        }
        let mut specs: std::collections::HashMap<String, NodeSpec> =
            std::collections::HashMap::new();
        for group in &config.routing_groups {
            if !group.enabled {
                continue;
            }
            let gname = if group.name.trim().is_empty() {
                group.id.clone()
            } else {
                group.name.clone()
            };
            for member in &group.members {
                if !member.enabled {
                    continue;
                }
                let Some(provider) = provider_by_id.get(member.provider_id.as_str()) else {
                    continue;
                };
                if !provider.runtime.enabled {
                    continue;
                }
                let entry = specs.entry(member.provider_id.clone()).or_insert(NodeSpec {
                    group_names: Vec::new(),
                    max_concurrency: 0,
                    max_rpm: 0,
                });
                if !entry.group_names.contains(&gname) {
                    entry.group_names.push(gname.clone());
                }
                if member.max_concurrency > 0
                    && (entry.max_concurrency == 0
                        || member.max_concurrency < entry.max_concurrency)
                {
                    entry.max_concurrency = member.max_concurrency;
                }
                if member.max_rpm > 0 && (entry.max_rpm == 0 || member.max_rpm < entry.max_rpm) {
                    entry.max_rpm = member.max_rpm;
                }
            }
        }

        // 未配置路由组时回落展示默认兜底池中的可用节点。
        if specs.is_empty() {
            for provider in providers {
                if provider.runtime.enabled
                    && !provider.identity.base_url.trim().is_empty()
                    && router::provider_has_usable_credential(provider, None)
                {
                    specs.insert(
                        provider.identity.id.clone(),
                        NodeSpec {
                            group_names: Vec::new(),
                            max_concurrency: 0,
                            max_rpm: 0,
                        },
                    );
                }
            }
        }

        let mut rows: Vec<GatewayNodeHealth> = specs
            .into_iter()
            .filter_map(|(provider_id, spec)| {
                let provider = provider_by_id.get(provider_id.as_str())?;
                let metrics = recent_metrics
                    .get(&provider_id)
                    .copied()
                    .unwrap_or_default();
                let recent_success_rate = if metrics.requests > 0 {
                    Some((metrics.success as f64) / (metrics.requests as f64))
                } else {
                    None
                };
                let (cooled_remaining_secs, cooldown_reason) = cooldown_map
                    .get(&provider_id)
                    .map(|(secs, reason)| (Some(*secs), Some(reason.clone())))
                    .unwrap_or((None, None));
                let cache_metrics = self.cache_ttl.snapshot(&provider_id);
                Some(GatewayNodeHealth {
                    provider_id: provider_id.clone(),
                    provider_name: provider.display_label(),
                    group_names: spec.group_names,
                    in_flight: self.concurrency.active_for(&provider_id),
                    max_concurrency: spec.max_concurrency,
                    current_rpm: self.rpm.current_rpm(&provider_id),
                    max_rpm: spec.max_rpm,
                    recent_requests: metrics.requests,
                    recent_success_rate,
                    avg_ttft_ms: metrics.avg_ttft_ms,
                    cache_hit_rate: cache_metrics.cache_hit_rate,
                    observed_cache_ttl_secs: cache_metrics.observed_cache_ttl_secs,
                    available_balance: provider.quota.known.then_some(provider.quota.available),
                    unlimited: provider.quota.unlimited,
                    cooled_remaining_secs,
                    cooldown_reason,
                })
            })
            .collect();

        rows.sort_by(|a, b| {
            b.cooled_remaining_secs
                .is_some()
                .cmp(&a.cooled_remaining_secs.is_some())
                .then_with(|| b.in_flight.cmp(&a.in_flight))
                .then_with(|| b.current_rpm.cmp(&a.current_rpm))
                .then_with(|| b.recent_requests.cmp(&a.recent_requests))
                .then_with(|| a.provider_name.cmp(&b.provider_name))
        });
        rows.truncate(24);
        rows
    }

    pub fn recent_logs(&self, limit: usize) -> Vec<GatewayRequestRecord> {
        self.telemetry.recent(limit)
    }

    pub fn analytics(&self, window_hours: Option<u32>) -> GatewayAnalytics {
        self.telemetry.analytics(window_hours)
    }

    pub fn clear_logs(&self) {
        self.telemetry.clear_logs();
    }

    pub fn clear_cooldowns(&self) {
        self.cooldowns.clear_all();
        self.sticky_sessions.clear_all();
    }

    pub fn clear_provider_cooldown(&self, provider_id: &str) {
        self.cooldowns.clear_provider(provider_id);
    }

    pub fn core(&self) -> &Arc<CoreState> {
        &self.core
    }

    /// 零副作用预演指定模型在当前路由配置下的命中链路与故障转移顺序。
    pub fn preview_route(&self, model: &str, protocol: Option<&str>) -> GatewayRoutePreview {
        let data = self
            .core
            .data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let proto_str = protocol.unwrap_or("anthropicMessages");
        let plan = router::preview_candidates(
            &data,
            model,
            &self.cooldowns,
            Some(&self.concurrency),
            Some(&self.rpm),
        );
        let candidates = plan
            .candidates
            .into_iter()
            .map(|candidate| {
                let will_translate = matches!(
                    (proto_str, candidate.upstream_protocol),
                    ("anthropicMessages", GatewayUpstreamProtocol::OpenAiChat)
                        | ("openaiResponses", GatewayUpstreamProtocol::OpenAiChat)
                        | (
                            "openaiResponses",
                            GatewayUpstreamProtocol::AnthropicMessages
                        )
                        | ("geminiGenerate", GatewayUpstreamProtocol::OpenAiChat)
                        | ("geminiGenerate", GatewayUpstreamProtocol::AnthropicMessages)
                        | ("openaiChat", GatewayUpstreamProtocol::AnthropicMessages)
                );
                GatewayRoutePreviewCandidate {
                    provider_id: candidate.provider.identity.id.clone(),
                    provider_name: candidate.provider.display_label(),
                    target_model: candidate.target_model,
                    upstream_protocol: candidate.upstream_protocol,
                    will_translate,
                    weight: candidate.weight,
                    max_concurrency: candidate.max_concurrency,
                    active_in_flight: candidate.active_in_flight,
                    max_rpm: candidate.max_rpm,
                    current_rpm: candidate.current_rpm,
                    available_balance: candidate
                        .provider
                        .quota
                        .known
                        .then_some(candidate.provider.quota.available),
                    unlimited: candidate.provider.quota.unlimited,
                    cooled_remaining_secs: candidate
                        .cooled_remaining_ms
                        .map(|ms| (ms.max(0) as u64).div_ceil(1000)),
                }
            })
            .collect();

        GatewayRoutePreview {
            requested_model: plan.requested_model,
            resolved_model: plan.resolved_model,
            protocol: proto_str.to_string(),
            group_id: plan.group_id,
            group_name: plan.group_name,
            strategy: plan.strategy,
            candidates,
        }
    }

    /// 根据当前健康中转站池自动生成推荐路由组配置草稿。
    pub fn recommend_groups(&self) -> Vec<GatewayRoutingGroup> {
        let data = self
            .core
            .data
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        router::recommend_routing_groups(&data)
    }

    /// 主动探测本机网关 `/health` 与 `/v1/models` 鉴权连通性。
    pub async fn probe_health(&self) -> GatewayHealthProbeResult {
        let current = self.status();
        if !current.running {
            return GatewayHealthProbeResult {
                ok: false,
                latency_ms: 0,
                model_count: 0,
                message: "本地网关当前未运行".to_string(),
            };
        }
        let started = std::time::Instant::now();
        let client = match reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
        {
            Ok(c) => c,
            Err(err) => {
                return GatewayHealthProbeResult {
                    ok: false,
                    latency_ms: 0,
                    model_count: 0,
                    message: format!("创建探测客户端失败: {err}"),
                };
            }
        };
        let probe_base = local_probe_base_url(&current.bind_host, current.port);
        let url = format!("{probe_base}/v1/models");
        let mut req = client.get(&url);
        if !current.api_key.trim().is_empty() {
            req = req.header("authorization", format!("Bearer {}", current.api_key));
        }
        match req.send().await {
            Ok(resp) => {
                let latency_ms = started.elapsed().as_millis() as u64;
                if !resp.status().is_success() {
                    return GatewayHealthProbeResult {
                        ok: false,
                        latency_ms,
                        model_count: 0,
                        message: format!("网关返回 HTTP {}", resp.status().as_u16()),
                    };
                }
                let model_count = resp
                    .json::<serde_json::Value>()
                    .await
                    .ok()
                    .and_then(|val| val.get("data").and_then(|d| d.as_array()).map(Vec::len))
                    .unwrap_or(0);
                GatewayHealthProbeResult {
                    ok: true,
                    latency_ms,
                    model_count,
                    message: format!(
                        "本地网关响应正常（{latency_ms}ms，汇聚 {model_count} 个模型）"
                    ),
                }
            }
            Err(err) => GatewayHealthProbeResult {
                ok: false,
                latency_ms: started.elapsed().as_millis() as u64,
                model_count: 0,
                message: format!("无法连接本地网关: {err}"),
            },
        }
    }

    /// 向运行中的本地网关发出一次最小真实探针请求，端到端验证路由命中、跨协议互转、故障转移与首字响应。
    pub async fn test_route(
        &self,
        model: &str,
        protocol: Option<&str>,
        group_id: Option<&str>,
    ) -> GatewayRouteTestResult {
        let proto_str = protocol.unwrap_or("anthropicMessages").trim().to_string();
        let trimmed_model = model.trim().to_string();
        let current = self.status();
        if !current.running {
            return GatewayRouteTestResult {
                ok: false,
                status_code: 0,
                latency_ms: 0,
                protocol: proto_str,
                model: trimmed_model,
                provider_id: None,
                provider_name: None,
                group_name: None,
                translated: false,
                fallback_chat: false,
                failovers: 0,
                reply_preview: None,
                error: Some("本地网关当前未运行，请先启动网关后再实测".to_string()),
            };
        }
        if trimmed_model.is_empty() {
            return GatewayRouteTestResult {
                ok: false,
                status_code: 0,
                latency_ms: 0,
                protocol: proto_str,
                model: trimmed_model,
                provider_id: None,
                provider_name: None,
                group_name: None,
                translated: false,
                fallback_chat: false,
                failovers: 0,
                reply_preview: None,
                error: Some("请输入待测模型名称".to_string()),
            };
        }

        let started = std::time::Instant::now();
        let client = match reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(25))
            .build()
        {
            Ok(c) => c,
            Err(err) => {
                return GatewayRouteTestResult {
                    ok: false,
                    status_code: 0,
                    latency_ms: 0,
                    protocol: proto_str,
                    model: trimmed_model,
                    provider_id: None,
                    provider_name: None,
                    group_name: None,
                    translated: false,
                    fallback_chat: false,
                    failovers: 0,
                    reply_preview: None,
                    error: Some(format!("创建测试客户端失败: {err}")),
                };
            }
        };

        let probe_base = local_probe_base_url(&current.bind_host, current.port);
        let group_prefix = group_id
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|gid| format!("/g/{gid}"))
            .unwrap_or_default();

        let (path, payload, is_anthropic): (String, serde_json::Value, bool) =
            match proto_str.as_str() {
                "openaiChat" => (
                    "/v1/chat/completions".to_string(),
                    serde_json::json!({
                        "model": trimmed_model,
                        "max_tokens": 16,
                        "stream": false,
                        "messages": [{ "role": "user", "content": "Reply with OK" }]
                    }),
                    false,
                ),
                "openaiResponses" => (
                    "/v1/responses".to_string(),
                    serde_json::json!({
                        "model": trimmed_model,
                        "max_output_tokens": 16,
                        "stream": false,
                        "input": "Reply with OK"
                    }),
                    false,
                ),
                "geminiGenerate" => (
                    format!("/v1beta/models/{trimmed_model}:generateContent"),
                    serde_json::json!({
                        "contents": [{ "role": "user", "parts": [{ "text": "Reply with OK" }] }],
                        "generationConfig": { "maxOutputTokens": 16 }
                    }),
                    false,
                ),
                _ => (
                    "/v1/messages".to_string(),
                    serde_json::json!({
                        "model": trimmed_model,
                        "max_tokens": 16,
                        "stream": false,
                        "messages": [{ "role": "user", "content": "Reply with OK" }]
                    }),
                    true,
                ),
            };

        let url = format!("{probe_base}{group_prefix}{path}");
        let mut req = client.post(&url).json(&payload);
        if !current.api_key.trim().is_empty() {
            if is_anthropic {
                req = req
                    .header("x-api-key", current.api_key.trim())
                    .header("anthropic-version", "2023-06-01");
            } else {
                req = req.header(
                    "authorization",
                    format!("Bearer {}", current.api_key.trim()),
                );
            }
        } else if is_anthropic {
            req = req.header("anthropic-version", "2023-06-01");
        }

        match req.send().await {
            Ok(resp) => {
                let latency_ms = started.elapsed().as_millis() as u64;
                let status_code = resp.status().as_u16();
                let hdr = |name: &str| -> Option<String> {
                    resp.headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(ToOwned::to_owned)
                };
                let provider_id = hdr("x-balancehub-provider-id");
                let mut provider_name = hdr("x-balancehub-provider");
                if let Some(ref pid) = provider_id {
                    let resolved = self
                        .core
                        .data
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .providers
                        .iter()
                        .find(|p| &p.identity.id == pid)
                        .map(|p| p.display_label());
                    if resolved.is_some() {
                        provider_name = resolved;
                    }
                }
                let group_name = hdr("x-balancehub-group");
                let translated = hdr("x-balancehub-translated").as_deref() == Some("1");
                let fallback_chat = hdr("x-balancehub-fallback-chat").as_deref() == Some("1");
                let failovers = hdr("x-balancehub-failovers")
                    .and_then(|v| v.parse::<u8>().ok())
                    .unwrap_or(0);

                let raw_text = resp.text().await.unwrap_or_default();
                let parsed = serde_json::from_str::<serde_json::Value>(&raw_text).ok();
                let ok = (200..300).contains(&status_code);
                let reply_preview = if ok {
                    parsed
                        .as_ref()
                        .and_then(extract_test_reply_preview)
                        .or_else(|| {
                            let trimmed = raw_text.trim();
                            (!trimmed.is_empty()).then(|| truncate_preview(trimmed, 120))
                        })
                } else {
                    None
                };
                let error = if ok {
                    None
                } else {
                    Some(
                        parsed
                            .as_ref()
                            .and_then(|v| {
                                v.get("error")
                                    .and_then(|e| e.get("message").or(Some(e)))
                                    .and_then(serde_json::Value::as_str)
                                    .map(ToOwned::to_owned)
                            })
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| {
                                let trimmed = raw_text.trim();
                                if trimmed.is_empty() {
                                    format!("HTTP {status_code}")
                                } else {
                                    format!(
                                        "HTTP {status_code}: {}",
                                        truncate_preview(trimmed, 160)
                                    )
                                }
                            }),
                    )
                };

                GatewayRouteTestResult {
                    ok,
                    status_code,
                    latency_ms,
                    protocol: proto_str,
                    model: trimmed_model,
                    provider_id,
                    provider_name,
                    group_name,
                    translated,
                    fallback_chat,
                    failovers,
                    reply_preview,
                    error,
                }
            }
            Err(err) => GatewayRouteTestResult {
                ok: false,
                status_code: 0,
                latency_ms: started.elapsed().as_millis() as u64,
                protocol: proto_str,
                model: trimmed_model,
                provider_id: None,
                provider_name: None,
                group_name: None,
                translated: false,
                fallback_chat: false,
                failovers: 0,
                reply_preview: None,
                error: Some(format!("请求本地网关失败: {err}")),
            },
        }
    }

    pub fn round_robin_count(&self) -> u64 {
        self.rr_counter.load(Ordering::Relaxed)
    }

    fn current_config(&self) -> GatewayConfig {
        let data = self.core.data.read().unwrap_or_else(|e| e.into_inner());
        let mut config = data.settings.gateway.clone();
        config.normalize();
        config
    }
}

fn local_probe_base_url(bind_host: &str, port: u16) -> String {
    let trimmed = bind_host.trim();
    let host = match trimmed {
        "" | "0.0.0.0" => "127.0.0.1".to_string(),
        "::" | "[::]" => "[::1]".to_string(),
        other if other.contains(':') && !other.starts_with('[') => format!("[{other}]"),
        other => other.to_string(),
    };
    format!("http://{host}:{port}")
}

fn extract_test_reply_preview(val: &serde_json::Value) -> Option<String> {
    // OpenAI Chat Completions
    if let Some(text) = val
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(serde_json::Value::as_str)
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(truncate_preview(trimmed, 120));
        }
    }
    // Anthropic Messages
    if let Some(arr) = val.get("content").and_then(serde_json::Value::as_array) {
        let joined: String = arr
            .iter()
            .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            return Some(truncate_preview(trimmed, 120));
        }
    }
    // OpenAI Responses API
    if let Some(output_text) = val.get("output_text").and_then(serde_json::Value::as_str) {
        let trimmed = output_text.trim();
        if !trimmed.is_empty() {
            return Some(truncate_preview(trimmed, 120));
        }
    }
    if let Some(arr) = val.get("output").and_then(serde_json::Value::as_array) {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(contents) = item.get("content").and_then(serde_json::Value::as_array) {
                for block in contents {
                    if let Some(t) = block.get("text").and_then(serde_json::Value::as_str) {
                        parts.push(t);
                    }
                }
            }
        }
        let joined = parts.join(" ");
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            return Some(truncate_preview(trimmed, 120));
        }
    }
    // Gemini generateContent
    if let Some(parts) = val
        .get("candidates")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(serde_json::Value::as_array)
    {
        let joined: String = parts
            .iter()
            .filter(|p| p.get("thought").and_then(serde_json::Value::as_bool) != Some(true))
            .filter_map(|p| p.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            return Some(truncate_preview(trimmed, 120));
        }
    }
    None
}

fn truncate_preview(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in input.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}
