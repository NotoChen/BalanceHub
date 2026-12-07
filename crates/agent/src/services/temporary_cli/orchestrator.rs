mod resume;

pub(crate) use resume::{launch_identity, ResumeCompletion};

use super::{ensure_new_session_launch, launch, preview, LaunchOptions};
use crate::{
    models::{
        is_full_api_key_value, AgentCliKind, AppData, AppSettings, Provider,
        TemporaryCliLaunchInput, TemporaryCliLaunchPreview, TemporaryCliLaunchResult,
        TemporaryCliPreference, TemporaryCliSessionMode,
    },
    services::{agent_cli, provider_service::ProviderService, workspaces},
};
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct TemporaryCliLaunchService;

struct PreparedTemporaryCliLaunch {
    data: AppData,
    provider: Provider,
    settings: AppSettings,
    input: TemporaryCliLaunchInput,
    cli: agent_cli::AgentCliExecutable,
    cli_kind: AgentCliKind,
    workdir: PathBuf,
    api_key: String,
    api_key_label: String,
    api_key_local_id: Option<String>,
    model: String,
    preference_model: String,
}

impl TemporaryCliLaunchService {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn launch(
        &self,
        input: TemporaryCliLaunchInput,
    ) -> Result<TemporaryCliLaunchResult, String> {
        ensure_new_session_launch(input.session_mode)?;
        let prepared = self.prepare(input)?;
        let instance = launch(
            &prepared.settings,
            &prepared.provider,
            &prepared.cli,
            prepared.cli_kind,
            &prepared.workdir,
            launch_options(&prepared),
        )?;
        let fallback_preference = TemporaryCliPreference {
            provider_id: prepared.provider.identity.id.clone(),
            cli_kind: prepared.cli_kind,
            api_key_local_id: prepared.input.api_key_local_id.trim().to_string(),
            model: prepared.preference_model.clone(),
            workspace_path: prepared.workdir.to_string_lossy().to_string(),
        };
        let (workspaces, workspace_error, preference) = match ProviderService::new()
            .record_temporary_cli_launch(
                &prepared.provider.identity.id,
                prepared.cli_kind,
                &prepared.cli.path,
                &prepared.workdir,
                &prepared.input.api_key_local_id,
                &prepared.preference_model,
            ) {
            Ok((workspaces, preference)) => (workspaces, None, preference),
            Err(error) => (
                prepared.data.workspaces.clone(),
                Some(error),
                fallback_preference,
            ),
        };
        Ok(TemporaryCliLaunchResult {
            instance,
            workspaces,
            workspace_error,
            preference,
        })
    }

    pub(crate) fn preview(
        &self,
        input: TemporaryCliLaunchInput,
    ) -> Result<TemporaryCliLaunchPreview, String> {
        let prepared = self.prepare(input)?;
        preview(
            &prepared.settings,
            &prepared.provider,
            &prepared.cli,
            prepared.cli_kind,
            &prepared.workdir,
            launch_options(&prepared),
        )
    }

