//! 项目页偏好的本地持久化。
//!
//! 单个 JSON 文件保存项目整理结果，写入使用同目录临时文件替换；
//! 每次修改都要求客户端提交读取时的 revision，避免两个窗口或标签页互相
//! 覆盖。文件损坏、版本过新或超出上限时返回明确错误，不静默清空用户整理
//! 结果。

use crate::models::{
    AgentProjectPreferencePatch, AgentProjectPreferenceUpdateRequest, AgentProjectPreferences,
    AGENT_PROJECT_PREFERENCES_SCHEMA_VERSION,
};
use chrono::Local;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROJECTS: usize = 5000;
const MAX_NOTE_CHARS: usize = 2000;
const MAX_PATH_CHARS: usize = 4096;

static WRITE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) struct ProjectPreferencesService {
    path: PathBuf,
    state: Mutex<AgentProjectPreferences>,
}

impl ProjectPreferencesService {
    pub(crate) fn open(path: PathBuf) -> Result<Self, String> {
        let state = load_preferences(&path)?;
        Ok(Self {
            path,
            state: Mutex::new(state),
        })
    }

    pub(crate) fn snapshot(&self) -> AgentProjectPreferences {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub(crate) fn update_preference(
        &self,
        request: AgentProjectPreferenceUpdateRequest,
    ) -> Result<AgentProjectPreferences, String> {
        let path = validate_project_path(&request.path)?;
        let patch = request.patch;
        validate_patch(&patch)?;
        self.mutate(request.expected_revision, |preferences| {
            let entry = preferences.projects.entry(path.clone()).or_default();
            if let Some(hidden) = patch.hidden {
                entry.hidden = hidden;
            }
            if patch.clear_color {
                entry.color = None;
            } else if let Some(color) = patch.color {
                entry.color = Some(color);
            }
            if let Some(note) = patch.note {
                entry.note = note.trim().chars().take(MAX_NOTE_CHARS).collect();
            }
            entry.updated_at = Local::now().to_rfc3339();
            Ok(())
        })
    }

    fn mutate<F>(
        &self,
        expected_revision: u64,
        change: F,
    ) -> Result<AgentProjectPreferences, String>
    where
        F: FnOnce(&mut AgentProjectPreferences) -> Result<(), String>,
    {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.revision != expected_revision {
            return Err("项目偏好已被其他窗口修改，请刷新后重试".into());
        }
        let mut next = state.clone();
        change(&mut next)?;
        next.schema_version = AGENT_PROJECT_PREFERENCES_SCHEMA_VERSION;
        next.projects.retain(|_, preference| {
            preference.hidden || preference.color.is_some() || !preference.note.is_empty()
        });
        if next.projects.len() > MAX_PROJECTS {
            return Err(format!("项目偏好最多保存 {MAX_PROJECTS} 个项目"));
        }
        next.revision = next.revision.saturating_add(1);
        write_preferences(&self.path, &next)?;
        *state = next.clone();
        Ok(next)
    }
}

fn load_preferences(path: &Path) -> Result<AgentProjectPreferences, String> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AgentProjectPreferences::default());
        }
        Err(error) => {
            return Err(format!("读取项目偏好文件失败({}): {error}", path.display()));
        }
    };
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(format!(
            "项目偏好文件无效或超过 {} MiB 上限({})",
            MAX_FILE_BYTES / 1024 / 1024,
            path.display()
        ));
    }
    let text = fs::read_to_string(path)
        .map_err(|error| format!("读取项目偏好文件失败({}): {error}", path.display()))?;
    let preferences = serde_json::from_str::<AgentProjectPreferences>(&text).map_err(|error| {
        format!(
            "项目偏好文件格式无效({}): {error}；请修复或删除该文件后重试",
            path.display()
        )
    })?;
    if preferences.schema_version != AGENT_PROJECT_PREFERENCES_SCHEMA_VERSION {
        return Err(format!(
            "项目偏好文件版本 {} 不受支持({})",
            preferences.schema_version,
            path.display()
        ));
    }
    if preferences.projects.len() > MAX_PROJECTS {
        return Err(format!(
            "项目偏好文件中的项目超过 {MAX_PROJECTS} 个上限({})",
            path.display()
        ));
    }
    for (project_path, preference) in &preferences.projects {
        validate_project_path(project_path)?;
        if preference.note.chars().count() > MAX_NOTE_CHARS {
            return Err(format!(
                "项目偏好文件中的备注超过 {MAX_NOTE_CHARS} 字上限({})",
                path.display()
            ));
        }
    }
    Ok(preferences)
}

