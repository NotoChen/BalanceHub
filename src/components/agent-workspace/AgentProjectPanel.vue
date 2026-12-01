<script setup lang="ts">
import type { AgentCliKind, AgentInstallation, AgentRuntimeSession, AgentRuntimeSnapshot, CliRuntimeSnapshot, Provider } from "../../stores/provider-types";
import type { AgentSessionRow } from "../../stores/agent-session-types";
import type {
  AgentProject,
  AgentProjectProgress,
  AgentProjectReport,
} from "../../stores/agent-project-types";
import type {
  AgentProjectColor,
  AgentProjectPreferencePatch,
  AgentProjectPreferences,
} from "../../stores/agent-project-preference-types";
import { agentProjectColors } from "../../stores/agent-project-preference-types";
import { computed, onBeforeUnmount, reactive, ref, watch } from "vue";
import { storeToRefs } from "pinia";
import { Message } from "@arco-design/web-vue";
import {
  AlertTriangle,
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  EyeOff,
  Folder,
  FolderOpen,
  GalleryHorizontalEnd,
  LayoutGrid,
  List,
  MessageSquare,
  Play,
  RefreshCw,
  SearchX,
  X,
} from "@lucide/vue";
import { useAgentWorkspaceStore } from "../../stores/agent-workspace";
import { useAgentSessionResumeStore } from "../../stores/agent-session-resume";
import { useAgentSessions } from "../../composables/useAgentSessions";
import {
  getAgentProjects,
  getAgentProjectPreferences,
  updateAgentProjectPreference,
} from "../../api/agent-projects";
import {
  cancelAgentSessionQuery,
  getAgentSessionScope,
  queryAgentSessions,
} from "../../api/agent-sessions";
import {
  agentProjectColorHex,
  filterProjects,
  latestResumableSession,
  projectAgentCounts,
  projectFolderColor,
  projectName,
  projectPreference,
  projectRelativeTime,
  projectRunningSessions,
  runningSessionsByPath,
  sortProjects,
  type AgentProjectCardSize,
  type AgentProjectSmartFolder,
  type AgentProjectSort,
  type AgentProjectViewMode,
} from "../../utils/agent-project-display";
import { withTimeout } from "../../utils/promise-timeout";
import AgentProjectCard from "./AgentProjectCard.vue";
import AgentProjectDetail from "./AgentProjectDetail.vue";
import AgentProjectSidebar from "./AgentProjectSidebar.vue";
import AgentSessionResumeModal from "./AgentSessionResumeModal.vue";
import "../../styles/modules/agent-board.css";
import "../../styles/modules/agent-project.css";

const props = defineProps<{
  active: boolean;
  providers: Provider[];
  installations: AgentInstallation[];
  cliRuntime: CliRuntimeSnapshot;
  runtimeSnapshot: AgentRuntimeSnapshot;
  activatingId: string | null;
}>();
const emit = defineEmits<{
  refreshRuntime: [];
  activateRuntime: [session: AgentRuntimeSession];
  openSessions: [workspaceIds: string[]];
}>();

const VIEW_STORAGE_KEY = "balancehub.agent-projects.view";
// 后端扫描按阶段超时（5 分钟）收口，前端只做兜底。
const REPORT_TIMEOUT_MS = 10 * 60 * 1000;
const STALE_REPORT_MS = 5 * 60 * 1000;

interface ProjectViewState {
  mode: AgentProjectViewMode;
  sort: AgentProjectSort;
  size: AgentProjectCardSize;
}

function loadViewState(): ProjectViewState {
  const fallback: ProjectViewState = {
    mode: "wall",
    sort: "activity",
    size: "md",
  };
  try {
    const raw = globalThis.localStorage?.getItem(VIEW_STORAGE_KEY);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw) as {
      mode?: string;
      sort?: string;
      size?: string;
      density?: string;
    };
    const storedMode = parsed.mode === "gallery" ? "stage" : parsed.mode;
    return {
      mode: ["wall", "list", "stage"].includes(storedMode ?? "")
        ? (storedMode as AgentProjectViewMode)
        : fallback.mode,
      sort: ["activity", "sessions", "name"].includes(parsed.sort ?? "")
        ? (parsed.sort as AgentProjectSort)
        : fallback.sort,
      size: ["sm", "md", "lg"].includes(parsed.size ?? "")
        ? (parsed.size as AgentProjectCardSize)
        : parsed.density === "compact"
          ? "sm"
          : fallback.size,
    };
  } catch {
    return fallback;
  }
}

const view = reactive(loadViewState());
watch(
  view,
  () => {
    try {
      globalThis.localStorage?.setItem(VIEW_STORAGE_KEY, JSON.stringify(view));
    } catch {
      // 本地存储不可用时只影响下次打开的视图记忆。
    }
  },
  { deep: true },
);

const navigation = useAgentWorkspaceStore();
const { query } = storeToRefs(navigation);
const tasks = useAgentSessionResumeStore();

