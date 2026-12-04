use crate::models::{
    provider_domain::failure::ProviderFailureKind, AuthMode, Provider, ProviderQuotaDisplay,
    ProviderQuotaScope, ProviderQuotaWindow, ProviderStatus,
};
use reqwest::header::{ACCEPT, CONTENT_TYPE, ORIGIN, REFERER, USER_AGENT};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

use super::http::{
    access_token_fallback_provider, apply_auth_headers, apply_session_cookie,
    authenticate_password_provider, build_url, login_password_provider, normalize_base_url,
    should_retry_with_access_token, ProviderTransport, USER_AGENT_VALUE,
};
use super::response::{
    explain_api_error, extract_bool_field, extract_i64_field, extract_string_field,
    format_http_error, parse_success_data, trim_message,
};
use super::site::{
    apply_site_metadata, convert_quota_value, fetch_site_metadata_or, site_metadata_from_provider,
    value_to_string, SiteMetadata,
};

#[path = "quota/connection.rs"]
mod connection;
#[path = "quota/subscription.rs"]
mod subscription;

pub use connection::test_connection;

#[derive(Debug, Deserialize)]
struct NewApiResponse {
    success: bool,
    message: Option<String>,
    data: Option<UserData>,
}

#[derive(Debug, Deserialize)]
struct UserData {
    id: Option<Value>,
    username: Option<String>,
    email: Option<String>,
    #[serde(rename = "display_name")]
    display_name: Option<String>,
    #[serde(default)]
    group: Option<String>,
    quota: i64,
    #[serde(rename = "used_quota")]
    used_quota: i64,
}

struct QuotaProfile {
    available: f64,
    used: f64,
    quota_scope: ProviderQuotaScope,
    quota_unlimited: bool,
    quota_display: ProviderQuotaDisplay,
    site: SiteMetadata,
    display_name: String,
    username: String,
    user_id: String,
    login_username: String,
    group: String,
}

