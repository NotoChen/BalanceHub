use super::{
    hash,
    state::{self, ScopeState},
    AgentSessionActor,
};
use crate::{
    models::{AgentCliKind, AgentSessionScope, AgentSessionSource, AgentSessionWorkspace},
    platform::paths::compatible_path,
    services::{
        agent_cli::{
            self,
            contracts::{EnvironmentPatch, SessionHistoryAdapter},
        },
        cli_paths,
    },
};
use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
};

#[cfg(test)]
mod admission_fixture;
#[cfg(test)]
pub(crate) use admission_fixture::ResumeAdmissionFixture;

#[derive(Clone)]
pub(crate) struct ResolvedSessionTarget {
    pub runtime_scope: crate::models::AgentRuntimeScope,
    pub cli_kind: AgentCliKind,
    pub workdir: PathBuf,
    pub native_session_id: String,
    pub model: String,
    pub session_ref: String,
    pub source_identity: String,
    pub config_root: PathBuf,
    pub can_resume: bool,
    pub resume_reason: Option<String>,
    pub launch_environment: EnvironmentPatch,
}

pub(super) fn history_adapter(
    kind: AgentCliKind,
) -> Result<&'static SessionHistoryAdapter, String> {
    Ok(agent_cli::definition(kind)
        .sessions()
        .ok_or_else(|| "Agent 不支持历史会话".to_string())?
        .history())
}

// Logical identity survives a temporarily missing mount. Canonical aliases are
// remembered while reachable; no case-folding is assumed on a case-sensitive volume.
pub(super) fn path_identity(path: &Path) -> String {
    if !path.is_absolute() || path.to_string_lossy().chars().any(char::is_control) {
        return String::new();
    }
    let logical = lexical_path(path).to_string_lossy().to_string();
    let canonical = crate::services::wsl::can_access_path(path)
        .then(|| path.canonicalize().ok())
        .flatten()
        .map(|path| path.to_string_lossy().to_string());
    let mut registry = state::registry();
    // Reachable paths are resolved again: a retargeted symlink is a new scope.
    // Only a missing/unmounted logical path reuses its last proven identity.
    if let Some(canonical) = canonical {
        registry.path_identities.insert(logical, canonical.clone());
        registry
            .path_identities
            .insert(canonical.clone(), canonical.clone());
        canonical
    } else {
        registry
            .path_identities
            .entry(logical.clone())
            .or_insert(logical)
            .clone()
    }
}

pub(super) fn workspace_for_path(path: &Path) -> AgentSessionWorkspace {
    let identity = path_identity(path);
    AgentSessionWorkspace {
        id: hash(&["workspace", &identity]),
        exists: !identity.is_empty()
            && crate::services::wsl::can_access_path(Path::new(&identity))
            && Path::new(&identity).is_dir(),
        is_home: cli_paths::user_home().is_some_and(|home| path_identity(&home) == identity),
        path: compatible_path(Path::new(&identity))
            .to_string_lossy()
            .into_owned(),
    }
}

fn lexical_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

