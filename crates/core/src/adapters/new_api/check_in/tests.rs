use super::*;
use crate::models::provider_domain::endpoints::ProviderEndpointOverride;
use crate::models::{AppSettings, ProviderInput, ProviderProxyMode};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const NOT_CHECKED: &str = r#"{"success":true,"data":{"checked_in_today":false}}"#;
const CHECKED: &str = r#"{"success":true,"data":{"checked_in_today":true}}"#;
const SUCCESS: &str = r#"{"success":true,"message":"签到成功"}"#;

struct Reply {
    body: &'static str,
    headers: &'static str,
}
fn json(body: &'static str) -> Option<Reply> {
    Some(Reply { body, headers: "" })
}

fn serve(replies: Vec<Option<Reply>>) -> (Provider, Receiver<String>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, requests) = mpsc::channel();
    let server = thread::spawn(move || {
        for reply in replies {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "missing expected check-in request"
                        );
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("mock accept: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let read = stream.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                bytes.extend_from_slice(&buffer[..read]);
                if let Some(end) = bytes.windows(4).position(|item| item == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|length| length.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if bytes.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            sender.send(String::from_utf8(bytes).unwrap()).unwrap();
            if let Some(reply) = reply {
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}", reply.headers, reply.body.len(), reply.body).unwrap();
            }
        }
    });
    let mut input = ProviderInput::default();
    input.identity.base_url = format!("http://{address}/relay");
    input.auth.mode = AuthMode::Session;
    input.auth.session_cookie = "session=fixture-cookie".into();
    input.auth.api_user = "42".into();
    input.proxy.mode = ProviderProxyMode::NoProxy;
    (
        Provider::from_input(input, format!("fixture-{address}")),
        requests,
        server,
    )
}

async fn run(provider: &Provider) -> Result<(Provider, ProviderCheckInResult), String> {
    let client =
        crate::adapters::transport::build_client(&AppSettings::default(), provider).await?;
    check_in_provider(&client, provider).await
}

#[tokio::test]
async fn modern_rotation_is_committed_before_a_later_business_failure() {
    let (mut provider, requests, server) = serve(vec![
        Some(Reply {
            body: r#"{"success":true,"data":{"access_token":"fixture-jwt-new","access_expires_at":4102444800,"user":{"id":42},"session":{"sid":"fixture-sid"}}}"#,
            headers:
                "Set-Cookie: new_api_refresh=fixture-rotated; Path=/api/user/auth; HttpOnly\r\n",
        }),
        json(r#"{"success":false,"message":"fixture business failure"}"#),
    ]);
    provider.auth.session_cookie.clear();
    provider.auth.new_api_session = Some(crate::models::NewApiSession {
        refresh_cookie: "fixture-old".into(),
        access_token: "fixture-expired".into(),
        access_expires_at: Some(1),
        session_id: "fixture-sid".into(),
    });
    let prepared =
        crate::adapters::new_api::prepare_authentication(&AppSettings::default(), &provider)
            .await
            .unwrap();
    prepared.value.unwrap();
    prepared.credentials.apply(&mut provider);
    assert!(run(&provider).await.is_err());
    assert_eq!(
        provider
            .auth
            .new_api_session
            .as_ref()
            .unwrap()
            .refresh_cookie,
        "fixture-rotated"
    );
    server.join().unwrap();
    let requests = requests.try_iter().collect::<Vec<_>>();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].starts_with("POST /relay/api/user/auth/refresh "));
    assert!(requests[0].contains("new_api_refresh=fixture-old"));
    assert!(requests[1]
        .to_ascii_lowercase()
        .contains("authorization: bearer fixture-jwt-new"));
    assert!(!requests[1].contains("new_api_refresh"));
}

