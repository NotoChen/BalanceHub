use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const DEFAULT_GATEWAY_BIND_HOST: &str = "127.0.0.1";
pub const DEFAULT_GATEWAY_PORT: u16 = 18765;
/// 临时 CLI 直连本机网关时使用的虚拟中转站标识。
pub const LOCAL_GATEWAY_PROVIDER_ID: &str = "__balancehub_local_gateway__";

fn default_true() -> bool {
    true
}

fn default_bind_host() -> String {
    DEFAULT_GATEWAY_BIND_HOST.to_string()
}

fn default_port() -> u16 {
    DEFAULT_GATEWAY_PORT
}

fn default_max_attempts() -> u8 {
    3
}

fn default_cooldown_429_secs() -> u64 {
    60
}

fn default_cooldown_5xx_secs() -> u64 {
    30
}

fn default_connect_timeout_secs() -> u64 {
    15
}

fn default_read_timeout_secs() -> u64 {
    180
}

fn default_sticky_session_ttl_secs() -> u64 {
    300
}

fn default_member_weight() -> u16 {
    1
}

/// 生成随机本机网关访问密钥（`bh-gw-` 前缀 + 32 位十六进制），防止本机无关进程误调。
pub fn generate_gateway_api_key() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::fill(&mut bytes);
    let mut hex = String::with_capacity(6 + bytes.len() * 2);
    hex.push_str("bh-gw-");
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GatewayRoutingStrategy {
    /// 严格按成员列表顺序优先，前节点故障或冷却时切换下一节点。
    #[default]
    Priority,
    /// 按测活与站点健康度优先排序，避开近期异常或高延迟节点。
    HealthFirst,
    /// 按已采集的模型价目表优先挑选成本最低的健康节点。
    Cheapest,
    /// 在全部健康成员间轮询分摊负载。
    RoundRobin,
    /// 余额消耗优先（借鉴 Magpie Drain）：优先消耗剩余额度最少的健康节点，清完零星/临期额度后再动用大池或无限额站点。
    Drain,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GatewayBudgetAction {
    /// 超过日预算后仅告警并附带响应头提示，不阻断调用。
    #[default]
    WarnOnly,
    /// 超过日预算后返回 HTTP 429 拦截后续请求，防止 Agent 死循环失控消耗。
    Block,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GatewayFailoverPolicy {
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u8,
    #[serde(default = "default_cooldown_429_secs")]
    pub cooldown_429_secs: u64,
    #[serde(default = "default_cooldown_5xx_secs")]
    pub cooldown_5xx_secs: u64,
    #[serde(default = "default_connect_timeout_secs")]
    pub connect_timeout_secs: u64,
    #[serde(default = "default_read_timeout_secs")]
    pub read_timeout_secs: u64,
    #[serde(default = "default_true")]
    pub skip_zero_balance: bool,
    /// Prompt-Cache 粘性会话保持时长（秒）；为 `0` 表示关闭粘性路由。
    #[serde(default = "default_sticky_session_ttl_secs")]
    pub sticky_session_ttl_secs: u64,
    /// 当所有候选节点失败或节点因 429/5xx 进入冷却时，是否通过全局通知渠道发送节流告警。
    #[serde(default = "default_true")]
    pub notify_on_failover: bool,
    /// 24 小时滚动日消费预算上限（USD）；`None` 或 `<= 0` 表示不限制。
    #[serde(default)]
    pub daily_budget_usd: Option<f64>,
    /// 超出日消费预算后的处理动作（仅告警或熔断拦截 429）。
    #[serde(default)]
    pub budget_action: GatewayBudgetAction,
    /// 将非流式 OpenAI Chat 请求向上游升级为流式拉取并在网关侧聚合回 JSON，避免长思考/慢推理触发中转站或 CDN 读超时（借鉴 Magpie）。
    #[serde(default)]
    pub stream_for_non_stream: bool,
    /// 可选本地 Prompt 隐私脱敏代理（默认关闭，借鉴 Magpie）：
    /// 出站前在本地将 Prompt 文本中的密钥、PEM 私钥与邮箱替换为可逆占位符，收到上游响应后在本地还原。
    #[serde(default)]
    pub prompt_masking: bool,
}

impl Default for GatewayFailoverPolicy {
    fn default() -> Self {
        Self {
            max_attempts: default_max_attempts(),
            cooldown_429_secs: default_cooldown_429_secs(),
            cooldown_5xx_secs: default_cooldown_5xx_secs(),
            connect_timeout_secs: default_connect_timeout_secs(),
            read_timeout_secs: default_read_timeout_secs(),
            skip_zero_balance: true,
            sticky_session_ttl_secs: default_sticky_session_ttl_secs(),
            notify_on_failover: true,
            daily_budget_usd: None,
            budget_action: GatewayBudgetAction::WarnOnly,
            stream_for_non_stream: false,
            prompt_masking: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GatewayUpstreamProtocol {
    /// 与调用方同协议直接透传（默认）。
    #[default]
    Passthrough,
    /// 将 Anthropic Messages 请求跨协议转换为 OpenAI Chat Completions 转发给上游，
    /// 并将流式/非流式响应（含工具调用与思考块）还原为 Anthropic 格式。
    OpenAiChat,
    /// 将 OpenAI Chat Completions 请求跨协议转换为 Anthropic Messages 转发给上游，
    /// 并将流式/非流式响应（含工具调用与思考块）还原为 OpenAI 格式。
    AnthropicMessages,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GatewayMember {
    pub provider_id: String,
    #[serde(default)]
    pub api_key_local_id: Option<String>,
    #[serde(default)]
    pub model_override: Option<String>,
    #[serde(default)]
    pub upstream_protocol: GatewayUpstreamProtocol,
    /// 加权轮询权重（1..=100，默认 1）；在轮询策略下决定流量分摊比例。
    #[serde(default = "default_member_weight")]
    pub weight: u16,
    /// 单节点最大并发在途请求数（0 表示不限制）；超限时自动切到下一健康节点。
    #[serde(default)]
    pub max_concurrency: u16,
    /// 单节点每分钟最大请求数（60 秒滑动窗口，0 表示不限制）；超限时自动切到下一健康节点。
    #[serde(default)]
    pub max_rpm: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for GatewayMember {
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            api_key_local_id: None,
            model_override: None,
            upstream_protocol: GatewayUpstreamProtocol::Passthrough,
            weight: default_member_weight(),
            max_concurrency: 0,
            max_rpm: 0,
            enabled: true,
        }
    }
}

fn default_lightweight_max_chars() -> u32 {
    400
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GatewayRoutingGroup {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub strategy: GatewayRoutingStrategy,
    /// 支持精确匹配或通配符前缀匹配（如 `claude-*`、`gpt-*`、`*`）。
    #[serde(default)]
    pub model_patterns: Vec<String>,
    #[serde(default)]
    pub members: Vec<GatewayMember>,
    /// 借鉴 Magpie 意图分流（可选）：收到「无工具、无多模态、非深度思考、单/两轮短文本」
    /// 轻量请求时，零延迟自动分流到指定省钱小模型（如 `claude-haiku-4-5` / `gpt-4o-mini`）。
    #[serde(default)]
    pub lightweight_model: Option<String>,
    /// 触发轻量意图分流的非系统消息正文字符上限（默认 400，范围 64..=4000）。
    #[serde(default = "default_lightweight_max_chars")]
    pub lightweight_max_chars: u32,
    /// 单路由组 24 小时滚动消费预算上限（USD，可选）；超限时复用全局 `failover.budget_action`。
    #[serde(default)]
    pub daily_budget_usd: Option<f64>,
}

impl Default for GatewayRoutingGroup {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            strategy: GatewayRoutingStrategy::Priority,
            model_patterns: Vec::new(),
            members: Vec::new(),
            lightweight_model: None,
            lightweight_max_chars: default_lightweight_max_chars(),
            daily_budget_usd: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GatewayModelAlias {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GatewayConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_bind_host")]
    pub bind_host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub default_group_id: Option<String>,
    #[serde(default)]
    pub routing_groups: Vec<GatewayRoutingGroup>,
    #[serde(default)]
    pub model_aliases: Vec<GatewayModelAlias>,
    #[serde(default)]
    pub failover: GatewayFailoverPolicy,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_host: default_bind_host(),
            port: default_port(),
            api_key: String::new(),
            default_group_id: None,
            routing_groups: Vec::new(),
            model_aliases: Vec::new(),
            failover: GatewayFailoverPolicy::default(),
        }
    }
}

impl GatewayConfig {
    pub fn normalize(&mut self) {
        let host = self.bind_host.trim();
        if host.is_empty() {
            self.bind_host = DEFAULT_GATEWAY_BIND_HOST.to_string();
        } else {
            self.bind_host = host.to_string();
        }
        if self.port < 1024 {
            self.port = DEFAULT_GATEWAY_PORT;
        }
        self.api_key = self.api_key.trim().to_string();
        self.failover.max_attempts = self.failover.max_attempts.clamp(1, 8);
        self.failover.cooldown_429_secs = self.failover.cooldown_429_secs.clamp(5, 3600);
        self.failover.cooldown_5xx_secs = self.failover.cooldown_5xx_secs.clamp(5, 3600);
        self.failover.connect_timeout_secs = self.failover.connect_timeout_secs.clamp(3, 120);
        self.failover.read_timeout_secs = self.failover.read_timeout_secs.clamp(10, 900);
        self.failover.sticky_session_ttl_secs = self.failover.sticky_session_ttl_secs.min(3600);
        self.failover.daily_budget_usd = self
            .failover
            .daily_budget_usd
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| (v * 100.0).round() / 100.0);
        for group in &mut self.routing_groups {
            group.id = group.id.trim().to_string();
            group.name = group.name.trim().to_string();
            group.model_patterns = group
                .model_patterns
                .iter()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            for member in &mut group.members {
                member.provider_id = member.provider_id.trim().to_string();
                member.api_key_local_id = member
                    .api_key_local_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(ToOwned::to_owned);
                member.model_override = member
                    .model_override
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(ToOwned::to_owned);
                member.weight = member.weight.clamp(1, 100);
                member.max_concurrency = member.max_concurrency.min(256);
                member.max_rpm = member.max_rpm.min(10_000);
            }
            group.members.retain(|m| !m.provider_id.is_empty());
        }
        self.routing_groups.retain(|g| !g.id.is_empty());
        self.model_aliases
            .retain(|a| !a.from.trim().is_empty() && !a.to.trim().is_empty());
        for alias in &mut self.model_aliases {
            alias.from = alias.from.trim().to_string();
            alias.to = alias.to.trim().to_string();
        }
    }

    pub fn ensure_api_key(&mut self) -> bool {
        if self.api_key.trim().is_empty() {
            self.api_key = generate_gateway_api_key();
            return true;
        }
        false
    }

    pub fn base_url(&self) -> String {
        let host = if self.bind_host.contains(':') && !self.bind_host.starts_with('[') {
            format!("[{}]", self.bind_host)
        } else {
            self.bind_host.clone()
        };
        format!("http://{host}:{}", self.port)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayCooldownInfo {
    pub provider_id: String,
    pub provider_name: String,
    pub reason: String,
    pub remaining_secs: u64,
    pub until_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayNodeHealth {
    pub provider_id: String,
    pub provider_name: String,
    #[serde(default)]
    pub group_names: Vec<String>,
    #[serde(default)]
    pub in_flight: usize,
    #[serde(default)]
    pub max_concurrency: u16,
    #[serde(default)]
    pub current_rpm: usize,
    #[serde(default)]
    pub max_rpm: u32,
    #[serde(default)]
    pub recent_requests: u64,
    pub recent_success_rate: Option<f64>,
    pub avg_ttft_ms: Option<u64>,
    pub cache_hit_rate: Option<f64>,
    pub observed_cache_ttl_secs: Option<u64>,
    pub available_balance: Option<f64>,
    #[serde(default)]
    pub unlimited: bool,
    pub cooled_remaining_secs: Option<u64>,
    pub cooldown_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayStatus {
    pub running: bool,
    pub enabled: bool,
    pub bind_host: String,
    pub port: u16,
    pub base_url: String,
    pub api_key: String,
    pub started_at_ms: Option<i64>,
    pub last_error: Option<String>,
    pub total_requests: u64,
    pub success_requests: u64,
    pub failover_requests: u64,
    pub failed_requests: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cached_tokens: u64,
    pub total_cost_usd: f64,
    #[serde(default)]
    pub today_cost_usd: f64,
    #[serde(default)]
    pub budget_exceeded: bool,
    #[serde(default)]
    pub active_sticky_sessions: usize,
    #[serde(default)]
    pub in_flight_requests: usize,
    pub active_cooldowns: Vec<GatewayCooldownInfo>,
    #[serde(default)]
    pub node_health: Vec<GatewayNodeHealth>,
    /// 按路由组 ID 汇总的近 24 小时滚动估算消费（USD），用于单组预算条展示。
    #[serde(default)]
    pub group_spend_24h: HashMap<String, f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayRequestRecord {
    pub id: String,
    pub timestamp_ms: i64,
    pub protocol: String,
    pub requested_model: String,
    pub resolved_model: String,
    pub group_id: Option<String>,
    pub group_name: Option<String>,
    pub provider_id: Option<String>,
    pub provider_name: Option<String>,
    pub status_code: u16,
    pub ttft_ms: Option<u64>,
    pub duration_ms: u64,
    pub failover_count: u8,
    pub failover_chain: Vec<String>,
    pub stream: bool,
    pub translated: bool,
    #[serde(default)]
    pub sticky_hit: bool,
    /// 是否由路由组轻量意图分流自动切换至省钱小模型。
    #[serde(default)]
    pub intent_offloaded: bool,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    /// 本次请求命中 Prompt Cache 相比未命中时估算节省的费用（USD）。
    #[serde(default)]
    pub cache_saved_usd: Option<f64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayRoutePreviewCandidate {
    pub provider_id: String,
    pub provider_name: String,
    pub target_model: String,
    pub upstream_protocol: GatewayUpstreamProtocol,
    pub will_translate: bool,
    #[serde(default = "default_member_weight")]
    pub weight: u16,
    #[serde(default)]
    pub max_concurrency: u16,
    #[serde(default)]
    pub active_in_flight: usize,
    #[serde(default)]
    pub max_rpm: u32,
    #[serde(default)]
    pub current_rpm: usize,
    pub available_balance: Option<f64>,
    pub unlimited: bool,
    pub cooled_remaining_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayRoutePreview {
    pub requested_model: String,
    pub resolved_model: String,
    pub protocol: String,
    pub group_id: Option<String>,
    pub group_name: Option<String>,
    pub strategy: GatewayRoutingStrategy,
    pub candidates: Vec<GatewayRoutePreviewCandidate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayHealthProbeResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub model_count: usize,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayRouteTestResult {
    pub ok: bool,
    pub status_code: u16,
    pub latency_ms: u64,
    pub protocol: String,
    pub model: String,
    pub provider_id: Option<String>,
    pub provider_name: Option<String>,
    pub group_name: Option<String>,
    pub translated: bool,
    pub fallback_chat: bool,
    pub failovers: u8,
    pub reply_preview: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayAnalyticsBucket {
    pub key: String,
    pub label: String,
    pub requests: u64,
    pub success_requests: u64,
    pub failover_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
    pub avg_latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayHourlyPoint {
    pub bucket_start_ms: i64,
    pub label: String,
    pub requests: u64,
    pub failed_requests: u64,
    pub tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayAnalytics {
    pub window_hours: Option<u32>,
    pub total_requests: u64,
    pub success_requests: u64,
    pub failover_requests: u64,
    pub failed_requests: u64,
    pub sticky_hit_requests: u64,
    pub translated_requests: u64,
    #[serde(default)]
    pub intent_offloaded_requests: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cached_tokens: u64,
    pub cache_hit_rate: f64,
    pub total_cost_usd: f64,
    /// 时间窗口内 Prompt Cache 命中累计估算节省费用（USD）。
    #[serde(default)]
    pub total_cache_saved_usd: f64,
    pub avg_latency_ms: u64,
    pub p95_latency_ms: u64,
    pub by_model: Vec<GatewayAnalyticsBucket>,
    pub by_provider: Vec<GatewayAnalyticsBucket>,
    pub by_group: Vec<GatewayAnalyticsBucket>,
    pub hourly_series: Vec<GatewayHourlyPoint>,
}