fn validate_patch(patch: &AgentProjectPreferencePatch) -> Result<(), String> {
    if patch.clear_color && patch.color.is_some() {
        return Err("不能同时设置和清除项目颜色".into());
    }
    if let Some(note) = &patch.note {
        if note.chars().count() > MAX_NOTE_CHARS {
            return Err(format!("项目备注最多 {MAX_NOTE_CHARS} 字"));
        }
    }
    Ok(())
}

fn validate_project_path(path: &str) -> Result<String, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("项目路径不能为空".into());
    }
    if path.chars().count() > MAX_PATH_CHARS {
        return Err(format!("项目路径最多 {MAX_PATH_CHARS} 个字符"));
    }
    if path.chars().any(char::is_control) {
        return Err("项目路径包含控制字符".into());
    }
    Ok(path.to_string())
}

fn write_preferences(path: &Path, preferences: &AgentProjectPreferences) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("创建项目偏好目录失败({}): {error}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(preferences)
        .map_err(|error| format!("序列化项目偏好失败: {error}"))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!(
            "项目偏好超过 {} MiB 上限({})",
            MAX_FILE_BYTES / 1024 / 1024,
            path.display()
        ));
    }
    let sequence = WRITE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "agent-project-preferences.json".into());
    let temporary = path.with_file_name(format!(
        ".{file_name}.tmp-{}-{sequence}",
        std::process::id()
    ));
    fs::write(&temporary, bytes)
        .map_err(|error| format!("写入项目偏好失败({}): {error}", temporary.display()))?;
    replace_file(&temporary, path)
}

#[cfg(not(target_os = "windows"))]
fn replace_file(source: &Path, target: &Path) -> Result<(), String> {
    fs::rename(source, target).map_err(|error| {
        let _ = fs::remove_file(source);
        format!("更新项目偏好失败({}): {error}", target.display())
    })
}

