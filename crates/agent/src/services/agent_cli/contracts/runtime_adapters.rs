use crate::models::{
    AgentCliKind, CliConfigSnapshot, CliSessionMessageRole, CliSessionSummary, OAuthCredential,
    Provider, ProviderAuth, TemporaryCliSessionMode,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};

#[derive(Debug, Clone, Default)]
pub(crate) struct EnvironmentPatch {
    set: BTreeMap<String, String>,
    remove: BTreeSet<String>,
}

impl EnvironmentPatch {
    pub(crate) fn set(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        self.remove.remove(&name);
        self.set.insert(name, value.into());
    }

    pub(crate) fn set_path(&mut self, name: impl Into<String>, path: &Path) {
        self.set(
            name,
            crate::platform::paths::compatible_path(path).to_string_lossy(),
        );
    }

    pub(crate) fn remove(&mut self, name: impl Into<String>) {
        let name = name.into();
        self.set.remove(&name);
        self.remove.insert(name);
    }

    pub(crate) fn set_values(&self) -> impl Iterator<Item = (&str, &str)> {
        self.set
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    pub(crate) fn removed_names(&self) -> impl Iterator<Item = &str> {
        self.remove.iter().map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum TemporaryLaunchConfiguration<'a> {
    Native,
    Provider {
        provider_name: &'a str,
        api_key: &'a str,
        base_url: &'a str,
    },
    /// OAuth cards carry no API key. The vendor token reaches the CLI through
    /// the agent's own authorization file inside the launch directory, so the
    /// user's real login is never read, replaced, or renewed by this launch.
    OAuth {
        auth: &'a ProviderAuth,
        identity: &'a OAuthCredential,
    },
}

pub(crate) struct TemporaryLaunchRequest<'a> {
    pub configuration: TemporaryLaunchConfiguration<'a>,
    pub model: &'a str,
    pub session_name: &'a str,
    pub resume_id: &'a str,
    pub session_mode: TemporaryCliSessionMode,
    /// Directory owned by this launch. Auxiliary files are written beneath it
    /// and the whole directory is removed when the launch ends. Preview passes
    /// a placeholder path.
    pub launch_directory: &'a Path,
}

/// A file the agent CLI reads from its own configuration directory. `path` is
/// relative to the launch directory. `settings` marks the single JSON document
/// that per-launch run settings merge into.
pub(crate) struct TemporaryAuxiliaryFile {
    pub path: &'static str,
    pub settings: bool,
    pub content: String,
}

impl Clone for TemporaryAuxiliaryFile {
    fn clone(&self) -> Self {
        Self {
            path: self.path,
            settings: self.settings,
            content: self.content.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TemporaryLaunchPlan {
    pub args: Vec<String>,
    pub environment: EnvironmentPatch,
    pub auxiliary_files: Vec<TemporaryAuxiliaryFile>,
    /// The agent's own configuration root inside the launch directory, when the
    /// adapter already pointed the agent at an isolated home (an OAuth launch).
    /// Session isolation must reuse that home instead of choosing a second one.
    pub isolated_home: Option<&'static str>,
}

impl TemporaryLaunchPlan {
    pub(crate) fn isolated_home(&self) -> Option<&'static str> {
        self.isolated_home
    }

    pub(crate) fn settings_path(&self) -> Option<&str> {
        self.auxiliary_files
            .iter()
            .find(|file| file.settings)
            .map(|file| file.path)
    }

    pub(crate) fn settings_document(&self) -> Option<&str> {
        self.auxiliary_files
            .iter()
            .find(|file| file.settings)
            .map(|file| file.content.as_str())
    }

    /// Replaces the settings document the adapter placed for this launch.
    pub(crate) fn write_settings_document(&mut self, content: String) -> Result<(), String> {
        let file = self
            .auxiliary_files
            .iter_mut()
            .find(|file| file.settings)
            .ok_or("当前 Agent 临时启动没有可写入的设置文件")?;
        file.content = content;
        Ok(())
    }
}

impl fmt::Debug for TemporaryAuxiliaryFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TemporaryAuxiliaryFile")
            .field("path", &self.path)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

type TemporaryLaunchBuilder =
    for<'a> fn(TemporaryLaunchRequest<'a>) -> Result<TemporaryLaunchPlan, String>;

#[derive(Clone, Copy)]
pub(crate) struct TemporaryLaunchFeatures {
    pub model_selection: bool,
    pub session_resume: bool,
    pub session_name: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct TemporaryLaunchAdapter {
    features: TemporaryLaunchFeatures,
    build_plan: TemporaryLaunchBuilder,
}

impl TemporaryLaunchAdapter {
    pub(crate) const fn new(
        features: TemporaryLaunchFeatures,
        build_plan: TemporaryLaunchBuilder,
    ) -> Self {
        Self {
            features,
            build_plan,
        }
    }

