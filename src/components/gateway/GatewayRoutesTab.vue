<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { Message } from "@arco-design/web-vue";
import {
  ArrowDown,
  ArrowUp,
  CheckCircle2,
  Compass,
  Copy,
  Download,
  Play,
  Plus,
  ShieldAlert,
  Sparkles,
  Trash2,
  Upload,
} from "@lucide/vue";
import type {
  GatewayBudgetAction,
  GatewayConfig,
  GatewayNodeHealth,
  GatewayRoutePreview,
  GatewayRouteTestResult,
  GatewayRoutingGroup,
  GatewayUpstreamProtocol,
  Provider,
  ProviderApiKeyOption,
} from "../../stores/provider-types";
import { providerApiKeyDisplayName } from "../../utils/provider-display";
import {
  GATEWAY_STRATEGY_OPTIONS,
  type GatewayPreviewProtocol,
  providerDisplayName,
  providerOptionLabel,
  providerSummaryBadge,
} from "./gatewayFormat";

const props = defineProps<{
  draft: GatewayConfig;
  providers: Provider[];
  endpointBase: string;
  gatewayRunning: boolean;
  saving: boolean;
  recommending: boolean;
  previewLoading: boolean;
  routePreview: GatewayRoutePreview | null;
  testLoading: boolean;
  routeTestResult: GatewayRouteTestResult | null;
  nodeHealth?: GatewayNodeHealth[];
  groupSpend24h?: Record<string, number>;
  previewSeed?: {
    model: string;
    protocol: GatewayPreviewProtocol;
    nonce: number;
  } | null;
}>();

const emit = defineEmits<{
  save: [];
  recommendGroups: [];
  copy: [text: string, label: string];
  clearProviderCooldown: [providerId: string];
  previewRoute: [model: string, protocol: GatewayPreviewProtocol];
  testRoute: [model: string, protocol: GatewayPreviewProtocol, groupId: string | null];
}>();

const previewModel = ref("claude-sonnet-4-5");
const previewProtocol = ref<GatewayPreviewProtocol>("anthropicMessages");
const previewGroupId = ref("");

watch(
  () => props.previewSeed,
  (seed) => {
    if (!seed) return;
    const trimmed = seed.model.trim();
    if (trimmed) {
      previewModel.value = trimmed;
    }
    previewProtocol.value = seed.protocol;
    previewGroupId.value = "";
  },
  { immediate: true },
);

const enabledProviders = computed(() =>
  props.providers.filter((provider) => provider.runtime.enabled),
);

const nodeHealthByProvider = computed(() => {
  const map = new Map<string, GatewayNodeHealth>();
  for (const item of props.nodeHealth ?? []) {
    map.set(item.providerId, item);
  }
  return map;
});

const availableModelSuggestions = computed<string[]>(() => {
  const set = new Set<string>();
  for (const alias of props.draft.modelAliases) {
    const from = alias.from.trim();
    if (from) set.add(from);
  }
  for (const provider of enabledProviders.value) {
    for (const model of provider.capabilities.availableModels ?? []) {
      const trimmed = model.trim();
      if (trimmed) set.add(trimmed);
    }
  }
  return Array.from(set).sort((a, b) => a.localeCompare(b));
});

function addRoutingGroup() {
  const index = props.draft.routingGroups.length + 1;
  const id = `group-${Date.now()}-${index}`;
  props.draft.routingGroups.push({
    id,
    name: index === 1 ? "Claude 主力池" : `路由组 ${index}`,
    enabled: true,
    strategy: "priority",
    modelPatterns: index === 1 ? ["claude-*"] : ["*"],
    members: enabledProviders.value.slice(0, 3).map((provider) => ({
      providerId: provider.identity.id,
      apiKeyLocalId: null,
      modelOverride: null,
      upstreamProtocol: "passthrough",
      weight: 1,
      maxConcurrency: 0,
      maxRpm: 0,
      enabled: true,
    })),
    lightweightModel: null,
    lightweightMaxChars: 400,
    dailyBudgetUsd: null,
  });
}

function groupSpent24h(groupId: string): number {
  return props.groupSpend24h?.[groupId] ?? 0;
}

const routeHealthAudit = computed(() => {
  const byId = new Map(props.providers.map((p) => [p.identity.id, p]));
  let deadMembers = 0;
  let zeroBalanceMembers = 0;
  let cooledFrontMembers = 0;
  for (const group of props.draft.routingGroups) {
    if (!group.enabled) continue;
    let seenHealthyAfterCooled = false;
    let hasCooled = false;
    for (const member of group.members) {
      if (!member.enabled) continue;
      const provider = byId.get(member.providerId);
      if (!provider || !provider.runtime.enabled) {
        deadMembers += 1;
        continue;
      }
      if (provider.quota.known && !provider.quota.unlimited && provider.quota.available <= 0) {
        zeroBalanceMembers += 1;
        continue;
      }
      const live = nodeHealthByProvider.value.get(member.providerId);
      if (live?.cooledRemainingSecs != null || provider.runtime.status === "error") {
        hasCooled = true;
      } else if (hasCooled) {
        seenHealthyAfterCooled = true;
      }
    }
    if (seenHealthyAfterCooled) {
      cooledFrontMembers += 1;
    }
  }
  const totalIssues = deadMembers + zeroBalanceMembers + cooledFrontMembers;
  return { deadMembers, zeroBalanceMembers, cooledFrontMembers, totalIssues };
});

