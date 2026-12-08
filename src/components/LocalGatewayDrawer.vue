<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { listen, type UnlistenFn } from "../api/transport";
import { Message } from "@arco-design/web-vue";
import {
  Power,
  Radio,
  ShieldAlert,
} from "@lucide/vue";
import type {
  AgentCliKind,
  GatewayAnalytics,
  GatewayConfig,
  GatewayHealthProbeResult,
  GatewayRequestRecord,
  GatewayRoutePreview,
  GatewayRouteTestResult,
  GatewayStatus,
  Provider,
} from "../stores/provider-types";
import { useGatewayStore } from "../stores/gateway";
import { useSettingsStore } from "../stores/settings";
import {
  clearGatewayCooldowns,
  clearGatewayLogs,
  clearGatewayProviderCooldown,
  getGatewayAnalytics,
  getGatewayStatus,
  isGatewayAvailable,
  listGatewayLogs,
  previewGatewayRoute,
  probeGatewayHealth,
  recommendGatewayGroups,
  regenerateGatewayApiKey,
  saveGatewayConfig,
  startGateway,
  stopGateway,
  testGatewayRoute,
} from "../api/gateway";
import { copyText } from "../composables/useClipboard";
import { withTimeout } from "../utils/promise-timeout";
import {
  cloneGatewayConfig,
  type GatewayPreviewProtocol,
  normalizePreviewProtocol,
} from "./gateway/gatewayFormat";
import GatewayOverviewTab from "./gateway/GatewayOverviewTab.vue";
import GatewayRoutesTab from "./gateway/GatewayRoutesTab.vue";
import GatewayAnalyticsTab from "./gateway/GatewayAnalyticsTab.vue";
import GatewayLogsTab from "./gateway/GatewayLogsTab.vue";

const props = defineProps<{
  visible: boolean;
  providers: Provider[];
}>();

const emit = defineEmits<{
  close: [];
  statusChange: [status: GatewayStatus];
  launchCli: [cliKind: AgentCliKind, status: GatewayStatus];
}>();

const gatewayStore = useGatewayStore();
const settingsStore = useSettingsStore();
const activeTab = ref<"overview" | "routing" | "analytics" | "logs">("overview");
const status = ref<GatewayStatus | null>(null);
const logs = ref<GatewayRequestRecord[]>([]);
const analytics = ref<GatewayAnalytics | null>(null);
const analyticsWindowHours = ref<number | null>(24);
const analyticsLoading = ref(false);
const busy = ref(false);
const saving = ref(false);
const recommending = ref(false);
const launchingCli = ref(false);
const revealKey = ref(false);
const errorMessage = ref("");
const probing = ref(false);
const probeResult = ref<GatewayHealthProbeResult | null>(null);
const previewLoading = ref(false);
const routePreview = ref<GatewayRoutePreview | null>(null);
const testLoading = ref(false);
const routeTestResult = ref<GatewayRouteTestResult | null>(null);
const logSearchSeed = ref<{ query: string; nonce: number } | null>(null);
const routePreviewSeed = ref<{
  model: string;
  protocol: GatewayPreviewProtocol;
  nonce: number;
} | null>(null);
let unlistenRequest: UnlistenFn | null = null;
let listenerEpoch = 0;
let statusPollTimer: ReturnType<typeof setInterval> | null = null;
let statusPollInFlight = false;
let loadRevision = 0;
let analyticsRevision = 0;
let previewRevision = 0;
let testRevision = 0;
let probeRevision = 0;
let statusEpoch = 0;
let localSeedNonce = 0;

function applyStatusUpdate(next: GatewayStatus, syncSettings = false) {
  statusEpoch += 1;
  status.value = next;
  if (syncSettings) {
    draft.value.enabled = next.enabled;
    if (next.apiKey) draft.value.apiKey = next.apiKey;
    if (settingsStore.settings.gateway) {
      settingsStore.settings.gateway.enabled = next.enabled;
      if (next.apiKey) {
        settingsStore.settings.gateway.apiKey = next.apiKey;
      }
    }
  }
  emit("statusChange", next);
}

