//! 桌面端（`src-tauri`）与无界面服务端（`crates/server`）共享的本地网关命令真源。

use balancehub_core::{
    models::{
        generate_gateway_api_key, GatewayAnalytics, GatewayConfig, GatewayHealthProbeResult,
        GatewayRequestRecord, GatewayRoutePreview, GatewayRouteTestResult, GatewayRoutingGroup,
        GatewayStatus,
    },
    storage,
};
use serde::de::DeserializeOwned;
use serde_json::{to_value, Value};
use std::sync::{Arc, OnceLock};

use crate::GatewayManager;

pub const COMMANDS: &[&str] = &[
    "get_gateway_status",
    "start_gateway",
    "stop_gateway",
    "save_gateway_config",
    "regenerate_gateway_api_key",
    "list_gateway_logs",
    "clear_gateway_logs",
    "get_gateway_analytics",
    "clear_gateway_cooldowns",
    "clear_gateway_provider_cooldown",
    "preview_gateway_route",
    "test_gateway_route",
    "probe_gateway_health",
    "recommend_gateway_groups",
];

static SHARED_GATEWAY: OnceLock<Arc<GatewayManager>> = OnceLock::new();

pub fn install(manager: Arc<GatewayManager>) {
    let _ = SHARED_GATEWAY.set(manager);
}

fn manager() -> Result<&'static Arc<GatewayManager>, String> {
    SHARED_GATEWAY
        .get()
        .ok_or_else(|| "本地网关管理器尚未初始化".to_string())
}

fn arg<T: DeserializeOwned>(args: &Value, key: &str) -> Result<T, String> {
    let value = args
        .get(key)
        .cloned()
        .ok_or_else(|| format!("缺少参数 {key}"))?;
    serde_json::from_value(value).map_err(|err| format!("参数 {key} 格式无效: {err}"))
}

fn opt_arg<T: DeserializeOwned>(args: &Value, key: &str) -> Result<Option<T>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|err| format!("参数 {key} 格式无效: {err}")),
    }
}

pub fn mutate_gateway_config<F>(manager: &GatewayManager, mutator: F) -> Result<(), String>
where
    F: FnOnce(&mut GatewayConfig),
{
    let core = manager.core();
    let _guard = core
        .mutation_gate
        .lock()
        .map_err(|_| "配置写入锁异常".to_string())?;
    let mut snapshot = core
        .data
        .read()
        .map_err(|_| "读取应用配置失败".to_string())?
        .clone();
    mutator(&mut snapshot.settings.gateway);
    snapshot.settings.gateway.normalize();
    snapshot.settings.gateway.ensure_api_key();
    storage::save_app_data(&snapshot)?;
    if let Ok(mut data) = core.data.write() {
        data.settings.gateway = snapshot.settings.gateway;
    }
    Ok(())
}

pub async fn get_status(manager: &GatewayManager) -> Result<GatewayStatus, String> {
    let needs_key = {
        let data = manager
            .core()
            .data
            .read()
            .map_err(|_| "读取应用配置失败".to_string())?;
        data.settings.gateway.api_key.trim().is_empty()
    };
    if needs_key {
        let _ = mutate_gateway_config(manager, |_| {});
    }
    Ok(manager.status())
}

pub async fn start(manager: &GatewayManager) -> Result<GatewayStatus, String> {
    mutate_gateway_config(manager, |cfg| {
        cfg.enabled = true;
    })?;
    manager.start().await
}

pub async fn stop(manager: &GatewayManager) -> Result<GatewayStatus, String> {
    mutate_gateway_config(manager, |cfg| {
        cfg.enabled = false;
    })?;
    Ok(manager.stop().await)
}

pub async fn save_config(
    manager: &GatewayManager,
    config: GatewayConfig,
) -> Result<GatewayStatus, String> {
    mutate_gateway_config(manager, |cfg| {
        *cfg = config;
    })?;
    manager.sync_with_config().await
}

pub async fn regenerate_api_key(manager: &GatewayManager) -> Result<GatewayStatus, String> {
    mutate_gateway_config(manager, |cfg| {
        cfg.api_key = generate_gateway_api_key();
    })?;
    Ok(manager.status())
}

