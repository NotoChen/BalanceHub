<script setup lang="ts">
import { computed } from "vue";
import {
  Activity,
  CheckCircle2,
  Copy,
  Eye,
  EyeOff,
  RotateCcw,
  ShieldAlert,
  Terminal,
} from "@lucide/vue";
import type {
  AgentCliKind,
  GatewayBudgetAction,
  GatewayHealthProbeResult,
  GatewayRoutingGroup,
  GatewayStatus,
} from "../../stores/provider-types";
import {
  formatGatewayTokens,
  formatGatewayUsd,
  formatObservedTtl,
} from "./gatewayFormat";
import { isWebHost } from "../../api/transport.ts";
import { supportsCommand } from "../../composables/useHostCapabilities";

const props = defineProps<{
  status: GatewayStatus | null;
  endpointBase: string;
  activeApiKey: string;
  revealKey: boolean;
  busy: boolean;
  probing: boolean;
  probeResult: GatewayHealthProbeResult | null;
  launchingCli: boolean;
  dailyBudgetUsd?: number | null;
  budgetAction?: GatewayBudgetAction;
  routingGroups?: GatewayRoutingGroup[];
}>();

const emit = defineEmits<{
  toggleRevealKey: [];
  copy: [text: string, label: string];
  resetKey: [];
  probeHealth: [];
  clearCooldowns: [];
  clearProviderCooldown: [providerId: string];
  inspectNodeLogs: [providerName: string];
  launchCli: [cliKind: AgentCliKind];
}>();

const nodeHealthList = computed(() => props.status?.nodeHealth ?? []);

const groupBudgetSummary = computed(() => {
  const spendMap = props.status?.groupSpend24h ?? {};
  return (props.routingGroups ?? [])
    .filter((group) => group.enabled && group.members.some((m) => m.enabled))
    .map((group) => {
      const spent = spendMap[group.id] ?? 0;
      const limit = group.dailyBudgetUsd && group.dailyBudgetUsd > 0 ? group.dailyBudgetUsd : null;
      const ratio = limit ? Math.min(1, spent / limit) : 0;
      const exceeded = limit != null && spent >= limit;
      return {
        id: group.id,
        name: group.name || group.id,
        memberCount: group.members.filter((m) => m.enabled).length,
        spent,
        limit,
        ratio,
        exceeded,
        lightweightModel: group.lightweightModel?.trim() || null,
      };
    });
});

const canLaunchCli = computed(() => supportsCommand("launch_temporary_cli"));

const remoteLoopbackHint = computed(() => {
  if (!isWebHost || typeof window === "undefined") return false;
  const host = window.location.hostname;
  const isRemote = host !== "127.0.0.1" && host !== "localhost" && host !== "::1" && host !== "[::1]";
  const bind = props.status?.bindHost || "";
  const isLoopbackBind = bind === "127.0.0.1" || bind === "localhost" || bind === "::1";
  return isRemote && isLoopbackBind;
});

function isNodeSaturated(node: NonNullable<GatewayStatus["nodeHealth"]>[number]): boolean {
  const concFull = node.maxConcurrency > 0 && node.inFlight >= node.maxConcurrency;
  const rpmFull = node.maxRpm > 0 && node.currentRpm >= node.maxRpm;
  return concFull || rpmFull;
}

function nodeTone(node: NonNullable<GatewayStatus["nodeHealth"]>[number]): "cooled" | "saturated" | "ok" {
  if (node.cooledRemainingSecs != null) return "cooled";
  if (isNodeSaturated(node)) return "saturated";
  return "ok";
}

const maskedApiKey = computed(() => {
  const key = props.activeApiKey;
  if (!key) return "启动后自动生成";
  if (props.revealKey || key.length <= 14) return key;
  return `${key.slice(0, 10)}••••••${key.slice(-4)}`;
});

const successRate = computed(() => {
  const total = props.status?.totalRequests ?? 0;
  if (!total) return "—";
  const ok = props.status?.successRequests ?? 0;
  return `${Math.round((ok / total) * 100)}%`;
});

const claudeSnippet = computed(() =>
  `export ANTHROPIC_BASE_URL="${props.endpointBase}"\nexport ANTHROPIC_AUTH_TOKEN="${props.activeApiKey || "<启动后自动生成>"}"`,
);

