use balancehub_core::models::{
    AppData, GatewayConfig, GatewayMember, GatewayRoutingGroup, GatewayRoutingStrategy,
    GatewayUpstreamProtocol, Provider, ProviderStatus,
};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::telemetry::{ConcurrencyTracker, CooldownStore, RpmTracker};

#[derive(Debug, Clone)]
pub struct RoutedCandidate {
    pub provider: Provider,
    pub api_key_local_id: Option<String>,
    pub target_model: String,
    pub upstream_protocol: GatewayUpstreamProtocol,
    pub weight: u16,
    pub max_concurrency: u16,
    pub active_in_flight: usize,
    pub max_rpm: u32,
    pub current_rpm: usize,
    pub cooled_remaining_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct RoutingPlan {
    pub requested_model: String,
    pub resolved_model: String,
    pub group_id: Option<String>,
    pub group_name: Option<String>,
    pub strategy: GatewayRoutingStrategy,
    pub sticky_hit: bool,
    pub candidates: Vec<RoutedCandidate>,
}

/// 匹配模型规则：支持 `*` 全匹配、前缀/后缀/中缀及多通配符（如 `claude-*`、`*-mini`、`*codex*`、`claude-*-4-*`）与大小写不敏感精确匹配。
pub fn matches_model_pattern(pattern: &str, model: &str) -> bool {
    let pat = pattern.trim().to_ascii_lowercase();
    let target = model.trim().to_ascii_lowercase();
    if pat.is_empty() {
        return false;
    }
    if pat == "*" {
        return true;
    }
    if !pat.contains('*') {
        return pat == target;
    }
    glob_match(pat.as_bytes(), target.as_bytes())
}

fn glob_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx: usize = 0;

