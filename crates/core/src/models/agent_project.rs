use serde::{Deserialize, Serialize};

use super::AgentCliKind;

/// 项目视图：按原生会话的工作目录聚合跨 Agent 的会话元数据。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentProjectReportRequest {
    pub consumer_id: String,
    pub request_id: u64,
}

/// 项目视图的后台读取阶段。扫描按原生来源计数。
/// `Decoding` 只由独立的用量报告内部使用，项目扫描不会发出。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentProjectProgressPhase {
    Scanning,
    Decoding,
    Finalizing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProjectProgress {
    pub phase: AgentProjectProgressPhase,
    pub completed: u64,
    pub total: u64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProjectAgent {
    pub cli_kind: AgentCliKind,
    pub sessions: u64,
    pub last_activity: Option<String>,
}

/// 该项目最近一次通过 BalanceHub 启动时使用的账号。归属只来自启动记录，
/// 不从目录、模型或其他 Agent 的配置推断。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProjectAccount {
    pub provider_id: String,
    pub provider_name: String,
    pub account_label: String,
    pub cli_kind: AgentCliKind,
    pub sessions: u64,
}

/// 一个自然月的会话数量。月份按本机时区归入 `YYYY-MM`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProjectMonth {
    pub month: String,
    pub sessions: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProject {
    /// 与历史会话筛选共用的工作空间 ID；同一路径可能由多个来源登记。
    pub workspace_ids: Vec<String>,
    pub path: String,
    /// 该项目下扫描到的全部原生会话数，不受周期限制。
    pub sessions: u64,
    pub undated_sessions: u64,
    pub last_activity: Option<String>,
    pub agents: Vec<AgentProjectAgent>,
    pub accounts: Vec<AgentProjectAccount>,
    /// 按会话最近更新时间汇总的自然月活动，全部时间范围。
    pub activity: Vec<AgentProjectMonth>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProjectReport {
    pub generated_at: String,
    /// 本次扫描到的全部原生会话数（含缺少时间的会话）。
    pub sessions: u64,
    pub undated_sessions: u64,
    /// 有来源或会话目录没能完整读取，或读取被中断；当前列表只包含
    /// 实际读到的内容。
    pub partial: bool,
    pub projects: Vec<AgentProject>,
    /// 全部项目按月汇总的会话活动，用于项目页时间轴。
    pub activity: Vec<AgentProjectMonth>,
    pub diagnostics: Vec<String>,
    pub account_retention_days: u32,
}
