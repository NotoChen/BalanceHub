//! 网关 SSE 流式响应驱动：统一封装 15 秒 `: keepalive` 保活、跨协议 SSE 翻译管线、
//! 同协议 SSE 透传、RAII 并发槽释放、费用估算落盘与被动 Prompt-Cache TTL 观测。

use axum::body::{Body, Bytes};
use balancehub_core::models::{GatewayRequestRecord, Provider};
use futures_util::stream;
use std::{sync::Arc, time::Instant};

use crate::{
    masking::{PromptMaskSession, StreamUnmasker},
    telemetry::{CacheTtlTracker, InFlightGuard, TelemetryStore},
    translate::{AnthropicToOpenAiSseTranslator, OpenAiToAnthropicSseTranslator},
    translate_gemini::OpenAiToGeminiSseTranslator,
    translate_responses::ChatToResponsesSseTranslator,
    upstream::GatewayProtocol,
    usage::{estimate_cache_saved_usd, estimate_cost_usd, ExtractedUsage, SseUsageTracker},
};

/// SSE 流静默保活间隔（秒）与最大连续空闲保活次数（20 * 15s = 300s）。
/// 兼顾深度思考模型数分钟静默推理与僵尸 TCP 连接自动回收，避免永久泄漏并发槽位。
const KEEPALIVE_INTERVAL_SECS: u64 = 15;
const MAX_IDLE_KEEPALIVES: u32 = 20;

/// 包装已预检首块字节的上游流，并在静默超过 15 秒时输出 SSE `: keepalive\n\n` 心跳（借鉴 Magpie `keepQuiet`）。
pub struct BufferedUpstreamResponse {
    first_chunk: Option<Bytes>,
    resp: reqwest::Response,
    consecutive_keepalives: u32,
}

pub enum StreamReadOutcome {
    Chunk(Bytes),
    Keepalive,
    Eof,
    Error(String),
}

impl BufferedUpstreamResponse {
    pub fn new(first_chunk: Option<Bytes>, resp: reqwest::Response) -> Self {
        Self {
            first_chunk,
            resp,
            consecutive_keepalives: 0,
        }
    }

    pub async fn next_chunk_or_keepalive(&mut self) -> StreamReadOutcome {
        if let Some(chunk) = self.first_chunk.take() {
            self.consecutive_keepalives = 0;
            return StreamReadOutcome::Chunk(chunk);
        }
        match tokio::time::timeout(
            std::time::Duration::from_secs(KEEPALIVE_INTERVAL_SECS),
            self.resp.chunk(),
        )
        .await
        {
            Ok(Ok(Some(chunk))) => {
                self.consecutive_keepalives = 0;
                StreamReadOutcome::Chunk(chunk)
            }
            Ok(Ok(None)) => StreamReadOutcome::Eof,
            Ok(Err(err)) => StreamReadOutcome::Error(err.to_string()),
            Err(_) => {
                self.consecutive_keepalives = self.consecutive_keepalives.saturating_add(1);
                if self.consecutive_keepalives > MAX_IDLE_KEEPALIVES {
                    StreamReadOutcome::Error(format!(
                        "上游流式响应空闲超时（连续超过 {} 秒无新数据）",
                        u64::from(MAX_IDLE_KEEPALIVES) * KEEPALIVE_INTERVAL_SECS
                    ))
                } else {
                    StreamReadOutcome::Keepalive
                }
            }
        }
    }
}

/// 贯穿单条 SSE 流生命周期的遥测、费用与并发释放上下文。
pub struct SseStreamContext {
    pub record_base: GatewayRequestRecord,
    pub in_flight_guard: InFlightGuard,
    pub telemetry: Arc<TelemetryStore>,
    pub cache_ttl: Arc<CacheTtlTracker>,
    pub session_key: Option<String>,
    pub provider_snapshot: Provider,
    pub resolved_model_for_cost: String,
    pub started: Instant,
    pub mask_session: Option<PromptMaskSession>,
}

