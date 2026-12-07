//! Adapter-owned logical inventory orchestration.
//!
//! This module coordinates bounded discovery. It deliberately does not know any
//! Agent-native configuration key or resolution rule.

mod authority;
mod helpers;

use authority::{cached_authority_snapshot, rebind_authority_diagnostics};
pub(super) use helpers::materialize_source_diagnostics;
use helpers::{
    collect_capabilities, discover_normalized_contexts, materialize_capabilities,
    materialize_declaration_diagnostics, merge_source_metadata, suppress_selected_definitions,
    to_public_declarations, trusted_roots, validate_resolver_inputs,
};
pub(crate) use helpers::{
    configuration_contexts, configuration_source_allowed, installation_contexts,
    native_environment, normalize_optional_workspace, ConfigurationContexts,
};

use super::super::{contracts::*, definitions};
use super::{
    access_registry::AgentSourceAccessEvidence,
    diagnostics::DiagnosticOwner,
    identity::source_stable_id,
    output::{
        source_queue_key, BoundedParseOutput, BoundedResolveOutput, BoundedSourceOutput,
        ContextSourceState, PhysicalSourceKey,
    },
    projection::{project_records, AgentAssetProjectionInput},
    run::{AgentInventoryRun, AgentInventoryStage, MonotonicClock, SystemMonotonicClock},
    snapshot::{now_string, snapshot_revision_of, RealSnapshotPort, SnapshotPort, SnapshotRequest},
};
use crate::{
    models::*,
    services::{agent_cli, cli_paths::user_home},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{atomic::AtomicBool, Arc},
};

/// One bounded scan provides both public facts and private object anchors.
/// Only the UI command publishes these anchors as a new access generation.
#[derive(Clone)]
pub(crate) struct InventoryBuild {
    pub(crate) inventory: AgentEnvironmentInventory,
    pub(crate) access_evidence: Vec<AgentSourceAccessEvidence>,
}

/// Display-only incremental file reuse; authoritative mutation scans stay fresh.
pub(crate) fn display_inventory(
    settings: &AppSettings,
    workspace: Option<&Path>,
    kinds: Option<&BTreeSet<AgentCliKind>>,
    canceled: Option<Arc<AtomicBool>>,
) -> Result<InventoryBuild, String> {
    let _read = crate::services::agent_cli::cache::ReadScope::enter();
    let home = user_home().ok_or("无法定位用户目录")?;
    let lexical = workspace.map(Path::to_path_buf);
    let workspace = normalize_optional_workspace(workspace)?;
    let registered = definitions()
        .iter()
        .filter(|definition| kinds.is_none_or(|kinds| kinds.contains(&definition.kind)))
        .cloned()
        .collect::<Vec<_>>();
    let snapshots = RealSnapshotPort::for_display();
    let started = std::time::Instant::now();
    let result = build_inventory_with_lexical(
        InventoryInput {
            home: &home,
            workspace: workspace.as_deref(),
            settings: Some(settings),
        },
        InventoryPipelineDeps {
            definitions: &registered,
            limits: production_limits(),
            clock: Arc::new(SystemMonotonicClock),
            installations: &RealInstallationDiscoveryPort,
            snapshots: &snapshots,
            #[cfg(test)]
            checkpoint_probe: None,
        },
        lexical.as_deref(),
        canceled,
    );
    let (hits, reads, bytes) = snapshots.metrics();
    log::debug!(
        "Agent 展示扫描：Agent数={}，缓存命中={}，文件读取={}，读取字节={}，耗时={}ms",
        registered.len(),
        hits,
        reads,
        bytes,
        started.elapsed().as_millis()
    );
    result
}

pub(crate) fn inventory_with_access(
    settings: &crate::models::AppSettings,
    workspace: Option<&Path>,
) -> Result<InventoryBuild, String> {
    inventory_for_definitions(settings, workspace, definitions(), None)
}

