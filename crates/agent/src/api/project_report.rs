//! 项目视图命令。扫描所有原生来源的会话元数据，按工作目录聚合成项目列表；
//! 不读取会话正文。

use crate::{
    api::{blocking, ProgressSink},
    models::{
        AgentProjectProgress, AgentProjectProgressPhase, AgentProjectReport,
        AgentProjectReportRequest,
    },
    services::{
        agent_cli::contracts::SessionReadBudget,
        cli_sessions::workbench::{self, AgentSessionActor},
    },
};
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

/// 扫描不再按字节或会话数截断；这里只保留阶段超时，负责收口异常卡住
/// 的读取。正常扫描由调用方取消（离开页面或重新扫描）来停止。
const METADATA_TIMEOUT: Duration = Duration::from_secs(300);
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) async fn get_agent_projects(
    actor: String,
    request: AgentProjectReportRequest,
    progress: Option<Arc<dyn ProgressSink>>,
) -> Result<AgentProjectReport, String> {
    crate::services::wsl::refresh_background();
    let budget = workbench::begin_request(
        AgentSessionActor { client: &actor },
        &request.consumer_id,
        request.request_id,
        workbench::PROJECT_REPORT_TIMEOUT,
    )?;
    let cancellation = budget.cancelled.clone();
    let reporter: Option<workbench::ProjectProgressReporter> = progress.map(|sink| {
        let reporter: workbench::ProjectProgressReporter =
            Arc::new(move |event: AgentProjectProgress| {
                if let Ok(value) = serde_json::to_value(event) {
                    let _ = sink.send(value);
                }
            });
        reporter
    });
    let scan_reporter = reporter.clone();
    let metadata_budget = SessionReadBudget::new(budget.deadline, cancellation.clone(), u64::MAX);
    let collected = tokio::time::timeout(
        METADATA_TIMEOUT,
        blocking("汇总 Agent 项目", {
            let actor = actor.clone();
            move || {
                workbench::collect_project_report(
                    AgentSessionActor { client: &actor },
                    &metadata_budget,
                    scan_reporter,
                )
            }
        }),
    )
    .await;
    let collected = match collected {
        Ok(Ok(collected)) => collected,
        Ok(Err(error)) => {
            cancellation.store(true, Ordering::Release);
            return Err(error);
        }
        Err(_) => {
            cancellation.store(true, Ordering::Release);
            return Err("项目扫描超时，后台读取已取消".into());
        }
    };

    if let Some(reporter) = &reporter {
        reporter(AgentProjectProgress {
            phase: AgentProjectProgressPhase::Finalizing,
            completed: 0,
            total: 1,
            message: "汇总项目".into(),
        });
    }

    let data = crate::state::app_data();
    let providers = data.providers;
    let report = tokio::time::timeout(
        FINALIZE_TIMEOUT,
        blocking("汇总 Agent 项目", move || {
            Ok(workbench::finalize_project_report(collected, &providers))
        }),
    )
    .await
    .map_err(|_| "项目汇总超时".to_string())??;
    cancellation.store(true, Ordering::Release);
    Ok(report)
}