const codexSnippet = computed(() =>
  `export OPENAI_BASE_URL="${props.endpointBase}/v1"\nexport OPENAI_API_KEY="${props.activeApiKey || "<启动后自动生成>"}"`,
);

const geminiSnippet = computed(() =>
  `export GOOGLE_GEMINI_BASE_URL="${props.endpointBase}"\nexport GEMINI_API_KEY="${props.activeApiKey || "<启动后自动生成>"}"`,
);

const curlSnippet = computed(() =>
  `curl ${props.endpointBase}/v1/models -H "Authorization: Bearer ${props.activeApiKey || "<KEY>"}"`,
);

const cliButtons: { kind: AgentCliKind; label: string; hint: string }[] = [
  { kind: "claudeCode", label: "Claude Code", hint: "Anthropic 协议 + 跨协议容灾" },
  { kind: "codex", label: "Codex CLI", hint: "OpenAI Responses / Chat 路由" },
  { kind: "gemini", label: "Gemini CLI", hint: "Gemini 原生入口 + 自动转译" },
  { kind: "opencode", label: "OpenCode", hint: "多模型别名与故障转移" },
];

const budgetLimit = computed(() => {
  const val = props.dailyBudgetUsd;
  return typeof val === "number" && Number.isFinite(val) && val > 0 ? val : null;
});

const todaySpend = computed(() => props.status?.todayCostUsd ?? 0);

const budgetPercent = computed(() => {
  if (!budgetLimit.value) return 0;
  return Math.min(100, Math.round((todaySpend.value / budgetLimit.value) * 100));
});

const budgetTone = computed<"ok" | "warn" | "err">(() => {
  if (!budgetLimit.value) return "ok";
  const ratio = todaySpend.value / budgetLimit.value;
  if (ratio >= 1) return "err";
  if (ratio >= 0.8) return "warn";
  return "ok";
});
</script>

