//! 自动刷新失败的分级、退避与冷却。
//!
//! 旧实现把所有失败一视同仁：固定等待 60 秒，或者在重试额度用完后按正常
//! 间隔继续。凭据被拒时这等于持续拿错误凭据打站点；站点限流时重试只会让
//! 情况更糟。这里只区分「重试有没有意义」：
//!
//! - 凭据被拒：用户不修改凭据就会一直失败，自动刷新进入长冷却；
//! - 站点限流：按站点给出的 `Retry-After` 或统一回退值等待；
//! - 瞬时失败：网络、超时、5xx，按连续失败次数指数退避。
//!
//! 冷却写在 `runtime.cooldown_until` 上：调度器据此跳过该站点，卡片据此
//! 展示暂停原因。手动刷新永远不受冷却限制，成功一次即解除。

use std::collections::HashMap;

use crate::models::{AppSettings, Provider};

use super::automation;

/// NewAPI 把认证失败放在文案里，而不是结构化错误。这里集中判断哪些文案
/// 明确表示「这些凭据被拒绝」：刷新据此进入凭据冷却，签到据此决定是否
/// 先重新登录再重试。网络故障、限流、站点维护和单接口权限不足都不在这个集合里。
pub fn looks_like_credential_rejection(message: &str) -> bool {
    let message = message.trim();
    let lower = message.to_ascii_lowercase();
    // 新版 NewAPI 作用域令牌缺少单个接口权限时返回 403；令牌本身仍然有效，
    // 不能把整张卡片判为凭据失效打入长冷却，也不能误触发重新登录。
    if lower.contains("access_token_scope_denied")
        || lower.contains("access_token_route_undeclared")
        || message.contains("缺少该操作权限")
        || message.contains("不支持访问令牌调用")
    {
        return false;
    }
    message.contains("登录会话已过期或已撤销")
        || message.contains("账号密码登录失败")
        || message.contains("登录响应的账号与当前中转站不一致")
        || message.contains("登录已过期")
        || message.contains("未登录")
        || message.contains("请先登录")
        || message.contains("认证无效")
        || message.contains("旧版访问令牌已退役")
        || message.contains("访问令牌已过期")
        || message.contains("HTTP 401")
        || message.contains("HTTP 403")
        // 新版 NewAPI 的会话接口用英文返回令牌失效；这不是普通业务失败，
        // 绑定账号可以就地重新登录后重试。
        || message.contains("访问令牌无效")
        || lower.contains("invalid access token")
        || lower.contains("access token has expired")
        || lower.contains("access_token_expired")
        || lower.contains("legacy access tokens have been retired")
        || lower.contains("access_token_legacy_retired")
        || lower.contains("not logged in")
        || lower.contains("no access token")
        // 部分 NewAPI 分支（每日奖励签到）要求当天创建的新会话；旧会话
        // 重新登录即可继续，不能当成普通业务失败。
        || lower.contains("session created today")
}

/// 统一判断文本错误信息是否表示上游限流（HTTP 429 / Rate Limit），
/// 让 NewAPI、Sub2API 等基于文案分类的适配器共用同一套退避真源。
pub fn looks_like_rate_limit(message: &str) -> bool {
    let message = message.trim();
    let lower = message.to_ascii_lowercase();
    lower.contains("http 429")
        || lower.contains("too many requests")
        || lower.contains("rate limit")
        || lower.contains("ratelimit")
        || message.contains("请求过于频繁")
        || message.contains("触发限流")
        || message.contains("频率限制")
}

/// 将文本错误归类为自动刷新退避级别；无法明确归类时返回 `None`（由调用方按瞬时失败处理）。
pub fn classify_error_message(message: &str) -> Option<ProviderFailureKind> {
    if looks_like_rate_limit(message) {
        Some(ProviderFailureKind::RateLimited {
            retry_after_secs: None,
        })
    } else if looks_like_credential_rejection(message) {
        Some(ProviderFailureKind::Credential)
    } else {
        None
    }
}

