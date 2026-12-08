<script setup lang="ts">
import { computed } from "vue";
import {
  AlertTriangle,
  ArrowUpCircle,
  CalendarCheck2,
  CheckCircle2,
  KeyRound,
  Power,
  Radio,
  RefreshCw,
  Wallet,
} from "@lucide/vue";
import type { AgentCliDescriptor, AgentCliKind, GatewayCooldownInfo, Provider } from "../stores/providers";
import { useCliRuntimeStore } from "../stores/cli-runtime";
import { useAgentLifecycleStore } from "../stores/agent-lifecycle";
import { useGatewayStore } from "../stores/gateway";
import { useSettingsStore } from "../stores/settings";
import {
  auditGatewayRoutingGroups,
  listExceededGatewayGroupBudgets,
} from "./gateway/gatewayFormat";
import {
  providerCardErrorLabel,
  providerCardStatusTone,
  providerCardTitle,
  providerHasNoAvailableBalance,
} from "../utils/provider-display";
import { providerNeedsCheckIn } from "../utils/provider-actions";
import { agentCliLabel } from "../utils/cli-environment";
import AgentCliIcon from "./AgentCliIcon.vue";

const props = defineProps<{
  visible: boolean;
  providers: Provider[];
  agents: AgentCliDescriptor[];
  agentAvailable: boolean;
  globalCheckInInProgress: boolean;
  gatewayCooldowns?: GatewayCooldownInfo[];
}>();

const emit = defineEmits<{
  close: [];
  reauthorize: [provider: Provider];
  refreshProvider: [provider: Provider];
  checkInProvider: [provider: Provider];
  checkInAll: [];
  toggleProvider: [provider: Provider];
  editProvider: [provider: Provider];
  openAgent: [kind: AgentCliKind];
  openGateway: [];
}>();

const cliStore = useCliRuntimeStore();
const lifecycleStore = useAgentLifecycleStore();
const gatewayStore = useGatewayStore();
const settingsStore = useSettingsStore();

const gatewayBudgetAlert = computed(() => {
  const st = gatewayStore.status;
  const limit = settingsStore.settings.gateway?.failover?.dailyBudgetUsd;
  if (!st?.budgetExceeded || !limit || limit <= 0) return null;
  return {
    spent: st.todayCostUsd ?? 0,
    limit,
    blocking: settingsStore.settings.gateway?.failover?.budgetAction === "block",
  };
});

const gatewayGroupBudgetAlerts = computed(() =>
  listExceededGatewayGroupBudgets(
    settingsStore.settings.gateway?.routingGroups,
    gatewayStore.status?.groupSpend24h,
  ),
);

const gatewayRouteHealthAudit = computed(() =>
  auditGatewayRoutingGroups(
    settingsStore.settings.gateway?.routingGroups,
    props.providers,
    gatewayStore.status?.nodeHealth,
  ),
);

function boundAgentsForProvider(providerId: string): AgentCliKind[] {
  const kinds = new Set<AgentCliKind>();
  for (const config of cliStore.cliRuntime.configs) {
    if (config.providerId === providerId) kinds.add(config.cliKind);
  }
  return [...kinds];
}

const errorProviders = computed(() =>
  props.providers
    .filter((provider) => providerCardStatusTone(provider) === "error")
    .map((provider) => ({
      provider,
      title: providerCardTitle(provider),
      errorLabel: providerCardErrorLabel(provider) || provider.runtime.errorMessage || "同步或认证异常",
      canReauth: Boolean(provider.actions.reauthenticate),
      boundAgents: boundAgentsForProvider(provider.identity.id),
    })),
);

const pendingCheckInProviders = computed(() =>
  props.providers
    .filter(
      (provider) =>
        provider.runtime.enabled
        && providerCardStatusTone(provider) === "warning"
        && providerNeedsCheckIn(provider),
    )
    .map((provider) => ({
      provider,
      title: providerCardTitle(provider),
    })),
);

