<script setup lang="ts">
import { computed, defineAsyncComponent, onBeforeUnmount, onMounted, ref, watch, type CSSProperties } from "vue";
import { Message } from "@arco-design/web-vue";
import { listen, type UnlistenFn } from "../api/transport";
import { getGatewayStatus, isGatewayAvailable, startGateway } from "../api/gateway";
import type { GatewayStatus } from "../stores/provider-types";
import { useGatewayStore } from "../stores/gateway";
import { useSettingsStore } from "../stores/settings";
import {
  auditGatewayRoutingGroups,
  listExceededGatewayGroupBudgets,
} from "./gateway/gatewayFormat";
import { createVirtualGatewayProvider } from "../utils/gatewayProvider";
import OAuthWorkspace from "./oauth/OAuthWorkspace.vue";
import { useOAuthAccountStore } from "../stores/oauth-accounts";
import type { ProviderProtocol } from "../stores/provider-types";
import AppTopbar from "./AppTopbar.vue";
import ProviderBoard from "./ProviderBoard.vue";
import { useAgentWorkspaceStore } from "../stores/agent-workspace";
import { useFirstOpenLatch } from "../composables/useFirstOpenLatch";
import { useHostCapabilities } from "../composables/useHostCapabilities";
import type {
  CliRuntimeSnapshot,
  AgentRuntimeSnapshot,
  AgentCliKind,
  AgentRuntimeSession,
  Provider,
  ProviderApiKeyOption,
  TemporaryCliLaunchContext,
} from "../stores/providers";
import type { ProviderAppImportTarget } from "../stores/provider-types";
import type { ProviderCardTone } from "../utils/provider-display";
import { providerCardStatusTone, providerHasNoAvailableBalance } from "../utils/provider-display";
import { providerNeedsCheckIn } from "../utils/provider-actions";
import { providerMatchesSearch } from "../utils/provider-filters";
import { useAgentLifecycleStore } from "../stores/agent-lifecycle";
import type { BackgroundTask } from "../composables/useBackgroundTaskCenter";
import type { LivenessSettings } from "../utils/provider-liveness";

interface ProviderDragState {
  providerId: string | null;
  dragging: boolean;
}

const props = defineProps<{
  loading: boolean;
  initialized: boolean;
  loadError: string | null;
  storageBlockedError?: string | null;
  restoringBackup?: boolean;
  providers: Provider[];
  /// 卡片测活线回落用的全局目标；与详情、推荐使用同一套解析。
  settings?: LivenessSettings;
  providerSections: { key: string; label: string; providers: Provider[] }[];
  cliRuntime: CliRuntimeSnapshot;
  agentRuntimeSnapshot: AgentRuntimeSnapshot;
  runtimeLoading: boolean;
  activatingRuntimeId: string | null;
  announcementsLoaded: boolean;
  announcementsAvailable: boolean;
  announcementsLoading: boolean;
  announcementTotalCount: number;
  announcementUnreadCount: number;
  announcementErrorCount: number;
  backgroundTasks: BackgroundTask[];
  recentBackgroundTasks: BackgroundTask[];
  backgroundTaskCount: number;
  backgroundTaskAttentionCount: number;
  backgroundTaskAmbientCount: number;
  switchingCliConfig: { providerId: string; cliKind: AgentCliKind } | null;
  refreshInProgress: boolean;
  refreshQueuedProviderIds?: ReadonlySet<string>;
  globalCheckInInProgress: boolean;
  appVersion: string;
  checkingForUpdate: boolean;
  checkingInProviderIds: string[];
  probingCapabilitiesProviderId: string | null;
  providerDrag: ProviderDragState;
  dragOverProviderId: string | null;
  draggedProvider: Provider | null;
  dragStyle: CSSProperties;
  providerCardTone: (provider: Provider) => ProviderCardTone;
  cardStatusTooltip: (provider: Provider) => string;
  showLivenessTimeline: (provider: Provider) => boolean;
}>();