const smart = ref<AgentProjectSmartFolder>("all");
const colorFilter = ref<AgentProjectColor | "all">("all");
const stagePath = ref<string | null>(null);
const contextMenu = ref<{
  path: string;
  x: number;
  y: number;
} | null>(null);
const report = ref<AgentProjectReport | null>(null);
const reportError = ref("");
const diagnosticsOpen = ref(false);
const loading = ref(false);
const loaded = ref(false);
const lastLoadedAt = ref(0);
const progress = ref<AgentProjectProgress | null>(null);
const preferences = ref<AgentProjectPreferences | null>(null);
const preferencesLoading = ref(false);
const preferencesError = ref("");
const preferencePending = ref(0);
const now = ref(Date.now());
const selectedPath = ref<string | null>(null);
const resumeRow = ref<AgentSessionRow | null>(null);
const resumeRevision = ref("");
const resumeBusyPath = ref<string | null>(null);
const noteEditor = ref<{ path: string; name: string; note: string } | null>(null);
const noteSaving = ref(false);
const drawerQuery = ref("");
const drawerAgentKinds = ref<AgentCliKind[]>([]);

const consumerId = `agent-projects-${Math.random().toString(36).slice(2)}`;
const quickConsumerId = `agent-project-resume-${Math.random().toString(36).slice(2)}`;
let scanRequest = 0;
let quickRequest = 0;
let quickRequestId = 0;
let preferenceRequest = 0;
let disposed = false;
let clock: ReturnType<typeof globalThis.setInterval> | null = null;
let preferenceTail: Promise<unknown> = Promise.resolve();

const projectList = computed(() => report.value?.projects ?? []);
const agentFilter = computed(() => navigation.agentFilter);
const runningByPath = computed(() =>
  runningSessionsByPath(props.runtimeSnapshot.sessions),
);
const counts = computed(() => {
  const all = projectList.value;
  const visible = all.filter(
    (project) => !projectPreference(preferences.value, project.path).hidden,
  );
  const recentThreshold = now.value - 7 * 24 * 60 * 60 * 1000;
  return {
    all: visible.length,
    running: visible.filter(
      (project) =>
        projectRunningSessions(project.path, runningByPath.value).length > 0,
    ).length,
    recent: visible.filter((project) => {
      const time = project.lastActivity ? Date.parse(project.lastActivity) : 0;
      return time >= recentThreshold;
    }).length,
    hidden: all.length - visible.length,
  };
});
const visibleForSummary = computed(() =>
  projectList.value.filter(
    (project) => !projectPreference(preferences.value, project.path).hidden,
  ),
);
const notice = computed(() => {
  const current = report.value;
  if (!current?.partial) return null;
  return {
    title: "项目列表尚未完整",
    detail: "有来源或会话目录没能完整读取，当前列表只包含实际读到的内容。",
  };
});
const noticeDiagnostics = computed(() => {
  const current = report.value;
  if (!current) return [];
  return [...new Set(current.diagnostics)];
});
const visibleProjects = computed(() =>
  sortProjects(
    filterProjects(projectList.value, preferences.value, {
      query: query.value,
      smart: smart.value,
      agent: agentFilter.value ?? "all",
      color: colorFilter.value,
      runningByPath: runningByPath.value,
      now: now.value,
    }),
    view.sort,
    runningByPath.value,
  ),
);
const colorCounts = computed(() => {
  const result: Partial<Record<AgentProjectColor, number>> = {};
  for (const project of visibleForSummary.value) {
    const color = projectFolderColor(
      project,
      projectPreference(preferences.value, project.path),
    );
    result[color] = (result[color] ?? 0) + 1;
  }
  return result;
});
const agentOptions = computed(() => {
  const counts = projectAgentCounts(visibleForSummary.value);
  const options: { kind: AgentCliKind; label: string; count: number }[] = [];
  for (const agent of props.cliRuntime.agents) {
    const count = counts.get(agent.kind) ?? 0;
    if (count > 0)
      options.push({ kind: agent.kind, label: agent.label, count });
    counts.delete(agent.kind);
  }
  for (const [kind, count] of counts) {
    if (count > 0) options.push({ kind, label: kind, count });
  }
  return options.sort((left, right) => right.count - left.count);
});
const stageProject = computed(() => {
  const list = visibleProjects.value;
  if (!list.length) return null;
  return (
    list.find((project) => project.path === stagePath.value) ?? list[0]
  );
});
const stageIndex = computed(() => {
  const project = stageProject.value;
  return project
    ? visibleProjects.value.findIndex((entry) => entry.path === project.path)
    : -1;
});
const stageCards = computed(() => {
  const list = visibleProjects.value;
  const index = stageIndex.value;
  if (index < 0) return [];
  return list
    .map((project, position) => ({ project, offset: position - index }))
    .filter((entry) => Math.abs(entry.offset) <= 2);
});
const contextProject = computed(() =>
  contextMenu.value
    ? projectList.value.find(
        (project) => project.path === contextMenu.value?.path,
      ) ?? null
    : null,
);
const selectedProject = computed(
  () =>
    projectList.value.find((project) => project.path === selectedPath.value) ??
    null,
);
const selectedPreference = computed(() =>
  projectPreference(preferences.value, selectedPath.value ?? ""),
);
const drawerActive = computed(
  () => props.active && Boolean(selectedProject.value),
);
const drawerWorkspaceIds = computed(
  () => selectedProject.value?.workspaceIds ?? [],
);
// 没有工作目录 id 的项目必须按路径收紧查询；否则会话列表会退回全量来源。
const drawerWorkdir = computed(() => {
  const project = selectedProject.value;
  return project && !project.workspaceIds.length ? project.path : null;
});
const drawerSessions = reactive(
  useAgentSessions({
    active: drawerActive,
    agentKinds: drawerAgentKinds,
    query: drawerQuery,
    workspaceIds: drawerWorkspaceIds,
    explicitWorkdir: drawerWorkdir,
    pageSize: 8,
    autoContinue: false,
  }),
);
const drawerRunningSessions = computed(() =>
  selectedProject.value
    ? projectRunningSessions(selectedProject.value.path, runningByPath.value)
    : [],
);
const agentFilterLabel = computed(() => {
  const kind = agentFilter.value;
  if (!kind) return "";
  return (
    props.cliRuntime.agents.find((agent) => agent.kind === kind)?.label ?? kind
  );
});
const progressText = computed(
  () => progress.value?.message || "正在汇总项目…",
);
const progressPercent = computed(() => {
  const current = progress.value;
  if (!current || current.total <= 0) return 0;
  return Math.min(100, Math.round((current.completed / current.total) * 100));
});
const hasFilters = computed(
  () =>
    Boolean(query.value.trim()) ||
    smart.value !== "all" ||
    colorFilter.value !== "all" ||
    Boolean(agentFilter.value),
);
const syncing = computed(() => preferencePending.value > 0);
const cardSizes: AgentProjectCardSize[] = ["sm", "md", "lg"];
const sizeIndex = computed({
  get: () => Math.max(0, cardSizes.indexOf(view.size)),
  set: (value: number) => {
    view.size = cardSizes[value] ?? "md";
  },
});
const activeFilterChips = computed(() => {
  const chips: { key: string; label: string; clear: () => void }[] = [];
  if (smart.value !== "all") {
    const labels: Record<AgentProjectSmartFolder, string> = {
      all: "",
      running: "运行中",
      recent: "最近活跃",
      hidden: "已隐藏",
    };
    chips.push({
      key: "smart",
      label: labels[smart.value],
      clear: () => (smart.value = "all"),
    });
  }
  if (colorFilter.value !== "all")
    chips.push({
      key: "color",
      label: `${agentProjectColors.find((color) => color.value === colorFilter.value)?.label ?? ""}色`,
      clear: () => (colorFilter.value = "all"),
    });
  if (agentFilter.value)
    chips.push({
      key: "agent",
      label: agentFilterLabel.value,
      clear: () => navigation.selectAgent(null),
    });
  return chips;
});

