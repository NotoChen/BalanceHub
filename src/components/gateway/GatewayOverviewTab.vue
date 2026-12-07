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
  GatewayHealthProbeResult,
  GatewayStatus,
} from "../../stores/provider-types";
import {
  formatGatewayTokens,
  formatGatewayUsd,
} from "./gatewayFormat";

const props = defineProps<{
  status: GatewayStatus | null;
  endpointBase: string;
  activeApiKey: string;
  revealKey: boolean;
  busy: boolean;
  probing: boolean;
  probeResult: GatewayHealthProbeResult | null;
  launchingCli: boolean;
}>();

const emit = defineEmits<{
  toggleRevealKey: [];
  copy: [text: string, label: string];
  resetKey: [];
  probeHealth: [];
  clearCooldowns: [];
  launchCli: [cliKind: AgentCliKind];
}>();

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

const curlSnippet = computed(() =>
  `curl ${props.endpointBase}/v1/models -H "Authorization: Bearer ${props.activeApiKey || "<KEY>"}"`,
);

const cliButtons: { kind: AgentCliKind; label: string; hint: string }[] = [
  { kind: "claudeCode", label: "Claude Code", hint: "Anthropic 协议 + 跨协议容灾" },
  { kind: "codex", label: "Codex CLI", hint: "OpenAI Responses / Chat 路由" },
  { kind: "opencode", label: "OpenCode", hint: "多模型别名与故障转移" },
];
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

    <div class="gateway-card">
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

    <div v-if="(status?.activeCooldowns.length ?? 0) > 0" class="gateway-card is-warn">
      <div class="gateway-card-head">
        <h4>冷却中的节点（{{ status?.activeCooldowns.length }}）</h4>
        <a-button size="mini" type="outline" @click="emit('clearCooldowns')">立即解除全部冷却</a-button>
      </div>
      <div class="gateway-cooldown-list">
        <div v-for="item in status?.activeCooldowns" :key="item.providerId" class="gateway-cooldown-item">
          <div>
            <strong>{{ item.providerName }}</strong>
            <span>{{ item.reason }}</span>
          </div>
          <span class="gateway-cooldown-ttl">剩余 {{ item.remainingSecs }}s</span>
        </div>
      </div>
    </div>

    <div class="gateway-card">
      <h4>手动接入环境变量（支持 OpenAI / Responses / Anthropic / count_tokens）</h4>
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

@media (max-width: 640px) {
  .gateway-cli-launch-grid {
    grid-template-columns: 1fr;
  }
}
</style>