    while t < text.len() {
        if p < pat.len() && pat[p] == text[t] {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star_idx = Some(p);
            match_idx = t;
            p += 1;
        } else if let Some(star) = star_idx {
            p = star + 1;
            match_idx += 1;
            t = match_idx;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == b'*' {
        p += 1;
    }
    p == pat.len()
}

pub fn resolve_model_alias(config: &GatewayConfig, requested_model: &str) -> String {
    let trimmed = requested_model.trim();
    for alias in &config.model_aliases {
        if alias.from.eq_ignore_ascii_case(trimmed) && !alias.to.trim().is_empty() {
            return alias.to.trim().to_string();
        }
    }
    trimmed.to_string()
}

pub fn provider_has_usable_credential(provider: &Provider, api_key_local_id: Option<&str>) -> bool {
    if let Some(local_id) = api_key_local_id {
        if provider
            .auth
            .api_key_options
            .iter()
            .any(|opt| opt.local_id == local_id && opt.key_available && !opt.key.trim().is_empty())
        {
            return true;
        }
    }
    if !provider.auth.api_key.trim().is_empty() {
        return true;
    }
    if provider
        .auth
        .api_key_options
        .iter()
        .any(|opt| opt.key_available && !opt.key.trim().is_empty())
    {
        return true;
    }
    if provider.auth.oauth.is_some() && !provider.auth.access_token.trim().is_empty() {
        return true;
    }
    false
}

pub fn provider_is_zero_balance(provider: &Provider) -> bool {
    if let Some(exhausted) = provider.quota.windows_exhausted() {
        return exhausted;
    }
    provider.quota.known && !provider.quota.unlimited && provider.quota.available <= 0.0
}

fn provider_health_score(provider: &Provider, model: &str) -> i64 {
    let mut score: i64 = 1000;
    match provider.runtime.status {
        ProviderStatus::Ok => score += 200,
        ProviderStatus::Syncing => score += 50,
        ProviderStatus::Warning => score -= 120,
        ProviderStatus::Error => score -= 600,
    }
    if provider.runtime.credential_rejected {
        score -= 800;
    }
    score -= (provider.runtime.consecutive_failures as i64) * 150;
    if let Some(perf) = provider.capabilities.performance.models.get(model) {
        if let Some(rate) = perf.success_rate {
            score += (rate * 3.0) as i64;
        }
        if let Some(latency_ms) = perf.avg_latency_ms {
            score -= (latency_ms / 50.0) as i64;
        }
    }
    if provider
        .capabilities
        .available_models
        .iter()
        .any(|item| item.eq_ignore_ascii_case(model))
    {
        score += 180;
    }
    score
}

/// 借鉴 Magpie `pace`（单位小时待消耗配额速率）计算节点临期窗口的最高消耗紧迫度：
/// `remaining_ratio / max(hours_until_reset, 0.25)`。
/// 剩余比例越大且距重置越近，紧迫度越高，既避免大额窗口临期浪费，也避免去硬挤所剩无几的窗口。
fn provider_window_burn_pace(provider: &Provider, now_secs: i64) -> Option<f64> {
    let mut best_pace: Option<f64> = None;
    for w in &provider.quota.windows {
        let Some(reset_at) = w.resets_at else {
            continue;
        };
        if reset_at <= now_secs {
            continue;
        }
        let used_pct = w.percent().unwrap_or(0.0);
        if used_pct >= 99.5 {
            continue;
        }
        let remaining_ratio = ((100.0 - used_pct) / 100.0).clamp(0.005, 1.0);
        let hours_left = ((reset_at - now_secs) as f64 / 3600.0).max(0.25);
        let pace = remaining_ratio / hours_left;
        best_pace = Some(best_pace.map_or(pace, |prev| prev.max(pace)));
    }
    if let Some(sub) = provider.capabilities.subscription.as_ref() {
        for w in &sub.windows {
            let Some(reset_at) = w.reset_at else {
                continue;
            };
            if reset_at <= now_secs {
                continue;
            }
            let used_pct = w.pressure().unwrap_or(0.0);
            if used_pct >= 99.5 {
                continue;
            }
            let remaining_ratio = ((100.0 - used_pct) / 100.0).clamp(0.005, 1.0);
            let hours_left = ((reset_at - now_secs) as f64 / 3600.0).max(0.25);
            let pace = remaining_ratio / hours_left;
            best_pace = Some(best_pace.map_or(pace, |prev| prev.max(pace)));
        }
    }
    best_pace
}

fn drain_priority_rank(provider: &Provider, now_secs: i64) -> (u8, f64) {
    // 借鉴 Magpie Pace-Drain（Use Before Expiry + 每小时剩余配额速率）：
    // 0) 有临期重置且仍有余量的订阅/OAuth 窗口：按 `remaining_ratio / hours_left` 降序（取负值升序），
    //    先烧即将过期且余量充沛的窗口避免配额清零浪费；
    // 1) 已知有限正余额钱包：按余额升序，先清零星小额站；
    // 2) 未知余额；3) 无限额主力池留作兜底。
    if let Some(pace) = provider_window_burn_pace(provider, now_secs) {
        return (0, -pace);
    }
    if provider.quota.unlimited {
        (3, f64::INFINITY)
    } else if provider.quota.known && provider.quota.available > 0.0 {
        (1, provider.quota.available)
    } else {
        (2, f64::INFINITY)
    }
}

/// 借鉴 Magpie `group/<group_id>` 语法：允许只能配置单一 Base URL 的客户端通过 model 字段
/// 指定路由组，支持 `group/<group_id>/<actual_model>` 或 `group/<group_id>`。
/// 仅当 `<group_id>` 确实命中当前已启用且含成员的路由组时才会剥离前缀，避免误伤原生带斜杠的模型名。
pub fn parse_model_group_prefix<'a>(
    config: &GatewayConfig,
    requested_model: &'a str,
) -> (Option<&'a str>, &'a str) {
    let trimmed = requested_model.trim();
    let Some(rest) = trimmed
        .strip_prefix("group/")
        .or_else(|| trimmed.strip_prefix("GROUP/"))
    else {
        return (None, trimmed);
    };
    let (candidate_id, model_tail) = match rest.split_once('/') {
        Some((id, tail)) => (id.trim(), tail.trim()),
        None => (rest.trim(), ""),
    };
    if candidate_id.is_empty() {
        return (None, trimmed);
    }
    let matched_enabled = config
        .routing_groups
        .iter()
        .any(|g| g.enabled && !g.members.is_empty() && g.id == candidate_id);
    if !matched_enabled {
        return (None, trimmed);
    }
    let stripped = if model_tail.is_empty() {
        trimmed
    } else {
        model_tail
    };
    (Some(candidate_id), stripped)
}

/// 计算典型 Agent 轮次（10K 输入 + 1.5K 输出，含缓存读取折扣）的可比美元成本，
/// 统一可比按量计费与按次计费（`per_request`），避免按次低价站落入 `INFINITY` 垫底。
fn provider_model_price_rank(provider: &Provider, model: &str) -> f64 {
    if let Some(price) = provider.capabilities.pricing.model(model) {
        if let Some(per_req) = price.per_request.filter(|p| p.is_finite() && *p > 0.0) {
            return per_req;
        }
        let input = price.input.unwrap_or(0.0);
        let output = price.output.unwrap_or(0.0);
        if input > 0.0 || output > 0.0 {
            let eff_input = match price.cache_read.filter(|c| c.is_finite() && *c >= 0.0) {
                Some(cache_read) => 0.5 * input + 0.5 * cache_read,
                None => input,
            };
            return eff_input * 0.01 + output * 0.0015;
        }
    }
    f64::INFINITY
}

fn model_pattern_specificity(pattern: &str) -> (u8, usize) {
    let trimmed = pattern.trim();
    if trimmed == "*" {
        return (0, 0);
    }
    if !trimmed.contains('*') {
        return (2, trimmed.len());
    }
    let literal_len = trimmed.bytes().filter(|&b| b != b'*').count();
    (1, literal_len)
}

fn match_routing_group<'a>(
    config: &'a GatewayConfig,
    resolved_model: &str,
    forced_group_id: Option<&str>,
) -> Option<&'a GatewayRoutingGroup> {
    // 0. 若请求来自 `/g/{group_id}/v1/...` 分组专属端点或 `group/<id>` 前缀，严格锁定该路由组。
    if let Some(forced_id) = forced_group_id.map(str::trim).filter(|s| !s.is_empty()) {
        return config
            .routing_groups
            .iter()
            .find(|g| g.enabled && g.id == forced_id && !g.members.is_empty());
    }
    // 1. 按匹配特异度择优命中启用路由组：精确模型名 > 更长字面量通配（如 `claude-opus-*` > `claude-*`）> 纯 `*`。
    let mut best_match: Option<((u8, usize), &'a GatewayRoutingGroup)> = None;
    for group in &config.routing_groups {
        if !group.enabled || group.members.is_empty() {
            continue;
        }
        for pattern in &group.model_patterns {
            if matches_model_pattern(pattern, resolved_model) {
                let spec = model_pattern_specificity(pattern);
                let is_better = best_match
                    .as_ref()
                    .is_none_or(|(best_spec, _)| spec > *best_spec);
                if is_better {
                    best_match = Some((spec, group));
                }
            }
        }
    }
    if let Some((_, group)) = best_match {
        return Some(group);
    }
    // 2. 回落到用户指定的默认路由组。
    if let Some(default_id) = config.default_group_id.as_deref() {
        if let Some(group) = config
            .routing_groups
            .iter()
            .find(|g| g.enabled && g.id == default_id && !g.members.is_empty())
        {
            return Some(group);
        }
    }
    None
}

