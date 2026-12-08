<script setup lang="ts">
import { computed } from "vue";
import { IconExperiment } from "@arco-design/web-vue/es/icon";
import { Compass, Network, ShieldOff } from "@lucide/vue";
import { useCliRuntimeStore } from "../stores/cli-runtime";
import { useGatewayStore } from "../stores/gateway";
import { useSettingsStore } from "../stores/settings";
import type { AgentCliKind, LivenessRecord, Provider } from "../stores/providers";
import { agentCliLabel, isAgentCliKind } from "../utils/cli-environment";
import AgentCliIcon from "./AgentCliIcon.vue";
import { providerDisplayLabel } from "../utils/provider-display";
import { livenessTimestamp, parseLivenessTimestamp } from "../utils/provider-liveness";
import "../styles/modules/liveness-details.css";

const props = defineProps<{
  visible: boolean;
  provider: Provider | null;
}>();
const store = useCliRuntimeStore();
const gatewayStore = useGatewayStore();
const settingsStore = useSettingsStore();

const gatewayCooldown = computed(() =>
  props.provider ? gatewayStore.providerCooldown(props.provider.identity.id) : null,
);

const hasGatewayLink = computed(() => {
  if (!props.provider) return false;
  if (gatewayStore.status?.running || gatewayCooldown.value) return true;
  const pid = props.provider.identity.id;
  if (gatewayStore.status?.nodeHealth?.some((n) => n.providerId === pid)) return true;
  return (settingsStore.settings.gateway?.routingGroups ?? []).some((g) =>
    g.members.some((m) => m.providerId === pid),
  );
});

function openProviderGatewayLogs() {
  if (!props.provider) return;
  const name = providerDisplayLabel(props.provider);
  emit("update:visible", false);
  gatewayStore.openNodeLogs(name);
}

function previewRecordModel(record: LivenessRecord) {
  const model = (record.modelId || record.model || "").trim();
  if (!model) return;
  emit("update:visible", false);
  gatewayStore.openRoutePreview(model);
}

async function unblockProviderCooldown() {
  if (!props.provider) return;
  await gatewayStore.clearProviderCooldown(props.provider.identity.id);
}

const emit = defineEmits<{
  "update:visible": [visible: boolean];
}>();

const cumulative = computed(() => ({
  runCount: props.provider?.liveness.runCount ?? 0,
  inputTokens: props.provider?.liveness.totalInputTokens ?? 0,
  outputTokens: props.provider?.liveness.totalOutputTokens ?? 0,
  totalTokens: props.provider?.liveness.totalTokens ?? 0,
  costUsd: props.provider?.liveness.totalCostUsd ?? 0,
}));

const records = computed(() =>
  [...(props.provider?.liveness.records ?? [])].sort(
    (left, right) => livenessTimestamp(right) - livenessTimestamp(left),
  ),
);

const modalTitle = computed(() =>
  props.provider ? `${providerDisplayLabel(props.provider)} · 测活明细` : "测活明细",
);

function formatDateTime(value: string) {
  const timestamp = parseLivenessTimestamp(value);
  if (timestamp <= 0) {
    return "--";
  }
  const date = new Date(timestamp);
  const pad = (item: number) => String(item).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function sourceLabel(source: string | undefined) {
  if (source === "automatic") return "自动测活";
  if (source === "manual") return "单次测活";
  return source || "未知来源";
}

function recordCliKind(record: LivenessRecord): AgentCliKind | null {
  return isAgentCliKind(record.cliKind) ? record.cliKind : null;
}

function cliLabel(record: LivenessRecord) {
  const kind = recordCliKind(record);
  return kind ? agentCliLabel(store.cliEnvironmentProbe, kind) : "未知方式";
}

function durationLabel(value: number) {
  if (!Number.isFinite(value) || value <= 0) {
    return "--";
  }
  if (value < 1000) {
    return `${Math.round(value)} ms`;
  }
  return `${(value / 1000).toFixed(2)} s`;
}

function numberLabel(value: number | null | undefined) {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return "--";
  }
  return Math.round(value).toLocaleString();
}

function costLabel(value: number | null | undefined) {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return "--";
  }
  return `$${value.toFixed(6)}`;
}

function responseText(record: LivenessRecord) {
  return record.responseRaw?.trim() || record.responsePreview?.trim() || record.message || "--";
}
</script>