function beginClock() {
  now.value = Date.now();
  if (clock !== null) return;
  clock = globalThis.setInterval(() => {
    now.value = Date.now();
  }, 60_000);
}

function stopClock() {
  if (clock === null) return;
  globalThis.clearInterval(clock);
  clock = null;
}

async function loadPreferences(force = false) {
  if (disposed || preferencesLoading.value) return;
  if (preferences.value && !force) return;
  const request = ++preferenceRequest;
  preferencesLoading.value = true;
  preferencesError.value = "";
  try {
    const result = await withTimeout(
      getAgentProjectPreferences(),
      10_000,
      "读取项目偏好超时",
    );
    if (disposed || request !== preferenceRequest) return;
    preferences.value = result;
  } catch (error) {
    if (disposed || request !== preferenceRequest) return;
    preferencesError.value = error instanceof Error ? error.message : String(error);
  } finally {
    if (request === preferenceRequest) preferencesLoading.value = false;
  }
}

async function loadReport() {
  const request = ++scanRequest;
  loading.value = true;
  reportError.value = "";
  progress.value = null;
  try {
    const result = await withTimeout(
      getAgentProjects(
        {
          consumerId,
          requestId: request,
        },
        (update) => {
          if (disposed || request !== scanRequest) return;
          const current = progress.value;
          if (
            current &&
            current.phase === update.phase &&
            update.completed < current.completed
          )
            return;
          progress.value = update;
        },
      ),
      REPORT_TIMEOUT_MS,
      "项目统计超时",
    );
    if (disposed || request !== scanRequest) return;
    report.value = result;
    loaded.value = true;
    lastLoadedAt.value = Date.now();
    if (
      selectedPath.value &&
      !result.projects.some((project) => project.path === selectedPath.value)
    )
      selectedPath.value = null;
  } catch (error) {
    // 等待超时或调用失败时通知后端停止读取；旧代次的取消是无操作。
    void cancelAgentSessionQuery({ consumerId, requestId: request }).catch(
      () => undefined,
    );
    if (disposed || request !== scanRequest) return;
    reportError.value = error instanceof Error ? error.message : String(error);
    loaded.value = true;
  } finally {
    if (request === scanRequest) loading.value = false;
  }
}