pub async fn refresh_provider(
    client: &ProviderTransport,
    provider: &Provider,
) -> (Provider, Option<ProviderFailureKind>) {
    let mut next = provider.clone();

    if !provider.runtime.enabled {
        return (next, None);
    }

    let using_cached_password_session = provider.auth.new_api_session.is_none()
        && matches!(provider.auth.mode, AuthMode::Password)
        && !provider.auth.session_cookie.trim().is_empty()
        && !provider.auth.api_user.trim().is_empty();
    let mut effective_provider = match authenticate_password_provider(client, provider).await {
        Ok(provider) => provider,
        Err(message) => {
            let failure = classify_refresh_failure(&message);
            next.runtime.status = ProviderStatus::Error;
            next.runtime.error_message = Some(message);
            return (next, failure);
        }
    };
    let mut failure = None;

    let mut quota_result =
        fetch_quota_with_access_token_fallback(client, &effective_provider).await;
    if using_cached_password_session
        && client
            .shield_blocked_for(&provider.identity.base_url)
            .await
            .is_none()
    {
        if let Err(original_message) = quota_result {
            match login_password_provider(client, provider).await {
                Ok(reauthenticated) => {
                    effective_provider = reauthenticated;
                    quota_result =
                        fetch_quota_with_access_token_fallback(client, &effective_provider).await;
                }
                Err(login_message) => {
                    quota_result = Err(format!(
                        "{original_message}；缓存会话失效，重新登录失败: {login_message}"
                    ));
                }
            }
        }
    }

    crate::adapters::protocol::contracts::ProviderCredentialPatch::from_authenticated(
        provider,
        &effective_provider,
    )
    .apply(&mut next);

    match quota_result {
        Ok((quota_provider, profile)) => {
            next.quota.available = profile.available;
            next.quota.used = profile.used;
            next.quota.scope = profile.quota_scope;
            next.quota.unlimited = profile.quota_unlimited;
            next.quota.display_type = profile.quota_display.quota_display_type;
            next.quota.currency_symbol = profile.quota_display.currency_symbol;
            next.quota.group = profile.group;
            next.identity.display_name = profile.display_name;
            next.identity.username = profile.username;
            next.identity.user_id = profile.user_id;
            if next.auth.login_username.trim().is_empty()
                && !profile.login_username.trim().is_empty()
            {
                next.auth.login_username = profile.login_username;
            }
            // 订阅窗口是账号维度的额度来源；API Key 认证没有账号身份，读不到也
            // 不该伪造，因此只在账号认证下探测。旧站点没有该接口时留空。
            next.quota.windows = if matches!(provider.auth.mode, AuthMode::ApiKey) {
                Vec::new()
            } else {
                fetch_subscription_windows(client, &quota_provider, &profile.site).await
            };
            apply_site_metadata(&mut next, profile.site);
            if matches!(provider.auth.mode, AuthMode::Password) {
                next.auth.session_cookie = effective_provider.auth.session_cookie;
                next.auth.api_user = effective_provider.auth.api_user;
            }
            // 订阅窗口才是这类账号的额度来源：有窗口上限时按窗口判断是否即将用尽，
            // 钱包余额只作为溢出账户，不再单独触发低余额提醒。
            next.runtime.status = match next.quota.windows_exhausted() {
                Some(true) => ProviderStatus::Warning,
                Some(false) => ProviderStatus::Ok,
                None if !next.quota.unlimited && next.quota.available <= 20.0 => {
                    ProviderStatus::Warning
                }
                None => ProviderStatus::Ok,
            };
            next.automation.last_synced_at = Some(crate::util::unix_secs().to_string());
            next.runtime.error_message = None;
        }
        Err(message) => {
            failure = classify_refresh_failure(&message);
            next.quota.scope = if matches!(provider.auth.mode, AuthMode::ApiKey) {
                ProviderQuotaScope::Token
            } else {
                ProviderQuotaScope::Account
            };
            next.quota.unlimited = false;
            next.runtime.status = ProviderStatus::Error;
            next.runtime.error_message = Some(message);
        }
    }

    (next, failure)
}

/// NewAPI reports authentication failures as text, not a typed transport
/// error. Only messages that clearly mean "these credentials were rejected"
/// become a credential failure; everything else stays transient so a network
/// outage cannot pause automatic refresh for six hours. The message set is
/// shared with the check-in relogin fallback so both paths agree on what
/// counts as an expired credential.
fn classify_refresh_failure(message: &str) -> Option<ProviderFailureKind> {
    crate::models::provider_domain::failure::looks_like_credential_rejection(message)
        .then_some(ProviderFailureKind::Credential)
}

async fn fetch_quota_with_access_token_fallback(
    client: &ProviderTransport,
    provider: &Provider,
) -> Result<(Provider, QuotaProfile), String> {
    match fetch_quota(client, provider).await {
        Ok(profile) => Ok((provider.clone(), profile)),
        Err(message) => {
            // A challenge failure is an operation-level breaker. It must not
            // be mistaken for an authentication failure and sent through a
            // second credential path, which would only duplicate the shield
            // flow and obscure the original error.
            if client
                .shield_blocked_for(&provider.identity.base_url)
                .await
                .is_some()
            {
                return Err(message);
            }
            if should_retry_with_access_token(&message) {
                if let Some(fallback_provider) = access_token_fallback_provider(provider) {
                    return fetch_quota(client, &fallback_provider)
                        .await
                        .map(|profile| (fallback_provider, profile))
                        .map_err(|fallback_message| {
                            format!("{message}；已尝试改用访问令牌，仍失败: {fallback_message}")
                        });
                }
            }
            Err(message)
        }
    }
}