const exhaustedProviders = computed(() =>
  props.providers
    .filter(
      (provider) =>
        provider.runtime.enabled
        && providerCardStatusTone(provider) !== "error"
        && providerHasNoAvailableBalance(provider),
    )
    .map((provider) => ({
      provider,
      title: providerCardTitle(provider),
      boundAgents: boundAgentsForProvider(provider.identity.id),
    })),
);

const updatableAgents = computed(() => {
  if (!props.agentAvailable) return [];
  const targets = lifecycleStore.catalog?.targets ?? [];
  const seen = new Set<AgentCliKind>();
  const list: { kind: AgentCliKind; label: string; current: string; latest: string }[] = [];
  for (const target of targets) {
    if (target.version?.state !== "updateAvailable" || seen.has(target.agentKind)) continue;
    seen.add(target.agentKind);
    const descriptor = props.agents.find((item) => item.kind === target.agentKind);
    list.push({
      kind: target.agentKind,
      label: descriptor?.label ?? agentCliLabel(cliStore.cliEnvironmentProbe, target.agentKind),
      current: target.installation.installedVersion || "当前版本",
      latest: target.version.latestVersion || "新版本",
    });
  }
  return list;
});

const totalCount = computed(
  () =>
    errorProviders.value.length
    + pendingCheckInProviders.value.length
    + exhaustedProviders.value.length
    + updatableAgents.value.length
    + (props.gatewayCooldowns?.length ?? 0)
    + (gatewayBudgetAlert.value ? 1 : 0)
    + gatewayGroupBudgetAlerts.value.length
    + (gatewayRouteHealthAudit.value.totalIssues > 0 ? 1 : 0),
);

function runAndMaybeClose(fn: () => void, shouldClose = false) {
  fn();
  if (shouldClose) emit("close");
}
</script>