function cancelScan() {
  const request = scanRequest;
  scanRequest += 1;
  loading.value = false;
  progress.value = null;
  if (request > 0)
    void cancelAgentSessionQuery({ consumerId, requestId: request }).catch(
      () => undefined,
    );
}

async function ensureLoaded() {
  await loadPreferences();
  if (!report.value) {
    await loadReport();
    return;
  }
  if (Date.now() - lastLoadedAt.value > STALE_REPORT_MS) await loadReport();
}

function selectSmart(value: AgentProjectSmartFolder) {
  smart.value = value;
}

function clearFilters() {
  navigation.query = "";
  navigation.selectAgent(null);
  smart.value = "all";
  colorFilter.value = "all";
}

function selectAgent(kind: AgentCliKind | "all") {
  navigation.selectAgent(
    kind === "all" || agentFilter.value === kind ? null : kind,
  );
}

function selectColor(color: AgentProjectColor | "all") {
  colorFilter.value = colorFilter.value === color ? "all" : color;
}

function moveStage(delta: number) {
  const list = visibleProjects.value;
  if (!list.length) return;
  const next = Math.min(
    list.length - 1,
    Math.max(0, stageIndex.value + delta),
  );
  stagePath.value = list[next].path;
}

function openStageProject(project: AgentProject) {
  if (project.path === stageProject.value?.path) openProject(project);
  else stagePath.value = project.path;
}

let contextBound = false;

function onContextPointerDown(event: PointerEvent) {
  const target = event.target as HTMLElement | null;
  if (target?.closest(".agent-project-context")) return;
  closeContextMenu();
}

function onContextKeydown(event: KeyboardEvent) {
  if (event.key === "Escape") closeContextMenu();
}

function onContextBlur() {
  closeContextMenu();
}

function bindContextDismiss() {
  if (contextBound) return;
  contextBound = true;
  globalThis.addEventListener("pointerdown", onContextPointerDown, true);
  globalThis.addEventListener("keydown", onContextKeydown, true);
  globalThis.addEventListener("blur", onContextBlur);
}

function unbindContextDismiss() {
  if (!contextBound) return;
  contextBound = false;
  globalThis.removeEventListener("pointerdown", onContextPointerDown, true);
  globalThis.removeEventListener("keydown", onContextKeydown, true);
  globalThis.removeEventListener("blur", onContextBlur);
}

function openContextMenu(event: MouseEvent, project: AgentProject) {
  const width = 224;
  const height = 330;
  contextMenu.value = {
    path: project.path,
    x: Math.max(8, Math.min(event.clientX, globalThis.innerWidth - width - 8)),
    y: Math.max(8, Math.min(event.clientY, globalThis.innerHeight - height - 8)),
  };
  bindContextDismiss();
}

function closeContextMenu() {
  contextMenu.value = null;
  unbindContextDismiss();
}

function copyContextPath() {
  const project = contextProject.value;
  if (!project) return;
  const clipboard = navigator.clipboard;
  if (!clipboard) {
    Message.error("当前环境不支持复制路径");
    return;
  }
  void clipboard
    .writeText(project.path)
    .then(() => Message.success("已复制项目路径"))
    .catch((error) =>
      Message.error(error instanceof Error ? error.message : String(error)),
    );
  closeContextMenu();
}

function contextHide() {
  const project = contextProject.value;
  closeContextMenu();
  if (project) void toggleHidden(project, !preferenceFor(project.path).hidden);
}

function contextColor(color: AgentProjectColor) {
  const project = contextProject.value;
  closeContextMenu();
  if (project) void setColor(project, color);
}

function contextDetails() {
  const project = contextProject.value;
  closeContextMenu();
  if (project) openProject(project);
}

function contextResume() {
  const project = contextProject.value;
  closeContextMenu();
  if (project) void quickResume(project);
}

function contextSessions() {
  const project = contextProject.value;
  closeContextMenu();
  if (project) openProjectSessions(project);
}

function openProject(project: AgentProject) {
  stagePath.value = project.path;
  selectedPath.value = project.path;
  closeContextMenu();
  beginClock();
  emit("refreshRuntime");
}

function closeDrawer() {
  selectedPath.value = null;
}

function openProjectSessions(project: AgentProject) {
  if (!project.workspaceIds.length) {
    Message.info("这个项目没有可用于会话筛选的工作目录");
    return;
  }
  selectedPath.value = null;
  emit("openSessions", [...project.workspaceIds]);
}

