use crate::{
    models::{
        GatewayAnalytics, GatewayConfig, GatewayHealthProbeResult, GatewayRequestRecord,
        GatewayRoutePreview, GatewayRouteTestResult, GatewayRoutingGroup, GatewayStatus,
    },
    state::AppState,
    tray,
};
use tauri::{AppHandle, State};

#[tauri::command]
pub(crate) async fn get_gateway_status(
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    balancehub_gateway::api::get_status(&state.gateway).await
}

#[tauri::command]
pub(crate) async fn start_gateway(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    let status = balancehub_gateway::api::start(&state.gateway).await?;
    tray::refresh_from_state(&app);
    Ok(status)
}

#[tauri::command]
pub(crate) async fn stop_gateway(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    let status = balancehub_gateway::api::stop(&state.gateway).await?;
    tray::refresh_from_state(&app);
    Ok(status)
}

#[tauri::command]
pub(crate) async fn save_gateway_config(
    app: AppHandle,
    state: State<'_, AppState>,
    config: GatewayConfig,
) -> Result<GatewayStatus, String> {
    let status = balancehub_gateway::api::save_config(&state.gateway, config).await?;
    tray::refresh_from_state(&app);
    Ok(status)
}

#[tauri::command]
pub(crate) async fn regenerate_gateway_api_key(
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    balancehub_gateway::api::regenerate_api_key(&state.gateway).await
}

#[tauri::command]
pub(crate) async fn list_gateway_logs(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<GatewayRequestRecord>, String> {
    balancehub_gateway::api::list_logs(&state.gateway, limit)
}

#[tauri::command]
pub(crate) async fn clear_gateway_logs(
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    balancehub_gateway::api::clear_logs(&state.gateway)
}

#[tauri::command]
pub(crate) async fn get_gateway_analytics(
    state: State<'_, AppState>,
    window_hours: Option<u32>,
) -> Result<GatewayAnalytics, String> {
    balancehub_gateway::api::get_analytics(&state.gateway, window_hours)
}

#[tauri::command]
pub(crate) async fn clear_gateway_cooldowns(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<GatewayStatus, String> {
    let status = balancehub_gateway::api::clear_cooldowns(&state.gateway)?;
    tray::refresh_from_state(&app);
    Ok(status)
}

#[tauri::command]
pub(crate) async fn clear_gateway_provider_cooldown(
    app: AppHandle,
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<GatewayStatus, String> {
    let status = balancehub_gateway::api::clear_provider_cooldown(&state.gateway, &provider_id)?;
    tray::refresh_from_state(&app);
    Ok(status)
}

#[tauri::command]
pub(crate) async fn preview_gateway_route(
    state: State<'_, AppState>,
    model: String,
    protocol: Option<String>,
) -> Result<GatewayRoutePreview, String> {
    balancehub_gateway::api::preview_route(&state.gateway, &model, protocol.as_deref())
}

#[tauri::command]
pub(crate) async fn test_gateway_route(
    state: State<'_, AppState>,
    model: String,
    protocol: Option<String>,
    group_id: Option<String>,
) -> Result<GatewayRouteTestResult, String> {
    balancehub_gateway::api::test_route(
        &state.gateway,
        &model,
        protocol.as_deref(),
        group_id.as_deref(),
    )
    .await
}

#[tauri::command]
pub(crate) async fn probe_gateway_health(
    state: State<'_, AppState>,
) -> Result<GatewayHealthProbeResult, String> {
    balancehub_gateway::api::probe_health(&state.gateway).await
}

#[tauri::command]
pub(crate) fn recommend_gateway_groups(
    state: State<'_, AppState>,
) -> Result<Vec<GatewayRoutingGroup>, String> {
    balancehub_gateway::api::recommend_groups(&state.gateway)
}
