use super::codex_asset::CodexAssetPayload;
use std::{collections::BTreeSet, fmt};

/// Adapter-owned native data that is needed to resolve an asset without
/// exposing the original configuration values through the public model.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum AgentMcpMatcherIdentity {
    Stdio { argv: Vec<String> },
    Remote { url: String },
}

impl fmt::Debug for AgentMcpMatcherIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (variant, argument_count) = match self {
            Self::Stdio { argv } => ("Stdio", argv.len()),
            Self::Remote { .. } => ("Remote", 0),
        };
        formatter
            .debug_struct("AgentMcpMatcherIdentity")
            .field("variant", &variant)
            .field("argument_count", &argument_count)
            .finish()
    }
}

/// Adapter-owned MCP policy metadata. Members are normalized by the owning
/// adapter before entering the common contract; raw policy objects remain in
/// the bounded source snapshot and are never copied into this payload.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum AgentMcpPolicyPayload {
    Allowed(BTreeSet<String>),
    Excluded(BTreeSet<String>),
    InvalidAllowed,
    InvalidExcluded,
}

impl fmt::Debug for AgentMcpPolicyPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("AgentMcpPolicyPayload");
        match self {
            Self::Allowed(members) => debug
                .field("policy_kind", &"Allowed")
                .field("member_count", &members.len()),
            Self::Excluded(members) => debug
                .field("policy_kind", &"Excluded")
                .field("member_count", &members.len()),
            Self::InvalidAllowed => debug.field("policy_kind", &"InvalidAllowed"),
            Self::InvalidExcluded => debug.field("policy_kind", &"InvalidExcluded"),
        }
        .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GeminiExtensionEnablementUnknownCause {
    InvalidEntry,
    WorkspaceUnavailable,
}

/// Codex requirements retain their native set lifecycle and matcher identity.
/// The root is emitted only after the whole allowlist was decoded and offered
/// to the bounded parser output. An absent root is not an empty allowlist.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum CodexRequirementsPayload {
    MissingFile,
    NoPolicy,
    AllowlistRoot { entry_count: usize },
    InvalidRequirements,
    Entry(CodexMcpRequirement),
}

#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct CodexMcpRequirement {
    pub(crate) identity: CodexRawMcpServerIdentity,
}

#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodexMcpServerCommandRequirement {
    pub(crate) command: CodexMcpServerCommandMatcher,
}

#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodexMcpServerUrlRequirement {
    pub(crate) url: CodexMcpServerValueMatcher,
}

#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(untagged)]
pub(crate) enum CodexRawMcpServerIdentity {
    LegacyCommand { command: String },
    LegacyUrl { url: String },
    CommandMatcher(CodexMcpServerCommandRequirement),
    UrlMatcher(CodexMcpServerUrlRequirement),
}

#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodexMcpServerCommandMatcher {
    pub(crate) executable: String,
    pub(crate) args: Vec<CodexMcpServerValueMatcher>,
}

#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "match", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum CodexMcpServerValueMatcher {
    Exact { value: String },
    Prefix { value: String },
    Regex { expression: String },
}

impl fmt::Debug for CodexMcpRequirement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, argument_count) = match &self.identity {
            CodexRawMcpServerIdentity::LegacyCommand { .. } => ("LegacyCommand", 0),
            CodexRawMcpServerIdentity::LegacyUrl { .. } => ("LegacyUrl", 0),
            CodexRawMcpServerIdentity::CommandMatcher(command) => {
                ("CommandMatcher", command.command.args.len())
            }
            CodexRawMcpServerIdentity::UrlMatcher(_) => ("UrlMatcher", 0),
        };
        formatter
            .debug_struct("CodexMcpRequirement")
            .field("identity_kind", &kind)
            .field("argument_count", &argument_count)
            .finish()
    }
}

impl fmt::Debug for CodexMcpServerValueMatcher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Exact { .. } => "Exact(<redacted>)",
            Self::Prefix { .. } => "Prefix(<redacted>)",
            Self::Regex { .. } => "Regex(<redacted>)",
        })
    }
}

