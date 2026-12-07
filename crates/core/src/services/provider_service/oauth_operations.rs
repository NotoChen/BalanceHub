use super::{find_provider, MutationDecision, ProviderService};
use crate::{
    contracts::{OAuthAccountDetails, OAuthExportContent, OAuthExportResult},
    models::*,
    services::oauth_accounts,
};
use std::{fs, io::Write, path::Path};

impl ProviderService {
    pub async fn oauth_details(&self, id: String) -> Result<OAuthAccountDetails, String> {
        let data = self.load_app_data_async().await?;
        let provider = find_provider(&data, &id)?;
        let oauth = provider
            .auth
            .oauth
            .as_ref()
            .ok_or("此卡片不是 OAuth 账号")?;
        let owner = oauth_accounts::device_id()?;
        let export_options = oauth_accounts::interchange::options(&provider.auth);
        Ok(OAuthAccountDetails {
            refreshable: !provider.auth.refresh_token.is_empty(),
            renewal_enabled_here: oauth.refresh_owner.as_deref() == Some(&owner),
            renewal_elsewhere: oauth.refresh_owner.as_ref().is_some_and(|o| o != &owner),
            export_options,
            provider: provider.into(),
        })
    }

    pub async fn update_oauth_metadata(
        &self,
        id: String,
        name: String,
        remark: String,
        refresh_interval: u64,
    ) -> Result<Provider, String> {
        if name.trim().is_empty()
            || name.chars().count() > 100
            || remark.chars().count() > crate::limits::MAX_PROVIDER_REMARK_CHARS
        {
            return Err("名称不能为空且最多 100 字，备注最多 160 字".into());
        }
        if refresh_interval != 0 && !(60..=86400).contains(&refresh_interval) {
            return Err("刷新间隔应为 60 至 86400 秒，或使用全局设置".into());
        }
        let result_id = id.clone();
        self.mutate_decided_async(move |data| {
            let provider = data
                .providers
                .iter_mut()
                .find(|p| p.identity.id == id && p.auth.oauth.is_some())
                .ok_or("OAuth 账号不存在")?;
            provider.identity.name = name.trim().into();
            provider.identity.remark = remark.trim().into();
            provider.automation.refresh_interval = refresh_interval;
            Ok(MutationDecision::changed(()))
        })
        .await?;
        self.providers_by_ids_async(&[result_id])
            .await?
            .into_iter()
            .next()
            .ok_or("账号已移除".into())
    }

    /// The stored credential exactly as BalanceHub holds it, for the in-app
    /// viewer. No file is written and no renewal state changes.
    pub async fn oauth_credential_source(&self, id: String) -> Result<String, String> {
        let data = self.load_app_data_async().await?;
        let provider = find_provider(&data, &id)?;
        oauth_accounts::interchange::source(&provider)
    }

    /// Replaces the stored tokens from an edited balancehub-oauth document.
    /// Account identity may be filled in but never repointed, so a pasted file
    /// for another account cannot silently take over this card.
    pub async fn replace_oauth_credential(
        &self,
        id: String,
        content: String,
        revision: u64,
    ) -> Result<Provider, String> {
        let lock = oauth_accounts::account_lock(&id);
        let _guard = lock.lock().await;
        let data = self.load_app_data_async().await?;
        let current = find_provider(&data, &id)?;
        if current.auth.credential_revision != revision {
            return Err("账号授权已变更，请重新打开后再保存".into());
        }
        let vendor = current
            .auth
            .oauth
            .as_ref()
            .ok_or("此卡片不是 OAuth 账号")?
            .vendor;
        let parsed = oauth_accounts::interchange::parse_file(
            &OAuthImportFile {
                name: "credential.json".into(),
                content,
            },
            Some(vendor),
        )?;
        let mut accepted = Vec::new();
        let mut problems = Vec::new();
        for entry in parsed {
            match entry {
                Ok(auth) => accepted.push(auth),
                Err(error) => problems.push(error),
            }
        }
        if !problems.is_empty() {
            return Err(format!("授权原文无效：{}", problems.join("；")));
        }
        if accepted.len() != 1 {
            return Err("授权原文应只包含当前这一个账号".into());
        }
        let next = accepted.pop().expect("checked");
        {
            let before = current.auth.oauth.as_ref().expect("checked");
            let after = next.oauth.as_ref().expect("parsed");
            for (label, old, new) in [
                ("账号 ID", &before.account_id, &after.account_id),
                ("用户 ID", &before.subject, &after.subject),
            ] {
                if !old.is_empty() && !new.is_empty() && old != new {
                    return Err(format!(
                        "授权原文的{label}与当前账号不一致，如需更换账号请重新授权或导入新卡片"
                    ));
                }
            }
        }
        let result_id = id.clone();
        self.mutate_decided_async(move |data| {
            let provider = data
                .providers
                .iter_mut()
                .find(|p| p.identity.id == id && p.auth.oauth.is_some())
                .ok_or("OAuth 账号不存在")?;
            if provider.auth.credential_revision != revision {
                return Err("账号授权已变更，请重新打开后再保存".into());
            }
            let owner = provider
                .auth
                .oauth
                .as_ref()
                .and_then(|oauth| oauth.refresh_owner.clone());
            provider.auth.access_token = next.access_token;
            provider.auth.refresh_token = next.refresh_token;
            provider.auth.access_token_expires_at = next.access_token_expires_at;
            let mut identity = next.oauth.expect("parsed");
            identity.refresh_owner = owner;
            // The edited document is an explicit replacement: any interrupted
            // rotation it supersedes is no longer pending.
            identity.refresh_pending = false;
            identity.refresh_error = None;
            identity.updated_at = Some(chrono::Utc::now().timestamp());
            provider.auth.oauth = Some(identity);
            provider.auth.credential_revision = provider.auth.credential_revision.saturating_add(1);
            Ok(MutationDecision::changed(()))
        })
        .await?;
        self.providers_by_ids_async(&[result_id])
            .await?
            .into_iter()
            .next()
            .ok_or("账号已移除".into())
    }

