use super::super::super::contracts::*;
use super::super::{
    diagnostics::{rebind_source_id, DiagnosticOwner},
    identity::{context_stable_id, lexical_absolute, source_stable_id},
    output::{source_queue_key, BoundedSourceOutput, ContextSourceState},
    run::{AgentInventoryRun, AgentInventoryStage},
    snapshot::{SnapshotPort, SnapshotRequest},
};
use super::{trusted_roots, AuthorityCacheKey, AuthoritySnapshot};
use crate::models::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) fn resolve_workspace_trust_authority(
    registered: &super::super::super::AgentCliDefinition,
    provisional: &AgentConfigurationContext,
    home: &Path,
    workspace: &Path,
    workspace_lexical: Option<&Path>,
    snapshots: &dyn SnapshotPort,
    run: &mut AgentInventoryRun,
) -> (
    AgentTrustState,
    BTreeMap<AuthorityCacheKey, AuthoritySnapshot>,
) {
    let mut state = ContextSourceState::new(run.limits().sources_per_context);
    let readonly_external_roots = registered.environment().readonly_external_roots(&[]);
    {
        let mut output = BoundedSourceOutput::initial(&mut state, run, &provisional.id);
        registered.environment().discover_workspace_trust_sources(
            AgentWorkspaceTrustSourceRequest {
                home,
                workspace,
                config_root: Path::new(&provisional.config_root),
            },
            &mut output,
        );
    }
    let specs = state.eligible_sources_at_depth(0);
    let mut retained = BTreeMap::new();
    for pending in specs {
        if !run.checkpoint(AgentInventoryStage::Snapshot) || !run.reads_open() {
            break;
        }
        let key = source_queue_key(&pending.spec);
        let source_id = source_stable_id(provisional, &pending.spec.path);
        let trusted_roots = trusted_roots(
            home,
            provisional,
            Some(workspace),
            Some(&pending.spec),
            &readonly_external_roots,
        );
        let snapshot = snapshots.snapshot(
            SnapshotRequest {
                source: &pending.spec,
                source_id: &source_id,
                trusted_roots: &trusted_roots,
            },
            run,
        );
        retained.insert(
            (
                provisional.config_root.clone(),
                provisional.profile.clone(),
                provisional.workspace_id.clone(),
                key,
            ),
            AuthoritySnapshot {
                context_id: provisional.id.clone(),
                source_id,
                spec: pending.spec,
                snapshot,
            },
        );
    }
    let source_views = retained
        .values()
        .map(|entry| AgentAssetResolveSource {
            spec: &entry.spec,
            snapshot: &entry.snapshot,
        })
        .collect::<Vec<_>>();
    let trust = registered.environment().resolve_workspace_trust(
        AgentWorkspaceTrustResolveRequest {
            workspace,
            workspace_lexical,
            sources: &source_views,
        },
        run,
    );
    (trust, retained)
}

pub(super) fn cached_authority_snapshot(
    snapshots: &BTreeMap<AuthorityCacheKey, AuthoritySnapshot>,
    context: &AgentConfigurationContext,
    source: &AgentAssetSourceSpec,
    source_id: &str,
) -> Option<AgentAssetSnapshot> {
    let key = (
        context.config_root.clone(),
        context.profile.clone(),
        context.workspace_id.clone(),
        source_queue_key(source),
    );
    let authority = snapshots.get(&key)?;
    source_specs_compatible(&authority.spec, source)
        .then(|| rebind_snapshot_source_id(&authority.snapshot, source_id))
}