#[tokio::test]
async fn modern_browser_session_refreshes_quota_without_legacy_cookie() {
    let (mut provider, requests, server) = serve(vec![
        json(
            r#"{"success":true,"data":{"system_name":"Fixture","quota_per_unit":500000,"display_type":"USD"}}"#,
        ),
        json(
            r#"{"success":true,"data":{"id":42,"username":"fixture","quota":25000000,"used_quota":5000000}}"#,
        ),
    ]);
    provider.auth.session_cookie.clear();
    provider.auth.new_api_session = Some(crate::models::NewApiSession {
        refresh_cookie: "fixture-refresh".into(),
        access_token: "fixture-dashboard-jwt".into(),
        access_expires_at: Some(4102444800),
        session_id: "fixture-sid".into(),
    });
    let client = crate::adapters::transport::build_client(&AppSettings::default(), &provider)
        .await
        .unwrap();
    let (refreshed, failure) =
        crate::adapters::new_api::quota::refresh_provider(&client, &provider).await;
    server.join().unwrap();
    assert!(failure.is_none());
    assert_eq!(refreshed.quota.available, 50.0);
    assert_eq!(refreshed.quota.used, 10.0);
    assert!(refreshed.runtime.error_message.is_none());
    assert_eq!(
        refreshed.auth.new_api_session,
        provider.auth.new_api_session
    );
    let requests = requests.try_iter().collect::<Vec<_>>();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].starts_with("GET /relay/api/user/self "));
    assert!(requests[1]
        .to_ascii_lowercase()
        .contains("authorization: bearer fixture-dashboard-jwt"));
    assert!(!requests[1].contains("fixture-refresh"));
}

#[tokio::test]
async fn standard_check_in_submits_once_and_reads_back_today() {
    let (provider, requests, server) = serve(vec![json(NOT_CHECKED), json(SUCCESS), json(CHECKED)]);
    let (_, result) = run(&provider).await.unwrap();
    server.join().unwrap();
    let requests = requests.try_iter().collect::<Vec<_>>();
    assert!(result.ok);
    assert_eq!(requests.len(), 3);
    assert!(requests[0].starts_with("GET /relay/api/user/checkin?month="));
    assert!(requests[1].starts_with("POST /relay/api/user/checkin "));
    assert!(requests[2].starts_with("GET /relay/api/user/checkin?month="));
}