<template>
  <a-drawer
    :visible="visible"
    :width="440"
    :footer="false"
    title="待处理与异常中心"
    class="action-inbox-drawer"
    closable
    mask-closable
    esc-to-close
    unmount-on-close
    @cancel="emit('close')"
  >
    <div class="action-inbox-body">
      <div v-if="totalCount === 0" class="action-inbox-clean">
        <CheckCircle2 :size="36" class="action-inbox-clean-icon" aria-hidden="true" />
        <h3>当前全部正常</h3>
        <p>没有认证失效、待签到、余额耗尽或待处理的异常事项。</p>
      </div>

      <template v-else>
        <!-- 1. 认证失效与同步异常 -->
        <section v-if="errorProviders.length" class="action-inbox-section">
          <header class="action-inbox-section-head">
            <span class="action-inbox-section-title is-error">
              <AlertTriangle :size="15" aria-hidden="true" />
              异常与认证失效
            </span>
            <em class="action-inbox-count is-error">{{ errorProviders.length }}</em>
          </header>
          <ul class="action-inbox-list">
            <li v-for="item in errorProviders" :key="item.provider.identity.id" class="action-inbox-item">
              <div class="action-inbox-item-main">
                <strong>{{ item.title }}</strong>
                <p class="action-inbox-item-sub is-error">{{ item.errorLabel }}</p>
                <div v-if="item.boundAgents.length" class="action-inbox-affected">
                  <span>影响绑定中的 Agent：</span>
                  <span
                    v-for="kind in item.boundAgents"
                    :key="kind"
                    class="action-inbox-agent-chip"
                  >
                    <AgentCliIcon :kind="kind" :size="12" />
                    {{ agentCliLabel(cliStore.cliEnvironmentProbe, kind) }}
                  </span>
                </div>
              </div>
              <div class="action-inbox-item-actions">
                <a-button
                  v-if="item.canReauth"
                  type="primary"
                  status="danger"
                  size="mini"
                  @click="runAndMaybeClose(() => emit('reauthorize', item.provider), true)"
                >
                  <template #icon><KeyRound :size="12" /></template>
                  修复认证
                </a-button>
                <a-button
                  size="mini"
                  @click="emit('refreshProvider', item.provider)"
                >
                  <template #icon><RefreshCw :size="12" /></template>
                  重试
                </a-button>
                <a-button
                  size="mini"
                  type="text"
                  @click="runAndMaybeClose(() => emit('editProvider', item.provider), true)"
                >
                  编辑
                </a-button>
              </div>
            </li>
          </ul>
        </section>

        <!-- 2. 今日待签到 -->
        <section v-if="pendingCheckInProviders.length" class="action-inbox-section">
          <header class="action-inbox-section-head">
            <span class="action-inbox-section-title is-warn">
              <CalendarCheck2 :size="15" aria-hidden="true" />
              今日待签到
            </span>
            <div class="action-inbox-section-extra">
              <a-button
                size="mini"
                type="primary"
                :loading="globalCheckInInProgress"
                @click="emit('checkInAll')"
              >一键全部签到</a-button>
            </div>
          </header>
          <ul class="action-inbox-list">
            <li v-for="item in pendingCheckInProviders" :key="item.provider.identity.id" class="action-inbox-item is-compact">
              <div class="action-inbox-item-main">
                <strong>{{ item.title }}</strong>
                <p class="action-inbox-item-sub">尚未完成今日签到</p>
              </div>
              <div class="action-inbox-item-actions">
                <a-button size="mini" @click="emit('checkInProvider', item.provider)">签到</a-button>
              </div>
            </li>
          </ul>
        </section>

        <!-- 3. 余额耗尽 -->
        <section v-if="exhaustedProviders.length" class="action-inbox-section">
          <header class="action-inbox-section-head">
            <span class="action-inbox-section-title is-warn">
              <Wallet :size="15" aria-hidden="true" />
              余额已耗尽
            </span>
            <em class="action-inbox-count is-warn">{{ exhaustedProviders.length }}</em>
          </header>
          <ul class="action-inbox-list">
            <li v-for="item in exhaustedProviders" :key="item.provider.identity.id" class="action-inbox-item">
              <div class="action-inbox-item-main">
                <strong>{{ item.title }}</strong>
                <p class="action-inbox-item-sub">当前可用余额为 0</p>
                <div v-if="item.boundAgents.length" class="action-inbox-affected">
                  <span>仍绑定于：</span>
                  <span
                    v-for="kind in item.boundAgents"
                    :key="kind"
                    class="action-inbox-agent-chip"
                  >
                    <AgentCliIcon :kind="kind" :size="12" />
                    {{ agentCliLabel(cliStore.cliEnvironmentProbe, kind) }}
                  </span>
                </div>
              </div>
              <div class="action-inbox-item-actions">
                <a-button size="mini" @click="emit('toggleProvider', item.provider)">
                  <template #icon><Power :size="12" /></template>
                  停用
                </a-button>
                <a-button size="mini" type="text" @click="runAndMaybeClose(() => emit('editProvider', item.provider), true)">
                  查看
                </a-button>
              </div>
            </li>
          </ul>
        </section>

        <!-- 4. 本机 Agent CLI 可更新 -->
        <section v-if="updatableAgents.length" class="action-inbox-section">
          <header class="action-inbox-section-head">
            <span class="action-inbox-section-title is-info">
              <ArrowUpCircle :size="15" aria-hidden="true" />
              Agent CLI 可更新
            </span>
            <em class="action-inbox-count is-info">{{ updatableAgents.length }}</em>
          </header>
          <ul class="action-inbox-list">
            <li v-for="item in updatableAgents" :key="item.kind" class="action-inbox-item is-compact">
              <div class="action-inbox-item-main">
                <strong class="action-inbox-agent-title">
                  <AgentCliIcon :kind="item.kind" :size="15" />
                  {{ item.label }}
                </strong>
                <p class="action-inbox-item-sub">{{ item.current }} → {{ item.latest }}</p>
              </div>
              <div class="action-inbox-item-actions">
                <a-button
                  size="mini"
                  type="outline"
                  @click="runAndMaybeClose(() => emit('openAgent', item.kind), true)"
                >前往查看</a-button>
              </div>
            </li>
          </ul>
        </section>
        <!-- 5. 本地网关日预算超限（全局与单路由组） -->
        <section v-if="gatewayBudgetAlert || gatewayGroupBudgetAlerts.length" class="action-inbox-section">
          <header class="action-inbox-section-head">
            <span class="action-inbox-section-title is-error">
              <Radio :size="15" aria-hidden="true" />
              本地网关 24h 预算超限
            </span>
            <a-button
              size="mini"
              type="outline"
              status="danger"
              @click="runAndMaybeClose(() => gatewayStore.openDrawer('routing'), true)"
            >调整预算</a-button>
          </header>
          <ul class="action-inbox-list">
            <li v-if="gatewayBudgetAlert" class="action-inbox-item is-compact">
              <div class="action-inbox-item-main">
                <strong>全局 24h 消费 ${{ gatewayBudgetAlert.spent.toFixed(4) }} / 上限 ${{ gatewayBudgetAlert.limit.toFixed(2) }}</strong>
                <p class="action-inbox-item-sub is-error">
                  {{ gatewayBudgetAlert.blocking ? "当前处于 429 熔断拦截状态，新请求将被拒绝" : "当前为仅告警模式，请求仍继续放行" }}
                </p>
              </div>
            </li>
            <li v-for="group in gatewayGroupBudgetAlerts" :key="group.id" class="action-inbox-item is-compact">
              <div class="action-inbox-item-main">
                <strong>路由组「{{ group.name }}」已消费 ${{ group.spent.toFixed(4) }} / 上限 ${{ group.limit.toFixed(2) }}</strong>
                <p class="action-inbox-item-sub is-error">
                  {{ settingsStore.settings.gateway?.failover?.budgetAction === "block" ? "该组已触发 429 熔断拦截，其他路由组不受影响" : "该组已触发超限告警，请求继续放行" }}
                </p>
              </div>
              <div class="action-inbox-item-actions">
                <a-button
                  size="mini"
                  type="text"
                  @click="runAndMaybeClose(() => gatewayStore.openNodeLogs(group.name), true)"
                >日志</a-button>
              </div>
            </li>
          </ul>
        </section>

        <!-- 5.5 网关路由健康漂移 -->
        <section v-if="gatewayRouteHealthAudit.totalIssues > 0" class="action-inbox-section">
          <header class="action-inbox-section-head">
            <span class="action-inbox-section-title is-warn">
              <Radio :size="15" aria-hidden="true" />
              路由组健康巡检待优化
            </span>
            <a-button
              size="mini"
              type="outline"
              status="warning"
              @click="runAndMaybeClose(() => gatewayStore.openDrawer('routing'), true)"
            >去巡检优化</a-button>
          </header>
          <ul class="action-inbox-list">
            <li class="action-inbox-item is-compact">
              <div class="action-inbox-item-main">
                <strong>发现 {{ gatewayRouteHealthAudit.totalIssues }} 处路由配置漂移</strong>
                <p class="action-inbox-item-sub">
                  <template v-if="gatewayRouteHealthAudit.deadMembers > 0">{{ gatewayRouteHealthAudit.deadMembers }} 个停用/缺失节点</template>
                  <template v-if="gatewayRouteHealthAudit.deadMembers > 0 && (gatewayRouteHealthAudit.zeroBalanceMembers > 0 || gatewayRouteHealthAudit.cooledFrontMembers > 0)"> · </template>
                  <template v-if="gatewayRouteHealthAudit.zeroBalanceMembers > 0">{{ gatewayRouteHealthAudit.zeroBalanceMembers }} 个零余额节点</template>
                  <template v-if="gatewayRouteHealthAudit.zeroBalanceMembers > 0 && gatewayRouteHealthAudit.cooledFrontMembers > 0"> · </template>
                  <template v-if="gatewayRouteHealthAudit.cooledFrontMembers > 0">{{ gatewayRouteHealthAudit.cooledFrontMembers }} 个组异常节点排在健康节点前</template>
                </p>
              </div>
            </li>
          </ul>
        </section>

        <!-- 6. 本地网关冷却中的节点 -->
        <section v-if="gatewayCooldowns?.length" class="action-inbox-section">
          <header class="action-inbox-section-head">
            <span class="action-inbox-section-title is-warn">
              <Radio :size="15" aria-hidden="true" />
              本地网关冷却节点
            </span>
            <div class="action-inbox-section-extra">
              <a-button size="mini" type="text" @click="void gatewayStore.clearAllCooldowns()">
                全部解封
              </a-button>
              <a-button
                size="mini"
                type="outline"
                @click="runAndMaybeClose(() => emit('openGateway'), true)"
              >打开网关</a-button>
            </div>
          </header>
          <ul class="action-inbox-list">
            <li v-for="item in gatewayCooldowns" :key="`${item.providerId}:${item.reason}`" class="action-inbox-item is-compact">
              <div class="action-inbox-item-main">
                <strong>{{ item.providerName }}</strong>
                <p class="action-inbox-item-sub">{{ item.reason }} · 剩余冷却 {{ item.remainingSecs }}s</p>
              </div>
              <div class="action-inbox-item-actions">
                <a-button
                  size="mini"
                  type="text"
                  @click="runAndMaybeClose(() => gatewayStore.openNodeLogs(item.providerName), true)"
                >
                  日志
                </a-button>
                <a-button size="mini" type="text" @click="void gatewayStore.clearProviderCooldown(item.providerId)">
                  解封
                </a-button>
              </div>
            </li>
          </ul>
        </section>
      </template>
    </div>
  </a-drawer>
