mod codex_asset;
mod payloads;
mod runtime_adapters;
pub(crate) use codex_asset::{CodexAssetPayload, CodexSkillRule, CodexSkillSelector};
pub(crate) use payloads::*;
pub(crate) use runtime_adapters::*;

use crate::models::{
    AgentAssetCategory, AgentAssetDeclarationRole, AgentAssetDetails, AgentAssetDiagnostic,
    AgentAssetInstallationOrigin, AgentAssetNativeRef, AgentAssetPresence,
    AgentAssetResolutionParticipation, AgentAssetResolutionRelation, AgentAssetRevision,
    AgentAssetScope, AgentAssetSourceKind, AgentAssetState, AgentAssetSuppressionReason,
    AgentCliKind, AgentConfigurationContext, AgentInstallation, AgentTrustState,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct AgentAssetLogicalOrigin {
    pub scope: AgentAssetScope,
    pub precedence: u32,
}

impl AgentAssetSourceSpec {
    /// Snapshot-owned physical identity. Never resolve a pathname again while
    /// combining it with bytes from an earlier snapshot.
    pub(crate) fn definition_identity_path(&self) -> Option<&Path> {
        self.verified_physical_path.as_deref().or_else(|| {
            (!matches!(
                self.path_policy,
                AgentAssetSourcePathPolicy::ReadonlySkillLink { .. }
            ))
            .then_some(self.path.as_path())
        })
    }

    pub(crate) fn allows(&self, origin: AgentAssetLogicalOrigin) -> bool {
        self.allowed_logical_origins.contains(&origin)
    }

    pub(crate) fn logical_origins_valid(&self) -> bool {
        let origins = &self.allowed_logical_origins;
        !origins.is_empty() && origins.len() <= 8 && {
            let mut unique = origins.clone();
            unique.sort();
            unique.dedup();
            unique.len() == origins.len()
        }
    }

    /// Normalize the origin allow-list at the source admission boundary.
    /// Ordering is an implementation detail, while duplicates are ambiguous
    /// input and must be rejected rather than silently collapsed.
    pub(crate) fn normalize_logical_origins(&mut self) -> bool {
        if self.allowed_logical_origins.is_empty() || self.allowed_logical_origins.len() > 8 {
            return false;
        }
        self.allowed_logical_origins.sort();
        self.logical_origins_valid()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AgentAssetSourceSpec {
    pub native_source_key: String,
    pub label: String,
    pub scope: AgentAssetScope,
    pub origin: AgentAssetInstallationOrigin,
    /// Explicit native package provenance; installation location alone is not authorship.
    pub provider: crate::models::AgentAssetProviderOrigin,
    pub path: PathBuf,
    pub allowed_root: PathBuf,
    pub path_policy: AgentAssetSourcePathPolicy,
    pub verified_physical_path: Option<PathBuf>,
    pub precedence: u32,
    pub writable: bool,
    pub sensitive: bool,
    pub source_kind: AgentAssetSourceKind,
    pub categories: Vec<AgentAssetCategory>,
    /// A dedicated Hook policy source cannot add configured handlers. Its read
    /// failure affects enablement proof, not the independent configured count.
    pub hook_definition_source: bool,
    pub allowed_logical_origins: Vec<AgentAssetLogicalOrigin>,
}

/// Native opt-in for observed Skill directory references. Ordinary sources and
/// follow-ups retain the same no-follow boundary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum AgentAssetSourcePathPolicy {
    #[default]
    NoFollow,
    ReadonlySkillLinkRoot {
        shared_root: PathBuf,
    },
    ReadonlySkillLink {
        shared_root: PathBuf,
        manifest_path: PathBuf,
        manifest_revision: AgentAssetRevision,
        entry_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentAssetDirectoryEntry {
    pub name: String,
    pub source_kind: AgentAssetSourceKind,
    pub is_symlink: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum AgentAssetSnapshot {
    Missing {
        revision: AgentAssetRevision,
    },
    File {
        bytes: Vec<u8>,
        revision: AgentAssetRevision,
    },
    DirectoryManifest {
        entries: Vec<AgentAssetDirectoryEntry>,
        revision: AgentAssetRevision,
        /// A follow-up source may only be requested from a complete manifest.
        /// Bounded manifests still expose their deterministic prefix for
        /// inventory, but are not authoritative for child discovery.
        complete: bool,
    },
    Blocked {
        revision: AgentAssetRevision,
        diagnostic: AgentAssetDiagnostic,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentContextDiscoveryRequest<'a> {
    pub environment_id: &'a str,
    pub agent_kind: AgentCliKind,
    pub home: &'a Path,
    pub workspace: Option<&'a Path>,
    pub installations: &'a [AgentInstallation],
    pub workspace_trust: AgentTrustState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentOutputStop {
    Deadline,
    SourceLimit,
    EntryLimit,
    InvalidOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentDiagnosticEmission {
    Accepted,
    Duplicate,
    Saturated,
}

pub(crate) trait AgentDiagnosticOutput {
    fn has_regular_capacity(&self) -> bool;
    fn emit_diagnostic(&mut self, value: AgentAssetDiagnostic) -> AgentDiagnosticEmission;
}

pub(crate) trait InitialSourceOutput: AgentDiagnosticOutput {
    fn emit_initial(&mut self, source: AgentAssetSourceSpec) -> ControlFlow<AgentOutputStop>;

    /// Admit a native seed and read it through the shared bounded snapshot port.
    /// The same snapshot is retained for parsing; absence of a reader grants no
    /// authority to perform an independent filesystem read. A stopped source
    /// output remains distinct from an admitted seed without a reader.
    fn snapshot_initial(
        &mut self,
        source: AgentAssetSourceSpec,
    ) -> ControlFlow<AgentOutputStop, Option<AgentAssetSnapshot>> {
        self.emit_initial(source)?;
        ControlFlow::Continue(None)
    }
}

pub(crate) trait FollowUpSourceOutput: AgentDiagnosticOutput {
    fn emit_follow_up(&mut self, source: AgentFollowUpSourceSpec) -> ControlFlow<AgentOutputStop>;
}

pub(crate) trait AgentParseOutput: AgentDiagnosticOutput {
    fn emit_declaration(&mut self, value: ParsedAgentAsset) -> ControlFlow<AgentOutputStop>;
}

pub(crate) trait AgentResolveOutput: AgentDiagnosticOutput {
    fn emit_draft(&mut self, value: AgentAssetProjectedDraft) -> ControlFlow<AgentOutputStop>;
}

pub(crate) type AgentContextDiscovery = for<'a> fn(
    AgentContextDiscoveryRequest<'a>,
    &mut dyn AgentDiagnosticOutput,
) -> Vec<AgentConfigurationContext>;

#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentWorkspaceTrustSourceRequest<'a> {
    pub home: &'a Path,
    pub workspace: &'a Path,
    pub config_root: &'a Path,
}

#[derive(Clone, Copy)]
pub(crate) struct AgentWorkspaceTrustResolveRequest<'a> {
    pub workspace: &'a Path,
    /// The caller's lexical spelling is retained alongside the canonical
    /// workspace path. Adapters may use both native lookup forms without
    /// exposing either as a public model field.
    pub workspace_lexical: Option<&'a Path>,
    pub sources: &'a [AgentAssetResolveSource<'a>],
}

pub(crate) type AgentWorkspaceTrustSourceDiscovery =
    for<'a> fn(AgentWorkspaceTrustSourceRequest<'a>, &mut dyn InitialSourceOutput);
pub(crate) type AgentWorkspaceTrustResolver = for<'a> fn(
    AgentWorkspaceTrustResolveRequest<'a>,
    &mut dyn AgentDiagnosticOutput,
) -> AgentTrustState;

#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentSourceDiscoveryRequest<'a> {
    pub context: &'a AgentConfigurationContext,
    pub home: &'a Path,
    pub workspace: Option<&'a Path>,
    pub installations: &'a [AgentInstallation],
}

pub(crate) type AgentSourceDiscovery =
    for<'a> fn(AgentSourceDiscoveryRequest<'a>, &mut dyn InitialSourceOutput);