function optimizeAllGroupsByHealth() {
  const byId = new Map(props.providers.map((p) => [p.identity.id, p]));
  let disabledCount = 0;
  for (const group of props.draft.routingGroups) {
    for (const member of group.members) {
      if (!member.enabled) continue;
      const provider = byId.get(member.providerId);
      const isDead = !provider || !provider.runtime.enabled;
      const isZero =
        Boolean(provider) &&
        provider!.quota.known &&
        !provider!.quota.unlimited &&
        provider!.quota.available <= 0;
      if (isDead || isZero) {
        member.enabled = false;
        disabledCount += 1;
      }
    }
    sortGroupMembers(group, "health");
  }
  Message.success(
    disabledCount > 0
      ? `已停用 ${disabledCount} 个失效/零余额成员并按健康度重排全部路由组，请点击「保存配置并热更新」生效`
      : "已按最新测活状态与延迟重排全部路由组，请点击「保存配置并热更新」生效",
  );
}

function removeRoutingGroup(index: number) {
  const removed = props.draft.routingGroups.splice(index, 1)[0];
  const currentDefaultId = props.draft.defaultGroupId;
  if (removed && currentDefaultId === removed.id) {
    props.draft.defaultGroupId = props.draft.routingGroups[0]?.id ?? null;
  }
}

function updateGroupPatterns(group: GatewayRoutingGroup, raw: string) {
  group.modelPatterns = raw
    .split(/[,，\n]/)
    .map((item) => item.trim())
    .filter(Boolean);
}

function addMemberToGroup(group: GatewayRoutingGroup, providerId: string) {
  if (!providerId) return;
  if (group.members.some((item) => item.providerId === providerId)) return;
  group.members.push({
    providerId,
    apiKeyLocalId: null,
    modelOverride: null,
    upstreamProtocol: "passthrough",
    weight: 1,
    maxConcurrency: 0,
    maxRpm: 0,
    enabled: true,
  });
}

function moveMember(group: GatewayRoutingGroup, index: number, delta: number) {
  const next = index + delta;
  if (next < 0 || next >= group.members.length) return;
  const [item] = group.members.splice(index, 1);
  group.members.splice(next, 0, item);
}

function removeMember(group: GatewayRoutingGroup, index: number) {
  group.members.splice(index, 1);
}

function providerLatency(p?: Provider): number {
  if (!p) return Number.POSITIVE_INFINITY;
  const samples = Object.values(p.capabilities.performance?.models ?? {})
    .map((m) => m.avgLatencyMs)
    .filter((v): v is number => typeof v === "number" && v > 0);
  if (samples.length > 0) {
    return samples.reduce((sum, v) => sum + v, 0) / samples.length;
  }
  const latest = p.liveness.records?.[0]?.latencyMs;
  return typeof latest === "number" && latest > 0 ? latest : Number.POSITIVE_INFINITY;
}

function sortGroupMembers(
  group: GatewayRoutingGroup,
  mode: "health" | "balance" | "latency",
) {
  const byId = new Map(props.providers.map((p) => [p.identity.id, p]));
  group.members.sort((a, b) => {
    const pa = byId.get(a.providerId);
    const pb = byId.get(b.providerId);
    if (mode === "health") {
      const healthScore = (providerId: string, p?: Provider): number => {
        let score = 0;
        const live = nodeHealthByProvider.value.get(providerId);
        if (live?.cooledRemainingSecs != null) score -= 5000;
        if (p?.runtime.status === "ok") score += 1000;
        else if (p?.runtime.status === "warning") score += 200;
        else if (p?.runtime.status === "error") score -= 1000;
        if (live?.recentSuccessRate != null) {
          score += Math.round(live.recentSuccessRate * 500);
        }
        const lat = live?.avgTtftMs ?? providerLatency(p);
        if (Number.isFinite(lat) && lat > 0) {
          score -= Math.min(400, Math.round(lat / 10));
        }
        return score;
      };
      return healthScore(b.providerId, pb) - healthScore(a.providerId, pa);
    }
    if (mode === "balance") {
      const score = (p?: Provider): number => {
        if (!p) return -2;
        if (p.quota.unlimited) return Number.POSITIVE_INFINITY;
        return p.quota.known ? p.quota.available : -1;
      };
      return score(pb) - score(pa);
    }
    return providerLatency(pa) - providerLatency(pb);
  });
}

const PRESET_ALIASES: { from: string; to: string }[] = [
  { from: "sonnet", to: "claude-sonnet-4-5" },
  { from: "opus", to: "claude-opus-4-6" },
  { from: "haiku", to: "claude-haiku-4-5" },
  { from: "gpt-fast", to: "gpt-4.1-mini" },
  { from: "gemini-pro", to: "gemini-2.5-pro" },
];

function fillPresetAliases() {
  const existing = new Set(
    props.draft.modelAliases.map((item) => item.from.trim().toLowerCase()),
  );
  for (const preset of PRESET_ALIASES) {
    if (!existing.has(preset.from.toLowerCase())) {
      props.draft.modelAliases.push({ ...preset });
    }
  }
}