const oauth = useOAuthAccountStore();
const gatewayStore = useGatewayStore();
const settingsStore = useSettingsStore();
const searchQuery = ref("");
const agentWorkspace = useAgentWorkspaceStore();
const { agentAvailable, ensure: ensureHostCapabilities } = useHostCapabilities();
void ensureHostCapabilities();
watch(agentAvailable, (available) => {
  if (!available) agentWorkspace.setView("providers");
}, { immediate: true });
const agentOpened = useFirstOpenLatch(() => agentWorkspace.view === "agents");
const agentRefreshing = ref(false);
// Agent 工作台只在第一次切到该视角时加载：它带着会话、目录和编辑器等
// 一整套面板，没必要压进中转站看板的首屏脚本里。
const AgentDashboard = defineAsyncComponent(() => import("./agent-workspace/AgentDashboard.vue"));
const AppCommandPalette = defineAsyncComponent(() => import("./AppCommandPalette.vue"));
const AppActionInboxDrawer = defineAsyncComponent(() => import("./AppActionInboxDrawer.vue"));
const AppShortcutsModal = defineAsyncComponent(() => import("./AppShortcutsModal.vue"));
const LocalGatewayDrawer = defineAsyncComponent(() => import("./LocalGatewayDrawer.vue"));
const lifecycleStore = useAgentLifecycleStore();
const commandPaletteVisible = ref(false);
const commandPaletteOpened = useFirstOpenLatch(() => commandPaletteVisible.value);
const actionInboxVisible = ref(false);
const actionInboxOpened = useFirstOpenLatch(() => actionInboxVisible.value);
const shortcutsVisible = ref(false);
const shortcutsOpened = useFirstOpenLatch(() => shortcutsVisible.value);
const gatewayVisible = computed({
  get: () => gatewayStore.drawerVisible,
  set: (value: boolean) => {
    if (value) gatewayStore.openDrawer();
    else gatewayStore.closeDrawer();
  },
});
const gatewayOpened = useFirstOpenLatch(() => gatewayVisible.value);
const gatewayStatus = computed({
  get: () => gatewayStore.status,
  set: (value: GatewayStatus | null) => {
    gatewayStore.setStatus(value);
  },
});
let unlistenOpenGateway: UnlistenFn | null = null;
let unlistenGatewayStatus: UnlistenFn | null = null;
onMounted(() => {
  if (!isGatewayAvailable()) return;
  void getGatewayStatus()
    .then((value) => { gatewayStore.setStatus(value); })
    .catch(() => {});
  void listen("open-gateway", () => {
    gatewayStore.openDrawer("overview");
  }).then((fn) => {
    unlistenOpenGateway = fn;
  }).catch(() => {});
  void listen<GatewayStatus>("gateway-status-changed", (event) => {
    gatewayStore.setStatus(event.payload);
  }).then((fn) => {
    unlistenGatewayStatus = fn;
  }).catch(() => {});
});
onBeforeUnmount(() => {
  unlistenOpenGateway?.();
  unlistenOpenGateway = null;
  unlistenGatewayStatus?.();
  unlistenGatewayStatus = null;
});
const inboxErrorCount = computed(() =>
  props.providers.filter((provider) => providerCardStatusTone(provider) === "error").length,
);
const inboxAttentionCount = computed(() => {
  let total = inboxErrorCount.value;
  for (const provider of props.providers) {
    if (!provider.runtime.enabled) continue;
    const tone = providerCardStatusTone(provider);
    if (tone === "warning" && providerNeedsCheckIn(provider)) total += 1;
    else if (tone !== "error" && providerHasNoAvailableBalance(provider)) total += 1;
  }
  if (agentAvailable.value) {
    const updatable = new Set(
      (lifecycleStore.catalog?.targets ?? [])
        .filter((target) => target.version?.state === "updateAvailable")
        .map((target) => target.agentKind),
    );
    total += updatable.size;
  }
  if (gatewayStatus.value?.activeCooldowns?.length) {
    total += gatewayStatus.value.activeCooldowns.length;
  }
  if (gatewayStatus.value?.budgetExceeded) {
    total += 1;
  }
  const exceededGroups = listExceededGatewayGroupBudgets(
    settingsStore.settings.gateway?.routingGroups,
    gatewayStatus.value?.groupSpend24h,
  );
  total += exceededGroups.length;
  const routeAudit = auditGatewayRoutingGroups(
    settingsStore.settings.gateway?.routingGroups,
    props.providers,
    gatewayStatus.value?.nodeHealth,
  );
  if (routeAudit.totalIssues > 0) {
    total += 1;
  }
  return total;
});
const dashboard = ref<{ refresh: () => unknown } | null>(null);
const currentSearch = computed(() => agentWorkspace.view === "agents" ? agentWorkspace.query : searchQuery.value);

