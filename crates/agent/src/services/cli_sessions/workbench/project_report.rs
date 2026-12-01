//! 项目视图：按原生会话的工作目录聚合跨 Agent 的会话数、Agent 分布、
//! 启动记录中的账号和最近活动。
//!
//! 这里只扫描会话元数据，不读取会话正文；项目路径来自会话自身记录的
//! 工作目录，不要求事先登记工作空间。

use super::{
    emit_progress, hash, scope, state,
    usage_report::{
        attribution_index, dedupe, history_sources, load_history_source, parse_timestamp_ms,
        AttributionKey,
    },
    AgentSessionActor, ProjectProgressReporter,
};
use crate::{
    models::{
        AgentCliKind, AgentProject, AgentProjectAccount, AgentProjectAgent, AgentProjectMonth,
        AgentProjectProgressPhase, AgentProjectReport, Provider,
    },
    services::agent_cli::contracts::{SessionHistorySource, SessionReadBudget},
};
use chrono::{DateTime, Local};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

pub(crate) struct CollectedProjectReport {
    sessions: u64,
    undated: u64,
    projects: Vec<ProjectAggregate>,
    partial: bool,
    diagnostics: Vec<String>,
}

struct ProjectAggregate {
    workspace_ids: BTreeSet<String>,
    path: String,
    sessions: u64,
    undated: u64,
    last_activity_ms: Option<i64>,
    months: BTreeMap<String, u64>,
    agents: BTreeMap<AgentCliKind, AgentAggregate>,
    accounts: BTreeMap<(String, String, AgentCliKind), AccountAggregate>,
}

impl ProjectAggregate {
    fn new(workspace_id: String, path: String) -> Self {
        Self {
            workspace_ids: BTreeSet::from([workspace_id]),
            path,
            sessions: 0,
            undated: 0,
            last_activity_ms: None,
            months: BTreeMap::new(),
            agents: BTreeMap::new(),
            accounts: BTreeMap::new(),
        }
    }

    fn merge(&mut self, other: Self) {
        self.workspace_ids.extend(other.workspace_ids);
        self.sessions = self.sessions.saturating_add(other.sessions);
        self.undated = self.undated.saturating_add(other.undated);
        self.last_activity_ms = max_option(self.last_activity_ms, other.last_activity_ms);
        for (month, sessions) in other.months {
            let entry = self.months.entry(month).or_default();
            *entry = entry.saturating_add(sessions);
        }
        for (kind, agent) in other.agents {
            self.agents.entry(kind).or_default().merge(agent);
        }
        for (key, account) in other.accounts {
            let entry = self
                .accounts
                .entry(key)
                .or_insert_with(|| AccountAggregate {
                    provider_name: account.provider_name.clone(),
                    sessions: 0,
                });
            entry.sessions = entry.sessions.saturating_add(account.sessions);
        }
    }
}

#[derive(Default)]
struct AgentAggregate {
    sessions: u64,
    last_activity_ms: Option<i64>,
}

impl AgentAggregate {
    fn merge(&mut self, other: Self) {
        self.sessions = self.sessions.saturating_add(other.sessions);
        self.last_activity_ms = max_option(self.last_activity_ms, other.last_activity_ms);
    }
}

struct AccountAggregate {
    provider_name: String,
    sessions: u64,
}

#[derive(Default)]
struct ProjectSourceOutcome {
    projects: Vec<ProjectAggregate>,
    /// 缺少有效工作目录、无法归入项目的会话数；仍计入原生会话总数。
    unattributed: u64,
    /// 其中没有可用时间戳的会话数；让“缺少时间”和总数保持同一口径。
    unattributed_undated: u64,
    partial: bool,
    diagnostics: Vec<String>,
    error: Option<String>,
}