function preferenceFor(path: string) {
  return projectPreference(preferences.value, path);
}

function handlePreferenceFailure(error: unknown) {
  if (disposed) return;
  const message = error instanceof Error ? error.message : String(error);
  Message.error(message);
  if (message.includes("其他窗口") || message.includes("格式无效"))
    void loadPreferences(true);
}

function enqueuePreferences(
  operation: () => Promise<AgentProjectPreferences>,
): Promise<AgentProjectPreferences | null> {
  preferencePending.value += 1;
  const task = preferenceTail.then(operation, operation).then((next) => {
    if (!disposed) preferences.value = next;
    return next;
  });
  preferenceTail = task
    .catch((error) => {
      handlePreferenceFailure(error);
    })
    .finally(() => {
      preferencePending.value = Math.max(0, preferencePending.value - 1);
    });
  return task.catch(() => null);
}

function updatePreference(path: string, patch: AgentProjectPreferencePatch) {
  return enqueuePreferences(async () => {
    const current = preferences.value;
    if (!current) throw new Error("项目偏好尚未加载");
    return updateAgentProjectPreference({
      expectedRevision: current.revision,
      path,
      patch,
    });
  });
}

async function toggleHidden(project: AgentProject, hidden: boolean) {
  const result = await updatePreference(project.path, { hidden });
  if (result === null) return;
  if (
    selectedPath.value === project.path &&
    (smart.value === "hidden" ? !hidden : hidden)
  )
    selectedPath.value = null;
}

async function setColor(project: AgentProject, color: AgentProjectColor | null) {
  await updatePreference(
    project.path,
    color ? { color } : { clearColor: true },
  );
}

function openNoteEditor(project: AgentProject) {
  noteEditor.value = {
    path: project.path,
    name: project.path.split(/[\\/]/).filter(Boolean).pop() || project.path,
    note: preferenceFor(project.path).note,
  };
}

async function saveNote() {
  const draft = noteEditor.value;
  if (!draft || noteSaving.value) return;
  noteSaving.value = true;
  const result = await updatePreference(draft.path, {
    note: draft.note.trim(),
  });
  noteSaving.value = false;
  if (result !== null) noteEditor.value = null;
}

function resumeFromRow(row: AgentSessionRow) {
  if (!row.session.canResume) {
    Message.info(row.resumeReason || "这个会话不可继续");
    return;
  }
  if (tasks.isReserved(row.sessionRef)) {
    Message.info("这个会话正在启动");
    return;
  }
  const revision = drawerSessions.scope?.revision;
  if (!revision) {
    Message.info("会话范围尚未读取完成");
    return;
  }
  resumeRevision.value = revision;
  resumeRow.value = row;
}

async function quickResume(project: AgentProject) {
  const running = projectRunningSessions(project.path, runningByPath.value);
  const terminal = running.find((session) => session.actions.canActivateTerminal);
  if (terminal) {
    emit("activateRuntime", terminal);
    return;
  }
  if (resumeBusyPath.value) return;
  const request = ++quickRequest;
  resumeBusyPath.value = project.path;
  try {
    const scope = await withTimeout(
      getAgentSessionScope(project.workspaceIds.length ? null : project.path),
      15_000,
      "读取会话来源超时",
    );
    if (disposed || request !== quickRequest) return;
    const workspaceIds = project.workspaceIds.length
      ? [...project.workspaceIds]
      : scope.workspaces.map((workspace) => workspace.id);
    const page = await withTimeout(
      queryAgentSessions({
        consumerId: quickConsumerId,
        requestId: ++quickRequestId,
        scopeRevision: scope.revision,
        agentKinds: [],
        runtimeScope: null,
        workspaceIds,
        roleFilter: "all",
        query: "",
        pageSize: 12,
        cursor: null,
      }),
      65_000,
      "读取会话超时",
    );
    if (disposed || request !== quickRequest) return;
    const row = latestResumableSession(page.items);
    if (!row) {
      Message.info("这个项目没有可继续的会话");
      return;
    }
    if (tasks.isReserved(row.sessionRef)) {
      Message.info("这个会话正在启动");
      return;
    }
    resumeRevision.value = scope.revision;
    resumeRow.value = row;
  } catch (error) {
    if (disposed || request !== quickRequest) return;
    Message.error(error instanceof Error ? error.message : String(error));
  } finally {
    if (request === quickRequest) resumeBusyPath.value = null;
  }
}

function resumeLatestFromDrawer() {
  const project = selectedProject.value;
  if (!project) return;
  const row = latestResumableSession(drawerSessions.rows);
  if (row) resumeFromRow(row);
  else void quickResume(project);
}

function setSelectedColor(color: AgentProjectColor | null) {
  if (selectedProject.value) void setColor(selectedProject.value, color);
}