/// Selected adapters share one refresh budget, including follow-up sources.
pub(crate) fn inventory_for_agents_cancellable(
    settings: &AppSettings,
    workspace: Option<&Path>,
    kinds: &BTreeSet<AgentCliKind>,
    canceled: Option<Arc<AtomicBool>>,
) -> Result<InventoryBuild, String> {
    let registered = definitions()
        .iter()
        .filter(|definition| kinds.contains(&definition.kind))
        .cloned()
        .collect::<Vec<_>>();
    inventory_for_definitions(settings, workspace, &registered, canceled)
}

fn inventory_for_definitions(
    settings: &crate::models::AppSettings,
    workspace: Option<&Path>,
    registered_definitions: &[super::super::AgentCliDefinition],
    canceled: Option<Arc<AtomicBool>>,
) -> Result<InventoryBuild, String> {
    let home = user_home().ok_or_else(|| "无法定位用户目录".to_string())?;
    // Keep the caller's absolute spelling for native trust lookup. The
    // canonical path below remains the access/identity path.
    let workspace_lexical = workspace.map(Path::to_path_buf);
    let workspace = normalize_optional_workspace(workspace)?;
    build_inventory(
        &home,
        workspace.as_deref(),
        workspace_lexical.as_deref(),
        Some(settings),
        registered_definitions,
        canceled,
    )
}

pub(super) struct InventoryInput<'a> {
    pub(super) home: &'a Path,
    pub(super) workspace: Option<&'a Path>,
    pub(super) settings: Option<&'a crate::models::AppSettings>,
}

pub(super) type AuthorityCacheKey = (String, String, Option<String>, PhysicalSourceKey);

#[derive(Debug, Clone)]
pub(super) struct AuthoritySnapshot {
    context_id: String,
    source_id: String,
    spec: AgentAssetSourceSpec,
    snapshot: AgentAssetSnapshot,
}

pub(super) struct InstallationDiscoveryRequest<'a> {
    pub(super) preferred_path: &'a str,
    pub(super) definition: &'a super::super::AgentCliDefinition,
    pub(super) include_shell: bool,
}

pub(super) trait InstallationDiscoveryPort: Send + Sync {
    fn discover(
        &self,
        request: InstallationDiscoveryRequest<'_>,
        run: &mut AgentInventoryRun,
    ) -> Vec<AgentInstallation>;
}

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RealInstallationDiscoveryPort;

impl InstallationDiscoveryPort for RealInstallationDiscoveryPort {
    fn discover(
        &self,
        request: InstallationDiscoveryRequest<'_>,
        run: &mut AgentInventoryRun,
    ) -> Vec<AgentInstallation> {
        agent_cli::discover_installations(
            request.preferred_path,
            request.definition,
            request.include_shell,
            run,
        )
    }
}

pub(super) struct InventoryPipelineDeps<'a> {
    pub(super) definitions: &'a [super::super::AgentCliDefinition],
    pub(super) limits: AgentAssetLimits,
    pub(super) clock: Arc<dyn MonotonicClock>,
    pub(super) installations: &'a dyn InstallationDiscoveryPort,
    pub(super) snapshots: &'a dyn SnapshotPort,
    #[cfg(test)]
    pub(super) checkpoint_probe: Option<Arc<dyn super::run::InventoryCheckpointProbe>>,
}

pub(super) fn production_limits() -> AgentAssetLimits {
    // One production refresh covers all Agents and their expanded package
    // sources. Keep every other read/discovery limit at its default value.
    AgentAssetLimits {
        refresh_budget_ms: AgentAssetLimits::HARD_CAP.refresh_budget_ms,
        sources_per_context: AgentAssetLimits::HARD_CAP.sources_per_context,
        ..AgentAssetLimits::defaults()
    }
}

