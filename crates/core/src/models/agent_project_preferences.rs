//! 项目页的本地偏好：隐藏、颜色和备注。
//!
//! 偏好按原生会话记录的工作目录路径保存，与会话扫描解耦：来源重建、
//! 索引刷新或暂时离线都不会丢掉用户整理结果。文件只存在本机数据目录，
//! 不进入应用配置或云端同步。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const AGENT_PROJECT_PREFERENCES_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentProjectColor {
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
    #[default]
    Gray,
}

/// 单个项目的整理结果。字段全部带默认值，后续扩展不会让旧文件读取失败。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentProjectPreference {
    pub hidden: bool,
    pub color: Option<AgentProjectColor>,
    pub note: String,
    /// 最近一次修改时间；仅在本地保存，用于排查和按更新时间排序。
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentProjectPreferences {
    pub schema_version: u32,
    pub revision: u64,
    /// 以项目工作目录为键。
    pub projects: BTreeMap<String, AgentProjectPreference>,
}

impl Default for AgentProjectPreferences {
    fn default() -> Self {
        Self {
            schema_version: AGENT_PROJECT_PREFERENCES_SCHEMA_VERSION,
            revision: 0,
            projects: BTreeMap::new(),
        }
    }
}

/// 局部更新。`clearColor` 与 `color` 互斥；同时出现时返回错误，
/// 避免「想清除却被设置为新值」的静默覆盖。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentProjectPreferencePatch {
    pub hidden: Option<bool>,
    pub color: Option<AgentProjectColor>,
    pub note: Option<String>,
    pub clear_color: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentProjectPreferenceUpdateRequest {
    /// 客户端读到的快照版本；不一致时拒绝写入，避免多窗口互相覆盖。
    pub expected_revision: u64,
    pub path: String,
    pub patch: AgentProjectPreferencePatch,
}
