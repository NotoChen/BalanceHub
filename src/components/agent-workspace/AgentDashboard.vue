<script setup lang="ts">
import { computed, defineAsyncComponent, nextTick, reactive, ref, toRef, watch } from "vue";
import { ChevronDown, ChevronRight, Radio, RefreshCw, History, ShieldCheck, Sparkles } from "@lucide/vue";
import { isAgentDetectedTier } from "../../utils/agent-presence";
import { useAgentMaintenanceStore } from "../../stores/agent-maintenance";
import { useGatewayStore } from "../../stores/gateway";
import { useWorkspaceLayoutStore } from "../../stores/workspace-layout";
import WorkspaceLayoutSwitch from "../WorkspaceLayoutSwitch.vue";
import AgentMaintenanceOperation from "./AgentMaintenanceOperation.vue";
import { Message } from "@arco-design/web-vue";
import { useAgentDashboard } from "../../composables/useAgentDashboard";
import { useCardDragSort } from "../../composables/useCardDragSort";
import { useFirstOpenLatch } from "../../composables/useFirstOpenLatch";
import {
  agentWorkspaceGroups,
  agentWorkspacePages,
  type AgentWorkspaceGroupId,
  type AgentWorkspacePage,
} from "../../stores/agent-workspace";
import { useAgentWslStore } from "../../stores/agent-wsl";
import type { AgentCatalogOperation } from "../../stores/agent-catalog-types";
import type { AgentCliKind, AgentRuntimeSession, AgentRuntimeSnapshot, CliRuntimeSnapshot, Provider, TemporaryCliLaunchContext } from "../../stores/provider-types";
import { providerApiKeyDisplayName, providerDefaultApiKeyOption, providerDisplayLabel } from "../../utils/provider-display";
import type { RecommendationAgentContext } from "../../utils/provider-recommendation-context";
import { latestAgentLivenessRecord } from "../../utils/provider-liveness";
import AgentOverviewCard from "./AgentOverviewCard.vue";
import AgentWorkspaceIcon from "./AgentWorkspaceIcon.vue";
import AgentCliIcon from "../AgentCliIcon.vue";
import AgentConfigurationFileActions from "./AgentConfigurationFileActions.vue";
import AgentOperationPanel from "./AgentOperationPanel.vue";
import AgentHookPanel from "./AgentHookPanel.vue";
import AgentWorkspaceScopeSelect from "../settings/agent-environment/AgentWorkspaceScopeSelect.vue";
import AgentAssetOperationList from "../settings/agent-environment/AgentAssetOperationList.vue";
// 工作台专属样式随页面加载，不进入首屏 CSS；顺序保持原先 app.css 的层叠关系。
import "../../styles/modules/agent-board.css";
import "../../styles/modules/agent-environment.css";
import "../../styles/modules/agent-workspace.css";
import "../../styles/modules/agent-sessions.css";

// 工作台各页面只在第一次进入时加载；总览页不下载会话、指令或环境面板。
const AgentCatalogPanel = defineAsyncComponent(() => import("./AgentCatalogPanel.vue"));
const AgentProjectPanel = defineAsyncComponent(() => import("./AgentProjectPanel.vue"));
const AgentSessionPanel = defineAsyncComponent(() => import("./AgentSessionPanel.vue"));
const AgentInstructionsPanel = defineAsyncComponent(() => import("./AgentInstructionsPanel.vue"));
const AgentWslPanel = defineAsyncComponent(() => import("./AgentWslPanel.vue"));
const ProviderRecommendationModal = defineAsyncComponent(() => import("../ProviderRecommendationModal.vue"));

// 这些窗口只在具体操作后打开。工作台先到就能用；配置编辑器带整套
// CodeMirror，只有真的编辑原生配置时才值得下载。
const AgentHistoryDrawer = defineAsyncComponent(() => import("./AgentHistoryDrawer.vue"));
const AgentConfigurationEditorModal = defineAsyncComponent(() => import("./AgentConfigurationEditorModal.vue"));
const AgentConfigurationPreviewModal = defineAsyncComponent(() => import("./AgentConfigurationPreviewModal.vue"));
const AgentCatalogDetailDrawer = defineAsyncComponent(() => import("./AgentCatalogDetailDrawer.vue"));
const AgentCatalogDefinitionModal = defineAsyncComponent(() => import("./AgentCatalogDefinitionModal.vue"));
const AgentCatalogDefinitionForm = defineAsyncComponent(() => import("./AgentCatalogDefinitionForm.vue"));
const AgentCatalogPlanModal = defineAsyncComponent(() => import("./AgentCatalogPlanModal.vue"));
const AgentCatalogRelationModal = defineAsyncComponent(() => import("./AgentCatalogRelationModal.vue"));
const AgentInstallationModal = defineAsyncComponent(() => import("./AgentInstallationModal.vue"));
const AgentLaunchProviderModal = defineAsyncComponent(() => import("./AgentLaunchProviderModal.vue"));
const AgentAssetDetailDrawer = defineAsyncComponent(() => import("../settings/agent-environment/AgentAssetDetailDrawer.vue"));
const AgentAssetPlanModal = defineAsyncComponent(() => import("../settings/agent-environment/AgentAssetPlanModal.vue"));
const AgentAssetAccessModal = defineAsyncComponent(() => import("../settings/agent-environment/AgentAssetAccessModal.vue"));
const AgentHookPlanModal = defineAsyncComponent(() => import("../settings/agent-environment/AgentHookPlanModal.vue"));
const AgentSelfCheckModal = defineAsyncComponent(() => import("./AgentSelfCheckModal.vue"));
const AgentMaintenancePlanModal = defineAsyncComponent(() => import("./AgentMaintenancePlanModal.vue"));

