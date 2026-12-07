import { acceptHMRUpdate, defineStore } from "pinia";
import { computed, ref } from "vue";
import type { AgentCliKind, AgentRuntimeScope } from "./provider-types";
import type { AgentSessionRoleFilter } from "./agent-session-types";

export type AppWorkspaceView = "providers" | "agents";
export type AgentWorkspacePage = "overview" | "projects" | "library" | "instructions" | "environments" | "skill" | "mcp" | "extension" | "hook" | "sessions";
export type AgentWorkspaceGroupId = "overview" | "sessions" | "assets" | "workspace";
export type AgentSessionView = "active" | "history";
export interface AgentOperationSelection { kind: "catalog" | "lifecycle" | "native" | "maintenance"; id: string }
type AgentSearchScope = Exclude<AgentWorkspacePage, "sessions"> | `sessions:${AgentSessionView}`;

export const agentWorkspacePages: { value: AgentWorkspacePage; label: string; searchPlaceholder: string }[] = [
  { value: "overview", label: "总览", searchPlaceholder: "搜索 Agent" },
  { value: "projects", label: "项目", searchPlaceholder: "搜索项目名称、路径或备注" },
  { value: "library", label: "共享库", searchPlaceholder: "搜索共享资产名称或摘要" },
  { value: "environments", label: "环境", searchPlaceholder: "搜索 WSL 发行版" },
  { value: "instructions", label: "工作规则", searchPlaceholder: "搜索规则、Agent 或文件路径" },
  { value: "skill", label: "Skill", searchPlaceholder: "搜索 Skill 名称或来源" },
  { value: "mcp", label: "MCP", searchPlaceholder: "搜索 MCP 名称或来源" },
  { value: "extension", label: "插件", searchPlaceholder: "搜索插件名称或来源" },
  { value: "hook", label: "Hook", searchPlaceholder: "搜索 Hook 名称或来源" },
  { value: "sessions", label: "会话", searchPlaceholder: "搜索会话标题、ID 或正文" },
];

/// 把 10 个细分页面收敛成 4 组一级视角：总览、项目、会话、能力与规则，
/// 把高频的「项目」直接抬升为一级工作入口，把规则与资产配置收敛在一起。
export const agentWorkspaceGroups: {
  id: AgentWorkspaceGroupId;
  label: string;
  iconPage: AgentWorkspacePage;
  pages: AgentWorkspacePage[];
}[] = [
  { id: "overview", label: "总览", iconPage: "overview", pages: ["overview"] },
  { id: "workspace", label: "项目", iconPage: "projects", pages: ["projects"] },
  { id: "sessions", label: "会话", iconPage: "sessions", pages: ["sessions"] },
  {
    id: "assets",
    label: "能力与规则",
    iconPage: "instructions",
    pages: ["instructions", "skill", "mcp", "extension", "hook", "library", "environments"],
  },
];

/** Navigation only. Native identities, capabilities and operations remain in their domain stores. */
export const useAgentWorkspaceStore = defineStore("agent-workspace", () => {
  const view = ref<AppWorkspaceView>("providers");
  const page = ref<AgentWorkspacePage>("overview");
  const sessionView = ref<AgentSessionView>("history");
  const sessionRoleFilter = ref<AgentSessionRoleFilter>("all");
  const sessionEnvironment = ref<AgentRuntimeScope | null>(null);
  const sessionAgentFilter = ref<AgentCliKind | null>(null);
  /** Native workspace ids used as the session project filter; empty means all. */
  const sessionWorkspaceFilter = ref<string[]>([]);
  const agentFilter = ref<AgentCliKind | null>(null);
  const queries = ref<Partial<Record<AgentSearchScope, string>>>({});
  const searchScope = computed<AgentSearchScope>(() => page.value === "sessions" ? `sessions:${sessionView.value}` : page.value);
  const query = computed({
    get: () => queries.value[searchScope.value] ?? "",
    set: (value: string) => { queries.value[searchScope.value] = value; },
  });
  const sessionHistoryQuery = computed({
    get: () => queries.value["sessions:history"] ?? "",
    set: (value: string) => { queries.value["sessions:history"] = value; },
  });
  const searchPlaceholder = computed(() => page.value === "sessions" && sessionView.value === "active"
    ? "搜索活动会话、目录或模型"
    : agentWorkspacePages.find((item) => item.value === page.value)?.searchPlaceholder ?? "搜索 Agent");
  const workspacePath = ref<string | undefined>();
  const navigationRevision = ref(0);
  const operationDetails = ref<AgentOperationSelection | null>(null);
  const libraryAssetId = ref<string | null>(null);

  function openOperation(kind: AgentOperationSelection["kind"], id: string) {
    setView("agents");
    operationDetails.value = { kind, id };
  }
  function closeOperation() { operationDetails.value = null; }

  function setView(next: AppWorkspaceView) {
    if (view.value === next) return;
    view.value = next;
    navigationRevision.value += 1;
  }

  function navigate(next: AgentWorkspacePage, agent?: AgentCliKind | null) {
    closeOperation();
    libraryAssetId.value = null;
    if (agent !== undefined) agentFilter.value = agent;
    page.value = next;
    view.value = "agents";
    navigationRevision.value += 1;
  }

  function openPage(next: AgentWorkspacePage, agent?: AgentCliKind | null) {
    if (next === "sessions") { openSessions("history", agent); return; }
    if (next === "library") { openLibrary(); return; }
    navigate(next, agent);
  }

  function openLibrary(assetId: string | null = null) {
    queries.value.library = "";
    navigate("library", null);
    libraryAssetId.value = assetId;
  }

  function openSessions(view: AgentSessionView = "history", agent?: AgentCliKind | null) {
    if (agent !== undefined) sessionAgentFilter.value = agent;
    sessionView.value = view;
    navigate("sessions", sessionAgentFilter.value);
  }

  function selectSessionView(next: AgentSessionView) {
    if (sessionView.value === next) return;
    sessionView.value = next;
    navigationRevision.value += 1;
  }

  function selectAgent(agent: AgentCliKind | null) {
    if (page.value === "sessions") sessionAgentFilter.value = agent;
    if (agentFilter.value === agent) return;
    agentFilter.value = agent;
    navigationRevision.value += 1;
  }

  function selectWorkspace(path?: string) {
    const next = path?.trim() || undefined;
    if (workspacePath.value === next) return;
    workspacePath.value = next;
    navigationRevision.value += 1;
  }

  /** A project filter only makes sense inside one runtime scope. */
  function selectSessionWorkspace(ids: string[]) {
    if (
      sessionWorkspaceFilter.value.length === ids.length &&
      sessionWorkspaceFilter.value.every((id, index) => id === ids[index])
    )
      return;
    sessionWorkspaceFilter.value = ids;
    navigationRevision.value += 1;
  }

  return { view, page, sessionEnvironment, sessionView, sessionRoleFilter, sessionAgentFilter, sessionWorkspaceFilter, agentFilter, queries, query, sessionHistoryQuery, searchPlaceholder, workspacePath, navigationRevision,
    operationDetails, libraryAssetId, openOperation, closeOperation, setView, openPage, openLibrary, openSessions, selectSessionView, selectAgent, selectWorkspace, selectSessionWorkspace };
});

if (import.meta.hot) {
  // Update actions as well as views while preserving the current navigation state.
  import.meta.hot.accept(acceptHMRUpdate(useAgentWorkspaceStore, import.meta.hot));
}