</template>

<style scoped>
.action-inbox-body {
  display: flex;
  flex-direction: column;
  gap: 18px;
  padding-bottom: 12px;
}

.action-inbox-clean {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 56px 20px;
  text-align: center;
  color: var(--color-text-3);
}

.action-inbox-clean-icon {
  color: rgb(var(--green-6));
}

.action-inbox-clean h3 {
  margin: 4px 0 0;
  color: var(--color-text-1);
  font-size: 15px;
  font-weight: 600;
}

.action-inbox-clean p {
  margin: 0;
  font-size: 12.5px;
  line-height: 1.6;
}

.action-inbox-section {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.action-inbox-section-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.action-inbox-section-title {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  font-weight: 650;
}

.action-inbox-section-title.is-error { color: rgb(var(--red-6)); }
.action-inbox-section-title.is-warn { color: rgb(var(--orange-6)); }
.action-inbox-section-title.is-info { color: rgb(var(--arcoblue-6)); }

.action-inbox-count {
  border-radius: 999px;
  padding: 1px 7px;
  font-size: 11px;
  font-style: normal;
  font-weight: 600;
}

.action-inbox-count.is-error {
  background: color-mix(in srgb, rgb(var(--red-6)) 14%, transparent);
  color: rgb(var(--red-6));
}

.action-inbox-count.is-warn {
  background: color-mix(in srgb, rgb(var(--orange-6)) 14%, transparent);
  color: rgb(var(--orange-6));
}

.action-inbox-count.is-info {
  background: color-mix(in srgb, rgb(var(--arcoblue-6)) 14%, transparent);
  color: rgb(var(--arcoblue-6));
}

.action-inbox-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.action-inbox-item {
  display: flex;
  flex-direction: column;
  gap: 8px;
  border: 1px solid var(--color-border-2);
  border-radius: 10px;
  padding: 10px 12px;
  background: var(--color-fill-1);
}

.action-inbox-item.is-compact {
  flex-direction: row;
  align-items: center;
  justify-content: space-between;
}

.action-inbox-item-main {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  gap: 3px;
}

.action-inbox-item-main strong {
  overflow: hidden;
  color: var(--color-text-1);
  font-size: 13px;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.action-inbox-agent-title {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.action-inbox-item-sub {
  margin: 0;
  color: var(--color-text-3);
  font-size: 12px;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.action-inbox-item-sub.is-error {
  color: rgb(var(--red-6));
}

.action-inbox-affected {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px;
  margin-top: 2px;
  color: var(--color-text-3);
  font-size: 11px;
}

.action-inbox-agent-chip {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  border: 1px solid var(--color-border-2);
  border-radius: 999px;
  padding: 1px 7px;
  background: var(--color-bg-2);
  color: var(--color-text-2);
}

.action-inbox-item-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}
</style>
