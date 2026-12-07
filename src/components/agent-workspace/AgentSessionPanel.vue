<script setup lang="ts">
import {
  computed,
  onMounted,
  reactive,
  ref,
  shallowRef,
  watch,
  type Component,
} from "vue";
import { storeToRefs } from "pinia";
import {
  ChartColumn,
  ChevronDown,
  CircleAlert,
  CircleHelp,
  FolderGit2,
  Layers,
  MessagesSquare,
  MessageSquare,
  RefreshCw,
  Users,
  X,
} from "@lucide/vue";
import { getAgentProjectPreferences } from "../../api/agent-projects";
import { useAgentSessions } from "../../composables/useAgentSessions";
import { useAgentWorkspaceStore } from "../../stores/agent-workspace";
import { useAgentSessionResumeStore } from "../../stores/agent-session-resume";
import type { AgentProjectColor, AgentProjectPreferences } from "../../stores/agent-project-preference-types";
import type {
  AgentCliKind,
  AgentInstallation,
  AgentRuntimeSession,
  AgentRuntimeSnapshot,
  CliRuntimeSnapshot,
  Provider,
  TemporaryCliLaunchContext,
} from "../../stores/provider-types";
import type {
  AgentSessionCount,
  AgentSessionRoleFilter,
  AgentSessionRow,
  AgentSessionSourceState,
} from "../../stores/agent-session-types";
import type { SessionListPosition } from "../../stores/session-reader-types";
import {
  agentProjectColorHex,
  defaultProjectColor,
  normalizeProjectPath,
  projectName,
} from "../../utils/agent-project-display";
import { agentSessionSourceLabels } from "../../utils/agent-session-display";
import AgentCliIcon from "../AgentCliIcon.vue";
import AgentSessionList from "./AgentSessionList.vue";
import AgentSessionResumeModal from "./AgentSessionResumeModal.vue";
import AgentSessionRelocationModal from './AgentSessionRelocationModal.vue';
import AgentWorkspaceIcon from "./AgentWorkspaceIcon.vue";
import AgentRuntimeList from "../AgentRuntimeList.vue";
import SessionReader from "./SessionReader.vue";
import UsageReconciliationModal from "./UsageReconciliationModal.vue";
import AgentHandoffModal from "./AgentHandoffModal.vue";

