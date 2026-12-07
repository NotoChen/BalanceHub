use crate::{
    adapters::protocol::{contracts::ProviderOperationOutcome, ProtocolAdapter},
    contracts::{ProgressSink, ProviderBatchProgressEvent, ProviderView},
    models::{
        provider_domain::{self, failure::ProviderFailureKind},
        AppData, AppSettings, AuthMode, Provider, ProviderBatchDetails, ProviderBatchOperation,
        ProviderBatchProgressItem, ProviderBatchStatus, ProviderProtocol, ProviderStatus,
        RefreshResult,
    },
};
use futures_util::{stream, FutureExt, StreamExt};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use super::{MutationDecision, ProviderRequestContext, ProviderService};

struct RefreshedProvider {
    provider: Provider,
    request_context: ProviderRequestContext,
}

/// 排队心跳间隔。前端 180 秒收不到进度事件就会判定刷新卡死，这里保持足够频繁。
const REFRESH_QUEUE_HEARTBEAT: Duration = Duration::from_secs(3);

impl ProviderService {
    pub async fn refresh_all_with_progress(
        &self,
        progress: Arc<dyn ProgressSink>,
    ) -> Result<(RefreshResult, Vec<ProviderBatchProgressItem>), String> {
        let state = crate::host::core_state();
        // 先登记批次，再排队等闸门：自动刷新占用闸门时，用户在排队期间点下
        // 的取消必须命中这一批，而不是等真正开始执行后才重新计数。
        let generation = state.begin_refresh_batch();
        let _gate =
            wait_for_refresh_gate(&state, &progress, generation, REFRESH_QUEUE_HEARTBEAT).await;
        self.refresh_selected_inner(None, progress, generation)
            .await
    }

    pub async fn refresh_by_ids_with_progress(
        &self,
        ids: Vec<String>,
        progress: Arc<dyn ProgressSink>,
    ) -> Result<(RefreshResult, Vec<ProviderBatchProgressItem>), String> {
        let state = crate::host::core_state();
        let generation = state.begin_refresh_batch();
        let _gate =
            wait_for_refresh_gate(&state, &progress, generation, REFRESH_QUEUE_HEARTBEAT).await;
        self.refresh_selected_inner(Some(ids), progress, generation)
            .await
    }

    /// 停止开始新的中转站刷新。已经在途的 HTTP 请求会正常收尾并落盘，
    /// 但排队中的站点直接标记为跳过，刷新闸门随后释放。
    pub fn cancel_refresh() {
        crate::host::core_state().request_refresh_cancel();
    }

    pub async fn refresh_by_ids(&self, ids: Vec<String>) -> Result<RefreshResult, String> {
        let state = crate::host::core_state();
        let _gate = state.refresh_gate.lock().await;
        let generation = state.begin_refresh_batch();
        self.refresh_by_ids_inner(ids, None, generation).await
    }

    /// 调度器专用：刷新闸门被手动刷新占用时返回 `None` 跳过本轮，避免重复打请求；
    /// 拿到闸门后通过 `progress` 汇报逐站进度。
    pub async fn try_refresh_by_ids_with_progress(
        &self,
        ids: Vec<String>,
        progress: Option<Arc<dyn ProgressSink>>,
    ) -> Option<Result<RefreshResult, String>> {
        let state = crate::host::core_state();
        let Ok(_gate) = state.refresh_gate.try_lock() else {
            return None;
        };
        let generation = state.begin_refresh_batch();
        Some(self.refresh_by_ids_inner(ids, progress, generation).await)
    }