struct RawCandidateMember {
    provider: Provider,
    api_key_local_id: Option<String>,
    target_model: String,
    upstream_protocol: GatewayUpstreamProtocol,
    weight: u16,
    max_concurrency: u16,
    max_rpm: u32,
}

struct MatchedPool {
    group_id: Option<String>,
    group_name: Option<String>,
    strategy: GatewayRoutingStrategy,
    members: Vec<RawCandidateMember>,
}

/// 无副作用预演路由链路（不推进轮询计数器）。
pub fn preview_candidates(
    data: &AppData,
    requested_model: &str,
    cooldowns: &CooldownStore,
    concurrency: Option<&ConcurrencyTracker>,
    rpm: Option<&RpmTracker>,
) -> RoutingPlan {
    let dummy_rr = AtomicU64::new(0);
    select_candidates(
        data,
        requested_model,
        cooldowns,
        concurrency,
        rpm,
        &dummy_rr,
        None,
        None,
    )
}

/// 根据当前中转站池、路由组策略、余额、冷却表、在途并发、RPM 限流与粘性会话偏好计算有序候选链路。
#[allow(clippy::too_many_arguments)]
pub fn select_candidates(
    data: &AppData,
    requested_model: &str,
    cooldowns: &CooldownStore,
    concurrency: Option<&ConcurrencyTracker>,
    rpm: Option<&RpmTracker>,
    rr_counter: &AtomicU64,
    sticky_provider_id: Option<&str>,
    forced_group_id: Option<&str>,
) -> RoutingPlan {
    let config = &data.settings.gateway;
    let (model_group_hint, stripped_model) = parse_model_group_prefix(config, requested_model);
    let effective_forced_group = forced_group_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(model_group_hint);
    let resolved_model = resolve_model_alias(config, stripped_model);
    let matched_group = match_routing_group(config, &resolved_model, effective_forced_group);

    let pool = if let Some(group) = matched_group {
        let is_bare_group_virtual_model = model_group_hint.is_some()
            && stripped_model.eq_ignore_ascii_case(requested_model.trim());
        let group_concrete_fallback = if is_bare_group_virtual_model {
            group
                .model_patterns
                .iter()
                .map(|p| p.trim())
                .find(|p| !p.is_empty() && !p.contains('*'))
                .map(str::to_string)
        } else {
            None
        };
        let members = group
            .members
            .iter()
            .filter(|member| member.enabled)
            .filter_map(|member: &GatewayMember| {
                let provider = data
                    .providers
                    .iter()
                    .find(|p| p.identity.id == member.provider_id)?;
                if !provider.runtime.enabled {
                    return None;
                }
                if provider.identity.base_url.trim().is_empty() {
                    return None;
                }
                if !provider_has_usable_credential(provider, member.api_key_local_id.as_deref()) {
                    return None;
                }
                if config.failover.skip_zero_balance && provider_is_zero_balance(provider) {
                    return None;
                }
                let target_model = member
                    .model_override
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| group_concrete_fallback.clone())
                    .unwrap_or_else(|| resolved_model.clone());
                Some(RawCandidateMember {
                    provider: provider.clone(),
                    api_key_local_id: member.api_key_local_id.clone(),
                    target_model,
                    upstream_protocol: member.upstream_protocol,
                    weight: member.weight.clamp(1, 100),
                    max_concurrency: member.max_concurrency,
                    max_rpm: member.max_rpm,
                })
            })
            .collect();
        MatchedPool {
            group_id: Some(group.id.clone()),
            group_name: Some(group.name.clone()),
            strategy: group.strategy,
            members,
        }
    } else if effective_forced_group.is_some() {
        // 显式指定 `/g/{group_id}/...` 但目标路由组不存在、已停用或无成员时严格隔离，
        // 绝不静默泄漏到全局零配置兜底池，防止绕过分组预算护栏与隔离策略。
        MatchedPool {
            group_id: effective_forced_group.map(str::to_string),
            group_name: None,
            strategy: GatewayRoutingStrategy::Priority,
            members: Vec::new(),
        }
    } else {
        // 零配置兜底池：未配置路由组时自动汇聚全部启用且有可用凭据与余额的中转站，
        // 优先命中声明了该模型且状态健康的站点，开箱即用。
        let members = data
            .providers
            .iter()
            .filter(|provider| {
                provider.runtime.enabled
                    && !provider.identity.base_url.trim().is_empty()
                    && provider_has_usable_credential(provider, None)
                    && (!config.failover.skip_zero_balance || !provider_is_zero_balance(provider))
            })
            .map(|provider| RawCandidateMember {
                provider: provider.clone(),
                api_key_local_id: None,
                target_model: resolved_model.clone(),
                upstream_protocol: GatewayUpstreamProtocol::Passthrough,
                weight: 1,
                max_concurrency: 0,
                max_rpm: 0,
            })
            .collect();
        MatchedPool {
            group_id: None,
            group_name: None,
            strategy: GatewayRoutingStrategy::HealthFirst,
            members,
        }
    };

    let mut active: Vec<RoutedCandidate> = Vec::new();
    let mut saturated: Vec<RoutedCandidate> = Vec::new();
    let mut cooled: Vec<RoutedCandidate> = Vec::new();

    for member in pool.members {
        let cooled_remaining_ms =
            cooldowns.remaining_ms_for(&member.provider.identity.id, &member.target_model);
        let active_in_flight = concurrency
            .map(|tracker| tracker.active_for(&member.provider.identity.id))
            .unwrap_or(0);
        let current_rpm = rpm
            .map(|tracker| tracker.current_rpm(&member.provider.identity.id))
            .unwrap_or(0);
        let candidate = RoutedCandidate {
            provider: member.provider,
            api_key_local_id: member.api_key_local_id,
            target_model: member.target_model,
            upstream_protocol: member.upstream_protocol,
            weight: member.weight,
            max_concurrency: member.max_concurrency,
            active_in_flight,
            max_rpm: member.max_rpm,
            current_rpm,
            cooled_remaining_ms,
        };
        let concurrency_saturated = candidate.max_concurrency > 0
            && candidate.active_in_flight >= candidate.max_concurrency as usize;
        let rpm_saturated =
            candidate.max_rpm > 0 && candidate.current_rpm >= candidate.max_rpm as usize;
        if cooled_remaining_ms.is_some() {
            cooled.push(candidate);
        } else if concurrency_saturated || rpm_saturated {
            saturated.push(candidate);
        } else {
            active.push(candidate);
        }
    }

    match pool.strategy {
        GatewayRoutingStrategy::Priority => {}
        GatewayRoutingStrategy::HealthFirst => {
            active.sort_by(|left, right| {
                // 在同等健康度节点间施加轻度在途并发罚分，让新并发会话自动分散到空闲健康站；
                // 既有粘性会话随后仍会置顶以维持热 Prompt Cache。
                let ls = provider_health_score(&left.provider, &left.target_model)
                    - (left.active_in_flight as i64) * 35;
                let rs = provider_health_score(&right.provider, &right.target_model)
                    - (right.active_in_flight as i64) * 35;
                rs.cmp(&ls)
            });
        }
        GatewayRoutingStrategy::Cheapest => {
            active.sort_by(|left, right| {
                let lp = provider_model_price_rank(&left.provider, &left.target_model);
                let rp = provider_model_price_rank(&right.provider, &right.target_model);
                lp.total_cmp(&rp).then_with(|| {
                    let ls = provider_health_score(&left.provider, &left.target_model);
                    let rs = provider_health_score(&right.provider, &right.target_model);
                    rs.cmp(&ls)
                })
            });
        }
        GatewayRoutingStrategy::RoundRobin => {
            if active.len() > 1 {
                // 加权轮询：按成员 weight 累加环决定首命中节点，再保留其余节点作为有序故障转移链。
                let total_weight: usize = active.iter().map(|c| c.weight.max(1) as usize).sum();
                if total_weight > 0 {
                    let slot = (rr_counter.fetch_add(1, Ordering::Relaxed) as usize) % total_weight;
                    let mut acc = 0usize;
                    let mut pick_idx = 0usize;
                    for (idx, item) in active.iter().enumerate() {
                        acc += item.weight.max(1) as usize;
                        if slot < acc {
                            pick_idx = idx;
                            break;
                        }
                    }
                    active.rotate_left(pick_idx);
                }
            }
        }
        GatewayRoutingStrategy::Drain => {
            let now_secs = (balancehub_core::util::unix_millis() / 1000) as i64;
            active.sort_by(|left, right| {
                let (lt, lb) = drain_priority_rank(&left.provider, now_secs);
                let (rt, rb) = drain_priority_rank(&right.provider, now_secs);
                lt.cmp(&rt).then_with(|| lb.total_cmp(&rb)).then_with(|| {
                    let ls = provider_health_score(&left.provider, &left.target_model);
                    let rs = provider_health_score(&right.provider, &right.target_model);
                    rs.cmp(&ls)
                })
            });
        }
    }

    // 若命中粘性会话且目标节点仍处于健康未满载活跃池，将其置顶以最大化 Prompt Cache 命中率；
    // 若节点已进入冷却、并发满载或余额耗尽，则自然按策略回退并在成功后重新绑定新节点。
    let mut sticky_hit = false;
    if let Some(pinned_id) = sticky_provider_id.filter(|id| !id.is_empty()) {
        if let Some(pos) = active
            .iter()
            .position(|candidate| candidate.provider.identity.id == pinned_id)
        {
            if pos > 0 {
                let preferred = active.remove(pos);
                active.insert(0, preferred);
            }
            sticky_hit = true;
        }
    }

    // 并发已满载的节点排在健康活跃节点之后、冷却节点之前。
    active.extend(saturated);
    // 冷却中的节点按剩余冷却时间升序附在末尾作为最后兜底，避免全员冷却时彻底无路可走。
    cooled.sort_by_key(|item| item.cooled_remaining_ms.unwrap_or(i64::MAX));
    active.extend(cooled);

    RoutingPlan {
        requested_model: requested_model.to_string(),
        resolved_model,
        group_id: pool.group_id,
        group_name: pool.group_name,
        strategy: pool.strategy,
        sticky_hit,
        candidates: active,
    }
}