fn build_inventory(
    home: &Path,
    workspace: Option<&Path>,
    workspace_lexical: Option<&Path>,
    settings: Option<&crate::models::AppSettings>,
    registered_definitions: &[super::super::AgentCliDefinition],
    canceled: Option<Arc<AtomicBool>>,
) -> Result<InventoryBuild, String> {
    let installations = RealInstallationDiscoveryPort;
    let snapshots = RealSnapshotPort::default();
    let input = InventoryInput {
        home,
        workspace,
        settings,
    };
    build_inventory_with_lexical(
        input,
        InventoryPipelineDeps {
            definitions: registered_definitions,
            limits: production_limits(),
            clock: Arc::new(SystemMonotonicClock),
            installations: &installations,
            snapshots: &snapshots,
            #[cfg(test)]
            checkpoint_probe: None,
        },
        workspace_lexical,
        canceled,
    )
}

#[cfg(test)]
pub(super) fn build_inventory_with(
    input: InventoryInput<'_>,
    deps: InventoryPipelineDeps<'_>,
) -> Result<AgentEnvironmentInventory, String> {
    let workspace_lexical = input.workspace;
    build_inventory_with_lexical(input, deps, workspace_lexical, None).map(|build| build.inventory)
}

#[cfg(not(test))]
const MAX_PARALLEL_INVENTORY_AGENTS: usize = 6;

struct AgentScanChunk {
    installations: Vec<AgentInstallation>,
    contexts: Vec<AgentConfigurationContext>,
    sources: BTreeMap<String, AgentAssetSource>,
    declarations: Vec<AgentAssetDeclaration>,
    assets: Vec<AgentAssetRecord>,
    hook_rule_counts: super::hook_counts::HookRuleCounts,
    capabilities: Option<AgentCapabilities>,
    mechanisms: Vec<AgentAssetMechanismRecord>,
    access_evidence: BTreeMap<String, AgentSourceAccessEvidence>,
    stopped_early: bool,
}