async fn fetch_quota(
    client: &ProviderTransport,
    provider: &Provider,
) -> Result<QuotaProfile, String> {
    validate_credentials(provider)?;

    let base_url = normalize_base_url(&provider.identity.base_url);
    let site =
        fetch_site_metadata_or(client, &base_url, site_metadata_from_provider(provider)).await?;
    if matches!(provider.auth.mode, AuthMode::ApiKey) {
        return fetch_token_quota(client, provider, &base_url, site).await;
    }
    let url = build_url(&base_url, "/api/user/self")?;

    // 盾凭证由 ProviderTransport 独立管理；这里仅附加业务认证 Cookie。
    let mut request = client
        .get(url)
        .header(USER_AGENT, USER_AGENT_VALUE)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/plain, */*")
        .header(ORIGIN, &base_url)
        .header(REFERER, format!("{base_url}/"));

    request = apply_auth_headers(request, provider);
    request = apply_session_cookie(request, provider);

    let response = client.send(request, "请求余额").await?;
    let status = response.status;
    let body = response.body;

    if !status.is_success() {
        return Err(format_http_error(status, &body));
    }

    let decoded = serde_json::from_str::<NewApiResponse>(&body)
        .map_err(|err| format!("解析余额响应失败: {err}: {}", trim_message(&body)))?;
    if !decoded.success {
        return Err(explain_api_error(
            None,
            decoded.message.as_deref().unwrap_or("接口返回失败"),
            None,
        ));
    }

    let data = decoded
        .data
        .ok_or_else(|| "接口缺少 data 字段".to_string())?;
    let login_username = preferred_login_username(data.username.as_deref(), data.email.as_deref());
    let (available, quota_display) = convert_quota_value(data.quota, &site);
    let (used, _) = convert_quota_value(data.used_quota, &site);
    Ok(QuotaProfile {
        available,
        used,
        quota_scope: ProviderQuotaScope::Account,
        quota_unlimited: false,
        quota_display,
        site,
        display_name: data.display_name.unwrap_or_default(),
        username: data.username.unwrap_or_default(),
        user_id: value_to_string(data.id),
        login_username,
        group: data
            .group
            .map(|group| group.trim().to_string())
            .filter(|group| !group.is_empty())
            .unwrap_or_default(),
    })
}

async fn fetch_token_quota(
    client: &ProviderTransport,
    provider: &Provider,
    base_url: &str,
    site: SiteMetadata,
) -> Result<QuotaProfile, String> {
    let url = build_url(base_url, "/api/usage/token/")?;
    let request = client
        .get(url)
        .header(USER_AGENT, USER_AGENT_VALUE)
        .header(ACCEPT, "application/json, text/plain, */*")
        .bearer_auth(provider.auth.api_key.trim());
    let response = client.send(request, "请求 API 密钥额度").await?;
    let status = response.status;
    let body = response.body;
    let data = parse_success_data(&status, body, "API 密钥额度")?;
    let quota_unlimited =
        extract_bool_field(&data, &["unlimited_quota", "unlimitedQuota"]).unwrap_or(false);
    let available_raw = extract_i64_field(&data, &["total_available", "totalAvailable"])
        .unwrap_or(0)
        .max(0);
    let used_raw = extract_i64_field(&data, &["total_used", "totalUsed"]).unwrap_or(0);
    let (available, quota_display) = if quota_unlimited {
        let (_, quota_display) = convert_quota_value(0, &site);
        (0.0, quota_display)
    } else {
        convert_quota_value(available_raw, &site)
    };
    let (used, _) = convert_quota_value(used_raw, &site);

    Ok(QuotaProfile {
        available,
        used,
        quota_scope: ProviderQuotaScope::Token,
        quota_unlimited,
        quota_display,
        site,
        display_name: String::new(),
        username: extract_string_field(&data, &["name", "Name"]).unwrap_or_default(),
        user_id: String::new(),
        login_username: String::new(),
        group: token_group(&data, provider),
    })
}