    pub(crate) const fn supports_model_selection(&self) -> bool {
        self.features.model_selection
    }

    pub(crate) const fn supports_session_resume(&self) -> bool {
        self.features.session_resume
    }

    pub(crate) const fn supports_session_name(&self) -> bool {
        self.features.session_name
    }

    pub(crate) fn build_plan(
        &self,
        request: TemporaryLaunchRequest<'_>,
    ) -> Result<TemporaryLaunchPlan, String> {
        (self.build_plan)(request)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AgentFilePlan {
    pub path: PathBuf,
    pub content: String,
}

#[derive(Debug, Clone)]
pub(crate) enum LivenessResponseSource {
    Stdout,
    File(PathBuf),
}

pub(crate) struct LivenessRequest<'a> {
    pub api_key: &'a str,
    pub base_url: &'a str,
    pub model: &'a str,
    pub prompt: &'a str,
    pub timeout_seconds: u64,
    pub isolated_home: &'a Path,
    pub output_path: &'a Path,
}

#[derive(Debug, Clone)]
pub(crate) struct LivenessPlan {
    pub args: Vec<String>,
    pub environment: EnvironmentPatch,
    pub files: Vec<AgentFilePlan>,
    pub response_source: LivenessResponseSource,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ParsedTokenUsage {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub total_cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ParsedLivenessOutput {
    pub response: String,
    pub error: Option<String>,
    pub usage: ParsedTokenUsage,
}

type LivenessPlanBuilder = for<'a> fn(LivenessRequest<'a>) -> Result<LivenessPlan, String>;
type LivenessOutputParser = fn(&str, &str) -> ParsedLivenessOutput;

#[derive(Clone, Copy)]
pub(crate) struct LivenessAdapter {
    build_plan: LivenessPlanBuilder,
    parse_output: LivenessOutputParser,
}

impl LivenessAdapter {
    pub(crate) const fn new(
        build_plan: LivenessPlanBuilder,
        parse_output: LivenessOutputParser,
    ) -> Self {
        Self {
            build_plan,
            parse_output,
        }
    }

    pub(crate) fn build_plan(&self, request: LivenessRequest<'_>) -> Result<LivenessPlan, String> {
        (self.build_plan)(request)
    }

    pub(crate) fn parse_output(&self, response_output: &str, stdout: &str) -> ParsedLivenessOutput {
        (self.parse_output)(response_output, stdout)
    }
}

/// A resolved native library, independent of CLI installation availability.
#[derive(Debug, Clone)]
pub(crate) struct SessionHistorySource {
    pub config_root: PathBuf,
    pub launch_environment: EnvironmentPatch,
    pub resume_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct SessionHistoryRecord {
    pub summary: CliSessionSummary,
    /// Exact private native record locator. Never accepted from the frontend.
    pub locator: PathBuf,
    pub record_key: String,
    pub role: crate::models::AgentSessionRole,
    pub parent_native_id: Option<String>,
    pub resume_reason: Option<String>,
    /// Native metadata is readable, but no validated transcript can be opened.
    /// Such records remain listable; their locator must never be used for reads.
    pub content_unavailable_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct SessionHistoryWorkspace {
    pub workdir: PathBuf,
    pub records: Vec<SessionHistoryRecord>,
    pub complete: bool,
    pub diagnostics: Vec<String>,
}

/// Source enumeration can fail before a workspace is known. Keep that state
/// separate from per-directory reads, including an empty native library.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionHistoryScan {
    pub workspaces: Vec<SessionHistoryWorkspace>,
    pub diagnostics: Vec<String>,
}

impl SessionHistoryScan {
    pub(crate) fn new(workdirs: &[PathBuf]) -> Self {
        Self {
            workspaces: workdirs
                .iter()
                .map(|path| SessionHistoryWorkspace::new(path))
                .collect(),
            diagnostics: Vec::new(),
        }
    }