impl SseStreamContext {
    fn finalize(self, usage: &ExtractedUsage, error: Option<String>) {
        let Self {
            mut record_base,
            in_flight_guard: _in_flight_guard,
            telemetry,
            cache_ttl,
            session_key,
            provider_snapshot,
            resolved_model_for_cost,
            started,
            mask_session: _,
        } = self;
        record_base.duration_ms = started.elapsed().as_millis() as u64;
        record_base.input_tokens = usage.input_tokens;
        record_base.output_tokens = usage.output_tokens;
        record_base.cached_tokens = usage.cached_tokens;
        record_base.estimated_cost_usd =
            estimate_cost_usd(&provider_snapshot, &resolved_model_for_cost, usage);
        record_base.cache_saved_usd =
            estimate_cache_saved_usd(&provider_snapshot, &resolved_model_for_cost, usage);
        if let Some(err) = error {
            record_base.error = Some(err);
        } else {
            cache_ttl.observe(
                &provider_snapshot.identity.id,
                session_key.as_deref(),
                usage.input_tokens,
                usage.cached_tokens,
            );
        }
        telemetry.record(record_base);
    }
}

/// 保证 SSE 流在正常 EOF、读取异常或客户端中途断开（Drop）三种路径下都能且仅能落盘一次遥测并释放并发槽。
struct SseStreamFinalizer {
    ctx: Option<SseStreamContext>,
    partial_usage: ExtractedUsage,
}

impl SseStreamFinalizer {
    fn new(ctx: SseStreamContext) -> Self {
        Self {
            ctx: Some(ctx),
            partial_usage: ExtractedUsage::default(),
        }
    }

    fn update_partial_usage(&mut self, usage: ExtractedUsage) {
        self.partial_usage.merge_from(&usage);
    }

    fn finish(&mut self, usage: &ExtractedUsage, error: Option<String>) {
        if let Some(ctx) = self.ctx.take() {
            ctx.finalize(usage, error);
        }
    }
}

impl Drop for SseStreamFinalizer {
    fn drop(&mut self) {
        if let Some(ctx) = self.ctx.take() {
            ctx.finalize(&self.partial_usage, Some("客户端中断流式连接".to_string()));
        }
    }
}

pub trait SseTranslator: Send {
    fn feed(&mut self, chunk: &[u8]) -> Vec<u8>;
    fn finish(&mut self) -> (Vec<u8>, ExtractedUsage);
}

impl SseTranslator for OpenAiToAnthropicSseTranslator {
    fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        OpenAiToAnthropicSseTranslator::feed(self, chunk)
    }
    fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        OpenAiToAnthropicSseTranslator::finish(self)
    }
}

impl SseTranslator for AnthropicToOpenAiSseTranslator {
    fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        AnthropicToOpenAiSseTranslator::feed(self, chunk)
    }
    fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        AnthropicToOpenAiSseTranslator::finish(self)
    }
}

impl SseTranslator for ChatToResponsesSseTranslator {
    fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        ChatToResponsesSseTranslator::feed(self, chunk)
    }
    fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        ChatToResponsesSseTranslator::finish(self)
    }
}

impl SseTranslator for OpenAiToGeminiSseTranslator {
    fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        OpenAiToGeminiSseTranslator::feed(self, chunk)
    }
    fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        OpenAiToGeminiSseTranslator::finish(self)
    }
}

/// 级联两段跨协议 SSE 翻译器（如 Anthropic -> OpenAI Chat -> Responses / Gemini），
/// 解锁 Codex CLI / Gemini CLI 直连 Anthropic 上游并保留第一段精确缓存读写用量。
pub struct ChainedSseTranslator<A, B> {
    first: A,
    second: B,
}

impl<A, B> ChainedSseTranslator<A, B> {
    pub fn new(first: A, second: B) -> Self {
        Self { first, second }
    }
}

impl<A: SseTranslator, B: SseTranslator> SseTranslator for ChainedSseTranslator<A, B> {
    fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mid = self.first.feed(chunk);
        if mid.is_empty() {
            return Vec::new();
        }
        self.second.feed(&mid)
    }

    fn finish(&mut self) -> (Vec<u8>, ExtractedUsage) {
        let (mid_tail, mut first_usage) = self.first.finish();
        let mut out = if mid_tail.is_empty() {
            Vec::new()
        } else {
            self.second.feed(&mid_tail)
        };
        let (tail, second_usage) = self.second.finish();
        out.extend_from_slice(&tail);
        first_usage.merge_from(&second_usage);
        (out, first_usage)
    }
}