/// 扫描所有可用的原生来源，按项目工作目录聚合全部会话的元数据。
pub(crate) fn collect_project_report(
    actor: AgentSessionActor<'_>,
    budget: &SessionReadBudget,
    reporter: Option<ProjectProgressReporter>,
) -> Result<CollectedProjectReport, String> {
    let (sources, mut diagnostics) = history_sources(actor)?;
    if sources.is_empty() {
        diagnostics.push("没有可用的原生会话来源".into());
        emit_progress(
            &reporter,
            AgentProjectProgressPhase::Scanning,
            0,
            0,
            "没有可用的原生会话来源",
        );
        return Ok(CollectedProjectReport {
            sessions: 0,
            undated: 0,
            projects: Vec::new(),
            partial: false,
            diagnostics,
        });
    }
    let (attribution, account_capped) = attribution_index();
    if account_capped {
        diagnostics.push("启动记录只保留最近一段时间的条数，较早会话的账号归属可能缺失".into());
    }
    let total_sources = sources.len() as u64;
    emit_progress(
        &reporter,
        AgentProjectProgressPhase::Scanning,
        0,
        total_sources,
        format!("扫描 {total_sources} 个原生来源"),
    );
    let scanned_sources = AtomicU64::new(0);
    let outcomes = std::thread::scope(|threads| {
        let handles = sources
            .iter()
            .map(|(source, config)| {
                let source = source.clone();
                let config = config.clone();
                let cache = state::source_resources(actor, &source).cache;
                // 所有来源共享同一份取消状态和字节计数；统计不再按来源切预算。
                let source_budget = budget.clone();
                let attribution = &attribution;
                let reporter = reporter.clone();
                let scanned_sources = &scanned_sources;
                threads.spawn(move || {
                    let outcome = collect_project_source(
                        &source,
                        &config,
                        &cache,
                        &source_budget,
                        attribution,
                    );
                    let done = scanned_sources.fetch_add(1, Ordering::Relaxed) + 1;
                    emit_progress(
                        &reporter,
                        AgentProjectProgressPhase::Scanning,
                        done,
                        total_sources,
                        format!("已扫描 {done}/{total_sources} 个来源"),
                    );
                    outcome
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|handle| handle.join().map_err(|_| "项目扫描线程异常".to_string()))
            .collect::<Result<Vec<_>, String>>()
    })?;

    let mut sessions = 0u64;
    let mut undated = 0u64;
    let mut partial = false;
    let mut by_path = BTreeMap::<String, ProjectAggregate>::new();
    for (index, outcome) in outcomes.into_iter().enumerate() {
        sessions = sessions.saturating_add(
            outcome
                .projects
                .iter()
                .map(|project| project.sessions)
                .sum::<u64>()
                .saturating_add(outcome.unattributed),
        );
        undated = undated
            .saturating_add(
                outcome
                    .projects
                    .iter()
                    .map(|project| project.undated)
                    .sum::<u64>(),
            )
            .saturating_add(outcome.unattributed_undated);
        partial |= outcome.partial;
        if let Some(error) = outcome.error {
            diagnostics.push(format!("{}：{error}", sources[index].0.label));
        }
        diagnostics.extend(outcome.diagnostics);
        for project in outcome.projects {
            match by_path.get_mut(&project.path) {
                Some(existing) => existing.merge(project),
                None => {
                    let path = project.path.clone();
                    by_path.insert(path, project);
                }
            }
        }
    }
    if budget.cancelled.load(Ordering::Acquire) {
        partial = true;
    }
    let mut projects = by_path.into_values().collect::<Vec<_>>();
    projects.sort_by(|left, right| {
        right
            .last_activity_ms
            .cmp(&left.last_activity_ms)
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok(CollectedProjectReport {
        sessions,
        undated,
        projects,
        partial,
        diagnostics: dedupe(diagnostics),
    })
}

fn collect_project_source(
    source: &crate::models::AgentSessionSource,
    config: &SessionHistorySource,
    cache: &super::budget::HistoryReadCache,
    budget: &SessionReadBudget,
    attribution: &HashMap<AttributionKey, super::usage_report::Attribution>,
) -> ProjectSourceOutcome {
    let mut outcome = ProjectSourceOutcome::default();
    let loaded = match load_history_source(source, config, cache, budget) {
        Ok(loaded) => loaded,
        Err(error) => {
            outcome.error = Some(error);
            outcome.partial = true;
            return outcome;
        }
    };
    outcome.diagnostics.extend(loaded.diagnostics);
    let mut by_path = BTreeMap::<String, ProjectAggregate>::new();
    let mut unattributed = 0u64;
    let mut unattributed_undated = 0u64;
    for workspace in loaded.workspaces {
        if !workspace.complete {
            outcome.partial = true;
        }
        outcome.diagnostics.extend(workspace.diagnostics);
        let workspace_id = scope::workspace_for_path(&workspace.workdir).id;
        for record in workspace.records {
            let timestamp = record
                .summary
                .updated_at
                .as_deref()
                .or(record.summary.created_at.as_deref());
            let updated_at_ms = timestamp.and_then(parse_timestamp_ms);
            let Some(project_path) =
                record_project_path(&workspace.workdir, &record.summary.workdir)
            else {
                unattributed += 1;
                if updated_at_ms.is_none() {
                    unattributed_undated += 1;
                }
                continue;
            };
            let project = by_path
                .entry(project_path.clone())
                .or_insert_with(|| ProjectAggregate::new(workspace_id.clone(), project_path));
            project.sessions = project.sessions.saturating_add(1);
            match updated_at_ms {
                Some(updated_at_ms) => {
                    project.last_activity_ms =
                        max_option(project.last_activity_ms, Some(updated_at_ms));
                    if let Some(month) = month_key(updated_at_ms) {
                        let count = project.months.entry(month).or_default();
                        *count = count.saturating_add(1);
                    }
                    let agent = project.agents.entry(source.agent_kind).or_default();
                    agent.sessions = agent.sessions.saturating_add(1);
                    agent.last_activity_ms =
                        max_option(agent.last_activity_ms, Some(updated_at_ms));
                }
                None => {
                    project.undated = project.undated.saturating_add(1);
                    project
                        .agents
                        .entry(source.agent_kind)
                        .or_default()
                        .sessions += 1;
                }
            }
            let identity = hash(&["native", &source.id, &workspace_id, &record.record_key]);
            let key = (
                source.runtime_scope.key(),
                identity,
                record.summary.id.clone(),
                source.agent_kind,
            );
            if let Some(attribution) = attribution.get(&key) {
                let account = project
                    .accounts
                    .entry((
                        attribution.provider_id.clone(),
                        attribution.account_label.clone(),
                        attribution.cli_kind,
                    ))
                    .or_insert_with(|| AccountAggregate {
                        provider_name: attribution.provider_name.clone(),
                        sessions: 0,
                    });
                account.sessions = account.sessions.saturating_add(1);
            }
        }
    }
    outcome.unattributed = unattributed;
    outcome.unattributed_undated = unattributed_undated;
    if unattributed > 0 {
        outcome.diagnostics.push(format!(
            "有 {unattributed} 条会话缺少有效工作目录，未计入项目"
        ));
    }
    outcome.projects = by_path.into_values().collect();
    outcome
}

/// 记录自身没有工作目录时跟随来源 workspace；两者都没有可用路径时，
/// 这条会话无法归属任何项目，放进项目墙只会变成打不开的“未命名项目”。
fn record_project_path(workspace_workdir: &Path, record_workdir: &str) -> Option<String> {
    let path = if record_workdir.trim().is_empty() {
        workspace_workdir.to_string_lossy().into_owned()
    } else {
        record_workdir.to_string()
    };
    let path = path.trim();
    (!path.is_empty() && Path::new(path).is_absolute() && !path.chars().any(char::is_control))
        .then(|| path.to_string())
}

/// 把扫描结果整理成项目报告；项目路径与账号展示名在这里收口。
pub(crate) fn finalize_project_report(
    collected: CollectedProjectReport,
    providers: &[Provider],
) -> AgentProjectReport {
    let CollectedProjectReport {
        sessions,
        undated,
        projects,
        partial,
        diagnostics,
    } = collected;
    let providers_by_id = providers
        .iter()
        .map(|provider| (provider.identity.id.as_str(), provider))
        .collect::<HashMap<_, _>>();
    let mut total_months = BTreeMap::<String, u64>::new();
    for project in &projects {
        for (month, sessions) in &project.months {
            let count = total_months.entry(month.clone()).or_default();
            *count = count.saturating_add(*sessions);
        }
    }
    let mut projects = projects
        .into_iter()
        .map(|project| {
            let agents = project
                .agents
                .into_iter()
                .map(|(cli_kind, agent)| AgentProjectAgent {
                    cli_kind,
                    sessions: agent.sessions,
                    last_activity: format_timestamp(agent.last_activity_ms),
                })
                .collect::<Vec<_>>();
            let mut agents = agents;
            agents.sort_by(|left, right| {
                right
                    .sessions
                    .cmp(&left.sessions)
                    .then_with(|| left.cli_kind.key().cmp(right.cli_kind.key()))
            });
            let mut accounts = project
                .accounts
                .into_iter()
                .map(
                    |((provider_id, account_label, cli_kind), account)| AgentProjectAccount {
                        provider_name: providers_by_id
                            .get(provider_id.as_str())
                            .map(|provider| provider.display_label())
                            .filter(|label| !label.trim().is_empty())
                            .unwrap_or(account.provider_name),
                        provider_id,
                        account_label,
                        cli_kind,
                        sessions: account.sessions,
                    },
                )
                .collect::<Vec<_>>();
            accounts.sort_by(|left, right| {
                right
                    .sessions
                    .cmp(&left.sessions)
                    .then_with(|| left.provider_name.cmp(&right.provider_name))
                    .then_with(|| left.account_label.cmp(&right.account_label))
            });
            AgentProject {
                workspace_ids: project.workspace_ids.into_iter().collect(),
                path: project.path,
                sessions: project.sessions,
                undated_sessions: project.undated,
                last_activity: format_timestamp(project.last_activity_ms),
                agents,
                accounts,
                activity: project
                    .months
                    .into_iter()
                    .map(|(month, sessions)| AgentProjectMonth { month, sessions })
                    .collect(),
            }
        })
        .collect::<Vec<_>>();
    projects.sort_by(|left, right| {
        right
            .last_activity
            .cmp(&left.last_activity)
            .then_with(|| left.path.cmp(&right.path))
    });
    AgentProjectReport {
        generated_at: Local::now().to_rfc3339(),
        sessions,
        undated_sessions: undated,
        partial,
        projects,
        activity: total_months
            .into_iter()
            .map(|(month, sessions)| AgentProjectMonth { month, sessions })
            .collect(),
        diagnostics: dedupe(diagnostics),
        account_retention_days: crate::services::cli_runtime::EXITED_INSTANCE_RETENTION_DAYS,
    }
}

fn month_key(milliseconds: i64) -> Option<String> {
    DateTime::from_timestamp_millis(milliseconds)
        .map(|date| date.with_timezone(&Local).format("%Y-%m").to_string())
}

fn max_option(left: Option<i64>, right: Option<i64>) -> Option<i64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (left, right) => left.or(right),
    }
}

fn format_timestamp(milliseconds: Option<i64>) -> Option<String> {
    milliseconds
        .and_then(DateTime::from_timestamp_millis)
        .map(|date| date.with_timezone(&Local).to_rfc3339())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timestamp_ms(value: &str) -> i64 {
        DateTime::parse_from_rfc3339(value)
            .unwrap()
            .timestamp_millis()
    }

    fn aggregate(
        path: &str,
        workspace_id: &str,
        sessions: u64,
        months: &[(&str, u64)],
    ) -> ProjectAggregate {
        let mut project = ProjectAggregate::new(workspace_id.to_string(), path.to_string());
        project.sessions = sessions;
        for (month, count) in months {
            project.months.insert((*month).to_string(), *count);
        }
        project
    }

    #[test]
    fn finalize_keeps_all_time_month_activity() {
        let alpha = "/work/alpha".to_string();
        let beta = "/work/beta".to_string();
        let mut first = aggregate(&alpha, "ws-alpha", 3, &[("2026-12", 1), ("2027-01", 2)]);
        first.last_activity_ms = Some(timestamp_ms("2027-01-15T12:00:00+00:00"));
        let second = aggregate(&beta, "ws-beta", 1, &[("2027-01", 1)]);
        let collected = CollectedProjectReport {
            sessions: 4,
            undated: 0,
            projects: vec![first, second],
            partial: false,
            diagnostics: Vec::new(),
        };

        let report = finalize_project_report(collected, &[]);
        assert_eq!(report.sessions, 4);
        let alpha = report
            .projects
            .iter()
            .find(|project| project.path == alpha)
            .unwrap();
        assert_eq!(
            alpha.activity,
            vec![
                AgentProjectMonth {
                    month: "2026-12".into(),
                    sessions: 1,
                },
                AgentProjectMonth {
                    month: "2027-01".into(),
                    sessions: 2,
                },
            ]
        );
        let beta = report
            .projects
            .iter()
            .find(|project| project.path == beta)
            .unwrap();
        assert_eq!(beta.sessions, 1);
        assert_eq!(
            report.activity,
            vec![
                AgentProjectMonth {
                    month: "2026-12".into(),
                    sessions: 1,
                },
                AgentProjectMonth {
                    month: "2027-01".into(),
                    sessions: 3,
                },
            ]
        );
    }

    #[test]
    fn project_path_requires_usable_workdir() {
        let workspace = std::env::temp_dir().join("bh-project-workspace");
        let record = std::env::temp_dir().join("bh-project-record");
        let workspace_text = workspace.to_string_lossy();
        let record_text = record.to_string_lossy();

        assert_eq!(
            record_project_path(&workspace, ""),
            Some(workspace_text.to_string())
        );
        assert_eq!(
            record_project_path(&workspace, &record_text),
            Some(record_text.to_string())
        );
        assert_eq!(record_project_path(Path::new(""), ""), None);
        assert_eq!(record_project_path(Path::new(""), "   "), None);
        assert_eq!(record_project_path(&workspace, "relative/path"), None);
        assert_eq!(record_project_path(&workspace, "\u{0}bad"), None);
    }
}
