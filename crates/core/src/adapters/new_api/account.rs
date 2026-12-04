use crate::models::Provider;
use reqwest::Method;
use serde_json::json;

use super::http::{
    build_url, build_user_request, dashboard_access_token, provider_user_management_context,
    ProviderTransport, UserCredential,
};
use super::response::{parse_success_data, send_text};

pub async fn update_user_profile(
    client: &ProviderTransport,
    provider: &Provider,
    username: &str,
    display_name: &str,
) -> Result<String, String> {
    let username = username.trim();
    if username.is_empty() {
        return Err("用户名不能为空".to_string());
    }
    let (base_url, api_user, credential) = provider_user_management_context(provider)?;
    let url = build_url(&base_url, "/api/user/self")?;
    let request = build_user_request(client, Method::PUT, url, &base_url, &api_user, credential)
        .json(&json!({
            "username": username,
            "display_name": display_name.trim(),
        }));

    let (status, body) = send_text(client, request, "修改账号资料").await?;
    parse_success_data(&status, body, "修改账号资料")?;
    Ok("账号资料已更新".to_string())
}

pub async fn redeem_code(
    client: &ProviderTransport,
    provider: &Provider,
    code: &str,
) -> Result<String, String> {
    let code = code.trim();
    if code.is_empty() {
        return Err("请输入兑换码".to_string());
    }
    let (base_url, api_user, credential) = provider_user_management_context(provider)?;
    let url = build_url(&base_url, "/api/user/topup")?;
    let request = build_user_request(client, Method::POST, url, &base_url, &api_user, credential)
        .json(&json!({ "key": code }));

    let (status, body) = send_text(client, request, "兑换码兑换").await?;
    parse_success_data(&status, body, "兑换码兑换")?;
    Ok("兑换成功，余额已更新".to_string())
}

pub async fn change_user_password(
    client: &ProviderTransport,
    provider: &Provider,
    original_password: &str,
    password: &str,
) -> Result<String, String> {
    let original_password = original_password.trim();
    let password = password.trim();
    if password.is_empty() {
        return Err("请输入新密码".to_string());
    }

    let (base_url, api_user, credential) = provider_user_management_context(provider)?;
    let using_pat = matches!(credential, UserCredential::AccessToken(_))
        && dashboard_access_token(provider).is_none();
    let url = build_url(&base_url, "/api/user/self")?;
    let request = build_user_request(client, Method::PUT, url, &base_url, &api_user, credential)
        .json(&password_payload(original_password, password));

    let (status, body) = send_text(client, request, "修改用户密码").await?;
    parse_success_data(&status, body, "修改用户密码")
        .map_err(|message| password_change_failure(message, using_pat))?;
    Ok("密码已更新".to_string())
}

fn password_payload(original_password: &str, password: &str) -> serde_json::Value {
    let original_password = original_password.trim();
    // 新API 的账号可能来自 OAuth，本来就没有原密码；首次设置密码时发送空
    // 字符串会让部分版本把它当成一次“修改”，这里直接省略原密码字段。
    let mut payload = json!({ "password": password });
    if !original_password.is_empty() {
        payload["original_password"] = json!(original_password);
    }
    payload
}