/// API Key 卡片的分组来自 Key 自己：优先取额度接口返回的 group，其次是本机
/// 为该 Key 保存的分组。两者都没有时留空，由价目接口回退到 default。
fn token_group(data: &Value, provider: &Provider) -> String {
    extract_string_field(data, &["group", "Group"])
        .map(|group| group.trim().to_string())
        .filter(|group| !group.is_empty())
        .or_else(|| {
            let current = provider.auth.api_key.trim();
            provider
                .auth
                .api_key_options
                .iter()
                .find(|option| option.key.trim() == current && !option.group.trim().is_empty())
                .map(|option| option.group.trim().to_string())
        })
        .or_else(|| {
            provider
                .auth
                .api_key_options
                .iter()
                .find(|option| !option.group.trim().is_empty())
                .map(|option| option.group.trim().to_string())
        })
        .unwrap_or_default()
}

/// 订阅接口是 NewAPI 后来才有的能力，旧站点会 404 或返回空列表。订阅窗口
/// 只补充信息，失败时保持钱包余额可用，因此这里把每个错误都收口成空列表。
async fn fetch_subscription_windows(
    client: &ProviderTransport,
    provider: &Provider,
    site: &SiteMetadata,
) -> Vec<ProviderQuotaWindow> {
    let Ok(url) = build_url(
        &normalize_base_url(&provider.identity.base_url),
        "/api/subscription/self",
    ) else {
        return Vec::new();
    };
    let mut request = client
        .get(url)
        .timeout(Duration::from_secs(8))
        .header(USER_AGENT, USER_AGENT_VALUE)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/plain, */*")
        .header(ORIGIN, provider.identity.base_url.trim())
        .header(REFERER, format!("{}/", provider.identity.base_url.trim()));
    request = apply_auth_headers(request, provider);
    request = apply_session_cookie(request, provider);

    let Ok(response) = client.send(request, "请求订阅额度").await else {
        return Vec::new();
    };
    if !response.status.is_success() {
        return Vec::new();
    }
    let Ok(decoded) = serde_json::from_str::<Value>(&response.body) else {
        return Vec::new();
    };
    if decoded.get("success").and_then(Value::as_bool) != Some(true) {
        return Vec::new();
    }
    let data = decoded.get("data").cloned().unwrap_or(decoded);
    subscription::subscription_windows(&data, site)
}

fn preferred_login_username(username: Option<&str>, email: Option<&str>) -> String {
    [username, email]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_string()
}

fn validate_credentials(provider: &Provider) -> Result<(), String> {
    match provider.auth.mode {
        AuthMode::ApiKey if provider.auth.api_key.trim().is_empty() => {
            Err("缺少 API 密钥".to_string())
        }
        AuthMode::AccessToken
            if provider.auth.access_token.trim().is_empty()
                || provider.auth.api_user.trim().is_empty() =>
        {
            Err("缺少访问令牌或 API User ID".to_string())
        }
        AuthMode::Session
            if !crate::models::provider_domain::auth::has_session(provider)
                || provider.auth.api_user.trim().is_empty() =>
        {
            Err("缺少会话 Cookie 或 API User ID".to_string())
        }
        AuthMode::Password => Err("账号密码尚未完成登录".to_string()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProviderInput;

    fn provider_with_credentials(
        auth_mode: AuthMode,
        api_key: &str,
        access_token: &str,
        session_cookie: &str,
        api_user: &str,
    ) -> Provider {
        Provider::from_input(
            ProviderInput {
                identity: crate::models::ProviderIdentityInput {
                    name: "Relay".to_string(),
                    base_url: "https://relay.example.com".to_string(),
                    ..crate::models::ProviderIdentityInput::default()
                },
                auth: crate::models::ProviderAuth {
                    mode: auth_mode,
                    api_key: api_key.to_string(),
                    access_token: access_token.to_string(),
                    session_cookie: session_cookie.to_string(),
                    api_user: api_user.to_string(),
                    ..ProviderInput::default().auth
                },
                ..ProviderInput::default()
            },
            "provider-test".to_string(),
        )
    }

    #[test]
    fn api_key_connection_test_isolates_user_credentials() {
        let mut provider = provider_with_credentials(
            AuthMode::ApiKey,
            "sk-test",
            "access-token",
            "session=session-cookie",
            "1001",
        );

        connection::isolate_test_credentials(&mut provider, AuthMode::ApiKey);

        assert_eq!(provider.auth.api_key, "sk-test");
        assert!(provider.auth.access_token.is_empty());
        assert!(provider.auth.session_cookie.is_empty());
        assert!(provider.auth.api_user.is_empty());
        assert!(matches!(provider.auth.mode, AuthMode::ApiKey));
    }

    #[test]
    fn preferred_login_username_uses_username_before_email() {
        assert_eq!(
            preferred_login_username(Some("alice"), Some("alice@example.com")),
            "alice"
        );
    }

    #[test]
    fn preferred_login_username_uses_email_when_username_is_empty() {
        assert_eq!(
            preferred_login_username(Some("  "), Some("alice@example.com")),
            "alice@example.com"
        );
    }

    #[test]
    fn refresh_failures_map_rejected_credentials_to_the_credential_kind() {
        // 文案集合本身由 provider_domain::failure 的测试覆盖；这里确认刷新
        // 路径把它映射成会进入长冷却的凭据失败，其余错误保持瞬时失败。
        assert_eq!(
            classify_refresh_failure("登录会话已过期或已撤销，请重新登录并导入"),
            Some(ProviderFailureKind::Credential)
        );
        assert_eq!(
            classify_refresh_failure("HTTP 401: unauthorized"),
            Some(ProviderFailureKind::Credential)
        );
        assert_eq!(
            classify_refresh_failure("请求余额失败: connection refused"),
            None
        );
        assert_eq!(classify_refresh_failure("HTTP 503: maintenance"), None);
    }

    #[tokio::test]
    async fn quota_refresh_reuses_access_token_fallback_for_subscription_windows() {
        use crate::adapters::test_support::{serve, Reply};

        let status = r#"{"success":true,"data":{"quota_per_unit":500000}}"#;
        let unauthorized = r#"{"success":false,"message":"Unauthorized, invalid access token"}"#;
        let user_self = r#"{"success":true,"data":{"id":42,"username":"alice","quota":1000000,"used_quota":500000}}"#;
        let subscriptions = r#"{"success":true,"data":{"subscriptions":[{"id":1,"status":"active","amount_total":2500000,"amount_used":500000}]}}"#;
        let (mut provider, requests, server) = serve(vec![
            Reply(200, status),
            Reply(401, unauthorized),
            Reply(200, status),
            Reply(200, user_self),
            Reply(200, subscriptions),
        ]);
        provider.auth.mode = AuthMode::Session;
        provider.auth.session_cookie = "session=legacy-cookie".into();
        provider.auth.access_token = "pat-token".into();
        provider.auth.api_user = "42".into();

        let client = crate::adapters::transport::build_client(
            &crate::models::AppSettings::default(),
            &provider,
        )
        .await
        .unwrap();
        let (refreshed, failure) = refresh_provider(&client, &provider).await;
        server.join().unwrap();

        assert_eq!(failure, None);
        assert_eq!(refreshed.auth.mode, AuthMode::Session);
        assert_eq!(refreshed.quota.available, 2.0);
        assert_eq!(refreshed.quota.windows.len(), 1);
        assert_eq!(refreshed.quota.windows[0].limit, 5.0);
        let requests = requests.try_iter().collect::<Vec<_>>();
        let sub_request = requests
            .iter()
            .find(|request| request.contains("/api/subscription/self"))
            .expect("subscription request");
        assert!(sub_request
            .to_ascii_lowercase()
            .contains("authorization: bearer pat-token"));
        assert!(!sub_request.to_ascii_lowercase().contains("\r\ncookie:"));
    }
}