const props = defineProps<{
  active: boolean; providers: Provider[]; cliRuntime: CliRuntimeSnapshot; runtimeSnapshot: AgentRuntimeSnapshot;
  runtimeLoading: boolean; activatingId: string | null;
}>();
const emit = defineEmits<{
  refreshing: [loading: boolean]; refreshRuntime: []; activateRuntime: [session: AgentRuntimeSession]; launch: [provider: Provider, kind: AgentCliKind, context?: TemporaryCliLaunchContext];
  switchCliConfig: [provider: Provider, cliKind: AgentCliKind, model?: string];
}>();
const recommendationVisible = ref(false);
/// The Agent runtime snapshot knows which provider/key each CLI currently
/// writes. Surface that binding on the card instead of hiding it inside the
/// switch flow; the model comes from the per-Agent binding with the provider
/// default as fallback.
function bindingFor(kind: AgentCliKind) {
  const snapshot = props.cliRuntime.configs.find((entry) => entry.cliKind === kind && entry.providerId);
  const provider = snapshot ? props.providers.find((entry) => entry.identity.id === snapshot.providerId) : null;
  if (!provider) return null;
  const localId = snapshot?.apiKeyLocalId?.trim() || "";
  const option = localId
    ? provider.auth.apiKeyOptions.find((entry) => entry.localId.trim() === localId)
    : providerDefaultApiKeyOption(provider);
  const baseUrl = provider.liveness?.agentBaseUrls?.[kind]?.trim() || provider.identity.baseUrl;
  const model = provider.cli.agentModels?.[kind]?.trim() || provider.cli.preferredModel?.trim() || "";
  const record = latestAgentLivenessRecord(provider, kind, model, baseUrl);
  return {
    providerId: provider.identity.id,
    providerLabel: providerDisplayLabel(provider),
    keyLabel: option ? providerApiKeyDisplayName(option) : "",
    model,
    health: record ? (record.ok ? "最近成功" : "最近失败") : "",
    baseUrl,
  };
}

