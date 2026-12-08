//! 可选本地 Prompt 隐私脱敏与流式还原代理（借鉴 Magpie 隐私代理设计，默认关闭）。
//!
//! 仅遍历常见协议的文本内容字段（`messages`、`system`、`input`、`contents`），
//! 在请求离开本机前将高置信度密钥（API Key、PEM 私钥、AWS Key、GitHub/Slack Token）与邮箱替换为
//! 确定性可逆占位符 `[BH_MASK_N]`；收到上游非流式或流式 SSE 响应后在本地无损还原，
//! 并内置跨 chunk 边界缓冲，确保被拆分成两块的 `[BH_MA` + `SK_1]` 也能准确还原。

use serde_json::Value;

const MASK_PREFIX: &str = "[BH_MASK_";
const MAX_PLACEHOLDER_LEN: usize = 20;

#[derive(Debug, Clone, Default)]
pub struct PromptMaskSession {
    /// `(placeholder, original_plain_text)`
    pairs: Vec<(String, String)>,
}

impl PromptMaskSession {
    pub fn masked_count(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    fn intern(&mut self, secret: &str) -> String {
        if let Some((placeholder, _)) = self.pairs.iter().find(|(_, orig)| orig == secret) {
            return placeholder.clone();
        }
        let id = self.pairs.len() + 1;
        let placeholder = format!("{MASK_PREFIX}{id}]");
        self.pairs.push((placeholder.clone(), secret.to_string()));
        placeholder
    }

    /// 针对纯文本字符串（已从 JSON 解析出的字段）执行直接还原。
    pub fn unmask_plain_str(&self, input: &str) -> String {
        if self.pairs.is_empty() || !input.contains(MASK_PREFIX) {
            return input.to_string();
        }
        let mut out = input.to_string();
        for (placeholder, original) in &self.pairs {
            if out.contains(placeholder.as_str()) {
                out = out.replace(placeholder.as_str(), original);
            }
        }
        out
    }

    /// 针对 JSON 字符串（非流式响应或 SSE data 行）执行 JSON 转义安全还原。
    pub fn unmask_json_str(&self, input: &str) -> String {
        if self.pairs.is_empty() || !input.contains(MASK_PREFIX) {
            return input.to_string();
        }
        let mut out = input.to_string();
        for (placeholder, original) in &self.pairs {
            if out.contains(placeholder.as_str()) {
                let escaped = escape_json_string_content(original);
                out = out.replace(placeholder.as_str(), &escaped);
            }
        }
        out
    }

    pub fn unmask_json_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        if self.pairs.is_empty() {
            return bytes.to_vec();
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return bytes.to_vec();
        };
        if !text.contains(MASK_PREFIX) {
            return bytes.to_vec();
        }
        self.unmask_json_str(text).into_bytes()
    }