function addModelAlias() {
  props.draft.modelAliases.push({ from: "", to: "" });
}

function removeModelAlias(index: number) {
  props.draft.modelAliases.splice(index, 1);
}

function providerKeyOptions(providerId: string): ProviderApiKeyOption[] {
  const found = props.providers.find((item) => item.identity.id === providerId);
  if (!found) return [];
  return (found.auth.apiKeyOptions ?? []).filter((opt) => opt.keyAvailable !== false);
}

const importPresetInputRef = ref<HTMLInputElement | null>(null);

function exportRoutingPreset() {
  const payload = {
    schema: "balancehub-gateway-routing-v1",
    exportedAt: new Date().toISOString(),
    defaultGroupId: props.draft.defaultGroupId ?? null,
    routingGroups: props.draft.routingGroups,
    modelAliases: props.draft.modelAliases,
    failover: props.draft.failover,
  };
  const blob = new Blob([JSON.stringify(payload, null, 2)], {
    type: "application/json;charset=utf-8",
  });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = `balancehub-gateway-routing-${new Date().toISOString().slice(0, 10)}.json`;
  link.click();
  URL.revokeObjectURL(url);
  Message.success("已导出脱敏路由预设（不含本地监听地址与访问密钥）");
}

function triggerImportRoutingPreset() {
  importPresetInputRef.value?.click();
}

async function handleImportRoutingPresetFile(event: Event) {
  const input = event.target as HTMLInputElement | null;
  const file = input?.files?.[0];
  if (!file) return;
  try {
    const raw = await file.text();
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.routingGroups)) {
      Message.error("文件格式无效：缺少 routingGroups 路由组列表");
      return;
    }
    const groups = parsed.routingGroups as GatewayRoutingGroup[];
    const aliases = Array.isArray(parsed.modelAliases)
      ? (parsed.modelAliases as GatewayConfig["modelAliases"])
      : props.draft.modelAliases;
    const failoverPatch =
      parsed.failover && typeof parsed.failover === "object"
        ? (parsed.failover as Partial<GatewayConfig["failover"]>)
        : {};
    props.draft.routingGroups = groups;
    props.draft.modelAliases = aliases;
    props.draft.defaultGroupId =
      typeof parsed.defaultGroupId === "string" || parsed.defaultGroupId === null
        ? parsed.defaultGroupId
        : null;
    props.draft.failover = {
      ...props.draft.failover,
      ...failoverPatch,
    };

    const localIds = new Set(props.providers.map((item) => item.identity.id));
    let missingProviders = 0;
    for (const group of groups) {
      for (const member of group.members ?? []) {
        if (member.providerId && !localIds.has(member.providerId)) {
          missingProviders += 1;
        }
      }
    }
    if (missingProviders > 0) {
      Message.warning(
        `已载入 ${groups.length} 个路由组与 ${aliases.length} 条别名（${missingProviders} 个成员中转站未在当前实例找到，请核对后点击「保存配置并热更新」）`,
      );
    } else {
      Message.success(
        `已载入 ${groups.length} 个路由组与 ${aliases.length} 条别名（保留本地监听与密钥），请点击「保存配置并热更新」生效`,
      );
    }
  } catch (error) {
    Message.error(`解析路由预设失败：${String(error)}`);
  } finally {
    if (input) input.value = "";
  }
}
</script>

