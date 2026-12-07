use super::super::super::{contracts::*, definitions};
use super::super::{
    diagnostics::DiagnosticOwner,
    identity::{context_stable_id, lexical_absolute},
    run::{AgentInventoryRun, AgentInventoryStage, SystemMonotonicClock},
    snapshot::{
        now_string, path_has_symlink_component, snapshot_revision_of, RealSnapshotPort,
        SnapshotPort,
    },
};
#[cfg(test)]
use super::authority::source_specs_compatible;
use super::{
    authority::{normalize_contexts, resolve_workspace_trust_authority},
    production_limits, AuthorityCacheKey, AuthoritySnapshot, InstallationDiscoveryPort,
    InstallationDiscoveryRequest, RealInstallationDiscoveryPort,
};
use crate::models::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) fn merge_source_metadata(
    target: &mut AgentAssetSource,
    source: &AgentAssetSourceSpec,
    run: &mut AgentInventoryRun,
) {
    if Path::new(&target.allowed_root) != source.allowed_root
        || Path::new(&target.path) != source.path
        || target.source_kind != source.source_kind
    {
        run.emit(
            DiagnosticOwner::Source(target.id.clone()),
            AgentAssetDiagnostic::SourceOutsideAllowedRoot {
                source_id: target.id.clone(),
            },
        );
    }
    // Multiple native declarations may observe the same physical file through
    // different entry points. Keep exact origins on Definition provenance and
    // avoid selecting this source-level summary by insertion order.
    if target.origin != source.origin {
        target.origin = crate::models::AgentAssetInstallationOrigin::Unknown;
    }
    target.writable |= source.writable;
    target.sensitive |= source.sensitive;
    target.precedence = target.precedence.max(source.precedence);
    target.categories.extend(source.categories.iter().copied());
    target.categories.sort();
    target.categories.dedup();
}

pub(in super::super) fn materialize_source_diagnostics(
    source_id: &str,
    sources: &mut BTreeMap<String, AgentAssetSource>,
    run: &mut AgentInventoryRun,
) {
    if let Some(source) = sources.get_mut(source_id) {
        source.diagnostics =
            run.take_diagnostics_for(DiagnosticOwner::Source(source_id.to_owned()));
    }
}

pub(super) fn trusted_roots<'a>(
    home: &'a Path,
    context: &'a AgentConfigurationContext,
    workspace: Option<&'a Path>,
    source: Option<&'a AgentAssetSourceSpec>,
    readonly_external_roots: &'a [PathBuf],
) -> Vec<&'a Path> {
    let mut roots = vec![home, Path::new(&context.config_root)];
    if let Some(workspace) = workspace {
        roots.push(workspace);
    }
    if let Some(source) = source {
        let path = lexical_absolute(&source.path);
        let allowed_root = lexical_absolute(&source.allowed_root);
        let exact_system_file = matches!(
            source.scope,
            AgentAssetScope::System | AgentAssetScope::Managed
        ) && !source.writable
            && source.source_kind == AgentAssetSourceKind::File
            && path.as_deref().and_then(Path::parent) == allowed_root.as_deref()
            && allowed_root
                .as_deref()
                .is_some_and(|root| root != Path::new("/"));
        if exact_system_file {
            roots.push(&source.allowed_root);
        }
        if matches!(
            source.scope,
            AgentAssetScope::System | AgentAssetScope::Managed
        ) && !source.writable
        {
            for registered_root in readonly_external_roots {
                let Some(registered) = lexical_absolute(registered_root) else {
                    continue;
                };
                if registered != Path::new("/")
                    && allowed_root
                        .as_ref()
                        .is_some_and(|allowed| allowed.starts_with(&registered))
                    && path
                        .as_ref()
                        .is_some_and(|path| path.starts_with(&registered))
                {
                    roots.push(registered_root);
                }
            }
        }
    }
    roots
}

pub(super) fn collect_capabilities(
    sources: &[AgentAssetSourceSpec],
    target: &mut BTreeMap<AgentAssetCategory, BTreeSet<AgentAssetScope>>,
) {
    for source in sources {
        for category in &source.categories {
            for origin in &source.allowed_logical_origins {
                target.entry(*category).or_default().insert(origin.scope);
            }
        }
    }
}

