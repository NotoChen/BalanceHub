use crate::adapters::transport::ProviderTransport;
use reqwest::StatusCode;
use serde_json::Value;

/// NewAPI 各接口共用的发送器。明确命中盾页时由 ProviderTransport 求解并有限重放；
/// 未命中挑战时仍只发送一次普通 HTTP 请求。
pub async fn send_text(
    client: &ProviderTransport,
    request: reqwest::RequestBuilder,
    context: &str,
) -> Result<(StatusCode, String), String> {
    let response = client.send(request, context).await?;
    Ok((response.status, response.body))
}

pub fn parse_success_data(
    status: &StatusCode,
    body: String,
    context: &str,
) -> Result<Value, String> {
    if !status.is_success() {
        return Err(format_http_error(*status, &body));
    }

    let decoded = serde_json::from_str::<Value>(&body)
        .map_err(|err| format!("解析{context}响应失败: {err}: {}", trim_message(&body)))?;

    // Most NewAPI endpoints use `success`; the token-usage endpoint follows
    // its OpenAI-compatible response shape and uses boolean `code` instead.
    // Accept only an explicit boolean from either contract so arbitrary JSON
    // cannot be mistaken for a successful business response.
    let success = decoded
        .get("success")
        .and_then(Value::as_bool)
        .or_else(|| decoded.get("code").and_then(Value::as_bool))
        .ok_or_else(|| {
            format!(
                "{context}响应缺少 success/code 字段: {}",
                trim_message(&body)
            )
        })?;
    if !success {
        let code = decoded.get("code").and_then(Value::as_str);
        let message = decoded
            .get("message")
            .or_else(|| decoded.get("msg"))
            .and_then(Value::as_str)
            .unwrap_or("接口返回失败");
        return Err(explain_api_error(code, message, None));
    }

    Ok(decoded.get("data").cloned().unwrap_or(decoded))
}

/// 统一解包 NewAPI 非 2xx 响应：优先提取 JSON 的 `code` 和 `message`/`msg`，
/// 把新版 NewAPI 的令牌退役、过期和权限不足错误转成带下一步动作的中文提示，
/// 避免把整段原始 JSON 原样展示在卡片上。
pub fn format_http_error(status: StatusCode, body: &str) -> String {
    if let Ok(decoded) = serde_json::from_str::<Value>(body) {
        let code = decoded.get("code").and_then(Value::as_str);
        let message = decoded
            .get("message")
            .or_else(|| decoded.get("msg"))
            .and_then(Value::as_str)
            .map(trim_message)
            .unwrap_or_default();
        if code.is_some() || !message.is_empty() {
            return explain_api_error(code, &message, Some(status));
        }
    }
    let detail = trim_message(body);
    if detail.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        format!("HTTP {}: {detail}", status.as_u16())
    }
}

pub fn explain_api_error(code: Option<&str>, message: &str, status: Option<StatusCode>) -> String {
    let code_upper = code.map(|value| value.trim().to_ascii_uppercase());
    let clean_message = trim_message(message);
    let lower = clean_message.to_ascii_lowercase();
    let suffix = status
        .map(|s| format!("（HTTP {}）", s.as_u16()))
        .unwrap_or_default();

    if code_upper.as_deref() == Some("ACCESS_TOKEN_LEGACY_RETIRED")
        || lower.contains("legacy access tokens have been retired")
    {
        return format!(
            "旧版访问令牌已退役，请到站点安全设置创建新版访问令牌，或使用“登录并导入”{suffix}"
        );
    }
    if code_upper.as_deref() == Some("ACCESS_TOKEN_EXPIRED")
        || lower.contains("access token has expired")
    {
        return format!("访问令牌已过期，请到站点安全设置重新创建，或使用“登录并导入”{suffix}");
    }
    if code_upper.as_deref() == Some("ACCESS_TOKEN_SCOPE_DENIED") {
        return format!(
            "当前访问令牌缺少该操作权限，请在站点安全设置补充对应权限，或改用“登录并导入”{suffix}"
        );
    }
    if code_upper.as_deref() == Some("ACCESS_TOKEN_ROUTE_UNDECLARED") {
        return format!("当前接口不支持访问令牌调用，请改用“登录并导入”或账号密码{suffix}");
    }

    match (
        status,
        clean_message.is_empty(),
        code.filter(|c| !c.trim().is_empty()),
    ) {
        (Some(status), false, _) => format!("HTTP {}: {clean_message}", status.as_u16()),
        (Some(status), true, Some(code)) => format!("HTTP {}: {}", status.as_u16(), code.trim()),
        (Some(status), true, None) => format!("HTTP {}", status.as_u16()),
        (None, false, _) => clean_message,
        (None, true, Some(code)) => code.trim().to_string(),
        (None, true, None) => "接口返回失败".to_string(),
    }
}

pub fn extract_token_items(data: &Value) -> Vec<Value> {
    if let Some(items) = data.get("items").and_then(Value::as_array) {
        return items.clone();
    }

    if let Some(items) = data.as_array() {
        return items.clone();
    }

    if let Some(object) = data.as_object() {
        return object
            .values()
            .filter(|value| value.as_object().is_some())
            .cloned()
            .collect();
    }

    Vec::new()
}