<template>
  <div class="gateway-section-stack">
    <div class="gateway-kpis">
      <div class="gateway-kpi">
        <span>累计请求</span>
        <strong>{{ status?.totalRequests ?? 0 }}</strong>
        <small v-if="(status?.inFlightRequests ?? 0) > 0">在途并发 {{ status?.inFlightRequests }}</small>
      </div>
      <div class="gateway-kpi">
        <span>成功率</span>
        <strong>{{ successRate }}</strong>
      </div>
      <div class="gateway-kpi">
        <span>故障转移</span>
        <strong>{{ status?.failoverRequests ?? 0 }}</strong>
      </div>
      <div class="gateway-kpi">
        <span>粘性会话</span>
        <strong>{{ status?.activeStickySessions ?? 0 }}</strong>
        <small>Prompt Cache 保持</small>
      </div>
      <div class="gateway-kpi">
        <span>累计估算消费</span>
        <strong>{{ formatGatewayUsd(status?.totalCostUsd) }}</strong>
        <small v-if="(status?.totalInputTokens ?? 0) + (status?.totalOutputTokens ?? 0) > 0">
          入 {{ formatGatewayTokens(status?.totalInputTokens) }} · 出 {{ formatGatewayTokens(status?.totalOutputTokens) }}
          <template v-if="(status?.totalCachedTokens ?? 0) > 0"> · 缓存 {{ formatGatewayTokens(status?.totalCachedTokens) }}</template>
        </small>
      </div>
    </div>

    <div v-if="budgetLimit" class="gateway-budget-card" :class="`is-${budgetTone}`">
      <div class="gateway-budget-head">
        <span>24 小时预算护栏（{{ budgetAction === 'block' ? '超限熔断 429' : '超限仅告警' }}）</span>
        <strong>{{ formatGatewayUsd(todaySpend) }} / ${{ budgetLimit.toFixed(2) }}（{{ budgetPercent }}%）</strong>
      </div>
      <div class="gateway-budget-track">
        <div class="gateway-budget-fill" :class="`is-${budgetTone}`" :style="{ width: `${budgetPercent}%` }" />
      </div>
    </div>

    <div v-if="canLaunchCli" class="gateway-card">
      <div class="gateway-card-head">
        <div>
          <h4>一键以本地网关启动临时 CLI</h4>
          <p class="gateway-card-sub">
            直接以临时环境变量注入本地网关地址与密钥，不改写本机原生配置文件，支持自动故障转移与跨协议互转。
          </p>
        </div>
      </div>
      <div class="gateway-cli-launch-grid">
        <button
          v-for="item in cliButtons"
          :key="item.kind"
          type="button"
          class="gateway-cli-launch-btn"
          :disabled="launchingCli || busy"
          @click="emit('launchCli', item.kind)"
        >
          <Terminal :size="15" />
          <div class="gateway-cli-launch-copy">
            <strong>{{ item.label }}</strong>
            <span>{{ item.hint }}</span>
          </div>
        </button>
      </div>
    </div>

    <div class="gateway-card">
      <div class="gateway-card-head">
        <h4>网关接入凭据</h4>
        <div class="gateway-inline-actions">
          <a-button
            size="mini"
            type="outline"
            :loading="probing"
            :disabled="!status?.running"
            @click="emit('probeHealth')"
          >
            <template #icon><Activity :size="12" /></template>
            连通自测
          </a-button>
          <a-button size="mini" type="text" :disabled="busy" @click="emit('resetKey')">
            <template #icon><RotateCcw :size="12" /></template>
            轮换密钥
          </a-button>
        </div>
      </div>

      <div v-if="probeResult" class="gateway-probe-banner" :class="probeResult.ok ? 'is-ok' : 'is-err'">
        <CheckCircle2 v-if="probeResult.ok" :size="14" />
        <ShieldAlert v-else :size="14" />
        <span>{{ probeResult.message }}</span>
        <span class="gateway-probe-meta">{{ probeResult.latencyMs }}ms · {{ probeResult.modelCount }} 个模型</span>
      </div>

      <div v-if="remoteLoopbackHint" class="gateway-remote-hint">
        当前通过远程浏览器访问无界面服务端，而网关绑定在 <code>{{ status?.bindHost }}</code>（仅限服务端本机访问）。若需在局域网或远程客户端直接接入，请在「路由组与故障转移」中将监听地址改为 <code>0.0.0.0</code> 或通过 SSH 端口转发访问。
      </div>

      <div class="gateway-kv-row">
        <span class="gateway-kv-label">网关地址</span>
        <code class="gateway-kv-value">{{ endpointBase }}</code>
        <button type="button" class="gateway-icon-btn" title="复制地址" @click="emit('copy', endpointBase, '网关地址')">
          <Copy :size="13" />
        </button>
      </div>
      <div class="gateway-kv-row">
        <span class="gateway-kv-label">访问密钥</span>
        <code class="gateway-kv-value">{{ maskedApiKey }}</code>
        <button type="button" class="gateway-icon-btn" title="显示或隐藏" @click="emit('toggleRevealKey')">
          <EyeOff v-if="revealKey" :size="13" />
          <Eye v-else :size="13" />
        </button>
        <button
          type="button"
          class="gateway-icon-btn"
          title="复制密钥"
          :disabled="!activeApiKey"
          @click="emit('copy', activeApiKey, '网关密钥')"
        >
          <Copy :size="13" />
        </button>
      </div>
    </div>

    <div v-if="nodeHealthList.length > 0" class="gateway-card">
      <div class="gateway-card-head">
        <h4>实时节点健康与负载（{{ nodeHealthList.length }}）</h4>
        <span class="gateway-node-head-hint">近 24h 指标 · 运行时每 3s 自动刷新</span>
      </div>
      <div class="gateway-node-list">
        <div
          v-for="node in nodeHealthList"
          :key="node.providerId"
          class="gateway-node-row"
          :class="`is-${nodeTone(node)}`"
        >
          <div class="gateway-node-main">
            <span class="gateway-node-dot" :class="`is-${nodeTone(node)}`" />
            <strong class="gateway-node-name" :title="node.providerName">{{ node.providerName }}</strong>
            <span v-if="node.groupNames.length > 0" class="gateway-node-group" :title="node.groupNames.join('、')">
              {{ node.groupNames[0] }}<template v-if="node.groupNames.length > 1"> +{{ node.groupNames.length - 1 }}</template>
            </span>
          </div>
          <div class="gateway-node-metrics">
            <span
              v-if="node.inFlight > 0 || node.maxConcurrency > 0"
              class="gateway-node-pill"
              :class="{ 'is-saturated': node.maxConcurrency > 0 && node.inFlight >= node.maxConcurrency }"
            >
              并发 {{ node.inFlight }}<template v-if="node.maxConcurrency > 0">/{{ node.maxConcurrency }}</template>
            </span>
            <span
              v-if="node.currentRpm > 0 || node.maxRpm > 0"
              class="gateway-node-pill"
              :class="{ 'is-saturated': node.maxRpm > 0 && node.currentRpm >= node.maxRpm }"
            >
              RPM {{ node.currentRpm }}<template v-if="node.maxRpm > 0">/{{ node.maxRpm }}</template>
            </span>
            <span v-if="node.recentRequests > 0" class="gateway-node-stat">
              {{ node.recentRequests }} 次 · {{ node.recentSuccessRate != null ? `${Math.round(node.recentSuccessRate * 100)}%` : "—" }}
              <template v-if="node.avgTtftMs != null"> · {{ node.avgTtftMs }}ms</template>
            </span>
            <span
              v-if="node.cacheHitRate != null"
              class="gateway-node-pill is-cache"
              title="被动观测到的 Prompt-Cache 命中率与实测保活窗口下界（零额外探测消耗）"
            >
              缓存 {{ Math.round(node.cacheHitRate * 100) }}%<template v-if="node.observedCacheTtlSecs"> · TTL≥{{ formatObservedTtl(node.observedCacheTtlSecs) }}</template>
            </span>
            <span v-if="node.cooledRemainingSecs != null" class="gateway-node-pill is-cooled" :title="node.cooldownReason || undefined">
              冷却 {{ node.cooledRemainingSecs }}s
            </span>
            <span v-else-if="node.unlimited" class="gateway-node-pill is-ok">无限额</span>
            <span v-else-if="node.availableBalance != null" class="gateway-node-pill is-ok">
              ${{ node.availableBalance.toFixed(2) }}
            </span>
            <a-button
              v-if="node.cooledRemainingSecs != null"
              size="mini"
              type="text"
              @click="emit('clearProviderCooldown', node.providerId)"
            >
              解封
            </a-button>
            <a-button
              size="mini"
              type="text"
              title="按此节点筛选实时请求流"
              @click="emit('inspectNodeLogs', node.providerName)"
            >
              日志
            </a-button>
          </div>
        </div>
      </div>
    </div>

    <div v-if="groupBudgetSummary.length > 0" class="gateway-card">
      <div class="gateway-card-head">
        <h4>已启用路由组 · 24h 预算与快捷入口</h4>
      </div>
      <div class="gateway-group-budget-list">
        <div v-for="item in groupBudgetSummary" :key="item.id" class="gateway-group-budget-row">
          <div class="gateway-group-budget-top">
            <div class="gateway-group-budget-name">
              <strong>{{ item.name }}</strong>
              <span class="gateway-node-stat">{{ item.memberCount }} 节点</span>
              <span v-if="item.lightweightModel" class="gateway-node-pill is-cache">
                意图分流 → {{ item.lightweightModel }}
              </span>
            </div>
            <div class="gateway-group-budget-actions">
              <span class="gateway-node-stat" :class="{ 'is-exceeded': item.exceeded }">
                {{ formatGatewayUsd(item.spent) }}
                <template v-if="item.limit != null"> / {{ formatGatewayUsd(item.limit) }}</template>
              </span>
              <a-button
                size="mini"
                type="text"
                :title="`复制 Magpie 虚拟路由模型名 group/${item.id}`"
                @click="emit('copy', `group/${item.id}`, `${item.name} 模型前缀`)"
              >
                <template #icon><Copy :size="11" /></template>
                group/{{ item.id }}
              </a-button>
              <a-button
                size="mini"
                type="text"
                title="查看该路由组的实时代理日志"
                @click="emit('inspectNodeLogs', item.name)"
              >
                日志
              </a-button>
            </div>
          </div>
          <div v-if="item.limit != null" class="gateway-group-budget-bar">
            <div
              class="gateway-group-budget-fill"
              :class="{ 'is-exceeded': item.exceeded, 'is-warn': !item.exceeded && item.ratio >= 0.8 }"
              :style="{ width: `${Math.round(item.ratio * 100)}%` }"
            />
          </div>
        </div>
      </div>
    </div>

    <div v-if="(status?.activeCooldowns.length ?? 0) > 0" class="gateway-card is-warn">
      <div class="gateway-card-head">
        <h4>冷却中的节点（{{ status?.activeCooldowns.length }}）</h4>
        <a-button size="mini" type="outline" @click="emit('clearCooldowns')">立即解除全部冷却</a-button>
      </div>
      <div class="gateway-cooldown-list">
        <div v-for="item in status?.activeCooldowns" :key="`${item.providerId}:${item.reason}`" class="gateway-cooldown-item">
          <div>
            <strong>{{ item.providerName }}</strong>
            <span>{{ item.reason }}</span>
          </div>
          <div class="gateway-cooldown-actions">
            <span class="gateway-cooldown-ttl">剩余 {{ item.remainingSecs }}s</span>
            <a-button size="mini" type="text" @click="emit('clearProviderCooldown', item.providerId)">
              解封
            </a-button>
          </div>
        </div>
      </div>
    </div>

    <div class="gateway-card">
      <h4>手动接入环境变量（支持 OpenAI / Responses / Embeddings / Anthropic / Gemini）</h4>
      <div
        v-if="routingGroups && routingGroups.some((g) => g.enabled)"
        class="gateway-group-endpoints"
      >
        <span class="gateway-group-endpoints-label">路由组专属入口：</span>
        <button
          v-for="group in routingGroups.filter((g) => g.enabled)"
          :key="group.id"
          type="button"
          class="gateway-group-endpoint-pill"
          :title="`复制路由组「${group.name || group.id}」专属地址：${endpointBase}/g/${group.id}`"
          @click="emit('copy', `${endpointBase}/g/${group.id}`, `${group.name || group.id} 专属地址`)"
        >
          <span>{{ group.name || group.id }}</span>
          <code>/g/{{ group.id }}</code>
          <Copy :size="11" />
        </button>
      </div>
      <div class="gateway-snippet-block">
        <div class="gateway-snippet-head">
          <span>Claude Code（Anthropic Messages）</span>
          <a-button size="mini" type="text" @click="emit('copy', claudeSnippet, 'Claude Code 配置')">复制</a-button>
        </div>
        <pre>{{ claudeSnippet }}</pre>
      </div>
      <div class="gateway-snippet-block">
        <div class="gateway-snippet-head">
          <span>Codex / OpenCode / OpenAI 兼容客户端</span>
          <a-button size="mini" type="text" @click="emit('copy', codexSnippet, 'OpenAI/Codex 配置')">复制</a-button>
        </div>
        <pre>{{ codexSnippet }}</pre>
      </div>
      <div class="gateway-snippet-block">
        <div class="gateway-snippet-head">
          <span>Gemini CLI / Google GenAI SDK（支持自动转译 OpenAI 中转站）</span>
          <a-button size="mini" type="text" @click="emit('copy', geminiSnippet, 'Gemini CLI 配置')">复制</a-button>
        </div>
        <pre>{{ geminiSnippet }}</pre>
      </div>
      <div class="gateway-snippet-block">
        <div class="gateway-snippet-head">
          <span>命令行探活验证</span>
          <a-button size="mini" type="text" @click="emit('copy', curlSnippet, '探活命令')">复制</a-button>
        </div>
        <pre>{{ curlSnippet }}</pre>
      </div>
    </div>
  </div>
