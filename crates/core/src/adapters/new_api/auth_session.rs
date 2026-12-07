//! NewAPI v1 dashboard JWTs and rotating refresh cookies. PATs stay separate.
use crate::{
    adapters::{protocol::contracts::ProviderOperationOutcome, transport::TransportResponse},
    models::{AppSettings, AuthMode, NewApiSession, Provider},
    util::unix_secs,
};
use reqwest::header::{ACCEPT, COOKIE, ORIGIN, REFERER, SET_COOKIE};
use serde_json::Value;

use super::http::{build_client, build_url, normalize_base_url, ProviderTransport};

pub(super) enum SessionError {
    Expired,
    Failed(String),
}

impl SessionError {
    pub(super) fn message(&self) -> String {
        match self {
            Self::Expired => "登录会话已过期或已撤销，请重新登录并导入".to_string(),
            Self::Failed(message) => message.clone(),
        }
    }
}

pub(super) fn cookie_value(raw: &str, name: &str) -> Option<String> {
    raw.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        (key.trim() == name && !value.trim().is_empty()).then(|| value.trim().to_string())
    })
}

fn response_refresh_cookie(response: &TransportResponse) -> Option<String> {
    response
        .headers
        .get_all(SET_COOKIE)
        .iter()
        .find_map(|header| {
            cookie_value(header.to_str().ok()?.split(';').next()?, "new_api_refresh")
        })
}

pub(super) fn active(provider: &Provider) -> bool {
    matches!(provider.auth.mode, AuthMode::Session | AuthMode::Password)
        && (provider.auth.new_api_session.is_some()
            || cookie_value(&provider.auth.session_cookie, "new_api_refresh").is_some())
}

pub(super) fn needs_refresh(session: &NewApiSession, now: i64) -> bool {
    session.access_token.is_empty()
        || session
            .access_expires_at
            .is_none_or(|expiry| expiry <= now + 60)
}

