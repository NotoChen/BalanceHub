import { computed, onMounted, onScopeDispose, reactive, ref, watch, type Ref } from "vue";
import { storeToRefs } from "pinia";
import { Message } from "@arco-design/web-vue";
import { openAgentDocumentation, type AgentDocumentationPage } from "../api/agent-documentation";
import { useAgentWorkspaceStore } from "../stores/agent-workspace";
import { useSettingsStore } from "../stores/settings";
import { useWorkspaceStore } from "../stores/workspaces";
import { useCliRuntimeStore } from "../stores/cli-runtime";
import { useAgentCatalogStore } from "../stores/agent-catalog";
import { useAgentLifecycleStore } from "../stores/agent-lifecycle";
import { useAgentOverviewStore } from "../stores/agent-overview";
import { useAgentCardOrderStore } from "../stores/agent-card-order";
import { useAgentConfigurationSourcesStore } from "../stores/agent-configuration-sources";
import { agentEnvironmentErrorMessage, agentEnvironmentKey, useAgentEnvironmentStore } from "../stores/agent-environment";
import { useAgentEnvironmentCenter } from "./useAgentEnvironmentCenter";
import { useAgentHookConsole } from "./useAgentHookConsole";
import { useAgentCatalogConsole } from "./useAgentCatalogConsole";
import { useAgentResourceContent } from "./useAgentResourceContent";
import { useAgentInstallationManager } from "./useAgentInstallationManager";
import { useAgentHistorySummary } from "./useAgentHistorySummary";
import { useAgentConfiguration } from "./useAgentConfiguration";
import { activeAgentRuntimeSessions, isConfirmedAgentRuntimeSession } from "../utils/agent-runtime";
import { availableCliKinds } from "../utils/cli-environment";
import {
  agentPresenceTier,
  isAgentDetectedTier,
  sortByAgentPresence,
} from "../utils/agent-presence";
import { withTimeout } from "../utils/promise-timeout";
import { getAgentEnvironmentReport } from "../api/agent-overview";
import type { AgentSelfCheckReport } from "../stores/agent-self-check-types";
import type { AgentCliKind, AgentRuntimeSnapshot, CliRuntimeSnapshot } from "../stores/provider-types";

