use serde::{Deserialize, Serialize};
#[path = "models/agent_maintenance.rs"]
mod agent_maintenance;
pub use agent_maintenance::*;

#[path = "models/api_key_management.rs"]
mod api_key_management;
pub use api_key_management::*;

#[path = "models/agent_asset_control.rs"]
mod agent_asset_control;
#[path = "models/agent_asset_provenance.rs"]
mod agent_asset_provenance;
#[path = "models/agent_catalog.rs"]
mod agent_catalog;
#[path = "models/agent_cli.rs"]
mod agent_cli;
#[path = "models/agent_configuration.rs"]
mod agent_configuration;
#[path = "models/agent_environment.rs"]
mod agent_environment;
#[path = "models/agent_handoff.rs"]
mod agent_handoff;
#[path = "models/agent_hook.rs"]
mod agent_hook;
#[path = "models/agent_instructions.rs"]
mod agent_instructions;
#[path = "models/agent_lifecycle.rs"]
mod agent_lifecycle;
#[path = "models/agent_mcp_check.rs"]
mod agent_mcp_check;
#[path = "models/agent_overview.rs"]
mod agent_overview;
#[path = "models/agent_project.rs"]
mod agent_project;
#[path = "models/agent_project_preferences.rs"]
mod agent_project_preferences;
#[path = "models/agent_runtime.rs"]
mod agent_runtime;
#[path = "models/agent_wsl.rs"]
mod agent_wsl;
pub use agent_wsl::*;
#[path = "models/agent_session_resume.rs"]
mod agent_session_resume;
#[path = "models/agent_sessions.rs"]
mod agent_sessions;
#[path = "models/agent_usage.rs"]
mod agent_usage;
pub use agent_usage::*;
#[path = "models/app_settings.rs"]
mod app_settings;
#[path = "models/check_in_task.rs"]
mod check_in_task;
#[path = "models/cli_sessions.rs"]
mod cli_sessions;
#[path = "models/session_reader.rs"]
mod session_reader;
pub use session_reader::*;
#[path = "models/session_usage.rs"]
mod session_usage;
pub use session_usage::*;
#[path = "models/cloud_sync.rs"]
mod cloud_sync;
#[path = "models/enums.rs"]
mod enums;
#[path = "models/liveness.rs"]
mod liveness;
#[path = "models/login_account.rs"]
mod login_account;
#[path = "models/provider.rs"]
mod provider;
#[path = "models/provider_recommendation.rs"]
mod provider_recommendation;
pub use provider_recommendation::*;
#[path = "models/provider_app_import.rs"]
mod provider_app_import;
pub use provider_app_import::*;
#[path = "models/provider_domain.rs"]
pub mod provider_domain;
#[path = "models/provider_results.rs"]
mod provider_results;
#[path = "models/workspace.rs"]
mod workspace;

pub use agent_asset_control::*;
pub use agent_asset_provenance::*;
pub use agent_catalog::*;
pub use agent_cli::*;
pub use agent_configuration::*;
pub use agent_instructions::*;
pub use agent_mcp_check::*;
#[path = "models/model_metadata.rs"]
mod model_metadata;
pub use agent_environment::*;
pub use agent_handoff::*;
pub use agent_hook::*;
pub use agent_lifecycle::*;
pub use agent_overview::*;
pub use agent_project::*;
pub use agent_project_preferences::*;
pub use agent_runtime::*;
pub use agent_session_resume::*;
pub use agent_sessions::*;
pub use app_settings::{
    default_liveness_interval, default_liveness_placeholder_pools,
    default_liveness_random_min_interval, default_liveness_timeout, default_true,
};
pub use app_settings::{
    AppSettings, LivenessPlaceholderPool, NotificationChannel, NotificationChannelKind,
};
pub use check_in_task::*;
pub use cli_sessions::{
    CliSessionDetail, CliSessionMessage, CliSessionMessageRole, CliSessionSummary,
};
pub use cloud_sync::*;
pub use enums::*;
pub use liveness::*;
pub use login_account::*;
pub use model_metadata::*;
pub use provider::*;
pub use provider_results::is_full_api_key_value;
pub use provider_results::*;
pub use workspace::*;

pub const CURRENT_SCHEMA_VERSION: u32 = 12;

mod agent_settings;
mod temporary_cli_settings;
pub use agent_settings::*;
pub use temporary_cli_settings::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppData {
    /// 仅用于 IPC 快照排序，不写入本地配置或导出文件。
    ///
    /// 进程启动时以墙钟毫秒为起点（见 `CoreState`），浏览器版前端一直开着、
    /// 后端重启之后，新快照的版本号仍然大于前端记下的高水位。
    #[serde(skip)]
    pub revision: u64,
    #[serde(default)]
    pub schema_version: u32,
    pub providers: Vec<Provider>,
    pub settings: AppSettings,
    #[serde(default)]
    pub workspaces: Vec<Workspace>,
    #[serde(default)]
    pub temporary_cli_preferences: Vec<TemporaryCliPreference>,
    #[serde(default)]
    pub temporary_cli_profiles: Vec<TemporaryCliProfile>,
    #[serde(default)]
    pub login_accounts: Vec<LoginAccount>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppDataTransferResult {
    pub path: String,
    pub schema_version: u32,
    pub provider_count: usize,
}

impl AppData {
    pub fn new_current(providers: Vec<Provider>, settings: AppSettings) -> Self {
        Self {
            revision: 0,
            schema_version: CURRENT_SCHEMA_VERSION,
            providers,
            settings,
            workspaces: Vec::new(),
            temporary_cli_preferences: Vec::new(),
            temporary_cli_profiles: Vec::new(),
            login_accounts: Vec::new(),
        }
    }
}

impl Default for AppData {
    fn default() -> Self {
        Self::new_current(Vec::new(), AppSettings::default())
    }
}
mod oauth_account;
pub use oauth_account::*;
#[path = "models/cpa_gateway.rs"]
mod cpa_gateway;
pub use cpa_gateway::*;