const draft = ref<GatewayConfig>(cloneGatewayConfig(settingsStore.settings.gateway));

const endpointBase = computed(() =>
  status.value?.baseUrl || `http://${draft.value.bindHost}:${draft.value.port}`,
);
const activeApiKey = computed(() => status.value?.apiKey || draft.value.apiKey || "");

async function refreshAnalytics(windowHours = analyticsWindowHours.value) {
  if (!isGatewayAvailable()) return;
  const rev = ++analyticsRevision;
  analyticsLoading.value = true;
  try {
    const result = await withTimeout(
      getGatewayAnalytics(windowHours),
      8_000,
      "读取网关统计报表超时",
    );
    if (rev !== analyticsRevision) return;
    analytics.value = result;
  } catch (err) {
    if (rev === analyticsRevision) {
      Message.error(err instanceof Error ? err.message : String(err));
    }
  } finally {
    if (rev === analyticsRevision) {
      analyticsLoading.value = false;
    }
  }
}

async function refreshAll() {
  if (!isGatewayAvailable()) return;
  const rev = ++loadRevision;
  errorMessage.value = "";
  try {
    const [nextStatus, nextLogs] = await withTimeout(
      Promise.all([getGatewayStatus(), listGatewayLogs(150)]),
      10_000,
      "读取本地网关状态超时",
    );
    if (rev !== loadRevision || !props.visible) return;
    applyStatusUpdate(nextStatus);
    logs.value = nextLogs;
    if (nextStatus.apiKey && !draft.value.apiKey) {
      draft.value.apiKey = nextStatus.apiKey;
    }
    if (activeTab.value === "analytics") {
      void refreshAnalytics();
    }
  } catch (err) {
    if (rev !== loadRevision) return;
    errorMessage.value = err instanceof Error ? err.message : String(err);
  }
}

async function toggleGateway() {
  if (busy.value) return;
  busy.value = true;
  errorMessage.value = "";
  try {
    const next = status.value?.running
      ? await withTimeout(stopGateway(), 10_000, "停止本地网关超时")
      : await withTimeout(startGateway(), 10_000, "启动本地网关超时");
    applyStatusUpdate(next, true);
    Message.success(next.running ? `本地网关已启动：${next.baseUrl}` : "本地网关已停止");
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    errorMessage.value = msg;
    Message.error(msg);
  } finally {
    busy.value = false;
  }
}

async function handleLaunchCli(cliKind: AgentCliKind) {
  if (launchingCli.value || busy.value) return;
  launchingCli.value = true;
  errorMessage.value = "";
  try {
    let current = status.value;
    if (!current || !current.running) {
      current = await withTimeout(startGateway(), 10_000, "自动启动本地网关超时");
      applyStatusUpdate(current, true);
    }
    emit("launchCli", cliKind, current);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    errorMessage.value = msg;
    Message.error(msg);
  } finally {
    launchingCli.value = false;
  }
}

async function saveConfig() {
  if (saving.value) return;
  saving.value = true;
  errorMessage.value = "";
  try {
    const next = await withTimeout(
      saveGatewayConfig(cloneGatewayConfig(draft.value)),
      10_000,
      "保存网关配置超时",
    );
    draft.value.apiKey = next.apiKey;
    draft.value.enabled = next.enabled;
    settingsStore.settings.gateway = cloneGatewayConfig(draft.value);
    applyStatusUpdate(next);
    Message.success("网关配置已保存并热更新");
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    errorMessage.value = msg;
    Message.error(msg);
  } finally {
    saving.value = false;
  }
}

async function resetKey() {
  if (busy.value) return;
  busy.value = true;
  try {
    const next = await withTimeout(regenerateGatewayApiKey(), 8_000, "轮换网关密钥超时");
    applyStatusUpdate(next, true);
    Message.success("已生成新的本地网关密钥");
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  } finally {
    busy.value = false;
  }
}

