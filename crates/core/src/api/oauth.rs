//! OAuth 账号命令。
//!
//! 账号授权与授权文件交换只依赖 HTTP 与核心服务，桌面与服务端共用同一份实现。
//! 打开授权页面属于宿主能力：核心只给出经过校验的地址，由桌面交给系统浏览器、
//! 浏览器版交给当前标签页。

use serde_json::Value;

use super::{arg, blocking, optional, to_value};
use crate::{
    contracts::{provider_views, ProviderView},
    models::*,
    services::{
        oauth_accounts::{imports, login},
        provider_service::ProviderService,
    },
};

pub const COMMANDS: &[&str] = &[
    "start_oauth_login",
    "list_oauth_logins",
    "cancel_oauth_login",
    "submit_oauth_callback",
    "retry_oauth_login_save",
    "oauth_login_url",
    "preview_oauth_import",
    "discard_oauth_import",
    "apply_oauth_import",
    "get_oauth_account",
    "set_oauth_renewal",
    "update_oauth_account",
    "get_oauth_credential",
    "replace_oauth_credential",
    "export_oauth_account_text",
];

pub async fn handle(command: &str, args: &Value) -> Result<Value, String> {
    let service = ProviderService::new();
    match command {
        // ── OAuth 授权 ────────────────────────────────────────────────
        "start_oauth_login" => {
            let vendor: OAuthVendor = arg(args, "vendor")?;
            let provider_id: Option<String> = optional(args, "providerId")?;
            to_value(login::start(vendor, provider_id).await?)
        }
        "list_oauth_logins" => to_value(login::list()),
        "cancel_oauth_login" => {
            let id: String = arg(args, "id")?;
            login::cancel(&id)?;
            Ok(Value::Null)
        }
        "submit_oauth_callback" => {
            let id: String = arg(args, "id")?;
            let value: String = arg(args, "value")?;
            login::submit(&id, &value)?;
            Ok(Value::Null)
        }
        "retry_oauth_login_save" => {
            let id: String = arg(args, "id")?;
            login::retry_save(id)?;
            Ok(Value::Null)
        }
        "oauth_login_url" => {
            let id: String = arg(args, "id")?;
            to_value(login::authorization_url(&id)?)
        }
        "preview_oauth_import" => {
            let files: Vec<OAuthImportFile> = arg(args, "files")?;
            let paths: Vec<String> = arg(args, "paths")?;
            let vendor: Option<OAuthVendor> = optional(args, "vendor")?;
            blocking(move || {
                if crate::host::is_headless() && !paths.is_empty() {
                    return Err("浏览器版请上传授权文件内容，而不是服务器路径".into());
                }
                if files.len() + paths.len() > 64 {
                    return Err("一次最多选择 64 个授权文件".into());
                }
                let data = ProviderService::new().load_app_data()?;
                let mut files = files;
                for path in paths {
                    let path = std::path::Path::new(&path);
                    let content =
                        crate::util::read_text_file_limited(path, 4 * 1024 * 1024, "读取授权文件")?;
                    files.push(OAuthImportFile {
                        name: path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("auth.json")
                            .into(),
                        content,
                    });
                }
                imports::prepare(files, vendor, &data.providers)
            })
            .await
            .and_then(to_value)
        }
        "discard_oauth_import" => {
            let token: String = arg(args, "token")?;
            imports::discard(&token);
            Ok(Value::Null)
        }
        "apply_oauth_import" => {
            let request: OAuthImportRequest = arg(args, "request")?;
            let providers = service.import_oauth_accounts(request).await?;
            to_value(provider_views(providers))
        }
        "get_oauth_account" => {
            let id: String = arg(args, "id")?;
            to_value(service.oauth_details(id).await?)
        }
        "set_oauth_renewal" => {
            let id: String = arg(args, "id")?;
            let enabled: bool = arg(args, "enabled")?;
            to_value(ProviderView::from(
                service.set_oauth_renewal(id, enabled).await?,
            ))
        }
        "update_oauth_account" => {
            let id: String = arg(args, "id")?;
            let name: String = arg(args, "name")?;
            let remark: String = arg(args, "remark")?;
            let refresh_interval: u64 = arg(args, "refreshInterval")?;
            to_value(ProviderView::from(
                service
                    .update_oauth_metadata(id, name, remark, refresh_interval)
                    .await?,
            ))
        }
        "get_oauth_credential" => {
            let id: String = arg(args, "id")?;
            to_value(service.oauth_credential_source(id).await?)
        }
        "replace_oauth_credential" => {
            let id: String = arg(args, "id")?;
            let content: String = arg(args, "content")?;
            let revision: u64 = arg(args, "revision")?;
            to_value(ProviderView::from(
                service
                    .replace_oauth_credential(id, content, revision)
                    .await?,
            ))
        }
        "export_oauth_account_text" => {
            let id: String = arg(args, "id")?;
            let format: OAuthExportFormat = arg(args, "format")?;
            let pause_renewal: bool = arg(args, "pauseRenewal")?;
            to_value(
                service
                    .export_oauth_content(id, format, pause_renewal)
                    .await?,
            )
        }
        _ => Err(format!("未知命令: {command}")),
    }
}