fn build_inventory_with_lexical(
    input: InventoryInput<'_>,
    deps: InventoryPipelineDeps<'_>,
    workspace_lexical: Option<&Path>,
    canceled: Option<Arc<AtomicBool>>,
) -> Result<InventoryBuild, String> {
    let home = input.home;
    let workspace = input.workspace;
    let settings = input.settings;
    let environment = native_environment();
    #[cfg(test)]
    let mut run = AgentInventoryRun::with_clock_and_probe(
        deps.limits.clone(),
        Arc::clone(&deps.clock),
        deps.checkpoint_probe.clone(),
    );
    #[cfg(not(test))]
    let mut run = AgentInventoryRun::with_clock(deps.limits.clone(), Arc::clone(&deps.clock));
    run.set_cancellation(canceled);
    let limits = run.limits().clone();
    let mut installations = Vec::new();
    let mut contexts = Vec::new();
    let mut sources = BTreeMap::<String, AgentAssetSource>::new();
    let mut declarations = Vec::new();
    let mut assets = Vec::new();
    let mut hook_rule_counts = super::hook_counts::HookRuleCounts::default();
    let mut capabilities = Vec::new();
    let mut mechanisms = Vec::new();
    let mut access_evidence = BTreeMap::new();

    #[cfg(not(test))]
    let chunks: Vec<(AgentScanChunk, Option<AgentInventoryRun>)> = if deps.definitions.len() > 1 {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Mutex,
        };
        let next_index = AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<(AgentScanChunk, AgentInventoryRun)>>> =
            (0..deps.definitions.len())
                .map(|_| Mutex::new(None))
                .collect();
        let workers = deps.definitions.len().min(MAX_PARALLEL_INVENTORY_AGENTS);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let index = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some(registered) = deps.definitions.get(index) else {
                        break;
                    };
                    let (chunk, child_run) = scan_single_agent(
                        registered,
                        &environment,
                        home,
                        workspace,
                        workspace_lexical,
                        settings,
                        &limits,
                        &deps,
                        run.fork_child(),
                    );
                    if let Ok(mut slot) = slots[index].lock() {
                        *slot = Some((chunk, child_run));
                    }
                });
            }
        });
        slots
            .into_iter()
            .filter_map(|slot| slot.into_inner().ok().flatten())
            .map(|(chunk, child_run)| (chunk, Some(child_run)))
            .collect()
    } else {
        let mut sequential = Vec::with_capacity(deps.definitions.len());
        for registered in deps.definitions {
            let (chunk, next_run) = scan_single_agent(
                registered,
                &environment,
                home,
                workspace,
                workspace_lexical,
                settings,
                &limits,
                &deps,
                run,
            );
            run = next_run;
            let stopped = chunk.stopped_early;
            sequential.push((chunk, None));
            if stopped {
                break;
            }
        }
        sequential
    };

    #[cfg(test)]
    let chunks: Vec<(AgentScanChunk, Option<AgentInventoryRun>)> = {
        let mut sequential = Vec::with_capacity(deps.definitions.len());
        for registered in deps.definitions {
            let (chunk, next_run) = scan_single_agent(
                registered,
                &environment,
                home,
                workspace,
                workspace_lexical,
                settings,
                &limits,
                &deps,
                run,
            );
            run = next_run;
            let stopped = chunk.stopped_early;
            sequential.push((chunk, None));
            if stopped {
                break;
            }
        }
        sequential
    };

    for (chunk, child_run) in chunks {
        installations.extend(chunk.installations);
        contexts.extend(chunk.contexts);
        for (source_id, source) in chunk.sources {
            sources.entry(source_id).or_insert(source);
        }
        declarations.extend(chunk.declarations);
        assets.extend(chunk.assets);
        hook_rule_counts.merge(chunk.hook_rule_counts);
        if let Some(cap) = chunk.capabilities {
            capabilities.push(cap);
        }
        mechanisms.extend(chunk.mechanisms);
        for (source_id, evidence) in chunk.access_evidence {
            access_evidence.entry(source_id).or_insert(evidence);
        }
        #[cfg(not(test))]
        if let Some(child_run) = child_run {
            run.merge_child(child_run);
        }
        #[cfg(test)]
        let _ = child_run;
    }

    for installation in &mut installations {
        installation.diagnostics =
            run.take_diagnostics_for(DiagnosticOwner::Installation(installation.id.clone()));
    }
    let diagnostics = run.finish_diagnostics();
    contexts.sort_by(|left, right| left.id.cmp(&right.id));
    declarations.sort_by(|left, right| left.id.cmp(&right.id));
    assets.sort_by(|left, right| left.stable_id.cmp(&right.stable_id));
    let mut source_values = sources.into_values().collect::<Vec<_>>();
    source_values.sort_by(|left, right| left.id.cmp(&right.id));
    let mut inventory = AgentEnvironmentInventory {
        environment,
        installations,
        sources: source_values,
        capabilities,
        assets,
        hook_rule_counts: Vec::new(),
        scanned_at: now_string(),
        workspace: workspace.map(|path| path.to_string_lossy().into_owned()),
        contexts,
        declarations,
        limits,
        diagnostics,
        mechanisms,
    };
    inventory.hook_rule_counts = hook_rule_counts.finish(
        &inventory,
        deps.definitions.iter().map(|definition| definition.kind),
    );
    super::mechanism::materialize_actions(&mut inventory, deps.definitions);
    Ok(InventoryBuild {
        inventory,
        access_evidence: access_evidence.into_values().collect(),
    })
}

