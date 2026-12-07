//! 主地址与备用地址的有序候选与持久健康状态。
//!
//! 请求 URL 以主地址为前缀时，连接失败或 5xx 会按顺序改用下一个地址重发；
//! 落在其他来源的请求（OAuth 厂商接口、公告原文链接、下载地址）不参与回退。

use crate::{models::Provider, util::unix_secs};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex as StdMutex, OnceLock},
};

/// 主地址失败后保持备用的时长。到期后新的操作重新从主地址开始，避免主地址
/// 恢复后因为一张过期的失败记录永远停留在备用地址上。
const PRIMARY_RETRY_SECS: u64 = 10 * 60;

/// 主地址与备用地址的有序候选。
#[derive(Debug, Clone, Default)]
pub(super) struct EndpointFailover {
    provider_id: String,
    /// 规范化后的请求前缀，`[0]` 是主地址，其余按用户填写的顺序排列。
    pub(super) bases: Arc<[String]>,
}

/// 某个中转站最近一次回退到的备用地址。它不是用户配置，但需要跨重启保留：
/// 刚切到备用地址就重启时，卡片仍然知道当前生效的是哪个地址，下一轮请求也
/// 不会立刻再撞一次刚失败的主地址。超过 `PRIMARY_RETRY_SECS` 后自然失效。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EndpointHealth {
    pub(super) base: String,
    pub(super) switched_at: u64,
}

const ENDPOINT_HEALTH_FILE: &str = "endpoint-health.json";
const ENDPOINT_HEALTH_MAX_BYTES: usize = 64 * 1024;

fn endpoint_health_path() -> Option<PathBuf> {
    crate::host::data_dir_optional().map(|directory| directory.join(ENDPOINT_HEALTH_FILE))
}

fn load_endpoint_health() -> HashMap<String, EndpointHealth> {
    let Some(path) = endpoint_health_path() else {
        return HashMap::new();
    };
    if !path.exists() {
        return HashMap::new();
    }
    let text = match crate::util::read_text_file_limited(
        &path,
        ENDPOINT_HEALTH_MAX_BYTES,
        "读取备用地址状态",
    ) {
        Ok(text) => text,
        Err(error) => {
            log::warn!("{error}；本次启动从主地址重新探测");
            return HashMap::new();
        }
    };
    match serde_json::from_str(&text) {
        Ok(health) => health,
        Err(error) => {
            log::warn!("备用地址状态格式无效，已忽略：{error}");
            HashMap::new()
        }
    }
}

fn save_endpoint_health(health: &HashMap<String, EndpointHealth>) {
    let Some(path) = endpoint_health_path() else {
        return;
    };
    if let Err(error) = crate::util::cache::write(&path, health) {
        log::warn!("保存备用地址状态失败：{error}");
    }
}

pub(super) fn endpoint_health() -> &'static StdMutex<HashMap<String, EndpointHealth>> {
    static HEALTH: OnceLock<StdMutex<HashMap<String, EndpointHealth>>> = OnceLock::new();
    HEALTH.get_or_init(|| StdMutex::new(load_endpoint_health()))
}

/// 卡片展示用的备用地址读数：当前生效的是第几个备用地址、地址原文和切换时间。
pub struct ActiveBackup {
    pub backup_url: String,
    pub backup_index: usize,
    pub switched_at: u64,
}

/// 最近一次实际生效的备用地址。主地址正常时没有记录，卡片因此不会多写一句。
pub fn active_backup(provider: &Provider) -> Option<ActiveBackup> {
    let health = endpoint_health().lock().ok()?;
    let entry = health.get(&provider.identity.id)?;
    // 超过重试窗口后下一次请求已经重新从主地址开始，卡片不能继续显示
    // 「备用地址生效」。
    if unix_secs().saturating_sub(entry.switched_at) > PRIMARY_RETRY_SECS {
        return None;
    }
    let (position, raw) = provider
        .identity
        .backup_urls
        .iter()
        .enumerate()
        .find(|(_, raw)| normalized_endpoint(raw).as_deref() == Some(entry.base.as_str()))?;
    Some(ActiveBackup {
        backup_url: raw.clone(),
        backup_index: position + 1,
        switched_at: entry.switched_at,
    })
}