    pub fn into_stream_unmasker(self) -> StreamUnmasker {
        StreamUnmasker {
            session: self,
            line_buf: String::new(),
            delta_carry: String::new(),
            last_delta_kind: SseDeltaKind::OpenAiChat,
            last_anthropic_index: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SseDeltaKind {
    OpenAiChat,
    Anthropic,
    OpenAiResponses,
    Gemini,
}

/// 跨 SSE chunk 与跨 JSON Token 边界的流式还原器：
/// 不仅支持原始字节流跨 chunk 还原，更针对真实大模型把 `[BH_MASK_1]` 拆成多个
/// `delta.content` / `delta.text` / `parts[0].text` SSE 事件的场景，跨事件暂存未闭合占位符前缀并无损还原。
pub struct StreamUnmasker {
    session: PromptMaskSession,
    line_buf: String,
    delta_carry: String,
    last_delta_kind: SseDeltaKind,
    last_anthropic_index: u64,
}

impl StreamUnmasker {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        if self.session.is_empty() {
            return chunk.to_vec();
        }
        self.line_buf.push_str(&String::from_utf8_lossy(chunk));
        let mut out = String::new();
        while let Some(pos) = self.line_buf.find('\n') {
            let line = self.line_buf[..=pos].to_string();
            self.line_buf.drain(..=pos);
            self.process_sse_line(&line, &mut out);
        }
        out.into_bytes()
    }

    fn flush_carry_frame(&mut self, out: &mut String) {
        if self.delta_carry.is_empty() {
            return;
        }
        let rem = std::mem::take(&mut self.delta_carry);
        let restored = self.session.unmask_plain_str(&rem);
        if restored.is_empty() {
            return;
        }
        match self.last_delta_kind {
            SseDeltaKind::OpenAiChat => {
                let payload = serde_json::json!({
                    "choices": [{ "index": 0, "delta": { "content": restored } }]
                });
                out.push_str("data: ");
                out.push_str(&payload.to_string());
                out.push_str("\n\n");
            }
            SseDeltaKind::Anthropic => {
                let payload = serde_json::json!({
                    "type": "content_block_delta",
                    "index": self.last_anthropic_index,
                    "delta": { "type": "text_delta", "text": restored }
                });
                out.push_str("event: content_block_delta\ndata: ");
                out.push_str(&payload.to_string());
                out.push_str("\n\n");
            }
            SseDeltaKind::OpenAiResponses => {
                let payload = serde_json::json!({
                    "type": "response.output_text.delta",
                    "delta": restored
                });
                out.push_str("event: response.output_text.delta\ndata: ");
                out.push_str(&payload.to_string());
                out.push_str("\n\n");
            }
            SseDeltaKind::Gemini => {
                let payload = serde_json::json!({
                    "candidates": [{
                        "index": 0,
                        "content": { "role": "model", "parts": [{ "text": restored }] }
                    }]
                });
                out.push_str("data: ");
                out.push_str(&payload.to_string());
                out.push_str("\n\n");
            }
        }
    }

    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = String::new();
        if !self.line_buf.is_empty() {
            let rem = std::mem::take(&mut self.line_buf);
            self.process_sse_line(&rem, &mut out);
        }
        // 若流末尾仍有未闭合的普通前缀（例如模型原文以 `[BH` 结尾），按当前协议帧格式透出给调用方。
        self.flush_carry_frame(&mut out);
        out.into_bytes()
    }

    fn process_sse_line(&mut self, raw_line: &str, out: &mut String) {
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        let line_ending = &raw_line[trimmed.len()..];
        let Some(data_payload) = trimmed.strip_prefix("data:") else {
            out.push_str(raw_line);
            return;
        };
        let trimmed_data = data_payload.trim();
        if trimmed_data.is_empty() || trimmed_data == "[DONE]" {
            // 遇到 [DONE] 前先把暂存的非占位符尾部作为普通内容吐出（若有）
            if trimmed_data == "[DONE]" {
                self.flush_carry_frame(out);
            }
            out.push_str(raw_line);
            return;
        }

        let Ok(mut val) = serde_json::from_str::<Value>(trimmed_data) else {
            out.push_str(&self.session.unmask_json_str(raw_line));
            return;
        };

        // 遇到 Anthropic / Responses 块结束或流结束事件前，先刷出可能残留的普通文本前缀（如 `[BH`）。
        if matches!(
            val.get("type").and_then(Value::as_str),
            Some(
                "content_block_stop"
                    | "message_stop"
                    | "response.output_text.done"
                    | "response.completed"
            )
        ) {
            self.flush_carry_frame(out);
        }

        if let Some((kind, block_idx, text_ref)) = mutable_sse_text_delta(&mut val) {
            self.last_delta_kind = kind;
            if let Some(idx) = block_idx {
                self.last_anthropic_index = idx;
            }
            let combined = if self.delta_carry.is_empty() {
                std::mem::take(text_ref)
            } else {
                let mut buf = std::mem::take(&mut self.delta_carry);
                buf.push_str(text_ref);
                buf
            };
            let hold_from = trailing_partial_mask_start(&combined);
            let ready = if hold_from < combined.len() {
                self.delta_carry = combined[hold_from..].to_string();
                &combined[..hold_from]
            } else {
                combined.as_str()
            };
            *text_ref = self.session.unmask_plain_str(ready);
            if let Ok(serialized) = serde_json::to_string(&val) {
                out.push_str("data: ");
                out.push_str(&serialized);
                out.push_str(line_ending);
                return;
            }
        }

        out.push_str(&self.session.unmask_json_str(raw_line));
    }
}

fn mutable_sse_text_delta(val: &mut Value) -> Option<(SseDeltaKind, Option<u64>, &mut String)> {
    let (kind, ptr, block_idx) = if val
        .pointer("/choices/0/delta/content")
        .and_then(Value::as_str)
        .is_some()
    {
        (SseDeltaKind::OpenAiChat, "/choices/0/delta/content", None)
    } else if val.get("type").and_then(Value::as_str) == Some("content_block_delta")
        && val.pointer("/delta/text").and_then(Value::as_str).is_some()
    {
        let idx = val.get("index").and_then(Value::as_u64);
        (SseDeltaKind::Anthropic, "/delta/text", idx)
    } else if val.get("type").and_then(Value::as_str) == Some("response.output_text.delta")
        && val.get("delta").and_then(Value::as_str).is_some()
    {
        (SseDeltaKind::OpenAiResponses, "/delta", None)
    } else if val
        .pointer("/candidates/0/content/parts/0/text")
        .and_then(Value::as_str)
        .is_some()
    {
        (
            SseDeltaKind::Gemini,
            "/candidates/0/content/parts/0/text",
            None,
        )
    } else {
        return None;
    };
    match val.pointer_mut(ptr) {
        Some(Value::String(s)) => Some((kind, block_idx, s)),
        _ => None,
    }
}

/// 若字符串尾部可能是未闭合的 `[BH_MASK_...` 前缀（或 `[`、`[BH` 等部分前缀），返回需要暂存的起始字节索引。
fn trailing_partial_mask_start(s: &str) -> usize {
    let bytes = s.as_bytes();
    let search_start = bytes.len().saturating_sub(MAX_PLACEHOLDER_LEN);
    let mut i = bytes.len();
    while i > search_start {
        i -= 1;
        if bytes[i] == b'[' {
            let tail = &s[i..];
            if tail.contains(']') {
                return bytes.len();
            }
            if MASK_PREFIX.starts_with(tail) || tail.starts_with(MASK_PREFIX) {
                return i;
            }
            return bytes.len();
        }
    }
    bytes.len()
}

fn escape_json_string_content(raw: &str) -> String {
    match serde_json::to_string(raw) {
        Ok(quoted) if quoted.len() >= 2 => quoted[1..quoted.len() - 1].to_string(),
        _ => raw.to_string(),
    }
}

/// 扫描请求体 JSON 中的 Prompt 文本字段，若命中敏感信息则返回脱敏后的新请求体与可逆还原会话。
/// 若未发现任何敏感信息返回 `None`（零额外序列化开销）。
pub fn mask_request_body(body: &[u8]) -> Option<(Vec<u8>, PromptMaskSession)> {
    let mut root: Value = serde_json::from_slice(body).ok()?;
    let mut session = PromptMaskSession::default();
    if let Some(obj) = root.as_object_mut() {
        for key in ["system", "messages", "input", "contents"] {
            if let Some(val) = obj.get_mut(key) {
                mask_prompt_value(val, &mut session);
            }
        }
    }
    if session.is_empty() {
        return None;
    }
    let bytes = serde_json::to_vec(&root).ok()?;
    Some((bytes, session))
}

fn mask_prompt_value(val: &mut Value, session: &mut PromptMaskSession) {
    match val {
        Value::String(s) => {
            if let Some(replaced) = mask_text(s, session) {
                *s = replaced;
            }
        }
        Value::Array(items) => {
            for item in items {
                mask_prompt_value(item, session);
            }
        }
        Value::Object(map) => {
            for key in ["content", "text", "parts", "input", "output", "arguments"] {
                if let Some(child) = map.get_mut(key) {
                    mask_prompt_value(child, session);
                }
            }
        }
        _ => {}
    }
}

fn mask_text(text: &str, session: &mut PromptMaskSession) -> Option<String> {
    let mut current = text.to_string();
    let mut changed = false;

    // 1. PEM 私钥块（最高优先级，避免被后续短规则切碎）
    if current.contains("PRIVATE KEY-----") {
        let mut out = String::with_capacity(current.len());
        let mut cursor = 0usize;
        while let Some(rel_start) = current[cursor..].find("-----BEGIN ") {
            let start = cursor + rel_start;
            let Some(header_end_rel) = current[start..].find("PRIVATE KEY-----") else {
                break;
            };
            let after_header = start + header_end_rel + "PRIVATE KEY-----".len();
            let Some(end_marker_rel) = current[after_header..].find("-----END ") else {
                break;
            };
            let end_marker = after_header + end_marker_rel;
            let Some(final_rel) = current[end_marker..].find("PRIVATE KEY-----") else {
                break;
            };
            let end = end_marker + final_rel + "PRIVATE KEY-----".len();
            out.push_str(&current[cursor..start]);
            let placeholder = session.intern(&current[start..end]);
            out.push_str(&placeholder);
            cursor = end;
            changed = true;
        }
        if cursor > 0 {
            out.push_str(&current[cursor..]);
            current = out;
        }
    }

    // 2. 高置信度固定前缀密钥 / Token 与邮箱扫描
    let bytes = current.as_bytes();
    let mut out = String::with_capacity(current.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    let mut scan_changed = false;

    while i < bytes.len() {
        if current[i..].starts_with(MASK_PREFIX) {
            if let Some(end_rel) = current[i..].find(']') {
                i += end_rel + 1;
                continue;
            }
        }

        if let Some(end) = match_prefixed_secret(&current, i) {
            out.push_str(&current[cursor..i]);
            let placeholder = session.intern(&current[i..end]);
            out.push_str(&placeholder);
            i = end;
            cursor = end;
            scan_changed = true;
            continue;
        }

        if bytes[i] == b'@' {
            if let Some((start, end)) = match_email_at(&current, i, cursor) {
                out.push_str(&current[cursor..start]);
                let placeholder = session.intern(&current[start..end]);
                out.push_str(&placeholder);
                i = end;
                cursor = end;
                scan_changed = true;
                continue;
            }
        }

        i += current[i..].chars().next().map(char::len_utf8).unwrap_or(1);
    }

    if scan_changed {
        out.push_str(&current[cursor..]);
        current = out;
        changed = true;
    }

    changed.then_some(current)
}

fn is_boundary_before(s: &str, idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = s.as_bytes()[idx - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_')
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn match_prefixed_secret(s: &str, start: usize) -> Option<usize> {
    if !is_boundary_before(s, start) {
        return None;
    }
    let rest = &s[start..];
    let rules: &[(&str, usize)] = &[
        ("sk-ant-", 22),
        ("sk-proj-", 24),
        ("sk-", 24),
        ("AIza", 28),
        ("github_pat_", 30),
        ("ghp_", 24),
        ("gho_", 24),
        ("xoxb-", 20),
        ("xoxp-", 20),
        ("xoxa-", 20),
        ("AKIA", 20),
        ("bh-gw-", 18),
    ];

    for (prefix, min_len) in rules {
        if rest.starts_with(prefix) {
            let mut end = start + prefix.len();
            let bytes = s.as_bytes();
            while end < bytes.len() && is_token_char(bytes[end]) {
                end += 1;
            }
            if end - start >= *min_len {
                return Some(end);
            }
            return None;
        }
    }
    None
}

fn is_email_local_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_email_domain_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

fn match_email_at(s: &str, at_idx: usize, min_start: usize) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let mut start = at_idx;
    while start > min_start && is_email_local_char(bytes[start - 1]) {
        start -= 1;
    }
    while start < at_idx && bytes[start] == b'.' {
        start += 1;
    }
    if at_idx - start < 2 {
        return None;
    }
    let mut end = at_idx + 1;
    while end < bytes.len() && is_email_domain_char(bytes[end]) {
        end += 1;
    }
    while end > at_idx + 1 && bytes[end - 1] == b'.' {
        end -= 1;
    }
    let domain = &s[at_idx + 1..end];
    let (host, tld) = domain.rsplit_once('.')?;
    if host.is_empty()
        || !(2..=12).contains(&tld.len())
        || !tld.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return None;
    }
    Some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_secrets_and_emails_reversibly_across_json_and_split_sse_chunks() {
        let req = json!({
            "model": "claude-sonnet-4-5",
            "messages": [{
                "role": "user",
                "content": "My key is sk-proj-AbCdEf1234567890XyZ999 and contact alice@corp.example (repeat: sk-proj-AbCdEf1234567890XyZ999)"
            }]
        });
        let raw = serde_json::to_vec(&req).unwrap();
        let (masked_bytes, session) = mask_request_body(&raw).expect("should mask secrets");
        assert_eq!(session.masked_count(), 2);

        let masked_str = String::from_utf8(masked_bytes).unwrap();
        assert!(!masked_str.contains("sk-proj-AbCdEf1234567890XyZ999"));
        assert!(!masked_str.contains("alice@corp.example"));
        assert!(masked_str.contains("[BH_MASK_1]"));
        assert!(masked_str.contains("[BH_MASK_2]"));
        assert!(masked_str.contains("\"model\":\"claude-sonnet-4-5\""));

        let upstream_json =
            br#"{"choices":[{"message":{"content":"Use [BH_MASK_1] for [BH_MASK_2]"}}]}"#;
        let restored = String::from_utf8(session.unmask_json_bytes(upstream_json)).unwrap();
        assert!(restored.contains("sk-proj-AbCdEf1234567890XyZ999"));
        assert!(restored.contains("alice@corp.example"));

        let mut stream_unmasker = session.into_stream_unmasker();
        let c1 = stream_unmasker
            .feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"key=[BH_MA\"}}]}\n\n");
        let c2 = stream_unmasker.feed(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"SK_1] mail=[BH_MASK_2]\"}}]}\n\ndata: [DONE]\n\n",
        );
        let c3 = stream_unmasker.finish();
        let combined = format!(
            "{}{}{}",
            String::from_utf8(c1).unwrap(),
            String::from_utf8(c2).unwrap(),
            String::from_utf8(c3).unwrap()
        );
        assert!(combined.contains("sk-proj-AbCdEf1234567890XyZ999"));
        assert!(combined.contains("alice@corp.example"));
    }

    #[test]
    fn masks_pem_private_key_and_escapes_newlines_on_json_unmask() {
        let pem =
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----";
        let req = json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": format!("cert:\n{pem}")}]
        });
        let (masked, session) =
            mask_request_body(&serde_json::to_vec(&req).unwrap()).expect("should mask PEM");
        assert_eq!(session.masked_count(), 1);
        assert!(!String::from_utf8(masked)
            .unwrap()
            .contains("MIIEowIBAAKCAQEA"));

