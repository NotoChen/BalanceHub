//! BalanceHub 内置本地智能路由与自动故障转移网关。
//!
//! 桌面端（`src-tauri`）与无界面服务端（`crates/server`）共用同一套实现：
//! - 对外暴露 OpenAI Chat、OpenAI Responses 与 Anthropic Messages 本地回环端点；
//! - 复用 `balancehub-core` 的中转站凭据、余额、测活健康度、价目表与代理客户端；
//! - 在首字节吐出前遇到 `429` / `5xx` / 连接异常时自动冷却并无缝切换备用节点。

pub mod router;
pub mod server;
pub mod telemetry;
pub mod translate;
pub mod upstream;
pub mod usage;

use balancehub_core::{
    models::{GatewayConfig, GatewayRequestRecord, GatewayStatus},
    state::CoreState,
    util::unix_millis,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use tokio::sync::oneshot;

use crate::telemetry::{CooldownStore, TelemetryStore};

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
            telemetry: Arc::new(TelemetryStore::default()),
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
        let provider_names = {
            let data = self.core.data.read().unwrap_or_else(|e| e.into_inner());
            data.providers
                .iter()
                .map(|p| (p.identity.id.clone(), p.display_label()))
                .collect::<std::collections::HashMap<_, _>>()
        };
        let active_cooldowns = self.cooldowns.snapshot(&provider_names);
        let counts = self.telemetry.counters();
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
            active_cooldowns,
        }
    }

    pub fn recent_logs(&self, limit: usize) -> Vec<GatewayRequestRecord> {
        self.telemetry.recent(limit)
    }

    pub fn clear_cooldowns(&self) {
        self.cooldowns.clear_all();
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