#[allow(clippy::too_many_arguments)]
fn scan_single_agent(
    registered: &super::super::AgentCliDefinition,
    environment: &AgentEnvironmentDescriptor,
    home: &Path,
    workspace: Option<&Path>,
    workspace_lexical: Option<&Path>,
    settings: Option<&crate::models::AppSettings>,
    limits: &AgentAssetLimits,
    deps: &InventoryPipelineDeps<'_>,
    mut run: AgentInventoryRun,
) -> (AgentScanChunk, AgentInventoryRun) {
    let mut installations = Vec::new();
    let mut contexts = Vec::new();
    let mut sources = BTreeMap::<String, AgentAssetSource>::new();
    let mut declarations = Vec::new();
    let mut assets = Vec::new();
    let mut hook_rule_counts = super::hook_counts::HookRuleCounts::default();
    let mut capabilities = None;
    let mut mechanisms = Vec::new();
    let mut access_evidence = BTreeMap::new();
    let mut stopped_early = false;

    'scan: {
        if !run.checkpoint(AgentInventoryStage::InstallationDiscovery) {
            stopped_early = true;
            break 'scan;
        }
        mechanisms.extend(registered.environment().mechanism_records(registered.kind));
        let agent_installations = settings
            .map(|settings| {
                deps.installations.discover(
                    InstallationDiscoveryRequest {
                        preferred_path: settings.agent_cli_path(registered.kind),
                        definition: registered,
                        include_shell: false,
                    },
                    &mut run,
                )
            })
            .unwrap_or_default();
        let readonly_external_roots = registered
            .environment()
            .readonly_external_roots(&agent_installations);
        installations.extend(agent_installations.iter().cloned());

        if !run.checkpoint(AgentInventoryStage::ContextDiscovery) {
            stopped_early = true;
            break 'scan;
        }
        #[cfg(test)]
        run.record_event(super::run::InventoryPipelineEvent::ContextDiscovery {
            agent_kind: registered.kind,
        });
        let (mut agent_contexts, mut authority_snapshots) = discover_normalized_contexts(
            registered,
            environment,
            home,
            (workspace, workspace_lexical),
            &agent_installations,
            deps.snapshots,
            &mut run,
        );
        for context in &agent_contexts {
            rebind_authority_diagnostics(context, &mut authority_snapshots, &mut run);
        }

        let mut agent_capabilities =
            BTreeMap::<AgentAssetCategory, BTreeSet<AgentAssetScope>>::new();
        for context in &agent_contexts {
            // Keep the public declaration boundary for this context.  A
            // later context must never clear diagnostics already materialized
            // on declarations from an earlier context.
            let public_declaration_start = declarations.len();
            if !run.checkpoint(AgentInventoryStage::InitialSourceDiscovery) {
                break;
            }
            #[cfg(test)]
            run.record_event(super::run::InventoryPipelineEvent::InitialSourceDiscovery {
                context_id: context.id.clone(),
            });

            // Source discovery and follow-up discovery share one bounded state.
            // The sinks are deliberately short-lived so snapshotting can
            // borrow the run independently of adapter callbacks.
            let mut source_state = ContextSourceState::new(limits.sources_per_context);
            {
                let mut snapshot_seed =
                    |source: &AgentAssetSourceSpec, run: &mut AgentInventoryRun| {
                        let source_id = source_stable_id(context, &source.path);
                        let roots = trusted_roots(
                            home,
                            context,
                            workspace,
                            Some(source),
                            &readonly_external_roots,
                        );
                        cached_authority_snapshot(&authority_snapshots, context, source, &source_id)
                            .unwrap_or_else(|| {
                                deps.snapshots.snapshot(
                                    SnapshotRequest {
                                        source,
                                        source_id: &source_id,
                                        trusted_roots: &roots,
                                    },
                                    run,
                                )
                            })
                    };
                let mut source_output =
                    BoundedSourceOutput::initial(&mut source_state, &mut run, &context.id)
                        .with_snapshot_reader(&mut snapshot_seed);
                registered.environment().discover_sources(
                    AgentSourceDiscoveryRequest {
                        context,
                        home,
                        workspace,
                        installations: &agent_installations,
                    },
                    &mut source_output,
                );
            }

            'source_expansion: for depth in 0..=super::output::MAX_FOLLOW_UP_DEPTH {
                let parents = source_state.eligible_sources_at_depth(depth);
                for parent in parents {
                    if source_state.is_closed() {
                        break 'source_expansion;
                    }
                    // A shallower callback can add a lexically earlier source
                    // or a collision. Re-check the deterministic retained view
                    // before paying for a snapshot from the stale depth batch.
                    if !source_state.is_eligible(&parent) {
                        continue;
                    }
                    if !run.checkpoint(AgentInventoryStage::Snapshot) {
                        break 'source_expansion;
                    }
                    if !run.reads_open() {
                        run.report_closed_read(DiagnosticOwner::Context(context.id.clone()));
                        break 'source_expansion;
                    }
                    let parent_source_id = source_stable_id(context, &parent.spec.path);
                    let parent_key = source_queue_key(&parent.spec);
                    if !source_state.cached_snapshots.contains_key(&parent_key) {
                        let trusted_roots = trusted_roots(
                            home,
                            context,
                            workspace,
                            Some(&parent.spec),
                            &readonly_external_roots,
                        );
                        let snapshot = cached_authority_snapshot(
                            &authority_snapshots,
                            context,
                            &parent.spec,
                            &parent_source_id,
                        )
                        .unwrap_or_else(|| {
                            deps.snapshots.snapshot(
                                SnapshotRequest {
                                    source: &parent.spec,
                                    source_id: &parent_source_id,
                                    trusted_roots: &trusted_roots,
                                },
                                &mut run,
                            )
                        });
                        source_state.cache_snapshot(parent_key.clone(), snapshot);
                    }

                    let complete =
                        source_state
                            .cached_snapshots
                            .get(&parent_key)
                            .is_some_and(|snapshot| {
                                matches!(
                                    snapshot,
                                    AgentAssetSnapshot::DirectoryManifest { complete: true, .. }
                                )
                            });
                    if depth >= super::output::MAX_FOLLOW_UP_DEPTH
                        || !complete
                        || !registered.environment().has_follow_up_sources()
                        || !run.checkpoint(AgentInventoryStage::FollowUpSourceDiscovery)
                        || !run.reads_open()
                    {
                        continue;
                    }
                    if let Some(parent_snapshot) = source_state.take_snapshot(&parent_key) {
                        let manifest = match &parent_snapshot {
                            AgentAssetSnapshot::DirectoryManifest {
                                entries,
                                revision,
                                complete: true,
                                ..
                            } => Some((entries.as_slice(), revision)),
                            _ => None,
                        };
                        if let Some((manifest, manifest_revision)) = manifest {
                            #[cfg(test)]
                            run.record_event(
                                super::run::InventoryPipelineEvent::FollowUpSourceDiscovery {
                                    context_id: context.id.clone(),
                                    parent_source_key: parent.spec.native_source_key.clone(),
                                },
                            );
                            {
                                let mut follow_up_output = BoundedSourceOutput::follow_up(
                                    &mut source_state,
                                    &mut run,
                                    &context.id,
                                    &parent.spec,
                                    manifest,
                                    depth,
                                )
                                .with_manifest_revision(manifest_revision);
                                registered.environment().discover_follow_up_sources(
                                    AgentFollowUpSourceDiscoveryRequest {
                                        parent: &parent.spec,
                                        manifest,
                                    },
                                    &mut follow_up_output,
                                );
                            }
                            if source_state.is_closed() {
                                source_state.restore_snapshot(parent_key, parent_snapshot);
                                break 'source_expansion;
                            }
                        }
                        source_state.restore_snapshot(parent_key, parent_snapshot);
                    }
                }
            }

            let accepted_source_specs = source_state.finish(&mut run, &context.id);
            // Discovery admission is not enough to make a source authoritative.
            // Only sources with a committed snapshot may affect downstream
            // capabilities, resolution, or projection.
            let mut source_specs = Vec::new();

            let mut parsed = Vec::new();
            // Resolution is only authoritative when every accepted source has
            // completed its bounded parse. A deterministic prefix remains
            // useful for inventory display, but must not be treated as the
            // effective configuration after a parse stop.
            let mut parse_complete = true;
            for source in &accepted_source_specs {
                let source_id = source_stable_id(context, &source.path);
                let snapshot_key = source_queue_key(source);
                if !source_state.cached_snapshots.contains_key(&snapshot_key) {
                    // Do not open an accepted source after the shared gate is
                    // closed. Cached snapshots have already paid their read
                    // charge and must still be published below.
                    if !run.checkpoint(AgentInventoryStage::Snapshot) {
                        parse_complete = false;
                        break;
                    }
                    if !run.reads_open() {
                        run.report_closed_read(DiagnosticOwner::Source(source_id.clone()));
                        continue;
                    }
                    let trusted_roots = trusted_roots(
                        home,
                        context,
                        workspace,
                        Some(source),
                        &readonly_external_roots,
                    );
                    let snapshot = cached_authority_snapshot(
                        &authority_snapshots,
                        context,
                        source,
                        &source_id,
                    )
                    .unwrap_or_else(|| {
                        deps.snapshots.snapshot(
                            SnapshotRequest {
                                source,
                                source_id: &source_id,
                                trusted_roots: &trusted_roots,
                            },
                            &mut run,
                        )
                    });
                    source_state.cache_snapshot(snapshot_key.clone(), snapshot);
                }
                let Some(snapshot) = source_state.cached_snapshots.get(&snapshot_key).cloned()
                else {
                    // A source accepted by discovery but never snapshotted is
                    // intentionally not exposed or parsed.
                    continue;
                };
                let revision = snapshot_revision_of(&snapshot);
                let snapshot_anchor = deps.snapshots.access_anchor(&revision);
                let mut captured_source = source.clone();
                captured_source.verified_physical_path = snapshot_anchor
                    .as_ref()
                    .map(|anchor| anchor.physical_path().to_path_buf());
                let source = &captured_source;
                source_specs.push(source.clone());
                sources
                    .entry(source_id.clone())
                    .or_insert_with(|| AgentAssetSource {
                        id: source_id.clone(),
                        context_id: context.id.clone(),
                        label: source.label.clone(),
                        scope: source.scope,
                        origin: source.origin,
                        environment_id: environment.id.clone(),
                        workspace_id: context.workspace_id.clone(),
                        path: source.path.to_string_lossy().into_owned(),
                        allowed_root: source.allowed_root.to_string_lossy().into_owned(),
                        precedence: source.precedence,
                        writable: source.writable,
                        sensitive: source.sensitive,
                        source_kind: source.source_kind,
                        categories: source.categories.clone(),
                        revision: revision.clone(),
                        diagnostics: Vec::new(),
                        access: AgentAssetAccess::default(),
                        actions: super::read_only_action_set()
                            .into_iter()
                            .filter(|action| {
                                !matches!(
                                    action.action,
                                    AgentAssetActionKind::Enable
                                        | AgentAssetActionKind::Disable
                                        | AgentAssetActionKind::Remove
                                )
                            })
                            .collect(),
                    });
                if let Some(anchor) = snapshot_anchor {
                    access_evidence.entry(source_id.clone()).or_insert_with(|| {
                        AgentSourceAccessEvidence {
                            source_id: source_id.clone(),
                            anchor,
                            policy: registered.environment().source_preview(source),
                        }
                    });
                }
                if let AgentAssetSnapshot::Blocked { diagnostic, .. } = &snapshot {
                    run.emit(
                        DiagnosticOwner::Source(source_id.clone()),
                        diagnostic.clone(),
                    );
                }
                if let Some(public_source) = sources.get_mut(&source_id) {
                    merge_source_metadata(public_source, source, &mut run);
                }

                if !run.checkpoint(AgentInventoryStage::Parse) {
                    materialize_source_diagnostics(&source_id, &mut sources, &mut run);
                    parse_complete = false;
                    break;
                }
                #[cfg(test)]
                run.record_event(super::run::InventoryPipelineEvent::Parse {
                    context_id: context.id.clone(),
                    native_source_key: source.native_source_key.clone(),
                });
                let mut parse_output = BoundedParseOutput::new(&mut run, &source_id, source);
                registered.environment().parse(
                    AgentAssetParseRequest {
                        context,
                        source,
                        snapshot: &snapshot,
                        native_home: Some(home),
                        workspace_canonical: workspace,
                        workspace_lexical,
                    },
                    &mut parse_output,
                );
                let source_parse_complete = parse_output.is_complete();
                let hook_parse_complete =
                    parse_output.is_category_complete(AgentAssetCategory::Hook);
                let parse_values = parse_output.finish();
                hook_rule_counts.observe(context, source, &parse_values, hook_parse_complete);
                parse_complete &= source_parse_complete;
                declarations.extend(to_public_declarations(
                    context,
                    &source_id,
                    &snapshot,
                    &parse_values,
                ));
                parsed.extend(parse_values);
                materialize_source_diagnostics(&source_id, &mut sources, &mut run);
                if !run.checkpoint(AgentInventoryStage::Parse) {
                    parse_complete = false;
                    break;
                }
            }

            collect_capabilities(&source_specs, &mut agent_capabilities);

            let resolve_allowed = run.checkpoint(AgentInventoryStage::Resolve);
            if resolve_allowed && parse_complete {
                validate_resolver_inputs(context, &source_specs, &parsed, &mut run);
                let suppressions = registered.environment().definition_suppressions(
                    crate::services::agent_cli::contracts::AgentDefinitionSelectionRequest {
                        context,
                        sources: &source_specs,
                        declarations: &parsed,
                    },
                );
                suppress_selected_definitions(
                    &suppressions,
                    &mut parsed,
                    &mut declarations[public_declaration_start..],
                    &mut run,
                );
            }
            if resolve_allowed && parse_complete {
                #[cfg(test)]
                run.record_event(super::run::InventoryPipelineEvent::Resolve {
                    context_id: context.id.clone(),
                });
                let mut resolve_output =
                    BoundedResolveOutput::new(&mut run, &context.id, parsed.len());
                let resolve_sources = source_specs
                    .iter()
                    .filter_map(|source| {
                        source_state
                            .cached_snapshots
                            .get(&source_queue_key(source))
                            .map(|snapshot| AgentAssetResolveSource {
                                spec: source,
                                snapshot,
                            })
                    })
                    .collect::<Vec<_>>();
                registered.environment().resolve(
                    AgentAssetResolveRequest {
                        context,
                        declarations: &parsed,
                        sources: &resolve_sources,
                    },
                    &mut resolve_output,
                );
                if let Some(drafts) = resolve_output.finish() {
                    if run.checkpoint(AgentInventoryStage::Project) {
                        #[cfg(test)]
                        run.record_event(super::run::InventoryPipelineEvent::Project {
                            context_id: context.id.clone(),
                        });
                        let projection = project_records(
                            environment,
                            context,
                            &source_specs,
                            &parsed,
                            AgentAssetProjectionInput {
                                drafts,
                                state_assessor: registered.environment().state_assessor(),
                            },
                            &sources,
                            &mut run,
                        );
                        assets.extend(projection.records);
                    }
                }
            }
            // Projection emits declaration-owned suppression diagnostics. Keep
            // parse diagnostics and materialize the complete declaration slice
            // only after projection has finished emitting its diagnostics.
            materialize_declaration_diagnostics(
                &mut declarations[public_declaration_start..],
                &mut run,
            );
        }

        capabilities = Some(AgentCapabilities {
            agent_kind: registered.kind,
            assets: materialize_capabilities(agent_capabilities),
        });
        contexts.append(&mut agent_contexts);
    }

    (
        AgentScanChunk {
            installations,
            contexts,
            sources,
            declarations,
            assets,
            hook_rule_counts,
            capabilities,
            mechanisms,
            access_evidence,
            stopped_early,
        },
        run,
    )
}