<template>
  <div class="gateway-section-stack">
    <div class="gateway-card">
      <h4>基础监听</h4>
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
    </div>

    <div class="gateway-card">
      <div class="gateway-card-head">
        <h4>路由组与候选池</h4>
        <div class="gateway-inline-actions">
          <a-button size="mini" type="outline" :loading="recommending" @click="emit('recommendGroups')">
            <template #icon><Sparkles :size="12" /></template>
            智能推荐路由组
          </a-button>
          <a-button size="mini" type="outline" @click="addRoutingGroup">
            <template #icon><Plus :size="12" /></template>
            新建路由组
          </a-button>
        </div>
      </div>

      <div v-if="routeHealthAudit.totalIssues > 0" class="gateway-audit-banner">
        <div class="gateway-audit-copy">
          <ShieldAlert :size="14" />
          <span>
            健康巡检发现优化项：
            <template v-if="routeHealthAudit.deadMembers > 0">{{ routeHealthAudit.deadMembers }} 个已停用/缺失节点</template>
            <template v-if="routeHealthAudit.deadMembers > 0 && (routeHealthAudit.zeroBalanceMembers > 0 || routeHealthAudit.cooledFrontMembers > 0)"> · </template>
            <template v-if="routeHealthAudit.zeroBalanceMembers > 0">{{ routeHealthAudit.zeroBalanceMembers }} 个零余额节点</template>
            <template v-if="routeHealthAudit.zeroBalanceMembers > 0 && routeHealthAudit.cooledFrontMembers > 0"> · </template>
            <template v-if="routeHealthAudit.cooledFrontMembers > 0">{{ routeHealthAudit.cooledFrontMembers }} 个组存在异常/冷却节点排在健康节点前</template>
          </span>
        </div>
        <a-button size="mini" type="outline" status="warning" @click="optimizeAllGroupsByHealth">
          一键停用异常并按健康度重排
        </a-button>
      </div>

      <p v-if="draft.routingGroups.length === 0" class="gateway-muted-note">
        当前未配置路由组：所有请求将自动按「全部已启用且有可用密钥的中转站」按顺序故障转移。新建路由组可针对
        <code>claude-*</code>、<code>gpt-*</code> 定制专属候选池、跨协议互转、低成本或健康度优先策略。
      </p>

      <div v-for="(group, groupIdx) in draft.routingGroups" :key="group.id" class="gateway-group-box">
        <div class="gateway-group-head">
          <a-input v-model="group.name" size="small" placeholder="路由组名称" style="max-width: 180px" />
          <a-select v-model="group.strategy" size="small" style="max-width: 140px">
            <a-option v-for="opt in GATEWAY_STRATEGY_OPTIONS" :key="opt.value" :value="opt.value">
              {{ opt.label }}
            </a-option>
          </a-select>
          <a-button
            size="mini"
            type="text"
            :title="`复制分组专属入口地址：${endpointBase}/g/${group.id}（单 Base URL 客户端也可在 model 字段使用 group/${group.id}/模型名）`"
            @click="emit('copy', `${endpointBase}/g/${group.id}`, `路由组「${group.name || group.id}」专属地址`)"
          >
            <template #icon><Copy :size="12" /></template>
            专属地址
          </a-button>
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

        <div class="gateway-group-policy-grid">
          <label class="gateway-field">
            <span>轻量意图省钱模型（无工具短文本自动分流，留空关闭）</span>
            <a-auto-complete
              :model-value="group.lightweightModel ?? ''"
              :data="availableModelSuggestions"
              size="small"
              allow-clear
              placeholder="如 claude-haiku-4-5 / gpt-4o-mini"
              @update:model-value="group.lightweightModel = String($event || '').trim() || null"
            />
          </label>
          <label v-if="group.lightweightModel" class="gateway-field gateway-field-narrow">
            <span>触发字数上限</span>
            <a-input-number
              :model-value="group.lightweightMaxChars ?? 400"
              size="small"
              :min="64"
              :max="4000"
              :step="50"
              @update:model-value="group.lightweightMaxChars = Number($event) || 400"
            />
          </label>
          <label class="gateway-field gateway-field-narrow">
            <span>
              单组 24h 预算 (USD)
              <em v-if="groupSpent24h(group.id) > 0" class="gateway-group-spend-hint">
                已用 ${{ groupSpent24h(group.id).toFixed(3) }}
              </em>
            </span>
            <a-input-number
              :model-value="group.dailyBudgetUsd ?? 0"
              size="small"
              :min="0"
              :max="10000"
              :step="1"
              :precision="2"
              placeholder="0 不限"
              @update:model-value="group.dailyBudgetUsd = (Number($event) || 0) > 0 ? Number($event) : null"
            />
          </label>
        </div>

        <div class="gateway-members">
          <div v-if="group.members.length > 1" class="gateway-members-toolbar">
            <span>候选节点顺序（{{ group.members.length }}）</span>
            <div class="gateway-inline-actions">
              <a-button size="mini" type="text" @click="sortGroupMembers(group, 'health')">
                按健康度排序
              </a-button>
              <a-button size="mini" type="text" @click="sortGroupMembers(group, 'balance')">
                按余额降序
              </a-button>
              <a-button size="mini" type="text" @click="sortGroupMembers(group, 'latency')">
                按延迟升序
              </a-button>
            </div>
          </div>
          <div v-for="(member, mIdx) in group.members" :key="`${group.id}-${member.providerId}`" class="gateway-member-row">
            <span class="gateway-member-rank">{{ mIdx + 1 }}</span>
            <strong class="gateway-member-name">{{ providerDisplayName(providers, member.providerId) }}</strong>
            <span
              v-if="providerSummaryBadge(providers, member.providerId)"
              class="gateway-member-balance"
              :class="`is-${providerSummaryBadge(providers, member.providerId)?.tone}`"
            >
              {{ providerSummaryBadge(providers, member.providerId)?.text }}
            </span>
            <button
              v-if="nodeHealthByProvider.get(member.providerId)?.cooledRemainingSecs != null"
              type="button"
              class="gateway-member-cooled"
              :title="`${nodeHealthByProvider.get(member.providerId)?.cooldownReason || '冷却中'}（点击立即解封）`"
              @click="emit('clearProviderCooldown', member.providerId)"
            >
              冷却 {{ nodeHealthByProvider.get(member.providerId)?.cooledRemainingSecs }}s · 解封
            </button>
            <a-select
              v-if="providerKeyOptions(member.providerId).length > 0"
              :model-value="member.apiKeyLocalId ?? ''"
              size="mini"
              style="max-width: 118px"
              title="指定此节点路由使用的具体 API Key（适配同一站点多分组/多令牌）"
              @update:model-value="member.apiKeyLocalId = String($event).trim() || null"
            >
              <a-option value="">默认 Key</a-option>
              <a-option
                v-for="keyOpt in providerKeyOptions(member.providerId)"
                :key="keyOpt.localId"
                :value="keyOpt.localId"
              >
                {{ providerApiKeyDisplayName(keyOpt) }}
              </a-option>
            </a-select>
            <a-select
              :model-value="member.upstreamProtocol ?? 'passthrough'"
              size="mini"
              style="max-width: 124px"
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
              placeholder="覆写模型"
              style="max-width: 108px"
              @update:model-value="member.modelOverride = String($event).trim() || null"
            />
            <label class="gateway-mini-num" title="轮询策略下的流量权重（1-100）">
              <span>权</span>
              <a-input-number
                :model-value="member.weight ?? 1"
                size="mini"
                :min="1"
                :max="100"
                hide-button
                style="width: 42px"
                @update:model-value="member.weight = Number($event) || 1"
              />
            </label>
            <label class="gateway-mini-num" title="单节点最大并发请求数（0 表示不限）">
              <span>并发</span>
              <a-input-number
                :model-value="member.maxConcurrency ?? 0"
                size="mini"
                :min="0"
                :max="256"
                hide-button
                style="width: 42px"
                @update:model-value="member.maxConcurrency = Math.max(0, Number($event) || 0)"
              />
            </label>
            <label class="gateway-mini-num" title="单节点 60 秒滑动窗口 RPM 上限（0 表示不限），超限自动切下一站">
              <span>RPM</span>
              <a-input-number
                :model-value="member.maxRpm ?? 0"
                size="mini"
                :min="0"
                :max="10000"
                hide-button
                style="width: 48px"
                @update:model-value="member.maxRpm = Math.max(0, Number($event) || 0)"
              />
            </label>
            <div class="gateway-member-ops">
              <button type="button" :disabled="mIdx === 0" title="上移" @click="moveMember(group, mIdx, -1)">
                <ArrowUp :size="12" />
              </button>
              <button type="button" :disabled="mIdx === group.members.length - 1" title="下移" @click="moveMember(group, mIdx, 1)">
                <ArrowDown :size="12" />
              </button>
              <button type="button" class="is-danger" title="移除" @click="removeMember(group, mIdx)">
                <Trash2 :size="12" />
              </button>
            </div>
          </div>
          <a-select
            placeholder="添加中转站到候选池…"
            size="small"
            :model-value="''"
            @change="addMemberToGroup(group, String($event))"
          >
            <a-option
              v-for="provider in enabledProviders"
              :key="provider.identity.id"
              :value="provider.identity.id"
              :disabled="group.members.some((m) => m.providerId === provider.identity.id)"
            >
              {{ providerOptionLabel(provider) }}
            </a-option>
          </a-select>
        </div>
      </div>
    </div>

    <div class="gateway-card">
      <div class="gateway-card-head">
        <h4>模型别名映射</h4>
        <div class="gateway-inline-actions">
          <a-button size="mini" type="text" @click="fillPresetAliases">
            填充常用别名
          </a-button>
          <a-button size="mini" type="outline" @click="addModelAlias">
            <template #icon><Plus :size="12" /></template>
            添加别名
          </a-button>
        </div>
      </div>
      <p v-if="draft.modelAliases.length === 0" class="gateway-muted-note">
        可将简写或统一别名（如 <code>claude-sonnet</code>、<code>fast</code>）自动改写为实际目标模型后再进入路由匹配。
      </p>
      <div v-else class="gateway-alias-list">
        <div v-for="(alias, idx) in draft.modelAliases" :key="idx" class="gateway-alias-row">
          <a-input v-model="alias.from" size="small" placeholder="客户端请求名（如 claude-sonnet）" />
          <span class="gateway-alias-arrow">→</span>
          <a-input v-model="alias.to" size="small" placeholder="实际路由模型（如 claude-sonnet-4-5）" />
          <button type="button" class="gateway-icon-btn is-danger" title="删除" @click="removeModelAlias(idx)">
            <Trash2 :size="12" />
          </button>
        </div>
      </div>
    </div>

    <div class="gateway-card">
      <div class="gateway-card-head">
        <h4>路由链路预演与端到端实测</h4>
        <div class="gateway-inline-actions">
          <a-button
            size="mini"
            type="outline"
            :loading="previewLoading"
            @click="emit('previewRoute', previewModel, previewProtocol)"
          >
            <template #icon><Compass :size="12" /></template>
            模拟命中链路
          </a-button>
          <a-button
            size="mini"
            type="primary"
            :loading="testLoading"
            :disabled="!gatewayRunning"
            :title="gatewayRunning ? '向运行中的本地网关发送一发最小请求（max_tokens=16）验证真实连通性' : '请先启动本地网关后再实测'"
            @click="emit('testRoute', previewModel, previewProtocol, previewGroupId || null)"
          >
            <template #icon><Play :size="12" /></template>
            发一发实测
          </a-button>
        </div>
      </div>
      <div class="gateway-preview-controls">
        <a-auto-complete
          v-model="previewModel"
          :data="availableModelSuggestions"
          size="small"
          allow-clear
          placeholder="输入或选择待测模型名，如 claude-sonnet-4-5"
          @keydown.enter="emit('previewRoute', previewModel, previewProtocol)"
        />
        <a-select v-model="previewProtocol" size="small" style="max-width: 175px">
          <a-option value="anthropicMessages">Anthropic 入口</a-option>
          <a-option value="openaiChat">OpenAI Chat 入口</a-option>
          <a-option value="openaiResponses">OpenAI Responses</a-option>
          <a-option value="geminiGenerate">Gemini 原生入口</a-option>
        </a-select>
        <a-select
          v-if="draft.routingGroups.length > 0"
          v-model="previewGroupId"
          size="small"
          style="max-width: 150px"
        >
          <a-option value="">按模型自动匹配</a-option>
          <a-option v-for="g in draft.routingGroups" :key="g.id" :value="g.id">
            锁定组：{{ g.name || g.id }}
          </a-option>
        </a-select>
      </div>
      <div
        v-if="routeTestResult"
        class="gateway-test-result"
        :class="routeTestResult.ok ? 'is-ok' : 'is-err'"
      >
        <div class="gateway-test-result-head">
          <CheckCircle2 v-if="routeTestResult.ok" :size="14" />
          <ShieldAlert v-else :size="14" />
          <strong>
            {{ routeTestResult.ok ? "实测通过" : "实测失败" }}
            <template v-if="routeTestResult.statusCode"> · HTTP {{ routeTestResult.statusCode }}</template>
          </strong>
          <span class="gateway-test-meta">{{ routeTestResult.latencyMs }}ms</span>
          <span v-if="routeTestResult.providerName" class="gateway-tag is-ok">
            命中 {{ routeTestResult.providerName }}
          </span>
          <span v-if="routeTestResult.groupName" class="gateway-tag is-meta">
            {{ routeTestResult.groupName }}
          </span>
          <span v-if="routeTestResult.translated" class="gateway-tag is-translate">跨协议互转</span>
          <span v-if="routeTestResult.fallbackChat" class="gateway-tag is-translate">自动回退 Chat</span>
          <span v-if="routeTestResult.failovers > 0" class="gateway-tag is-warn">
            故障转移 {{ routeTestResult.failovers }} 次
          </span>
        </div>
        <p v-if="routeTestResult.replyPreview" class="gateway-test-preview">
          模型回复：<code>{{ routeTestResult.replyPreview }}</code>
        </p>
        <p v-else-if="routeTestResult.error" class="gateway-test-error">
          {{ routeTestResult.error }}
        </p>
      </div>
      <div v-if="routePreview" class="gateway-preview-result">
        <div class="gateway-preview-summary">
          <span>
            命中组：<strong>{{ routePreview.groupName || "全局默认池" }}</strong>
          </span>
          <span v-if="routePreview.resolvedModel !== routePreview.requestedModel">
            别名解析：<code>{{ routePreview.requestedModel }}</code> → <code>{{ routePreview.resolvedModel }}</code>
          </span>
          <span>候选数：<strong>{{ routePreview.candidates.length }}</strong></span>
        </div>
        <div v-if="routePreview.candidates.length === 0" class="gateway-muted-note">
          当前没有可用的健康候选节点（请检查启用状态、API Key 或冷却状态）。
        </div>
        <div v-else class="gateway-preview-list">
          <div v-for="(cand, idx) in routePreview.candidates" :key="`${cand.providerId}-${idx}`" class="gateway-preview-row">
            <span class="gateway-member-rank">{{ idx + 1 }}</span>
            <strong>{{ cand.providerName }}</strong>
            <code class="gateway-preview-model">{{ cand.targetModel }}</code>
            <span v-if="(cand.weight ?? 1) > 1" class="gateway-tag is-meta">权重 {{ cand.weight }}</span>
            <span v-if="(cand.maxConcurrency ?? 0) > 0" class="gateway-tag is-meta">
              并发 {{ cand.activeInFlight ?? 0 }}/{{ cand.maxConcurrency }}
            </span>
            <span v-if="(cand.maxRpm ?? 0) > 0" class="gateway-tag is-meta">
              RPM {{ cand.currentRpm ?? 0 }}/{{ cand.maxRpm }}
            </span>
            <span v-if="cand.willTranslate" class="gateway-tag is-translate">跨协议互转</span>
            <span v-if="cand.cooledRemainingSecs != null" class="gateway-tag is-warn">
              冷却 {{ cand.cooledRemainingSecs }}s
            </span>
            <span v-else-if="cand.unlimited" class="gateway-tag is-ok">无限额</span>
            <span v-else-if="cand.availableBalance != null" class="gateway-tag is-ok">
              ${{ cand.availableBalance.toFixed(2) }}
            </span>
          </div>
        </div>
      </div>
    </div>

    <div class="gateway-card">
      <h4>故障转移、熔断与粘性会话策略</h4>
      <div class="gateway-form-grid">
        <label class="gateway-field">
          <span>单次最大尝试节点数</span>
          <a-input-number v-model="draft.failover.maxAttempts" size="small" :min="1" :max="8" />
        </label>
        <label class="gateway-field">
          <span>粘性会话保持时长（秒，0 为关闭）</span>
          <a-input-number v-model="draft.failover.stickySessionTtlSecs" size="small" :min="0" :max="3600" />
        </label>
        <label class="gateway-field">
          <span>429 限流冷却（秒，优先遵循 Retry-After）</span>
          <a-input-number v-model="draft.failover.cooldown429Secs" size="small" :min="5" :max="3600" />
        </label>
        <label class="gateway-field">
          <span>5xx / 超时冷却（秒）</span>
          <a-input-number v-model="draft.failover.cooldown5xxSecs" size="small" :min="5" :max="3600" />
        </label>
        <label class="gateway-field">
          <span>读超时（秒）</span>
          <a-input-number v-model="draft.failover.readTimeoutSecs" size="small" :min="10" :max="900" />
        </label>
        <label class="gateway-field">
          <span>24 小时消费预算上限（USD，0 为不限）</span>
          <a-input-number
            :model-value="draft.failover.dailyBudgetUsd ?? 0"
            size="small"
            :min="0"
            :max="10000"
            :step="1"
            :precision="2"
            @update:model-value="draft.failover.dailyBudgetUsd = (Number($event) || 0) > 0 ? Number($event) : null"
          />
        </label>
        <label class="gateway-field">
          <span>预算超限动作</span>
          <a-select
            :model-value="draft.failover.budgetAction ?? 'warnOnly'"
            size="small"
            @update:model-value="draft.failover.budgetAction = $event as GatewayBudgetAction"
          >
            <a-option value="warnOnly">仅告警提醒（放行请求）</a-option>
            <a-option value="block">熔断拦截（返回 HTTP 429）</a-option>
          </a-select>
        </label>
      </div>
      <label class="gateway-switch-row">
        <a-switch v-model="draft.failover.skipZeroBalance" size="small" />
        <span>自动跳过已确认余额为 0 的中转站</span>
      </label>
      <label class="gateway-switch-row">
        <a-switch v-model="draft.failover.notifyOnFailover" size="small" />
        <span>节点限流冷却或全链路失败时通过全局通知渠道发送节流告警</span>
      </label>
      <label class="gateway-switch-row">
        <a-switch v-model="draft.failover.streamForNonStream" size="small" />
        <span>非流式 Chat / Anthropic Messages 请求自动走上游流式拉取再聚合回 JSON（防长推理触发 524/读超时）</span>
      </label>
      <label class="gateway-switch-row">
        <a-switch v-model="draft.failover.promptMasking" size="small" />
        <span>开启本地 Prompt 隐私脱敏代理（默认关闭：出站前自动将 API Key、PEM 私钥与邮箱替换为占位符，响应含流式自动还原）</span>
      </label>
      <p class="gateway-muted-note">
        粘性会话可让 Claude Code / Codex 同一对话的多轮请求优先留在同一健康节点，大幅提升 Prompt Cache 命中率；节点一旦限流或故障将自动解除粘性并无缝切换。
      </p>
    </div>

    <div class="gateway-save-bar">
      <div class="gateway-save-bar-tools">
        <input
          ref="importPresetInputRef"
          type="file"
          accept=".json,application/json"
          class="gateway-hidden-file-input"
          @change="handleImportRoutingPresetFile"
        />
        <a-button
          size="small"
          type="outline"
          title="仅导出路由组、模型别名与容灾策略 JSON，不包含监听端口与本地密钥"
          @click="exportRoutingPreset"
        >
          <template #icon><Download :size="13" /></template>
          导出脱敏预设
        </a-button>
        <a-button
          size="small"
          type="outline"
          title="从脱敏预设 JSON 载入路由组与策略，自动保留本机监听配置与访问密钥"
          @click="triggerImportRoutingPreset"
        >
          <template #icon><Upload :size="13" /></template>
          导入路由预设
        </a-button>
      </div>
      <a-button type="primary" :loading="saving" @click="emit('save')">保存配置并热更新</a-button>
    </div>
  </div>