const props = defineProps<{
  active: boolean;
  providers: Provider[];
  installations: AgentInstallation[];
  cliRuntime: CliRuntimeSnapshot;
  detectedKinds?: ReadonlySet<AgentCliKind>;
  runtimeSnapshot: AgentRuntimeSnapshot;
  runtimeSessions: AgentRuntimeSession[];
  runtimeLoading: boolean;
  activatingId: string | null;
}>();
const emit = defineEmits<{
  refreshRuntime: [];
  activateRuntime: [session: AgentRuntimeSession];
  launch: [provider: Provider, cliKind: AgentCliKind, context?: TemporaryCliLaunchContext];
  openProjects: [];
}>();
const navigation = useAgentWorkspaceStore();
const { sessionHistoryQuery: query, sessionEnvironment } = storeToRefs(navigation);
const tasks = useAgentSessionResumeStore();
const historyActive = computed(
  () =>
    props.active &&
    navigation.page === "sessions" &&
    navigation.sessionView === "history",
);
const selectedAgentKinds = computed<AgentCliKind[]>(() =>
  navigation.sessionAgentFilter ? [navigation.sessionAgentFilter] : [],
);
const workspaceIds = computed(() => navigation.sessionWorkspaceFilter);
const history = reactive(
  useAgentSessions({
    active: historyActive,
    agentKinds: selectedAgentKinds,
    runtimeScope: sessionEnvironment,
    query,
    workspaceIds,
    initialRoleFilter: navigation.sessionRoleFilter,
  }),
);
const resumeRow = ref<AgentSessionRow | null>(null);
const relocationRow = ref<AgentSessionRow | null>(null);
const usageVisible = ref(false);
const relocationRevision = ref('');
function openRelocation(row: AgentSessionRow) { if (!history.scope) return; relocationRevision.value = history.scope.revision; relocationRow.value = row; }
const handoffRow = ref<AgentSessionRow | null>(null);
const handoffRevision = ref("");
function openHandoff(row: AgentSessionRow) {
  if (!history.scope) return;
  handoffRevision.value = history.scope.revision;
  handoffRow.value = row;
}
function launchFromHandoff(
  provider: Provider,
  cliKind: AgentCliKind,
  context?: TemporaryCliLaunchContext,
) {
  handoffRow.value = null;
  emit("launch", provider, cliKind, context);
}
const listPosition = shallowRef<SessionListPosition | null>(null);
const listPositionKey = computed(() =>
  JSON.stringify([
    history.scope?.revision,
    navigation.sessionAgentFilter,
    navigation.sessionEnvironment,
    navigation.sessionWorkspaceFilter,
    history.roleFilter,
    query.value.trim(),
  ]),
);
const environments = computed(() => [...new Map((history.scope?.sources ?? []).map((source) => [JSON.stringify(source.runtimeScope), { value: JSON.stringify(source.runtimeScope), label: source.label, scope: source.runtimeScope }])).values()]);
const environmentValue = computed({ get: () => sessionEnvironment.value ? JSON.stringify(sessionEnvironment.value) : "", set: (value: string) => { sessionEnvironment.value = environments.value.find((entry) => entry.value === value)?.scope ?? null; navigation.selectSessionWorkspace([]); } });
// 环境来源消失后（例如 WSL 发行版被移除），旧筛选会让下拉框显示不在
// 选项里的值，查询也永远为空；和项目筛选一样自动回到全部环境。
watch(environments, (options) => {
  if (!history.scope || !navigation.sessionEnvironment) return;
  const selected = JSON.stringify(navigation.sessionEnvironment);
  if (!options.some((option) => option.value === selected)) {
    sessionEnvironment.value = null;
    navigation.selectSessionWorkspace([]);
  }
});
/// 工作目录来自原生会话范围；已加载行可以补上范围刷新时暂时缺失的目录。
const workspaceOptions = computed(() => {
  const byId = new Map(
    (history.scope?.workspaces ?? []).map((workspace) => [workspace.id, workspace]),
  );
  for (const row of history.rows) {
    // 原生记录里的空白 cwd 不能当成项目：归一化后没有路径，会在筛选栏
    // 变成一个打不开的“未命名项目”。
    if (
      !byId.has(row.workspaceId) &&
      row.session.workdir &&
      normalizeProjectPath(row.session.workdir)
    ) {
      byId.set(row.workspaceId, {
        id: row.workspaceId,
        path: row.session.workdir,
        exists: true,
        isHome: false,
      });
    }
  }
  return [...byId.values()].sort(
    (left, right) =>
      Number(right.isHome) - Number(left.isHome) ||
      left.path.localeCompare(right.path),
  );
});
const selectedWorkspaceIds = computed(
  () => new Set(navigation.sessionWorkspaceFilter),
);
const hasWorkspaceFilter = computed(
  () => navigation.sessionWorkspaceFilter.length > 0,
);
function workspaceLabel(workspace: { isHome: boolean; path: string }) {
  if (workspace.isHome) return "主目录";
  const name = projectName(workspace.path);
  return name === "未命名项目"
    ? normalizeProjectPath(workspace.path) || name
    : name;
}
function parentFolderName(path: string) {
  const normalized = normalizeProjectPath(path);
  const parent = normalized.slice(0, Math.max(0, normalized.lastIndexOf("/")));
  return parent.slice(parent.lastIndexOf("/") + 1);
}
// 不同目录可能同名；筛选栏只显示末级目录名，重名时补上级目录区分。
const workspaceRailOptions = computed(() => {
  const options = workspaceOptions.value.map((workspace) => ({
    workspace,
    label: workspaceLabel(workspace),
  }));
  const duplicates = new Map<string, number>();
  for (const option of options)
    duplicates.set(option.label, (duplicates.get(option.label) ?? 0) + 1);
  return options.map((option) =>
    (duplicates.get(option.label) ?? 0) > 1
      ? {
          ...option,
          label: `${parentFolderName(option.workspace.path)}/${option.label}`,
        }
      : option,
  );
});
const roleOptions: { value: AgentSessionRoleFilter; label: string; icon: Component }[] = [
  { value: "all", label: "全部会话", icon: MessagesSquare },
  { value: "main", label: "主会话", icon: MessageSquare },
  { value: "subagent", label: "子 Agent 会话", icon: Users },
];
// 查询开始会先清空 agentCounts；保留上一次结果，避免筛选栏在每次检索时
// 整组消失再出现。计数只随角色、环境、项目和搜索条件失效；切换 Agent
// 时各 Agent 的总数不变，继续沿用上一轮结果，侧栏不会突然只剩当前 Agent。
const lastAgentCounts = shallowRef<AgentSessionCount[]>([]);
const countContextKey = computed(() =>
  JSON.stringify([
    history.roleFilter,
    navigation.sessionEnvironment,
    navigation.sessionWorkspaceFilter,
    query.value.trim(),
  ]),
);
watch(
  countContextKey,
  () => {
    lastAgentCounts.value = [];
  },
  { flush: "sync" },
);
watch(
  () => history.agentCounts,
  (counts) => {
    if (!counts.length) return;
    const merged = new Map(
      lastAgentCounts.value.map((count) => [count.agentKind, count]),
    );
    for (const count of counts) merged.set(count.agentKind, count);
    lastAgentCounts.value = [...merged.values()];
  },
  { immediate: true },
);
const agentOptions = computed(() => {
  const counts = new Map(
    lastAgentCounts.value.map((count) => [
      count.agentKind,
      count.total ?? count.loadedCount,
    ]),
  );
  const options = new Map<
    AgentCliKind,
    { kind: AgentCliKind; label: string; count: number | null; detected: boolean; index: number }
  >();
  let orderIndex = 0;
  for (const agent of props.cliRuntime.agents) {
    if (!agent.capabilities.sessionHistory) continue;
    options.set(agent.kind, {
      kind: agent.kind,
      label: agent.label,
      count: counts.get(agent.kind) ?? null,
      detected: Boolean(props.detectedKinds?.has(agent.kind)),
      index: orderIndex++,
    });
  }
  // 原生来源可能仍保留已卸载 Agent 的会话；没有运行时描述时退回 kind。
  for (const count of lastAgentCounts.value) {
    if (options.has(count.agentKind)) continue;
    options.set(count.agentKind, {
      kind: count.agentKind,
      label: count.agentKind,
      count: count.total ?? count.loadedCount,
      detected: Boolean(props.detectedKinds?.has(count.agentKind)),
      index: orderIndex++,
    });
  }
  // 没有计数时：首批结果回来前先保留选项避免闪动；已选了某个 Agent
  // 时也要保留其余 Agent，否则筛选栏会只剩当前项，无法直接切换。
  const showUnknown =
    Boolean(navigation.sessionAgentFilter) ||
    lastAgentCounts.value.length === 0;
  return [...options.values()]
    .filter((option) =>
      option.count === null
        ? showUnknown
        : option.count > 0 || navigation.sessionAgentFilter === option.kind,
    )
    .sort((left, right) => {
      const leftCount = left.count ?? 0;
      const rightCount = right.count ?? 0;
      return (
        Number(rightCount > 0) - Number(leftCount > 0)
        || rightCount - leftCount
        || Number(right.detected) - Number(left.detected)
        || left.index - right.index
      );
    });
});
// 会话列表只加载项目颜色偏好；项目名和默认色仍由共享工具函数决定，
// 与项目墙保持同一套配色真源。
const projectPreferences = shallowRef<AgentProjectPreferences | null>(null);
const explicitProjectColors = computed(() => {
  const colors = new Map<string, AgentProjectColor>();
  for (const [path, preference] of Object.entries(
    projectPreferences.value?.projects ?? {},
  )) {
    if (preference.color) colors.set(normalizeProjectPath(path), preference.color);
  }
  return colors;
});
async function loadProjectPreferences() {
  try {
    projectPreferences.value = await getAgentProjectPreferences();
  } catch {
    projectPreferences.value = null;
  }
}
function projectAccent(path: string | null | undefined) {
  if (!path) return null;
  const color =
    explicitProjectColors.value.get(normalizeProjectPath(path)) ??
    defaultProjectColor(path);
  return agentProjectColorHex[color];
}
// 范围刷新后项目可能已被删除或不再出现；悬空的项目筛选会让列表永远为空。
watch(workspaceOptions, (options) => {
  if (!history.scope) return;
  if (
    navigation.sessionWorkspaceFilter.some(
      (id) => !options.some((option) => option.id === id),
    )
  )
    navigation.selectSessionWorkspace([]);
});
const resumeRevision = ref("");
const issueSources = computed(() =>
  history.sourceStates.filter((source) =>
    ["partial", "unavailable", "unsupported"].includes(source.state),
  ),
);
const sourceReadSummary = computed(() => {
  if (history.cancelled) return "读取已暂停，已找到的会话仍可查看";
  if (issueSources.value.length)
    return `${issueSources.value.length} 个来源有读取问题${history.scanPending ? "，其余继续读取" : "，已保留可读会话"}`;
  return history.scanPending
    ? "正在继续检索，结果会自动补充"
    : "本次来源读取完成";
});
const hasSearchFilters = computed(
  () =>
    Boolean(query.value.trim()) ||
    history.roleFilter !== "all" ||
    navigation.sessionWorkspaceFilter.length > 0,
);
// 空结果可能来自搜索、角色/项目筛选或 Agent 筛选；只写“暂无可展示的
// 原生会话”会让用户以为本地没有会话，而不是条件太窄。
const emptyMessage = computed(() => {
  if (history.cancelled) return "读取已取消，可以继续读取";
  if (history.scanPending) return "正在检索会话正文，找到后会自动显示";
  if (history.incomplete) return "本次未读取到可展示会话，请查看来源状态";
  if (query.value.trim()) return "没有匹配的会话";
  if (hasSearchFilters.value || navigation.sessionAgentFilter)
    return "没有符合筛选条件的会话";
  return "暂无可展示的原生会话";
});
const detailRuntime = computed(() =>
  props.runtimeSnapshot.sessions.filter((session) =>
    history.detailRow?.runtimeIds.includes(session.runtimeId),
  ),
);
function sourceLabel(state: AgentSessionSourceState) {
  const source = history.scope?.sources.find(
    (candidate) => candidate.id === state.sourceId,
  );
  const agent = props.cliRuntime.agents.find(
    (candidate) => candidate.kind === source?.agentKind,
  );
  const workspace = history.scope?.workspaces.find(
    (candidate) => candidate.id === state.workspaceId,
  );
  return `${source?.label || "本机"} · ${agent?.label || source?.agentKind || "原生来源"} · ${workspace?.path || (state.workspaceId === null ? "全部目录" : "未记录目录")}`;
}
function openResume(row: AgentSessionRow) {
  if (
    !row.session.canResume ||
    !history.scope ||
    tasks.isReserved(row.sessionRef)
  )
    return;
  history.closeDetail();
  resumeRevision.value = history.scope.revision;
  resumeRow.value = row;
}
function refresh() {
  emit("refreshRuntime");
  if (historyActive.value) return history.refresh();
}
function clearSearchFilters() {
  query.value = "";
  history.roleFilter = "all";
  navigation.selectSessionWorkspace([]);
}
function filterWorkspace(workspaceId: string) {
  if (!workspaceId) return;
  navigation.selectSessionWorkspace([workspaceId]);
}
watch(
  [
    historyActive,
    () => navigation.sessionAgentFilter,
    () => navigation.sessionEnvironment,
    () => navigation.sessionWorkspaceFilter,
    query,
    () => history.roleFilter,
    () => history.scope?.revision,
  ],
  () => {
    resumeRow.value = null;
    relocationRow.value = null;
    handoffRow.value = null;
  },
  { flush: "sync" },
);
watch(
  () => navigation.sessionRoleFilter,
  (role) => { history.roleFilter = role; },
);
watch(
  () => history.roleFilter,
  (role) => { navigation.sessionRoleFilter = role; },
  { flush: "sync" },
);
// 项目墙可能刚改过颜色；每次进入历史会话都重新读取，让列表和项目页一致。
watch(
  historyActive,
  (active) => {
    if (active) void loadProjectPreferences();
  },
  { immediate: true },
);
onMounted(() => {
  void tasks.recover();
  emit("refreshRuntime");
});
defineExpose({ refresh });
</script>