impl fmt::Debug for CodexRequirementsPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingFile => formatter.write_str("MissingFile"),
            Self::NoPolicy => formatter.write_str("NoPolicy"),
            Self::AllowlistRoot { entry_count } => formatter
                .debug_struct("AllowlistRoot")
                .field("entry_count", entry_count)
                .finish(),
            Self::InvalidRequirements => formatter.write_str("InvalidRequirements"),
            Self::Entry(requirement) => formatter.debug_tuple("Entry").field(requirement).finish(),
        }
    }
}

/// Exact native matcher used by Gemini Hook definitions and disabled policy.
/// The value is intentionally private so display/IPC code cannot accidentally
/// turn a command, name, or native sentinel into public inventory evidence.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct AgentHookDisableMatcherIdentity {
    value: String,
}

impl AgentHookDisableMatcherIdentity {
    pub(crate) fn new(value: String) -> Self {
        Self { value }
    }
}

impl fmt::Debug for AgentHookDisableMatcherIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentHookDisableMatcherIdentity")
            .field("redacted", &true)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum AgentHookPolicyPayload {
    DisabledSet(BTreeSet<AgentHookDisableMatcherIdentity>),
    InvalidDisabledSet,
    /// Gemini's whole-system switch; absence emits no declaration.
    GlobalEnabled(Option<bool>),
}

/// The native adapter decides scope, union/precedence and exact-name matching.
/// A disabled set is a complete source witness, not a synthetic asset row.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum AgentSkillPolicyPayload {
    DisabledSet(BTreeSet<String>),
    InvalidDisabledSet,
}

impl fmt::Debug for AgentSkillPolicyPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DisabledSet(names) => formatter
                .debug_struct("SkillDisabledSet")
                .field("member_count", &names.len())
                .finish(),
            Self::InvalidDisabledSet => formatter.write_str("InvalidSkillDisabledSet"),
        }
    }
}

/// Typed provenance for an MCP definition.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentMcpDefinitionOrigin {
    Declared,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AgentMcpDefinitionPayload {
    pub(crate) identity: AgentMcpMatcherIdentity,
    pub(crate) origin: AgentMcpDefinitionOrigin,
}

impl fmt::Debug for AgentMcpDefinitionOrigin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Declared => "Declared",
        };
        formatter.write_str(value)
    }
}

impl fmt::Debug for AgentMcpDefinitionPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentMcpDefinitionPayload")
            .field("origin", &self.origin)
            .field("identity", &self.identity)
            .finish()
    }
}

/// Source-level invalid control evidence. This is intentionally private: it
/// lets resolution distinguish an unreadable control file from an absent one
/// without exposing raw snapshots or inventing public inventory fields.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAssetInvalidControl {
    McpEnablement,
    ExtensionEnablement,
}

impl fmt::Debug for AgentAssetInvalidControl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::McpEnablement => "McpEnablement",
            Self::ExtensionEnablement => "ExtensionEnablement",
        };
        formatter
            .debug_struct("AgentAssetInvalidControl")
            .field("control_kind", &kind)
            .finish()
    }
}

impl fmt::Debug for AgentHookPolicyPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("AgentHookPolicyPayload");
        match self {
            Self::DisabledSet(members) => debug
                .field("policy_kind", &"DisabledSet")
                .field("member_count", &members.len()),
            Self::InvalidDisabledSet => debug.field("policy_kind", &"InvalidDisabledSet"),
            Self::GlobalEnabled(value) => debug
                .field("policy_kind", &"GlobalEnabled")
                .field("valid", &value.is_some()),
        }
        .finish()
    }
}

#[derive(Clone, Default)]
pub(crate) enum AgentAssetNativePayload {
    #[default]
    None,
    TomlTable(toml::map::Map<String, toml::Value>),
    McpDefinition(AgentMcpDefinitionPayload),
    McpPolicy(AgentMcpPolicyPayload),
    CodexRequirements(CodexRequirementsPayload),
    CodexAsset(CodexAssetPayload),
    CodexHook(crate::services::agent_cli::codex::CodexHookPayload),
    ClaudeControl(crate::services::agent_cli::claude::ClaudeControlPayload),
    ClaudePlugin(crate::services::agent_cli::claude::ClaudePluginPayload),
    GrokPlugin(crate::services::agent_cli::grok::GrokPluginPayload),
    GrokHook(crate::services::agent_cli::grok::GrokHookPayload),
    GrokMcpDefinition {
        enabled: Option<bool>,
        valid: bool,
    },
    GrokSkillDefinition,
    GrokStateControl(GrokStateControl),
    GeminiMcpEnablementInvalid,
    GeminiExtensionEnablementUnknown(GeminiExtensionEnablementUnknownCause),
    HookDefinition(AgentHookDisableMatcherIdentity),
    HookPolicy(AgentHookPolicyPayload),
    SkillPolicy(AgentSkillPolicyPayload),
    InvalidControl(AgentAssetInvalidControl),
}

