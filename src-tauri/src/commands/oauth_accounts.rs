//! OAuth 账号命令。
//!
//! 业务实现全部来自 `balancehub_core::api`。桌面只保留三件宿主相关的事：
//! 打开授权页面（系统浏览器）、选择本地导出路径，以及把结果原样回给前端。

use super::dispatch_value;
use crate::{
    contracts::OAuthExportResult,
    models::*,
    services::{oauth_accounts::login, provider_service::ProviderService},
};
use serde_json::{json, Value};

#[tauri::command]
pub(crate) async fn start_oauth_login(
    vendor: OAuthVendor,
    provider_id: Option<String>,
) -> Result<Value, String> {
    dispatch_value(
        "start_oauth_login",
        json!({ "vendor": vendor, "providerId": provider_id }),
    )
    .await
}
#[tauri::command]
pub(crate) async fn list_oauth_logins() -> Result<Value, String> {
    dispatch_value("list_oauth_logins", json!({})).await
}
#[tauri::command]
pub(crate) async fn cancel_oauth_login(id: String) -> Result<Value, String> {
    dispatch_value("cancel_oauth_login", json!({ "id": id })).await
}
#[tauri::command]
pub(crate) async fn submit_oauth_callback(id: String, value: String) -> Result<Value, String> {
    dispatch_value("submit_oauth_callback", json!({ "id": id, "value": value })).await
}
#[tauri::command]
pub(crate) async fn retry_oauth_login_save(id: String) -> Result<Value, String> {
    dispatch_value("retry_oauth_login_save", json!({ "id": id })).await
}
#[tauri::command]
pub(crate) async fn open_oauth_login_page(id: String) -> Result<(), String> {
    login::reopen(id).await
}

#[tauri::command]
pub(crate) async fn preview_oauth_import(
    files: Vec<OAuthImportFile>,
    paths: Vec<String>,
    vendor: Option<OAuthVendor>,
) -> Result<Value, String> {
    dispatch_value(
        "preview_oauth_import",
        json!({ "files": files, "paths": paths, "vendor": vendor }),
    )
    .await
}
#[tauri::command]
pub(crate) async fn discard_oauth_import(token: String) -> Result<Value, String> {
    dispatch_value("discard_oauth_import", json!({ "token": token })).await
}
#[tauri::command]
pub(crate) async fn apply_oauth_import(request: OAuthImportRequest) -> Result<Value, String> {
    dispatch_value("apply_oauth_import", json!({ "request": request })).await
}
#[tauri::command]
pub(crate) async fn get_oauth_account(id: String) -> Result<Value, String> {
    dispatch_value("get_oauth_account", json!({ "id": id })).await
}
#[tauri::command]
pub(crate) async fn set_oauth_renewal(id: String, enabled: bool) -> Result<Value, String> {
    dispatch_value("set_oauth_renewal", json!({ "id": id, "enabled": enabled })).await
}
#[tauri::command]
pub(crate) async fn update_oauth_account(
    id: String,
    name: String,
    remark: String,
    refresh_interval: u64,
) -> Result<Value, String> {
    dispatch_value(
        "update_oauth_account",
        json!({ "id": id, "name": name, "remark": remark, "refreshInterval": refresh_interval }),
    )
    .await
}
#[tauri::command]
pub(crate) async fn get_oauth_credential(id: String) -> Result<Value, String> {
    dispatch_value("get_oauth_credential", json!({ "id": id })).await
}
#[tauri::command]
pub(crate) async fn replace_oauth_credential(
    id: String,
    content: String,
    revision: u64,
) -> Result<Value, String> {
    dispatch_value(
        "replace_oauth_credential",
        json!({ "id": id, "content": content, "revision": revision }),
    )
    .await
}
/// 桌面导出到用户选择的文件；浏览器版改用 `export_oauth_account_text`。
#[tauri::command]
pub(crate) async fn export_oauth_account(
    id: String,
    format: OAuthExportFormat,
    path: String,
    pause_renewal: bool,
) -> Result<OAuthExportResult, String> {
    ProviderService::new()
        .export_oauth_file(id, format, path, pause_renewal)
        .await
}