#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentDefinitionSelectionRequest<'a> {
    pub context: &'a AgentConfigurationContext,
    pub sources: &'a [AgentAssetSourceSpec],
    pub declarations: &'a [ParsedAgentAsset],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentDefinitionSuppression {
    pub declaration_id: String,
    pub reason: AgentAssetSuppressionReason,
}

/// Native selection retains every observed declaration. Only definitions
/// independently proved redundant or owned by an unselected parent cease
/// participating in resolution; they remain in the complete public evidence.
pub(crate) type AgentDefinitionSelector =
    for<'a> fn(AgentDefinitionSelectionRequest<'a>) -> Vec<AgentDefinitionSuppression>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentFollowUpSourceTarget {
    ManifestFile {
        entry_name: String,
    },
    Descendant {
        directory_entry_name: String,
        relative_path: PathBuf,
    },
    ReadonlySkillDirectoryLink {
        directory_entry_name: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct AgentFollowUpSourceSpec {
    pub parent_source_key: String,
    pub target: AgentFollowUpSourceTarget,
    pub native_source_key: String,
    pub label: String,
    pub scope: AgentAssetScope,
    pub precedence: u32,
    pub sensitive: bool,
    pub source_kind: AgentAssetSourceKind,
    pub categories: Vec<AgentAssetCategory>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentFollowUpSourceDiscoveryRequest<'a> {
    pub parent: &'a AgentAssetSourceSpec,
    pub manifest: &'a [AgentAssetDirectoryEntry],
}

pub(crate) type AgentFollowUpSourceDiscovery =
    for<'a> fn(AgentFollowUpSourceDiscoveryRequest<'a>, &mut dyn FollowUpSourceOutput);

#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentAssetParseRequest<'a> {
    pub context: &'a AgentConfigurationContext,
    pub source: &'a AgentAssetSourceSpec,
    pub snapshot: &'a AgentAssetSnapshot,
    /// Native user context, independent of a configurable Agent config root.
    /// Production inventory always supplies it; isolated decoders may omit it.
    pub native_home: Option<&'a Path>,
    pub workspace_canonical: Option<&'a Path>,
    pub workspace_lexical: Option<&'a Path>,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedAgentAsset {
    pub declaration_id: String,
    /// Adapter-owned semantic group used to prove that resolution covers every
    /// declaration. The common projector never derives this from a native ID.
    pub resolution_group_key: String,
    pub source_key: String,
    pub native_id: String,
    pub declaration_key: String,
    pub label: String,
    pub category: AgentAssetCategory,
    pub logical_origin: AgentAssetLogicalOrigin,
    pub presence: AgentAssetPresence,
    pub declared_state: crate::models::AgentAssetDeclaredState,
    pub trust_state: crate::models::AgentTrustState,
    pub role: AgentAssetDeclarationRole,
    pub participation: AgentAssetResolutionParticipation,
    pub provided_by: Option<AgentAssetNativeRef>,
    pub action_owner: Option<AgentAssetNativeRef>,
    pub explicitly_affected: Vec<AgentAssetNativeRef>,
    pub details: AgentAssetDetails,
    pub facts: BTreeMap<String, String>,
    pub native_payload: AgentAssetNativePayload,
}