<template>
  <section class="agent-session-panel agent-board" aria-label="Agent 会话">
    <header class="agent-session-toolbar">
      <div class="agent-session-tabs" role="group" aria-label="会话视图">
        <button
          type="button"
          :aria-pressed="navigation.sessionView === 'history'"
          @click="navigation.selectSessionView('history')"
        >
          <AgentWorkspaceIcon page="history" :size="15" />历史会话
        </button>
        <button
          type="button"
          :aria-pressed="navigation.sessionView === 'active'"
          @click="navigation.selectSessionView('active')"
        >
          <AgentWorkspaceIcon page="activeSessions" :size="15" />活动会话
        </button>
      </div>
      <a-tooltip
        v-if="navigation.sessionView === 'active'"
        content="显示活动及状态未知的会话；活动数量只统计已确认的会话。"
        :trigger="['hover', 'focus']"
        ><button
          type="button"
          class="agent-catalog-icon-action"
          aria-label="活动状态说明"
        >
          <CircleHelp :size="15" /></button
      ></a-tooltip>
      <div class="agent-inline-actions">
        <a-button
          v-if="navigation.sessionView === 'history'"
          size="small"
          @click="emit('openProjects')"
          ><template #icon><FolderGit2 :size="14" /></template>项目视图</a-button
        ><a-button size="small" @click="usageVisible = true"
          ><template #icon><ChartColumn :size="14" /></template>用量对账</a-button
        ><a-button
          v-if="navigation.sessionView === 'history'"
          size="small"
          :loading="history.busy"
          aria-label="刷新会话"
          @click="refresh"
          ><template #icon><RefreshCw :size="14" /></template>刷新</a-button
        ><a-button
          v-if="historyActive && (history.busy || history.scanPending)"
          size="small"
          @click="history.cancel"
          >取消读取</a-button
        >
      </div>
    </header>
    <div
      v-if="historyActive"
      class="agent-session-workbench"
      :class="{ 'is-reading': history.detailVisible }"
    >
      <aside class="agent-session-rail" aria-label="会话筛选">
        <section class="agent-session-rail-group">
          <span class="agent-session-rail-title">会话</span>
          <button
            v-for="option in roleOptions"
            :key="option.value"
            type="button"
            class="agent-session-rail-row"
            :class="{ 'is-active': history.roleFilter === option.value }"
            :aria-pressed="history.roleFilter === option.value"
            @click="history.roleFilter = option.value"
          >
            <span class="agent-session-rail-icon"
              ><component :is="option.icon" :size="14"
            /></span>
            <span>{{ option.label }}</span>
          </button>
        </section>
        <section v-if="agentOptions.length" class="agent-session-rail-group">
          <span class="agent-session-rail-title">Agent</span>
          <button
            type="button"
            class="agent-session-rail-row"
            :class="{ 'is-active': !navigation.sessionAgentFilter }"
            :aria-pressed="!navigation.sessionAgentFilter"
            @click="navigation.selectAgent(null)"
          >
            <span class="agent-session-rail-icon"><Layers :size="14" /></span>
            <span>全部 Agent</span>
          </button>
          <button
            v-for="option in agentOptions"
            :key="option.kind"
            type="button"
            class="agent-session-rail-row"
            :class="{
              'is-active': navigation.sessionAgentFilter === option.kind,
              'is-muted': Boolean(detectedKinds?.size) && !option.detected && !(option.count && option.count > 0),
            }"
            :aria-pressed="navigation.sessionAgentFilter === option.kind"
            @click="navigation.selectAgent(option.kind)"
          >
            <span class="agent-session-rail-icon is-agent"
              ><AgentCliIcon :kind="option.kind" :size="14"
            /></span>
            <span>{{ option.label }}</span>
            <em v-if="option.count !== null">{{ option.count }}</em>
          </button>
        </section>
        <section v-if="workspaceOptions.length" class="agent-session-rail-group">
          <span class="agent-session-rail-title">项目</span>
          <button
            type="button"
            class="agent-session-rail-row"
            :class="{ 'is-active': !hasWorkspaceFilter }"
            :aria-pressed="!hasWorkspaceFilter"
            @click="navigation.selectSessionWorkspace([])"
          >
            <span class="agent-session-rail-icon"><Layers :size="14" /></span>
            <span>全部项目</span>
          </button>
          <button
            v-for="option in workspaceRailOptions"
            :key="option.workspace.id"
            type="button"
            class="agent-session-rail-row"
            :class="{ 'is-active': selectedWorkspaceIds.has(option.workspace.id) }"
            :aria-pressed="selectedWorkspaceIds.has(option.workspace.id)"
            :title="option.workspace.path"
            @click="filterWorkspace(option.workspace.id)"
          >
            <span
              class="agent-session-rail-dot"
              :style="{
                background: projectAccent(option.workspace.path) ?? undefined,
              }"
              aria-hidden="true"
            />
            <span>{{ option.label }}</span>
          </button>
        </section>
        <button
          v-if="hasSearchFilters"
          type="button"
          class="agent-session-rail-clear"
          title="清除搜索、角色和项目筛选，保留当前 Agent"
          @click="clearSearchFilters"
        >
          <X :size="12" aria-hidden="true" />清除筛选
        </button>
      </aside>
      <aside class="agent-session-browser" aria-label="会话检索">
        <div class="agent-session-filters">
          <a-select v-if="environments.length > 1" v-model="environmentValue" aria-label="会话运行环境"><a-option value="">全部环境</a-option><a-option v-for="environment in environments" :key="environment.value" :value="environment.value">{{ environment.label }}</a-option></a-select>
          <span class="agent-session-order">最近更新优先</span>
        </div>
        <p
          v-if="history.scopeError || history.error"
          class="agent-workspace-error"
          role="alert"
        >
          {{ history.scopeError || history.error }}
        </p>
        <div class="agent-session-result-summary">
          <span role="status"
            >已显示 {{ history.rows.length }} 条<span
              v-if="history.total !== null"
            >
              / 共 {{ history.total }} 条</span
            ><span v-else-if="history.scanPending"> · 搜索中</span
            ><span v-else-if="history.incomplete"> · 部分结果</span></span
          >
          <div class="agent-session-result-actions">
            <span v-if="history.cancelled" role="status">本次查询已取消</span
            ><span v-else-if="history.scanPending" role="status"
              >正在继续检索…</span
            ><span v-else-if="history.loading" role="status"
              >正在读取原生会话…</span
            ><span v-else-if="history.hasMore">还有后续会话可加载</span>
            <button
              v-if="hasSearchFilters"
              type="button"
              class="agent-session-clear-filters"
              title="清除搜索、角色和项目筛选，保留当前 Agent"
              @click="clearSearchFilters"
            >
              <X :size="12" aria-hidden="true" />清除筛选
            </button>
          </div>
        </div>
        <details
          v-if="
            history.sourceStates.length &&
            (history.incomplete || history.cancelled)
          "
          class="agent-session-source-states"
          :class="{ 'has-warning': issueSources.length > 0 }"
        >
          <summary>
            <CircleAlert
              v-if="issueSources.length"
              :size="14"
              aria-hidden="true"
            /><RefreshCw
              v-else-if="history.scanPending"
              :size="14"
              aria-hidden="true"
            /><CircleHelp v-else :size="14" aria-hidden="true" />
            <strong>来源读取情况</strong>
            <span>{{ sourceReadSummary }}</span>
            <ChevronDown
              class="agent-session-source-chevron"
              :size="14"
              aria-hidden="true"
            />
          </summary>
          <ul tabindex="0" aria-label="各来源读取结果">
            <li
              v-for="state in history.sourceStates"
              :key="`${state.sourceId}:${state.workspaceId}`"
            >
              <strong>{{ sourceLabel(state) }}</strong
              ><span
                >{{ agentSessionSourceLabels[state.state] }} · 已读取
                {{ state.loadedCount }} 条{{
                }}</span
              >
              <p v-if="state.message">{{ state.message }}</p>
            </li>
          </ul>
        </details>
        <div
          v-if="
            !history.busy &&
            !history.rows.length &&
            !history.scopeError &&
            !history.error
          "
          class="agent-workspace-empty"
        >
          <span>{{ emptyMessage }}</span>
          <a-button
            v-if="hasSearchFilters"
            size="small"
            @click="clearSearchFilters"
            >清除筛选</a-button
          >
        </div>
        <AgentSessionList
          :key="listPositionKey"
          :position-key="listPositionKey"
          :position="listPosition"
          :selected-session-ref="history.detailRow?.sessionRef"
          :rows="history.rows"
          :agents="cliRuntime.agents"
          :project-accent="projectAccent"
          allow-resume
          allow-relocation
          allow-workspace-filter
          :resume-busy="tasks.isReserved"
          :runtime-sessions="runtimeSnapshot.sessions"
          :activating-id="activatingId"
          @detail="history.openDetail($event.sessionRef)"
          @parent="history.openDetail"
          @resume="openResume"
          @relocate="openRelocation"
          @workspace-filter="filterWorkspace"
          @activate="emit('activateRuntime', $event)"
          @position="listPosition = $event"
        />
        <div v-if="history.hasMore" class="agent-session-pagination">
          <a-button
            :loading="history.loadingMore"
            :disabled="history.loading"
            @click="history.loadMore"
            >{{ history.scanPending ? "继续检索" : "继续加载" }}</a-button
          ><span>已显示 {{ history.rows.length }} 条</span>
        </div>
      </aside>
      <SessionReader
        v-if="history.detailVisible"
        :detail="history.detail"
        :session-row="history.detailRow"
        :loading="history.detailLoading"
        :error="history.detailError"
        :query="history.detailQuery"
        :paused="history.detailPaused"
        :message-states="history.messageStates"
        :session-search="history.sessionSearch"
        show-back
        @close="history.closeDetail"
        @parent="history.openDetail"
        @navigate="history.navigateDetail"
        @expand="history.expandMessage"
        @pause="history.pauseDetail"
        @retry="history.refreshDetail"
        @search-all="history.searchAllSession()"
        @continue-search="history.searchAllSession(true)"
        @stop-search="history.stopSessionSearch()"
        @clear-search="history.resetSessionSearch()"
      >
        <template #footer
          ><span v-if="history.detailRow?.resumeReason">{{
            history.detailRow.resumeReason
          }}</span>
          <div class="agent-session-detail-actions">
            <a-button
              v-if="history.detailRow?.session.workdir"
              @click="history.detailRow && openHandoff(history.detailRow)"
              >交接上下文</a-button
            ><template v-for="runtime in detailRuntime" :key="runtime.runtimeId"
              ><a-button
                v-if="runtime.actions.canActivateTerminal"
                :loading="activatingId === runtime.runtimeId"
                @click="emit('activateRuntime', runtime)"
                >切回终端</a-button
              ></template
            ><a-button
              v-if="history.detailRow?.activityState !== 'active'"
              type="primary"
              :disabled="
                !history.detailRow?.session.canResume ||
                Boolean(
                  history.detailRow &&
                  tasks.isReserved(history.detailRow.sessionRef),
                )
              "
              @click="history.detailRow && openResume(history.detailRow)"
              >继续会话</a-button
            >
          </div></template
        >
      </SessionReader>
    </div>
    <AgentRuntimeList
      v-else-if="navigation.sessionView === 'active'"
      :provider="null"
      :cli-kind="navigation.agentFilter"
      :cli-runtime="cliRuntime"
      :instances="runtimeSessions"
      :loading="runtimeLoading"
      :activating-id="activatingId"
      @refresh="emit('refreshRuntime')"
      @activate="emit('activateRuntime', $event)"
    />
    <p v-if="tasks.recoveryError" class="agent-workspace-error" role="alert">
      {{ tasks.recoveryError
      }}<a-button
        type="text"
        size="small"
        :loading="tasks.recovering"
        @click="tasks.recover"
        >重新读取任务状态</a-button
      >
    </p>

    <UsageReconciliationModal :visible="usageVisible" @close="usageVisible = false" />
    <AgentHandoffModal
      :visible="Boolean(handoffRow)"
      :row="handoffRow"
      :scope-revision="handoffRevision"
      :providers="providers"
      :agents="cliRuntime.agents"
      :detected-kinds="detectedKinds"
      @close="handoffRow = null"
      @launch="launchFromHandoff"
    />
    <AgentSessionRelocationModal :visible="Boolean(relocationRow)" :row="relocationRow" :scope-revision="relocationRevision" @close="relocationRow = null" />
    <AgentSessionResumeModal
      :visible="Boolean(resumeRow)"
      :row="resumeRow"
      :scope-revision="resumeRevision"
      :providers="providers"
      :installations="installations"
      :agents="cliRuntime.agents"
      @close="resumeRow = null"
    />
  </section>
</template>