/// 请求前缀与适配器拼接 URL 的写法保持一致：去掉首尾空白和结尾斜杠，再按
/// URL 规范统一大小写与默认路径，避免把同一个地址当成两个候选。
fn normalized_endpoint(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let url = Url::parse(text).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.username() != "" || url.password().is_some()
    {
        return None;
    }
    let normalized = url.as_str().trim_end_matches('/');
    (!normalized.is_empty()).then(|| normalized.to_string())
}

impl EndpointFailover {
    pub(super) fn new(provider: &Provider) -> Self {
        let mut bases = Vec::with_capacity(provider.identity.backup_urls.len() + 1);
        if let Some(primary) = normalized_endpoint(&provider.identity.base_url) {
            bases.push(primary);
        }
        for raw in &provider.identity.backup_urls {
            let Some(base) = normalized_endpoint(raw) else {
                continue;
            };
            // 主地址为空时第一个备用地址就是唯一候选；重复项只保留一次。
            if bases.contains(&base) {
                continue;
            }
            bases.push(base);
        }
        Self {
            provider_id: provider.identity.id.clone(),
            bases: bases.into(),
        }
    }

    pub(super) fn has_candidates(&self) -> bool {
        self.bases.len() > 1
    }

    /// 请求地址相对主地址的后半段；落在主地址之外时返回 `None`。
    pub(super) fn relative<'a>(&self, url: &'a Url) -> Option<&'a str> {
        let primary = self.bases.first()?;
        let rest = url.as_str().strip_prefix(primary.as_str())?;
        (rest.is_empty() || rest.starts_with('/')).then_some(rest)
    }

    /// 本次操作首先尝试的候选。记录超过 `PRIMARY_RETRY_SECS` 后重新从主地址
    /// 开始，让恢复的主地址有机会被重新用上。
    fn preferred(&self) -> usize {
        let Ok(health) = endpoint_health().lock() else {
            return 0;
        };
        let Some(entry) = health.get(&self.provider_id) else {
            return 0;
        };
        if unix_secs().saturating_sub(entry.switched_at) > PRIMARY_RETRY_SECS {
            return 0;
        }
        self.bases
            .iter()
            .position(|base| base == &entry.base)
            .unwrap_or(0)
    }

    /// 尝试顺序：从当前生效的候选开始；备用地址生效期间不再回到主地址——
    /// 它刚失败过，同一轮操作里再试只是多等一次超时。
    pub(super) fn order(&self) -> Vec<usize> {
        let preferred = self.preferred().min(self.bases.len().saturating_sub(1));
        if preferred == 0 {
            return (0..self.bases.len()).collect();
        }
        (preferred..self.bases.len()).chain(1..preferred).collect()
    }

    pub(super) fn record(&self, index: usize) {
        if !self.has_candidates() {
            return;
        }
        let Ok(mut health) = endpoint_health().lock() else {
            return;
        };
        let now = unix_secs();
        // 顺手清掉已经失效的记录，避免文件里留下永远不会再被读取的地址。
        let before = health.len();
        health.retain(|_, entry| now.saturating_sub(entry.switched_at) <= PRIMARY_RETRY_SECS);
        let pruned = health.len() != before;
        if index == 0 {
            if pruned || health.remove(&self.provider_id).is_some() {
                save_endpoint_health(&health);
            }
            return;
        }
        let base = self.bases[index].clone();
        // 一直使用同一个备用地址时不刷新切换时间：提示的是「什么时候切的」。
        if health
            .get(&self.provider_id)
            .is_some_and(|entry| entry.base == base)
        {
            if pruned {
                save_endpoint_health(&health);
            }
            return;
        }
        health.insert(
            self.provider_id.clone(),
            EndpointHealth {
                base,
                switched_at: now,
            },
        );
        save_endpoint_health(&health);
    }
}