</template>

<style scoped>
.gateway-section-stack {
  display: flex;
  flex-direction: column;
  gap: 14px;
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

.gateway-card h4 {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--text-primary);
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

.gateway-members-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 11px;
  color: var(--text-tertiary);
}

.gateway-mini-num {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  font-size: 10.5px;
  color: var(--text-tertiary);
  white-space: nowrap;
}

.gateway-tag.is-meta {
  background: var(--bg-subtle);
  color: var(--text-secondary);
}

.gateway-test-result {
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 12px;
}

.gateway-test-result.is-ok {
  border-color: rgba(16, 185, 129, 0.38);
  background: rgba(16, 185, 129, 0.06);
}

.gateway-test-result.is-err {
  border-color: rgba(239, 68, 68, 0.38);
  background: rgba(239, 68, 68, 0.06);
}

.gateway-test-result-head {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
}

.gateway-test-result.is-ok .gateway-test-result-head svg {
  color: #10b981;
}

.gateway-test-result.is-err .gateway-test-result-head svg {
  color: #ef4444;
}

.gateway-test-meta {
  font-size: 11px;
  color: var(--text-tertiary);
  font-variant-numeric: tabular-nums;
}

.gateway-test-preview,
.gateway-test-error {
  margin: 0;
  font-size: 11.5px;
  line-height: 1.5;
  word-break: break-word;
}