pub(super) fn rebind_authority_diagnostics(
    context: &AgentConfigurationContext,
    snapshots: &mut BTreeMap<AuthorityCacheKey, AuthoritySnapshot>,
    run: &mut AgentInventoryRun,
) {
    let matching_keys = snapshots
        .iter()
        .filter(|(key, authority)| {
            key.0 == context.config_root
                && key.1 == context.profile
                && key.2 == context.workspace_id
                && authority.context_id != context.id
        })
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    for key in matching_keys {
        let Some(authority) = snapshots.get_mut(&key) else {
            continue;
        };
        let old_context_id = authority.context_id.clone();
        let old_source_id = authority.source_id.clone();
        let final_source_id = source_stable_id(context, &authority.spec.path);
        run.rebind_diagnostics(
            DiagnosticOwner::Source(old_source_id),
            DiagnosticOwner::Source(final_source_id.clone()),
            Some(&final_source_id),
        );
        run.rebind_diagnostics(
            DiagnosticOwner::Context(old_context_id),
            DiagnosticOwner::Context(context.id.clone()),
            None,
        );
        authority.context_id = context.id.clone();
        authority.source_id = final_source_id;
        authority.snapshot = rebind_snapshot_source_id(&authority.snapshot, &authority.source_id);
    }
}

fn rebind_snapshot_source_id(snapshot: &AgentAssetSnapshot, source_id: &str) -> AgentAssetSnapshot {
    match snapshot {
        AgentAssetSnapshot::Blocked {
            revision,
            diagnostic,
        } => AgentAssetSnapshot::Blocked {
            revision: revision.clone(),
            diagnostic: rebind_source_id(diagnostic.clone(), source_id),
        },
        _ => snapshot.clone(),
    }
}

pub(super) fn source_specs_compatible(
    left: &AgentAssetSourceSpec,
    right: &AgentAssetSourceSpec,
) -> bool {
    left.native_source_key == right.native_source_key
        && left.path == right.path
        && left.allowed_root == right.allowed_root
        && left.path_policy == right.path_policy
        && left.scope == right.scope
        && left.origin == right.origin
        && left.provider == right.provider
        && left.precedence == right.precedence
        && left.allowed_logical_origins == right.allowed_logical_origins
        && left.writable == right.writable
        && left.sensitive == right.sensitive
        && left.source_kind == right.source_kind
        && left.categories == right.categories
}

pub(super) fn normalize_contexts(
    values: Vec<AgentConfigurationContext>,
    environment: &AgentEnvironmentDescriptor,
    kind: AgentCliKind,
    installation_ids: &[String],
    run: &mut AgentInventoryRun,
) -> Vec<AgentConfigurationContext> {
    let valid_installations = installation_ids.iter().cloned().collect::<BTreeSet<_>>();
    let mut contexts = BTreeMap::<String, AgentConfigurationContext>::new();
    for mut context in values {
        let root = Path::new(&context.config_root);
        if !root.is_absolute() {
            run.emit(
                DiagnosticOwner::Inventory,
                AgentAssetDiagnostic::InvalidProjection {
                    projection_key: format!("context:{}:relative-root", kind.key()),
                },
            );
            continue;
        }
        let Some(root) = lexical_absolute(root) else {
            run.emit(
                DiagnosticOwner::Inventory,
                AgentAssetDiagnostic::InvalidProjection {
                    projection_key: format!("context:{}:unsafe-root", kind.key()),
                },
            );
            continue;
        };
        context.environment_id = environment.id.clone();
        context.agent_kind = kind;
        // Preserve the lexical root so the snapshot layer can still detect a
        // symlinked config root. The context ID separately uses canonical
        // identity where safe and available.
        context.config_root = root.to_string_lossy().into_owned();
        let mut compatible = Vec::new();
        for id in context.compatible_installation_ids {
            if valid_installations.contains(&id) {
                compatible.push(id);
            } else {
                run.emit(
                    DiagnosticOwner::Inventory,
                    AgentAssetDiagnostic::InvalidCompatibleInstallation {
                        installation_id: id,
                    },
                );
            }
        }
        compatible.sort();
        compatible.dedup();
        context.compatible_installation_ids = compatible;
        context.id = context_stable_id(environment, kind, &context);
        contexts
            .entry(context.id.clone())
            .and_modify(|current| {
                current
                    .compatible_installation_ids
                    .extend(context.compatible_installation_ids.iter().cloned());
                current.compatible_installation_ids.sort();
                current.compatible_installation_ids.dedup();
                current.schema_facts.extend(context.schema_facts.clone());
            })
            .or_insert(context);
    }
    contexts.into_values().collect()
}
