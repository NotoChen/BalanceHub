use balancehub_core::{
    models::{
        GatewayAnalytics, GatewayAnalyticsBucket, GatewayCooldownInfo, GatewayHourlyPoint,
        GatewayRequestRecord,
    },
    util::unix_millis,
};
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

const MAX_RECENT_LOGS: usize = 2000;
const MAX_STICKY_ENTRIES: usize = 2048;
const COMPACT_EVERY_APPENDS: u64 = 400;
const BACKOFF_DECAY_WINDOW_MS: i64 = 15 * 60 * 1000;

#[derive(Debug, Clone)]
struct CooldownEntry {
    until_ms: i64,
    last_failed_ms: i64,
    reason: String,
    consecutive: u32,
}

#[derive(Default)]
pub struct CooldownStore {
    entries: Mutex<HashMap<String, CooldownEntry>>,
}

impl CooldownStore {
    fn model_key(provider_id: &str, model: &str) -> String {
        format!("{provider_id}::{}", model.trim().to_ascii_lowercase())
    }

    fn insert_failure_at(
        &self,
        key: String,
        base_secs: u64,
        reason: String,
        now: i64,
        exact_duration: bool,
    ) {
        let decay_window_ms = ((base_secs.saturating_mul(8)).clamp(600, 1800) as i64) * 1000;
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let consecutive = guard
            .get(&key)
            .filter(|entry| now.saturating_sub(entry.last_failed_ms) <= decay_window_ms)
            .map(|entry| entry.consecutive.saturating_add(1))
            .unwrap_or(1);
        // 明确指定 Retry-After / Reset 时精确遵循上游时长；否则按 1x -> 2x -> 4x 指数退避（上限 15 分钟），
        // 且冷却到期后若持续失败会沿用退避阶梯，直到成功恢复或静默超 15 分钟后归零。
        let secs = if exact_duration {
            base_secs.clamp(3, 900)
        } else {
            let multiplier = 1u64 << (consecutive.saturating_sub(1).min(2));
            base_secs.saturating_mul(multiplier).min(900)
        };
        guard.insert(
            key,
            CooldownEntry {
                until_ms: now + (secs as i64) * 1000,
                last_failed_ms: now,
                reason,
                consecutive,
            },
        );
    }

    pub fn record_failure(&self, provider_id: &str, base_secs: u64, reason: String) {
        self.insert_failure_at(
            provider_id.to_string(),
            base_secs,
            reason,
            unix_millis() as i64,
            false,
        );
    }

    /// 遵循上游明确下发的 `Retry-After` / `x-ratelimit-reset-*` 时长，不二次翻倍。
    pub fn record_exact_cooldown(&self, provider_id: &str, secs: u64, reason: String) {
        self.insert_failure_at(
            provider_id.to_string(),
            secs,
            reason,
            unix_millis() as i64,
            true,
        );
    }

    /// 仅针对 `(节点, 模型)` 记录短冷却（如某站缺少指定模型或该模型无可用渠道），不误伤同一节点上的其他模型。
    pub fn record_model_failure(
        &self,
        provider_id: &str,
        model: &str,
        base_secs: u64,
        reason: String,
    ) {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            self.record_failure(provider_id, base_secs, reason);
            return;
        }
        self.insert_failure_at(
            Self::model_key(provider_id, trimmed),
            base_secs,
            reason,
            unix_millis() as i64,
            false,
        );
    }

    pub fn record_success(&self, provider_id: &str, model: Option<&str>) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(provider_id);
        if let Some(m) = model.map(str::trim).filter(|v| !v.is_empty()) {
            guard.remove(&Self::model_key(provider_id, m));
        }
    }

    pub fn remaining_ms(&self, provider_id: &str) -> Option<i64> {
        let now = unix_millis() as i64;
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(provider_id)
            .filter(|entry| entry.until_ms > now)
            .map(|entry| entry.until_ms - now)
    }

    /// 检查节点整体冷却或针对特定模型的局部冷却，返回更长的剩余冷却毫秒数。
    pub fn remaining_ms_for(&self, provider_id: &str, model: &str) -> Option<i64> {
        let now = unix_millis() as i64;
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let provider_rem = guard
            .get(provider_id)
            .filter(|entry| entry.until_ms > now)
            .map(|entry| entry.until_ms - now);
        let model_rem = if model.trim().is_empty() {
            None
        } else {
            guard
                .get(&Self::model_key(provider_id, model))
                .filter(|entry| entry.until_ms > now)
                .map(|entry| entry.until_ms - now)
        };
        match (provider_rem, model_rem) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    pub fn clear_all(&self) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    pub fn clear_provider(&self, provider_id: &str) {
        let prefix = format!("{provider_id}::");
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|k, _| k != provider_id && !k.starts_with(&prefix));
    }

    pub fn snapshot(&self, provider_names: &HashMap<String, String>) -> Vec<GatewayCooldownInfo> {
        let now = unix_millis() as i64;
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        // 保留仍在退避衰减窗口内的历史记录，避免冷却到期后立刻清零指数退避计数。
        guard.retain(|_, entry| {
            entry.until_ms > now
                || now.saturating_sub(entry.last_failed_ms) <= BACKOFF_DECAY_WINDOW_MS
        });
        let mut result: Vec<GatewayCooldownInfo> = guard
            .iter()
            .filter(|(_, entry)| entry.until_ms > now)
            .map(|(key, entry)| {
                let (real_provider_id, scoped_model) = match key.split_once("::") {
                    Some((pid, model)) => (pid, Some(model)),
                    None => (key.as_str(), None),
                };
                let base_name = provider_names
                    .get(real_provider_id)
                    .cloned()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| real_provider_id.to_string());
                let reason = match scoped_model {
                    Some(model) => format!("[{model}] {}", entry.reason),
                    None => entry.reason.clone(),
                };
                GatewayCooldownInfo {
                    provider_id: real_provider_id.to_string(),
                    provider_name: base_name,
                    reason,
                    remaining_secs: ((entry.until_ms - now).max(0) as u64).div_ceil(1000),
                    until_ms: entry.until_ms,
                }
            })
            .collect();
        result.sort_by_key(|item| item.until_ms);
        result
    }
}