    pub(crate) fn workspace(&mut self, path: &Path) -> &mut SessionHistoryWorkspace {
        let index = self
            .workspaces
            .iter()
            .position(|workspace| workspace.workdir == path)
            .unwrap_or_else(|| {
                self.workspaces.push(SessionHistoryWorkspace::new(path));
                self.workspaces.len() - 1
            });
        &mut self.workspaces[index]
    }

    pub(crate) fn failed(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.diagnostics.len() < 4 && !self.diagnostics.contains(&message) {
            self.diagnostics.push(message);
        }
    }
}

/// Identity enumeration has no dependency on transcript contents, display
/// summaries or resume eligibility. Both modes use the same native scope and
/// record-key rules; identity records never enter the resume-reference registry.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SessionHistoryReadMode {
    Identities,
    Summaries,
}

impl SessionHistoryRecord {
    pub(crate) fn identity(
        kind: AgentCliKind,
        id: String,
        workdir: &Path,
        locator: PathBuf,
    ) -> Self {
        Self {
            record_key: id.clone(),
            summary: CliSessionSummary {
                id,
                title: String::new(),
                preview: None,
                model: None,
                models: Vec::new(),
                cli_kind: kind,
                created_at: None,
                updated_at: None,
                workdir: workdir.to_string_lossy().into_owned(),
                cli_version: None,
                archived: false,
                can_resume: false,
                metadata_source: "nativeIdentity".into(),
            },
            locator,
            role: crate::models::AgentSessionRole::Unknown,
            parent_native_id: None,
            resume_reason: None,
            content_unavailable_reason: None,
        }
    }
}

impl SessionHistoryWorkspace {
    pub(crate) fn new(workdir: &Path) -> Self {
        Self {
            workdir: workdir.to_path_buf(),
            records: Vec::new(),
            complete: true,
            diagnostics: Vec::new(),
        }
    }

    pub(crate) fn failed(&mut self, message: impl Into<String>) {
        self.complete = false;
        if self.diagnostics.len() < 4 {
            self.diagnostics.push(message.into());
        }
    }

    /// 单个会话的正文缺失、索引不一致或解析失败只影响该会话本身，
    /// 来源枚举仍然完整。记录说明但不把整个来源标记为不完整。
    pub(crate) fn note(&mut self, message: impl Into<String>) {
        if self.diagnostics.len() < 4 {
            self.diagnostics.push(message.into());
        }
    }
}

/// A request-owned budget. It is shared with native file readers, so cancelling
/// IPC work also stops enumeration, transcript reads and SQLite row iteration.
#[derive(Debug, Clone)]
pub(crate) struct SessionReadBudget {
    pub deadline: Instant,
    pub cancelled: Arc<AtomicBool>,
    pub max_bytes: u64,
    pub bytes: Arc<std::sync::atomic::AtomicU64>,
}

impl SessionReadBudget {
    pub(crate) fn new(deadline: Instant, cancelled: Arc<AtomicBool>, max_bytes: u64) -> Self {
        Self {
            deadline,
            cancelled,
            max_bytes,
            bytes: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err("会话读取已取消".into());
        }
        if Instant::now() >= self.deadline {
            return Err("会话读取达到时间预算；当前结果不完整".into());
        }
        if self.bytes.load(Ordering::Relaxed) > self.max_bytes {
            return Err("会话读取达到字节预算；当前结果不完整".into());
        }
        Ok(())
    }