function executeCommandPaletteAction(action: import("./AppCommandPalette.vue").CommandPaletteAction) {
  switch (action.type) {
    case "view":
      agentWorkspace.setView(action.view);
      if (action.view === "agents" && action.page) {
        agentWorkspace.openPage(action.page);
      }
      break;
    case "agent":
      agentWorkspace.setView("agents");
      agentWorkspace.openPage("overview");
      agentWorkspace.agentFilter = action.kind;
      break;
    case "provider":
      agentWorkspace.setView("providers");
      openProvider(action.provider, false);
      break;
    case "refreshAll":
      emit("refreshAll");
      break;
    case "checkInAll":
      emit("checkInAll");
      break;
    case "addProvider":
      agentWorkspace.setView("providers");
      emit("add");
      break;
    case "openUsageSummary":
      emit("openUsageSummary");
      break;
    case "openAnnouncements":
      emit("openSiteAnnouncements");
      break;
    case "openActionInbox":
      actionInboxVisible.value = true;
      break;
    case "openGateway":
      gatewayVisible.value = true;
      break;
    case "toggleGateway":
      void gatewayStore.toggleGatewayRunning();
      break;
    case "clearGatewayCooldowns":
      void gatewayStore.clearAllCooldowns();
      break;
    case "setGatewayDefaultGroup":
      void gatewayStore.setDefaultRoutingGroup(action.groupId);
      break;
    case "openShortcuts":
      shortcutsVisible.value = true;
      break;
    case "launchGatewayCli":
      void launchCliThroughGateway(action.kind);
      break;
    case "checkForUpdate":
      emit("checkForUpdate");
      break;
    case "settings":
      emit("settings");
      break;
  }
}

function updateSearch(value: string) {
  if (agentWorkspace.view === "agents") agentWorkspace.query = value;
  else searchQuery.value = value;
}

function refreshCurrentView() {
  if (agentWorkspace.view === "agents") void dashboard.value?.refresh();
  else emit("refreshAll");
}

function openRuntime(kind: AgentCliKind) {
  if (agentWorkspace.view === "agents") agentWorkspace.openSessions("active", kind);
  else emit("openAgentCliInstances", kind);
}

function matchesSearch(provider: Provider) {
  return providerMatchesSearch(provider, searchQuery.value);
}

const filteredProviderSections = computed(() => props.providerSections
  .map((section) => ({ ...section, providers: section.providers.filter(matchesSearch) }))
  .filter((section) => section.providers.length > 0));
function openProvider(provider: Provider, editing: boolean) {
  if (!editing) emit("cardClick", provider);
  else if (provider.actions.oauthAccount) oauth.openAccount(provider.identity.id);
  else emit("edit", provider);
}
function clearSearch() {
  searchQuery.value = "";
}

async function launchCliThroughGateway(cliKind: AgentCliKind, knownStatus?: GatewayStatus) {
  try {
    let current = knownStatus ?? gatewayStatus.value;
    if (!current || !current.running) {
      current = await startGateway();
      gatewayStatus.value = current;
    }
    const virtualProvider = createVirtualGatewayProvider(
      current,
      settingsStore.settings.gateway,
      props.providers,
    );
    gatewayVisible.value = false;
    emit("launchTemporaryCli", virtualProvider, cliKind);
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  }
}

const emit = defineEmits<{
  startDrag: [event: MouseEvent];
  add: [protocol?: ProviderProtocol];
  importData: [];
  restoreBackup: [];
  retryLoad: [];
  restartApp: [];
  checkForUpdate: [];
  openGithub: [];
  /// 顶栏的全局用量趋势：不带中转站，面板按全部站点汇总。
  openUsageSummary: [];
  refreshAll: [];
  refreshSelected: [ids: string[]];
  checkInAll: [];
  settings: [];
  cardClick: [provider: Provider];
  cardPointerdown: [provider: Provider, event: PointerEvent];
  toggle: [provider: Provider];
  refresh: [provider: Provider];
  probeCapabilities: [provider: Provider];
  launchTemporaryCli: [
    provider: Provider,
    cliKind?: AgentCliKind,
    context?: TemporaryCliLaunchContext,
  ];
  reauthorizeCard: [provider: Provider];
  edit: [provider: Provider];
  checkIn: [provider: Provider];
  openApiKeyManager: [provider: Provider];
  selectApiKey: [provider: Provider, option: ProviderApiKeyOption];
  openAvailableModels: [provider: Provider];
  openUsage: [provider: Provider];
  openRequestLogs: [provider: Provider];
  openPasswordChange: [provider: Provider];
  openAccountProfile: [provider: Provider];
  openLivenessDetails: [provider: Provider];
  openCheckInRecords: [provider: Provider];
  addProviderToApp: [provider: Provider, target: ProviderAppImportTarget];
  copyUrl: [provider: Provider];
  copyInvite: [provider: Provider];
  copySecret: [provider: Provider, field: "apiKey" | "accessToken" | "sessionCookie"];
  remove: [provider: Provider];
  openCliInstances: [provider: Provider, cliKind: AgentCliKind];
  openAgentCliInstances: [kind: AgentCliKind];
  openSiteAnnouncements: [];
  clearBackgroundTasks: [];
  switchCliConfig: [provider: Provider, cliKind: AgentCliKind, model?: string];
  refreshRuntime: [];
  activateRuntime: [instance: AgentRuntimeSession];
}>();
</script>