    async fn refresh_selected_inner(
        &self,
        ids: Option<Vec<String>>,
        progress: Arc<dyn ProgressSink>,
        cancel_generation: u64,
    ) -> Result<(RefreshResult, Vec<ProviderBatchProgressItem>), String> {
        let data = self.snapshot_async().await?;
        let providers: Vec<Provider> = match ids {
            Some(ids) => {
                let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
                data.providers
                    .into_iter()
                    .filter(|provider| id_set.contains(provider.identity.id.as_str()))
                    .collect()
            }
            None => data.providers,
        };
        let mut progress_items = providers
            .iter()
            .map(|provider| {
                if provider.runtime.enabled {
                    ProviderBatchProgressItem::pending(provider)
                } else {
                    ProviderBatchProgressItem::skipped(provider, "中转站已停用")
                }
            })
            .collect::<Vec<_>>();
        send_progress(
            Some(&progress),
            ProviderBatchProgressEvent::Started {
                operation: ProviderBatchOperation::Refresh,
                total: progress_items.len(),
                items: progress_items.clone(),
            },
        );
        let settings = Arc::new(data.settings);
        let refreshed = refresh_providers_concurrently(
            settings,
            providers,
            Some(Arc::clone(&progress)),
            cancel_generation,
        )
        .await?;
        for item in &refreshed {
            if let Some(slot) = progress_items
                .iter_mut()
                .find(|slot| slot.provider_id == item.provider_id)
            {
                *slot = item.clone();
            }
        }
        let refreshed_ids = refreshed
            .iter()
            .map(|item| item.provider_id.clone())
            .collect::<Vec<_>>();
        let updated_providers = self.providers_by_ids_async(&refreshed_ids).await?;
        send_progress(
            Some(&progress),
            ProviderBatchProgressEvent::Completed {
                operation: ProviderBatchOperation::Refresh,
                summary: crate::models::ProviderBatchSummary::from_items(&progress_items),
            },
        );
        Ok((RefreshResult { updated_providers }, progress_items))
    }

    async fn refresh_by_ids_inner(
        &self,
        ids: Vec<String>,
        progress: Option<Arc<dyn ProgressSink>>,
        cancel_generation: u64,
    ) -> Result<RefreshResult, String> {
        let data = self.snapshot_async().await?;
        let settings = Arc::new(data.settings);
        let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let refreshed = refresh_providers_concurrently(
            settings,
            data.providers
                .into_iter()
                .filter(|provider| id_set.contains(provider.identity.id.as_str()))
                .collect(),
            progress,
            cancel_generation,
        )
        .await?;
        let refreshed_ids = refreshed
            .iter()
            .map(|item| item.provider_id.clone())
            .collect::<Vec<_>>();
        Ok(RefreshResult {
            updated_providers: self.providers_by_ids_async(&refreshed_ids).await?,
        })
    }

    async fn refresh_one(
        &self,
        settings: &AppSettings,
        mut provider: Provider,
        defer_persist: bool,
    ) -> Result<(ProviderBatchProgressItem, Option<Provider>, bool), String> {
        let mut request_context = ProviderRequestContext::capture(&provider);
        let attempt = async {
            let preparation_error = match self.prepare_operation_auth(settings, &provider).await {
                Ok((prepared, result)) => {
                    provider = prepared;
                    request_context = ProviderRequestContext::capture(&provider);
                    result.err()
                }
                // Do not attach an old account's failure to a concurrently
                // edited configuration when authentication rejects its context.
                Err(message) => Some(message),
            };
            if let Some(message) = preparation_error {
                provider.runtime.status = ProviderStatus::Error;
                // 准备认证也可能因为进程启动失败、配置并发变更、客户端构建或
                // 会话续期时的 5xx/网络问题而失败；只有文案明确指向凭据被拒
                // 才进入长时间凭据冷却，其余按瞬时失败退避。
                let kind = if provider_domain::failure::looks_like_credential_rejection(&message) {
                    ProviderFailureKind::Credential
                } else {
                    ProviderFailureKind::Transient
                };
                provider.runtime.error_message = Some(message);
                return Some(kind);
            }
            let outcome = ProtocolAdapter.refresh_provider(settings, &provider).await;
            let failure = outcome.failure;
            outcome.apply_to(&mut provider);
            failure
        };
        // Individual HTTP requests already have deadlines. Also bound the
        // complete authentication + refresh chain so one site cannot hang a batch.
        // A panic while parsing an unexpected site response is turned into a
        // transient failure: unwinding here would abort the whole batch (and,
        // from the scheduler, the automation loop) without recording an attempt.
        let attempt = std::panic::AssertUnwindSafe(attempt).catch_unwind();
        let mut failure = match tokio::time::timeout(Duration::from_secs(120), attempt).await {
            Ok(Ok(failure)) => failure,
            Ok(Err(_)) => {
                log::error!("刷新过程异常退出（{}）", provider.identity.id);
                provider.runtime.status = ProviderStatus::Error;
                provider.runtime.error_message = Some("刷新过程异常退出，请稍后重试".to_string());
                Some(ProviderFailureKind::Transient)
            }
            Err(_) => {
                provider.runtime.status = ProviderStatus::Error;
                provider.runtime.error_message = Some("刷新超时，请稍后重试".to_string());
                Some(ProviderFailureKind::Transient)
            }
        };
        if failure.is_none() && matches!(provider.runtime.status, ProviderStatus::Error) {
            // 适配器没有结构化分类，但刷新确实失败了：按瞬时问题退避。
            failure = Some(ProviderFailureKind::Transient);
        }
        provider_domain::failure::record_attempt(
            &mut provider,
            failure,
            settings.refresh_retry_count as u32,
            crate::util::unix_secs(),
        );
        let id = provider.identity.id.clone();
        let removed_item = ProviderBatchProgressItem::skipped(&provider, "中转站已移除");
        let apply = move |data: &mut AppData| {
            Ok(
                if apply_refreshed(
                    data,
                    vec![RefreshedProvider {
                        provider,
                        request_context,
                    }],
                ) {
                    MutationDecision::changed(true)
                } else {
                    MutationDecision::unchanged(false)
                },
            )
        };
        let applied = if defer_persist {
            self.mutate_decided_deferred_async(apply).await?
        } else {
            self.mutate_decided_async(apply).await?
        };
        // A browser-bound account can renew itself. Start that only after the
        // rejected credential is committed, and only when this result still
        // belongs to the stored configuration; a concurrent edit owns its own
        // auth flow.
        if applied && matches!(failure, Some(ProviderFailureKind::Credential)) {
            crate::services::provider_browser_login::after_credential_failure(&id);
        }
        // Read after committing: transactions normalize data and assign the IPC
        // revision. Publishing the request snapshot would bypass both safeguards.
        let current = self.providers_by_ids_async(&[id]).await?.into_iter().next();
        let item = match current.as_ref() {
            Some(provider) if applied => refresh_progress_item(provider),
            Some(provider) => {
                ProviderBatchProgressItem::skipped(provider, "配置已变更，本次刷新结果已跳过")
            }
            None => removed_item,
        };
        Ok((item, current, applied))
    }
}