pub(super) fn authenticated_bundle(
    provider: &Provider,
    response: &TransportResponse,
    data: &Value,
) -> Result<Provider, String> {
    let token = data
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("登录响应缺少访问令牌")?;
    let user = data.get("user").ok_or("登录响应缺少账号信息")?;
    let user_id = user
        .get("id")
        .and_then(|value| {
            value
                .as_i64()
                .map(|v| v.to_string())
                .or_else(|| value.as_str().map(str::to_string))
        })
        .filter(|s| !s.is_empty())
        .ok_or("登录响应缺少用户 ID")?;
    if !provider.auth.api_user.is_empty() && provider.auth.api_user != user_id {
        return Err("登录响应的账号与当前中转站不一致，请重新导入".to_string());
    }
    let session_id = data
        .pointer("/session/sid")
        .or_else(|| data.pointer("/session/id"))
        .or_else(|| data.get("session_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("登录响应缺少会话标识")?;
    let refresh_cookie = response_refresh_cookie(response).ok_or("登录响应缺少刷新 Cookie")?;
    let access_expires_at = extract_access_expires_at(data, unix_secs() as i64)
        .ok_or("登录响应缺少令牌有效期，无法自动维护会话")?;
    let mut authenticated = provider.clone();
    authenticated.auth.mode = AuthMode::Session;
    authenticated.auth.api_user = user_id;
    // Business APIs only receive the JWT; never forward refresh credentials to
    // quota/check-in endpoints or mix a new session with an old classic cookie.
    authenticated.auth.session_cookie.clear();
    authenticated.auth.new_api_session = Some(NewApiSession {
        refresh_cookie,
        session_id: session_id.to_string(),
        access_token: token.to_string(),
        access_expires_at: Some(access_expires_at),
    });
    if authenticated.auth.login_username.is_empty() {
        authenticated.auth.login_username = user
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
    }
    Ok(authenticated)
}

pub(super) async fn authenticate(
    client: &ProviderTransport,
    provider: &Provider,
) -> Result<Provider, SessionError> {
    if let Some(session) = &provider.auth.new_api_session {
        if !needs_refresh(session, unix_secs() as i64) {
            let mut authenticated = provider.clone();
            authenticated.auth.mode = AuthMode::Session;
            return Ok(authenticated);
        }
    }
    let refresh_cookie = provider
        .auth
        .new_api_session
        .as_ref()
        .map(|s| s.refresh_cookie.clone())
        .or_else(|| cookie_value(&provider.auth.session_cookie, "new_api_refresh"))
        .filter(|s| !s.is_empty())
        .ok_or(SessionError::Expired)?;
    let base = normalize_base_url(&provider.identity.base_url);
    let url = build_url(&base, "/api/user/auth/refresh").map_err(SessionError::Failed)?;
    let origin = url.origin().ascii_serialization();
    let request = client
        .post(url)
        .header(COOKIE, format!("new_api_refresh={refresh_cookie}"))
        .header(ORIGIN, origin)
        .header(REFERER, format!("{base}/"))
        .header(ACCEPT, "application/json");
    let response = client
        .send(request, "续期登录会话")
        .await
        .map_err(SessionError::Failed)?;
    let payload: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
    if response.status.as_u16() == 401 {
        return Err(SessionError::Expired);
    }
    if !response.status.is_success()
        || payload.get("success").and_then(Value::as_bool) != Some(true)
    {
        return Err(classify_refresh_failure(
            response.status,
            &response.body,
            &payload,
        ));
    }
    authenticated_bundle(provider, &response, &payload["data"]).map_err(SessionError::Failed)
}

fn extract_access_expires_at(data: &Value, now_secs: i64) -> Option<i64> {
    if let Some(raw) = super::response::extract_i64_field(
        data,
        &["access_expires_at", "accessExpiresAt", "expires_at"],
    )
    .filter(|expiry| *expiry > 0)
    {
        // 部分站点可能返回毫秒级时间戳，统一折算为秒。
        return Some(if raw >= 10_000_000_000 {
            raw / 1_000
        } else {
            raw
        });
    }
    let expires_in = super::response::extract_i64_field(
        data,
        &["access_expires_in", "accessExpiresIn", "expires_in"],
    )
    .filter(|seconds| *seconds > 0)?;
    Some(now_secs.saturating_add(expires_in))
}

fn classify_refresh_failure(
    status: reqwest::StatusCode,
    body: &str,
    payload: &Value,
) -> SessionError {
    let code = payload.get("code").and_then(Value::as_str);
    let raw_message = payload
        .get("message")
        .or_else(|| payload.get("msg"))
        .and_then(Value::as_str);
    let detail = if !status.is_success() {
        super::response::format_http_error(status, body)
    } else if code.is_some() || raw_message.is_some_and(|m| !m.trim().is_empty()) {
        super::response::explain_api_error(code, raw_message.unwrap_or(""), None)
    } else {
        format!("HTTP {}", status.as_u16())
    };
    if is_refresh_session_expired(code, raw_message, &detail) {
        return SessionError::Expired;
    }
    SessionError::Failed(format!("登录会话续期失败（{detail}），可稍后重试"))
}

fn is_refresh_session_expired(code: Option<&str>, raw_message: Option<&str>, detail: &str) -> bool {
    let code_upper = code.unwrap_or_default().trim().to_ascii_uppercase();
    if matches!(
        code_upper.as_str(),
        "AUTH_UNAUTHORIZED"
            | "SESSION_EXPIRED"
            | "SESSION_REVOKED"
            | "REFRESH_TOKEN_EXPIRED"
            | "REFRESH_TOKEN_INVALID"
            | "REFRESH_TOKEN_REVOKED"
            | "TOKEN_EXPIRED"
    ) {
        return true;
    }
    let combined = format!("{} {detail}", raw_message.unwrap_or_default());
    let lower = combined.to_ascii_lowercase();
    lower.contains("refresh token expired")
        || lower.contains("invalid refresh token")
        || lower.contains("refresh token revoked")
        || lower.contains("refresh token reused")
        || lower.contains("session expired")
        || lower.contains("session revoked")
        || combined.contains("会话已过期")
        || combined.contains("会话已撤销")
        || combined.contains("刷新令牌已过期")
        || combined.contains("刷新令牌无效")
}

fn has_password_credentials(provider: &Provider) -> bool {
    matches!(provider.auth.mode, AuthMode::Password)
        && !provider.auth.login_username.trim().is_empty()
        && !provider.auth.login_password.trim().is_empty()
}

/// Service preflight persists the new refresh cookie before the business API.
/// Expiry invalidation is also an explicit patch even though the operation fails.
pub async fn prepare_authentication(
    settings: &AppSettings,
    provider: &Provider,
) -> Result<ProviderOperationOutcome<Result<(), String>>, String> {
    let client = build_client(settings, provider).await?;
    let authenticated = if active(provider) {
        match authenticate(&client, provider).await {
            Ok(value) => value,
            Err(SessionError::Expired) => {
                let mut expired = provider.clone();
                expired.auth.new_api_session = None;
                expired.auth.session_cookie.clear();
                // 账号密码模式持有可重登凭据：刷新 Cookie 过期或撤销时原地用密码
                // 重新建立会话，避免白白失败并把站点打入 6 小时凭据冷却。
                if has_password_credentials(provider) {
                    match super::http::login_password_provider(&client, &expired).await {
                        Ok(relogged) => {
                            return Ok(ProviderOperationOutcome::authenticated(
                                provider,
                                relogged,
                                Ok(()),
                            ));
                        }
                        Err(login_error) => {
                            return Ok(ProviderOperationOutcome::authenticated(
                                provider,
                                expired,
                                Err(format!(
                                    "{}；自动重新登录失败: {login_error}",
                                    SessionError::Expired.message()
                                )),
                            ));
                        }
                    }
                }
                return Ok(ProviderOperationOutcome::authenticated(
                    provider,
                    expired,
                    Err(SessionError::Expired.message()),
                ));
            }
            Err(error) => return Err(error.message()),
        }
    } else {
        super::http::authenticate_password_provider(&client, provider).await?
    };
    Ok(ProviderOperationOutcome::authenticated(
        provider,
        authenticated,
        Ok(()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProviderInput;
    use reqwest::{header::HeaderMap, StatusCode, Url};

    #[test]
    fn modern_login_keeps_pat_separate_and_captures_httponly_refresh_cookie() {
        let mut original = Provider::from_input(ProviderInput::default(), "fixture".into());
        original.auth.access_token = "configured-pat".into();
        let mut headers = HeaderMap::new();
        headers.insert(
            SET_COOKIE,
            "new_api_refresh=rotated; Path=/api/user/auth; HttpOnly; Secure"
                .parse()
                .unwrap(),
        );
        let response = TransportResponse {
            status: StatusCode::OK,
            headers,
            body: String::new(),
            url: Url::parse("https://example.test/api/user/login").unwrap(),
        };
        let data = serde_json::json!({ "access_token": "dashboard-jwt", "access_expires_at": 900, "user": {"id": 42}, "session": {"sid": "login-session"} });
        let authenticated = authenticated_bundle(&original, &response, &data).unwrap();
        assert_eq!(authenticated.auth.access_token, "configured-pat");
        let session = authenticated.auth.new_api_session.unwrap();
        assert_eq!(session.refresh_cookie, "rotated");
        assert!(!needs_refresh(&session, 839));
        assert!(needs_refresh(&session, 840));
        assert!(authenticated.auth.session_cookie.is_empty());
        let mut missing_expiry = data;
        missing_expiry
            .as_object_mut()
            .unwrap()
            .remove("access_expires_at");
        assert!(authenticated_bundle(&original, &response, &missing_expiry).is_err());
    }

    #[test]
    fn explicit_pat_never_consumes_a_cached_dashboard_refresh_cookie() {
        let mut provider = Provider::from_input(ProviderInput::default(), "fixture".into());
        provider.auth.mode = AuthMode::AccessToken;
        provider.auth.session_cookie = "new_api_refresh=unused".into();
        assert!(!active(&provider));
    }

    #[test]
    fn authenticated_bundle_supports_expires_in_ms_timestamp_and_session_id_variants() {
        let original = Provider::from_input(ProviderInput::default(), "fixture".into());
        let mut headers = HeaderMap::new();
        headers.insert(
            SET_COOKIE,
            "new_api_refresh=rotated; Path=/api/user/auth; HttpOnly"
                .parse()
                .unwrap(),
        );
        let response = TransportResponse {
            status: StatusCode::OK,
            headers,
            body: String::new(),
            url: Url::parse("https://example.test/api/user/login").unwrap(),
        };
        let with_expires_in = serde_json::json!({
            "access_token": "dashboard-jwt",
            "access_expires_in": 900,
            "user": { "id": 42 },
            "session": { "id": "alt-sid" }
        });
        let bundled = authenticated_bundle(&original, &response, &with_expires_in).unwrap();
        let session = bundled.auth.new_api_session.unwrap();
        assert_eq!(session.session_id, "alt-sid");
        assert!(session.access_expires_at.unwrap() > 1_000_000_000);

        assert_eq!(
            extract_access_expires_at(
                &serde_json::json!({ "access_expires_at": 1_800_000_000_000_i64 }),
                1_700_000_000
            ),
            Some(1_800_000_000)
        );
    }

    #[test]
    fn classify_refresh_failure_distinguishes_revoked_session_from_transient_error() {
        let revoked_body =
            r#"{"success":false,"code":"SESSION_REVOKED","message":"session revoked"}"#;
        let revoked_payload: Value = serde_json::from_str(revoked_body).unwrap();
        assert!(matches!(
            classify_refresh_failure(StatusCode::FORBIDDEN, revoked_body, &revoked_payload),
            SessionError::Expired
        ));

        let gateway_body = "<html>502 Bad Gateway</html>";
        let err = classify_refresh_failure(StatusCode::BAD_GATEWAY, gateway_body, &Value::Null);
        match err {
            SessionError::Failed(message) => {
                assert!(message.contains("HTTP 502"));
                assert!(message.contains("可稍后重试"));
            }
            SessionError::Expired => panic!("502 不应误判为会话撤销"),
        }
    }
}