pub(super) fn validate_resolver_inputs(
    context: &AgentConfigurationContext,
    sources: &[AgentAssetSourceSpec],
    declarations: &[ParsedAgentAsset],
    run: &mut AgentInventoryRun,
) {
    if context.id.trim().is_empty() {
        run.emit(
            DiagnosticOwner::Inventory,
            AgentAssetDiagnostic::InvalidProjection {
                projection_key: "context:missing-id".to_owned(),
            },
        );
    }
    for declaration in declarations {
        let valid_source = sources.iter().any(|source| {
            source.native_source_key == declaration.source_key
                && source.allows(declaration.logical_origin)
                && source.categories.contains(&declaration.category)
        });
        if !valid_source
            || declaration.resolution_group_key.trim().is_empty()
            || declaration
                .resolution_group_key
                .chars()
                .any(char::is_control)
        {
            run.emit(
                DiagnosticOwner::Declaration(declaration.declaration_id.clone()),
                AgentAssetDiagnostic::InvalidProjection {
                    projection_key: declaration.declaration_id.clone(),
                },
            );
        }
        if !run.diagnostics().has_regular_capacity() {
            break;
        }
    }
}

pub(super) fn materialize_declaration_diagnostics(
    declarations: &mut [crate::models::AgentAssetDeclaration],
    run: &mut AgentInventoryRun,
) {
    for declaration in declarations {
        declaration.diagnostics =
            run.take_diagnostics_for(DiagnosticOwner::Declaration(declaration.id.clone()));
    }
}

pub(super) fn suppress_selected_definitions(
    suppressions: &[crate::services::agent_cli::contracts::AgentDefinitionSuppression],
    parsed: &mut [ParsedAgentAsset],
    public: &mut [crate::models::AgentAssetDeclaration],
    run: &mut AgentInventoryRun,
) {
    use crate::models::{
        AgentAssetDeclarationRole, AgentAssetResolutionParticipation, AgentAssetSuppressionReason,
    };
    let mut selected = BTreeMap::<&str, Vec<AgentAssetSuppressionReason>>::new();
    for suppression in suppressions {
        selected
            .entry(&suppression.declaration_id)
            .or_default()
            .push(suppression.reason);
    }
    for (id, reasons) in selected {
        let mut matches = parsed
            .iter_mut()
            .filter(|declaration| declaration.declaration_id == id);
        let Some(declaration) = matches.next() else {
            continue;
        };
        if reasons.len() != 1
            || !matches!(
                reasons[0],
                AgentAssetSuppressionReason::DuplicatePhysicalSource
                    | AgentAssetSuppressionReason::ParentNotSelected
            )
            || matches.next().is_some()
            || declaration.role != AgentAssetDeclarationRole::Definition
            || declaration.participation != AgentAssetResolutionParticipation::Participates
        {
            run.emit(
                DiagnosticOwner::Declaration(id.to_owned()),
                AgentAssetDiagnostic::InvalidProjection {
                    projection_key: "definition-selection".to_owned(),
                },
            );
            continue;
        }
        declaration.participation =
            AgentAssetResolutionParticipation::Suppressed { reason: reasons[0] };
        for item in public.iter_mut().filter(|item| item.id == id) {
            item.participation = declaration.participation;
        }
    }
}

pub(super) fn materialize_capabilities(
    values: BTreeMap<AgentAssetCategory, BTreeSet<AgentAssetScope>>,
) -> Vec<AgentAssetCapability> {
    values
        .into_iter()
        .map(|(category, scopes)| AgentAssetCapability {
            category,
            discovery: scopes.into_iter().collect(),
            mutation: AgentAssetMutation::ReadOnly,
            requires_restart: false,
            requires_trust: false,
        })
        .collect()
}

pub(super) fn to_public_declarations(
    context: &AgentConfigurationContext,
    source_id: &str,
    snapshot: &AgentAssetSnapshot,
    parsed: &[ParsedAgentAsset],
) -> Vec<crate::models::AgentAssetDeclaration> {
    let revision = snapshot_revision_of(snapshot);
    parsed
        .iter()
        .map(|value| crate::models::AgentAssetDeclaration {
            id: value.declaration_id.clone(),
            context_id: context.id.clone(),
            source_id: source_id.to_string(),
            scope: value.logical_origin.scope,
            native_kind: value.category,
            native_id: value.native_id.clone(),
            declaration_key: value.declaration_key.clone(),
            label: value.label.clone(),
            precedence: value.logical_origin.precedence,
            presence: value.presence,
            declared_state: value.declared_state,
            trust_state: value.trust_state,
            role: value.role,
            participation: value.participation,
            evidence: AgentAssetEvidence {
                revision: revision.clone(),
                parser_version: context.parser_version,
                observed_at: now_string(),
                facts: value.facts.clone(),
            },
            diagnostics: Vec::new(),
            provided_by: value.provided_by.clone(),
            action_owner: value.action_owner.clone(),
            explicitly_affected: value.explicitly_affected.clone(),
        })
        .collect()
}