#[tokio::test]
async fn upgraded_site_retries_standard_check_in_with_the_saved_access_token() {
    // 新版 AnyRouter 只认访问令牌/登录 JWT；旧 Cookie 会话返回 401 时，
    // 标准签到应自动改用卡片里保存的访问令牌，而不是让用户手工改认证方式。
    let (mut provider, requests, server) = serve(vec![
        json(r#"{"success":false,"message":"Unauthorized, invalid access token"}"#),
        json(NOT_CHECKED),
        json(SUCCESS),
        json(CHECKED),
    ]);
    provider.auth.access_token = "fixture-access-token".into();
    let settings = AppSettings::default();
    let (_, result) = super::super::NewApiAdapter
        .check_in(&settings, &provider)
        .await
        .unwrap();
    server.join().unwrap();
    let requests = requests.try_iter().collect::<Vec<_>>();
    assert!(result.ok, "{}", result.message);
    assert_eq!(requests.len(), 4);
    assert!(requests[1]
        .to_ascii_lowercase()
        .contains("authorization: bearer fixture-access-token"));
    assert!(!requests[1].to_ascii_lowercase().contains("\r\ncookie:"));
}

#[tokio::test]
async fn endpoint_overrides_move_status_and_submit_to_a_site_specific_route() {
    // 部分 NewAPI 分支把签到场换成了每日奖励：GET/POST 同一路径，状态仍在
    // data.stats.checked_in_today。卡片可不改代码，只覆盖两个接口路径。
    let (mut provider, requests, server) = serve(vec![
        json(r#"{"success":true,"data":{"stats":{"checked_in_today":false}}}"#),
        json(r#"{"success":true,"message":"Check-in successful","data":{"quota_awarded":1000}}"#),
        json(r#"{"success":true,"data":{"stats":{"checked_in_today":true}}}"#),
    ]);
    provider.request.endpoints = vec![
        ProviderEndpointOverride {
            operation: "check_in_status".into(),
            path: "/api/user/daily-reward".into(),
            query: Vec::new(),
            headers: Vec::new(),
        },
        ProviderEndpointOverride {
            operation: "check_in".into(),
            path: "/api/user/daily-reward".into(),
            query: Vec::new(),
            headers: Vec::new(),
        },
    ];
    let (_, result) = run(&provider).await.unwrap();
    server.join().unwrap();
    let requests = requests.try_iter().collect::<Vec<_>>();
    assert!(result.ok);
    assert_eq!(requests.len(), 3);
    assert!(requests[0].starts_with("GET /relay/api/user/daily-reward?month="));
    assert!(requests[1].starts_with("POST /relay/api/user/daily-reward "));
    assert!(requests[2].starts_with("GET /relay/api/user/daily-reward?month="));
}

#[tokio::test]
async fn check_in_always_turnstile_yields_before_post_even_with_shield_disabled() {
    let (mut provider, requests, server) = serve(vec![json(NOT_CHECKED)]);
    provider.automation.turnstile_mode = ProviderTurnstileMode::Always;
    provider.automation.auto_shield = false;
    let (_, result) = run(&provider).await.unwrap();
    server.join().unwrap();
    assert_eq!(
        result.verification_required,
        Some(ProviderCheckInVerification::Turnstile)
    );
    assert!(requests
        .try_iter()
        .all(|request| request.starts_with("GET ")));
}

#[tokio::test]
async fn session_check_in_works_on_unknown_host_without_api_user_or_bearer_token() {
    let (mut provider, requests, server) = serve(vec![json(SUCCESS)]);
    provider.automation.check_in_method = ProviderCheckInMethod::SessionSignIn;
    provider.auth.session_cookie = "fixture-cookie".into();
    provider.auth.api_user.clear();
    provider.auth.access_token = "unused-fixture-token".into();
    let (_, result) = run(&provider).await.unwrap();
    server.join().unwrap();
    let request = requests.recv().unwrap();
    assert!(result.ok);
    assert!(request.starts_with("POST /relay/api/user/sign_in "));
    assert!(request.contains("session=fixture-cookie"));
    assert!(!request.to_ascii_lowercase().contains("new-api-user"));
    assert!(!request.contains("unused-fixture-token"));
}

#[tokio::test]
async fn session_check_in_stops_before_submitting_when_password_login_returns_a_token_session() {
    let (mut provider, requests, server) = serve(vec![Some(Reply {
        body: r#"{"success":true,"data":{"access_token":"fixture-jwt","access_expires_at":4102444800,"user":{"id":42},"session":{"sid":"fixture-sid"}}}"#,
        headers: "Set-Cookie: new_api_refresh=fixture-refresh; Path=/api/user/auth; HttpOnly\r\n",
    })]);
    provider.automation.check_in_method = ProviderCheckInMethod::SessionSignIn;
    provider.auth.mode = AuthMode::Password;
    provider.auth.session_cookie.clear();
    provider.auth.new_api_session = None;
    provider.auth.login_username = "fixture".into();
    provider.auth.login_password = "fixture-password".into();
    let error = run(&provider).await.unwrap_err();
    server.join().unwrap();
    assert!(error.contains("标准签到"), "{error}");
    let requests = requests.try_iter().collect::<Vec<_>>();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("POST /relay/api/user/login "));
    assert!(!requests
        .iter()
        .any(|request| request.contains("/api/user/sign_in")));
}

#[tokio::test]
async fn fresh_login_check_in_ignores_cached_session_and_confirms_account() {
    let (mut provider, requests, server) = serve(vec![
        Some(Reply {
            body: r#"{"success":true,"data":{"id":42}}"#,
            headers: "Set-Cookie: session=fresh-fixture; Path=/\r\n",
        }),
        json(r#"{"success":true,"data":{"id":42}}"#),
    ]);
    provider.automation.check_in_method = ProviderCheckInMethod::FreshLogin;
    provider.auth.mode = AuthMode::Password;
    provider.auth.login_username = "fixture".into();
    provider.auth.login_password = "fixture-password".into();
    let (authenticated, result) = run(&provider).await.unwrap();
    server.join().unwrap();
    let requests = requests.try_iter().collect::<Vec<_>>();
    assert!(result.ok);
    assert!(result.message.contains("奖励以站点记录为准"));
    assert!(authenticated.auth.session_cookie.contains("fresh-fixture"));
    assert!(requests[0].starts_with("POST /relay/api/user/login "));
    assert!(!requests[0].contains("fixture-cookie"));
    assert!(requests[1].starts_with("GET /relay/api/user/self "));
    assert!(requests[1].contains("session=fresh-fixture"));
}

#[tokio::test]
async fn uncertain_check_in_post_is_never_repeated() {
    let (provider, requests, server) = serve(vec![json(NOT_CHECKED), None, json(NOT_CHECKED)]);
    let (_, result) = run(&provider).await.unwrap();
    server.join().unwrap();
    assert!(!result.ok);
    assert!(result.unconfirmed);
    assert_eq!(
        requests
            .try_iter()
            .filter(|request| request.starts_with("POST "))
            .count(),
        1
    );
}

#[tokio::test]
async fn check_in_cloudflare_handoff_respects_protection_switch() {
    for enabled in [true, false] {
        let (mut provider, requests, server) = serve(vec![Some(Reply {
            body: "<!doctype html><script>window._cf_chl_opt={}</script>",
            headers: "cf-mitigated: challenge\r\n",
        })]);
        provider.automation.auto_shield = enabled;
        let result = run(&provider).await;
        server.join().unwrap();
        assert_eq!(requests.try_iter().count(), 1);
        if enabled {
            assert_eq!(
                result.unwrap().1.verification_required,
                Some(ProviderCheckInVerification::Cloudflare)
            );
        } else {
            assert!(result.unwrap_err().contains("关闭自动处理站点防护"));
        }
    }
}

#[tokio::test]
async fn password_check_in_handoff_retains_login_stage_despite_cached_session() {
    let (mut provider, requests, server) = serve(vec![Some(Reply {
        body: "<!doctype html><script>window._cf_chl_opt={}</script>",
        headers: "cf-mitigated: challenge\r\n",
    })]);
    provider.auth.mode = AuthMode::Password;
    provider.auth.login_username = "fixture".into();
    provider.auth.login_password = "fixture-password".into();
    let (_, result) = run(&provider).await.unwrap();
    server.join().unwrap();
    assert!(requests
        .recv()
        .unwrap()
        .starts_with("POST /relay/api/user/login "));
    assert_eq!(
        result.verification_required,
        Some(ProviderCheckInVerification::Cloudflare)
    );
    assert!(result.verification_requires_login);
    assert!(serde_json::to_value(result)
        .unwrap()
        .get("verificationRequiresLogin")
        .is_none());
}

#[test]
fn standard_check_in_auth_rejection_detects_status_and_submit_401s_only() {
    let status_err = Err(CheckInError::Failed(
        "读取签到状态失败：HTTP 401: Unauthorized, invalid access token".into(),
    ));
    assert!(standard_check_in_auth_rejection(&status_err).is_some());

    let submit_rejected = Ok(ProviderCheckInResult {
        ok: false,
        message: "Unauthorized, invalid access token".into(),
        verification_required: None,
        verification_requires_login: false,
        unconfirmed: false,
        last_checked_in_at: None,
        last_check_in_user: None,
        quota_delta: None,
    });
    assert!(standard_check_in_auth_rejection(&submit_rejected).is_some());

    let unconfirmed = Err(CheckInError::Unconfirmed("HTTP 401".into()));
    assert!(standard_check_in_auth_rejection(&unconfirmed).is_none());

    let verification = Ok(ProviderCheckInResult {
        ok: false,
        message: "HTTP 401".into(),
        verification_required: Some(ProviderCheckInVerification::Cloudflare),
        verification_requires_login: false,
        unconfirmed: false,
        last_checked_in_at: None,
        last_check_in_user: None,
        quota_delta: None,
    });
    assert!(standard_check_in_auth_rejection(&verification).is_none());
}

#[tokio::test]
async fn check_in_capability_probe_does_not_mark_json_auth_rejection_as_supported() {
    let (mut provider, _requests, server) = serve(vec![
        json(NOT_CHECKED),
        json(r#"{"success":false,"message":"Unauthorized, invalid access token"}"#),
    ]);
    provider.auth.access_token = "pat-token".into();
    let client = crate::adapters::transport::build_client(&AppSettings::default(), &provider)
        .await
        .unwrap();
    let modes = probe_check_in_capability(&client, &provider, &provider.identity.base_url)
        .await
        .unwrap();
    server.join().unwrap();
    assert_eq!(modes, vec![AuthMode::AccessToken]);
}