/// 顶部「中转站推荐」在筛选了某个 Agent 时带上它的当前绑定；没有筛选就是
/// 全局比价，不硬塞一个默认 Agent。
const recommendationAgent = computed<RecommendationAgentContext | null>(() => {
  const kind = model.navigation.agentFilter;
  if (!kind) return null;
  const binding = bindingFor(kind);
  if (!binding) return null;
  return {
    kind,
    label: props.cliRuntime.agents.find((agent) => agent.kind === kind)?.label || kind,
    providerId: binding.providerId,
    providerLabel: binding.providerLabel,
    model: binding.model,
  };
});
const layoutStore = useWorkspaceLayoutStore();
const layout = computed(() => layoutStore.layoutFor("agents"));
const sessionPanel = ref<InstanceType<typeof AgentSessionPanel> | null>(null);
const instructionsPanel = ref<InstanceType<typeof AgentInstructionsPanel> | null>(null);
const wslPanel = ref<InstanceType<typeof AgentWslPanel> | null>(null);
const catalogPanel = ref<InstanceType<typeof AgentCatalogPanel> | null>(null);
const historyVisible = ref(false);
const maintenance = useAgentMaintenanceStore();
const gatewayStore = useGatewayStore();
void maintenance.recover();
const content = ref<HTMLElement | null>(null);
const model = reactive(useAgentDashboard({ active: toRef(props, "active"), cliRuntime: toRef(props, "cliRuntime"), runtime: toRef(props, "runtimeSnapshot") }));
const wsl = useAgentWslStore();
const visiblePages = computed(() => agentWorkspacePages.filter((page) => page.value !== "environments" || wsl.supported === true));
const visiblePageMap = computed(() => new Map(visiblePages.value.map((page) => [page.value, page])));
const lastGroupPage = reactive<Partial<Record<AgentWorkspaceGroupId, AgentWorkspacePage>>>({});
const visibleGroups = computed(() =>
  agentWorkspaceGroups
    .map((group) => {
      const pages = group.pages
        .map((id) => visiblePageMap.value.get(id))
        .filter((page): page is (typeof agentWorkspacePages)[number] => Boolean(page));
      return {
        ...group,
        label: pages.length === 1 ? pages[0]!.label : group.label,
        pages,
      };
    })
    .filter((group) => group.pages.length > 0),
);
const activeGroup = computed(
  () => visibleGroups.value.find((group) => group.pages.some((page) => page.value === model.navigation.page))
    ?? visibleGroups.value[0]
    ?? null,
);
watch(
  () => model.navigation.page,
  (page) => {
    const group = visibleGroups.value.find((item) => item.pages.some((candidate) => candidate.value === page));
    if (group) lastGroupPage[group.id] = page;
  },
  { immediate: true },
);
function openGroup(groupId: AgentWorkspaceGroupId) {
  const group = visibleGroups.value.find((item) => item.id === groupId);
  if (!group || !group.pages.length) return;
  const preferred = lastGroupPage[groupId];
  const target = group.pages.some((page) => page.value === preferred)
    ? preferred!
    : group.pages[0]!.value;
  openPage(target);
}
watch([() => wsl.supported, () => model.navigation.page, () => model.navigation.sessionEnvironment?.kind, () => props.active], ([supported, page, environment, active]) => {
  if (supported !== false) return;
  if (active && page === "environments") model.navigation.openPage("overview");
  if (environment === "wsl") model.navigation.sessionEnvironment = null;
}, { immediate: true, flush: "sync" });
const instructionsOpened = ref(model.navigation.page === "instructions");
const environmentsOpened = ref(model.navigation.page === "environments");
watch(() => model.navigation.page, (page) => { if (page === "instructions") instructionsOpened.value = true; if (page === "environments") environmentsOpened.value = true; });
const sessionOpened = ref(model.navigation.page === "sessions");
watch(() => model.navigation.page, (page) => { if (page === "sessions") sessionOpened.value = true; });
const projectsOpened = ref(model.navigation.page === "projects");
watch(() => model.navigation.page, (page) => { if (page === "projects") projectsOpened.value = true; });
const catalogOpened = useFirstOpenLatch(() => !["overview", "projects", "sessions", "instructions", "environments"].includes(model.navigation.page));
const recommendationOpened = useFirstOpenLatch(() => recommendationVisible.value);
const installedCards = computed(() =>
  model.cards.filter((card) => isAgentDetectedTier(card.presenceTier)),
);
const uninstalledCards = computed(() =>
  model.cards.filter((card) => !isAgentDetectedTier(card.presenceTier)),
);
const showUninstalledManual = ref(false);
const uninstalledExpanded = computed(() =>
  showUninstalledManual.value
  || installedCards.value.length === 0
  || Boolean(model.navigation.query.trim())
  || Boolean(model.navigation.agentFilter),
);
const installedAgentsForSelect = computed(() =>
  props.cliRuntime.agents.filter((agent) => model.detectedKinds.has(agent.kind)),
);
const uninstalledAgentsForSelect = computed(() =>
  props.cliRuntime.agents.filter((agent) => !model.detectedKinds.has(agent.kind)),
);
const drag = reactive(useCardDragSort({
  items: installedCards,
  getId: (card) => card.agent.kind,
  gridSelector: ".agent-overview-grid.is-installed-grid",
  dataId: "agentKind",
  reorder: model.reorderCards,
  onError: (error) => Message.error(error instanceof Error ? error.message : String(error)),
}));
const orderedCards = computed(() => drag.orderedGroups.get("") ?? []);
const sortAnnouncement = ref("");
function cancelCardDrag() { if (drag.state.id) drag.reset(true); }
function suppressDragClick(event: MouseEvent) {
  if (!drag.clickSuppressed) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  drag.clickSuppressed = false;
}
async function moveCard(kind: AgentCliKind, event: KeyboardEvent) {
  if (event.target !== event.currentTarget || !event.altKey) return;
  const step = ["ArrowLeft", "ArrowUp"].includes(event.key) ? -1 : ["ArrowRight", "ArrowDown"].includes(event.key) ? 1 : 0;
  if (!step) return;
  event.preventDefault();
  cancelCardDrag();
  const ids = orderedCards.value.map((card) => card.agent.kind);
  const index = ids.indexOf(kind);
  const target = index + step;
  if (index < 0 || target < 0 || target >= ids.length) return;
  ids.splice(index, 1);
  ids.splice(target, 0, kind);
  try {
    await model.reorderCards(ids);
    const label = model.cards.find((card) => card.agent.kind === kind)?.agent.label ?? "Agent";
    sortAnnouncement.value = `${label} 已移至第 ${target + 1} 位`;
  } catch (error) { Message.error(error instanceof Error ? error.message : String(error)); }
}
watch(() => [props.active, model.navigation.navigationRevision, model.navigation.query], cancelCardDrag, { flush: "sync" });
const native = model.environment.assets;
// 每个窗口一个闸门：首次可见后保持挂载，关闭再打开不丢草稿。
const historyOpened = useFirstOpenLatch(() => historyVisible.value);
const configurationEditorOpened = useFirstOpenLatch(() => model.configuration.editor.visible);
const configurationPreviewOpened = useFirstOpenLatch(() => model.configuration.previewVisible);
const configurationAccessOpened = useFirstOpenLatch(() => Boolean(model.configuration.accessConfirmation));
const catalogDetailOpened = useFirstOpenLatch(() => model.catalog.detailVisible);
const catalogDefinitionOpened = useFirstOpenLatch(() => model.catalog.editorVisible);
// 定义编辑器带 CodeMirror，只在真正编辑/查看定义时才加载。
const catalogDefinitionFormOpened = useFirstOpenLatch(() => model.resource.definitionVisible);
const catalogPlanOpened = useFirstOpenLatch(() => model.catalog.planVisible);
const catalogRelationsOpened = useFirstOpenLatch(() => model.catalog.relations.visible);
const installationOpened = useFirstOpenLatch(() => model.installation.lifecycle.visible);
const assetDetailOpened = useFirstOpenLatch(() => native.drawerVisible);
const assetPlanOpened = useFirstOpenLatch(() => native.planVisible);
const assetAccessOpened = useFirstOpenLatch(() => Boolean(native.accessConfirmation));
const hookPlanOpened = useFirstOpenLatch(() => model.hooks.planVisible);
const launchProviderOpened = useFirstOpenLatch(() => Boolean(model.launchKind));
const selfCheckOpened = useFirstOpenLatch(() => model.selfCheck.visible);
// 维护计划的差异对照带虚拟列表，只在真的有计划时才加载。
const maintenancePlanOpened = useFirstOpenLatch(() => Boolean(maintenance.preview));
const selectedNativeOperations = computed(() => native.operations.filter((operation) => model.navigation.operationDetails?.kind === "native"
  && model.navigation.operationDetails.id === operation.id));