    async fn pause_oauth_under_lock(&self, id: String) -> Result<Provider, String> {
        let result_id = id.clone();
        self.mutate_decided_async(move |data| {
            let provider = data
                .providers
                .iter_mut()
                .find(|p| p.identity.id == id)
                .ok_or("账号已移除")?;
            let oauth = provider
                .auth
                .oauth
                .as_mut()
                .ok_or("此卡片不是 OAuth 账号")?;
            if oauth.refresh_owner.is_none() {
                return Ok(MutationDecision::unchanged(()));
            }
            oauth.refresh_owner = None;
            provider.auth.credential_revision = provider.auth.credential_revision.saturating_add(1);
            Ok(MutationDecision::changed(()))
        })
        .await?;
        self.providers_by_ids_async(&[result_id])
            .await?
            .into_iter()
            .next()
            .ok_or("账号已移除".into())
    }

    /// 桌面导出：把授权写成客户端选定的 JSON 文件。
    /// 整个动作放在 detached 任务里，前端超时后仍会完成写盘与续期交接。
    pub async fn export_oauth_file(
        &self,
        id: String,
        format: OAuthExportFormat,
        path: String,
        pause_renewal: bool,
    ) -> Result<OAuthExportResult, String> {
        crate::runtime::spawn(async move {
            let (content, result) = ProviderService::new()
                .export_oauth_payload(id, format, pause_renewal)
                .await?;
            crate::runtime::spawn_blocking(move || save_authorization_file(&path, &content))
                .await
                .map_err(|_| "授权文件写入任务异常")??;
            Ok(result)
        })
        .await
        .map_err(|_| "导出任务异常，请核对所选文件".to_string())?
    }

    /// 浏览器版导出：返回授权文本，由客户端下载；服务端不接收文件路径。
    pub async fn export_oauth_content(
        &self,
        id: String,
        format: OAuthExportFormat,
        pause_renewal: bool,
    ) -> Result<OAuthExportContent, String> {
        crate::runtime::spawn(async move {
            let (content, result) = ProviderService::new()
                .export_oauth_payload(id, format, pause_renewal)
                .await?;
            Ok(OAuthExportContent::from((result, content)))
        })
        .await
        .map_err(|_| "导出任务异常，请重试".to_string())?
    }

    async fn export_oauth_payload(
        &self,
        id: String,
        format: OAuthExportFormat,
        pause_renewal: bool,
    ) -> Result<(String, OAuthExportResult), String> {
        let service = ProviderService::new();
        let lock = oauth_accounts::account_lock(&id);
        let _guard = lock.lock().await;
        let provider = find_provider(&service.load_app_data_async().await?, &id)?;
        let file = oauth_accounts::interchange::export(&provider, format)?;
        let content = file.content;
        let (provider, warning) = if pause_renewal {
            match service.pause_oauth_under_lock(id).await {
                Ok(provider) => (provider, None),
                Err(_) => (
                    provider,
                    Some(
                        "文件已导出，但本机续期暂停失败。请在目标应用使用前手动暂停本机续期。"
                            .into(),
                    ),
                ),
            }
        } else {
            (provider, None)
        };
        Ok((
            content,
            OAuthExportResult {
                renewal_paused: provider
                    .auth
                    .oauth
                    .as_ref()
                    .is_some_and(|o| o.refresh_owner.is_none()),
                provider: provider.into(),
                file_name: file.name,
                instructions: file.instructions,
                warning,
            },
        ))
    }
}

fn save_authorization_file(path: &str, content: &str) -> Result<(), String> {
    let path = Path::new(path);
    if !path.is_absolute() || path.extension().is_none_or(|extension| extension != "json") {
        return Err("请选择 JSON 文件保存位置".into());
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            "该文件已存在，请选择新文件名，避免覆盖其他授权"
        } else {
            "无法创建授权文件，请检查目录权限"
        }
    })?;
    if file
        .write_all(content.as_bytes())
        .and_then(|_| file.sync_all())
        .is_err()
    {
        drop(file);
        let _ = fs::remove_file(path);
        return Err("授权文件写入失败，本机续期状态未改变".into());
    }
    Ok(())
}