pub fn extract_usage_items(data: &Value) -> Vec<Value> {
    if let Some(items) = data.get("items").and_then(Value::as_array) {
        return items.clone();
    }

    if let Some(items) = data.as_array() {
        return items.clone();
    }

    Vec::new()
}

pub fn extract_string_field(value: &Value, field_names: &[&str]) -> Option<String> {
    field_names.iter().find_map(|field_name| {
        let item = value.get(*field_name)?;
        if let Some(text) = item.as_str() {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        if item.is_number() {
            return Some(item.to_string());
        }
        None
    })
}

pub fn extract_i64_field(value: &Value, field_names: &[&str]) -> Option<i64> {
    field_names.iter().find_map(|field_name| {
        value.get(*field_name).and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_u64().and_then(|number| i64::try_from(number).ok()))
                .or_else(|| value.as_f64().map(|number| number as i64))
                .or_else(|| {
                    value
                        .as_str()
                        .and_then(|text| text.trim().parse::<i64>().ok())
                })
        })
    })
}

pub fn extract_bool_field(value: &Value, field_names: &[&str]) -> Option<bool> {
    field_names.iter().find_map(|field_name| {
        value.get(*field_name).and_then(|item| {
            item.as_bool()
                .or_else(|| item.as_i64().map(|number| number != 0))
        })
    })
}

pub fn extract_f64_field(value: &Value, field_names: &[&str]) -> Option<f64> {
    field_names.iter().find_map(|field_name| {
        value.get(*field_name).and_then(|item| {
            item.as_f64().or_else(|| {
                item.as_str()
                    .and_then(|text| text.trim().parse::<f64>().ok())
            })
        })
    })
}

pub fn trim_message(value: &str) -> String {
    const MAX_LEN: usize = 300;
    let text = value.trim();
    // 按字符（而非字节）截断：HTTP 错误页常含中文/多字节字符，按字节切片会在字符边界中间 panic。
    let truncated: String = text.chars().take(MAX_LEN).collect();
    if truncated.len() < text.len() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::parse_success_data;
    use reqwest::StatusCode;

    #[test]
    fn rejects_success_response_without_success_flag() {
        let error = parse_success_data(
            &StatusCode::OK,
            r#"{"data": {"id": 1}}"#.to_string(),
            "测试",
        )
        .expect_err("missing success must not be accepted");
        assert!(error.contains("缺少 success/code"));
    }

    #[test]
    fn unwraps_explicit_success_data() {
        let value = parse_success_data(
            &StatusCode::OK,
            r#"{"success":true,"data":{"id":1}}"#.to_string(),
            "测试",
        )
        .expect("success response should parse");
        assert_eq!(value["id"], 1);
    }

    #[test]
    fn accepts_token_usage_code_flag() {
        let value = parse_success_data(
            &StatusCode::OK,
            r#"{"code":true,"data":{"total_available":10}}"#.to_string(),
            "API 密钥额度",
        )
        .expect("token usage response should parse");
        assert_eq!(value["total_available"], 10);
    }

    #[test]
    fn rejects_false_token_usage_code_flag() {
        let error = parse_success_data(
            &StatusCode::OK,
            r#"{"code":false,"message":"无效密钥"}"#.to_string(),
            "API 密钥额度",
        )
        .expect_err("failed token usage response must be rejected");
        assert!(error.contains("无效密钥"));
    }

    #[test]
    fn formats_modern_newapi_token_error_codes_into_actionable_chinese() {
        let retired = super::format_http_error(
            StatusCode::UNAUTHORIZED,
            r#"{"code":"ACCESS_TOKEN_LEGACY_RETIRED","message":"Legacy access tokens have been retired. Create a new access token in security settings","success":false}"#,
        );
        assert!(retired.contains("旧版访问令牌已退役"), "{retired}");
        assert!(retired.contains("HTTP 401"), "{retired}");
        assert!(!retired.contains("{\"code\""), "{retired}");

        let expired = super::format_http_error(
            StatusCode::UNAUTHORIZED,
            r#"{"code":"ACCESS_TOKEN_EXPIRED","message":"Access token has expired","success":false}"#,
        );
        assert!(expired.contains("访问令牌已过期"), "{expired}");

        let scope = super::format_http_error(
            StatusCode::FORBIDDEN,
            r#"{"code":"ACCESS_TOKEN_SCOPE_DENIED","message":"insufficient scope","success":false}"#,
        );
        assert!(scope.contains("缺少该操作权限"), "{scope}");

        let route = super::format_http_error(
            StatusCode::FORBIDDEN,
            r#"{"code":"ACCESS_TOKEN_ROUTE_UNDECLARED","message":"route not allowed","success":false}"#,
        );
        assert!(route.contains("不支持访问令牌调用"), "{route}");

        let plain_401 = super::format_http_error(
            StatusCode::UNAUTHORIZED,
            r#"{"code":"AUTH_UNAUTHORIZED","message":"Unauthorized","success":false}"#,
        );
        assert_eq!(plain_401, "HTTP 401: Unauthorized");
    }
}