async function clearCooldowns() {
  try {
    const next = await withTimeout(clearGatewayCooldowns(), 8_000, "清除节点冷却超时");
    applyStatusUpdate(next);
    Message.success("已清除全部冷却节点与粘性绑定");
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  }
}

async function clearSingleCooldown(providerId: string) {
  try {
    const next = await withTimeout(
      clearGatewayProviderCooldown(providerId),
      8_000,
      "解除节点冷却超时",
    );
    applyStatusUpdate(next);
    Message.success("已立即解除该节点冷却");
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  }
}

async function handleClearLogs() {
  if (busy.value) return;
  busy.value = true;
  try {
    const next = await withTimeout(clearGatewayLogs(), 8_000, "清空网关日志超时");
    applyStatusUpdate(next);
    logs.value = [];
    if (analytics.value) {
      void refreshAnalytics();
    }
    Message.success("已清空本地网关请求记录与统计");
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  } finally {
    busy.value = false;
  }
}

async function runHealthProbe() {
  const rev = ++probeRevision;
  probing.value = true;
  try {
    const result = await withTimeout(probeGatewayHealth(), 10_000, "网关探活超时");
    if (rev !== probeRevision) return;
    probeResult.value = result;
  } catch (err) {
    if (rev !== probeRevision) return;
    probeResult.value = {
      ok: false,
      latencyMs: 0,
      modelCount: 0,
      message: err instanceof Error ? err.message : String(err),
    };
  } finally {
    if (rev === probeRevision) {
      probing.value = false;
    }
  }
}

async function runRoutePreview(
  model: string,
  protocol: "anthropicMessages" | "openaiChat" | "openaiResponses" | "geminiGenerate",
) {
  const trimmed = model.trim();
  if (!trimmed) {
    Message.warning("请输入要预演的模型名");
    return;
  }
  const rev = ++previewRevision;
  previewLoading.value = true;
  try {
    const result = await withTimeout(
      previewGatewayRoute(trimmed, protocol),
      8_000,
      "路由预演超时",
    );
    if (rev !== previewRevision) return;
    routePreview.value = result;
  } catch (err) {
    if (rev === previewRevision) {
      Message.error(err instanceof Error ? err.message : String(err));
    }
  } finally {
    if (rev === previewRevision) {
      previewLoading.value = false;
    }
  }
}

async function runRouteTest(
  model: string,
  protocol: "anthropicMessages" | "openaiChat" | "openaiResponses" | "geminiGenerate",
  groupId: string | null,
) {
  const trimmed = model.trim();
  if (!trimmed) {
    Message.warning("请输入要实测的模型名");
    return;
  }
  const rev = ++testRevision;
  testLoading.value = true;
  try {
    const result = await withTimeout(
      testGatewayRoute(trimmed, protocol, groupId),
      30_000,
      "实测请求超时（30 秒）",
    );
    if (rev !== testRevision) return;
    routeTestResult.value = result;
    void refreshAll();
  } catch (err) {
    if (rev !== testRevision) return;
    routeTestResult.value = {
      ok: false,
      statusCode: 0,
      latencyMs: 0,
      protocol,
      model: trimmed,
      providerId: null,
      providerName: null,
      groupName: null,
      translated: false,
      fallbackChat: false,
      failovers: 0,
      replyPreview: null,
      error: err instanceof Error ? err.message : String(err),
    };
  } finally {
    if (rev === testRevision) {
      testLoading.value = false;
    }
  }
}

async function runRecommendGroups() {
  if (recommending.value) return;
  recommending.value = true;
  try {
    const groups = await withTimeout(recommendGatewayGroups(), 8_000, "生成智能推荐路由组超时");
    if (groups.length === 0) {
      Message.warning("当前没有具备可用 API Key 与余额的中转站，无法生成推荐");
      return;
    }
    draft.value.routingGroups = groups;
    draft.value.defaultGroupId = groups[groups.length - 1]?.id ?? null;
    Message.success(`已生成 ${groups.length} 个推荐路由组草稿，确认后点击「保存配置并热更新」生效`);
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  } finally {
    recommending.value = false;
  }
}