export function useAgentDashboard(options: { active: Ref<boolean>; cliRuntime: Ref<CliRuntimeSnapshot>; runtime: Ref<AgentRuntimeSnapshot> }) {
  const navigation = useAgentWorkspaceStore();
  const { workspacePath, navigationRevision } = storeToRefs(navigation);
  const settings = useSettingsStore();
  const workspaces = useWorkspaceStore();
  const kinds = computed(() => options.cliRuntime.value.agents.map((agent) => agent.kind));
  const historyActive = computed(() => options.active.value && navigation.page === "overview");
  // Configuration-only Agents have no native session adapter. Asking for
  // their counts would come back with no source and be rendered as a read
  // failure on every card.
  const historyKinds = computed(() => options.cliRuntime.value.agents
    .filter((agent) => agent.capabilities.sessionHistory)
    .map((agent) => agent.kind));
  const history = reactive(useAgentHistorySummary(historyActive, historyKinds));
  const cli = useCliRuntimeStore();
  const catalogStore = useAgentCatalogStore();
  const lifecycleStore = useAgentLifecycleStore();
  const overview = useAgentOverviewStore();
  const cardOrder = useAgentCardOrderStore();
  const orderedAgents = computed(() => cardOrder.sorted(options.cliRuntime.value.agents));
  const nativeStore = useAgentEnvironmentStore();
  const configurationSources = useAgentConfigurationSourcesStore();
  const pathSettings = reactive({ ...settings.settings, agentCliPaths: { ...settings.settings.agentCliPaths } });
  watch(() => settings.settings.agentCliPaths, (paths) => { pathSettings.agentCliPaths = { ...paths }; });
  const environment = reactive(useAgentEnvironmentCenter({ settings: pathSettings }));
  environment.selectWorkspace(workspacePath.value);
  const hooks = reactive(useAgentHookConsole());
  const catalog = reactive(useAgentCatalogConsole({ workspace: workspacePath, navigationRevision }));
  const resource = reactive(useAgentResourceContent({ catalog, workspace: workspacePath }));
  const installation = reactive(useAgentInstallationManager({
    agents: computed(() => options.cliRuntime.value.agents), workspace: workspacePath,
    navigationRevision, environment, inspectHooks: hooks.inspect,
  }));
  const selectedAgentKind = ref<AgentCliKind | null>(null);
  const configuration = reactive(useAgentConfiguration({ agentKind: selectedAgentKind, workspace: workspacePath }));
  const launchKind = ref<AgentCliKind | null>(null);
  const focusedHookId = ref<string | null>(null);
  let disposed = false;
  const workspaceOptions = computed(() => [
    { value: "", label: "全局配置" },
    ...workspaces.workspaces.map((workspace) => ({ value: workspace.path, label: workspace.path.split(/[\\/]/).filter(Boolean).slice(-1)[0] || workspace.path })),
  ]);
  const catalogLoading = computed(() => Boolean(catalogStore.loading[agentEnvironmentKey(workspacePath.value)]));
  const loading = computed(() => navigation.page === "overview"
    ? (!catalog.catalog && catalogLoading.value) || kinds.value.some((kind) => !overview.get(kind, workspacePath.value) && overview.refreshing[overview.key(kind, workspacePath.value)])
    : catalogLoading.value);
  const installations = computed(() => catalog.catalog?.inventory.installations ?? environment.inventory?.installations ?? []);
  const error = computed(() => (navigation.page === "overview"
    ? kinds.value.map((kind) => overview.errors[overview.key(kind, workspacePath.value)]).find(Boolean) : "")
    || catalogStore.loadErrors[agentEnvironmentKey(workspacePath.value)] || "");
  const activeSessions = computed(() => activeAgentRuntimeSessions(options.runtime.value));
  /// The newest activity BalanceHub observed per CLI, including sessions that
  /// already ended: the card answers "when did I last use this" without
  /// rescanning native history. Unverified records have no trustworthy clock.
  const lastActivity = computed(() => {
    const newest = new Map<AgentCliKind, number>();
    for (const session of options.runtime.value.sessions) {
      const at = session.lastActivityAt ?? session.endedAt ?? session.startedAt;
      if (session.state === "unknown" || at == null) continue;
      newest.set(session.agentKind, Math.max(newest.get(session.agentKind) ?? 0, at));
    }
    return newest;
  });
  const runtimeSessions = computed(() => {
    const needle = navigation.query.trim().toLocaleLowerCase();
    return activeSessions.value.filter((session) => (!navigation.agentFilter || session.agentKind === navigation.agentFilter)
      && (!needle || [session.title, session.workdir, session.model, session.provider?.providerName,
        options.cliRuntime.value.agents.find((agent) => agent.kind === session.agentKind)?.label]
        .some((value) => value?.toLocaleLowerCase().includes(needle))));
  });
  const cards = computed(() => {
    const needle = navigation.query.trim().toLocaleLowerCase();
    const mapped = orderedAgents.value
      .filter((agent) => !navigation.agentFilter || agent.kind === navigation.agentFilter)
      .map((agent) => {
        const saved = overview.get(agent.kind, workspacePath.value);
        const probe = saved?.probe ?? cli.cliEnvironmentProbe?.tools.find((tool) => tool.kind === agent.kind);
        const refreshing = Boolean(overview.refreshing[overview.key(agent.kind, workspacePath.value)]);
        const agentInstallations = installations.value.filter((installation) => installation.agentKind === agent.kind);
        const selectedPath = probe?.path || settings.settings.agentCliPaths[agent.kind] || null;
        const selectedVersion = probe?.version || null;
        const counts = catalog.catalog?.counts[agent.kind] ?? { skill: null, mcp: null, extension: null };
        const hookCount = catalog.catalog?.inventory.hookRuleCounts.find((entry) => entry.agentKind === agent.kind)?.ruleCount ?? null;
        const runningCount = activeSessions.value.filter((session) => session.agentKind === agent.kind && isConfirmedAgentRuntimeSession(session)).length;
        const canLaunch = probe ? availableCliKinds({ tools: [probe] }, "temporaryLaunch").includes(agent.kind) : false;
        const hasConfiguredAssets = Boolean(
          (counts.skill ?? 0) > 0 || (counts.mcp ?? 0) > 0 || (counts.extension ?? 0) > 0 || (hookCount ?? 0) > 0,
        );
        const presenceTier = agentPresenceTier({
          runningCount,
          installations: agentInstallations,
          selectedPath,
          selectedVersion,
          canLaunch,
          hasConfiguredAssets,
        });
        const lifecycleTargets = lifecycleStore.catalog?.targets.filter((target) => target.agentKind === agent.kind) ?? [];
        return {
          agent,
          presenceTier,
          inventoryReady: Boolean(catalog.catalog),
          installations: agentInstallations,
          lifecycleTargets,
          versionChecking: lifecycleStore.checkingVersions,
          versionCheckError: lifecycleStore.error,
          selectedPath,
          selectedVersion,
          counts,
          hookCount,
          historyCount: history.agentCounts.find((entry) => entry.agentKind === agent.kind) ?? null,
          historyLoading: history.isLoading(agent.kind),
          historyError: history.errorFor(agent.kind),
          refreshing: Boolean(overview.rescanning[overview.key(agent.kind, workspacePath.value)]) || catalogLoading.value,
          runningCount,
          lastActivityAt: lastActivity.value.get(agent.kind) ?? null,
          canLaunch,
          configurationSnapshot: saved?.configuration ?? null,
          configurationLoading: !saved?.configuration && refreshing,
          configurationError: saved?.configurationError ?? "",
          configurationStale: Boolean(saved?.configurationError),
          modelSummary: saved?.model ?? null,
        };
      })
      .filter((card) => {
        if (!needle) return true;
        const hasUpdate = card.lifecycleTargets.some((target) => target.version?.state === "updateAvailable");
        const statusTokens = [
          isAgentDetectedTier(card.presenceTier) ? "已安装 已检测 installed" : "未安装 uninstalled",
          card.runningCount > 0 ? "运行中 running 活跃" : "",
          hasUpdate ? "可更新 更新 update" : "",
        ];
        const haystack = [
          card.agent.label,
          card.agent.kind,
          card.selectedPath,
          card.selectedVersion,
          ...statusTokens,
        ]
          .filter(Boolean)
          .join(" ")
          .toLocaleLowerCase();
        return haystack.includes(needle);
      });
    return sortByAgentPresence(mapped, (card) => card.presenceTier);
  });
  const detectedKinds = computed(() => {
    const set = new Set<AgentCliKind>();
    for (const agent of orderedAgents.value) {
      const saved = overview.get(agent.kind, workspacePath.value);
      const probe = saved?.probe ?? cli.cliEnvironmentProbe?.tools.find((tool) => tool.kind === agent.kind);
      const agentInstallations = installations.value.filter((installation) => installation.agentKind === agent.kind);
      const tier = agentPresenceTier({
        runningCount: activeSessions.value.filter((session) => session.agentKind === agent.kind && isConfirmedAgentRuntimeSession(session)).length,
        installations: agentInstallations,
        selectedPath: probe?.path || settings.settings.agentCliPaths[agent.kind] || null,
        selectedVersion: probe?.version || null,
        canLaunch: probe ? availableCliKinds({ tools: [probe] }, "temporaryLaunch").includes(agent.kind) : false,
      });
      if (isAgentDetectedTier(tier)) set.add(agent.kind);
    }
    return set;
  });
  const prioritizedKinds = computed(() => {
    const detected = detectedKinds.value;
    return [
      ...kinds.value.filter((kind) => detected.has(kind)),
      ...kinds.value.filter((kind) => !detected.has(kind)),
    ];
  });
  const installedCount = computed(() => cards.value.filter((card) => isAgentDetectedTier(card.presenceTier)).length);
  const runningAgentCount = computed(() => cards.value.filter((card) => card.runningCount > 0).length);
  const updatableCount = computed(() =>
    cards.value.filter((card) =>
      card.lifecycleTargets.some((target) => target.isCurrent && target.version?.state === "updateAvailable"),
    ).length,
  );
  async function refreshAssets(force = false) {
    const workspace = workspacePath.value;
    if (force || catalogStore.stale[agentEnvironmentKey(workspace)] || !catalogStore.catalogs[agentEnvironmentKey(workspace)]) await catalogStore.refresh(workspace, force);
  }
  function reorderCards(ids: string[]) {
    return cardOrder.reorder(orderedAgents.value.map((agent) => agent.kind), ids);
  }
  async function refresh() {
    await Promise.allSettled([
      ...(navigation.page === "overview" || navigation.page === "sessions" ? [overview.check(prioritizedKinds.value, workspacePath.value, true)] : []),
      ...((navigation.page !== "sessions" && navigation.page !== "instructions" && navigation.page !== "environments") ? [refreshAssets(true)] : []),
      ...(historyActive.value ? [history.refresh()] : []),
    ]);
  }
  async function refreshCard(kind: AgentCliKind) {
    await Promise.allSettled([overview.refresh(kind, workspacePath.value, true),
      ...(historyActive.value && historyKinds.value.includes(kind) ? [history.refresh(kind)] : [])]);
  }
  const selfCheck = reactive({
    visible: false,
    loading: false,
    error: "",
    report: null as AgentSelfCheckReport | null,
  });
  let selfCheckRequest = 0;
  /// 自检复用摘要缓存：先让摘要刷新到当前状态，再由 Rust 归并出报告。
  /// 关闭面板或切换工作区都会递增请求号，晚到的结果不得回写。
  async function runSelfCheck(force: boolean) {
    const request = ++selfCheckRequest;
    const workspace = workspacePath.value;
    selfCheck.loading = true;
    selfCheck.error = "";
    try {
      await overview.check(prioritizedKinds.value, workspace, force);
      const report = await withTimeout(getAgentEnvironmentReport(workspace), 20_000, "读取环境自检超时");
      if (request !== selfCheckRequest || !selfCheck.visible || workspacePath.value !== workspace) return;
      selfCheck.report = report;
    } catch (error) {
      if (request === selfCheckRequest && selfCheck.visible) selfCheck.error = agentEnvironmentErrorMessage(error);
    } finally {
      if (request === selfCheckRequest) selfCheck.loading = false;
    }
  }
  function openSelfCheck() {
    selfCheck.visible = true;
    void runSelfCheck(false);
  }
  function closeSelfCheck() {
    selfCheck.visible = false;
    selfCheckRequest += 1;
    selfCheck.loading = false;
  }
  function refreshSelfCheck() {
    void runSelfCheck(true);
  }
  function openConfigurationFile(kind: AgentCliKind, sourceId: string) {
    selectedAgentKind.value = kind;
    const source = overview.get(kind, workspacePath.value)?.configuration?.sources.find((item) => item.sourceId === sourceId);
    configuration.openFile(sourceId, source);
  }
  async function openDocumentation(kind: AgentCliKind, page: AgentDocumentationPage = "configuration") {
    try { await withTimeout(openAgentDocumentation(kind, page), 10_000, "打开官方文档超时"); }
    catch { Message.error("无法打开官方文档，请稍后重试"); }
  }
  function openNative(id: string) {
    const asset = catalog.catalog?.assets.find((item) => item.bindings.some((binding) => binding.native.stableId === id));
    const binding = asset?.bindings.find((item) => item.native.stableId === id);
    if (asset && binding) {
      environment.assets.closeDetail();
      catalog.openDetail(asset.id, `binding:${binding.id}`);
      return;
    }
    catalog.closeDetail();
    environment.assets.openDetail(id);
  }
  function showHook(id: string) {
    const asset = environment.assets.catalog.indexes.assets.get(id);
    if (asset?.category !== "hook") return;
    navigation.openPage("hook", asset.agentKind);
    focusedHookId.value = id;
  }
  async function confirmHookPlan() {
    if (!hooks.pendingPlan || !hooks.canApplyPlan) return;
    await hooks.confirmPlan();
    if (!disposed) await catalogStore.refresh(workspacePath.value, true);
  }
  function invalidate() {
    installation.close();
    configuration.invalidate();
    navigation.closeOperation();
    selectedAgentKind.value = null;
    launchKind.value = null;
    focusedHookId.value = null;
    environment.assets.invalidateTransient();
    hooks.closePlan();
    closeSelfCheck();
    selfCheck.report = null;
  }
  watch(navigationRevision, invalidate, { flush: "sync" });
  watch(workspacePath, () => environment.selectWorkspace(workspacePath.value));
  function checkOverview() {
    if (!disposed && options.active.value && navigation.page === "overview" && document.visibilityState !== "hidden") {
      void overview.check(prioritizedKinds.value, workspacePath.value);
    }
  }
  watch(() => overview.invalidationRevision, checkOverview);
  watch([() => options.active.value, () => navigation.page, () => workspacePath.value, () => kinds.value.join("|")], () => {
    if (!options.active.value) return;
    if (navigation.page === "overview") checkOverview();
    else if (navigation.page === "sessions") void overview.check(prioritizedKinds.value, workspacePath.value);
    if ((navigation.page !== "sessions" && navigation.page !== "instructions" && navigation.page !== "environments")) void refreshAssets();
  }, { immediate: true });
  watch(() => kinds.value.map((kind) => [kind, configurationSources.get(kind, workspacePath.value).value?.revision] as const), (current, previous) => {
    for (const [kind, configurationRevision] of current) {
      const before = previous?.find((entry) => entry[0] === kind);
      if (configurationRevision && configurationRevision !== before?.[1]) {
        // The rules page only needs native files. Refresh the other overview data when it is visible.
        if (options.active.value && navigation.page === "overview") void overview.refresh(kind, workspacePath.value);
        checkCatalogSources();
      }
    }
  });
  const localVersionRevision = computed(() => JSON.stringify(kinds.value.map((kind) => {
    const saved = overview.get(kind, workspacePath.value);
    return [kind, settings.settings.agentCliPaths[kind], saved?.probe.path, saved?.probe.version,
      installations.value.filter((installation) => installation.agentKind === kind).map((installation) => [installation.id, installation.executableRevision, installation.installedVersion])];
  })));
  watch(localVersionRevision, () => {
    lifecycleStore.invalidate();
    if (options.active.value && navigation.page === "overview") void lifecycleStore.refresh("cached");
  });
  watch(() => settings.settings.agentCliPaths, (paths, previous) => {
    for (const kind of kinds.value) if (paths[kind] !== previous?.[kind]) void overview.invalidate(kind);
    catalogStore.invalidate(workspacePath.value);
    if (options.active.value) void refreshAssets();
  });
  function checkCatalogSources() {
    if (disposed || !options.active.value || navigation.page === "sessions" || navigation.page === "instructions" || navigation.page === "environments" || document.visibilityState === "hidden") return;
    const workspace = workspacePath.value;
    const key = agentEnvironmentKey(workspace);
    void catalogStore.check(workspace).then(() => {
      if (!disposed && options.active.value && workspacePath.value === workspace && (navigation.page !== "sessions" && navigation.page !== "instructions" && navigation.page !== "environments")
        && document.visibilityState !== "hidden" && catalogStore.stale[key] && !catalogStore.loading[key]) {
        void catalog.refresh(workspace);
      }
    });
  }
  watch(() => catalogStore.stale[agentEnvironmentKey(workspacePath.value)], (stale) => {
    if (stale) checkCatalogSources();
  });
  function checkActiveSources() {
    if (disposed || !options.active.value || document.visibilityState === "hidden") return;
    checkOverview();
    checkCatalogSources();
  }
  watch([options.active, workspacePath], checkActiveSources);
  const sourceTimer = globalThis.setInterval(checkActiveSources, 30_000);
  globalThis.addEventListener("focus", checkActiveSources);
  document.addEventListener("visibilitychange", checkActiveSources);
  let nativeRefreshTimer: ReturnType<typeof globalThis.setTimeout> | null = null;
  watch(() => Object.values(nativeStore.operations).filter((operation) => operation.phase === "completed" && !catalogStore.nativeOperationIds.has(operation.id)).map((operation) => `${operation.id}:${operation.revision}`).join("|"), (completed) => {
    if (!completed) return;
    if (nativeRefreshTimer !== null) globalThis.clearTimeout(nativeRefreshTimer);
    nativeRefreshTimer = globalThis.setTimeout(() => {
      nativeRefreshTimer = null;
      checkOverview();
      catalogStore.invalidate(workspacePath.value);
      checkCatalogSources();
    }, 100);
  });
  onMounted(() => {
    void catalogStore.recover();
    void lifecycleStore.recover();
    void environment.assets.recoverOperations();
  });
  onScopeDispose(() => {
    disposed = true;
    globalThis.clearInterval(sourceTimer);
    globalThis.removeEventListener("focus", checkActiveSources);
    document.removeEventListener("visibilitychange", checkActiveSources);
    if (nativeRefreshTimer !== null) globalThis.clearTimeout(nativeRefreshTimer);
  });
  return { navigation, environment, configuration, hooks, catalog, resource, catalogStore, installation, lifecycleStore,
    launchKind, focusedHookId, workspaceOptions, loading, error, cards, detectedKinds, installedCount, runningAgentCount, updatableCount,
    runtimeSessions, installations, refresh, refreshCard, reorderCards,
    selfCheck, openSelfCheck, closeSelfCheck, refreshSelfCheck,
    openConfigurationFile, openDocumentation, openNative, showHook, confirmHookPlan, invalidate };
}