</template>

<style scoped>
.gateway-section-stack {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.gateway-kpis {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(112px, 1fr));
  gap: 8px;
}

.gateway-kpi {
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.gateway-kpi span {
  font-size: 11px;
  color: var(--text-tertiary);
}

.gateway-kpi strong {
  font-size: 17px;
  font-weight: 700;
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
}

.gateway-kpi small {
  font-size: 10.5px;
  color: var(--text-tertiary);
  font-variant-numeric: tabular-nums;
}

.gateway-budget-card {
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.gateway-budget-card.is-warn {
  border-color: rgba(245, 158, 11, 0.4);
  background: rgba(245, 158, 11, 0.06);
}

.gateway-budget-card.is-err {
  border-color: rgba(239, 68, 68, 0.45);
  background: rgba(239, 68, 68, 0.08);
}

.gateway-budget-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12px;
  color: var(--text-secondary);
}

.gateway-budget-head strong {
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
}

.gateway-budget-track {
  height: 6px;
  border-radius: 999px;
  background: var(--border-subtle);
  overflow: hidden;
}

.gateway-budget-fill {
  height: 100%;
  border-radius: 999px;
  transition: width 0.2s ease;
}

.gateway-budget-fill.is-ok {
  background: #10b981;
}

.gateway-budget-fill.is-warn {
  background: #f59e0b;
}

.gateway-budget-fill.is-err {
  background: #ef4444;
}

.gateway-card {
  padding: 14px;
  border-radius: 12px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-surface);
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.gateway-card.is-warn {
  border-color: rgba(245, 158, 11, 0.35);
  background: rgba(245, 158, 11, 0.04);
}

.gateway-card h4 {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--text-primary);
}

