<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { listen, type UnlistenFn } from "../api/transport";
import { Message } from "@arco-design/web-vue";
import {
  Activity,
  ArrowDown,
  ArrowUp,
  CheckCircle2,
  Compass,
  Copy,
  Eye,
  EyeOff,
  Plus,
  Power,
  Radio,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  Trash2,
} from "@lucide/vue";
import type {
  GatewayConfig,
  GatewayHealthProbeResult,
  GatewayRequestRecord,
  GatewayRoutePreview,
  GatewayRoutingGroup,
  GatewayRoutingStrategy,
  GatewayStatus,
  GatewayUpstreamProtocol,
  Provider,
} from "../stores/provider-types";
import { useSettingsStore } from "../stores/settings";
import {
  clearGatewayCooldowns,
  getGatewayStatus,
  isGatewayAvailable,
  listGatewayLogs,
  previewGatewayRoute,
  probeGatewayHealth,
  regenerateGatewayApiKey,
  saveGatewayConfig,
  startGateway,
  stopGateway,
} from "../api/gateway";
import { copyText } from "../composables/useClipboard";
import { providerCardStatusTone, providerCardTitle, providerProtocolLabel } from "../utils/provider-display";
import { withTimeout } from "../utils/promise-timeout";

const props = defineProps<{
  visible: boolean;
  providers: Provider[];
}>();

const emit = defineEmits<{
  close: [];
  statusChange: [status: GatewayStatus];
}>();

const settingsStore = useSettingsStore();
const activeTab = ref<"overview" | "routing" | "logs">("overview");
const status = ref<GatewayStatus | null>(null);
const logs = ref<GatewayRequestRecord[]>([]);
const busy = ref(false);
const saving = ref(false);
const revealKey = ref(false);
const errorMessage = ref("");
const probing = ref(false);
const probeResult = ref<GatewayHealthProbeResult | null>(null);
const previewModel = ref("claude-sonnet-4-5");
const previewProtocol = ref<"anthropicMessages" | "openaiChat">("anthropicMessages");
const previewLoading = ref(false);
const routePreview = ref<GatewayRoutePreview | null>(null);
let unlistenRequest: UnlistenFn | null = null;
let loadRevision = 0;

function cloneGatewayConfig(source?: GatewayConfig): GatewayConfig {
  const base = source ?? {
    enabled: false,
    bindHost: "127.0.0.1",
    port: 18765,
    apiKey: "",
    defaultGroupId: null,
    routingGroups: [],
    modelAliases: [],
    failover: {
      maxAttempts: 3,
      cooldown429Secs: 60,
      cooldown5xxSecs: 30,
      connectTimeoutSecs: 15,
      readTimeoutSecs: 180,
      skipZeroBalance: true,
    },
  };
  return JSON.parse(JSON.stringify(base)) as GatewayConfig;
}

const draft = ref<GatewayConfig>(cloneGatewayConfig(settingsStore.settings.gateway));

const strategyOptions: { value: GatewayRoutingStrategy; label: string; hint: string }[] = [
  { value: "priority", label: "优先级顺序", hint: "按列表顺序优先，故障时切换下一站" },
  { value: "healthFirst", label: "健康度优先", hint: "综合测活成功率与延迟自动择优" },
  { value: "cheapest", label: "低成本优先", hint: "按已采集价目表优先低价健康节点" },
  { value: "roundRobin", label: "轮询分摊", hint: "在健康成员间轮流分发请求" },
];

const enabledProviders = computed(() =>
  props.providers.filter((provider) => provider.runtime.enabled),
);

const endpointBase = computed(() => status.value?.baseUrl || `http://${draft.value.bindHost}:${draft.value.port}`);
const activeApiKey = computed(() => status.value?.apiKey || draft.value.apiKey || "");
const maskedApiKey = computed(() => {
  const key = activeApiKey.value;
  if (!key) return "启动后自动生成";
  if (revealKey.value) return key;
  if (key.length <= 12) return "••••••••";
  return `${key.slice(0, 8)}••••••••${key.slice(-4)}`;
});

const agentSnippets = computed(() => {
  const base = endpointBase.value;
  const key = activeApiKey.value || "<GATEWAY_KEY>";
  return [
    {
      name: "Claude Code（Anthropic 协议）",
      command: `export ANTHROPIC_BASE_URL="${base}"\nexport ANTHROPIC_API_KEY="${key}"\nclaude`,
    },
    {
      name: "Codex / OpenAI 兼容 CLI",
      command: `export OPENAI_BASE_URL="${base}/v1"\nexport OPENAI_API_KEY="${key}"\ncodex`,
    },
  ];
});

function providerName(providerId: string): string {
  const found = props.providers.find((item) => item.identity.id === providerId);
  return found ? providerCardTitle(found) : providerId;
}

function providerSummaryBadge(providerId: string): { text: string; tone: string } | null {
  const found = props.providers.find((item) => item.identity.id === providerId);
  if (!found) return null;
  const tone = providerCardStatusTone(found);
  if (tone === "error") return { text: "异常", tone: "error" };
  if (found.quota.unlimited) return { text: "不限额", tone: "ok" };
  if (found.quota.known) {
    const sym = found.quota.currencySymbol || "$";
    const avail = Number.isFinite(found.quota.available) ? found.quota.available : 0;
    return { text: `${sym}${avail.toFixed(2)}`, tone: avail <= 0 ? "warn" : "ok" };
  }
  return { text: "已启用", tone: "muted" };
}

function addModelAlias() {
  draft.value.modelAliases.push({ from: "", to: "" });
}

function removeModelAlias(index: number) {
  draft.value.modelAliases.splice(index, 1);
}