async function copy(text: string, label: string) {
  try {
    await copyText(text);
    Message.success(`已复制${label}`);
  } catch {
    Message.error(`复制${label}失败`);
  }
}

function handleChangeAnalyticsWindow(hours: number | null) {
  analyticsWindowHours.value = hours;
  void refreshAnalytics(hours);
}

async function attachListener() {
  if (!isGatewayAvailable() || unlistenRequest) return;
  const epoch = ++listenerEpoch;
  try {
    const unlisten = await listen<GatewayRequestRecord>("gateway-request", (event) => {
      logs.value = [event.payload, ...logs.value].slice(0, 200);
      if (status.value) {
        const rec = event.payload;
        const ok = rec.statusCode >= 200 && rec.statusCode < 300 && !rec.error;
        status.value = {
          ...status.value,
          totalRequests: status.value.totalRequests + 1,
          successRequests: status.value.successRequests + (ok ? 1 : 0),
          failedRequests: status.value.failedRequests + (ok ? 0 : 1),
          failoverRequests: status.value.failoverRequests + (rec.failoverCount > 0 ? 1 : 0),
          totalInputTokens: status.value.totalInputTokens + (rec.inputTokens ?? 0),
          totalOutputTokens: status.value.totalOutputTokens + (rec.outputTokens ?? 0),
          totalCachedTokens: status.value.totalCachedTokens + (rec.cachedTokens ?? 0),
          totalCostUsd: status.value.totalCostUsd + (rec.estimatedCostUsd ?? 0),
        };
        emit("statusChange", status.value);
      }
    });
    if (epoch !== listenerEpoch || !props.visible) {
      unlisten();
      return;
    }
    unlistenRequest = unlisten;
  } catch {
    // 忽略事件订阅失败，保留手动刷新能力。
  }
}

function detachListener() {
  listenerEpoch += 1;
  if (unlistenRequest) {
    unlistenRequest();
    unlistenRequest = null;
  }
}

function invalidatePendingDrawerRequests() {
  loadRevision += 1;
  analyticsRevision += 1;
  previewRevision += 1;
  testRevision += 1;
  probeRevision += 1;
  analyticsLoading.value = false;
  previewLoading.value = false;
  testLoading.value = false;
  probing.value = false;
}

function stopStatusPolling() {
  if (statusPollTimer !== null) {
    clearInterval(statusPollTimer);
    statusPollTimer = null;
  }
}

function syncStatusPolling() {
  const shouldPoll =
    props.visible
    && activeTab.value === "overview"
    && Boolean(status.value?.running)
    && isGatewayAvailable();
  if (!shouldPoll) {
    stopStatusPolling();
    return;
  }
  if (statusPollTimer !== null) return;
  statusPollTimer = setInterval(() => {
    if (statusPollInFlight || !props.visible || activeTab.value !== "overview") return;
    statusPollInFlight = true;
    const epochAtStart = statusEpoch;
    void withTimeout(getGatewayStatus(), 6_000, "轮询网关状态超时")
      .then((nextStatus) => {
        if (!props.visible || epochAtStart !== statusEpoch) return;
        status.value = nextStatus;
        emit("statusChange", nextStatus);
      })
      .catch(() => {
        // 后台轮询静默忽略单次超时，不打扰用户操作。
      })
      .finally(() => {
        statusPollInFlight = false;
      });
  }, 3_000);
}

function inspectNodeLogs(query: string) {
  const trimmed = query.trim();
  if (!trimmed) return;
  logSearchSeed.value = { query: trimmed, nonce: ++localSeedNonce };
  activeTab.value = "logs";
}