pub(super) fn workspace_scope(
    home: &Path,
    recorded: &[PathBuf],
    explicit_workdir: Option<&str>,
) -> Result<Vec<AgentSessionWorkspace>, String> {
    let mut paths = vec![home.to_path_buf()];
    paths.extend_from_slice(recorded);
    if let Some(explicit) = explicit_workdir {
        let path = PathBuf::from(explicit.trim());
        if !path.is_absolute() || explicit.chars().any(char::is_control) {
            return Err("显式工作目录必须是有效绝对路径".into());
        }
        // Native history may use a registered alias instead of the selected
        // canonical path. Resolve those spellings even on the first explicit
        // query; only the selected directory is admitted to the scan scope.
        for recorded_path in recorded.iter().filter(|path| path.is_absolute()) {
            path_identity(recorded_path);
        }
        paths = vec![path];
    }
    let home_identity = path_identity(home);
    let mut workspaces = Vec::<AgentSessionWorkspace>::new();
    for path in paths {
        if !path.is_absolute() {
            continue;
        }
        let identity = path_identity(&path);
        // 相对路径和控制字符路径没有可用身份；放进来会变成无法打开的
        // “未命名项目”，也会让项目筛选永远查不到会话。
        if identity.is_empty() {
            continue;
        }
        let id = hash(&["workspace", &identity]);
        if workspaces.iter().any(|workspace| workspace.id == id) {
            continue;
        }
        workspaces.push(AgentSessionWorkspace {
            id,
            path: compatible_path(Path::new(&identity))
                .to_string_lossy()
                .into_owned(),
            exists: crate::services::wsl::can_access_path(Path::new(&identity))
                && Path::new(&identity).is_dir(),
            is_home: identity == home_identity,
        });
    }
    workspaces.sort_by(|left, right| {
        right
            .is_home
            .cmp(&left.is_home)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(workspaces)
}

pub(super) fn build_scope(
    _actor: AgentSessionActor<'_>,
    explicit_workdir: Option<&str>,
) -> Result<ScopeState, String> {
    let home = cli_paths::user_home().ok_or_else(|| "无法定位原生用户主目录".to_string())?;
    let recorded = crate::state::app_data()
        .workspaces
        .iter()
        .map(|workspace| PathBuf::from(&workspace.path))
        .collect::<Vec<_>>();
    let workspaces = workspace_scope(&home, &recorded, explicit_workdir)?;
    let mut public_sources = Vec::new();
    let mut sources = HashMap::new();
    for definition in agent_cli::definitions() {
        let Ok(adapter) = history_adapter(definition.kind) else {
            continue;
        };
        let source = (adapter.source)()?;
        let accessible = crate::services::wsl::can_access_path(&source.config_root);
        let identity = accessible
            .then(|| source.config_root.canonicalize().ok())
            .flatten()
            .unwrap_or_else(|| lexical_path(&source.config_root))
            .to_string_lossy()
            .to_string();
        let id = hash(&["native", definition.kind.key(), &identity]);
        public_sources.push(AgentSessionSource {
            id: id.clone(),
            agent_kind: definition.kind,
            config_root: source.config_root.to_string_lossy().to_string(),
            available: accessible && source.config_root.is_dir(),
            runtime_scope: Default::default(),
            label: "本机".into(),
            resume_cli: None,
        });
        sources.insert(id, source);
    }
    for distro in crate::services::wsl::cached_distributions()
        .into_iter()
        .filter(|distro| distro.running && distro.error.is_none())
    {
        for agent in &distro.agents {
            let Ok(root) = crate::services::wsl::host_path(&distro.name, &agent.config_root) else {
                continue;
            };
            let id = hash(&[
                "wsl",
                &distro.id,
                agent.agent_kind.key(),
                &agent.config_root,
            ]);
            public_sources.push(AgentSessionSource {
                id: id.clone(),
                agent_kind: agent.agent_kind,
                config_root: root.to_string_lossy().into_owned(),
                available: true,
                runtime_scope: crate::models::AgentRuntimeScope::Wsl {
                    distro_id: distro.id.clone(),
                },
                label: format!("WSL · {}", distro.name),
                resume_cli: agent
                    .executable
                    .as_ref()
                    .map(|path| crate::models::AgentSessionCli {
                        path: path.clone(),
                        version: agent.version.clone(),
                    }),
            });
            sources.insert(
                id,
                crate::services::agent_cli::contracts::SessionHistorySource {
                    config_root: root,
                    launch_environment: EnvironmentPatch::default(),
                    resume_reason: agent
                        .executable
                        .is_none()
                        .then(|| "此 WSL 发行版中未检测到 Agent CLI；仍可查看历史".into()),
                },
            );
        }
    }
    // Global scope admits the selected native sources. Bookmarks and newly
    // discovered projects are choices, not grants; they must not expire an
    // already-issued session reference or pagination cursor.
    let selected_directory = explicit_workdir
        .and_then(|_| workspaces.first())
        .map(|workspace| workspace.id.as_str())
        .unwrap_or("all-native");
    let revision = hash(&[
        "scope-v2",
        selected_directory,
        &serde_json::to_string(&public_sources).map_err(|e| e.to_string())?,
    ]);
    Ok(ScopeState {
        public: AgentSessionScope {
            revision,
            workspaces,
            sources: public_sources,
        },
        explicit_workdir: explicit_workdir.map(str::to_string),
        sources,
    })
}

pub(super) fn session_identity(
    source: &AgentSessionSource,
    workspace: &AgentSessionWorkspace,
    record: &crate::services::agent_cli::contracts::SessionHistoryRecord,
) -> String {
    hash(&[
        "native",
        &source.id,
        &workspace.id,
        &record.record_key,
        &record.summary.id,
    ])
}

pub(crate) fn get_scope(
    actor: AgentSessionActor<'_>,
    explicit_workdir: Option<&str>,
) -> Result<AgentSessionScope, String> {
    let scope = build_scope(actor, explicit_workdir)?;
    let revision = scope.public.revision.clone();
    let mut registry = state::registry();
    registry.register_scope(actor.key(), scope);
    Ok(registry.scopes[&(actor.key(), revision)].public.clone())
}

pub(super) fn validated_scope(
    actor: AgentSessionActor<'_>,
    revision: &str,
) -> Result<ScopeState, String> {
    validated_scope_with(&actor.key(), revision, |explicit_workdir| {
        build_scope(actor, explicit_workdir)
    })
}

fn validated_scope_with(
    actor_key: &str,
    revision: &str,
    build_current: impl FnOnce(Option<&str>) -> Result<ScopeState, String>,
) -> Result<ScopeState, String> {
    let saved = state::registry()
        .scopes
        .get(&(actor_key.into(), revision.into()))
        .cloned()
        .ok_or_else(|| "会话范围已失效，请刷新目录列表".to_string())?;
    let mut current = build_current(saved.explicit_workdir.as_deref())?;
    if current.public.revision != revision {
        return Err("目录集合或原生会话来源已变化，请刷新".into());
    }
    if current.explicit_workdir.is_none() {
        for workspace in saved.public.workspaces {
            if !current
                .public
                .workspaces
                .iter()
                .any(|item| item.id == workspace.id)
            {
                current.public.workspaces.push(workspace);
            }
        }
    }
    Ok(current)
}

pub(crate) fn resolve_session_ref(
    actor: AgentSessionActor<'_>,
    scope_revision: &str,
    session_ref: &str,
) -> Result<ResolvedSessionTarget, String> {
    resolve_session_ref_with(
        &actor.key(),
        scope_revision,
        session_ref,
        |explicit_workdir| build_scope(actor, explicit_workdir),
    )
}

pub(crate) fn relocation_source(
    actor: AgentSessionActor<'_>,
    scope_revision: &str,
    session_ref: &str,
) -> Result<(ResolvedSessionTarget, PathBuf), String> {
    let target = resolve_session_ref(actor, scope_revision, session_ref)?;
    let reference = state::registry()
        .references
        .get(&(
            actor.key(),
            scope_revision.to_owned(),
            session_ref.to_owned(),
        ))
        .cloned()
        .ok_or("会话引用已失效")?;
    if reference.record.role != crate::models::AgentSessionRole::Main
        || history_adapter(target.cli_kind)?.relocation.is_none()
    {
        return Err("此会话没有项目迁移功能，请选择支持迁移的主会话".to_owned());
    }
    Ok((target, reference.record.locator))
}

fn resolve_session_ref_with(
    actor_key: &str,
    scope_revision: &str,
    session_ref: &str,
    build_current: impl FnOnce(Option<&str>) -> Result<ScopeState, String>,
) -> Result<ResolvedSessionTarget, String> {
    let scope = validated_scope_with(actor_key, scope_revision, build_current)?;
    let entry = state::registry()
        .references
        .get(&(actor_key.into(), scope_revision.into(), session_ref.into()))
        .cloned()
        .ok_or_else(|| "会话引用已失效，请重新查询".to_string())?;
    if let crate::models::AgentRuntimeScope::Wsl { distro_id } = &entry.row.runtime_scope {
        crate::services::wsl::require_running(distro_id)?;
    }
    let source = scope
        .sources
        .get(&entry.row.source_id)
        .ok_or_else(|| "原生会话来源已变化".to_string())?;
    let workspace = scope
        .public
        .workspaces
        .iter()
        .find(|workspace| workspace.id == entry.row.workspace_id)
        .ok_or_else(|| "工作目录已移出当前范围".to_string())?;
    let current_workspace = workspace_for_path(Path::new(&workspace.path));
    if current_workspace.id != workspace.id {
        return Err("会话工作目录指向已变化，请重新查询".into());
    }
    if let Some(reason) = entry.record.content_unavailable_reason {
        return Err(reason);
    }
    let locator = entry
        .record
        .locator
        .canonicalize()
        .map_err(|_| "原生会话记录已不可用".to_string())?;
    let root = source
        .config_root
        .canonicalize()
        .map_err(|_| "原生会话数据根已不可用".to_string())?;
    if !locator.starts_with(&root) {
        return Err("原生会话记录已离开选定数据源".into());
    }
    let mut resume_reason = entry
        .row
        .resume_reason
        .clone()
        .or_else(|| source.resume_reason.clone());
    if current_workspace.path.is_empty() {
        resume_reason = Some("原生记录未提供有效工作目录；仍可查看历史".into());
    } else if !current_workspace.exists {
        resume_reason = Some("工作目录不存在或未挂载；仍可查看历史".into());
    }
    Ok(ResolvedSessionTarget {
        runtime_scope: scope
            .public
            .sources
            .iter()
            .find(|source| source.id == entry.row.source_id)
            .map(|source| source.runtime_scope.clone())
            .ok_or_else(|| "会话运行环境已不可用".to_owned())?,
        cli_kind: entry.record.summary.cli_kind,
        workdir: PathBuf::from(&workspace.path),
        native_session_id: entry.record.summary.id,
        model: entry.record.summary.model.unwrap_or_default(),
        session_ref: session_ref.into(),
        source_identity: hash(&[
            "native",
            &entry.row.source_id,
            &entry.row.workspace_id,
            &entry.record.record_key,
        ]),
        config_root: source.config_root.clone(),
        can_resume: entry.row.session.can_resume && resume_reason.is_none(),
        resume_reason,
        launch_environment: source.launch_environment.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "balancehub-session-scope-{name}-{}",
            std::process::id()
        ))
    }
    #[test]
    fn home_is_exact_and_explicit_workdir_can_be_unrecorded() {
        let root = root("exact");
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let child = home.join("unrecorded-child");
        let recorded = root.join("missing-mount");
        std::fs::create_dir_all(&child).unwrap();
        let scope = workspace_scope(&home, std::slice::from_ref(&recorded), None).unwrap();
        assert_eq!(scope.len(), 2);
        assert!(scope.iter().any(|item| item.is_home));
        assert!(!scope
            .iter()
            .any(|item| item.path == child.to_string_lossy()));
        let explicit = workspace_scope(&home, &[recorded], child.to_str()).unwrap();
        assert_eq!(explicit.len(), 1);
        assert_eq!(
            Path::new(&explicit[0].path).canonicalize().unwrap(),
            child.canonicalize().unwrap()
        );
        assert_eq!(
            workspace_for_path(Path::new(&explicit[0].path)).id,
            explicit[0].id
        );
        #[cfg(windows)]
        assert!(!explicit[0].path.starts_with(r"\\?\"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn control_character_paths_do_not_become_unnamed_workspaces() {
        let root = root("control-path");
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let invalid = root.join("bad\npath");
        let scope = workspace_scope(&home, &[invalid], None).unwrap();
        assert_eq!(scope.len(), 1);
        assert_eq!(
            Path::new(&scope[0].path).canonicalize().unwrap(),
            home.canonicalize().unwrap()
        );
        assert!(scope.iter().all(|workspace| !workspace.path.is_empty()));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn aliases_order_and_unmounted_paths_keep_identity_but_retargets_do_not() {
        use std::os::unix::fs::symlink;
        let root = root("aliases");
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let first = root.join("first");
        let second = root.join("second");
        let alias = root.join("alias");
        for path in [&home, &first, &second] {
            std::fs::create_dir_all(path).unwrap();
        }
        symlink(&first, &alias).unwrap();
        let initial = workspace_scope(&home, &[first.clone(), alias.clone()], None).unwrap();
        let reordered = workspace_scope(&home, &[alias.clone(), first.clone()], None).unwrap();
        assert_eq!(
            initial, reordered,
            "use-count reordering must not change scope or display path"
        );
        let identity = path_identity(&alias);
        std::fs::remove_file(&alias).unwrap();
        assert_eq!(
            path_identity(&alias),
            identity,
            "a missing alias retains its last proven identity"
        );
        symlink(&second, &alias).unwrap();
        assert_ne!(
            path_identity(&alias),
            identity,
            "a retargeted alias must invalidate the old scope"
        );
        assert_eq!(
            workspace_scope(&home, &[first, alias], None).unwrap().len(),
            3
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
