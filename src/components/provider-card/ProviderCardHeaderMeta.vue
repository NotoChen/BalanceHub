<script setup lang="ts">
import { computed } from "vue";
import { Radio } from "@lucide/vue";
import AgentCliIcon from "../AgentCliIcon.vue";
import { useCliRuntimeStore } from "../../stores/cli-runtime";
import { useGatewayStore } from "../../stores/gateway";
import type { AgentCliKind, Provider } from "../../stores/providers";
import { agentCliLabel } from "../../utils/cli-environment";
import {
  providerCardErrorLabel,
  providerCardStatusLabel,
  providerCardStatusTitle,
  type ProviderCardTone,
} from "../../utils/provider-display";

/// 卡片标题右侧只有两件事：谁正在用这张卡，以及这张卡自己现在什么状态。
/// 四类卡片共用这一块，状态点和文案不再各写一套。
const props = withDefaults(
  defineProps<{
    provider: Provider;
    tone: ProviderCardTone;
    interactive?: boolean;
    activeCliCounts?: Partial<Record<AgentCliKind, number>>;
    warningLabel?: string;
    /// 全局刷新已排队到这张卡：状态标改说「排队中」，不让用户以为刷新没反应。
    refreshQueued?: boolean;
  }>(),
  {
    interactive: true,
    activeCliCounts: () => ({}),
    warningLabel: "需关注",
    refreshQueued: false,
  },
);

const emit = defineEmits<{
  openCliInstances: [provider: Provider, cliKind: AgentCliKind];
}>();

const store = useCliRuntimeStore();
const gatewayStore = useGatewayStore();
const gatewayCooldown = computed(() => gatewayStore.providerCooldown(props.provider.identity.id));
const gatewayGroups = computed(() => gatewayStore.providerGroupNames(props.provider.identity.id));
const showGatewayBadge = computed(() =>
  Boolean(gatewayCooldown.value || (gatewayStore.status?.running && gatewayGroups.value.length > 0)),
);
const activeCliSignals = computed(() =>
  Object.entries(props.activeCliCounts)
    .filter((entry): entry is [AgentCliKind, number] => Number(entry[1]) > 0)
    .map(([cliKind, count]) => ({
      cliKind,
      count,
      label: agentCliLabel(store.cliEnvironmentProbe, cliKind),
    })),
);
const statusLabel = computed(() =>
  props.refreshQueued
    ? "排队中"
    : providerCardStatusLabel(
        props.tone,
        props.warningLabel,
        providerCardErrorLabel(props.provider),
      ),
);
/// 悬停说明只补卡片没写出来的异常消息，重复状态词属于噪音。
const statusTitle = computed(() => providerCardStatusTitle(props.provider));

function openCliInstances(cliKind: AgentCliKind) {
  emit("openCliInstances", props.provider, cliKind);
}
</script>

<template>
  <div class="provider-card-header-meta">
    <div
      v-if="activeCliSignals.length > 0"
      class="provider-card-cli-signals"
      aria-label="CLI 使用状态"
    >
      <template v-for="signal in activeCliSignals" :key="signal.cliKind">
        <button
          v-if="interactive"
          type="button"
          class="provider-card-cli-signal provider-card-cli-signal-active"
          :title="`查看 ${signal.count} 个 ${signal.label} 临时 CLI`"
          :aria-label="`查看 ${signal.count} 个 ${signal.label} 临时 CLI`"
          @click.stop="openCliInstances(signal.cliKind)"
          @pointerdown.stop
        >
          <AgentCliIcon :kind="signal.cliKind" :size="17" />
          <b>{{ signal.count }}</b>
        </button>
        <span
          v-else
          class="provider-card-cli-signal provider-card-cli-signal-active"
          :title="`${signal.count} 个 ${signal.label} 临时 CLI`"
          :aria-label="`${signal.count} 个 ${signal.label} 临时 CLI`"
        >
          <AgentCliIcon :kind="signal.cliKind" :size="17" />
          <b>{{ signal.count }}</b>
        </span>
      </template>
    </div>
    <button
      v-if="showGatewayBadge"
      type="button"
      class="provider-card-gateway-badge"
      :class="gatewayCooldown ? 'is-cooldown' : 'is-routed'"
      :title="gatewayCooldown
        ? `本地网关冷却中（剩余 ${gatewayCooldown.remainingSecs}s）：${gatewayCooldown.reason}，点击管理`
        : `已接入本地路由网关：${gatewayGroups.join('、')}，点击管理`"
      @click.stop="gatewayStore.openDrawer(gatewayCooldown ? 'overview' : 'routing')"
      @pointerdown.stop
    >
      <Radio :size="11" aria-hidden="true" />
      <span>{{ gatewayCooldown ? `冷却 ${gatewayCooldown.remainingSecs}s` : "网关" }}</span>
    </button>
    <span class="provider-card-status" :title="statusTitle">
      <i aria-hidden="true"></i>
      <span>{{ statusLabel }}</span>
    </span>
  </div>
</template>

<style scoped>
.provider-card-gateway-badge {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  padding: 2px 6px;
  border-radius: 999px;
  border: 1px solid transparent;
  font-size: 10.5px;
  font-weight: 600;
  line-height: 1.2;
  cursor: pointer;
  white-space: nowrap;
  font-variant-numeric: tabular-nums;
}

.provider-card-gateway-badge.is-routed {
  background: rgba(16, 185, 129, 0.12);
  border-color: rgba(16, 185, 129, 0.28);
  color: #10b981;
}

.provider-card-gateway-badge.is-cooldown {
  background: rgba(245, 158, 11, 0.14);
  border-color: rgba(245, 158, 11, 0.35);
  color: #d97706;
}

.provider-card-gateway-badge:hover {
  filter: brightness(1.08);
}
</style>