function inspectLogRoute(model: string, protocol: string) {
  const trimmed = model.trim();
  if (!trimmed) return;
  const normalized = normalizePreviewProtocol(protocol);
  routePreviewSeed.value = {
    model: trimmed,
    protocol: normalized,
    nonce: ++localSeedNonce,
  };
  activeTab.value = "routing";
  void runRoutePreview(trimmed, normalized);
}

watch(activeTab, (tab) => {
  if (tab === "analytics" && props.visible) {
    void refreshAnalytics();
  }
});

watch(
  () => [props.visible, activeTab.value, status.value?.running] as const,
  () => {
    syncStatusPolling();
  },
);

function consumeGatewayDeepLinks() {
  const preview = gatewayStore.consumePendingRoutePreview();
  if (preview) {
    routePreviewSeed.value = preview;
    activeTab.value = "routing";
    void runRoutePreview(preview.model, preview.protocol);
    return;
  }
  const logSeed = gatewayStore.consumePendingLogSearch();
  if (logSeed) {
    logSearchSeed.value = logSeed;
    activeTab.value = "logs";
  }
}

watch(
  () => [gatewayStore.pendingRoutePreview, gatewayStore.pendingLogSearch] as const,
  () => {
    if (props.visible) {
      consumeGatewayDeepLinks();
    }
  },
);

watch(
  () => props.visible,
  (open) => {
    if (open) {
      activeTab.value = gatewayStore.drawerInitialTab;
      draft.value = cloneGatewayConfig(settingsStore.settings.gateway);
      consumeGatewayDeepLinks();
      void refreshAll();
      void attachListener();
      syncStatusPolling();
    } else {
      invalidatePendingDrawerRequests();
      detachListener();
      stopStatusPolling();
    }
  },
  { immediate: true },
);

onBeforeUnmount(() => {
  invalidatePendingDrawerRequests();
  detachListener();
  stopStatusPolling();
});
</script>