/// 统一驱动跨协议 SSE 流式翻译管线（含 15s 保活心跳、流式隐私还原、RAII 并发释放、断连兜底记账与被动缓存 TTL 观测）。
pub fn build_translated_sse_body<T: SseTranslator + 'static>(
    buffered_resp: BufferedUpstreamResponse,
    translator: T,
    mut ctx: SseStreamContext,
) -> Body {
    let unmasker: Option<StreamUnmasker> = ctx
        .mask_session
        .take()
        .map(PromptMaskSession::into_stream_unmasker);
    let finalizer = SseStreamFinalizer::new(ctx);
    let body_stream = stream::unfold(
        (buffered_resp, translator, unmasker, finalizer, false),
        |(mut resp, mut translator, mut unmasker, mut finalizer, finished)| async move {
            if finished {
                return None;
            }
            loop {
                match resp.next_chunk_or_keepalive().await {
                    StreamReadOutcome::Chunk(chunk) => {
                        let out = translator.feed(&chunk);
                        if out.is_empty() {
                            continue;
                        }
                        let out = match unmasker.as_mut() {
                            Some(u) => u.feed(&out),
                            None => out,
                        };
                        if out.is_empty() {
                            continue;
                        }
                        return Some((
                            Ok::<Bytes, std::io::Error>(Bytes::from(out)),
                            (resp, translator, unmasker, finalizer, false),
                        ));
                    }
                    StreamReadOutcome::Keepalive => {
                        return Some((
                            Ok::<Bytes, std::io::Error>(Bytes::from_static(b": keepalive\n\n")),
                            (resp, translator, unmasker, finalizer, false),
                        ));
                    }
                    StreamReadOutcome::Eof => {
                        let (tail, usage) = translator.finish();
                        let tail = match unmasker.as_mut() {
                            Some(u) => {
                                let mut combined = u.feed(&tail);
                                combined.extend_from_slice(&u.finish());
                                combined
                            }
                            None => tail,
                        };
                        finalizer.finish(&usage, None);
                        if !tail.is_empty() {
                            return Some((
                                Ok::<Bytes, std::io::Error>(Bytes::from(tail)),
                                (resp, translator, unmasker, finalizer, true),
                            ));
                        }
                        return None;
                    }
                    StreamReadOutcome::Error(err) => {
                        let (_, usage) = translator.finish();
                        finalizer.finish(&usage, Some(format!("流式读取中断: {err}")));
                        return Some((
                            Err(std::io::Error::other(err)),
                            (resp, translator, unmasker, finalizer, true),
                        ));
                    }
                }
            }
        },
    );
    Body::from_stream(body_stream)
}