function setSelectedHidden(hidden: boolean) {
  if (selectedProject.value) void toggleHidden(selectedProject.value, hidden);
}

function editSelectedNote() {
  if (selectedProject.value) openNoteEditor(selectedProject.value);
}

watch(
  () => props.active,
  (active) => {
    if (disposed) return;
    if (active) {
      beginClock();
      void ensureLoaded();
    } else {
      stopClock();
      // 抽屉和弹窗会被 Teleport 到 body，页面隐藏后必须主动关闭，否则会
      // 覆盖其他工作台页面。
      selectedPath.value = null;
      noteEditor.value = null;
      resumeRow.value = null;
      resumeBusyPath.value = null;
      closeContextMenu();
      if (loading.value) cancelScan();
      if (quickRequest > 0) {
        quickRequest += 1;
        void cancelAgentSessionQuery({
          consumerId: quickConsumerId,
          requestId: quickRequestId,
        }).catch(() => undefined);
      }
    }
  },
  { immediate: true },
);

onBeforeUnmount(() => {
  disposed = true;
  stopClock();
  closeContextMenu();
  if (loading.value) cancelScan();
  quickRequest += 1;
  if (resumeBusyPath.value)
    void cancelAgentSessionQuery({
      consumerId: quickConsumerId,
      requestId: quickRequestId,
    }).catch(() => undefined);
  noteEditor.value = null;
  resumeRow.value = null;
});
</script>