/// 把刷新结果按 id 合并回最新状态。
///
/// 只合并 [`apply_refresh_owned_fields`] 列出的「刷新拥有」字段，而非整体替换结构体：
/// 刷新是后台常态操作，网络往返期间用户可能正在编辑凭据/名称/自动化配置并保存，
/// 整体替换会把这些并发编辑静默回滚。期间被删除的中转站不会重新插入，新增的不受影响。
fn apply_refreshed(data: &mut AppData, refreshed: Vec<RefreshedProvider>) -> bool {
    let mut changed = false;
    for refreshed in refreshed {
        let RefreshedProvider {
            provider: next,
            request_context,
        } = refreshed;
        if let Some(slot) = data
            .providers
            .iter_mut()
            .find(|provider| provider.identity.id == next.identity.id)
        {
            changed |= apply_refresh_owned_fields(slot, next, &request_context);
        }
    }
    changed
}

/// 刷新流程「拥有」的字段集合，须与具体协议适配器的刷新写入面保持一致：
/// 配额全量、站点自报的展示信息（含站点名）、同步时间、运行状态与错误信息。
/// 签到成功后的静默刷新（check_in.rs）复用同一份清单，避免两处合并语义漂移。
pub(super) fn apply_refresh_owned_fields(
    provider: &mut Provider,
    mut refreshed: Provider,
    request_context: &ProviderRequestContext,
) -> bool {
    // 身份、额度和凭据必须作为同一个原子结果写回。只校验 URL/协议会让同站点旧账号
    // 的刷新结果覆盖新账号；完整请求上下文变化时，本次网络结果全部作废。
    if !request_context.matches(provider) {
        return false;
    }
    // 订阅窗口的趋势只能由本应用观察：先把上次的历史接到本次结果上，再追加
    // 本次读数。普通刷新和签到后的静默刷新都经过这里，两处语义不会漂移。
    refreshed
        .quota
        .record_window_history(&provider.quota, crate::util::unix_secs() as i64);
    ProviderOperationOutcome::<()>::refreshed(provider, refreshed).apply_to(provider);
    true
}