<template>
  <AppTopbar
    :workspace-view="agentWorkspace.view"
    :agent-available="agentAvailable"
    :refresh-in-progress="agentWorkspace.view === 'agents' ? agentRefreshing : refreshInProgress"
    :global-check-in-in-progress="globalCheckInInProgress"
    :search-query="currentSearch"
    :search-placeholder="agentWorkspace.view === 'agents' ? agentWorkspace.searchPlaceholder : undefined"
    :app-version="appVersion"
    :checking-for-update="checkingForUpdate"
    :cli-runtime="cliRuntime"
    :agent-runtime-snapshot="agentRuntimeSnapshot"
    :announcements-loaded="announcementsLoaded"
    :announcements-available="announcementsAvailable"
    :announcements-loading="announcementsLoading"
    :announcement-total-count="announcementTotalCount"
    :announcement-unread-count="announcementUnreadCount"
    :announcement-error-count="announcementErrorCount"
    :inbox-attention-count="inboxAttentionCount"
    :inbox-error-count="inboxErrorCount"
    :gateway-running="Boolean(gatewayStatus?.running)"
    :gateway-port="gatewayStatus?.port ?? null"
    :gateway-cooldown-count="gatewayStatus?.activeCooldowns?.length ?? 0"
    :gateway-budget-exceeded="Boolean(gatewayStatus?.budgetExceeded) || listExceededGatewayGroupBudgets(settingsStore.settings.gateway?.routingGroups, gatewayStatus?.groupSpend24h).length > 0"
    :gateway-in-flight="gatewayStatus?.inFlightRequests ?? 0"
    :gateway-today-cost-usd="gatewayStatus?.todayCostUsd ?? 0"
    :gateway-total-requests="gatewayStatus?.totalRequests ?? 0"
    :background-tasks="backgroundTasks"
    :recent-background-tasks="recentBackgroundTasks"
    :background-task-count="backgroundTaskCount"
    :background-task-attention-count="backgroundTaskAttentionCount"
    :background-task-ambient-count="backgroundTaskAmbientCount"
    @start-drag="emit('startDrag', $event)"
    @set-search-query="updateSearch"
    @set-workspace-view="agentWorkspace.setView"
    @add="emit('add')"
    @add-oauth="oauth.openAdd()"
    @import-oauth="oauth.openImport()"
    @import-data="emit('importData')"
    @check-for-update="emit('checkForUpdate')"
    @open-github="emit('openGithub')"
    @open-usage="emit('openUsageSummary')"
    @refresh="refreshCurrentView"
    @check-in="emit('checkInAll')"
    @open-cli="openRuntime"
    @open-announcements="emit('openSiteAnnouncements')"
    @clear-background-tasks="emit('clearBackgroundTasks')"
    @open-command-palette="commandPaletteVisible = !commandPaletteVisible"
    @open-action-inbox="actionInboxVisible = true"
    @open-gateway="gatewayVisible = true"
    @open-shortcuts="shortcutsVisible = true"
    @settings="emit('settings')"
  />

  <ProviderBoard
    v-show="agentWorkspace.view === 'providers'"
    :loading="loading"
    :initialized="initialized"
    :load-error="loadError"
    :storage-blocked-error="storageBlockedError"
    :restoring-backup="restoringBackup"
    :providers="providers"
    :settings="settings"
    :search-query="searchQuery"
    :sections="filteredProviderSections"
    :cli-runtime="cliRuntime"
    :agent-runtime-snapshot="agentRuntimeSnapshot"
    :switching-cli-config="switchingCliConfig"
    :checking-in-provider-ids="checkingInProviderIds"
    :probing-capabilities-provider-id="probingCapabilitiesProviderId"
    :provider-drag="providerDrag"
    :refresh-in-progress="refreshInProgress"
    :refresh-queued-provider-ids="refreshQueuedProviderIds"
    :drag-over-provider-id="dragOverProviderId"
    :dragged-provider="draggedProvider"
    :drag-style="dragStyle"
    :provider-card-tone="providerCardTone"
    :card-status-tooltip="cardStatusTooltip"
    :show-liveness-timeline="showLivenessTimeline"
    @add="emit('add')"
    @import-data="emit('importData')"
    @restore-backup="emit('restoreBackup')"
    @retry-load="emit('retryLoad')"
    @restart-app="emit('restartApp')"
    @card-click="openProvider($event, false)"
    @card-pointerdown="(provider, event) => emit('cardPointerdown', provider, event)"
    @toggle="emit('toggle', $event)"
    @refresh="emit('refresh', $event)"
    @probe-capabilities="emit('probeCapabilities', $event)"
    @launch-temporary-cli="(provider, cliKind) => emit('launchTemporaryCli', provider, cliKind)"
    @reauthorize-card="emit('reauthorizeCard', $event)"
    @edit="openProvider($event, true)"
    @check-in="emit('checkIn', $event)"
    @open-api-key-manager="emit('openApiKeyManager', $event)"
    @select-api-key="(provider, option) => emit('selectApiKey', provider, option)"
    @open-available-models="emit('openAvailableModels', $event)"
    @open-usage="emit('openUsage', $event)"
    @open-request-logs="emit('openRequestLogs', $event)"
    @open-password-change="emit('openPasswordChange', $event)"
    @open-account-profile="emit('openAccountProfile', $event)"
    @open-liveness-details="emit('openLivenessDetails', $event)"
    @open-check-in-records="emit('openCheckInRecords', $event)"
    @add-provider-to-app="(provider: Provider, target: ProviderAppImportTarget) => emit('addProviderToApp', provider, target)"
    @copy-url="emit('copyUrl', $event)"
    @copy-invite="emit('copyInvite', $event)"
    @copy-secret="(provider, field) => emit('copySecret', provider, field)"
    @remove="emit('remove', $event)"
    @open-cli-instances="(provider, cliKind) => emit('openCliInstances', provider, cliKind)"
    @switch-cli-config="(provider, cliKind, model) => emit('switchCliConfig', provider, cliKind, model)"
    @clear-search="clearSearch"
    @refresh-selected="emit('refreshSelected', $event)"
  />
  <OAuthWorkspace @models="emit('openAvailableModels', $event)" />
  <AgentDashboard
    v-if="agentOpened && agentAvailable"
    v-show="agentWorkspace.view === 'agents'"
    ref="dashboard"
    :active="agentWorkspace.view === 'agents'"
    :providers="providers"
    :cli-runtime="cliRuntime"
    :runtime-snapshot="agentRuntimeSnapshot"
    :runtime-loading="runtimeLoading"
    :activating-id="activatingRuntimeId"
    @refreshing="agentRefreshing = $event"
    @refresh-runtime="emit('refreshRuntime')"
    @activate-runtime="emit('activateRuntime', $event)"
    @switch-cli-config="(provider, cliKind, model) => emit('switchCliConfig', provider, cliKind, model)"
    @launch="(provider, kind, context) => emit('launchTemporaryCli', provider, kind, context)"
  />
  <AppCommandPalette
    v-if="commandPaletteOpened"
    :visible="commandPaletteVisible"
    :providers="providers"
    :agents="cliRuntime.agents"
    :agent-available="agentAvailable"
    @close="commandPaletteVisible = false"
    @execute="executeCommandPaletteAction"
  />
  <AppActionInboxDrawer
    v-if="actionInboxOpened"
    :visible="actionInboxVisible"
    :providers="providers"
    :agents="cliRuntime.agents"
    :agent-available="agentAvailable"
    :global-check-in-in-progress="globalCheckInInProgress"
    :gateway-cooldowns="gatewayStatus?.activeCooldowns ?? []"
    @close="actionInboxVisible = false"
    @reauthorize="emit('reauthorizeCard', $event)"
    @refresh-provider="emit('refresh', $event)"
    @check-in-provider="emit('checkIn', $event)"
    @check-in-all="emit('checkInAll')"
    @toggle-provider="emit('toggle', $event)"
    @edit-provider="openProvider($event, true)"
    @open-agent="(kind) => { agentWorkspace.setView('agents'); agentWorkspace.openPage('overview'); agentWorkspace.agentFilter = kind; }"
    @open-gateway="gatewayVisible = true"
  />
  <LocalGatewayDrawer
    v-if="gatewayOpened"
    :visible="gatewayVisible"
    :providers="providers"
    @close="gatewayVisible = false"
    @status-change="gatewayStatus = $event"
    @launch-cli="(cliKind, status) => void launchCliThroughGateway(cliKind, status)"
  />
  <AppShortcutsModal
    v-if="shortcutsOpened"
    :visible="shortcutsVisible"
    @close="shortcutsVisible = false"
  />
</template>