        let upstream = br#"{"text":"restored: [BH_MASK_1]"}"#;
        let restored = session.unmask_json_bytes(upstream);
        let parsed: Value = serde_json::from_slice(&restored).expect("must remain valid JSON");
        assert!(parsed["text"]
            .as_str()
            .unwrap()
            .contains("MIIEowIBAAKCAQEA"));
    }

    #[test]
    fn flushes_dangling_prefix_in_anthropic_sse_format_instead_of_openai_frame() {
        let req = json!({
            "model": "claude-sonnet-4-5",
            "messages": [{"role": "user", "content": "email: bob@corp.example"}]
        });
        let (_, session) = mask_request_body(&serde_json::to_vec(&req).unwrap()).unwrap();
        let mut unmasker = session.into_stream_unmasker();
        let out1 = String::from_utf8(unmasker.feed(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"end [BH\"}}\n\n",
        ))
        .unwrap();
        let out2 = String::from_utf8(unmasker.feed(
            b"event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        ))
        .unwrap();
        let out3 = String::from_utf8(unmasker.finish()).unwrap();
        let all = format!("{out1}{out2}{out3}");
        assert!(all.contains("\"type\":\"text_delta\""));
        assert!(all.contains("[BH"));
        assert!(!all.contains("\"choices\""));
    }
}