const taskRecoveryError = computed(() => [...new Set([model.catalogStore.recoveryError, model.lifecycleStore.recoveryError, maintenance.recoveryError, native.operationRecoveryError].filter(Boolean))].join("；"));
const operationAssetLabels = computed(() => Object.fromEntries((model.environment.inventory?.assets ?? []).map((asset) => [asset.stableId, asset.label || asset.nativeId])));
const sourceContext = computed(() => native.selectedSource ? native.catalog.indexes.contexts.get(native.selectedSource.contextId) ?? null : null);
const sourceInstallations = computed(() => (sourceContext.value?.compatibleInstallationIds ?? []).flatMap((id) => {
  const installation = native.catalog.indexes.installations.get(id); return installation ? [installation] : [];
}));
const affectedAssets = computed(() => (native.pendingPlan?.affectedAssetIds ?? []).map((id) => ({ id, label: operationAssetLabels.value[id] || id })));
const affectedInstallations = computed(() => (native.pendingPlan?.affectedInstallationIds ?? []).map((id) => {
  const installation = native.catalog.indexes.installations.get(id); return { id, label: installation?.label || id, path: installation?.executablePath ?? null };
}));
const launchLabel = computed(() => props.cliRuntime.agents.find((agent) => agent.kind === model.launchKind)?.label || "Agent");
const operationIndex = computed(() => {
  const busy = new Set<string>();
  const latest = new Map<string, AgentCatalogOperation>();
  for (const operation of Object.values(model.catalogStore.operations)) {
    if (operation.phase !== "completed" && model.catalogStore.polling[operation.id]) busy.add(operation.assetId);
    const previous = latest.get(operation.assetId);
    if (!previous || operation.createdAt > previous.createdAt) latest.set(operation.assetId, operation);
  }
  return { busy, latest };
});
watch(() => model.loading, (loading) => emit("refreshing", loading), { immediate: true });
watch(() => model.navigation.page, () => { if (content.value) content.value.scrollTop = 0; }, { flush: "post" });
watch(() => props.active, (active) => { if (!active) { model.invalidate(); model.catalog.invalidate(); } }, { flush: "sync" });
watch(() => model.catalog.selectedId, () => native.closeDetail(), { flush: "sync" });
function launch(providerId: string) {
  const kind = model.launchKind;
  const provider = props.providers.find((item) => item.identity.id === providerId);
  model.launchKind = null;
  if (props.active && kind && provider) emit("launch", provider, kind);
}
function refresh() { if (model.navigation.page === "instructions") return instructionsPanel.value?.refresh(); if (model.navigation.page === "environments") return wslPanel.value?.refresh(); if (model.navigation.page === "sessions") return sessionPanel.value?.refresh(); emit("refreshRuntime"); return model.refresh(); }
function refreshCard(kind: AgentCliKind) { emit("refreshRuntime"); return model.refreshCard(kind); }
function busyAsset(id: string) { return Boolean(model.catalog.libraryBusy[id] || model.catalogStore.starting[id] || operationIndex.value.busy.has(id)); }
function assetError(id: string) {
  const latest = operationIndex.value.latest.get(id);
  return model.catalog.libraryErrors[id] || model.catalogStore.startErrors[id] || (latest && model.catalogStore.errors[latest.id]) || "";
}
function recoverTasks() { void Promise.allSettled([model.catalogStore.recover(), model.lifecycleStore.recover(), maintenance.recover(), native.recoverOperations()]); }
function openCatalogNative(id: string) { model.catalog.management.close(); model.openNative(id); }
function selectAgent(value: unknown) { model.navigation.selectAgent(props.cliRuntime.agents.find((agent) => agent.kind === value)?.kind ?? null); }
function openLibrary(id: string | null = null) {
  catalogPanel.value?.clearFilters?.();
  model.navigation.openLibrary(id);
  const revision = model.navigation.navigationRevision;
  if (id) void nextTick(() => {
    if (model.navigation.navigationRevision === revision) catalogPanel.value?.revealAsset?.(id);
  });
}
function openPage(page: AgentWorkspacePage) {
  if (page === "library") openLibrary();
  else model.navigation.openPage(page);
}
function openProjectSessions(workspaceIds: string[]) {
  model.navigation.selectSessionWorkspace(workspaceIds);
  model.navigation.openSessions("history");
}
function editLibraryDefinition(id: string) {
  const asset = model.catalog.catalog?.assets.find((asset) => asset.id === id);
  if (asset?.ownership === "managed") void model.catalog.openEditor(id, asset.category);
}
function openHookInstallation(kind: AgentCliKind, id: string) {
  model.installation.open(kind, id);
}
defineExpose({ refresh });
</script>