<template>
  <section class="agent-project-panel agent-board" aria-label="项目">
    <div class="agent-project-studio-bar">
      <div class="agent-project-studio-controls">
        <a-select v-model="view.sort" size="small" class="agent-project-sort-select" aria-label="项目排序">
          <a-option value="activity">最近活跃</a-option>
          <a-option value="sessions">会话最多</a-option>
          <a-option value="name">名称</a-option>
        </a-select>
        <span class="agent-project-result-count">{{ visibleProjects.length }} 个项目</span>
      </div>
      <div class="agent-project-studio-actions">
        <div v-if="view.mode === 'wall'" class="agent-project-size">
          <span>大小</span>
          <a-slider
            v-model="sizeIndex"
            :min="0"
            :max="2"
            :step="1"
            :show-tooltip="false"
            aria-label="文件夹大小"
          />
        </div>
        <div class="agent-project-view-switch" role="group" aria-label="项目视图">
          <a-tooltip content="文件夹墙">
            <button type="button" :aria-pressed="view.mode === 'wall'" aria-label="文件夹墙" @click="view.mode = 'wall'"><LayoutGrid :size="15" /></button>
          </a-tooltip>
          <a-tooltip content="紧凑列表">
            <button type="button" :aria-pressed="view.mode === 'list'" aria-label="紧凑列表" @click="view.mode = 'list'"><List :size="15" /></button>
          </a-tooltip>
          <a-tooltip content="舞台浏览">
            <button type="button" :aria-pressed="view.mode === 'stage'" aria-label="舞台浏览" @click="view.mode = 'stage'"><GalleryHorizontalEnd :size="15" /></button>
          </a-tooltip>
        </div>
        <button
          type="button"
          class="agent-project-scan"
          :disabled="loading"
          aria-label="重新扫描项目"
          @click="loadReport()"
        >
          <RefreshCw :size="14" :class="{ 'is-spinning': loading }" />
          重新扫描
        </button>
      </div>
    </div>

    <div v-if="activeFilterChips.length" class="agent-project-active-filters">
      <button
        v-for="chip in activeFilterChips"
        :key="chip.key"
        type="button"
        class="agent-project-filter-chip"
        :title="`取消筛选：${chip.label}`"
        @click="chip.clear"
      >
        {{ chip.label }}<X :size="10" />
      </button>
      <button type="button" class="agent-project-clear" @click="clearFilters">清除全部</button>
    </div>

    <div v-if="notice" class="agent-project-notices" role="status">
      <div class="agent-project-notice-main">
        <span class="agent-project-notice-mark" aria-hidden="true"><AlertTriangle :size="13" /></span>
        <div class="agent-project-notice-copy">
          <strong>{{ notice.title }}</strong>
          <span>{{ notice.detail }}</span>
        </div>
        <div class="agent-project-notice-actions">
          <button
            v-if="noticeDiagnostics.length"
            type="button"
            class="agent-project-clear"
            @click="diagnosticsOpen = !diagnosticsOpen"
          >
            {{ diagnosticsOpen ? "收起说明" : `读取说明（${noticeDiagnostics.length}）` }}
          </button>
        </div>
      </div>
      <ul v-if="diagnosticsOpen" class="agent-project-notice-list">
        <li v-for="item in noticeDiagnostics" :key="item">{{ item }}</li>
      </ul>
    </div>
    <p v-if="preferencesError" class="agent-project-warning" role="alert">
      {{ preferencesError }}
      <a-button type="text" size="mini" @click="loadPreferences(true)">重新读取偏好</a-button>
    </p>
    <p v-if="reportError" class="agent-project-error" role="alert">
      {{ reportError }}
      <a-button type="text" size="mini" @click="loadReport()">重试</a-button>
    </p>

    <div class="agent-project-body">
      <AgentProjectSidebar
        :smart="smart"
        :counts="counts"
        :agent-filter="agentFilter ?? 'all'"
        :agent-options="agentOptions"
        :color-filter="colorFilter"
        :color-counts="colorCounts"
        :syncing="syncing"
        @select-smart="selectSmart"
        @select-agent="selectAgent"
        @select-color="selectColor"
      />
      <main class="agent-project-content" :class="{ 'is-loading': loading }">
        <div v-if="loading && report" class="agent-project-progress is-inline" role="status">
          <span>{{ progressText }}</span>
          <span v-if="progress && progress.total > 0">{{ progressPercent }}%</span>
          <div v-if="progress && progress.total > 0" class="agent-project-progress-track"><i :style="{ width: `${progressPercent}%` }" /></div>
        </div>

        <template v-if="!report && loading">
          <div class="agent-project-scanning" role="status">
            <div class="agent-project-scanning-visual" aria-hidden="true">
              <span class="agent-project-scanning-glow" />
              <span class="agent-project-scanning-folder"><FolderOpen :size="42" /></span>
              <span class="agent-project-scanning-badge">{{ progressPercent }}%</span>
            </div>
            <strong>正在整理你的项目</strong>
            <p>{{ progressText }}</p>
            <div class="agent-project-scanning-track" aria-hidden="true">
              <i :style="{ width: `${Math.max(4, progressPercent)}%` }" />
            </div>
            <div class="agent-project-scanning-skeleton" aria-hidden="true">
              <span v-for="index in 6" :key="index" />
            </div>
          </div>
        </template>

        <template v-else-if="visibleProjects.length">
          <div
            v-if="view.mode === 'stage'"
            class="agent-project-stage"
            tabindex="0"
            @keydown.left.prevent="moveStage(-1)"
            @keydown.right.prevent="moveStage(1)"
          >
            <div class="agent-project-stage-rail">
              <AgentProjectCard
                v-for="entry in stageCards"
                :key="entry.project.path"
                :project="entry.project"
                :preference="preferenceFor(entry.project.path)"
                mode="stage"
                size="lg"
                :offset="entry.offset"
                :selected="selectedPath === entry.project.path"
                :running-sessions="projectRunningSessions(entry.project.path, runningByPath)"
                :now="now"
                :busy="resumeBusyPath === entry.project.path"
                :activating-id="activatingId"
                @open="openStageProject"
                @resume="quickResume"
                @context-menu="openContextMenu"
              />
            </div>
            <div v-if="stageProject" class="agent-project-stage-caption">
              <strong>{{ projectName(stageProject.path) }}</strong>
              <span>{{ stageProject.sessions }} 个会话 · {{ projectRelativeTime(stageProject.lastActivity, now) }}</span>
              <span class="agent-project-stage-path">{{ stageProject.path }}</span>
            </div>
            <div v-if="stageProject" class="agent-project-stage-controls">
              <button type="button" :disabled="stageIndex <= 0" aria-label="上一个项目" @click="moveStage(-1)">
                <ChevronLeft :size="16" />
              </button>
              <span>{{ stageIndex + 1 }} / {{ visibleProjects.length }}</span>
              <button type="button" :disabled="stageIndex >= visibleProjects.length - 1" aria-label="下一个项目" @click="moveStage(1)">
                <ChevronRight :size="16" />
              </button>
              <a-button type="primary" @click="openProject(stageProject)">打开项目</a-button>
            </div>
          </div>

          <template v-else>
            <div v-if="view.mode === 'list'" class="agent-project-list-head" aria-hidden="true">
              <span></span>
              <span>项目</span>
              <span>Agent</span>
              <span class="is-end">会话</span>
              <span class="is-end">最近</span>
              <span></span>
            </div>
            <div
              class="agent-project-grid"
              :class="[`is-${view.mode}`, `is-size-${view.size}`]"
            >
              <AgentProjectCard
                v-for="project in visibleProjects"
                :key="project.path"
                :project="project"
                :preference="preferenceFor(project.path)"
                :mode="view.mode"
                :size="view.size"
                :selected="selectedPath === project.path"
                :running-sessions="projectRunningSessions(project.path, runningByPath)"
                :now="now"
                :busy="resumeBusyPath === project.path"
                :activating-id="activatingId"
                @open="openProject"
                @resume="quickResume"
                @context-menu="openContextMenu"
              />
            </div>
          </template>
        </template>

        <div v-else-if="!loading" class="agent-project-empty">
          <span class="agent-project-empty-icon">
            <SearchX v-if="hasFilters" :size="28" />
            <FolderOpen v-else :size="28" />
          </span>
          <strong>{{ hasFilters ? "没有符合筛选的项目" : "还没有扫描到项目" }}</strong>
          <p v-if="hasFilters">调整搜索、Agent 或颜色后重试。</p>
          <p v-else>在任意 Agent CLI 中打开一个工作目录并开始会话，项目会自动出现在这里。</p>
          <a-button v-if="hasFilters" size="small" @click="clearFilters">清除筛选</a-button>
          <a-button v-else size="small" :loading="loading" @click="loadReport()">重新扫描</a-button>
        </div>

        <footer v-if="report" class="agent-project-footer">
          <span>{{ report.sessions }} 个原生会话 · {{ report.undatedSessions }} 个缺少时间</span>
          <span v-if="report.partial">读取未完整</span>
        </footer>
      </main>
    </div>

    <AgentProjectDetail
      :visible="Boolean(selectedProject)"
      :project="selectedProject"
      :preference="selectedPreference"
      :running-sessions="drawerRunningSessions"
      :rows="drawerSessions.rows"
      :sessions-loading="drawerSessions.loading"
      :sessions-error="drawerSessions.error"
      :has-more="drawerSessions.hasMore"
      :loading-more="drawerSessions.loadingMore"
      :now="now"
      :activating-id="activatingId"
      @close="closeDrawer"
      @resume="resumeFromRow"
      @resume-latest="resumeLatestFromDrawer"
      @open-sessions="selectedProject && openProjectSessions(selectedProject)"
      @set-hidden="setSelectedHidden"
      @set-color="setSelectedColor"
      @edit-note="editSelectedNote"
      @activate-runtime="emit('activateRuntime', $event)"
      @load-more="drawerSessions.loadMore"
      @refresh-sessions="drawerSessions.refresh"
    />

    <AgentSessionResumeModal
      :visible="Boolean(resumeRow)"
      :row="resumeRow"
      :scope-revision="resumeRevision"
      :providers="providers"
      :installations="installations"
      :agents="cliRuntime.agents"
      @close="resumeRow = null"
    />

    <a-modal
      :visible="Boolean(noteEditor)"
      width="min(520px, calc(100vw - 32px))"
      modal-class="surface-modal"
      :footer="false"
      closable
      mask-closable
      esc-to-close
      unmount-on-close
      @cancel="noteEditor = null"
    >
      <template #title>项目备注</template>
      <div v-if="noteEditor" class="agent-project-editor">
        <p class="agent-project-editor-subject">{{ noteEditor.name }}</p>
        <a-textarea
          v-model="noteEditor.note"
          :max-length="2000"
          :auto-size="{ minRows: 5, maxRows: 10 }"
          placeholder="记录项目用途、当前阶段或下一步…"
          show-word-limit
        />
        <div class="agent-project-editor-actions">
          <a-button @click="noteEditor = null">取消</a-button>
          <a-button type="primary" :loading="noteSaving" @click="saveNote">保存备注</a-button>
        </div>
      </div>
    </a-modal>

    <div
      v-if="contextMenu && contextProject"
      class="agent-project-context"
      :style="{ left: `${contextMenu.x}px`, top: `${contextMenu.y}px` }"
      role="menu"
      aria-label="项目操作"
      @contextmenu.prevent
    >
      <div class="agent-project-context-head">
        <span class="agent-project-context-kind" aria-hidden="true">
          <Folder :size="13" fill="currentColor" :stroke-width="0.9" />
        </span>
        <strong>{{ projectName(contextProject.path) }}</strong>
      </div>
      <button type="button" role="menuitem" @click="contextResume">
        <Play :size="14" />继续最近会话
      </button>
      <button type="button" role="menuitem" @click="contextDetails">
        <FolderOpen :size="14" />打开项目详情
      </button>
      <button type="button" role="menuitem" @click="contextSessions">
        <MessageSquare :size="14" />在会话页查看
      </button>
      <button type="button" role="menuitem" @click="copyContextPath">
        <Copy :size="14" />复制项目路径
      </button>
      <div class="agent-project-context-colors">
        <span>颜色</span>
        <div class="agent-project-context-swatches">
          <button
            v-for="color in agentProjectColors"
            :key="color.value"
            type="button"
            class="agent-project-context-swatch"
            :class="{ 'is-active': preferenceFor(contextProject.path).color === color.value }"
            :style="{ '--swatch-color': agentProjectColorHex[color.value] }"
            :aria-label="`${color.label}色`"
            :title="`${color.label}色`"
            @click="contextColor(color.value)"
          >
            <Check v-if="preferenceFor(contextProject.path).color === color.value" :size="9" />
          </button>
        </div>
      </div>
      <span class="agent-project-context-sep" aria-hidden="true" />
      <button type="button" role="menuitem" @click="contextHide">
        <EyeOff :size="14" />{{ preferenceFor(contextProject.path).hidden ? "取消隐藏" : "隐藏项目" }}
      </button>
    </div>
  </section>
</template>