/// 最多 6 个中转站滚动刷新；获得名额后才发送开始事件，多站点批次中内存实时更新
/// 并按时间窗口合并落盘，批末必刷盘，消除并发刷新时的全量磁盘写入放大。
async fn refresh_providers_concurrently(
    settings: Arc<AppSettings>,
    providers: Vec<Provider>,
    progress: Option<Arc<dyn ProgressSink>>,
    cancel_generation: u64,
) -> Result<Vec<ProviderBatchProgressItem>, String> {
    const MAX_CONCURRENT_REFRESH: usize = 6;
    const BATCH_FLUSH_INTERVAL: Duration = Duration::from_secs(3);

    let enabled_providers: Vec<Provider> = providers
        .into_iter()
        .filter(|provider| provider.runtime.enabled)
        .collect();
    let defer_persist = enabled_providers.len() > 1;
    let dirty = Arc::new(AtomicBool::new(false));
    let last_flush = Arc::new(Mutex::new(Instant::now()));

    let results = stream::iter(enabled_providers)
        .map(|provider| {
            let settings = Arc::clone(&settings);
            let progress = progress.clone();
            let dirty = Arc::clone(&dirty);
            let last_flush = Arc::clone(&last_flush);
            async move {
                // 取消后不再启动新的站点请求；已经开始的请求在各自任务里收尾。
                if crate::host::core_state().refresh_cancelled(cancel_generation) {
                    let item = ProviderBatchProgressItem::skipped(&provider, "刷新已取消");
                    send_progress(
                        progress.as_ref(),
                        ProviderBatchProgressEvent::ProviderFinished {
                            operation: ProviderBatchOperation::Refresh,
                            item: item.clone(),
                            provider: None,
                        },
                    );
                    return Ok(item);
                }
                let mut item = ProviderBatchProgressItem::new(
                    &provider,
                    ProviderBatchStatus::Running,
                    refresh_started_message(&provider),
                    None,
                );
                send_progress(
                    progress.as_ref(),
                    ProviderBatchProgressEvent::ProviderStarted {
                        operation: ProviderBatchOperation::Refresh,
                        item: item.clone(),
                    },
                );
                let result = ProviderService::new()
                    .refresh_one(&settings, provider, defer_persist)
                    .await;
                let (item, provider, error) = match result {
                    Ok((item, provider, applied)) => {
                        if defer_persist && applied {
                            dirty.store(true, Ordering::Release);
                            let should_checkpoint = {
                                let mut guard =
                                    last_flush.lock().unwrap_or_else(|err| err.into_inner());
                                if guard.elapsed() >= BATCH_FLUSH_INTERVAL {
                                    *guard = Instant::now();
                                    true
                                } else {
                                    false
                                }
                            };
                            if should_checkpoint && dirty.swap(false, Ordering::AcqRel) {
                                if let Err(flush_err) =
                                    ProviderService::new().flush_app_data_async().await
                                {
                                    dirty.store(true, Ordering::Release);
                                    log::warn!("批量刷新周期落盘失败，将在批末重试: {flush_err}");
                                }
                            }
                        }
                        (item, provider, None)
                    }
                    Err(message) => {
                        item.status = ProviderBatchStatus::Failed;
                        item.message = message.clone();
                        (item, None, Some(message))
                    }
                };
                send_progress(
                    progress.as_ref(),
                    ProviderBatchProgressEvent::ProviderFinished {
                        operation: ProviderBatchOperation::Refresh,
                        item: item.clone(),
                        provider: provider.map(|provider| Box::new(ProviderView::from(provider))),
                    },
                );
                error.map_or(Ok(item), Err)
            }
        })
        .buffer_unordered(MAX_CONCURRENT_REFRESH)
        .collect::<Vec<_>>()
        .await;

    if defer_persist && dirty.swap(false, Ordering::AcqRel) {
        ProviderService::new().flush_app_data_async().await?;
    }

    results.into_iter().collect()
}

fn refresh_progress_item(provider: &Provider) -> ProviderBatchProgressItem {
    let status = if matches!(provider.runtime.status, ProviderStatus::Error) {
        ProviderBatchStatus::Failed
    } else {
        ProviderBatchStatus::Success
    };
    let message = provider.runtime.error_message.clone().unwrap_or_else(|| {
        if matches!(status, ProviderBatchStatus::Success) {
            refresh_finished_message(provider)
        } else {
            "刷新失败".to_string()
        }
    });
    ProviderBatchProgressItem::new(
        provider,
        status,
        message,
        Some(ProviderBatchDetails::from_provider(provider, None)),
    )
}

fn is_model_refresh_provider(provider: &Provider) -> bool {
    matches!(provider.identity.protocol, ProviderProtocol::Api)
        || matches!(provider.auth.mode, AuthMode::ApiKey)
}

