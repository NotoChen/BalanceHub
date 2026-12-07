use balancehub_core::{
    models::{GatewayCooldownInfo, GatewayRequestRecord},
    util::unix_millis,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

const MAX_RECENT_LOGS: usize = 120;

#[derive(Debug, Clone)]
struct CooldownEntry {
    until_ms: i64,
    reason: String,
    consecutive: u32,
}

#[derive(Default)]
pub struct CooldownStore {
    entries: Mutex<HashMap<String, CooldownEntry>>,
}

impl CooldownStore {
    pub fn record_failure(&self, provider_id: &str, base_secs: u64, reason: String) {
        let now = unix_millis() as i64;
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let consecutive = guard
            .get(provider_id)
            .filter(|entry| entry.until_ms > now)
            .map(|entry| entry.consecutive.saturating_add(1))
            .unwrap_or(1);
        // 轻量指数退避（1x -> 2x -> 4x，上限 15 分钟），避免故障节点被反复打爆。
        let multiplier = 1u64 << (consecutive.saturating_sub(1).min(2));
        let secs = base_secs.saturating_mul(multiplier).min(900);
        guard.insert(
            provider_id.to_string(),
            CooldownEntry {
                until_ms: now + (secs as i64) * 1000,
                reason,
                consecutive,
            },
        );
    }

    pub fn record_success(&self, provider_id: &str) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(provider_id);
    }

    pub fn remaining_ms(&self, provider_id: &str) -> Option<i64> {
        let now = unix_millis() as i64;
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(provider_id)
            .filter(|entry| entry.until_ms > now)
            .map(|entry| entry.until_ms - now)
    }

    pub fn clear_all(&self) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    pub fn snapshot(&self, provider_names: &HashMap<String, String>) -> Vec<GatewayCooldownInfo> {
        let now = unix_millis() as i64;
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, entry| entry.until_ms > now);
        let mut result: Vec<GatewayCooldownInfo> = guard
            .iter()
            .map(|(provider_id, entry)| GatewayCooldownInfo {
                provider_id: provider_id.clone(),
                provider_name: provider_names
                    .get(provider_id)
                    .cloned()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| provider_id.clone()),
                reason: entry.reason.clone(),
                remaining_secs: ((entry.until_ms - now).max(0) as u64).div_ceil(1000),
                until_ms: entry.until_ms,
            })
            .collect();
        result.sort_by_key(|item| item.until_ms);
        result
    }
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
    logs: Mutex<VecDeque<GatewayRequestRecord>>,
}

impl TelemetryStore {
    pub fn record(&self, record: GatewayRequestRecord) {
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

        if let Ok(payload) = serde_json::to_value(&record) {
            balancehub_core::host::try_emit("gateway-request", payload);
        }

        let mut guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_front(record);
        while guard.len() > MAX_RECENT_LOGS {
            guard.pop_back();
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
            cost_usd: self.cost_micro_usd.load(Ordering::Relaxed) as f64 / 1_000_000.0,
        }
    }

    pub fn recent(&self, limit: usize) -> Vec<GatewayRequestRecord> {
        let guard = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .take(limit.min(MAX_RECENT_LOGS))
            .cloned()
            .collect()
    }
}