.gateway-test-preview {
  color: var(--text-secondary);
}

.gateway-test-error {
  color: #ef4444;
}

.gateway-form-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 10px;
}

.gateway-field {
  display: flex;
  flex-direction: column;
  gap: 5px;
  font-size: 12px;
  color: var(--text-secondary);
}

.gateway-switch-row {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 12.5px;
  color: var(--text-primary);
}

.gateway-muted-note {
  margin: 0;
  font-size: 12px;
  line-height: 1.55;
  color: var(--text-tertiary);
}

.gateway-group-box {
  padding: 12px;
  border-radius: 10px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  display: flex;
  flex-direction: column;
  gap: 10px;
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
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  padding: 6px 8px;
  border-radius: 8px;
  background: var(--bg-surface);
  border: 1px solid var(--border-subtle);
}

.gateway-member-rank {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  border-radius: 6px;
  background: var(--bg-subtle);
  font-size: 11px;
  font-weight: 700;
  color: var(--text-secondary);
  flex-shrink: 0;
}

.gateway-member-name {
  flex: 1;
  min-width: 0;
  font-size: 12.5px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-member-balance {
  padding: 1px 6px;
  border-radius: 999px;
  font-size: 10.5px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.gateway-member-cooled {
  padding: 1px 7px;
  border-radius: 999px;
  border: 1px solid rgba(245, 158, 11, 0.35);
  background: rgba(245, 158, 11, 0.14);
  color: #d97706;
  font-size: 10.5px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
  cursor: pointer;
  flex-shrink: 0;
}

.gateway-member-cooled:hover {
  background: rgba(245, 158, 11, 0.24);
}

.gateway-member-balance.is-ok {
  background: rgba(16, 185, 129, 0.12);
  color: #10b981;
}

.gateway-member-balance.is-warning {
  background: rgba(245, 158, 11, 0.14);
  color: #d97706;
}

.gateway-member-balance.is-error {
  background: rgba(239, 68, 68, 0.12);
  color: #ef4444;
}

.gateway-member-balance.is-muted,
.gateway-member-balance.is-syncing {
  background: var(--bg-subtle);
  color: var(--text-tertiary);
}

.gateway-member-ops {
  display: inline-flex;
  gap: 4px;
}

.gateway-member-ops button {
  width: 22px;
  height: 22px;
  border-radius: 5px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}

.gateway-member-ops button:disabled {
  opacity: 0.35;
  cursor: not-allowed;
}

.gateway-member-ops button.is-danger:hover {
  color: #ef4444;
  border-color: rgba(239, 68, 68, 0.4);
}

.gateway-alias-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.gateway-alias-row {
  display: flex;
  align-items: center;
  gap: 8px;
}

.gateway-alias-arrow {
  color: var(--text-tertiary);
  font-size: 13px;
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

.gateway-icon-btn.is-danger:hover {
  color: #ef4444;
  border-color: rgba(239, 68, 68, 0.4);
}

.gateway-preview-controls {
  display: flex;
  align-items: center;
  gap: 8px;
}

.gateway-preview-result {
  padding: 10px;
  border-radius: 10px;
  background: var(--bg-subtle);
  border: 1px solid var(--border-subtle);
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.gateway-preview-summary {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  font-size: 12px;
  color: var(--text-secondary);
}

.gateway-preview-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.gateway-preview-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 8px;
  border-radius: 8px;
  background: var(--bg-surface);
  border: 1px solid var(--border-subtle);
  font-size: 12px;
}

.gateway-preview-model {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 6px;
  background: var(--bg-subtle);
  color: var(--text-secondary);
}

.gateway-tag {
  padding: 1px 6px;
  border-radius: 999px;
  font-size: 10.5px;
  font-weight: 600;
}

.gateway-tag.is-translate {
  background: rgba(139, 92, 246, 0.14);
  color: #8b5cf6;
}

.gateway-tag.is-warn {
  background: rgba(245, 158, 11, 0.15);
  color: #d97706;
}

.gateway-tag.is-ok {
  background: rgba(16, 185, 129, 0.12);
  color: #10b981;
}

.gateway-audit-banner {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
  padding: 8px 10px;
  border-radius: 8px;
  border: 1px solid rgba(245, 158, 11, 0.38);
  background: rgba(245, 158, 11, 0.08);
  font-size: 11.5px;
  color: var(--text-primary);
}

.gateway-audit-copy {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  color: #d97706;
}

.gateway-group-policy-grid {
  display: flex;
  align-items: flex-end;
  gap: 8px;
  flex-wrap: wrap;
}

.gateway-group-policy-grid > .gateway-field {
  flex: 1 1 200px;
}

.gateway-group-policy-grid > .gateway-field-narrow {
  flex: 0 1 140px;
}

.gateway-group-spend-hint {
  font-style: normal;
  margin-left: 4px;
  color: var(--text-tertiary);
  font-variant-numeric: tabular-nums;
}

.gateway-save-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}

.gateway-save-bar-tools {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.gateway-hidden-file-input {
  display: none;
}

@media (max-width: 640px) {
  .gateway-form-grid {
    grid-template-columns: 1fr;
  }

  .gateway-alias-row,
  .gateway-preview-controls {
    flex-wrap: wrap;
  }
}
</style>