/// 一次刷新失败的来源分类。适配器只在能结构化判断时声明，其余走默认的
/// 瞬时失败，避免把展示文案当成业务信号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFailureKind {
    /// 凭据或登录被上游拒绝：重试没有意义。
    Credential,
    /// 上游限流，可能带 `Retry-After`。
    RateLimited { retry_after_secs: Option<u64> },
    /// 网络、超时、5xx 等稍后可能自愈的问题。
    Transient,
}

/// 凭据失效后的冷却时长：久到不会反复拿错误凭据打站点，又不至于让用户
/// 修正凭据后还要等太久（手动刷新本就绕过冷却）。
const CREDENTIAL_COOLDOWN_SECS: u64 = 6 * 60 * 60;
/// 瞬时失败的退避起点：1、2、4……分钟。
const TRANSIENT_BASE_SECS: u64 = 60;
/// 瞬时失败的退避上限，避免一次长故障把下一次尝试推得太远。
const TRANSIENT_MAX_SECS: u64 = 15 * 60;
/// 限流但没有 `Retry-After` 时的回退等待。
const RATE_LIMIT_FALLBACK_SECS: u64 = 5 * 60;
/// `Retry-After` 的上限：站点偶尔会给出离谱的值，超过正常刷新间隔太多
/// 就失去了「自动刷新」的意义。
const RATE_LIMIT_MAX_SECS: u64 = 30 * 60;

/// 本次刷新结束后记录成败：失败写入冷却，成功清零。
///
/// `retry_limit` 是用户设置的「失败后重试」次数：瞬时失败在额度内指数退避，
/// 用完后回到正常刷新间隔。凭据失败不消耗重试额度，直接长冷却。
pub fn record_attempt(
    provider: &mut Provider,
    failure: Option<ProviderFailureKind>,
    retry_limit: u32,
    now_secs: u64,
) {
    let Some(kind) = failure else {
        provider.runtime.consecutive_failures = 0;
        provider.runtime.cooldown_until = None;
        provider.runtime.cooldown_reason = None;
        provider.runtime.credential_rejected = false;
        return;
    };
    // 只有站点明确拒绝凭据才算认证失效；限流和网络错误不能让卡片把
    // 「重新登录」当成修复入口。
    provider.runtime.credential_rejected = matches!(kind, ProviderFailureKind::Credential);
    let failures = provider.runtime.consecutive_failures.saturating_add(1);
    provider.runtime.consecutive_failures = failures;
    let Some((wait_secs, reason)) = cooldown(kind, failures, retry_limit) else {
        provider.runtime.cooldown_until = None;
        provider.runtime.cooldown_reason = None;
        return;
    };
    let until = now_secs.saturating_add(wait_secs);
    provider.runtime.cooldown_until = i64::try_from(until).ok();
    provider.runtime.cooldown_reason = Some(reason.to_string());
}

fn cooldown(
    kind: ProviderFailureKind,
    failures: u32,
    retry_limit: u32,
) -> Option<(u64, &'static str)> {
    match kind {
        ProviderFailureKind::Credential => {
            Some((CREDENTIAL_COOLDOWN_SECS, "凭据被拒绝，已暂停自动刷新"))
        }
        ProviderFailureKind::RateLimited { retry_after_secs } => {
            let wait = retry_after_secs
                .unwrap_or(RATE_LIMIT_FALLBACK_SECS)
                .clamp(TRANSIENT_BASE_SECS, RATE_LIMIT_MAX_SECS);
            Some((wait, "站点限流，稍后自动重试"))
        }
        ProviderFailureKind::Transient => {
            if failures > retry_limit {
                return None;
            }
            let exponent = failures.saturating_sub(1).min(16);
            let wait = TRANSIENT_BASE_SECS
                .saturating_mul(1_u64 << exponent)
                .min(TRANSIENT_MAX_SECS);
            Some((wait, "同步失败，稍后自动重试"))
        }
    }
}

/// 冷却尚未结束：自动刷新应跳过该站点。
///
/// 任何冷却都不会超过凭据失效的 6 小时。更远的未来时间只可能是系统时钟
/// 被回拨后留下的旧时间戳；继续等待会让站点在时钟追上之前一直不刷新。
pub fn cooling_down(provider: &Provider, now_secs: u64) -> bool {
    let Some(until) = provider.runtime.cooldown_until else {
        return false;
    };
    let Ok(now) = i64::try_from(now_secs) else {
        return false;
    };
    if until <= now {
        return false;
    }
    until - now <= (CREDENTIAL_COOLDOWN_SECS + super::CLOCK_ROLLBACK_TOLERANCE_SECS) as i64
}

