//! 项目页偏好命令。偏好文件属于本机数据目录，不进入配置与云同步。

use crate::models::{AgentProjectPreferenceUpdateRequest, AgentProjectPreferences};

pub(crate) fn get_agent_project_preferences() -> Result<AgentProjectPreferences, String> {
    Ok(crate::state::services().project_preferences()?.snapshot())
}

pub(crate) fn update_agent_project_preference(
    request: AgentProjectPreferenceUpdateRequest,
) -> Result<AgentProjectPreferences, String> {
    crate::state::services()
        .project_preferences()?
        .update_preference(request)
}