pub(crate) fn normalize_optional_workspace(
    workspace: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    workspace.map(normalize_workspace).transpose()
}

fn normalize_workspace(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("工作区路径必须是绝对路径".to_string());
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| format!("工作区不存在: {error}"))?;
    if metadata.file_type().is_symlink() || path_has_symlink_component(path) {
        return Err("出于安全原因不支持符号链接工作区".to_string());
    }
    if !metadata.is_dir() {
        return Err("工作区路径不是目录".to_string());
    }
    fs::canonicalize(path).map_err(|error| format!("无法解析工作区路径: {error}"))
}

pub(crate) fn native_environment() -> AgentEnvironmentDescriptor {
    let platform = native_host_platform();
    let label = match platform {
        AgentHostPlatform::Macos => "macOS",
        AgentHostPlatform::Linux => "Linux",
        AgentHostPlatform::Windows => "Windows",
    };
    AgentEnvironmentDescriptor {
        id: format!("native:{}", env::consts::OS),
        kind: AgentEnvironmentKind::Native,
        host_platform: platform,
        host_architecture: AgentHostArchitecture::current(),
        guest_platform: None,
        display_name: format!("本机 ({label})"),
        capabilities: vec![
            AgentEnvironmentCapability::ReadOnlyInventory,
            AgentEnvironmentCapability::BoundedPreview,
        ],
    }
}

fn native_host_platform() -> AgentHostPlatform {
    #[cfg(target_os = "macos")]
    {
        AgentHostPlatform::Macos
    }
    #[cfg(target_os = "linux")]
    {
        AgentHostPlatform::Linux
    }
    #[cfg(target_os = "windows")]
    {
        AgentHostPlatform::Windows
    }
}

/// Native configuration and authentication reuse the inventory's context/trust
/// identity without scanning every resource package or requiring a CLI.
pub(crate) struct ConfigurationContexts {
    pub(crate) environment: AgentEnvironmentDescriptor,
    pub(crate) contexts: Vec<AgentConfigurationContext>,
    pub(crate) installations: Vec<AgentInstallation>,
}

/// Installation and configuration-root identities only; never enumerates assets.
pub(crate) fn installation_contexts(
    home: &Path,
    settings: &AppSettings,
) -> Result<ConfigurationContexts, String> {
    let environment = native_environment();
    let mut run = AgentInventoryRun::with_clock(
        AgentAssetLimits {
            refresh_budget_ms: 10_000,
            ..production_limits()
        },
        Arc::new(SystemMonotonicClock),
    );
    let snapshots = RealSnapshotPort::default();
    let mut all = ConfigurationContexts {
        environment: environment.clone(),
        installations: Vec::new(),
        contexts: Vec::new(),
    };
    for definition in definitions() {
        let installations = RealInstallationDiscoveryPort.discover(
            InstallationDiscoveryRequest {
                preferred_path: settings.agent_cli_path(definition.kind),
                definition,
                include_shell: false,
            },
            &mut run,
        );
        let (contexts, _) = discover_normalized_contexts(
            definition,
            &environment,
            home,
            (None, None),
            &installations,
            &snapshots,
            &mut run,
        );
        all.installations.extend(installations);
        all.contexts.extend(contexts);
    }
    if !run.checkpoint(AgentInventoryStage::ContextDiscovery) {
        return Err("安装检测超时，请重新检测".to_owned());
    }
    Ok(all)
}

pub(crate) fn configuration_contexts(
    home: &Path,
    workspace: Option<&Path>,
    workspace_lexical: Option<&Path>,
    kind: AgentCliKind,
    settings: Option<&crate::models::AppSettings>,
) -> ConfigurationContexts {
    configuration_contexts_with_snapshots(
        home,
        workspace,
        workspace_lexical,
        kind,
        settings,
        &RealSnapshotPort::default(),
    )
}