fn refresh_started_message(provider: &Provider) -> String {
    if is_model_refresh_provider(provider) {
        "正在获取最新模型列表".to_string()
    } else {
        "正在刷新额度和账号能力".to_string()
    }
}

fn refresh_finished_message(provider: &Provider) -> String {
    if is_model_refresh_provider(provider) {
        format!(
            "模型列表已更新（{} 个）",
            provider.capabilities.available_models.len()
        )
    } else {
        "刷新完成".to_string()
    }
}

/// 手动刷新排队等待闸门期间持续报告状态。自动刷新一次可能占用闸门数分钟，
/// 没有心跳时前端只能看到一个空批次，还会在 180 秒后误判为刷新卡死。
/// 排队期间点取消时不再等闸门，直接按“全部跳过”收口。
async fn wait_for_refresh_gate<'a>(
    state: &'a crate::state::CoreState,
    progress: &Arc<dyn ProgressSink>,
    generation: u64,
    heartbeat: Duration,
) -> Option<tokio::sync::MutexGuard<'a, ()>> {
    loop {
        if state.refresh_cancelled(generation) {
            return None;
        }
        match tokio::time::timeout(heartbeat, state.refresh_gate.lock()).await {
            Ok(gate) => return Some(gate),
            Err(_) => send_progress(
                Some(progress),
                ProviderBatchProgressEvent::Queued {
                    operation: ProviderBatchOperation::Refresh,
                    reason: "正在等待当前自动刷新结束，完成后立即开始".to_string(),
                },
            ),
        }
    }
}