pub fn list_logs(
    manager: &GatewayManager,
    limit: Option<usize>,
) -> Result<Vec<GatewayRequestRecord>, String> {
    Ok(manager.recent_logs(limit.unwrap_or(100)))
}

pub fn clear_logs(manager: &GatewayManager) -> Result<GatewayStatus, String> {
    manager.clear_logs();
    Ok(manager.status())
}

pub fn get_analytics(
    manager: &GatewayManager,
    window_hours: Option<u32>,
) -> Result<GatewayAnalytics, String> {
    Ok(manager.analytics(window_hours))
}

pub fn clear_cooldowns(manager: &GatewayManager) -> Result<GatewayStatus, String> {
    manager.clear_cooldowns();
    Ok(manager.status())
}

pub fn clear_provider_cooldown(
    manager: &GatewayManager,
    provider_id: &str,
) -> Result<GatewayStatus, String> {
    manager.clear_provider_cooldown(provider_id);
    Ok(manager.status())
}

pub fn preview_route(
    manager: &GatewayManager,
    model: &str,
    protocol: Option<&str>,
) -> Result<GatewayRoutePreview, String> {
    Ok(manager.preview_route(model, protocol))
}

pub async fn test_route(
    manager: &GatewayManager,
    model: &str,
    protocol: Option<&str>,
    group_id: Option<&str>,
) -> Result<GatewayRouteTestResult, String> {
    Ok(manager.test_route(model, protocol, group_id).await)
}

pub async fn probe_health(manager: &GatewayManager) -> Result<GatewayHealthProbeResult, String> {
    Ok(manager.probe_health().await)
}

pub fn recommend_groups(manager: &GatewayManager) -> Result<Vec<GatewayRoutingGroup>, String> {
    Ok(manager.recommend_groups())
}

pub async fn dispatch(command: &str, args: Value) -> Result<Value, String> {
    let mgr = manager()?;
    match command {
        "get_gateway_status" => to_value(get_status(mgr).await?).map_err(|e| e.to_string()),
        "start_gateway" => to_value(start(mgr).await?).map_err(|e| e.to_string()),
        "stop_gateway" => to_value(stop(mgr).await?).map_err(|e| e.to_string()),
        "save_gateway_config" => {
            let config: GatewayConfig = arg(&args, "config")?;
            to_value(save_config(mgr, config).await?).map_err(|e| e.to_string())
        }
        "regenerate_gateway_api_key" => {
            to_value(regenerate_api_key(mgr).await?).map_err(|e| e.to_string())
        }
        "list_gateway_logs" => {
            let limit: Option<usize> = opt_arg(&args, "limit")?;
            to_value(list_logs(mgr, limit)?).map_err(|e| e.to_string())
        }
        "clear_gateway_logs" => to_value(clear_logs(mgr)?).map_err(|e| e.to_string()),
        "get_gateway_analytics" => {
            let window_hours: Option<u32> = opt_arg(&args, "windowHours")?;
            to_value(get_analytics(mgr, window_hours)?).map_err(|e| e.to_string())
        }
        "clear_gateway_cooldowns" => to_value(clear_cooldowns(mgr)?).map_err(|e| e.to_string()),
        "clear_gateway_provider_cooldown" => {
            let provider_id: String = arg(&args, "providerId")?;
            to_value(clear_provider_cooldown(mgr, &provider_id)?).map_err(|e| e.to_string())
        }
        "preview_gateway_route" => {
            let model: String = arg(&args, "model")?;
            let protocol: Option<String> = opt_arg(&args, "protocol")?;
            to_value(preview_route(mgr, &model, protocol.as_deref())?).map_err(|e| e.to_string())
        }
        "test_gateway_route" => {
            let model: String = arg(&args, "model")?;
            let protocol: Option<String> = opt_arg(&args, "protocol")?;
            let group_id: Option<String> = opt_arg(&args, "groupId")?;
            to_value(test_route(mgr, &model, protocol.as_deref(), group_id.as_deref()).await?)
                .map_err(|e| e.to_string())
        }
        "probe_gateway_health" => to_value(probe_health(mgr).await?).map_err(|e| e.to_string()),
        "recommend_gateway_groups" => to_value(recommend_groups(mgr)?).map_err(|e| e.to_string()),
        _ => Err(format!("未知网关命令: {command}")),
    }
}