fn configuration_contexts_with_snapshots(
    home: &Path,
    workspace: Option<&Path>,
    workspace_lexical: Option<&Path>,
    kind: AgentCliKind,
    settings: Option<&crate::models::AppSettings>,
    snapshots: &dyn SnapshotPort,
) -> ConfigurationContexts {
    let registered = super::super::super::definition(kind);
    let environment = native_environment();
    let mut run = AgentInventoryRun::with_clock(
        AgentAssetLimits {
            refresh_budget_ms: 10_000,
            ..production_limits()
        },
        Arc::new(SystemMonotonicClock),
    );
    let installations = settings
        .map(|settings| {
            RealInstallationDiscoveryPort.discover(
                InstallationDiscoveryRequest {
                    preferred_path: settings.agent_cli_path(kind),
                    definition: registered,
                    include_shell: false,
                },
                &mut run,
            )
        })
        .unwrap_or_default();
    let (contexts, _) = discover_normalized_contexts(
        registered,
        &environment,
        home,
        (workspace, workspace_lexical),
        &installations,
        snapshots,
        &mut run,
    );
    ConfigurationContexts {
        environment,
        contexts,
        installations,
    }
}

pub(super) fn discover_normalized_contexts(
    registered: &super::super::super::AgentCliDefinition,
    environment: &AgentEnvironmentDescriptor,
    home: &Path,
    workspaces: (Option<&Path>, Option<&Path>),
    installations: &[AgentInstallation],
    snapshots: &dyn SnapshotPort,
    run: &mut AgentInventoryRun,
) -> (
    Vec<AgentConfigurationContext>,
    BTreeMap<AuthorityCacheKey, AuthoritySnapshot>,
) {
    let (workspace, workspace_lexical) = workspaces;
    let installation_ids = installations
        .iter()
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    let mut context_values = registered.environment().discover_contexts(
        AgentContextDiscoveryRequest {
            environment_id: &environment.id,
            agent_kind: registered.kind,
            home,
            workspace,
            installations,
            workspace_trust: AgentTrustState::Unknown,
        },
        run,
    );
    let mut authority_snapshots = BTreeMap::<AuthorityCacheKey, AuthoritySnapshot>::new();
    if registered.environment().has_workspace_trust_authority() {
        if let Some(workspace) = workspace {
            let mut authority_contexts = context_values.clone();
            for provisional in &mut authority_contexts {
                // Trust is part of the public context identity, so the
                // authority read starts from a unique provisional ID and
                // is rebound after the authoritative trust result arrives.
                if provisional.id.trim().is_empty() {
                    provisional.id = context_stable_id(environment, registered.kind, provisional);
                }
                let (trust, snapshots) = resolve_workspace_trust_authority(
                    registered,
                    provisional,
                    home,
                    workspace,
                    workspace_lexical,
                    snapshots,
                    run,
                );
                provisional.trust_context = trust;
                authority_snapshots.extend(snapshots);
            }
            for context in &mut context_values {
                context.trust_context = authority_contexts
                    .iter()
                    .find(|candidate| {
                        candidate.config_root == context.config_root
                            && candidate.workspace_id == context.workspace_id
                            && candidate.profile == context.profile
                    })
                    .map(|candidate| candidate.trust_context)
                    .unwrap_or(AgentTrustState::Unknown);
            }
        }
    }
    let contexts = normalize_contexts(
        context_values,
        environment,
        registered.kind,
        &installation_ids,
        run,
    );
    (contexts, authority_snapshots)
}

pub(crate) fn configuration_source_allowed(
    home: &Path,
    context: &AgentConfigurationContext,
    workspace: Option<&Path>,
    source: &AgentAssetSourceSpec,
    installations: &[AgentInstallation],
) -> bool {
    if source.source_kind != AgentAssetSourceKind::File
        || !matches!(source.path_policy, AgentAssetSourcePathPolicy::NoFollow)
    {
        return false;
    }
    let external = super::super::super::definition(context.agent_kind)
        .environment()
        .readonly_external_roots(installations);
    let roots = trusted_roots(home, context, workspace, Some(source), &external);
    let Some(root) = lexical_absolute(&source.allowed_root) else {
        return false;
    };
    let Some(path) = lexical_absolute(&source.path) else {
        return false;
    };
    path.starts_with(&root) && roots.iter().any(|trusted| root.starts_with(trusted))
}