/// 驱动同协议 SSE 透传管线（边读边吐、15s 保活心跳、流式隐私还原、用量解析、断连兜底记账与被动缓存 TTL 观测）。
pub fn build_passthrough_sse_body(
    buffered_resp: BufferedUpstreamResponse,
    effective_protocol: GatewayProtocol,
    mut ctx: SseStreamContext,
) -> Body {
    let tracker = SseUsageTracker::new(effective_protocol);
    let unmasker: Option<StreamUnmasker> = ctx
        .mask_session
        .take()
        .map(PromptMaskSession::into_stream_unmasker);
    let finalizer = SseStreamFinalizer::new(ctx);
    let body_stream = stream::unfold(
        (buffered_resp, tracker, unmasker, finalizer, false),
        |(mut resp, mut tracker, mut unmasker, mut finalizer, finished)| async move {
            if finished {
                return None;
            }
            loop {
                match resp.next_chunk_or_keepalive().await {
                    StreamReadOutcome::Chunk(chunk) => {
                        tracker.feed(&chunk);
                        finalizer.update_partial_usage(tracker.snapshot());
                        let out = match unmasker.as_mut() {
                            Some(u) => {
                                let unmasked = u.feed(&chunk);
                                if unmasked.is_empty() {
                                    continue;
                                }
                                Bytes::from(unmasked)
                            }
                            None => chunk,
                        };
                        return Some((
                            Ok::<Bytes, std::io::Error>(out),
                            (resp, tracker, unmasker, finalizer, false),
                        ));
                    }
                    StreamReadOutcome::Keepalive => {
                        return Some((
                            Ok::<Bytes, std::io::Error>(Bytes::from_static(b": keepalive\n\n")),
                            (resp, tracker, unmasker, finalizer, false),
                        ));
                    }
                    StreamReadOutcome::Eof => {
                        let usage = tracker.finish();
                        let tail = unmasker
                            .as_mut()
                            .map(StreamUnmasker::finish)
                            .unwrap_or_default();
                        finalizer.finish(&usage, None);
                        if !tail.is_empty() {
                            return Some((
                                Ok::<Bytes, std::io::Error>(Bytes::from(tail)),
                                (resp, tracker, unmasker, finalizer, true),
                            ));
                        }
                        return None;
                    }
                    StreamReadOutcome::Error(err) => {
                        let usage = tracker.finish();
                        finalizer.finish(&usage, Some(format!("流式读取中断: {err}")));
                        return Some((
                            Err(std::io::Error::other(err)),
                            (resp, tracker, unmasker, finalizer, true),
                        ));
                    }
                }
            }
        },
    );
    Body::from_stream(body_stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::ConcurrencyTracker;

    fn make_ctx(
        telemetry: Arc<TelemetryStore>,
        concurrency: &Arc<ConcurrencyTracker>,
        id: &str,
    ) -> SseStreamContext {
        let guard = concurrency
            .try_acquire("p1", 1)
            .expect("acquire concurrency slot");
        SseStreamContext {
            record_base: GatewayRequestRecord {
                id: id.to_string(),
                timestamp_ms: 1_700_000_000_000,
                protocol: "anthropic_messages".to_string(),
                requested_model: "claude-sonnet-4".to_string(),
                resolved_model: "claude-sonnet-4".to_string(),
                group_id: None,
                group_name: None,
                provider_id: Some("p1".to_string()),
                provider_name: Some("节点一".to_string()),
                status_code: 200,
                ttft_ms: Some(50),
                duration_ms: 50,
                failover_count: 0,
                failover_chain: Vec::new(),
                stream: true,
                translated: false,
                sticky_hit: false,
                intent_offloaded: false,
                input_tokens: None,
                output_tokens: None,
                cached_tokens: None,
                estimated_cost_usd: None,
                cache_saved_usd: None,
                error: None,
            },
            in_flight_guard: guard,
            telemetry,
            cache_ttl: Arc::new(CacheTtlTracker::default()),
            session_key: None,
            provider_snapshot: Provider::local_gateway_virtual(
                &balancehub_core::models::GatewayConfig::default(),
            ),
            resolved_model_for_cost: "claude-sonnet-4".to_string(),
            started: Instant::now(),
            mask_session: None,
        }
    }

    #[test]
    fn finalizer_drop_records_partial_usage_and_releases_concurrency_slot() {
        let telemetry = Arc::new(TelemetryStore::default());
        let concurrency = Arc::new(ConcurrencyTracker::default());
        {
            let mut finalizer =
                SseStreamFinalizer::new(make_ctx(Arc::clone(&telemetry), &concurrency, "drop-1"));
            assert_eq!(concurrency.active_for("p1"), 1);
            finalizer.update_partial_usage(ExtractedUsage {
                input_tokens: Some(4000),
                output_tokens: Some(120),
                cached_tokens: Some(3000),
                cache_write_tokens: None,
            });
            // 不调用 finish()，直接模拟客户端中断导致 Stream 被 Drop。
        }
        assert_eq!(concurrency.active_for("p1"), 0);
        let logs = telemetry.recent(5);
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].id, "drop-1");
        assert_eq!(logs[0].input_tokens, Some(4000));
        assert_eq!(logs[0].cached_tokens, Some(3000));
        assert!(logs[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("客户端中断流式连接"));

        // 显式 finish 后再 Drop 不得重复记账。
        {
            let mut finalizer =
                SseStreamFinalizer::new(make_ctx(Arc::clone(&telemetry), &concurrency, "ok-2"));
            finalizer.finish(
                &ExtractedUsage {
                    input_tokens: Some(100),
                    output_tokens: Some(50),
                    cached_tokens: None,
                    cache_write_tokens: None,
                },
                None,
            );
        }
        assert_eq!(telemetry.recent(5).len(), 2);
        assert!(telemetry.recent(5)[0].error.is_none());
    }
}