/// 根据当前中转站池的模型目录、健康度与余额自动生成推荐路由组，辅助用户零门槛配置多节点容灾。
pub fn recommend_routing_groups(data: &AppData) -> Vec<GatewayRoutingGroup> {
    let eligible: Vec<&Provider> = data
        .providers
        .iter()
        .filter(|provider| {
            provider.runtime.enabled
                && !provider.identity.base_url.trim().is_empty()
                && provider_has_usable_credential(provider, None)
                && !provider_is_zero_balance(provider)
        })
        .collect();

    if eligible.is_empty() {
        return Vec::new();
    }

    let make_member = |provider: &Provider| -> GatewayMember {
        let weight = if provider.quota.unlimited
            || (provider.quota.known && provider.quota.available >= 50.0)
        {
            3
        } else if provider.quota.known && provider.quota.available >= 10.0 {
            2
        } else {
            1
        };
        GatewayMember {
            provider_id: provider.identity.id.clone(),
            api_key_local_id: None,
            model_override: None,
            upstream_protocol: GatewayUpstreamProtocol::Passthrough,
            weight,
            max_concurrency: 0,
            max_rpm: 0,
            enabled: true,
        }
    };

    let mut groups: Vec<GatewayRoutingGroup> = Vec::new();

    let mut claude_providers: Vec<&Provider> = eligible
        .iter()
        .copied()
        .filter(|p| {
            p.capabilities
                .available_models
                .iter()
                .any(|m| m.to_ascii_lowercase().contains("claude"))
        })
        .collect();
    if !claude_providers.is_empty() {
        claude_providers
            .sort_by_key(|p| std::cmp::Reverse(provider_health_score(p, "claude-sonnet-4-5")));
        groups.push(GatewayRoutingGroup {
            id: "rec-claude".to_string(),
            name: "Claude 主力池（推荐）".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::HealthFirst,
            model_patterns: vec!["claude-*".to_string()],
            members: claude_providers.into_iter().map(make_member).collect(),
            ..GatewayRoutingGroup::default()
        });
    }

    let mut openai_providers: Vec<&Provider> = eligible
        .iter()
        .copied()
        .filter(|p| {
            p.capabilities.available_models.iter().any(|m| {
                let lower = m.to_ascii_lowercase();
                lower.starts_with("gpt-")
                    || lower.starts_with("o1")
                    || lower.starts_with("o3")
                    || lower.starts_with("o4")
                    || lower.contains("codex")
            })
        })
        .collect();
    if !openai_providers.is_empty() {
        openai_providers.sort_by_key(|p| std::cmp::Reverse(provider_health_score(p, "gpt-5")));
        groups.push(GatewayRoutingGroup {
            id: "rec-openai".to_string(),
            name: "OpenAI / Codex 池（推荐）".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::HealthFirst,
            model_patterns: vec![
                "gpt-*".to_string(),
                "o1*".to_string(),
                "o3*".to_string(),
                "o4*".to_string(),
                "*codex*".to_string(),
            ],
            members: openai_providers.into_iter().map(make_member).collect(),
            ..GatewayRoutingGroup::default()
        });
    }

    let mut gemini_providers: Vec<&Provider> = eligible
        .iter()
        .copied()
        .filter(|p| {
            p.capabilities
                .available_models
                .iter()
                .any(|m| m.to_ascii_lowercase().contains("gemini"))
        })
        .collect();
    if !gemini_providers.is_empty() {
        gemini_providers
            .sort_by_key(|p| std::cmp::Reverse(provider_health_score(p, "gemini-2.5-pro")));
        groups.push(GatewayRoutingGroup {
            id: "rec-gemini".to_string(),
            name: "Gemini 池（推荐）".to_string(),
            enabled: true,
            strategy: GatewayRoutingStrategy::HealthFirst,
            model_patterns: vec!["gemini-*".to_string()],
            members: gemini_providers.into_iter().map(make_member).collect(),
            ..GatewayRoutingGroup::default()
        });
    }

    let mut fallback_providers = eligible;
    fallback_providers.sort_by_key(|p| std::cmp::Reverse(provider_health_score(p, "")));
    groups.push(GatewayRoutingGroup {
        id: "rec-all".to_string(),
        name: "全模型性价比兜底池（推荐）".to_string(),
        enabled: true,
        strategy: GatewayRoutingStrategy::Cheapest,
        model_patterns: vec!["*".to_string()],
        members: fallback_providers.into_iter().map(make_member).collect(),
        ..GatewayRoutingGroup::default()
    });

    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_pattern_matching_supports_exact_prefix_suffix_and_wildcard() {
        assert!(matches_model_pattern("*", "claude-sonnet-4-5"));
        assert!(matches_model_pattern("claude-*", "Claude-Sonnet-4-5"));
        assert!(!matches_model_pattern("claude-*", "gpt-5"));
        assert!(matches_model_pattern("*-mini", "gpt-4o-mini"));
        assert!(matches_model_pattern("*codex*", "gpt-5.3-codex"));
        assert!(matches_model_pattern("*codex*", "codex-mini"));
        assert!(matches_model_pattern("claude-*-4-*", "claude-sonnet-4-5"));
        assert!(!matches_model_pattern("claude-*-4-*", "claude-3-5-sonnet"));
        assert!(matches_model_pattern("gpt-5", "GPT-5"));
    }

    #[test]
    fn drain_strategy_prioritizes_soonest_expiring_quota_window_before_wallet_balance() {
        let now = 1_800_000_000i64;

        let mut soon_window = Provider::local_gateway_virtual(&GatewayConfig::default());
        soon_window.quota.unlimited = false;
        soon_window.quota.known = true;
        soon_window
            .quota
            .windows
            .push(balancehub_core::models::ProviderQuotaWindow {
                label: "5小时窗口".to_string(),
                used: 30.0,
                limit: 100.0,
                resets_at: Some(now + 1800),
                history: Vec::new(),
            });

        let mut later_window = Provider::local_gateway_virtual(&GatewayConfig::default());
        later_window.quota.unlimited = false;
        later_window.quota.known = true;
        later_window.capabilities.subscription =
            Some(balancehub_core::models::AccountSubscription {
                plan: "Pro".to_string(),
                windows: vec![balancehub_core::models::AccountQuotaWindow {
                    id: "weekly".to_string(),
                    label: "周额度".to_string(),
                    used_percent: Some(40.0),
                    reset_at: Some(now + 86_400),
                    ..Default::default()
                }],
                ..Default::default()
            });

        let mut small_wallet = Provider::local_gateway_virtual(&GatewayConfig::default());
        small_wallet.quota.unlimited = false;
        small_wallet.quota.known = true;
        small_wallet.quota.available = 1.5;

        let mut unlimited_pool = Provider::local_gateway_virtual(&GatewayConfig::default());
        unlimited_pool.quota.known = true;
        unlimited_pool.quota.unlimited = true;

        let r_soon = drain_priority_rank(&soon_window, now);
        let r_later = drain_priority_rank(&later_window, now);
        let r_wallet = drain_priority_rank(&small_wallet, now);
        let r_unlimited = drain_priority_rank(&unlimited_pool, now);

        assert!(r_soon < r_later, "soonest reset window should drain first");
        assert!(
            r_later < r_wallet,
            "expiring windows should drain before non-expiring wallet"
        );
        assert!(
            r_wallet < r_unlimited,
            "finite wallet should drain before unlimited fallback"
        );

        // Magpie pace 校验：同样 5-6 小时后重置，余量 90% 的大桶应优先于只剩 10% 的残桶
        let mut ample_6h = Provider::local_gateway_virtual(&GatewayConfig::default());
        ample_6h
            .quota
            .windows
            .push(balancehub_core::models::ProviderQuotaWindow {
                label: "6h 充裕".to_string(),
                used: 10.0,
                limit: 100.0,
                resets_at: Some(now + 6 * 3600),
                history: Vec::new(),
            });
        let mut scarce_5h = Provider::local_gateway_virtual(&GatewayConfig::default());
        scarce_5h
            .quota
            .windows
            .push(balancehub_core::models::ProviderQuotaWindow {
                label: "5h 告急".to_string(),
                used: 90.0,
                limit: 100.0,
                resets_at: Some(now + 5 * 3600),
                history: Vec::new(),
            });
        assert!(
            drain_priority_rank(&ample_6h, now) < drain_priority_rank(&scarce_5h, now),
            "higher remaining-per-hour pace should drain before nearly-exhausted window"
        );
    }

    #[test]
    fn parses_magpie_group_model_prefix_only_for_enabled_groups() {
        let mut config = GatewayConfig::default();
        config.routing_groups.push(GatewayRoutingGroup {
            id: "coding".to_string(),
            name: "编程主力".to_string(),
            enabled: true,
            members: vec![GatewayMember {
                provider_id: "p1".to_string(),
                ..GatewayMember::default()
            }],
            ..GatewayRoutingGroup::default()
        });
        assert_eq!(
            parse_model_group_prefix(&config, "group/coding/claude-sonnet-4-5"),
            (Some("coding"), "claude-sonnet-4-5")
        );
        assert_eq!(
            parse_model_group_prefix(&config, "group/coding"),
            (Some("coding"), "group/coding")
        );
        // 未知路由组 ID 绝不误剥离外部模型前缀
        assert_eq!(
            parse_model_group_prefix(&config, "group/unknown/model-x"),
            (None, "group/unknown/model-x")
        );
        assert_eq!(
            parse_model_group_prefix(&config, "anthropic/claude-sonnet-4-5"),
            (None, "anthropic/claude-sonnet-4-5")
        );
    }

    #[test]
    fn cheapest_ranks_per_request_pricing_and_recommends_gemini_pool() {
        use balancehub_core::models::{ProviderBillingMode, ProviderModelPrice};

        let mut p_token = Provider::local_gateway_virtual(&GatewayConfig::default());
        p_token.identity.id = "p-token".to_string();
        p_token.identity.base_url = "https://token.example.com".to_string();
        p_token.auth.api_key = "sk-1".to_string();
        p_token.capabilities.pricing.models.insert(
            "claude-sonnet-4-5".to_string(),
            ProviderModelPrice {
                billing: ProviderBillingMode::Token,
                input: Some(3.0),
                output: Some(15.0),
                cache_read: Some(0.3),
                ..ProviderModelPrice::default()
            },
        );

        let mut p_per_req = Provider::local_gateway_virtual(&GatewayConfig::default());
        p_per_req.identity.id = "p-req".to_string();
        p_per_req.identity.base_url = "https://req.example.com".to_string();
        p_per_req.auth.api_key = "sk-2".to_string();
        p_per_req.capabilities.available_models = vec!["gemini-2.5-pro".to_string()];
        p_per_req.capabilities.pricing.models.insert(
            "claude-sonnet-4-5".to_string(),
            ProviderModelPrice {
                billing: ProviderBillingMode::PerRequest,
                per_request: Some(0.01),
                ..ProviderModelPrice::default()
            },
        );

        let token_cost = provider_model_price_rank(&p_token, "claude-sonnet-4-5");
        let req_cost = provider_model_price_rank(&p_per_req, "claude-sonnet-4-5");
        assert!(req_cost.is_finite() && req_cost < token_cost);

        let data = AppData {
            providers: vec![p_token, p_per_req],
            ..AppData::default()
        };
        let groups = recommend_routing_groups(&data);
        assert!(groups.iter().any(|g| g.id == "rec-gemini"));
    }

    #[test]
    fn routing_specificity_forced_group_isolation_and_bare_group_fallback_work() {
        let mut p1 = Provider::local_gateway_virtual(&GatewayConfig::default());
        p1.identity.id = "p1".to_string();
        p1.identity.base_url = "https://p1.example.com".to_string();
        p1.auth.api_key = "sk-1".to_string();

        let mut p2 = Provider::local_gateway_virtual(&GatewayConfig::default());
        p2.identity.id = "p2".to_string();
        p2.identity.base_url = "https://p2.example.com".to_string();
        p2.auth.api_key = "sk-2".to_string();

        let mut data = AppData {
            providers: vec![p1, p2],
            ..AppData::default()
        };
        data.settings.gateway.routing_groups = vec![
            GatewayRoutingGroup {
                id: "broad".to_string(),
                name: "宽泛 Claude".to_string(),
                enabled: true,
                model_patterns: vec!["claude-*".to_string()],
                members: vec![GatewayMember {
                    provider_id: "p1".to_string(),
                    ..GatewayMember::default()
                }],
                ..GatewayRoutingGroup::default()
            },
            GatewayRoutingGroup {
                id: "mid".to_string(),
                name: "Opus 通配".to_string(),
                enabled: true,
                model_patterns: vec!["claude-opus-*".to_string()],
                members: vec![GatewayMember {
                    provider_id: "p2".to_string(),
                    ..GatewayMember::default()
                }],
                ..GatewayRoutingGroup::default()
            },
            GatewayRoutingGroup {
                id: "exact".to_string(),
                name: "精确 Opus 4.6".to_string(),
                enabled: true,
                model_patterns: vec!["claude-opus-4-6".to_string()],
                members: vec![GatewayMember {
                    provider_id: "p2".to_string(),
                    model_override: Some("   ".to_string()),
                    ..GatewayMember::default()
                }],
                ..GatewayRoutingGroup::default()
            },
            GatewayRoutingGroup {
                id: "disabled-grp".to_string(),
                name: "已停用组".to_string(),
                enabled: false,
                model_patterns: vec!["*".to_string()],
                members: vec![GatewayMember {
                    provider_id: "p1".to_string(),
                    ..GatewayMember::default()
                }],
                ..GatewayRoutingGroup::default()
            },
        ];

        let cooldowns = CooldownStore::default();
        let rr = AtomicU64::new(0);

        // 1. 精确规则优先于更短通配，即使它在数组更靠后
        let exact_plan = select_candidates(
            &data,
            "claude-opus-4-6",
            &cooldowns,
            None,
            None,
            &rr,
            None,
            None,
        );
        assert_eq!(exact_plan.group_id.as_deref(), Some("exact"));
        // 空白 model_override 自动忽略并回退到真实解析模型名
        assert_eq!(exact_plan.candidates[0].target_model, "claude-opus-4-6");

        // 2. 更长前缀 `claude-opus-*` 优先于 `claude-*`
        let mid_plan = select_candidates(
            &data,
            "claude-opus-4-1",
            &cooldowns,
            None,
            None,
            &rr,
            None,
            None,
        );
        assert_eq!(mid_plan.group_id.as_deref(), Some("mid"));

        // 3. 裸 `group/exact` 在成员未填 model_override 时自动回退到组内具体模型名
        let bare_group_plan = select_candidates(
            &data,
            "group/exact",
            &cooldowns,
            None,
            None,
            &rr,
            None,
            None,
        );
        assert_eq!(bare_group_plan.group_id.as_deref(), Some("exact"));
        assert_eq!(
            bare_group_plan.candidates[0].target_model,
            "claude-opus-4-6"
        );

        // 4. 显式指定已停用或不存在的分组端点必须严格隔离（0 候选），不得泄漏到全局兜底池
        let isolated = select_candidates(
            &data,
            "gpt-4o",
            &cooldowns,
            None,
            None,
            &rr,
            None,
            Some("disabled-grp"),
        );
        assert!(isolated.candidates.is_empty());
        let missing = select_candidates(
            &data,
            "gpt-4o",
            &cooldowns,
            None,
            None,
            &rr,
            None,
            Some("no-such-group"),
        );
        assert!(missing.candidates.is_empty());
    }
}