.gateway-card-sub {
  margin: 4px 0 0;
  font-size: 11.5px;
  color: var(--text-tertiary);
}

.gateway-card-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.gateway-inline-actions {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.gateway-cli-launch-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 8px;
}

.gateway-cli-launch-btn {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  color: var(--text-primary);
  text-align: left;
  cursor: pointer;
  transition: border-color 0.15s ease, background 0.15s ease, transform 0.12s ease;
}

.gateway-cli-launch-btn:hover:not(:disabled) {
  border-color: var(--accent-primary, #3b82f6);
  background: rgba(59, 130, 246, 0.08);
  transform: translateY(-1px);
}

.gateway-cli-launch-btn:disabled {
  opacity: 0.55;
  cursor: not-allowed;
}

.gateway-cli-launch-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.gateway-cli-launch-copy strong {
  font-size: 12.5px;
  font-weight: 600;
}

.gateway-cli-launch-copy span {
  font-size: 11px;
  color: var(--text-tertiary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-probe-banner {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 10px;
  border-radius: 8px;
  font-size: 12px;
}

.gateway-probe-banner.is-ok {
  border: 1px solid rgba(16, 185, 129, 0.35);
  background: rgba(16, 185, 129, 0.08);
  color: #10b981;
}

.gateway-probe-banner.is-err {
  border: 1px solid rgba(239, 68, 68, 0.35);
  background: rgba(239, 68, 68, 0.08);
  color: #ef4444;
}

.gateway-probe-meta {
  margin-left: auto;
  font-size: 11px;
  opacity: 0.85;
  font-variant-numeric: tabular-nums;
}

.gateway-kv-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 10px;
  border-radius: 8px;
  background: var(--bg-subtle);
}

.gateway-kv-label {
  font-size: 12px;
  color: var(--text-tertiary);
  min-width: 60px;
}

.gateway-kv-value {
  flex: 1;
  min-width: 0;
  font-size: 12px;
  color: var(--text-primary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  border-radius: 6px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-surface);
  color: var(--text-secondary);
  cursor: pointer;
}

.gateway-icon-btn:hover:not(:disabled) {
  color: var(--text-primary);
  border-color: var(--border-strong);
}

.gateway-cooldown-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.gateway-cooldown-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 6px 8px;
  border-radius: 8px;
  background: var(--bg-surface);
  font-size: 12px;
}

.gateway-cooldown-item div {
  display: flex;
  align-items: center;
  gap: 8px;
}

.gateway-cooldown-item span {
  color: var(--text-tertiary);
}

.gateway-cooldown-ttl {
  font-weight: 600;
  color: #d97706 !important;
  font-variant-numeric: tabular-nums;
}

.gateway-cooldown-actions {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.gateway-snippet-block {
  border: 1px solid var(--border-subtle);
  border-radius: 8px;
  overflow: hidden;
  background: var(--bg-subtle);
}

.gateway-snippet-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 4px 10px;
  border-bottom: 1px solid var(--border-subtle);
  font-size: 11.5px;
  color: var(--text-secondary);
}

.gateway-snippet-block pre {
  margin: 0;
  padding: 8px 10px;
  font-size: 11.5px;
  line-height: 1.5;
  overflow-x: auto;
  color: var(--text-primary);
}

.gateway-group-endpoints {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

.gateway-group-endpoints-label {
  font-size: 11.5px;
  color: var(--text-tertiary);
}

.gateway-group-endpoint-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 3px 8px;
  border-radius: 999px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  color: var(--text-secondary);
  font-size: 11px;
  cursor: pointer;
  transition: border-color 0.15s ease, color 0.15s ease, background 0.15s ease;
}

.gateway-group-endpoint-pill:hover {
  border-color: var(--accent-primary);
  color: var(--text-primary);
  background: var(--bg-surface);
}

.gateway-group-endpoint-pill code {
  font-size: 10.5px;
  color: var(--accent-primary);
}

.gateway-node-head-hint {
  font-size: 11px;
  color: var(--text-tertiary);
}

.gateway-node-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.gateway-node-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
  padding: 7px 10px;
  border-radius: 8px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  font-size: 12px;
}