fn send_progress(progress: Option<&Arc<dyn ProgressSink>>, event: ProviderBatchProgressEvent) {
    if let Some(progress) = progress {
        progress.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        AccountQuotaSample, ProviderInput, ProviderProtocol, ProviderQuotaWindow, ProviderStatus,
    };

    fn provider(id: &str) -> Provider {
        Provider::from_input(ProviderInput::default(), id.to_string())
    }

    fn refreshed_provider(provider: &Provider) -> RefreshedProvider {
        RefreshedProvider {
            provider: provider.clone(),
            request_context: ProviderRequestContext::capture(provider),
        }
    }

    #[test]
    fn apply_refreshed_merges_only_refresh_owned_fields() {
        let stored = provider("p1");
        let request_context = ProviderRequestContext::capture(&stored);
        let mut stored = stored;
        stored.identity.name = "用户改名".to_string();
        stored.automation.check_in_time = "09:30".to_string();

        // 刷新结果基于旧快照：站点报了新名字和新配额，但 api_key/签到时间是旧值。
        let mut refreshed = provider("p1");
        refreshed.identity.name = "站点自报名".to_string();
        refreshed.automation.check_in_time = String::new();
        refreshed.quota.available = 42.0;
        refreshed.runtime.status = ProviderStatus::Ok;
        refreshed.automation.last_synced_at = Some("1700000000".to_string());

        let mut data = AppData::default();
        data.providers.push(stored);
        assert!(apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context,
            }],
        ));

        let merged = &data.providers[0];
        // 刷新拥有的字段：跟随刷新结果。
        assert_eq!(merged.identity.name, "站点自报名");
        assert_eq!(merged.quota.available, 42.0);
        assert_eq!(
            merged.automation.last_synced_at,
            Some("1700000000".to_string())
        );
        // 用户拥有的字段：并发编辑不被覆盖。
        assert_eq!(merged.automation.check_in_time, "09:30");
    }

    #[test]
    fn refresh_carries_subscription_window_history() {
        let mut stored = provider("p1");
        stored.quota.windows = vec![ProviderQuotaWindow {
            label: "今日".to_string(),
            used: 10.0,
            limit: 100.0,
            resets_at: Some(1_800_000_000),
            history: vec![AccountQuotaSample {
                at: 1_700_000_000,
                used_percent: 10.0,
            }],
        }];
        let request_context = ProviderRequestContext::capture(&stored);

        // The adapter builds a fresh window list, so the stored series has to be
        // carried over by the refresh merge rather than by the adapter.
        let mut refreshed = stored.clone();
        refreshed.quota.windows[0].used = 25.0;
        refreshed.quota.windows[0].history.clear();

        let mut data = AppData::default();
        data.providers.push(stored);
        assert!(apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context,
            }],
        ));

        let window = &data.providers[0].quota.windows[0];
        assert_eq!(window.history.len(), 2);
        assert_eq!(window.history[0].used_percent, 10.0);
        assert_eq!(window.history[1].used_percent, 25.0);
    }

    #[test]
    fn refresh_does_not_duplicate_an_unchanged_window_reading() {
        let mut stored = provider("p1");
        stored.quota.windows = vec![ProviderQuotaWindow {
            label: "今日".to_string(),
            used: 10.0,
            limit: 100.0,
            resets_at: None,
            history: vec![AccountQuotaSample {
                at: 1_700_000_000,
                used_percent: 10.0,
            }],
        }];
        let request_context = ProviderRequestContext::capture(&stored);
        let refreshed = stored.clone();

        let mut data = AppData::default();
        data.providers.push(stored);
        assert!(apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context,
            }],
        ));

        assert_eq!(data.providers[0].quota.windows[0].history.len(), 1);
    }

    #[test]
    fn apply_refreshed_skips_providers_removed_meanwhile() {
        let mut data = AppData::default();
        data.providers.push(provider("kept"));

        let removed = provider("removed");
        assert!(!apply_refreshed(
            &mut data,
            vec![refreshed_provider(&removed)]
        ));

        assert_eq!(data.providers.len(), 1);
        assert_eq!(data.providers[0].identity.id, "kept");
    }

    #[test]
    fn refresh_backfills_empty_login_username() {
        let stored = provider("p1");
        let mut refreshed = stored.clone();
        refreshed.auth.login_username = "alice".to_string();

        let mut data = AppData::default();
        data.providers.push(stored);
        let request_context = ProviderRequestContext::capture(&data.providers[0]);
        assert!(apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context,
            }],
        ));

        assert_eq!(data.providers[0].auth.login_username, "alice");
    }

    #[test]
    fn refresh_does_not_overwrite_concurrent_login_username_edit() {
        let snapshot_provider = provider("p1");
        let mut current_provider = snapshot_provider.clone();
        current_provider.auth.login_username = "manual-account".to_string();
        let mut refreshed = snapshot_provider.clone();
        refreshed.auth.login_username = "alice".to_string();

        let mut data = AppData::default();
        data.providers.push(current_provider);
        assert!(!apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context: ProviderRequestContext::capture(&snapshot_provider),
            }],
        ));

        assert_eq!(data.providers[0].auth.login_username, "manual-account");
    }

    #[test]
    fn sub2api_refresh_persists_refreshed_access_token() {
        let mut stored = provider("p1");
        stored.identity.protocol = ProviderProtocol::Sub2Api;
        stored.auth.mode = AuthMode::Password;
        stored.auth.login_username = "user@example.com".to_string();
        stored.auth.login_password = "password".to_string();
        stored.auth.access_token = "old-token".to_string();

        let mut refreshed = stored.clone();
        refreshed.auth.access_token = "new-token".to_string();

        let snapshot = ProviderRequestContext::capture(&stored);
        let mut data = AppData::default();
        data.providers.push(stored);
        assert!(apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context: snapshot,
            }],
        ));

        assert_eq!(data.providers[0].auth.access_token, "new-token");
    }

    #[test]
    fn sub2api_refresh_clears_broken_refresh_chain() {
        let mut stored = provider("p1");
        stored.identity.protocol = ProviderProtocol::Sub2Api;
        stored.auth.mode = AuthMode::AccessToken;
        stored.auth.access_token = "expired-access-token".to_string();
        stored.auth.refresh_token = "revoked-refresh-token".to_string();
        stored.auth.access_token_expires_at = Some(100);

        let request_context = ProviderRequestContext::capture(&stored);
        let mut refreshed = stored.clone();
        refreshed.auth.access_token.clear();
        refreshed.auth.refresh_token.clear();
        refreshed.auth.access_token_expires_at = None;
        refreshed.runtime.status = ProviderStatus::Error;

        let mut data = AppData::default();
        data.providers.push(stored);
        assert!(apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context,
            }],
        ));

        assert!(data.providers[0].auth.access_token.is_empty());
        assert!(data.providers[0].auth.refresh_token.is_empty());
        assert_eq!(data.providers[0].auth.access_token_expires_at, None);
    }

    #[test]
    fn refresh_ignores_result_when_protocol_changed() {
        let mut current = provider("p1");
        current.identity.protocol = ProviderProtocol::Sub2Api;
        current.quota.available = 99.0;

        let mut old = current.clone();
        old.identity.protocol = ProviderProtocol::NewApi;
        old.quota.available = 1.0;
        let snapshot = ProviderRequestContext::capture(&old);

        let mut data = AppData::default();
        data.providers.push(current);
        assert!(!apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: old,
                request_context: snapshot,
            }],
        ));

        assert_eq!(data.providers[0].quota.available, 99.0);
    }

    #[test]
    fn refresh_ignores_identity_and_quota_when_auth_changed() {
        let old = provider("p1");
        let request_context = ProviderRequestContext::capture(&old);
        let mut current = old.clone();
        current.auth.api_key = "sk-new-account".to_string();
        current.identity.username = "new-user".to_string();
        current.quota.available = 99.0;

        let mut refreshed = old;
        refreshed.identity.username = "old-user".to_string();
        refreshed.quota.available = 1.0;

        let mut data = AppData::default();
        data.providers.push(current);
        assert!(!apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context,
            }],
        ));

        assert_eq!(data.providers[0].identity.username, "new-user");
        assert_eq!(data.providers[0].quota.available, 99.0);
    }

    #[test]
    fn refresh_ignores_result_when_refresh_token_changed() {
        let mut old = provider("p1");
        old.identity.protocol = ProviderProtocol::Sub2Api;
        old.auth.mode = AuthMode::AccessToken;
        old.auth.access_token = "access-token".to_string();
        old.auth.refresh_token = "old-refresh".to_string();
        old.auth.access_token_expires_at = Some(100);
        let request_context = ProviderRequestContext::capture(&old);

        let mut current = old.clone();
        current.auth.refresh_token = "new-refresh".to_string();
        current.auth.access_token_expires_at = Some(200);
        current.quota.available = 99.0;

        let mut refreshed = old;
        refreshed.quota.available = 1.0;
        refreshed.auth.refresh_token = "rotated-old-refresh".to_string();

        let mut data = AppData::default();
        data.providers.push(current);
        assert!(!apply_refreshed(
            &mut data,
            vec![RefreshedProvider {
                provider: refreshed,
                request_context,
            }],
        ));

        assert_eq!(data.providers[0].auth.refresh_token, "new-refresh");
        assert_eq!(data.providers[0].auth.access_token_expires_at, Some(200));
        assert_eq!(data.providers[0].quota.available, 99.0);
    }

    #[derive(Default)]
    struct RecordingSink(std::sync::Mutex<Vec<ProviderBatchProgressEvent>>);

    impl RecordingSink {
        fn queued(&self) -> usize {
            self.0
                .lock()
                .expect("progress sink")
                .iter()
                .filter(|event| matches!(event, ProviderBatchProgressEvent::Queued { .. }))
                .count()
        }
    }

    impl ProgressSink for RecordingSink {
        fn send(&self, event: ProviderBatchProgressEvent) {
            self.0.lock().expect("progress sink").push(event);
        }
    }

    fn isolated_state() -> crate::state::CoreState {
        crate::state::CoreState::new(AppData::default())
    }

    #[tokio::test]
    async fn a_manual_refresh_waiting_for_the_gate_reports_queue_heartbeats() {
        let state = Arc::new(isolated_state());
        let held = state.refresh_gate.lock().await;
        let generation = state.begin_refresh_batch();
        let recorder = Arc::new(RecordingSink::default());
        let sink: Arc<dyn ProgressSink> = recorder.clone();
        let waiting = {
            let state = Arc::clone(&state);
            let sink = Arc::clone(&sink);
            tokio::spawn(async move {
                wait_for_refresh_gate(&state, &sink, generation, Duration::from_millis(10))
                    .await
                    .is_some()
            })
        };
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            recorder.queued() >= 2,
            "waiting for the gate must keep reporting a queued state"
        );
        drop(held);
        assert!(waiting.await.expect("queue waiter"));
    }

    #[tokio::test]
    async fn cancelling_while_queued_stops_without_waiting_for_the_gate() {
        let state = isolated_state();
        let _held = state.refresh_gate.lock().await;
        let generation = state.begin_refresh_batch();
        state.request_refresh_cancel();
        let recorder = Arc::new(RecordingSink::default());
        let sink: Arc<dyn ProgressSink> = recorder.clone();
        let gate = wait_for_refresh_gate(&state, &sink, generation, Duration::from_secs(30)).await;
        assert!(gate.is_none());
        assert_eq!(recorder.queued(), 0);
    }
}