#[cfg(target_os = "windows")]
fn replace_file(source: &Path, target: &Path) -> Result<(), String> {
    let sequence = WRITE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let backup = target.with_file_name(format!(
        ".{}.backup-{}-{sequence}",
        target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "agent-project-preferences.json".into()),
        std::process::id()
    ));
    let had_target = target.exists();
    if had_target {
        if let Err(error) = fs::rename(target, &backup) {
            let _ = fs::remove_file(source);
            return Err(format!("备份项目偏好失败({}): {error}", target.display()));
        }
    }
    match fs::rename(source, target) {
        Ok(()) => {
            if had_target {
                let _ = fs::remove_file(&backup);
            }
            Ok(())
        }
        Err(error) => {
            if had_target && !target.exists() && backup.exists() {
                let _ = fs::rename(&backup, target);
            }
            let _ = fs::remove_file(source);
            Err(format!("更新项目偏好失败({}): {error}", target.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AgentProjectColor;

    fn service() -> (tempfile::TempDir, ProjectPreferencesService) {
        let root = tempfile::tempdir().unwrap();
        let service =
            ProjectPreferencesService::open(root.path().join("agent-project-preferences.json"))
                .unwrap();
        (root, service)
    }

    fn update(
        service: &ProjectPreferencesService,
        path: &str,
        patch: AgentProjectPreferencePatch,
        expected_revision: u64,
    ) -> AgentProjectPreferences {
        service
            .update_preference(AgentProjectPreferenceUpdateRequest {
                expected_revision,
                path: path.into(),
                patch,
            })
            .unwrap()
    }

    #[test]
    fn preferences_persist_and_round_trip() {
        let (root, service) = service();
        assert_eq!(service.snapshot().revision, 0);
        let saved = update(
            &service,
            "/tmp/project-a",
            AgentProjectPreferencePatch {
                hidden: Some(true),
                note: Some("  说明  ".into()),
                ..AgentProjectPreferencePatch::default()
            },
            0,
        );
        assert_eq!(saved.revision, 1);
        assert!(saved.projects["/tmp/project-a"].hidden);
        assert_eq!(saved.projects["/tmp/project-a"].note, "说明");
        let reopened =
            ProjectPreferencesService::open(root.path().join("agent-project-preferences.json"))
                .unwrap();
        assert_eq!(reopened.snapshot().revision, 1);
        assert!(reopened.snapshot().projects["/tmp/project-a"].hidden);
    }

    #[test]
    fn stale_revision_is_rejected_without_mutating() {
        let (_root, service) = service();
        update(
            &service,
            "/tmp/project-a",
            AgentProjectPreferencePatch {
                hidden: Some(true),
                ..AgentProjectPreferencePatch::default()
            },
            0,
        );
        let error = service
            .update_preference(AgentProjectPreferenceUpdateRequest {
                expected_revision: 0,
                path: "/tmp/project-a".into(),
                patch: AgentProjectPreferencePatch {
                    hidden: Some(false),
                    ..AgentProjectPreferencePatch::default()
                },
            })
            .unwrap_err();
        assert!(error.contains("其他窗口"));
        let snapshot = service.snapshot();
        assert_eq!(snapshot.revision, 1);
        assert!(snapshot.projects["/tmp/project-a"].hidden);
    }

    #[test]
    fn clearing_all_fields_prunes_the_entry() {
        let (_root, service) = service();
        let saved = service
            .update_preference(AgentProjectPreferenceUpdateRequest {
                expected_revision: 0,
                path: "/tmp/project-a".into(),
                patch: AgentProjectPreferencePatch {
                    color: Some(AgentProjectColor::Teal),
                    ..AgentProjectPreferencePatch::default()
                },
            })
            .unwrap();
        assert!(saved.projects.contains_key("/tmp/project-a"));
        let saved = service
            .update_preference(AgentProjectPreferenceUpdateRequest {
                expected_revision: saved.revision,
                path: "/tmp/project-a".into(),
                patch: AgentProjectPreferencePatch {
                    clear_color: true,
                    ..AgentProjectPreferencePatch::default()
                },
            })
            .unwrap();
        assert!(!saved.projects.contains_key("/tmp/project-a"));
    }

    #[test]
    fn rejects_conflicting_and_invalid_patch_fields() {
        let (_root, service) = service();
        let error = service
            .update_preference(AgentProjectPreferenceUpdateRequest {
                expected_revision: 0,
                path: "/tmp/project-a".into(),
                patch: AgentProjectPreferencePatch {
                    color: Some(AgentProjectColor::Red),
                    clear_color: true,
                    ..AgentProjectPreferencePatch::default()
                },
            })
            .unwrap_err();
        assert!(error.contains("同时"));
        let error = service
            .update_preference(AgentProjectPreferenceUpdateRequest {
                expected_revision: 0,
                path: "  ".into(),
                patch: AgentProjectPreferencePatch::default(),
            })
            .unwrap_err();
        assert!(error.contains("不能为空"));
    }

    #[test]
    fn corrupt_file_is_reported_instead_of_reset() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("agent-project-preferences.json");
        fs::write(&path, "{not json").unwrap();
        let error = ProjectPreferencesService::open(path).err().unwrap();
        assert!(error.contains("格式无效"));
    }
}