<template>
  <a-modal
    :visible="visible"
    modal-class="surface-modal liveness-details-modal"
    :footer="false"
    :width="860"
    unmount-on-close
    @update:visible="emit('update:visible', $event)"
  >
    <template #title>
      <div class="surface-modal-title liveness-details-title">
        <span class="surface-modal-title-icon"><icon-experiment /></span>
        <span class="surface-modal-title-copy">
          <strong>{{ modalTitle }}</strong>
        </span>
      </div>
    </template>
    <div class="liveness-details">
      <section class="liveness-summary">
        <div class="liveness-summary-stats">
          <div>
            <span>累计测活</span>
            <strong>{{ cumulative.runCount.toLocaleString() }} 次</strong>
          </div>
          <div>
            <span>累计 Token</span>
            <strong>{{ numberLabel(cumulative.totalTokens) }}</strong>
          </div>
          <div>
            <span>累计费用</span>
            <strong>{{ costLabel(cumulative.costUsd) }}</strong>
          </div>
          <div>
            <span>输入 / 输出</span>
            <strong>{{ numberLabel(cumulative.inputTokens) }} / {{ numberLabel(cumulative.outputTokens) }}</strong>
          </div>
        </div>
        <div v-if="hasGatewayLink" class="liveness-summary-gateway">
          <a-tag v-if="gatewayCooldown" color="orangered" size="small">
            网关冷却中 · 剩余 {{ gatewayCooldown.remainingSecs }}s
          </a-tag>
          <a-button
            v-if="gatewayCooldown"
            size="mini"
            type="outline"
            status="warning"
            @click="unblockProviderCooldown"
          >
            <template #icon><ShieldOff :size="12" /></template>
            解除网关冷却
          </a-button>
          <a-button
            size="mini"
            type="text"
            @click="openProviderGatewayLogs"
          >
            <template #icon><Network :size="12" /></template>
            查看网关日志
          </a-button>
        </div>
      </section>

      <a-empty v-if="records.length === 0" description="还没有测活记录" />
      <div v-else class="liveness-record-list">
        <section
          v-for="(record, index) in records"
          :key="`${record.checkedAt}-${index}`"
          class="liveness-record"
        >
          <div class="liveness-record-summary">
            <a-tag :color="record.ok ? 'green' : 'red'">
              {{ record.ok ? "成功" : "失败" }}
            </a-tag>
            <strong>{{ formatDateTime(record.checkedAt) }}</strong>
            <span>{{ sourceLabel(record.source) }}</span>
            <a-tooltip :content="cliLabel(record)">
              <span class="liveness-record-cli" :aria-label="cliLabel(record)">
                <AgentCliIcon
                  v-if="recordCliKind(record)"
                  :kind="recordCliKind(record) || 'codex'"
                  :size="17"
                />
                <span v-else>--</span>
              </span>
            </a-tooltip>
            <span>{{ record.modelId || record.model || "--" }}</span>
            <span>{{ durationLabel(record.latencyMs) }}</span>
            <span>Token {{ numberLabel(record.totalTokens) }}</span>
            <a-button
              v-if="record.modelId || record.model"
              size="mini"
              type="text"
              style="margin-left: auto"
              title="在本地网关路由预演中测试此模型"
              @click="previewRecordModel(record)"
            >
              <template #icon><Compass :size="12" /></template>
              路由预演
            </a-button>
          </div>

          <div class="liveness-record-grid">
            <div>
              <span>Base URL</span>
              <code>{{ record.baseUrl || "--" }}</code>
            </div>
            <div>
              <span>状态消息</span>
              <code>{{ record.message || "--" }}</code>
            </div>
            <div>
              <span>Token 用量</span>
              <code>
                输入 {{ numberLabel(record.inputTokens) }} /
                缓存 {{ numberLabel(record.cachedInputTokens) }} /
                输出 {{ numberLabel(record.outputTokens) }} /
                推理 {{ numberLabel(record.reasoningOutputTokens) }} /
                合计 {{ numberLabel(record.totalTokens) }}
              </code>
            </div>
            <div>
              <span>费用</span>
              <code>{{ costLabel(record.totalCostUsd) }}</code>
            </div>
          </div>

          <a-collapse :bordered="false" class="liveness-record-collapse">
            <a-collapse-item header="测活话术" key="prompt">
              <pre>{{ record.prompt || "--" }}</pre>
            </a-collapse-item>
            <a-collapse-item header="响应数据" key="response">
              <pre>{{ responseText(record) }}</pre>
            </a-collapse-item>
            <a-collapse-item header="完整命令" key="command">
              <pre>{{ record.commandPreview || "--" }}</pre>
            </a-collapse-item>
          </a-collapse>
        </section>
      </div>
    </div>
  </a-modal>
</template>

<style scoped>
.liveness-summary {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 12px 14px;
  margin-bottom: 14px;
  border: 1px solid var(--color-border-2);
  border-radius: 8px;
  background: var(--color-fill-1);
}

.liveness-summary-stats {
  display: flex;
  flex-wrap: wrap;
  gap: 18px;
}

.liveness-summary-stats > div {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.liveness-summary-stats span {
  font-size: 12px;
  color: var(--color-text-3);
}

.liveness-summary-stats strong {
  font-size: 15px;
  color: var(--color-text-1);
}

.liveness-summary-gateway {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  padding-top: 8px;
  border-top: 1px dashed var(--color-border-2);
}

.liveness-record-cli {
  display: inline-grid;
  width: 24px;
  height: 24px;
  flex: 0 0 24px;
  place-items: center;
  border: 1px solid var(--color-border-2);
  border-radius: 5px;
  background: var(--color-fill-1);
}
</style>