#[derive(Debug, Clone)]
struct StickyEntry {
    provider_id: String,
    expires_at_ms: i64,
}

/// Prompt-Cache 粘性会话映射表：让同一会话的多轮请求优先留在同一健康节点，大幅提高缓存命中率。
#[derive(Default)]
pub struct StickySessionStore {
    entries: Mutex<HashMap<String, StickyEntry>>,
}

impl StickySessionStore {
    pub fn lookup(&self, session_key: &str) -> Option<String> {
        if session_key.is_empty() {
            return None;
        }
        let now = unix_millis() as i64;
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(session_key)
            .filter(|entry| entry.expires_at_ms > now)
            .map(|entry| entry.provider_id.clone())
    }

    pub fn pin(&self, session_key: &str, provider_id: &str, ttl_secs: u64) {
        if session_key.is_empty() || provider_id.is_empty() || ttl_secs == 0 {
            return;
        }
        let now = unix_millis() as i64;
        let expires_at_ms = now + (ttl_secs as i64) * 1000;
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_STICKY_ENTRIES / 2 {
            guard.retain(|_, entry| entry.expires_at_ms > now);
        }
        if guard.len() >= MAX_STICKY_ENTRIES {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at_ms)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
        }
        guard.insert(
            session_key.to_string(),
            StickyEntry {
                provider_id: provider_id.to_string(),
                expires_at_ms,
            },
        );
    }

    pub fn invalidate_provider(&self, provider_id: &str) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, entry| entry.provider_id != provider_id);
    }

    pub fn clear_all(&self) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    pub fn active_count(&self) -> usize {
        let now = unix_millis() as i64;
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, entry| entry.expires_at_ms > now);
        guard.len()
    }
}

/// 单节点在途并发计数器，配合 RAII 守卫在流式结束、异常中断或客户端断开时自动释放名额。
#[derive(Default)]
pub struct ConcurrencyTracker {
    per_provider: Mutex<HashMap<String, usize>>,
    total: AtomicUsize,
}

pub struct InFlightGuard {
    tracker: Arc<ConcurrencyTracker>,
    provider_id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.tracker.release(&self.provider_id);
    }
}

impl ConcurrencyTracker {
    pub fn try_acquire(
        self: &Arc<Self>,
        provider_id: &str,
        max_concurrency: u16,
    ) -> Option<InFlightGuard> {
        let mut guard = self.per_provider.lock().unwrap_or_else(|e| e.into_inner());
        let current = guard.get(provider_id).copied().unwrap_or(0);
        if max_concurrency > 0 && current >= max_concurrency as usize {
            return None;
        }
        guard.insert(provider_id.to_string(), current + 1);
        self.total.fetch_add(1, Ordering::Relaxed);
        Some(InFlightGuard {
            tracker: Arc::clone(self),
            provider_id: provider_id.to_string(),
        })
    }

    fn release(&self, provider_id: &str) {
        let mut guard = self.per_provider.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = guard.get_mut(provider_id) {
            if *count <= 1 {
                guard.remove(provider_id);
            } else {
                *count -= 1;
            }
        }
        let mut current = self.total.load(Ordering::Relaxed);
        while current > 0 {
            match self.total.compare_exchange_weak(
                current,
                current - 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(next) => current = next,
            }
        }
    }

    pub fn active_for(&self, provider_id: &str) -> usize {
        let guard = self.per_provider.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(provider_id).copied().unwrap_or(0)
    }

    pub fn total_in_flight(&self) -> usize {
        self.total.load(Ordering::Relaxed)
    }
}

/// 单节点 60 秒滑动窗口 RPM 限流器，防止高频连发触发上游中转站 429 封禁。
#[derive(Default)]
pub struct RpmTracker {
    windows: Mutex<HashMap<String, VecDeque<i64>>>,
}

impl RpmTracker {
    const WINDOW_MS: i64 = 60_000;

    fn prune(queue: &mut VecDeque<i64>, cutoff_ms: i64) {
        while let Some(&ts) = queue.front() {
            if ts <= cutoff_ms {
                queue.pop_front();
            } else {
                break;
            }
        }
    }