    fn prepare(
        &self,
        input: TemporaryCliLaunchInput,
    ) -> Result<PreparedTemporaryCliLaunch, String> {
        let data = crate::state::app_data();
        let provider = if input.provider_id == crate::models::LOCAL_GATEWAY_PROVIDER_ID {
            let gateway = &data.settings.gateway;
            if gateway.api_key.trim().is_empty() {
                return Err("本地网关尚未生成访问密钥，请先启动本地网关".to_string());
            }
            Provider::local_gateway_virtual(gateway)
        } else {
            data.providers
                .iter()
                .find(|provider| provider.identity.id == input.provider_id)
                .cloned()
                .ok_or_else(|| "中转站不存在".to_string())?
        };
        let cli_kind = input.cli_kind;
        let session_mode = input.session_mode;
        let requested_key_id = input.api_key_local_id.trim();
        let selected_local_key = if requested_key_id.is_empty() {
            None
        } else if let Some(option) = provider.auth.api_key_options.iter().find(|option| {
            option.local_id == requested_key_id || option.token_id == requested_key_id
        }) {
            Some(option.clone())
        } else if requested_key_id == input.api_key.trim() {
            // Older frontend builds could accidentally use the configured key
            // itself as the selector. Treat that as the synthetic current-key
            // option instead of rejecting an otherwise valid launch.
            None
        } else {
            return Err("所选 API Key 已不存在，请重新选择".to_string());
        };
        // An OAuth card launches with its own vendor credential instead of an
        // API key, so an empty key only blocks relay cards.
        let oauth_credential = super::prepared::oauth_launch_credential(&provider, cli_kind)?;
        let api_key_label = selected_local_key
            .as_ref()
            .map(provider_api_key_label)
            .or_else(|| {
                oauth_credential.map(|(_, identity)| {
                    crate::services::agent_cli::config_support::oauth_credential_label(identity)
                })
            })
            .unwrap_or_default();
        let api_key_local_id = selected_local_key
            .as_ref()
            .map(|option| option.local_id.clone())
            .or_else(|| {
                let configured_key = input.api_key.trim();
                if configured_key.is_empty() {
                    return None;
                }
                provider
                    .auth
                    .api_key_options
                    .iter()
                    .find(|option| option.key == configured_key)
                    .map(|option| option.local_id.clone())
            });
        let api_key = if let Some(option) = selected_local_key {
            if !option.key_available || !is_full_api_key_value(&option.key) {
                return Err("所选 API Key 未读取到完整值，无法启动临时 CLI".to_string());
            }
            option.key.trim().to_string()
        } else if input.api_key.trim().is_empty() {
            provider.auth.api_key.trim().to_string()
        } else {
            input.api_key.trim().to_string()
        };
        if api_key.is_empty() && oauth_credential.is_none() {
            return Err("缺少 API Key，无法启动临时 CLI".to_string());
        }
        let saved_preference = data
            .temporary_cli_preferences
            .iter()
            .find(|preference| preference.provider_id == provider.identity.id);
        let saved_model = saved_preference
            .map(|preference| preference.model.trim().to_string())
            .unwrap_or_default();
        // The picker has already presented the saved preference. An explicitly
        // cleared model means inherit the native Agent, including in previews.
        let model = input.model.trim().to_string();
        let preference_model = match session_mode {
            TemporaryCliSessionMode::New => model.clone(),
            _ => saved_model,
        };

        let cli_path = input.cli_path.trim();
        if cli_path.is_empty() {
            return Err("缺少 Agent CLI 路径，请先重新扫描 CLI 环境".to_string());
        }
        let cli = agent_cli::find_at_path(cli_kind, cli_path)?;
        let mut settings = data.settings.clone();
        settings.temporary_cli_terminal_kind = input.terminal_kind;
        settings.set_agent_cli_path(cli_kind, cli.path.clone());
        let workdir = workspaces::normalize_directory(std::path::Path::new(&input.workdir))?;
        Ok(PreparedTemporaryCliLaunch {
            data,
            provider,
            settings,
            input,
            cli,
            cli_kind,
            workdir,
            api_key,
            api_key_label,
            api_key_local_id,
            model,
            preference_model,
        })
    }
}

fn launch_options(prepared: &PreparedTemporaryCliLaunch) -> LaunchOptions<'_> {
    LaunchOptions {
        run_settings: Some(&prepared.input.run_settings),
        api_key_override: &prepared.api_key,
        model_override: &prepared.model,
        inherited_model: &prepared.input.inherited_model,
        session_name_override: &prepared.input.session_name,
        session_title: &prepared.input.session_title,
        resume_id: &prepared.input.resume_id,
        session_mode: prepared.input.session_mode,
        api_key_label: &prepared.api_key_label,
        api_key_local_id: prepared.api_key_local_id.as_deref(),
    }
}

fn provider_api_key_label(option: &crate::models::ProviderApiKeyOption) -> String {
    let label = if !option.local_name.trim().is_empty() {
        option.local_name.trim()
    } else if !option.name.trim().is_empty() {
        option.name.trim()
    } else {
        "API Key"
    };
    label.chars().take(160).collect()
}