async function runHealthProbe() {
  if (probing.value) return;
  probing.value = true;
  try {
    probeResult.value = await withTimeout(probeGatewayHealth(), 8000, "探测网关连通性超时");
    if (probeResult.value.ok) Message.success(probeResult.value.message);
    else Message.warning(probeResult.value.message);
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  } finally {
    probing.value = false;
  }
}

async function runRoutePreview() {
  const model = previewModel.value.trim();
  if (!model || previewLoading.value) return;
  previewLoading.value = true;
  try {
    routePreview.value = await withTimeout(
      previewGatewayRoute(model, previewProtocol.value),
      8000,
      "预演路由链路超时",
    );
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  } finally {
    previewLoading.value = false;
  }
}

function protocolLabel(protocol: string): string {
  if (protocol === "anthropicMessages") return "Anthropic";
  if (protocol === "openaiResponses") return "Responses";
  return "OpenAI";
}

function formatTime(ms: number): string {
  const date = new Date(ms);
  return date.toLocaleTimeString([], { hour12: false, hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

function formatTokens(value: number | null | undefined): string {
  if (!value) return "0";
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(2)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}K`;
  return String(value);
}

function formatUsd(cost: number | null | undefined): string {
  if (cost == null || !Number.isFinite(cost) || cost <= 0) return "$0.00";
  if (cost < 0.01) return `$${cost.toFixed(4)}`;
  return `$${cost.toFixed(3)}`;
}

async function refreshAll() {
  if (!isGatewayAvailable()) return;
  const revision = ++loadRevision;
  errorMessage.value = "";
  try {
    const [nextStatus, nextLogs] = await Promise.all([
      withTimeout(getGatewayStatus(), 8000, "读取本地网关状态超时"),
      withTimeout(listGatewayLogs(100), 8000, "读取本地网关日志超时"),
    ]);
    if (revision !== loadRevision) return;
    status.value = nextStatus;
    logs.value = nextLogs;
    draft.value = cloneGatewayConfig({
      ...cloneGatewayConfig(settingsStore.settings.gateway),
      enabled: nextStatus.enabled,
      bindHost: nextStatus.bindHost,
      port: nextStatus.port,
      apiKey: nextStatus.apiKey,
    });
    emit("statusChange", nextStatus);
  } catch (err) {
    if (revision === loadRevision) {
      errorMessage.value = err instanceof Error ? err.message : String(err);
    }
  }
}

async function toggleGateway() {
  if (busy.value) return;
  busy.value = true;
  errorMessage.value = "";
  try {
    const next = status.value?.running
      ? await withTimeout(stopGateway(), 10000, "停止网关超时")
      : await withTimeout(startGateway(), 10000, "启动网关超时");
    status.value = next;
    draft.value.enabled = next.enabled;
    draft.value.apiKey = next.apiKey;
    if (settingsStore.settings.gateway) {
      settingsStore.settings.gateway.enabled = next.enabled;
      settingsStore.settings.gateway.apiKey = next.apiKey;
    }
    emit("statusChange", next);
    Message.success(next.running ? `本地网关已启动：${next.baseUrl}` : "本地网关已停止");
  } catch (err) {
    errorMessage.value = err instanceof Error ? err.message : String(err);
    Message.error(errorMessage.value);
  } finally {
    busy.value = false;
  }
}

async function saveConfig() {
  if (saving.value) return;
  saving.value = true;
  errorMessage.value = "";
  try {
    const payload = cloneGatewayConfig(draft.value);
    const next = await withTimeout(saveGatewayConfig(payload), 12000, "保存网关配置超时");
    status.value = next;
    settingsStore.settings.gateway = cloneGatewayConfig({
      ...payload,
      enabled: next.enabled,
      bindHost: next.bindHost,
      port: next.port,
      apiKey: next.apiKey,
    });
    draft.value = cloneGatewayConfig(settingsStore.settings.gateway);
    emit("statusChange", next);
    Message.success("网关配置已保存并生效");
  } catch (err) {
    errorMessage.value = err instanceof Error ? err.message : String(err);
    Message.error(errorMessage.value);
  } finally {
    saving.value = false;
  }
}

async function resetKey() {
  if (busy.value) return;
  busy.value = true;
  try {
    const next = await withTimeout(regenerateGatewayApiKey(), 8000, "重置本地密钥超时");
    status.value = next;
    draft.value.apiKey = next.apiKey;
    if (settingsStore.settings.gateway) {
      settingsStore.settings.gateway.apiKey = next.apiKey;
    }
    emit("statusChange", next);
    Message.success("已生成新的本地网关密钥");
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  } finally {
    busy.value = false;
  }
}

async function clearCooldowns() {
  try {
    const next = await withTimeout(clearGatewayCooldowns(), 8000, "清除冷却超时");
    status.value = next;
    emit("statusChange", next);
    Message.success("已清除所有节点冷却状态");
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  }
}

async function copy(text: string, label: string) {
  try {
    await copyText(text);
    Message.success(label);
  } catch (err) {
    Message.error(err instanceof Error ? err.message : String(err));
  }
}

function addRoutingGroup() {
  const id = `group-${Date.now().toString(36)}`;
  const group: GatewayRoutingGroup = {
    id,
    name: `路由组 ${draft.value.routingGroups.length + 1}`,
    enabled: true,
    strategy: "priority",
    modelPatterns: ["*"],
    members: enabledProviders.value.slice(0, 3).map((provider) => ({
      providerId: provider.identity.id,
      apiKeyLocalId: null,
      modelOverride: null,
      upstreamProtocol: "passthrough",
      enabled: true,
    })),
  };
  draft.value.routingGroups.push(group);
  if (!draft.value.defaultGroupId) draft.value.defaultGroupId = id;
}

function removeRoutingGroup(index: number) {
  const removed = draft.value.routingGroups.splice(index, 1)[0];
  const currentDefaultId = draft.value.defaultGroupId;
  if (removed && currentDefaultId === removed.id) {
    draft.value.defaultGroupId = draft.value.routingGroups[0]?.id ?? null;
  }
}

function updateGroupPatterns(group: GatewayRoutingGroup, raw: string) {
  group.modelPatterns = raw
    .split(/[,，\n]+/)
    .map((item) => item.trim())
    .filter(Boolean);
}

function addMemberToGroup(group: GatewayRoutingGroup, providerId: string) {
  if (!providerId || group.members.some((m) => m.providerId === providerId)) return;
  group.members.push({
    providerId,
    apiKeyLocalId: null,
    modelOverride: null,
    upstreamProtocol: "passthrough",
    enabled: true,
  });
}

function moveMember(group: GatewayRoutingGroup, index: number, delta: number) {
  const next = index + delta;
  if (next < 0 || next >= group.members.length) return;
  const [item] = group.members.splice(index, 1);
  if (item) group.members.splice(next, 0, item);
}

function removeMember(group: GatewayRoutingGroup, index: number) {
  group.members.splice(index, 1);
}

async function attachListener() {
  if (!isGatewayAvailable() || unlistenRequest) return;
  try {
    unlistenRequest = await listen<GatewayRequestRecord>("gateway-request", (event) => {
      logs.value = [event.payload, ...logs.value].slice(0, 120);
      if (status.value) {
        status.value = {
          ...status.value,
          totalRequests: status.value.totalRequests + 1,
          failoverRequests: status.value.failoverRequests + (event.payload.failoverCount > 0 ? 1 : 0),
          successRequests: status.value.successRequests + (event.payload.statusCode >= 200 && event.payload.statusCode < 300 && !event.payload.error ? 1 : 0),
          failedRequests: status.value.failedRequests + (event.payload.statusCode >= 400 || event.payload.error ? 1 : 0),
          totalInputTokens: status.value.totalInputTokens + (event.payload.inputTokens ?? 0),
          totalOutputTokens: status.value.totalOutputTokens + (event.payload.outputTokens ?? 0),
          totalCachedTokens: status.value.totalCachedTokens + (event.payload.cachedTokens ?? 0),
          totalCostUsd: status.value.totalCostUsd + (event.payload.estimatedCostUsd ?? 0),
        };
        emit("statusChange", status.value);
      }
    });
  } catch {
    // 非桌面宿主静默忽略事件订阅
  }
}

function detachListener() {
  if (unlistenRequest) {
    unlistenRequest();
    unlistenRequest = null;
  }
}

watch(
  () => props.visible,
  (open) => {
    if (open) {
      void refreshAll();
      void attachListener();
    } else {
      detachListener();
    }
  },
  { immediate: true },
);

onBeforeUnmount(detachListener);
</script>

<template>
  <a-drawer
    :visible="visible"
    :width="640"
    :footer="false"
    title="本地智能路由网关"
    class="local-gateway-drawer"
    closable
    mask-closable
    esc-to-close
    unmount-on-close
    @cancel="emit('close')"
  >
    <div class="gateway-drawer-body">
      <div v-if="!isGatewayAvailable()" class="gateway-empty-card">
        当前运行在浏览器模式，内置本地网关由桌面端或服务端常驻进程管理。
      </div>

      <template v-else>
        <!-- 顶部运行状态卡片 -->
        <section class="gateway-hero-card" :class="{ 'is-running': status?.running }">
          <div class="gateway-hero-main">
            <div class="gateway-hero-title">
              <span class="gateway-status-dot" :class="{ 'is-running': status?.running }" />
              <strong>{{ status?.running ? "本地网关运行中" : "本地网关已停止" }}</strong>
              <code class="gateway-hero-endpoint">{{ endpointBase }}</code>
            </div>
            <div class="gateway-hero-stats">
              <span>请求 <strong>{{ status?.totalRequests ?? 0 }}</strong></span>
              <span>成功 <strong>{{ status?.successRequests ?? 0 }}</strong></span>
              <span>故障转移 <strong>{{ status?.failoverRequests ?? 0 }}</strong></span>
              <span v-if="(status?.totalInputTokens ?? 0) + (status?.totalOutputTokens ?? 0) > 0">
                Token <strong>{{ formatTokens((status?.totalInputTokens ?? 0) + (status?.totalOutputTokens ?? 0)) }}</strong>
                <template v-if="(status?.totalCachedTokens ?? 0) > 0">（缓存 {{ formatTokens(status?.totalCachedTokens) }}）</template>
              </span>
              <span v-if="(status?.totalCostUsd ?? 0) > 0">
                估算花费 <strong>{{ formatUsd(status?.totalCostUsd) }}</strong>
              </span>
              <span v-if="status?.activeCooldowns.length" class="is-warn">
                冷却中 <strong>{{ status.activeCooldowns.length }}</strong>
              </span>
            </div>
          </div>
          <div class="gateway-hero-actions">
            <a-button
              v-if="status?.running"
              size="small"
              :loading="probing"
              title="实测本机网关 /v1/models 鉴权连通性与延迟"
              @click="runHealthProbe"
            >
              <template #icon><CheckCircle2 :size="13" /></template>
              连通自测
            </a-button>
            <a-button
              :type="status?.running ? 'outline' : 'primary'"
              :status="status?.running ? 'danger' : 'normal'"
              :loading="busy"
              @click="toggleGateway"
            >
              <template #icon><Power :size="14" /></template>
              {{ status?.running ? "停止网关" : "启动网关" }}
            </a-button>
          </div>
        </section>

        <a-alert
          v-if="probeResult"
          :type="probeResult.ok ? 'success' : 'warning'"
          show-icon
          closable
          @close="probeResult = null"
        >
          {{ probeResult.message }}
        </a-alert>

        <a-alert v-if="errorMessage || status?.lastError" type="error" show-icon>
          {{ errorMessage || status?.lastError }}
        </a-alert>

        <div class="gateway-tabs" role="tablist">
          <button type="button" role="tab" :aria-selected="activeTab === 'overview'" :class="{ active: activeTab === 'overview' }" @click="activeTab = 'overview'">
            <Radio :size="14" />总控与接入
          </button>
          <button type="button" role="tab" :aria-selected="activeTab === 'routing'" :class="{ active: activeTab === 'routing' }" @click="activeTab = 'routing'">
            <ShieldAlert :size="14" />路由组与故障转移
            <em v-if="status?.activeCooldowns.length" class="gateway-tab-badge">{{ status.activeCooldowns.length }}</em>
          </button>
          <button type="button" role="tab" :aria-selected="activeTab === 'logs'" :class="{ active: activeTab === 'logs' }" @click="activeTab = 'logs'">
            <Activity :size="14" />实时请求流
            <em v-if="logs.length" class="gateway-tab-badge is-neutral">{{ logs.length }}</em>
          </button>
        </div>

        <!-- Tab 1: 总控与接入 -->
        <div v-if="activeTab === 'overview'" class="gateway-tab-panel">
          <section class="gateway-card">
            <header class="gateway-card-head">
              <h3>监听地址与本地鉴权</h3>
              <a-button type="primary" size="mini" :loading="saving" @click="saveConfig">保存并应用</a-button>
            </header>
            <div class="gateway-form-grid">
              <label class="gateway-field">
                <span>监听主机</span>
                <a-input v-model="draft.bindHost" size="small" placeholder="127.0.0.1" />
              </label>
              <label class="gateway-field">
                <span>监听端口</span>
                <a-input-number v-model="draft.port" size="small" :min="1024" :max="65535" />
              </label>
            </div>
            <div class="gateway-key-row">
              <span class="gateway-key-label">本地访问密钥</span>
              <code class="gateway-key-value">{{ maskedApiKey }}</code>
              <div class="gateway-key-actions">
                <a-button size="mini" type="text" @click="revealKey = !revealKey" :title="revealKey ? '隐藏密钥' : '显示密钥'">
                  <template #icon><EyeOff v-if="revealKey" :size="13" /><Eye v-else :size="13" /></template>
                </a-button>
                <a-button size="mini" type="text" :disabled="!activeApiKey" @click="copy(activeApiKey, '已复制网关密钥')">
                  <template #icon><Copy :size="13" /></template>复制
                </a-button>
                <a-button size="mini" type="text" :loading="busy" @click="resetKey">
                  <template #icon><RotateCcw :size="13" /></template>重置
                </a-button>
              </div>
            </div>
            <div class="gateway-endpoints-grid">
              <button type="button" class="gateway-endpoint-chip" @click="copy(`${endpointBase}/v1`, '已复制 OpenAI 兼容地址')">
                <span>OpenAI Base URL</span>
                <code>{{ endpointBase }}/v1</code>
              </button>
              <button type="button" class="gateway-endpoint-chip" @click="copy(endpointBase, '已复制 Anthropic 兼容地址')">
                <span>Anthropic Base URL</span>
                <code>{{ endpointBase }}</code>
              </button>
            </div>
          </section>

          <section class="gateway-card">
            <header class="gateway-card-head">
              <h3>快速接入本机 Agent CLI</h3>
              <span class="gateway-hint">无需改写主配置即可在任意终端体验自动故障转移</span>
            </header>
            <div class="gateway-snippets">
              <div v-for="snippet in agentSnippets" :key="snippet.name" class="gateway-snippet">
                <div class="gateway-snippet-head">
                  <strong>{{ snippet.name }}</strong>
                  <a-button size="mini" type="text" @click="copy(snippet.command, `已复制 ${snippet.name} 接入命令`)">
                    <template #icon><Copy :size="12" /></template>复制命令
                  </a-button>
                </div>
                <pre>{{ snippet.command }}</pre>
              </div>
            </div>
          </section>
        </div>

        <!-- Tab 2: 路由组与故障转移 -->
        <div v-else-if="activeTab === 'routing'" class="gateway-tab-panel">
          <section v-if="status?.activeCooldowns.length" class="gateway-card is-warn-card">
            <header class="gateway-card-head">
              <h3>当前冷却中的节点（{{ status.activeCooldowns.length }}）</h3>
              <a-button size="mini" @click="clearCooldowns">清除全部冷却</a-button>
            </header>
            <ul class="gateway-cooldown-list">
              <li v-for="item in status.activeCooldowns" :key="item.providerId">
                <strong>{{ item.providerName }}</strong>
                <span>{{ item.reason }}</span>
                <em>剩余 {{ item.remainingSecs }}s</em>
              </li>
            </ul>
          </section>

          <section class="gateway-card">
            <header class="gateway-card-head">
              <h3>自动故障转移策略</h3>
              <a-button type="primary" size="mini" :loading="saving" @click="saveConfig">保存配置</a-button>
            </header>
            <div class="gateway-form-grid is-three">
              <label class="gateway-field">
                <span>最多切换次数</span>
                <a-input-number v-model="draft.failover.maxAttempts" size="small" :min="1" :max="8" />
              </label>
              <label class="gateway-field">
                <span>429 冷却（秒）</span>
                <a-input-number v-model="draft.failover.cooldown429Secs" size="small" :min="5" :max="3600" />
              </label>
              <label class="gateway-field">
                <span>5xx 冷却（秒）</span>
                <a-input-number v-model="draft.failover.cooldown5xxSecs" size="small" :min="5" :max="3600" />
              </label>
            </div>
            <label class="gateway-checkbox">
              <input v-model="draft.failover.skipZeroBalance" type="checkbox" />
              <span>自动跳过已知可用余额为 0 或额度窗口已用尽的中转站</span>
            </label>
          </section>

          <section class="gateway-card">
            <header class="gateway-card-head">
              <h3>路由组（模型分流与候选池）</h3>
              <a-button size="mini" type="outline" @click="addRoutingGroup">
                <template #icon><Plus :size="12" /></template>新建路由组
              </a-button>
            </header>

            <div v-if="!draft.routingGroups.length" class="gateway-zero-config-note">
              <strong>当前处于开箱即用的自动路由模式</strong>
              <p>未配置路由组时，网关会自动汇总全部启用、有可用密钥且余额充足的中转站，按健康度自动择优与故障转移。如需按模型家族（如 <code>claude-*</code> / <code>gpt-*</code>）精细分流，点右上角新建路由组即可。</p>
            </div>

            <div v-for="(group, groupIdx) in draft.routingGroups" :key="group.id" class="gateway-group-box">
              <div class="gateway-group-head">
                <a-input v-model="group.name" size="small" placeholder="路由组名称" style="max-width: 180px" />
                <a-select v-model="group.strategy" size="small" style="max-width: 140px">
                  <a-option v-for="opt in strategyOptions" :key="opt.value" :value="opt.value">{{ opt.label }}</a-option>
                </a-select>
                <a-button size="mini" type="text" status="danger" @click="removeRoutingGroup(groupIdx)">
                  <template #icon><Trash2 :size="13" /></template>
                </a-button>
              </div>
              <label class="gateway-field">
                <span>匹配模型规则（逗号分隔，如 <code>claude-*</code>, <code>gpt-*</code>, <code>*</code>）</span>
                <a-input
                  :model-value="group.modelPatterns.join(', ')"
                  size="small"
                  placeholder="claude-*, *"
                  @update:model-value="updateGroupPatterns(group, String($event))"
                />
              </label>

              <div class="gateway-members">
                <div v-for="(member, mIdx) in group.members" :key="`${group.id}-${member.providerId}`" class="gateway-member-row">
                  <span class="gateway-member-rank">{{ mIdx + 1 }}</span>
                  <strong class="gateway-member-name">{{ providerName(member.providerId) }}</strong>
                  <span
                    v-if="providerSummaryBadge(member.providerId)"
                    class="gateway-member-balance"
                    :class="`is-${providerSummaryBadge(member.providerId)?.tone}`"
                  >{{ providerSummaryBadge(member.providerId)?.text }}</span>
                  <a-select
                    :model-value="member.upstreamProtocol ?? 'passthrough'"
                    size="mini"
                    style="max-width: 128px"
                    title="同协议透传，或执行 Anthropic ↔ OpenAI 双向流式互转"
                    @update:model-value="member.upstreamProtocol = $event as GatewayUpstreamProtocol"
                  >
                    <a-option value="passthrough">同协议透传</a-option>
                    <a-option value="openaiChat">转 OpenAI</a-option>
                    <a-option value="anthropicMessages">转 Anthropic</a-option>
                  </a-select>
                  <a-input
                    :model-value="member.modelOverride ?? ''"
                    size="mini"
                    placeholder="可选：覆写模型名"
                    style="max-width: 135px"
                    @update:model-value="member.modelOverride = String($event).trim() || null"
                  />
                  <div class="gateway-member-ops">
                    <button type="button" :disabled="mIdx === 0" title="上移" @click="moveMember(group, mIdx, -1)"><ArrowUp :size="12" /></button>
                    <button type="button" :disabled="mIdx === group.members.length - 1" title="下移" @click="moveMember(group, mIdx, 1)"><ArrowDown :size="12" /></button>
                    <button type="button" class="is-danger" title="移除" @click="removeMember(group, mIdx)"><Trash2 :size="12" /></button>
                  </div>
                </div>
                <a-select
                  placeholder="添加中转站到候选池…"
                  size="small"
                  :model-value="''"
                  @change="addMemberToGroup(group, String($event))"
                >
                  <a-option
                    v-for="p in enabledProviders.filter((item) => !group.members.some((m) => m.providerId === item.identity.id))"
                    :key="p.identity.id"
                    :value="p.identity.id"
                  >
                    {{ providerCardTitle(p) }}（{{ providerProtocolLabel(p.identity.protocol) }}）
                  </a-option>
                </a-select>
              </div>
            </div>
          </section>

          <!-- 模型别名映射 -->
          <section class="gateway-card">
            <header class="gateway-card-head">
              <h3>模型别名映射</h3>
              <a-button size="mini" type="outline" @click="addModelAlias">
                <template #icon><Plus :size="12" /></template>添加别名
              </a-button>
            </header>
            <p v-if="!draft.modelAliases.length" class="gateway-hint" style="margin: 0">
              例如将 Claude Code 请求的 <code>claude-haiku-4-5</code> 自动映射为低价模型 <code>gpt-4o-mini</code> 或 <code>deepseek-chat</code>。
            </p>
            <div v-else class="gateway-alias-list">
              <div v-for="(alias, idx) in draft.modelAliases" :key="idx" class="gateway-alias-row">
                <a-input v-model="alias.from" size="small" placeholder="请求模型名（如 claude-haiku-4-5）" />
                <span class="gateway-alias-arrow">→</span>
                <a-input v-model="alias.to" size="small" placeholder="映射目标模型（如 deepseek-chat）" />
                <a-button size="mini" type="text" status="danger" @click="removeModelAlias(idx)">
                  <template #icon><Trash2 :size="13" /></template>
                </a-button>
              </div>
            </div>
          </section>

          <!-- 路由链路实时预演 -->
          <section class="gateway-card">
            <header class="gateway-card-head">
              <h3>路由链路预演（Dry-Run）</h3>
              <span class="gateway-hint">基于已保存配置预测实际命中与故障转移顺序</span>
            </header>
            <div class="gateway-preview-bar">
              <a-select v-model="previewProtocol" size="small" style="max-width: 155px">
                <a-option value="anthropicMessages">Anthropic 入口</a-option>
                <a-option value="openaiChat">OpenAI 入口</a-option>
              </a-select>
              <a-input
                v-model="previewModel"
                size="small"
                placeholder="输入模型名（如 claude-sonnet-4-5 / gpt-5）"
                @press-enter="runRoutePreview"
              />
              <a-button size="small" type="primary" :loading="previewLoading" @click="runRoutePreview">
                <template #icon><Compass :size="13" /></template>预演
              </a-button>
            </div>
            <div v-if="routePreview" class="gateway-preview-result">
              <div class="gateway-preview-summary">
                <span>命中路由组：<strong>{{ routePreview.groupName || "自动健康兜底池" }}</strong></span>
                <span v-if="routePreview.resolvedModel !== routePreview.requestedModel">
                  别名解析：<code>{{ routePreview.requestedModel }}</code> → <code>{{ routePreview.resolvedModel }}</code>
                </span>
              </div>
              <div v-if="!routePreview.candidates.length" class="gateway-hint">
                当前没有可用候选节点（请检查已启用中转站、API Key 或余额）。
              </div>
              <ol v-else class="gateway-preview-chain">
                <li v-for="(item, idx) in routePreview.candidates" :key="`${item.providerId}-${idx}`">
                  <span class="gateway-member-rank">{{ idx + 1 }}</span>
                  <strong>{{ item.providerName }}</strong>
                  <code>{{ item.targetModel }}</code>
                  <span v-if="item.willTranslate" class="gateway-translated-pill">跨协议</span>
                  <span v-if="item.cooledRemainingSecs" class="gateway-failover-pill">冷却 {{ item.cooledRemainingSecs }}s</span>
                  <span v-else-if="item.unlimited" class="gateway-cost-pill">不限额</span>
                  <span v-else-if="item.availableBalance != null" class="gateway-cost-pill">${{ item.availableBalance.toFixed(2) }}</span>
                </li>
              </ol>
            </div>
          </section>
        </div>

        <!-- Tab 3: 实时请求流 -->
        <div v-else class="gateway-tab-panel">
          <section class="gateway-card">
            <header class="gateway-card-head">
              <h3>最近请求记录（{{ logs.length }}）</h3>
              <a-button size="mini" type="text" @click="refreshAll">
                <template #icon><RefreshCw :size="12" /></template>刷新
              </a-button>
            </header>
            <div v-if="!logs.length" class="gateway-empty-card">
              还没有经过本地网关的请求。启动网关并把 Agent CLI 指向 <code>{{ endpointBase }}</code> 后，每次路由与故障转移会实时出现在这里。
            </div>
            <ul v-else class="gateway-log-list">
              <li v-for="log in logs" :key="log.id" class="gateway-log-item" :class="{ 'is-error': log.statusCode >= 400 || Boolean(log.error) }">
                <div class="gateway-log-top">
                  <span class="gateway-log-status" :class="{ 'is-ok': log.statusCode >= 200 && log.statusCode < 300 && !log.error }">
                    {{ log.statusCode }}
                  </span>
                  <span class="gateway-log-proto">{{ protocolLabel(log.protocol) }}</span>
                  <span v-if="log.translated" class="gateway-translated-pill" title="已自动执行 Anthropic → OpenAI 跨协议流式互转">跨协议</span>
                  <strong class="gateway-log-model">
                    {{ log.requestedModel || "未指定模型" }}
                    <template v-if="log.resolvedModel && log.resolvedModel !== log.requestedModel"> → {{ log.resolvedModel }}</template>
                  </strong>
                  <span class="gateway-log-time">{{ formatTime(log.timestampMs) }}</span>
                </div>
                <div class="gateway-log-meta">
                  <span>命中：<strong>{{ log.providerName || "无可用节点" }}</strong></span>
                  <span v-if="log.groupName">路由组：{{ log.groupName }}</span>
                  <span v-if="log.ttftMs != null">TTFT {{ log.ttftMs }}ms</span>
                  <span>总耗时 {{ log.durationMs }}ms</span>
                  <span v-if="log.inputTokens != null || log.outputTokens != null">
                    Token {{ formatTokens(log.inputTokens) }}↑ / {{ formatTokens(log.outputTokens) }}↓
                    <template v-if="log.cachedTokens">（缓存 {{ formatTokens(log.cachedTokens) }}）</template>
                  </span>
                  <span v-if="log.estimatedCostUsd != null && log.estimatedCostUsd > 0" class="gateway-cost-pill">
                    {{ formatUsd(log.estimatedCostUsd) }}
                  </span>
                  <span v-if="log.failoverCount > 0" class="gateway-failover-pill">
                    自动切站 ×{{ log.failoverCount }}
                  </span>
                </div>
                <p v-if="log.failoverChain.length" class="gateway-log-chain">
                  故障链：{{ log.failoverChain.join(" → ") }} → {{ log.providerName || "终止" }}
                </p>
                <p v-if="log.error" class="gateway-log-error">{{ log.error }}</p>
              </li>
            </ul>
          </section>
        </div>
      </template>
    </div>
  </a-drawer>
</template>

<style scoped>
.gateway-drawer-body {
  display: flex;
  flex-direction: column;
  gap: 14px;
  padding-bottom: 16px;
}

.gateway-hero-card {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  border: 1px solid var(--color-border-2);
  border-radius: 12px;
  padding: 14px 16px;
  background: var(--color-fill-1);
}

.gateway-hero-card.is-running {
  border-color: color-mix(in srgb, rgb(var(--green-6)) 40%, var(--color-border-2));
  background: color-mix(in srgb, rgb(var(--green-6)) 6%, var(--color-fill-1));
}

.gateway-hero-main {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: 6px;
}

.gateway-hero-title {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  font-size: 14px;
}

.gateway-status-dot {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  background: var(--color-text-4);
}

.gateway-status-dot.is-running {
  background: rgb(var(--green-6));
  box-shadow: 0 0 0 3px color-mix(in srgb, rgb(var(--green-6)) 24%, transparent);
}

.gateway-hero-endpoint {
  border-radius: 5px;
  padding: 2px 6px;
  background: var(--color-bg-2);
  color: var(--color-text-2);
  font-size: 12px;
}

.gateway-hero-stats {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  color: var(--color-text-3);
  font-size: 12px;
}

.gateway-hero-stats strong {
  color: var(--color-text-1);
  font-variant-numeric: tabular-nums;
}

.gateway-hero-stats .is-warn strong {
  color: rgb(var(--orange-6));
}

.gateway-tabs {
  display: flex;
  gap: 6px;
  border-bottom: 1px solid var(--color-border-2);
  padding-bottom: 8px;
}

.gateway-tabs button {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  border: 1px solid transparent;
  border-radius: 8px;
  padding: 6px 12px;
  background: transparent;
  color: var(--color-text-2);
  font: inherit;
  font-size: 12.5px;
  cursor: pointer;
}

.gateway-tabs button.active {
  border-color: color-mix(in srgb, rgb(var(--arcoblue-6)) 30%, transparent);
  background: color-mix(in srgb, rgb(var(--arcoblue-6)) 10%, transparent);
  color: rgb(var(--arcoblue-6));
  font-weight: 600;
}

.gateway-tab-badge {
  border-radius: 999px;
  padding: 0 6px;
  background: color-mix(in srgb, rgb(var(--orange-6)) 18%, transparent);
  color: rgb(var(--orange-6));
  font-size: 10.5px;
  font-style: normal;
  font-weight: 700;
}

.gateway-tab-badge.is-neutral {
  background: var(--color-fill-2);
  color: var(--color-text-3);
}

.gateway-tab-panel {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.gateway-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
  border: 1px solid var(--color-border-2);
  border-radius: 10px;
  padding: 13px 14px;
  background: var(--color-bg-2);
}

.gateway-card.is-warn-card {
  border-color: color-mix(in srgb, rgb(var(--orange-6)) 40%, var(--color-border-2));
}

.gateway-card-head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.gateway-card-head h3 {
  margin: 0;
  font-size: 13.5px;
  font-weight: 650;
}

.gateway-hint {
  color: var(--color-text-3);
  font-size: 11.5px;
}

.gateway-form-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 10px;
}

.gateway-form-grid.is-three {
  grid-template-columns: repeat(3, minmax(0, 1fr));
}

.gateway-field {
  display: flex;
  flex-direction: column;
  gap: 5px;
  color: var(--color-text-2);
  font-size: 12px;
}

.gateway-key-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  border: 1px solid var(--color-border-2);
  border-radius: 8px;
  padding: 7px 10px;
  background: var(--color-fill-1);
}

.gateway-key-label {
  color: var(--color-text-3);
  font-size: 12px;
}

.gateway-key-value {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  font-size: 12px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-key-actions {
  display: inline-flex;
  align-items: center;
  gap: 2px;
}

.gateway-endpoints-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px;
}

.gateway-endpoint-chip {
  display: flex;
  flex-direction: column;
  gap: 3px;
  border: 1px solid var(--color-border-2);
  border-radius: 8px;
  padding: 8px 10px;
  background: var(--color-fill-1);
  color: var(--color-text-1);
  text-align: left;
  cursor: pointer;
}

.gateway-endpoint-chip:hover {
  border-color: rgb(var(--arcoblue-6));
}

.gateway-endpoint-chip span {
  color: var(--color-text-3);
  font-size: 11px;
}

.gateway-endpoint-chip code {
  font-size: 12px;
}

.gateway-snippets {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.gateway-snippet {
  border: 1px solid var(--color-border-2);
  border-radius: 8px;
  padding: 8px 10px;
  background: var(--color-fill-1);
}

.gateway-snippet-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 6px;
  font-size: 12px;
}

.gateway-snippet pre {
  margin: 0;
  overflow-x: auto;
  font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  font-size: 11.5px;
  line-height: 1.55;
}

.gateway-checkbox {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  color: var(--color-text-2);
  font-size: 12.5px;
  cursor: pointer;
}

.gateway-zero-config-note {
  border: 1px dashed var(--color-border-3);
  border-radius: 8px;
  padding: 12px;
  color: var(--color-text-2);
  font-size: 12px;
  line-height: 1.65;
}

.gateway-zero-config-note p {
  margin: 4px 0 0;
  color: var(--color-text-3);
}

.gateway-group-box {
  display: flex;
  flex-direction: column;
  gap: 10px;
  border: 1px solid var(--color-border-2);
  border-radius: 9px;
  padding: 11px 12px;
  background: var(--color-fill-1);
}

.gateway-group-head {
  display: flex;
  align-items: center;
  gap: 8px;
}

.gateway-members {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.gateway-member-row {
  display: flex;
  align-items: center;
  gap: 8px;
  border: 1px solid var(--color-border-2);
  border-radius: 7px;
  padding: 6px 8px;
  background: var(--color-bg-2);
  font-size: 12px;
}

.gateway-member-rank {
  display: inline-flex;
  width: 20px;
  height: 20px;
  align-items: center;
  justify-content: center;
  border-radius: 50%;
  background: var(--color-fill-2);
  color: var(--color-text-3);
  font-size: 11px;
  font-weight: 700;
}

.gateway-member-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-member-ops {
  display: inline-flex;
  gap: 3px;
}

.gateway-member-ops button {
  display: inline-flex;
  width: 22px;
  height: 22px;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--color-border-2);
  border-radius: 5px;
  background: transparent;
  color: var(--color-text-2);
  cursor: pointer;
}

.gateway-member-ops button.is-danger:hover {
  border-color: rgb(var(--red-6));
  color: rgb(var(--red-6));
}

.gateway-cooldown-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
  font-size: 12px;
}

.gateway-cooldown-list li {
  display: flex;
  align-items: center;
  gap: 8px;
}

.gateway-cooldown-list em {
  margin-left: auto;
  color: rgb(var(--orange-6));
  font-style: normal;
  font-weight: 600;
}

.gateway-empty-card {
  padding: 28px 16px;
  color: var(--color-text-3);
  font-size: 12.5px;
  line-height: 1.65;
  text-align: center;
}

.gateway-log-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.gateway-log-item {
  display: flex;
  flex-direction: column;
  gap: 4px;
  border: 1px solid var(--color-border-2);
  border-radius: 8px;
  padding: 9px 11px;
  background: var(--color-fill-1);
  font-size: 12px;
}

.gateway-log-item.is-error {
  border-color: color-mix(in srgb, rgb(var(--red-6)) 35%, var(--color-border-2));
}

.gateway-log-top {
  display: flex;
  align-items: center;
  gap: 7px;
}

.gateway-log-status {
  border-radius: 4px;
  padding: 1px 6px;
  background: color-mix(in srgb, rgb(var(--red-6)) 14%, transparent);
  color: rgb(var(--red-6));
  font-size: 11px;
  font-weight: 700;
}

.gateway-log-status.is-ok {
  background: color-mix(in srgb, rgb(var(--green-6)) 14%, transparent);
  color: rgb(var(--green-6));
}

.gateway-log-proto {
  border: 1px solid var(--color-border-2);
  border-radius: 4px;
  padding: 0 5px;
  color: var(--color-text-3);
  font-size: 10.5px;
}

.gateway-log-model {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-log-time {
  color: var(--color-text-3);
  font-size: 11px;
  font-variant-numeric: tabular-nums;
}

.gateway-log-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  color: var(--color-text-3);
  font-size: 11.5px;
}

.gateway-failover-pill {
  border-radius: 999px;
  padding: 0 7px;
  background: color-mix(in srgb, rgb(var(--orange-6)) 15%, transparent);
  color: rgb(var(--orange-6));
  font-weight: 600;
}

.gateway-translated-pill {
  border-radius: 4px;
  padding: 0 5px;
  background: color-mix(in srgb, rgb(var(--arcoblue-6)) 14%, transparent);
  color: rgb(var(--arcoblue-6));
  font-size: 10.5px;
  font-weight: 600;
}

.gateway-cost-pill {
  border-radius: 999px;
  padding: 0 6px;
  background: color-mix(in srgb, rgb(var(--green-6)) 13%, transparent);
  color: rgb(var(--green-6));
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.gateway-hero-actions {
  display: inline-flex;
  align-items: center;
  gap: 8px;
}

.gateway-member-balance {
  border-radius: 999px;
  padding: 1px 6px;
  font-size: 10.5px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.gateway-member-balance.is-ok {
  background: color-mix(in srgb, rgb(var(--green-6)) 13%, transparent);
  color: rgb(var(--green-6));
}

.gateway-member-balance.is-warn {
  background: color-mix(in srgb, rgb(var(--orange-6)) 15%, transparent);
  color: rgb(var(--orange-6));
}

.gateway-member-balance.is-error {
  background: color-mix(in srgb, rgb(var(--red-6)) 15%, transparent);
  color: rgb(var(--red-6));
}

.gateway-member-balance.is-muted {
  background: var(--color-fill-2);
  color: var(--color-text-3);
}

.gateway-alias-list {
  display: flex;
  flex-direction: column;
  gap: 7px;
}

.gateway-alias-row {
  display: flex;
  align-items: center;
  gap: 6px;
}

.gateway-alias-arrow {
  color: var(--color-text-3);
  font-size: 12px;
}

.gateway-preview-bar {
  display: flex;
  align-items: center;
  gap: 8px;
}

.gateway-preview-result {
  display: flex;
  flex-direction: column;
  gap: 8px;
  border: 1px solid var(--color-border-2);
  border-radius: 8px;
  padding: 10px 12px;
  background: var(--color-fill-1);
  font-size: 12px;
}

.gateway-preview-summary {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  color: var(--color-text-2);
}

.gateway-preview-chain {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.gateway-preview-chain li {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 7px;
}

.gateway-log-chain,
.gateway-log-error {
  margin: 0;
  font-size: 11.5px;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.gateway-log-chain {
  color: var(--color-text-3);
}

.gateway-log-error {
  color: rgb(var(--red-6));
}
</style>