pub(crate) type AgentAssetParser =
    for<'a> fn(AgentAssetParseRequest<'a>, &mut dyn AgentParseOutput);

#[derive(Clone, Copy)]
pub(crate) struct AgentAssetResolveRequest<'a> {
    pub context: &'a AgentConfigurationContext,
    pub declarations: &'a [ParsedAgentAsset],
    pub sources: &'a [AgentAssetResolveSource<'a>],
}

#[derive(Clone, Copy)]
pub(crate) struct AgentAssetResolveSource<'a> {
    pub spec: &'a AgentAssetSourceSpec,
    pub snapshot: &'a AgentAssetSnapshot,
}

/// A native assessment receives only independently admitted identities and the
/// complete parser/source indexes. Drafts and their claimed proof never cross
/// this boundary.
pub(crate) struct AgentAssetAssessmentRequest<'a> {
    pub(crate) context: &'a AgentConfigurationContext,
    pub(crate) targets: &'a [AgentAssetAssessmentTarget],
    pub(crate) declarations: &'a [ParsedAgentAsset],
    pub(crate) sources: &'a [AgentAssetSourceSpec],
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct AgentAssetAssessmentTarget {
    pub(crate) category: AgentAssetCategory,
    pub(crate) resolution_group_key: String,
    pub(crate) exact_native_id: String,
    pub(crate) subject: AgentAssetAssessmentSubject,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AgentAssetAssessmentSubject {
    Bucket,
    Definition(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAssetAssessmentFailure {
    MissingTarget,
    DuplicateTarget,
    IncompleteInput,
    InvalidNativeInput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentAssetAssessmentResult {
    Assessed {
        state: AgentAssetNativeAssessment,
        projection: Box<AgentAssetProjectionAssessment>,
    },
    Unsupported(AgentAssetAssessmentFailure),
}

/// Completed native selection, independent of the resolver's candidate draft.
/// Keeping this at the decision exit avoids inventing a structural selection
/// while an adapter is still evaluating declared state or control evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentAssetProjectionAssessment {
    pub(crate) anchor_declaration_id: String,
    pub(crate) relation: AgentAssetResolutionRelation,
    pub(crate) effective: AgentAssetEffectiveStateProofDraft,
    pub(crate) relationships: AgentAssetResolvedRelationships,
}

/// Duplicate results are sticky failures, including a third insertion. There
/// is intentionally no mutable-map or overwriting entry API.
#[derive(Debug, Default)]
pub(crate) struct AgentAssetAssessmentIndex {
    values: BTreeMap<AgentAssetAssessmentTarget, AgentAssetAssessmentResult>,
}

impl AgentAssetAssessmentIndex {
    pub(crate) fn insert(
        &mut self,
        target: AgentAssetAssessmentTarget,
        result: AgentAssetAssessmentResult,
    ) {
        use std::collections::btree_map::Entry;
        match self.values.entry(target) {
            Entry::Vacant(entry) => {
                entry.insert(result);
            }
            Entry::Occupied(mut entry) => {
                entry.insert(AgentAssetAssessmentResult::Unsupported(
                    AgentAssetAssessmentFailure::DuplicateTarget,
                ));
            }
        }
    }

    pub(crate) fn get(
        &self,
        target: &AgentAssetAssessmentTarget,
    ) -> Option<&AgentAssetAssessmentResult> {
        self.values.get(target)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentAssetNativeAssessment {
    pub(crate) declared_state: crate::models::AgentAssetDeclaredState,
    pub(crate) declared: AgentAssetDeclaredStateProofDraft,
    pub(crate) declared_members: Vec<AgentAssetEvidenceMember>,
    pub(crate) intrinsic: AgentAssetIntrinsicBasis,
    pub(crate) control: Option<AgentAssetControlAssessment>,
}

/// Native details after declared-state, approval and trust selection, before
/// parent gates, terminal control or shadowing. MCP availability is intrinsic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentAssetIntrinsicBasis {
    pub(crate) details: crate::models::AgentAssetDetails,
    pub(crate) trust_state: crate::models::AgentTrustState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentAssetEvidenceMember {
    pub(crate) declaration_id: String,
    pub(crate) expected_role: AgentAssetDeclarationRole,
    pub(crate) kind: AgentAssetEvidenceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAssetEvidenceKind {
    Definition,
    Overlay {
        scope: AgentAssetStateOverlayScopeDraft,
    },
    InvalidStateControl {
        scope: AgentAssetStateOverlayScopeDraft,
    },
    Policy,
    /// Invalid effective control can be a state or policy declaration. Its
    /// target applicability is native-assessed, including global controls.
    InvalidControl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentAssetControlAssessment {
    pub(crate) cause: AgentAssetTerminalCauseDraft,
    pub(crate) members: Vec<AgentAssetEvidenceMember>,
    pub(crate) authorities: BTreeSet<AgentAssetControlAuthority>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AgentAssetControlAuthority {
    Declaration(String),
    SourceAggregate(String),
}

pub(crate) type AgentAssetStateAssessor =
    for<'a> fn(AgentAssetAssessmentRequest<'a>) -> AgentAssetAssessmentIndex;

#[derive(Debug, Clone)]
pub(crate) struct AgentAssetProjectedDraft {
    pub projection_key: String,
    /// Must match the adapter-owned group on every contributor.
    pub resolution_group_key: String,
    pub native_kind: AgentAssetCategory,
    pub native_id: String,
    pub label: String,
    pub declared_state: crate::models::AgentAssetDeclaredState,
    pub effective_state: AgentAssetState,
    pub trust_state: crate::models::AgentTrustState,
    pub inspection_source_id: String,
    pub represented_declaration_ids: Vec<String>,
    pub contributor_ids: Vec<String>,
    pub resolution: AgentAssetResolutionDraft,
    pub details: AgentAssetDetails,
    pub provided_by: Option<AgentAssetNativeRef>,
    pub action_owner: Option<AgentAssetNativeRef>,
    pub explicitly_affected: Vec<AgentAssetNativeRef>,
    /// Closed private proof of both state derivation axes.
    pub(crate) state_proof: AgentAssetStateProofDraft,
}

/// Fully resolved input for the common draft finalizer.  Adapters provide all
/// state-coupled values together; the finalizer only normalizes identity lists
/// and performs cheap local shape checks.
pub(crate) struct AgentAssetResolvedDraftInput<'a> {
    pub(crate) anchor: &'a ParsedAgentAsset,
    pub(crate) projection_key: String,
    pub(crate) represented: &'a [&'a ParsedAgentAsset],
    pub(crate) contributors: &'a [&'a ParsedAgentAsset],
    pub(crate) declared_state: crate::models::AgentAssetDeclaredState,
    pub(crate) effective_state: AgentAssetState,
    pub(crate) trust_state: crate::models::AgentTrustState,
    pub(crate) resolution: AgentAssetResolutionDraft,
    pub(crate) details: AgentAssetDetails,
    pub(crate) relationships: AgentAssetResolvedRelationships,
    pub(crate) state_proof: AgentAssetStateProofDraft,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AgentAssetResolvedRelationships {
    pub(crate) provided_by: Option<AgentAssetNativeRef>,
    pub(crate) action_owner: Option<AgentAssetNativeRef>,
    pub(crate) explicitly_affected: Vec<AgentAssetNativeRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentAssetStateProofDraft {
    pub(crate) declared: AgentAssetDeclaredStateProofDraft,
    pub(crate) effective: AgentAssetEffectiveStateProofDraft,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentAssetDeclaredStateProofDraft {
    Definition {
        declaration_ids: Vec<String>,
        selected_id: String,
    },
    NativeDefault {
        definition_id: String,
        outcome: crate::models::AgentAssetDeclaredState,
    },
    Overlay {
        declaration_ids: Vec<String>,
        scope: AgentAssetStateOverlayScopeDraft,
        outcome: crate::models::AgentAssetDeclaredState,
    },
    Policy {
        declaration_ids: Vec<String>,
        outcome: crate::models::AgentAssetDeclaredState,
    },
    Unknown {
        evidence: Vec<AgentAssetStateEvidenceRefDraft>,
        cause: AgentAssetDeclaredUnknownCauseDraft,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAssetStateOverlayScopeDraft {
    ExactNativeId,
    ResolutionGroup,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AgentAssetStateEvidenceRefDraft {
    Declaration { declaration_id: String },
    Source { source_key: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAssetDeclaredUnknownCauseDraft {
    StructuralConflict,
    OverlayConflict,
    InvalidTypedControl,
    InvalidNativeMerge,
    IntrinsicUnknown,
    ContextUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAssetTerminalCauseDraft {
    TypedPolicy,
    InvalidControl,
    DeclaredUnknown,
    StructuralUnknown,
    ParentUnknown,
    TrustSuppressed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentAssetEffectiveStateProofDraft {
    Intrinsic,
    ParentGate {
        parent: AgentAssetNativeRef,
        input: Box<Self>,
    },
    Terminal {
        terminal: crate::models::AgentAssetResolutionTerminal,
        cause: AgentAssetTerminalCauseDraft,
        evidence: Vec<AgentAssetStateEvidenceRefDraft>,
        input: Box<Self>,
    },
    Shadowed {
        winner: AgentAssetNativeRef,
        input: Box<Self>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct AgentAssetResolutionDraft {
    pub relation: AgentAssetResolutionRelation,
    pub qualified_collision: bool,
    pub terminal: Option<crate::models::AgentAssetResolutionTerminal>,
    pub winner: Option<AgentAssetNativeRef>,
    pub control_source: Option<AgentAssetPolicyReferenceDraft>,
}

#[derive(Debug, Clone)]
pub(crate) enum AgentAssetPolicyReferenceDraft {
    Declaration { declaration_id: String },
    Source { source_key: String },
}

pub(crate) type AgentAssetResolver =
    for<'a> fn(AgentAssetResolveRequest<'a>, &mut dyn AgentResolveOutput);

pub(crate) type AgentReadonlyExternalRoots = fn(&[AgentInstallation]) -> Vec<PathBuf>;

#[derive(Clone, Copy)]
pub(crate) struct EnvironmentAdapter {
    discover_contexts: AgentContextDiscovery,
    discover_sources: AgentSourceDiscovery,
    discover_follow_up_sources: Option<AgentFollowUpSourceDiscovery>,
    asset_inventory: bool,
    package_name: &'static str,
    parse: AgentAssetParser,
    resolve: AgentAssetResolver,
    state_assessor: AgentAssetStateAssessor,
    workspace_trust_sources: Option<AgentWorkspaceTrustSourceDiscovery>,
    workspace_trust_resolver: Option<AgentWorkspaceTrustResolver>,
    source_preview:
        Option<fn(&AgentAssetSourceSpec) -> super::environment::preview::AgentSourcePreviewPolicy>,
    mechanism_catalog: Option<super::environment::mutation::AgentAssetMechanismCatalog>,
    mutation_preparer: Option<super::environment::mutation::AgentAssetMutationPreparer>,
    native_unavailable: Option<super::environment::mutation::AgentAssetNativeUnavailable>,
    macos_vendor_signature: Option<(&'static str, &'static str)>,
    readonly_external_roots: Option<AgentReadonlyExternalRoots>,
    definition_selector: Option<AgentDefinitionSelector>,
    catalog_adapter: Option<&'static super::catalog::native::NativeCatalogAdapter>,
    hook_adapter: Option<&'static super::catalog::native::hooks::NativeHookAdapter>,
}

impl EnvironmentAdapter {
    pub(crate) const fn with_pipeline(
        discover_contexts: AgentContextDiscovery,
        discover_sources: AgentSourceDiscovery,
        discover_follow_up_sources: Option<AgentFollowUpSourceDiscovery>,
        package_name: &'static str,
        parse: AgentAssetParser,
        resolve: AgentAssetResolver,
        state_assessor: AgentAssetStateAssessor,
    ) -> Self {
        Self {
            discover_contexts,
            discover_sources,
            discover_follow_up_sources,
            asset_inventory: true,
            package_name,
            parse,
            resolve,
            state_assessor,
            workspace_trust_sources: None,
            workspace_trust_resolver: None,
            source_preview: None,
            mechanism_catalog: None,
            mutation_preparer: None,
            native_unavailable: None,
            macos_vendor_signature: None,
            readonly_external_roots: None,
            definition_selector: None,
            catalog_adapter: None,
            hook_adapter: None,
        }
    }

    pub(crate) const fn asset_inventory(&self) -> bool {
        self.asset_inventory
    }

    pub(crate) const fn with_catalog_adapter(
        mut self,
        adapter: &'static super::catalog::native::NativeCatalogAdapter,
    ) -> Self {
        self.catalog_adapter = Some(adapter);
        self
    }

    pub(crate) const fn catalog_adapter(
        &self,
    ) -> Option<&'static super::catalog::native::NativeCatalogAdapter> {
        self.catalog_adapter
    }

    pub(crate) const fn with_hook_adapter(
        mut self,
        adapter: &'static super::catalog::native::hooks::NativeHookAdapter,
    ) -> Self {
        self.hook_adapter = Some(adapter);
        self
    }

    pub(crate) const fn hook_adapter(
        &self,
    ) -> Option<&'static super::catalog::native::hooks::NativeHookAdapter> {
        self.hook_adapter
    }

    #[cfg(test)]
    pub(crate) fn with_test_contexts(mut self, discover_contexts: AgentContextDiscovery) -> Self {
        self.discover_contexts = discover_contexts;
        self
    }

    pub(crate) const fn state_assessor(&self) -> AgentAssetStateAssessor {
        self.state_assessor
    }

    pub(crate) const fn with_definition_selector(
        mut self,
        selector: AgentDefinitionSelector,
    ) -> Self {
        self.definition_selector = Some(selector);
        self
    }

    pub(crate) fn definition_suppressions(
        &self,
        request: AgentDefinitionSelectionRequest<'_>,
    ) -> Vec<AgentDefinitionSuppression> {
        self.definition_selector
            .map_or_else(Vec::new, |selector| selector(request))
    }

    pub(crate) const fn with_readonly_external_roots(
        mut self,
        roots: AgentReadonlyExternalRoots,
    ) -> Self {
        self.readonly_external_roots = Some(roots);
        self
    }

    pub(crate) fn readonly_external_roots(
        &self,
        installations: &[AgentInstallation],
    ) -> Vec<PathBuf> {
        self.readonly_external_roots
            .map_or_else(Vec::new, |roots| roots(installations))
    }

    pub(crate) const fn with_source_preview(
        mut self,
        preview: fn(&AgentAssetSourceSpec) -> super::environment::preview::AgentSourcePreviewPolicy,
    ) -> Self {
        self.source_preview = Some(preview);
        self
    }

    pub(crate) const fn with_macos_vendor_signature(
        mut self,
        team_id: &'static str,
        identifier: &'static str,
    ) -> Self {
        self.macos_vendor_signature = Some((team_id, identifier));
        self
    }

    pub(crate) const fn macos_vendor_signature(&self) -> Option<(&'static str, &'static str)> {
        self.macos_vendor_signature
    }

    pub(crate) fn source_preview(
        &self,
        source: &AgentAssetSourceSpec,
    ) -> super::environment::preview::AgentSourcePreviewPolicy {
        self.source_preview.map_or_else(
            super::environment::preview::AgentSourcePreviewPolicy::metadata_only,
            |preview| preview(source),
        )
    }

    pub(crate) const fn with_asset_mutation(
        mut self,
        catalog: super::environment::mutation::AgentAssetMechanismCatalog,
        prepare: super::environment::mutation::AgentAssetMutationPreparer,
        unavailable: super::environment::mutation::AgentAssetNativeUnavailable,
    ) -> Self {
        self.mechanism_catalog = Some(catalog);
        self.mutation_preparer = Some(prepare);
        self.native_unavailable = Some(unavailable);
        self
    }

    pub(crate) fn mechanism_records(
        &self,
        kind: AgentCliKind,
    ) -> Vec<crate::models::AgentAssetMechanismRecord> {
        self.mechanism_catalog
            .map_or_else(Vec::new, |catalog| catalog(kind))
    }

    pub(crate) fn prepare_mutation(
        &self,
        request: super::environment::mutation::MutationPreparation<'_>,
    ) -> Result<
        super::environment::mutation::PreparedMutation,
        crate::models::AgentAssetMutationError,
    > {
        self.mutation_preparer.ok_or_else(|| {
            crate::models::AgentAssetMutationError::unavailable(
                self.native_unavailable_reason(request.asset.category, request.action),
            )
        })?(request)
    }

    pub(crate) fn native_unavailable_reason(
        &self,
        category: AgentAssetCategory,
        action: crate::models::AgentAssetActionKind,
    ) -> crate::models::AgentAssetActionUnavailableReason {
        self.native_unavailable.map_or(
            crate::models::AgentAssetActionUnavailableReason::NoOfficialMechanism,
            |reason| reason(category, action),
        )
    }

    pub(crate) const fn with_workspace_trust_authority(
        mut self,
        discover: AgentWorkspaceTrustSourceDiscovery,
        resolve: AgentWorkspaceTrustResolver,
    ) -> Self {
        self.workspace_trust_sources = Some(discover);
        self.workspace_trust_resolver = Some(resolve);
        self
    }

    pub(crate) const fn package_name(&self) -> &'static str {
        self.package_name
    }

    pub(crate) fn parse(
        &self,
        request: AgentAssetParseRequest<'_>,
        output: &mut dyn AgentParseOutput,
    ) {
        (self.parse)(request, output)
    }

    pub(crate) fn discover_contexts(
        &self,
        request: AgentContextDiscoveryRequest<'_>,
        output: &mut dyn AgentDiagnosticOutput,
    ) -> Vec<AgentConfigurationContext> {
        (self.discover_contexts)(request, output)
    }

    pub(crate) fn discover_sources(
        &self,
        request: AgentSourceDiscoveryRequest<'_>,
        output: &mut dyn InitialSourceOutput,
    ) {
        (self.discover_sources)(request, output)
    }

    pub(crate) fn discover_follow_up_sources(
        &self,
        request: AgentFollowUpSourceDiscoveryRequest<'_>,
        output: &mut dyn FollowUpSourceOutput,
    ) {
        if let Some(discover) = self.discover_follow_up_sources {
            discover(request, output)
        }
    }

    pub(crate) const fn has_follow_up_sources(&self) -> bool {
        self.discover_follow_up_sources.is_some()
    }

    pub(crate) fn resolve(
        &self,
        request: AgentAssetResolveRequest<'_>,
        output: &mut dyn AgentResolveOutput,
    ) {
        (self.resolve)(request, output)
    }

    pub(crate) fn has_workspace_trust_authority(&self) -> bool {
        self.workspace_trust_sources.is_some() && self.workspace_trust_resolver.is_some()
    }

    pub(crate) fn discover_workspace_trust_sources(
        &self,
        request: AgentWorkspaceTrustSourceRequest<'_>,
        output: &mut dyn InitialSourceOutput,
    ) {
        if let Some(discover) = self.workspace_trust_sources {
            discover(request, output);
        }
    }

    pub(crate) fn resolve_workspace_trust(
        &self,
        request: AgentWorkspaceTrustResolveRequest<'_>,
        output: &mut dyn AgentDiagnosticOutput,
    ) -> AgentTrustState {
        self.workspace_trust_resolver
            .map(|resolve| resolve(request, output))
            .unwrap_or(AgentTrustState::Unknown)
    }
}
