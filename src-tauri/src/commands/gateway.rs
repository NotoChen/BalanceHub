use crate::{
    models::{generate_gateway_api_key, GatewayConfig, GatewayRequestRecord, GatewayStatus},
    state::AppState,
    storage,
};
use tauri::State;

fn mutate_gateway_config<F>(state: &AppState, mutator: F) -> Result<(), String>
where
    F: FnOnce(&mut GatewayConfig),
{
    let _guard = state
        .core
        .mutation_gate
        .lock()
        .map_err(|_| "配置写入锁异常".to_string())?;
    let mut snapshot = state
        .core
        .data
        .read()
        .map_err(|_| "读取应用配置失败".to_string())?
        .clone();
    mutator(&mut snapshot.settings.gateway);
    snapshot.settings.gateway.normalize();
    snapshot.settings.gateway.ensure_api_key();
    storage::save_app_data(&snapshot)?;
    if let Ok(mut data) = state.core.data.write() {
        data.settings.gateway = snapshot.settings.gateway;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn get_gateway_status(
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    let needs_key = {
        let data = state
            .core
            .data
            .read()
            .map_err(|_| "读取应用配置失败".to_string())?;
        data.settings.gateway.api_key.trim().is_empty()
    };
    if needs_key {
        let _ = mutate_gateway_config(&state, |_| {});
    }
    Ok(state.gateway.status())
}

#[tauri::command]
pub(crate) async fn start_gateway(state: State<'_, AppState>) -> Result<GatewayStatus, String> {
    mutate_gateway_config(&state, |cfg| {
        cfg.enabled = true;
    })?;
    state.gateway.start().await
}

#[tauri::command]
pub(crate) async fn stop_gateway(state: State<'_, AppState>) -> Result<GatewayStatus, String> {
    mutate_gateway_config(&state, |cfg| {
        cfg.enabled = false;
    })?;
    Ok(state.gateway.stop().await)
}

#[tauri::command]
pub(crate) async fn save_gateway_config(
    state: State<'_, AppState>,
    config: GatewayConfig,
) -> Result<GatewayStatus, String> {
    mutate_gateway_config(&state, |cfg| {
        *cfg = config;
    })?;
    state.gateway.sync_with_config().await
}

#[tauri::command]
pub(crate) async fn regenerate_gateway_api_key(
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    mutate_gateway_config(&state, |cfg| {
        cfg.api_key = generate_gateway_api_key();
    })?;
    Ok(state.gateway.status())
}

#[tauri::command]
pub(crate) async fn list_gateway_logs(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<GatewayRequestRecord>, String> {
    Ok(state.gateway.recent_logs(limit.unwrap_or(100)))
}

#[tauri::command]
pub(crate) async fn clear_gateway_cooldowns(
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    state.gateway.clear_cooldowns();
    Ok(state.gateway.status())
}