.gateway-node-row.is-cooled {
  border-color: rgba(245, 158, 11, 0.42);
  background: rgba(245, 158, 11, 0.06);
}

.gateway-node-row.is-saturated {
  border-color: rgba(249, 115, 22, 0.38);
}

.gateway-node-main {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.gateway-node-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  flex-shrink: 0;
  background: #10b981;
}

.gateway-node-dot.is-cooled {
  background: #f59e0b;
}

.gateway-node-dot.is-saturated {
  background: #f97316;
}

.gateway-node-name {
  font-weight: 600;
  color: var(--text-primary);
  max-width: 150px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-node-group {
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--bg-surface);
  border: 1px solid var(--border-subtle);
  color: var(--text-tertiary);
  font-size: 10.5px;
  white-space: nowrap;
}

.gateway-node-metrics {
  display: inline-flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  font-variant-numeric: tabular-nums;
}

.gateway-node-stat {
  font-size: 11px;
  color: var(--text-secondary);
}

.gateway-node-pill {
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--bg-surface);
  border: 1px solid var(--border-subtle);
  color: var(--text-secondary);
  font-size: 10.5px;
  font-weight: 600;
}

.gateway-node-pill.is-ok {
  color: #10b981;
  border-color: rgba(16, 185, 129, 0.3);
}