    /// 当 `max_rpm > 0` 且最近 60 秒请求数已达上限时返回 `false`；否则记录本次时间戳并返回 `true`。
    pub fn try_acquire(&self, provider_id: &str, max_rpm: u32) -> bool {
        let now = unix_millis() as i64;
        let cutoff = now - Self::WINDOW_MS;
        let mut guard = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let queue = guard.entry(provider_id.to_string()).or_default();
        Self::prune(queue, cutoff);
        if max_rpm > 0 && queue.len() >= max_rpm as usize {
            return false;
        }
        queue.push_back(now);
        true
    }

    pub fn current_rpm(&self, provider_id: &str) -> usize {
        let now = unix_millis() as i64;
        let cutoff = now - Self::WINDOW_MS;
        let mut guard = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = guard.get_mut(provider_id) else {
            return 0;
        };
        Self::prune(queue, cutoff);
        let count = queue.len();
        if count == 0 {
            guard.remove(provider_id);
        }
        count
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CacheTtlMetrics {
    pub cache_hit_rate: Option<f64>,
    pub observed_cache_ttl_secs: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct ProviderCacheStats {
    hits: u64,
    misses: u64,
    max_hit_gap_secs: Option<u64>,
}

/// 被动 Prompt-Cache TTL 与命中率观测器（借鉴 Magpie 思路）：
/// 仅基于已哈希的会话键与请求间隔记录各节点真实的缓存命中率与实测 TTL 下界，零额外探测消耗、不留存任何原文。
#[derive(Default)]
pub struct CacheTtlTracker {
    last_seen_by_session: Mutex<HashMap<(String, String), i64>>,
    stats_by_provider: Mutex<HashMap<String, ProviderCacheStats>>,
}

impl CacheTtlTracker {
    pub fn observe(
        &self,
        provider_id: &str,
        session_key: Option<&str>,
        input_tokens: Option<u64>,
        cached_tokens: Option<u64>,
    ) {
        if provider_id.is_empty() {
            return;
        }
        let now = unix_millis() as i64;
        let cached = cached_tokens.unwrap_or(0);
        let input = input_tokens.unwrap_or(0);

        let gap_secs: Option<u64> = if let Some(key) = session_key.filter(|k| !k.is_empty()) {
            let mut seen = self
                .last_seen_by_session
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if seen.len() >= MAX_STICKY_ENTRIES {
                let cutoff = now - 3_600_000;
                seen.retain(|_, ts| *ts > cutoff);
                if seen.len() >= MAX_STICKY_ENTRIES {
                    // 按时间戳淘汰最旧的 25% 会话，避免整表清空导致活跃会话的 TTL 观测骤然断崖。
                    let mut oldest: Vec<((String, String), i64)> =
                        seen.iter().map(|(k, v)| (k.clone(), *v)).collect();
                    oldest.sort_by_key(|(_, ts)| *ts);
                    let evict_count = (oldest.len() / 4).max(1);
                    for (key, _) in oldest.into_iter().take(evict_count) {
                        seen.remove(&key);
                    }
                }
            }
            let prev = seen.insert((provider_id.to_string(), key.to_string()), now);
            prev.and_then(|ts| {
                let delta_ms = now.saturating_sub(ts);
                (1_000..=3_600_000)
                    .contains(&delta_ms)
                    .then_some((delta_ms / 1_000) as u64)
            })
        } else {
            None
        };

        if cached == 0 && input < 512 {
            return;
        }
        let mut stats = self
            .stats_by_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = stats.entry(provider_id.to_string()).or_default();
        if cached > 0 {
            entry.hits += 1;
            if let Some(gap) = gap_secs {
                entry.max_hit_gap_secs = Some(entry.max_hit_gap_secs.map_or(gap, |m| m.max(gap)));
            }
        } else {
            entry.misses += 1;
        }
    }

    pub fn snapshot(&self, provider_id: &str) -> CacheTtlMetrics {
        let stats = self
            .stats_by_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(entry) = stats.get(provider_id) else {
            return CacheTtlMetrics::default();
        };
        let total = entry.hits + entry.misses;
        let cache_hit_rate = if total > 0 {
            Some((entry.hits as f64) / (total as f64))
        } else {
            None
        };
        CacheTtlMetrics {
            cache_hit_rate,
            observed_cache_ttl_secs: entry.max_hit_gap_secs,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProviderRecentMetrics {
    pub requests: u64,
    pub success: u64,
    pub avg_ttft_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TelemetryCounters {
    pub total: u64,
    pub success: u64,
    pub failover: u64,
    pub failed: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Default)]
pub struct TelemetryStore {
    total: AtomicU64,
    success: AtomicU64,
    failover: AtomicU64,
    failed: AtomicU64,
    input_tokens: AtomicU64,
    output_tokens: AtomicU64,
    cached_tokens: AtomicU64,
    cost_micro_usd: AtomicU64,
    append_count: AtomicU64,
    persist_path: Option<PathBuf>,
    logs: Mutex<VecDeque<GatewayRequestRecord>>,
    /// 串行化 JSONL 追加、压缩重写与清空删除，避免并发压缩覆盖同时写入的新记录或在 Windows 触发共享冲突。
    io_lock: Mutex<()>,
}

impl TelemetryStore {
    /// 结合当前宿主的数据目录初始化可持久化日志存储；若无宿主目录（如单测）则退回纯内存模式。
    pub fn with_host_persistence() -> Self {
        let path = balancehub_core::host::data_dir_optional()
            .map(|dir| dir.join("gateway-requests.jsonl"));
        Self::with_persistence_path(path)
    }

    pub fn with_persistence_path(path: Option<PathBuf>) -> Self {
        let store = Self {
            persist_path: path.clone(),
            ..Self::default()
        };
        if let Some(file_path) = path {
            store.hydrate_from_disk(&file_path);
        }
        store
    }

    fn hydrate_from_disk(&self, path: &Path) {
        let Ok(file) = fs::File::open(path) else {
            return;
        };
        let reader = BufReader::new(file);
        let mut loaded = VecDeque::with_capacity(MAX_RECENT_LOGS);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(record) = serde_json::from_str::<GatewayRequestRecord>(trimmed) {
                loaded.push_front(record);
                while loaded.len() > MAX_RECENT_LOGS {
                    loaded.pop_back();
                }
            }
        }
        for record in &loaded {
            self.apply_counters(record);
        }
        let mut guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        *guard = loaded;
    }

    fn apply_counters(&self, record: &GatewayRequestRecord) {
        self.total.fetch_add(1, Ordering::Relaxed);
        if record.failover_count > 0 {
            self.failover.fetch_add(1, Ordering::Relaxed);
        }
        if (200..300).contains(&record.status_code) && record.error.is_none() {
            self.success.fetch_add(1, Ordering::Relaxed);
        } else {
            self.failed.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(tokens) = record.input_tokens {
            self.input_tokens.fetch_add(tokens, Ordering::Relaxed);
        }
        if let Some(tokens) = record.output_tokens {
            self.output_tokens.fetch_add(tokens, Ordering::Relaxed);
        }
        if let Some(tokens) = record.cached_tokens {
            self.cached_tokens.fetch_add(tokens, Ordering::Relaxed);
        }
        if let Some(cost) = record.estimated_cost_usd {
            if cost.is_finite() && cost > 0.0 {
                let micro = (cost * 1_000_000.0).round() as u64;
                self.cost_micro_usd.fetch_add(micro, Ordering::Relaxed);
            }
        }
    }

    pub fn record(&self, record: GatewayRequestRecord) {
        self.apply_counters(&record);

        if let Ok(payload) = serde_json::to_value(&record) {
            balancehub_core::host::try_emit("gateway-request", payload);
        }

        let compact_snapshot = {
            let mut guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
            guard.push_front(record.clone());
            while guard.len() > MAX_RECENT_LOGS {
                guard.pop_back();
            }
            let count = self.append_count.fetch_add(1, Ordering::Relaxed) + 1;
            if self.persist_path.is_some() && count.is_multiple_of(COMPACT_EVERY_APPENDS) {
                Some(guard.iter().rev().cloned().collect::<Vec<_>>())
            } else {
                None
            }
        };

        if let Some(path) = &self.persist_path {
            let _io_guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(all_records) = compact_snapshot {
                let _ = write_compacted_jsonl(path, &all_records);
            } else {
                let _ = append_jsonl_record(path, &record);
            }
        }
    }

    pub fn clear_logs(&self) {
        self.total.store(0, Ordering::Relaxed);
        self.success.store(0, Ordering::Relaxed);
        self.failover.store(0, Ordering::Relaxed);
        self.failed.store(0, Ordering::Relaxed);
        self.input_tokens.store(0, Ordering::Relaxed);
        self.output_tokens.store(0, Ordering::Relaxed);
        self.cached_tokens.store(0, Ordering::Relaxed);
        self.cost_micro_usd.store(0, Ordering::Relaxed);
        self.append_count.store(0, Ordering::Relaxed);
        {
            let mut guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
            guard.clear();
        }
        if let Some(path) = &self.persist_path {
            let _io_guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = fs::remove_file(path);
        }
    }

    pub fn counters(&self) -> TelemetryCounters {
        TelemetryCounters {
            total: self.total.load(Ordering::Relaxed),
            success: self.success.load(Ordering::Relaxed),
            failover: self.failover.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            input_tokens: self.input_tokens.load(Ordering::Relaxed),
            output_tokens: self.output_tokens.load(Ordering::Relaxed),
            cached_tokens: self.cached_tokens.load(Ordering::Relaxed),
            cost_usd: (self.cost_micro_usd.load(Ordering::Relaxed) as f64) / 1_000_000.0,
        }
    }

    pub fn recent(&self, limit: usize) -> Vec<GatewayRequestRecord> {
        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().take(limit.clamp(1, 500)).cloned().collect()
    }

    /// 统计指定时间窗口内各节点的请求数、成功数与平均首字延迟，用于实时健康矩阵展示。
    pub fn recent_provider_metrics(
        &self,
        window_ms: i64,
    ) -> HashMap<String, ProviderRecentMetrics> {
        let cutoff = (unix_millis() as i64).saturating_sub(window_ms.max(0));
        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        let mut acc: HashMap<String, (u64, u64, u64, u64)> = HashMap::new();
        for rec in guard.iter() {
            if rec.timestamp_ms < cutoff {
                continue;
            }
            let Some(ref pid) = rec.provider_id else {
                continue;
            };
            if pid.is_empty() {
                continue;
            }
            let ok = (200..300).contains(&rec.status_code) && rec.error.is_none();
            let entry = acc.entry(pid.clone()).or_insert((0, 0, 0, 0));
            entry.0 += 1;
            if ok {
                entry.1 += 1;
            }
            if let Some(ttft) = rec.ttft_ms {
                entry.2 = entry.2.saturating_add(ttft);
                entry.3 += 1;
            }
        }
        acc.into_iter()
            .map(|(pid, (requests, success, ttft_sum, ttft_cnt))| {
                let avg_ttft_ms = ttft_sum.checked_div(ttft_cnt);
                (
                    pid,
                    ProviderRecentMetrics {
                        requests,
                        success,
                        avg_ttft_ms,
                    },
                )
            })
            .collect()
    }

    /// 统计近 24 小时滚动窗口内的累计估算消费（USD），用于日消费预算护栏判断。
    /// 日志按请求完成顺序入队，长流式请求可能晚于更晚发起的短请求落盘，因此必须使用 `filter` 而非 `take_while`。
    pub fn rolling_24h_cost_usd(&self) -> f64 {
        let cutoff_ms = (unix_millis() as i64) - 24 * 3_600_000;
        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .filter(|rec| rec.timestamp_ms >= cutoff_ms)
            .filter_map(|rec| rec.estimated_cost_usd)
            .filter(|cost| cost.is_finite() && *cost > 0.0)
            .sum()
    }

    /// 按路由组 ID 汇总近 24 小时滚动窗口内的累计估算消费（USD），用于单组预算护栏与概览展示。
    pub fn rolling_24h_group_costs_usd(&self) -> HashMap<String, f64> {
        let cutoff_ms = (unix_millis() as i64) - 24 * 3_600_000;
        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        let mut by_group: HashMap<String, f64> = HashMap::new();
        for rec in guard.iter().filter(|rec| rec.timestamp_ms >= cutoff_ms) {
            let Some(ref gid) = rec.group_id else {
                continue;
            };
            if gid.is_empty() {
                continue;
            }
            let Some(cost) = rec.estimated_cost_usd else {
                continue;
            };
            if cost.is_finite() && cost > 0.0 {
                *by_group.entry(gid.clone()).or_insert(0.0) += cost;
            }
        }
        by_group
    }

    pub fn rolling_24h_group_cost_usd(&self, group_id: &str) -> f64 {
        if group_id.trim().is_empty() {
            return 0.0;
        }
        let cutoff_ms = (unix_millis() as i64) - 24 * 3_600_000;
        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .filter(|rec| rec.timestamp_ms >= cutoff_ms)
            .filter(|rec| rec.group_id.as_deref() == Some(group_id))
            .filter_map(|rec| rec.estimated_cost_usd)
            .filter(|cost| cost.is_finite() && *cost > 0.0)
            .sum()
    }

    /// 按时间窗口聚合并生成多维度统计报表（模型 / 中转站 / 路由组 / 时序趋势）。
    pub fn analytics(&self, window_hours: Option<u32>) -> GatewayAnalytics {
        let now_ms = unix_millis() as i64;
        let normalized_window = window_hours.filter(|hours| *hours > 0);
        let cutoff_ms = normalized_window.map(|hours| now_ms - (hours as i64) * 3_600_000);

        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        let records: Vec<&GatewayRequestRecord> = guard
            .iter()
            .filter(|rec| cutoff_ms.is_none_or(|cutoff| rec.timestamp_ms >= cutoff))
            .collect();

        let mut total_requests = 0u64;
        let mut success_requests = 0u64;
        let mut failover_requests = 0u64;
        let mut failed_requests = 0u64;
        let mut sticky_hit_requests = 0u64;
        let mut translated_requests = 0u64;
        let mut intent_offloaded_requests = 0u64;
        let mut total_input_tokens = 0u64;
        let mut total_output_tokens = 0u64;
        let mut total_cached_tokens = 0u64;
        let mut total_cost_usd = 0.0f64;
        let mut total_cache_saved_usd = 0.0f64;
        let mut total_latency_ms = 0u64;
        let mut latencies: Vec<u64> = Vec::with_capacity(records.len());

        let mut model_map: HashMap<String, BucketAcc> = HashMap::new();
        let mut provider_map: HashMap<String, BucketAcc> = HashMap::new();
        let mut group_map: HashMap<String, BucketAcc> = HashMap::new();

        for rec in &records {
            total_requests += 1;
            let ok = (200..300).contains(&rec.status_code) && rec.error.is_none();
            if ok {
                success_requests += 1;
            } else {
                failed_requests += 1;
            }
            if rec.failover_count > 0 {
                failover_requests += 1;
            }
            if rec.sticky_hit {
                sticky_hit_requests += 1;
            }
            if rec.translated {
                translated_requests += 1;
            }
            if rec.intent_offloaded {
                intent_offloaded_requests += 1;
            }
            let input = rec.input_tokens.unwrap_or(0);
            let output = rec.output_tokens.unwrap_or(0);
            let cached = rec.cached_tokens.unwrap_or(0);
            let cost = rec.estimated_cost_usd.unwrap_or(0.0);
            let cache_saved = rec.cache_saved_usd.unwrap_or(0.0);
            total_input_tokens = total_input_tokens.saturating_add(input);
            total_output_tokens = total_output_tokens.saturating_add(output);
            total_cached_tokens = total_cached_tokens.saturating_add(cached);
            if cost.is_finite() && cost > 0.0 {
                total_cost_usd += cost;
            }
            if cache_saved.is_finite() && cache_saved > 0.0 {
                total_cache_saved_usd += cache_saved;
            }
            total_latency_ms = total_latency_ms.saturating_add(rec.duration_ms);
            latencies.push(rec.duration_ms);

            let model_key = if rec.resolved_model.trim().is_empty() {
                rec.requested_model.clone()
            } else {
                rec.resolved_model.clone()
            };
            model_map
                .entry(model_key.clone())
                .or_insert_with(|| BucketAcc::new(model_key.clone(), model_key))
                .push(rec, ok, input, output, cached, cost);

            let prov_key = rec
                .provider_id
                .clone()
                .unwrap_or_else(|| "__unmatched__".to_string());
            let prov_label = rec
                .provider_name
                .clone()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "未命中节点".to_string());
            provider_map
                .entry(prov_key.clone())
                .or_insert_with(|| BucketAcc::new(prov_key, prov_label))
                .push(rec, ok, input, output, cached, cost);

            let group_key = rec
                .group_id
                .clone()
                .unwrap_or_else(|| "__default_pool__".to_string());
            let group_label = rec
                .group_name
                .clone()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "全局默认池".to_string());
            group_map
                .entry(group_key.clone())
                .or_insert_with(|| BucketAcc::new(group_key, group_label))
                .push(rec, ok, input, output, cached, cost);
        }

        let avg_latency_ms = total_latency_ms.checked_div(total_requests).unwrap_or(0);
        let p95_latency_ms = if latencies.is_empty() {
            0
        } else {
            latencies.sort_unstable();
            let idx = ((latencies.len() as f64) * 0.95).ceil() as usize;
            latencies[idx.saturating_sub(1).min(latencies.len() - 1)]
        };
        // `input_tokens` 已跨协议统一包含缓存读取与缓存写入，不应再与 `cached_tokens` 相加导致分母翻倍；
        // 使用 `.max(total_cached_tokens)` 兜底兼容极少数旧持久化记录。
        let cache_denom = total_input_tokens.max(total_cached_tokens);
        let cache_hit_rate = if cache_denom > 0 {
            ((total_cached_tokens as f64) / (cache_denom as f64)).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let hourly_series = build_time_series(&records, normalized_window, now_ms);

        GatewayAnalytics {
            window_hours: normalized_window,
            total_requests,
            success_requests,
            failover_requests,
            failed_requests,
            sticky_hit_requests,
            translated_requests,
            intent_offloaded_requests,
            total_input_tokens,
            total_output_tokens,
            total_cached_tokens,
            cache_hit_rate,
            total_cost_usd,
            total_cache_saved_usd,
            avg_latency_ms,
            p95_latency_ms,
            by_model: finalize_buckets(model_map),
            by_provider: finalize_buckets(provider_map),
            by_group: finalize_buckets(group_map),
            hourly_series,
        }
    }
}

struct BucketAcc {
    key: String,
    label: String,
    requests: u64,
    success_requests: u64,
    failover_requests: u64,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    cost_usd: f64,
    total_latency_ms: u64,
}

impl BucketAcc {
    fn new(key: String, label: String) -> Self {
        Self {
            key,
            label,
            requests: 0,
            success_requests: 0,
            failover_requests: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            cost_usd: 0.0,
            total_latency_ms: 0,
        }
    }

    fn push(
        &mut self,
        rec: &GatewayRequestRecord,
        ok: bool,
        input: u64,
        output: u64,
        cached: u64,
        cost: f64,
    ) {
        self.requests += 1;
        if ok {
            self.success_requests += 1;
        }
        if rec.failover_count > 0 {
            self.failover_requests += 1;
        }
        self.input_tokens = self.input_tokens.saturating_add(input);
        self.output_tokens = self.output_tokens.saturating_add(output);
        self.cached_tokens = self.cached_tokens.saturating_add(cached);
        if cost.is_finite() && cost > 0.0 {
            self.cost_usd += cost;
        }
        self.total_latency_ms = self.total_latency_ms.saturating_add(rec.duration_ms);
    }

    fn into_bucket(self) -> GatewayAnalyticsBucket {
        let avg_latency_ms = self
            .total_latency_ms
            .checked_div(self.requests)
            .unwrap_or(0);
        GatewayAnalyticsBucket {
            key: self.key,
            label: self.label,
            requests: self.requests,
            success_requests: self.success_requests,
            failover_requests: self.failover_requests,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cached_tokens: self.cached_tokens,
            cost_usd: self.cost_usd,
            avg_latency_ms,
        }
    }
}

fn finalize_buckets(map: HashMap<String, BucketAcc>) -> Vec<GatewayAnalyticsBucket> {
    let mut items: Vec<GatewayAnalyticsBucket> =
        map.into_values().map(BucketAcc::into_bucket).collect();
    items.sort_by(|left, right| {
        right
            .cost_usd
            .total_cmp(&left.cost_usd)
            .then_with(|| right.requests.cmp(&left.requests))
            .then_with(|| left.label.cmp(&right.label))
    });
    items.truncate(20);
    items
}

fn build_time_series(
    records: &[&GatewayRequestRecord],
    window_hours: Option<u32>,
    now_ms: i64,
) -> Vec<GatewayHourlyPoint> {
    let (bucket_ms, bucket_count): (i64, usize) = match window_hours {
        Some(h) if h <= 24 => (3_600_000, h.max(1) as usize),
        Some(h) if h <= 48 => (2 * 3_600_000, (h as usize).div_ceil(2)),
        Some(h) => (24 * 3_600_000, ((h as usize).div_ceil(24)).clamp(1, 30)),
        None => (24 * 3_600_000, 14),
    };

    let aligned_end = (now_ms / bucket_ms) * bucket_ms;
    let start_ms = aligned_end - ((bucket_count as i64) - 1) * bucket_ms;

    let mut points: Vec<GatewayHourlyPoint> = (0..bucket_count)
        .map(|idx| GatewayHourlyPoint {
            bucket_start_ms: start_ms + (idx as i64) * bucket_ms,
            label: String::new(),
            requests: 0,
            failed_requests: 0,
            tokens: 0,
            cost_usd: 0.0,
        })
        .collect();

    for rec in records {
        if rec.timestamp_ms < start_ms {
            continue;
        }
        let idx = ((rec.timestamp_ms - start_ms) / bucket_ms) as usize;
        if let Some(point) = points.get_mut(idx) {
            point.requests += 1;
            let ok = (200..300).contains(&rec.status_code) && rec.error.is_none();
            if !ok {
                point.failed_requests += 1;
            }
            let tokens = rec
                .input_tokens
                .unwrap_or(0)
                .saturating_add(rec.output_tokens.unwrap_or(0));
            point.tokens = point.tokens.saturating_add(tokens);
            if let Some(cost) = rec.estimated_cost_usd {
                if cost.is_finite() && cost > 0.0 {
                    point.cost_usd += cost;
                }
            }
        }
    }

    points
}

fn append_jsonl_record(path: &Path, record: &GatewayRequestRecord) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let line = serde_json::to_string(record).map_err(|e| e.to_string())?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

fn write_compacted_jsonl(path: &Path, records: &[GatewayRequestRecord]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("jsonl.tmp");
    let write_res = (|| -> Result<(), String> {
        let mut file = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        for rec in records {
            if let Ok(line) = serde_json::to_string(rec) {
                writeln!(file, "{line}").map_err(|e| e.to_string())?;
            }
        }
        file.flush().map_err(|e| e.to_string())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(first_err) = fs::rename(&tmp, path) {
        // Windows 上目标文件已存在时 `fs::rename` 可能失败，在已持有 `io_lock` 的前提下先删再换。
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(second_err) = fs::rename(&tmp, path) {
                let _ = fs::remove_file(&tmp);
                return Err(second_err.to_string());
            }
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
        return Err(first_err.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_escalates_across_expiry_and_resets_on_success() {
        let store = CooldownStore::default();
        let t0 = 1_700_000_000_000i64;

        // 1. 首次失败：1x (30s)
        store.insert_failure_at("p1".to_string(), 30, "502".to_string(), t0, false);
        {
            let guard = store.entries.lock().unwrap();
            let e = guard.get("p1").unwrap();
            assert_eq!(e.consecutive, 1);
            assert_eq!(e.until_ms - t0, 30_000);
        }

        // 2. 冷却到期后（t0 + 35s）再次失败：应保持退避阶梯升至 2x (60s)
        let t1 = t0 + 35_000;
        store.insert_failure_at("p1".to_string(), 30, "502".to_string(), t1, false);
        {
            let guard = store.entries.lock().unwrap();
            let e = guard.get("p1").unwrap();
            assert_eq!(e.consecutive, 2);
            assert_eq!(e.until_ms - t1, 60_000);
        }

        // 3. 再次到期后（t1 + 65s）继续失败：升至上限 4x (120s)
        let t2 = t1 + 65_000;
        store.insert_failure_at("p1".to_string(), 30, "502".to_string(), t2, false);
        {
            let guard = store.entries.lock().unwrap();
            let e = guard.get("p1").unwrap();
            assert_eq!(e.consecutive, 3);
            assert_eq!(e.until_ms - t2, 120_000);
        }

        // 4. 精确 Retry-After 冷却不应二次翻倍
        let t3 = t2 + 130_000;
        store.insert_failure_at("p1".to_string(), 15, "429".to_string(), t3, true);
        {
            let guard = store.entries.lock().unwrap();
            let e = guard.get("p1").unwrap();
            assert_eq!(e.until_ms - t3, 15_000);
        }

        // 5. 节点恢复成功后清空退避计数
        store.record_success("p1", None);
        let t4 = t3 + 20_000;
        store.insert_failure_at("p1".to_string(), 30, "502".to_string(), t4, false);
        {
            let guard = store.entries.lock().unwrap();
            let e = guard.get("p1").unwrap();
            assert_eq!(e.consecutive, 1);
            assert_eq!(e.until_ms - t4, 30_000);
        }
    }

    fn sample_record(
        id: &str,
        timestamp_ms: i64,
        group_id: Option<&str>,
        input_tokens: u64,
        cached_tokens: u64,
        cost_usd: f64,
    ) -> GatewayRequestRecord {
        GatewayRequestRecord {
            id: id.to_string(),
            timestamp_ms,
            protocol: "openai_chat".to_string(),
            requested_model: "gpt-4o".to_string(),
            resolved_model: "gpt-4o".to_string(),
            group_id: group_id.map(str::to_string),
            group_name: group_id.map(|g| format!("组-{g}")),
            provider_id: Some("p1".to_string()),
            provider_name: Some("节点一".to_string()),
            status_code: 200,
            ttft_ms: Some(120),
            duration_ms: 420,
            failover_count: 0,
            failover_chain: Vec::new(),
            stream: true,
            translated: false,
            sticky_hit: true,
            intent_offloaded: false,
            input_tokens: Some(input_tokens),
            output_tokens: Some(100),
            cached_tokens: Some(cached_tokens),
            estimated_cost_usd: Some(cost_usd),
            cache_saved_usd: Some(0.01),
            error: None,
        }
    }

    #[test]
    fn analytics_cache_hit_rate_and_out_of_order_24h_budget_are_accurate() {
        let now = unix_millis() as i64;
        let store = TelemetryStore::default();

        // 先写入一条 24 小时内的正常消费记录（80% 缓存命中：8000 / 10000，不应被算成 8000 / 18000）。
        store.record(sample_record(
            "recent-1",
            now - 60_000,
            Some("grp-a"),
            10_000,
            8_000,
            1.25,
        ));
        // 再模拟一条“更早发起（超过 24h 前）但晚完成”的长流式请求，落盘在队首；
        // 不应把 `rolling_24h_*` 短路成 0。
        store.record(sample_record(
            "stale-late-finish",
            now - 25 * 3_600_000,
            Some("grp-a"),
            1_000,
            0,
            9.99,
        ));

        let global_24h = store.rolling_24h_cost_usd();
        assert!(
            (global_24h - 1.25).abs() < 1e-6,
            "stale record at queue front must not short-circuit 24h rolling cost: {global_24h}"
        );
        let group_24h = store.rolling_24h_group_cost_usd("grp-a");
        assert!((group_24h - 1.25).abs() < 1e-6);
        let group_map = store.rolling_24h_group_costs_usd();
        assert!((group_map.get("grp-a").copied().unwrap_or(0.0) - 1.25).abs() < 1e-6);

        let analytics = store.analytics(Some(24));
        assert_eq!(analytics.total_requests, 1);
        assert!(
            (analytics.cache_hit_rate - 0.8).abs() < 1e-6,
            "expected 80% cache hit rate (8000/10000), got {}",
            analytics.cache_hit_rate
        );
    }

    #[test]
    fn cache_ttl_tracker_evicts_oldest_quarter_instead_of_clearing_all_sessions() {
        let tracker = CacheTtlTracker::default();
        let now = unix_millis() as i64;
        {
            let mut seen = tracker.last_seen_by_session.lock().unwrap();
            for idx in 0..MAX_STICKY_ENTRIES {
                // 全部在近 1 小时内活跃，但时间戳单调递增。
                seen.insert(
                    ("p1".to_string(), format!("sess-{idx:04}")),
                    now - ((MAX_STICKY_ENTRIES - idx) as i64) * 1000,
                );
            }
        }

        // 触发一次新会话观测，应仅淘汰最旧 25% 而保留最新会话。
        tracker.observe("p1", Some("sess-new"), Some(2000), Some(1500));
        let seen = tracker.last_seen_by_session.lock().unwrap();
        assert!(
            seen.len() >= (MAX_STICKY_ENTRIES * 3) / 4,
            "expected partial eviction retaining >=75% sessions, got {}",
            seen.len()
        );
        assert!(!seen.contains_key(&("p1".to_string(), "sess-0000".to_string())));
        assert!(seen.contains_key(&(
            "p1".to_string(),
            format!("sess-{:04}", MAX_STICKY_ENTRIES - 1)
        )));
    }

    #[test]
    fn telemetry_compaction_and_reload_preserve_recent_records() {
        let dir = std::env::temp_dir().join(format!(
            "balancehub-telemetry-test-{}-{}",
            std::process::id(),
            unix_millis()
        ));
        let path = dir.join("gateway-requests.jsonl");
        let now = unix_millis() as i64;
        {
            let store = TelemetryStore::with_persistence_path(Some(path.clone()));
            store.record(sample_record("r1", now - 2000, Some("g1"), 1000, 500, 0.2));
            store.record(sample_record("r2", now - 1000, Some("g1"), 2000, 1000, 0.4));
            let snapshot = store.recent(10);
            let ordered: Vec<_> = snapshot.into_iter().rev().collect();
            write_compacted_jsonl(&path, &ordered).expect("compaction succeeds");
        }
        let reloaded = TelemetryStore::with_persistence_path(Some(path.clone()));
        let recent = reloaded.recent(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].id, "r2");
        assert_eq!(recent[1].id, "r1");
        reloaded.clear_logs();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