/// 调度器使用的到期判定：冷却优先于刷新间隔，冷却结束后立即补一次尝试。
pub fn refresh_due(
    provider: &Provider,
    settings: &AppSettings,
    now_secs: u64,
    attempts: &HashMap<String, u64>,
) -> bool {
    if provider.runtime.cooldown_until.is_some() {
        // 冷却中跳过；冷却结束后立即补一次尝试，不等正常间隔。
        return !cooling_down(provider, now_secs);
    }
    automation::refresh_due(provider, settings, now_secs, attempts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProviderInput;

    fn provider() -> Provider {
        Provider::from_input(ProviderInput::default(), "p1".to_string())
    }

    #[test]
    fn only_explicit_rejection_copy_counts_as_a_rejected_credential() {
        for message in [
            "登录会话已过期或已撤销，请重新登录并导入",
            "账号密码登录失败: invalid credentials",
            "登录响应的账号与当前中转站不一致",
            "HTTP 401: unauthorized",
            "HTTP 403: forbidden",
            // 部分 NewAPI 分支用 HTTP 200 返回成功包裹的未登录文案。
            "未登录",
            "请先登录后重试",
            "认证无效(401): session expired",
            "Unauthorized, invalid access token",
            "The access token has expired",
            "Check-in requires a session created today. Please sign in again and retry.",
        ] {
            assert!(
                looks_like_credential_rejection(message),
                "{message} should be treated as rejected credentials"
            );
        }
        // 网络、站点维护和限流都必须留给自动重试，不能被当成凭据问题。
        for message in [
            "请求余额失败: connection refused",
            "HTTP 503: maintenance",
            "接口返回失败",
            // 会话有效但账号没有签到权限，重新登录并不能修复。
            "Unauthorized, insufficient privileges",
        ] {
            assert!(
                !looks_like_credential_rejection(message),
                "{message} must stay retryable"
            );
        }
    }

    #[test]
    fn transient_failures_back_off_exponentially_within_the_retry_budget() {
        let mut provider = provider();
        for (failures, wait) in [(1, 60), (2, 120), (3, 240)] {
            record_attempt(
                &mut provider,
                Some(ProviderFailureKind::Transient),
                3,
                1_000,
            );
            assert_eq!(provider.runtime.consecutive_failures, failures);
            assert_eq!(provider.runtime.cooldown_until, Some(1_000 + wait));
            assert!(provider.runtime.cooldown_reason.is_some());
            assert!(
                !provider.runtime.credential_rejected,
                "transient failures must not look like rejected credentials"
            );
        }
        // 重试额度用尽：交给正常刷新间隔。
        record_attempt(
            &mut provider,
            Some(ProviderFailureKind::Transient),
            3,
            1_000,
        );
        assert_eq!(provider.runtime.consecutive_failures, 4);
        assert_eq!(provider.runtime.cooldown_until, None);
        assert_eq!(provider.runtime.cooldown_reason, None);
    }

    #[test]
    fn credential_failures_pause_longer_and_ignore_the_retry_budget() {
        let mut provider = provider();
        record_attempt(
            &mut provider,
            Some(ProviderFailureKind::Credential),
            0,
            1_000,
        );
        assert_eq!(
            provider.runtime.cooldown_until,
            Some((1_000 + CREDENTIAL_COOLDOWN_SECS) as i64)
        );
        assert!(provider.runtime.cooldown_reason.is_some());
        assert!(provider.runtime.credential_rejected);
    }

    #[test]
    fn success_clears_the_cooldown_and_failure_count() {
        let mut provider = provider();
        record_attempt(
            &mut provider,
            Some(ProviderFailureKind::Credential),
            3,
            1_000,
        );
        record_attempt(&mut provider, None, 3, 2_000);
        assert_eq!(provider.runtime.consecutive_failures, 0);
        assert_eq!(provider.runtime.cooldown_until, None);
        assert_eq!(provider.runtime.cooldown_reason, None);
        assert!(!provider.runtime.credential_rejected);
    }

    #[test]
    fn rate_limits_honour_retry_after_within_bounds() {
        let mut provider = provider();
        record_attempt(
            &mut provider,
            Some(ProviderFailureKind::RateLimited {
                retry_after_secs: Some(90),
            }),
            0,
            1_000,
        );
        assert_eq!(provider.runtime.cooldown_until, Some(1_090));

        record_attempt(
            &mut provider,
            Some(ProviderFailureKind::RateLimited {
                retry_after_secs: Some(86_400),
            }),
            0,
            1_000,
        );
        assert_eq!(
            provider.runtime.cooldown_until,
            Some((1_000 + RATE_LIMIT_MAX_SECS) as i64)
        );
    }

    #[test]
    fn a_cooldown_far_beyond_its_maximum_is_treated_as_a_clock_rollback() {
        let mut provider = provider();
        record_attempt(
            &mut provider,
            Some(ProviderFailureKind::Credential),
            0,
            10_000,
        );
        provider
            .runtime
            .cooldown_until
            .expect("credential cooldown");
        assert!(cooling_down(&provider, 10_030));

        // 时钟回拨一小时：距冷却结束已经超过 6 小时上限，不再继续暂停。
        assert!(!cooling_down(&provider, 10_000 - 3600));
        assert!(refresh_due(
            &provider,
            &AppSettings::default(),
            10_000 - 3600,
            &HashMap::new()
        ));
    }

    #[test]
    fn cooldown_overrides_the_refresh_interval_until_it_expires() {
        let mut provider = provider();
        provider.automation.last_synced_at = Some("1000".to_string());
        let settings = AppSettings::default();
        let attempts = HashMap::new();
        assert!(refresh_due(&provider, &settings, 2_000, &attempts));

        record_attempt(
            &mut provider,
            Some(ProviderFailureKind::Transient),
            3,
            2_000,
        );
        assert!(!refresh_due(&provider, &settings, 2_030, &attempts));
        assert!(refresh_due(&provider, &settings, 2_060, &attempts));
    }

    #[test]
    fn credential_rejection_recognizes_upgraded_newapi_messages_without_matching_privileges() {
        assert!(looks_like_credential_rejection("访问令牌无效"));
        assert!(looks_like_credential_rejection(
            "Unauthorized, invalid access token"
        ));
        assert!(looks_like_credential_rejection(
            "Legacy access tokens have been retired. Create a new access token in security settings"
        ));
        assert!(looks_like_credential_rejection(
            "旧版访问令牌已退役，请到站点安全设置创建新版访问令牌，或使用“登录并导入”（HTTP 401）"
        ));
        assert!(looks_like_credential_rejection(
            "访问令牌已过期，请到站点安全设置重新创建，或使用“登录并导入”（HTTP 401）"
        ));
        assert!(looks_like_credential_rejection("not logged in"));
        assert!(looks_like_credential_rejection("no access token provided"));
        assert!(!looks_like_credential_rejection(
            "Unauthorized, insufficient privileges"
        ));
        assert!(!looks_like_credential_rejection(
            "当前访问令牌缺少该操作权限，请在站点安全设置补充对应权限，或改用“登录并导入”（HTTP 403）"
        ));
        assert!(!looks_like_credential_rejection(
            "HTTP 403: ACCESS_TOKEN_SCOPE_DENIED"
        ));
    }

    #[test]
    fn rate_limit_classification_takes_precedence_over_transient_fallback() {
        assert_eq!(
            classify_error_message("HTTP 429: Too Many Requests"),
            Some(ProviderFailureKind::RateLimited {
                retry_after_secs: None
            })
        );
        assert_eq!(
            classify_error_message("请求过于频繁，请稍后再试"),
            Some(ProviderFailureKind::RateLimited {
                retry_after_secs: None
            })
        );
        assert_eq!(
            classify_error_message("HTTP 401: 未登录或当前凭据未通过站点认证"),
            Some(ProviderFailureKind::Credential)
        );
        assert_eq!(classify_error_message("HTTP 502: Bad Gateway"), None);
    }
}