    pub(crate) fn record(&self, bytes: usize) -> Result<(), String> {
        self.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
        self.check()
    }
}

type SessionHistorySourceResolver = fn() -> Result<SessionHistorySource, String>;
type SessionHistoryScanner = fn(
    AgentCliKind,
    &Path,
    // Empty selects all native history, independent of registered workspaces.
    &[PathBuf],
    &SessionReadBudget,
    SessionHistoryReadMode,
) -> Result<SessionHistoryScan, String>;
type SessionTranscriptSourceReader =
    fn(&SessionHistoryRecord) -> Result<Vec<SessionTranscriptSource>, String>;

#[derive(Clone, Copy)]
pub(crate) struct SessionHistoryAdapter {
    pub launch_environment: fn(&Path) -> Result<EnvironmentPatch, &'static str>,
    pub source: SessionHistorySourceResolver,
    pub scan: SessionHistoryScanner,
    pub transcript: SessionTranscriptSourceReader,
    pub relocation: Option<SessionProjectRelocationAdapter>,
}

#[derive(Clone)]
pub(crate) struct SessionProjectRelocationPaths {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub from: String,
    pub to: String,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionRelocationFileKind {
    MainTranscript,
    Transcript,
    Document,
    Copy,
}
#[derive(Clone, Copy)]
pub(crate) struct SessionProjectRelocationAdapter {
    pub paths: fn(&Path, &Path, &str, &str) -> Result<SessionProjectRelocationPaths, String>,
    pub file_kind: fn(&Path) -> SessionRelocationFileKind,
    pub transform: SessionRelocationTransform,
}

pub(crate) type SessionRelocationTransform =
    fn(&Path, &[u8], &SessionProjectRelocationPaths, bool) -> Result<(Vec<u8>, bool), String>;

pub(crate) type SessionMetadataLookup =
    for<'a> fn(
        SessionMetadataLookupRequest<'a>,
    ) -> Result<SessionMetadataLookupResult, SessionMetadataLookupError>;

#[derive(Debug, Clone)]
pub(crate) struct SessionMetadataLookupRequest<'a> {
    pub cli_kind: AgentCliKind,
    pub session_id: &'a str,
    pub workdir: Option<&'a Path>,
    pub transcript_path_hint: Option<&'a Path>,
    pub previous: Option<&'a SessionMetadataCursor>,
    pub budget: SessionMetadataLookupBudget,
}

#[derive(Debug, Clone)]
pub(crate) struct SessionMetadataLookupBudget {
    pub max_bytes: usize,
    pub deadline: Instant,
    pub cancelled: Arc<AtomicBool>,
}

impl SessionMetadataLookupBudget {
    pub(crate) fn check(&self, bytes: usize) -> Result<(), SessionMetadataLookupError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(SessionMetadataLookupError::Cancelled);
        }
        if Instant::now() >= self.deadline || bytes > self.max_bytes {
            return Err(SessionMetadataLookupError::TimedOut);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionMetadataSnapshot {
    pub title: Option<String>,
    pub model: Option<String>,
    pub workdir: Option<String>,
    pub last_activity_at: Option<i64>,
    pub source_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionMetadataCursor {
    pub source_identity: String,
    pub source_len: u64,
    pub next_offset: u64,
    pub parser_version: u32,
    pub opaque_state: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionMetadataLookupResult {
    Ready {
        snapshot: SessionMetadataSnapshot,
        cursor: Option<SessionMetadataCursor>,
    },
    Pending {
        partial: Option<SessionMetadataSnapshot>,
        cursor: SessionMetadataCursor,
    },
    NotReady,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionMetadataLookupError {
    Unsupported(String),
    Cancelled,
    TimedOut,
    InvalidSource,
    Io(String),
    Parse(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionSearchTerm {
    pub index: usize,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionContentSearchRequest {
    pub terms: Vec<SessionSearchTerm>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionContentSearchResult {
    pub matched_term_indexes: Vec<usize>,
    pub has_content: bool,
    pub hit: Option<crate::models::SessionSearchHit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SessionTranscriptMessage {
    pub id: String,
    pub role: CliSessionMessageRole,
    pub content: String,
    pub metadata: crate::models::SessionMessageMetadata,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionTranscriptFormat {
    Lines,
    Messages,
    /// One bounded JSON document. Used by agents that store one file per
    /// message instead of a message list.
    Document,
}

/// SQLite-backed transcript rows. The query must select exactly two columns:
/// an integer row key and a JSON payload. `?1` is the last consumed row key,
/// `?2` the row limit, and `?3` the native session scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SqliteTranscript {
    pub query: &'static str,
    pub scope: String,
}

/// Native adapters decode records; the shared index owns I/O, checkpoints and
/// transactions. Decoder state must contain only small parsing metadata.
pub(crate) struct SessionTranscriptSource {
    pub path: PathBuf,
    pub parser_version: u32,
    pub format: SessionTranscriptFormat,
    /// Whether an arbitrary complete-record boundary is also a safe decoding
    /// boundary. Streaming formats whose records append to state established
    /// by earlier records must keep this false: a window would otherwise show
    /// only the tail of the straddling message.
    pub window_safe: bool,
    /// When present the rows come from SQLite rather than the file at `path`.
    pub sqlite: Option<SqliteTranscript>,
    pub decode: fn(&Path, u64, &[u8], &mut serde_json::Value) -> Vec<SessionTranscriptMutation>,
}

pub(crate) enum SessionTranscriptMutation {
    Usage(crate::models::SessionUsageRecord),
    Put {
        message: SessionTranscriptMessage,
        priority: i64,
    },
    Append {
        message: SessionTranscriptMessage,
        priority: i64,
    },
    Clear,
    Rewind(String),
    RemoveGroup(String),
}

#[derive(Clone, Copy)]
pub(crate) struct SessionAdapter {
    history: SessionHistoryAdapter,
    metadata: Option<SessionMetadataLookup>,
}

impl SessionAdapter {
    pub(crate) const fn new(
        history: SessionHistoryAdapter,
        metadata: Option<SessionMetadataLookup>,
    ) -> Self {
        Self { history, metadata }
    }
    pub(crate) const fn supports_detail(&self) -> bool {
        true
    }
    pub(crate) const fn supports_search(&self) -> bool {
        true
    }
    pub(crate) const fn supports_metadata(&self) -> bool {
        self.metadata.is_some()
    }
    pub(crate) fn history(&self) -> &SessionHistoryAdapter {
        &self.history
    }
    pub(crate) fn lookup_metadata(
        &self,
        request: SessionMetadataLookupRequest<'_>,
    ) -> Result<SessionMetadataLookupResult, SessionMetadataLookupError> {
        let lookup = self.metadata.ok_or_else(|| {
            SessionMetadataLookupError::Unsupported(
                "当前 Agent CLI 不支持定向会话元数据读取".into(),
            )
        })?;
        lookup(request)
    }
}

type ConfigSnapshotReader = fn(AgentCliKind, &[Provider]) -> CliConfigSnapshot;
type ConfigCandidateBuilder = fn(
    AgentCliKind,
    &Provider,
    &str,
) -> Result<
    Vec<super::super::configuration::contracts::ProviderConfigurationCandidate>,
    String,
>;

#[derive(Clone, Copy)]
pub(crate) struct DefaultConfigAdapter {
    snapshot: ConfigSnapshotReader,
    candidates: ConfigCandidateBuilder,
}

impl DefaultConfigAdapter {
    pub(crate) const fn new(
        snapshot: ConfigSnapshotReader,
        candidates: ConfigCandidateBuilder,
    ) -> Self {
        Self {
            snapshot,
            candidates,
        }
    }

    pub(crate) fn snapshot(
        &self,
        cli_kind: AgentCliKind,
        providers: &[Provider],
    ) -> CliConfigSnapshot {
        (self.snapshot)(cli_kind, providers)
    }

    pub(crate) fn candidates(
        &self,
        cli_kind: AgentCliKind,
        provider: &Provider,
        api_key_local_id: &str,
    ) -> Result<Vec<super::super::configuration::contracts::ProviderConfigurationCandidate>, String>
    {
        (self.candidates)(cli_kind, provider, api_key_local_id)
    }
}

type EndpointNormalizer = fn(&str) -> String;

#[derive(Clone, Copy)]
pub(crate) struct EndpointAdapter {
    normalize_base_url: EndpointNormalizer,
}

impl EndpointAdapter {
    pub(crate) const fn new(normalize_base_url: EndpointNormalizer) -> Self {
        Self { normalize_base_url }
    }

    pub(crate) fn normalize_base_url(&self, base_url: &str) -> String {
        (self.normalize_base_url)(base_url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_body_gaps_do_not_mark_the_workspace_incomplete() {
        let mut workspace = SessionHistoryWorkspace::new(Path::new("/work/demo"));
        workspace.note("会话正文已不可用");
        assert!(workspace.complete);
        assert_eq!(workspace.diagnostics, vec!["会话正文已不可用".to_string()]);

        workspace.failed("目录不可读");
        assert!(!workspace.complete);
    }
}