/// 新版 NewAPI 的密码修改强制要求安全验证（`X-Security-Proof`）。访问令牌
/// 无法取得验证证明，站点可能返回明确的安全验证提示，或直接返回 401
/// `AUTH_UNAUTHORIZED`；把原始英文错误换成可执行的下一步，否则用户只会看到
/// 一句与当前操作无关的认证提示。
fn password_change_failure(message: String, using_pat: bool) -> String {
    let lower = message.to_ascii_lowercase();
    let requires_proof = lower.contains("security verification")
        || lower.contains("security proof")
        || lower.contains("x-security-proof")
        || lower.contains("verification required")
        || message.contains("安全验证");
    let pat_unauthorized = using_pat
        && (lower.contains("http 401")
            || lower.contains("auth_unauthorized")
            || lower.contains("unauthorized"));
    if requires_proof || pat_unauthorized {
        format!(
            "{message}；站点要求先完成安全验证，访问令牌无法完成这一步。请登录站点修改密码，或使用“登录并导入”后再试"
        )
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::test_support::{serve, Reply};
    use crate::models::AppSettings;

    async fn client(provider: &Provider) -> crate::adapters::transport::ProviderTransport {
        crate::adapters::transport::build_client(&AppSettings::default(), provider)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn profile_update_sends_only_editable_profile_fields() {
        let (provider, requests, server) = serve(vec![Reply(200, r#"{"success":true,"data":{}}"#)]);
        let client = client(&provider).await;
        let message = update_user_profile(&client, &provider, " alice ", " Alice ")
            .await
            .unwrap();
        server.join().unwrap();
        let request = requests.recv().unwrap();
        assert!(request.starts_with("PUT /relay/api/user/self "));
        assert!(request.contains("\"username\":\"alice\""));
        assert!(request.contains("\"display_name\":\"Alice\""));
        assert!(!request.contains("password"));
        assert_eq!(message, "账号资料已更新");
    }

    #[tokio::test]
    async fn profile_update_rejects_an_empty_username_before_sending() {
        let (provider, _requests, _server) = serve(Vec::new());
        let client = client(&provider).await;
        let error = update_user_profile(&client, &provider, "  ", "Alice")
            .await
            .unwrap_err();
        assert!(error.contains("用户名不能为空"));
    }

    #[test]
    fn password_change_omits_an_empty_original_password() {
        let payload = password_payload("  ", "new-password");
        assert_eq!(
            payload.get("password").and_then(|value| value.as_str()),
            Some("new-password")
        );
        assert!(payload.get("original_password").is_none());
        let payload = password_payload("old-password", "new-password");
        assert_eq!(
            payload
                .get("original_password")
                .and_then(|value| value.as_str()),
            Some("old-password")
        );
    }

    #[test]
    fn password_change_explains_the_security_verification_requirement() {
        let message = password_change_failure(
            "The current sign-in method does not support security verification".to_string(),
            false,
        );
        assert!(message.contains("安全验证"), "{message}");
        assert!(message.contains("登录并导入"), "{message}");
        let pat_401 = password_change_failure(
            r#"HTTP 401: {"code":"AUTH_UNAUTHORIZED","message":"Unauthorized","success":false}"#
                .to_string(),
            true,
        );
        assert!(pat_401.contains("安全验证"), "{pat_401}");
        assert!(pat_401.contains("登录并导入"), "{pat_401}");
        assert!(
            !password_change_failure("HTTP 401: Unauthorized".to_string(), false)
                .contains("安全验证"),
            "非访问令牌的普通 401 不应误导为访问令牌限制"
        );
        assert!(
            !password_change_failure("原密码错误".to_string(), true).contains("安全验证"),
            "普通密码错误不应被改写成安全验证提示"
        );
    }

    #[tokio::test]
    async fn redemption_posts_the_code_and_surfaces_the_site_message() {
        let (provider, requests, server) = serve(vec![Reply(
            200,
            r#"{"success":true,"data":500000,"message":"兑换成功"}"#,
        )]);
        let client = client(&provider).await;
        let message = redeem_code(&client, &provider, " CODE-42 ").await.unwrap();
        server.join().unwrap();
        let request = requests.recv().unwrap();
        assert!(request.starts_with("POST /relay/api/user/topup "));
        assert!(request.contains("\"key\":\"CODE-42\""));
        assert!(message.contains("余额已更新"));
    }

    #[tokio::test]
    async fn redemption_rejects_an_empty_code_before_sending() {
        let (provider, _requests, _server) = serve(Vec::new());
        let client = client(&provider).await;
        let error = redeem_code(&client, &provider, " ").await.unwrap_err();
        assert!(error.contains("请输入兑换码"));
    }
}