impl fmt::Debug for AgentAssetNativePayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => formatter
                .debug_struct("AgentAssetNativePayload")
                .field("variant", &"None")
                .finish(),
            Self::TomlTable(table) => formatter
                .debug_struct("AgentAssetNativePayload")
                .field("variant", &"TomlTable")
                .field("field_count", &table.len())
                .finish(),
            Self::McpDefinition(payload) => {
                let (variant, count) = match &payload.identity {
                    AgentMcpMatcherIdentity::Stdio { argv } => ("Stdio", argv.len()),
                    AgentMcpMatcherIdentity::Remote { .. } => ("Remote", 0),
                };
                formatter
                    .debug_struct("AgentAssetNativePayload")
                    .field("variant", &variant)
                    .field("argument_count", &count)
                    .field("origin", &payload.origin)
                    .finish()
            }
            Self::McpPolicy(policy) => formatter
                .debug_struct("AgentAssetNativePayload")
                .field("variant", &"McpPolicy")
                .field("policy", policy)
                .finish(),
            Self::CodexRequirements(requirements) => formatter
                .debug_struct("AgentAssetNativePayload")
                .field("variant", &"CodexRequirements")
                .field("requirements", requirements)
                .finish(),
            Self::CodexAsset(asset) => formatter.debug_tuple("CodexAsset").field(asset).finish(),
            Self::CodexHook(_) => formatter.write_str("CodexHook"),
            Self::ClaudeControl(control) => formatter
                .debug_tuple("ClaudeControl")
                .field(control)
                .finish(),
            Self::ClaudePlugin(_) => formatter.write_str("ClaudePlugin"),
            Self::GrokPlugin(_) => formatter.write_str("GrokPlugin"),
            Self::GrokHook(_) => formatter.write_str("GrokHook"),
            Self::GrokMcpDefinition { enabled, valid } => formatter
                .debug_struct("GrokMcpDefinition")
                .field("enabled", enabled)
                .field("valid", valid)
                .finish(),
            Self::GrokSkillDefinition => formatter.write_str("GrokSkillDefinition"),
            Self::GrokStateControl(control) => formatter
                .debug_tuple("GrokStateControl")
                .field(control)
                .finish(),
            Self::GeminiMcpEnablementInvalid => formatter.write_str("GeminiMcpEnablementInvalid"),
            Self::GeminiExtensionEnablementUnknown(cause) => formatter
                .debug_tuple("GeminiExtensionEnablementUnknown")
                .field(cause)
                .finish(),
            Self::HookDefinition(matcher) => {
                let _ = matcher;
                formatter
                    .debug_struct("AgentAssetNativePayload")
                    .field("variant", &"HookDefinition")
                    .field("matcher_present", &true)
                    .finish()
            }
            Self::HookPolicy(policy) => formatter
                .debug_struct("AgentAssetNativePayload")
                .field("variant", &"HookPolicy")
                .field("policy", policy)
                .finish(),
            Self::SkillPolicy(policy) => formatter
                .debug_struct("AgentAssetNativePayload")
                .field("variant", &"SkillPolicy")
                .field("policy", policy)
                .finish(),
            Self::InvalidControl(control) => formatter
                .debug_struct("AgentAssetNativePayload")
                .field("variant", &"InvalidControl")
                .field("control", control)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrokStateControl {
    McpDisabled,
    PluginEnabled,
    PluginDisabled,
    SkillDisabled,
    InvalidMcp,
    InvalidPlugin,
    InvalidSkill,
}