<template>
  <a-drawer
    :visible="visible"
    width="min(680px, 100vw)"
    :footer="false"
    class="gateway-drawer"
    @cancel="emit('close')"
  >
    <template #title>
      <div class="gateway-drawer-title">
        <div class="gateway-title-left">
          <Radio :size="16" :class="status?.running ? 'is-live' : 'is-off'" />
          <span>内置本地路由网关</span>
          <span class="gateway-status-pill" :class="status?.running ? 'is-live' : 'is-off'">
            {{ status?.running ? "运行中" : "未启动" }}
          </span>
        </div>
        <a-button
          size="small"
          :type="status?.running ? 'outline' : 'primary'"
          :status="status?.running ? 'danger' : 'normal'"
          :loading="busy"
          @click="toggleGateway"
        >
          <template #icon><Power :size="13" /></template>
          {{ status?.running ? "停止网关" : "启动网关" }}
        </a-button>
      </div>
    </template>

    <div class="gateway-drawer-body">
      <div v-if="errorMessage" class="gateway-error-banner">
        <ShieldAlert :size="15" />
        <span>{{ errorMessage }}</span>
      </div>

      <div class="gateway-tabs" role="tablist">
        <button
          type="button"
          class="gateway-tab"
          :class="{ 'is-active': activeTab === 'overview' }"
          @click="activeTab = 'overview'"
        >
          总览与接入
        </button>
        <button
          type="button"
          class="gateway-tab"
          :class="{ 'is-active': activeTab === 'routing' }"
          @click="activeTab = 'routing'"
        >
          路由与容灾
        </button>
        <button
          type="button"
          class="gateway-tab"
          :class="{ 'is-active': activeTab === 'analytics' }"
          @click="activeTab = 'analytics'"
        >
          统计报表
        </button>
        <button
          type="button"
          class="gateway-tab"
          :class="{ 'is-active': activeTab === 'logs' }"
          @click="activeTab = 'logs'"
        >
          实时请求流
          <span v-if="logs.length > 0" class="gateway-tab-count">{{ logs.length }}</span>
        </button>
      </div>

      <GatewayOverviewTab
        v-if="activeTab === 'overview'"
        :status="status"
        :endpoint-base="endpointBase"
        :active-api-key="activeApiKey"
        :reveal-key="revealKey"
        :busy="busy"
        :probing="probing"
        :probe-result="probeResult"
        :launching-cli="launchingCli"
        :daily-budget-usd="draft.failover.dailyBudgetUsd"
        :budget-action="draft.failover.budgetAction"
        :routing-groups="draft.routingGroups"
        @toggle-reveal-key="revealKey = !revealKey"
        @copy="copy"
        @reset-key="resetKey"
        @probe-health="runHealthProbe"
        @clear-cooldowns="clearCooldowns"
        @clear-provider-cooldown="clearSingleCooldown"
        @inspect-node-logs="inspectNodeLogs"
        @launch-cli="handleLaunchCli"
      />

      <GatewayRoutesTab
        v-else-if="activeTab === 'routing'"
        :draft="draft"
        :providers="providers"
        :endpoint-base="endpointBase"
        :gateway-running="Boolean(status?.running)"
        :saving="saving"
        :recommending="recommending"
        :preview-loading="previewLoading"
        :route-preview="routePreview"
        :test-loading="testLoading"
        :route-test-result="routeTestResult"
        :node-health="status?.nodeHealth"
        :group-spend-24h="status?.groupSpend24h"
        :preview-seed="routePreviewSeed"
        @save="saveConfig"
        @recommend-groups="runRecommendGroups"
        @copy="copy"
        @clear-provider-cooldown="clearSingleCooldown"
        @preview-route="runRoutePreview"
        @test-route="runRouteTest"
      />

      <GatewayAnalyticsTab
        v-else-if="activeTab === 'analytics'"
        :analytics="analytics"
        :window-hours="analyticsWindowHours"
        :loading="analyticsLoading"
        @change-window="handleChangeAnalyticsWindow"
        @refresh="refreshAnalytics()"
        @inspect-logs="inspectNodeLogs"
      />

      <GatewayLogsTab
        v-else
        :logs="logs"
        :busy="busy"
        :initial-search="logSearchSeed"
        @refresh="refreshAll"
        @clear-logs="handleClearLogs"
        @copy="copy"
        @inspect-route="inspectLogRoute"
      />
    </div>
  </a-drawer>
</template>

<style scoped>
.gateway-drawer-title {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  width: 100%;
  padding-right: 12px;
}

.gateway-title-left {
  display: flex;
  align-items: center;
  gap: 8px;
  font-weight: 600;
}

.gateway-title-left .is-live {
  color: #10b981;
}

.gateway-title-left .is-off {
  color: var(--text-tertiary);
}

.gateway-status-pill {
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
}

.gateway-status-pill.is-live {
  background: rgba(16, 185, 129, 0.14);
  color: #10b981;
}

.gateway-status-pill.is-off {
  background: var(--bg-subtle);
  color: var(--text-tertiary);
}

.gateway-drawer-body {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.gateway-error-banner {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid rgba(239, 68, 68, 0.35);
  background: rgba(239, 68, 68, 0.08);
  color: #ef4444;
  font-size: 12.5px;
}

.gateway-tabs {
  display: flex;
  gap: 6px;
  padding: 4px;
  border-radius: 10px;
  background: var(--bg-subtle);
  border: 1px solid var(--border-subtle);
}

.gateway-tab {
  flex: 1;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  padding: 7px 10px;
  border: none;
  border-radius: 7px;
  background: transparent;
  color: var(--text-secondary);
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  transition: background 0.15s ease, color 0.15s ease;
}

.gateway-tab.is-active {
  background: var(--bg-surface);
  color: var(--text-primary);
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.08);
}

.gateway-tab-count {
  padding: 0 6px;
  border-radius: 999px;
  background: var(--bg-subtle);
  font-size: 11px;
  color: var(--text-tertiary);
}
</style>