.gateway-node-pill.is-cooled {
  color: #d97706;
  border-color: rgba(245, 158, 11, 0.4);
}

.gateway-node-pill.is-saturated {
  color: #ea580c;
  border-color: rgba(249, 115, 22, 0.45);
}

.gateway-node-pill.is-cache {
  color: #0ea5e9;
  border-color: rgba(14, 165, 233, 0.35);
}

.gateway-group-budget-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.gateway-group-budget-row {
  display: flex;
  flex-direction: column;
  gap: 5px;
  padding: 7px 9px;
  border-radius: 8px;
  background: var(--bg-subtle);
  border: 1px solid var(--border-subtle);
}

.gateway-group-budget-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
}

.gateway-group-budget-name {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
}

.gateway-group-budget-actions {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}

.gateway-node-stat.is-exceeded {
  color: #ef4444;
  font-weight: 700;
}

.gateway-group-budget-bar {
  height: 5px;
  border-radius: 999px;
  background: var(--bg-surface);
  overflow: hidden;
}

.gateway-group-budget-fill {
  height: 100%;
  border-radius: 999px;
  background: #10b981;
  transition: width 0.25s ease;
}

.gateway-group-budget-fill.is-warn {
  background: #f59e0b;
}

.gateway-group-budget-fill.is-exceeded {
  background: #ef4444;
}

.gateway-remote-hint {
  padding: 8px 10px;
  border-radius: 8px;
  border: 1px solid rgba(59, 130, 246, 0.35);
  background: rgba(59, 130, 246, 0.08);
  color: var(--text-secondary);
  font-size: 11.5px;
  line-height: 1.5;
}

@media (max-width: 640px) {
  .gateway-cli-launch-grid {
    grid-template-columns: 1fr;
  }
}
</style>