/// Test fixture port changes only external system locations; native discovery,
/// trust parsing, source IDs and real guarded reads remain in the shared path.
#[cfg(test)]
mod tests {
    use super::*;

    fn source_spec() -> AgentAssetSourceSpec {
        AgentAssetSourceSpec {
            hook_definition_source: true,
            verified_physical_path: None,
            provider: crate::models::AgentAssetProviderOrigin::Unknown,
            origin: crate::models::AgentAssetInstallationOrigin::Unknown,
            path_policy: Default::default(),
            native_source_key: "authority".to_owned(),
            label: "authority".to_owned(),
            scope: AgentAssetScope::User,
            path: PathBuf::from("/tmp/authority.json"),
            allowed_root: PathBuf::from("/tmp"),
            precedence: 10,
            writable: true,
            sensitive: true,
            source_kind: AgentAssetSourceKind::File,
            categories: vec![AgentAssetCategory::Mcp],
            allowed_logical_origins: vec![AgentAssetLogicalOrigin {
                scope: AgentAssetScope::User,
                precedence: 10,
            }],
        }
    }

    #[test]
    fn authority_source_compatibility_includes_physical_owner_fields() {
        let source = source_spec();
        assert!(source_specs_compatible(&source, &source));

        let mut changed = source.clone();
        changed.scope = AgentAssetScope::Local;
        assert!(!source_specs_compatible(&source, &changed));

        let mut changed = source.clone();
        changed.precedence = 30;
        assert!(!source_specs_compatible(&source, &changed));

        let mut changed = source.clone();
        changed.allowed_logical_origins[0].precedence = 30;
        assert!(!source_specs_compatible(&source, &changed));
    }

    #[test]
    fn registered_external_directory_is_bounded_read_only_and_no_follow() {
        use super::super::super::verified_path::inspect_verified_path;
        let root = env::temp_dir().join(format!(
            "bh-external-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let skills = root.join("system/skills");
        fs::create_dir_all(skills.join("child")).unwrap();
        fs::write(skills.join("child/SKILL.md"), "fixture").unwrap();
        let root = root.canonicalize().unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let skills = root.join("system/skills");
        let home = root.join("home");
        let context = AgentConfigurationContext {
            id: "external-roots".to_owned(),
            environment_id: "native:test".to_owned(),
            agent_kind: AgentCliKind::Codex,
            config_root: home.join("config").to_string_lossy().into_owned(),
            profile: "default".to_owned(),
            workspace_id: None,
            trust_context: AgentTrustState::Unknown,
            parser_version: 1,
            schema_facts: BTreeMap::new(),
            compatible_installation_ids: Vec::new(),
        };
        let registered = vec![skills.clone()];
        let mut source = source_spec();
        source.scope = AgentAssetScope::Managed;
        source.writable = false;
        source.path = skills.clone();
        source.allowed_root = skills.clone();
        source.source_kind = AgentAssetSourceKind::Directory;
        let check = |source: &AgentAssetSourceSpec, registered: &[PathBuf]| {
            let roots = trusted_roots(&home, &context, None, Some(source), registered);
            inspect_verified_path(
                &roots,
                &source.allowed_root,
                &source.path,
                source.source_kind,
            )
            .is_ok()
        };
        assert!(!check(&source, &[]));
        assert!(check(&source, &registered));
        let mut child = source.clone();
        child.path = skills.join("child/SKILL.md");
        child.source_kind = AgentAssetSourceKind::File;
        assert!(check(&child, &registered));
        let mut wider = child.clone();
        wider.allowed_root = root.join("system");
        assert!(!check(&wider, &registered));
        let mut writable = source.clone();
        writable.writable = true;
        assert!(!check(&writable, &registered));
        let mut user = source.clone();
        user.scope = AgentAssetScope::User;
        assert!(!check(&user, &registered));
        let mut sibling = source.clone();
        sibling.path = root.join("system/sibling");
        sibling.allowed_root = sibling.path.clone();
        fs::create_dir_all(&sibling.path).unwrap();
        assert!(!check(&sibling, &registered));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(skills.join("child"), skills.join("linked")).unwrap();
            child.path = skills.join("linked/SKILL.md");
            assert!(!check(&child, &registered));
        }
    }
}