<template>
  <main class="agent-dashboard" aria-label="Agent 工作台">
    <header class="agent-dashboard-navigation">
      <nav aria-label="Agent 管理分类">
        <button
          v-for="group in visibleGroups"
          :key="group.id"
          type="button"
          :class="{ active: activeGroup?.id === group.id }"
          :aria-current="activeGroup?.id === group.id ? 'page' : undefined"
          @click="openGroup(group.id)"
        >
          <AgentWorkspaceIcon :page="group.iconPage" />
          <span>{{ group.label }}</span>
        </button>
      </nav>
      <div class="agent-workspace-context">
        <a-button type="text" size="small" @click="historyVisible = true"><template #icon><History :size="16" /></template>配置历史</a-button>
        <a-select v-if="!['instructions', 'environments'].includes(model.navigation.page)" :model-value="model.navigation.agentFilter || ''" size="small" class="agent-workspace-agent-select" aria-label="筛选 Agent" @change="selectAgent">
          <a-option value="">全部 Agent</a-option>
          <a-optgroup v-if="installedAgentsForSelect.length" :label="`已检测到 (${installedAgentsForSelect.length})`">
            <a-option v-for="agent in installedAgentsForSelect" :key="agent.kind" :value="agent.kind">
              <span class="agent-workspace-agent-option"><span class="agent-workspace-agent-dot" aria-hidden="true" /><AgentCliIcon :kind="agent.kind" :size="16" />{{ agent.label }}</span>
            </a-option>
          </a-optgroup>
          <a-optgroup v-if="uninstalledAgentsForSelect.length" :label="`未安装 (${uninstalledAgentsForSelect.length})`">
            <a-option v-for="agent in uninstalledAgentsForSelect" :key="agent.kind" :value="agent.kind">
              <span class="agent-workspace-agent-option is-uninstalled"><AgentCliIcon :kind="agent.kind" :size="16" />{{ agent.label }}</span>
            </a-option>
          </a-optgroup>
        </a-select>
        <div v-if="!['sessions', 'projects', 'environments'].includes(model.navigation.page)" class="agent-workspace-scope"><AgentWorkspaceScopeSelect :model-value="model.navigation.workspacePath || ''" :options="model.workspaceOptions" @update:model-value="model.navigation.selectWorkspace($event || undefined)" /></div>
      </div>
    </header>
    <nav
      v-if="activeGroup && activeGroup.pages.length > 1"
      class="agent-dashboard-subnav"
      :aria-label="`${activeGroup.label}子分类`"
    >
      <button
        v-for="page in activeGroup.pages"
        :key="page.value"
        type="button"
        :class="{ active: model.navigation.page === page.value }"
        :aria-current="model.navigation.page === page.value ? 'page' : undefined"
        @click="openPage(page.value)"
      >
        <AgentWorkspaceIcon :page="page.value" />
        <span>{{ page.label }}</span>
      </button>
    </nav>
    <div ref="content" class="agent-dashboard-content" :class="{ 'has-catalog': !['overview', 'projects', 'sessions'].includes(model.navigation.page), 'has-project-wall': model.navigation.page === 'projects', 'has-sessions': model.navigation.page === 'sessions' }" @scroll="cancelCardDrag">
      <p v-if="taskRecoveryError" class="agent-workspace-error" role="alert">{{ taskRecoveryError }}<a-button type="text" size="small" :loading="model.catalogStore.recovering || model.lifecycleStore.recovering || maintenance.recovering" @click="recoverTasks">重新读取任务状态</a-button></p>
      <template v-if="model.navigation.page === 'overview'">
        <header class="agent-section-toolbar agent-overview-toolbar">
          <p class="agent-overview-summary">
            <span>已检测到 <strong>{{ model.installedCount }}</strong> / 共 {{ model.cards.length }} 个 Agent</span>
            <span v-if="model.runningAgentCount > 0" class="agent-overview-summary-pill is-running">{{ model.runningAgentCount }} 个运行中</span>
            <span v-if="model.updatableCount > 0" class="agent-overview-summary-pill is-update">{{ model.updatableCount }} 个可更新</span>
            <button
              type="button"
              class="agent-overview-summary-pill"
              :class="gatewayStore.status?.running ? 'is-running' : ''"
              style="display: inline-flex; align-items: center; gap: 4px; cursor: pointer; border: 1px solid var(--border-subtle);"
              :title="gatewayStore.status?.running
                ? `本地路由网关运行中 (${gatewayStore.status.baseUrl})，点击管理路由与一键网关临时 CLI`
                : '本地路由网关未启动，点击打开配置与一键启动'"
              @click="gatewayStore.openDrawer('overview')"
            >
              <Radio :size="12" aria-hidden="true" />
              {{ gatewayStore.status?.running ? `本地网关 :${gatewayStore.status.port}` : "本地网关未启动" }}
            </button>
            <a-button
              v-if="model.navigation.query.trim() || model.navigation.agentFilter"
              type="text"
              size="mini"
              @click="model.navigation.query = ''; model.navigation.agentFilter = null"
            >重置筛选</a-button>
          </p>
          <div class="agent-inline-actions"><WorkspaceLayoutSwitch :model-value="layout" @update:model-value="layoutStore.setBoardLayout('agents', $event)" /><a-button size="small" @click="recommendationVisible = true"><template #icon><Sparkles :size="16" /></template>中转站推荐</a-button><a-button size="small" @click="model.openSelfCheck()"><template #icon><ShieldCheck :size="16" /></template>环境自检</a-button><a-button size="small" :loading="model.lifecycleStore.checkingVersions" @click="model.lifecycleStore.refresh('force')"><template #icon><RefreshCw :size="16" /></template>检查更新</a-button></div>
        </header>
        <p v-if="model.error || model.lifecycleStore.error" class="agent-workspace-error" role="alert">{{ model.error || model.lifecycleStore.error }}</p>
        <div v-if="!model.cards.length" class="agent-workspace-empty">
          <span>{{ model.navigation.query || model.navigation.agentFilter ? '没有匹配的 Agent，可重置筛选查看全部（支持按名称、版本、路径或“已安装 / 运行中 / 可更新”搜索）' : model.loading ? '正在检测本机 Agent CLI…' : '未发现可用的 Agent CLI。安装后可在这里管理配置、Skill 和会话。' }}</span>
          <a-button v-if="model.navigation.query || model.navigation.agentFilter" size="small" @click="model.navigation.query = ''; model.navigation.agentFilter = null">重置筛选</a-button>
          <a-button v-else-if="!model.loading" size="small" @click="model.refresh()">重新检测</a-button>
        </div>
        <template v-else>
          <TransitionGroup v-if="orderedCards.length" tag="div" name="agent-card-sort" class="agent-overview-grid is-installed-grid" :class="{ 'is-list': layout === 'list' }"><AgentOverviewCard v-for="card in orderedCards" :key="card.agent.kind" v-bind="card" :binding="bindingFor(card.agent.kind)" :loading="model.loading" :list="layout === 'list'"
            class="agent-card-sortable" :class="{ 'agent-card-sort-placeholder': drag.state.dragging && drag.state.id === card.agent.kind, 'agent-card-sort-target': drag.overId === card.agent.kind }"
            tabindex="0" :aria-label="`${card.agent.label}，可拖拽排序，按 Alt 加方向键调整位置`"
            @pointerdown="drag.handlePointerDown(card, $event)" @dragstart.prevent @click.capture="suppressDragClick" @keydown="moveCard(card.agent.kind, $event)"
            @assets="model.navigation.openPage($event, card.agent.kind)" @hooks="model.navigation.openPage('hook', card.agent.kind)"
            @open-file="model.openConfigurationFile(card.agent.kind, $event)"
            @refresh="refreshCard(card.agent.kind)" @documentation="model.openDocumentation(card.agent.kind)"
            @installation="model.installation.open(card.agent.kind)" @installation-guide="model.openDocumentation(card.agent.kind, 'installation')"
            @history="model.navigation.openSessions('history', card.agent.kind)" @runtime="model.navigation.openSessions('active', card.agent.kind)" @launch="model.launchKind = card.agent.kind" /></TransitionGroup>
          <section v-if="uninstalledCards.length" class="agent-overview-uninstalled-section" aria-label="未安装的 Agent">
            <button
              v-if="installedCards.length > 0 && !model.navigation.query.trim() && !model.navigation.agentFilter"
              type="button"
              class="agent-overview-uninstalled-toggle"
              :aria-expanded="uninstalledExpanded"
              @click="showUninstalledManual = !showUninstalledManual"
            >
              <ChevronDown v-if="uninstalledExpanded" :size="14" aria-hidden="true" />
              <ChevronRight v-else :size="14" aria-hidden="true" />
              <span>未安装的 Agent（{{ uninstalledCards.length }}）</span>
              <span>{{ uninstalledExpanded ? '点击收起' : '点击展开查看或指定路径' }}</span>
            </button>
            <div v-if="uninstalledExpanded" class="agent-overview-grid" :class="{ 'is-list': layout === 'list' }">
              <AgentOverviewCard
                v-for="card in uninstalledCards"
                :key="card.agent.kind"
                v-bind="card"
                :binding="bindingFor(card.agent.kind)"
                :loading="model.loading"
                :list="layout === 'list'"
                @assets="model.navigation.openPage($event, card.agent.kind)"
                @hooks="model.navigation.openPage('hook', card.agent.kind)"
                @open-file="model.openConfigurationFile(card.agent.kind, $event)"
                @refresh="refreshCard(card.agent.kind)"
                @documentation="model.openDocumentation(card.agent.kind)"
                @installation="model.installation.open(card.agent.kind)"
                @installation-guide="model.openDocumentation(card.agent.kind, 'installation')"
                @history="model.navigation.openSessions('history', card.agent.kind)"
                @runtime="model.navigation.openSessions('active', card.agent.kind)"
                @launch="model.launchKind = card.agent.kind"
              />
            </div>
          </section>
        </template>
        <span class="agent-card-sort-announcement" role="status">{{ sortAnnouncement }}</span>
        <Teleport to="body"><AgentOverviewCard v-if="drag.draggedItem" v-bind="drag.draggedItem" :loading="model.loading" :list="layout === 'list'" class="agent-card-sort-preview" :style="drag.dragStyle" aria-hidden="true" inert /></Teleport>
      </template>
      <AgentHookPanel v-else-if="model.navigation.page === 'hook'" :catalog="model.catalog.catalog" :agents="cliRuntime.agents" :detected-kinds="model.detectedKinds" :agent-filter="model.navigation.agentFilter" :query="model.navigation.query" :focused-asset-id="model.focusedHookId" :center="model.environment" :hooks="model.hooks" :loading="model.loading" :error="model.error" :busy="busyAsset" :row-error="assetError" @installation="openHookInstallation" @detail="model.catalog.openDetail" @create="model.catalog.openEditor(null, $event)" @action="model.catalog.openPlan" :agent-selection="model.catalog.management.selection" :agent-panel="model.catalog.management.panel" :agent-loading="model.catalog.management.loading" :agent-error="model.catalog.management.error" @manage="model.catalog.openAgentPanel" @retry="model.catalog.management.retry" @native="openCatalogNative" />
      <AgentCatalogPanel v-else-if="catalogOpened && !['projects', 'sessions', 'instructions', 'environments'].includes(model.navigation.page)" ref="catalogPanel" :focused-asset-id="model.navigation.page === 'library' ? model.navigation.libraryAssetId : null" @edit="editLibraryDefinition" :catalog="model.catalog.catalog" :page="model.navigation.page" :query="model.navigation.query" :agent-filter="model.navigation.agentFilter" :agents="cliRuntime.agents" :loading="model.loading" :error="model.error" :busy="busyAsset" :row-error="assetError" @detail="model.catalog.openDetail" @create="model.catalog.openEditor(null, $event)" @action="model.catalog.openPlan" :agent-selection="model.catalog.management.selection" :agent-panel="model.catalog.management.panel" :agent-loading="model.catalog.management.loading" :agent-error="model.catalog.management.error" @manage="model.catalog.openAgentPanel" @retry="model.catalog.management.retry" @native="openCatalogNative" />
      <AgentInstructionsPanel v-if="instructionsOpened" v-show="model.navigation.page === 'instructions'" ref="instructionsPanel" :active="active && model.navigation.page === 'instructions'" :agents="cliRuntime.agents" :detected-kinds="model.detectedKinds" :workspace="model.navigation.workspacePath" :query="model.navigation.queries.instructions ?? ''" />
      <AgentWslPanel v-if="wsl.supported === true && environmentsOpened" v-show="model.navigation.page === 'environments'" ref="wslPanel" :active="active && model.navigation.page === 'environments'" :agents="cliRuntime.agents" :query="model.navigation.queries.environments ?? ''" />
      <AgentProjectPanel v-if="projectsOpened" v-show="model.navigation.page === 'projects'" :active="active && model.navigation.page === 'projects'" :providers="providers" :installations="model.installations" :cli-runtime="cliRuntime" :runtime-snapshot="runtimeSnapshot" :activating-id="activatingId" @refresh-runtime="emit('refreshRuntime')" @activate-runtime="emit('activateRuntime', $event)" @open-sessions="openProjectSessions" @launch="(provider, kind, context) => emit('launch', provider, kind, context)" />
      <AgentSessionPanel v-if="sessionOpened" v-show="model.navigation.page === 'sessions'" ref="sessionPanel" :active="active" :providers="providers" :installations="model.installations" :cli-runtime="cliRuntime" :detected-kinds="model.detectedKinds" :runtime-snapshot="runtimeSnapshot" :runtime-sessions="model.runtimeSessions" :runtime-loading="runtimeLoading" :activating-id="activatingId" @refresh-runtime="emit('refreshRuntime')" @activate-runtime="emit('activateRuntime', $event)" @launch="(provider, kind, context) => emit('launch', provider, kind, context)" @open-projects="model.navigation.openPage('projects')" />
    </div>
    <a-drawer :visible="Boolean(model.navigation.operationDetails)" width="min(820px, calc(100vw - 32px))" :footer="false" title="任务详情" class="agent-workspace-drawer" closable mask-closable esc-to-close unmount-on-close @cancel="model.navigation.closeOperation">
      <div v-if="model.navigation.operationDetails" class="agent-modal-body">
        <AgentAssetOperationList v-if="model.navigation.operationDetails.kind === 'native'" :operations="selectedNativeOperations" :asset-labels="operationAssetLabels" :busy="native.operationBusy" :error="native.operationRecoveryError" @cancel="native.cancelOperation" @verify="native.verifyOperation" @refresh="native.recoverOperations" />
        <AgentMaintenanceOperation v-else-if="model.navigation.operationDetails.kind === 'maintenance'" :id="model.navigation.operationDetails.id" />
        <AgentOperationPanel v-else :selection="model.navigation.operationDetails" :selected-paths="model.installation.selectedPaths" :saving-path="model.installation.savingPath" :path-errors="model.installation.pathErrors" @use-path="model.installation.savePath" />
      </div>
    </a-drawer>
    <AgentHistoryDrawer v-if="historyOpened" :visible="historyVisible" @close="historyVisible = false" />
    <AgentMaintenancePlanModal v-if="maintenancePlanOpened" />
    <AgentConfigurationEditorModal v-if="configurationEditorOpened" :model="model.configuration.editor" :sources="model.configuration.sources" @open-source="model.configuration.openFile">
      <template #file-actions="{ sourceId }"><AgentConfigurationFileActions :source="model.configuration.editorSource(sourceId)" :busy="model.configuration.opening[sourceId]" @action="(source, action) => model.configuration.action(source.sourceId, action, source)" /></template>
    </AgentConfigurationEditorModal>
    <AgentConfigurationPreviewModal v-if="configurationPreviewOpened" :model="model.configuration" />
    <AgentAssetAccessModal v-if="configurationAccessOpened" :confirmation="model.configuration.accessConfirmation" @close="model.configuration.closeAccessConfirmation" @confirm="model.configuration.confirmAccess" />
    <AgentCatalogDetailDrawer v-if="catalogDetailOpened" :busy="Boolean(model.resource.asset && busyAsset(model.resource.asset.id))" :visible="model.catalog.detailVisible" :asset="model.resource.asset" :catalog="model.catalog.catalog" :resource="model.resource" :agents="cliRuntime.agents" :library-busy="model.catalog.libraryBusy" :library-errors="model.catalog.libraryErrors" :focused-feature="model.catalog.selectedFeature" @close="model.resource.close" @native="model.openNative" @library="openLibrary" @adopt="model.catalog.adoptBinding" @delete="model.catalog.deleteDefinition" @relation="model.catalog.relations.open" @detail="model.catalog.openDetail" @action="(action, targets) => model.resource.asset && model.catalog.openPlan(model.resource.asset.id, action, targets)">
      <template #definition><AgentCatalogDefinitionForm v-if="catalogDefinitionFormOpened" :visible="model.catalog.editorVisible" :editing-asset-id="model.catalog.editorAssetId" :definition="model.catalog.editorDefinition" :initial-draft="model.catalog.editorDraft" :category="model.catalog.editorCategory" :agents="cliRuntime.agents" :preferred-agent-kind="model.resource.sharedAgentKind ?? model.navigation.agentFilter" :loading="model.catalog.editorLoading" :saving="model.catalog.editorSaving" :error="model.catalog.editorError" embedded @retry="model.resource.reloadShared" @close="model.resource.close" @save="model.resource.saveShared" @apply="model.resource.applyShared" /></template>
    </AgentCatalogDetailDrawer>
    <AgentCatalogDefinitionModal v-if="catalogDefinitionOpened && (!model.catalog.detailVisible || !model.catalog.editorAssetId)" :visible="model.catalog.editorVisible" :editing-asset-id="model.catalog.editorAssetId" :definition="model.catalog.editorDefinition" :initial-draft="model.catalog.editorDraft" :category="model.catalog.editorCategory" :agents="cliRuntime.agents" :preferred-agent-kind="model.navigation.agentFilter" :loading="model.catalog.editorLoading" :saving="model.catalog.editorSaving" :error="model.catalog.editorError" @close="model.catalog.closeEditor" @retry="model.catalog.retryEditor" @save="model.catalog.saveDefinition" @apply="model.catalog.saveAndApply" />
    <AgentCatalogPlanModal v-if="catalogPlanOpened" :can-return-to-editor="model.catalog.canReturnToEditor" :comparison-asset-id="model.catalog.comparisonAssetId" :name="model.catalog.planName" :visible="model.catalog.planVisible" :catalog="model.catalog.catalog" :action="model.catalog.planAction" :choices="model.catalog.targetChoices" :selection="model.catalog.configurationSelection" :selected="model.catalog.selectedTargets" :plan="model.catalog.pendingPlan" :preparing="model.catalog.preparing" :error="model.catalog.planError" :expired="model.catalog.planExpired" :can-confirm="model.catalog.canConfirm" @close="model.catalog.closePlan" @select="model.catalog.setTargets" @prepare="model.catalog.preparePlan" @confirm="model.catalog.confirmPlan" @compare="model.catalog.relations.open" />
    <AgentCatalogRelationModal v-if="catalogRelationsOpened" :visible="model.catalog.relations.visible" :preview="model.catalog.relations.preview" :intent="model.catalog.relations.intent" :agents="cliRuntime.agents" :loading="model.catalog.relations.loading" :error="model.catalog.relations.error" :expired="model.catalog.relations.expired" :can-confirm="model.catalog.relations.canConfirm" :can-back="model.catalog.relations.canBack" @close="model.catalog.relations.close" @retry="model.catalog.relations.retry" @back="model.catalog.relations.back" @choose="model.catalog.relations.choose" @confirm="model.catalog.relations.confirm" />
    <AgentInstallationModal v-if="installationOpened" :model="model.installation" :center="model.environment" :hooks="model.hooks" @hooks="model.navigation.openPage('hook', $event)" @installation-guide="model.openDocumentation($event, 'installation')" />
    <AgentAssetDetailDrawer v-if="assetDetailOpened" :visible="native.drawerVisible && !model.catalog.detailVisible" :detail="native.selectedDetail" :source="native.selectedSource" :source-context="sourceContext" :source-installations="sourceInstallations" :preview="native.preview" :preview-state="native.previewState" :preview-error="native.previewError" :copied-path-id="native.copiedPathId" :busy="native.rowBusy" :error="native.rowError" @close="native.closeDetail" @detail="model.openNative" @source="native.openSourceDetail" @action="native.action" @copy="native.copyPath" @hook="model.showHook" />
    <AgentAssetPlanModal v-if="assetPlanOpened" :visible="native.planVisible" :plan="native.pendingPlan" :preparing="Boolean(native.planningAssetId)" :error="native.planError" :expired="native.planExpired" :can-apply="native.canApplyPlan" :affected-assets="affectedAssets" :affected-installations="affectedInstallations" @close="native.closePlan" @retry="native.retryPlan" @confirm="native.confirmPlan" />
    <AgentAssetAccessModal v-if="assetAccessOpened" :confirmation="native.accessConfirmation" @close="native.closeAccessConfirmation" @confirm="native.confirmAccess" />
    <AgentHookPlanModal v-if="hookPlanOpened" :visible="model.hooks.planVisible" :plan="model.hooks.pendingPlan" :can-apply="model.hooks.canApplyPlan" @close="model.hooks.closePlan" @confirm="model.confirmHookPlan" />
    <AgentLaunchProviderModal v-if="launchProviderOpened" :visible="Boolean(model.launchKind)" :agent-label="launchLabel" :providers="providers" @close="model.launchKind = null" @select="launch" />
    <AgentSelfCheckModal v-if="selfCheckOpened" :visible="model.selfCheck.visible" :loading="model.selfCheck.loading" :error="model.selfCheck.error" :report="model.selfCheck.report" @close="model.closeSelfCheck()" @refresh="model.refreshSelfCheck()" />
    <ProviderRecommendationModal v-if="recommendationOpened" :visible="recommendationVisible" :providers="providers" :agent="recommendationAgent" @close="recommendationVisible = false" @switch="(provider, cliKind, model) => emit('switchCliConfig', provider, cliKind, model)" />
  </main>
</template>
