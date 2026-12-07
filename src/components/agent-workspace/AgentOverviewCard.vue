<script setup lang="ts">
import { computed, shallowRef } from "vue";
import { IconDown } from "@arco-design/web-vue/es/icon";
import AgentCliIcon from "../AgentCliIcon.vue";
import AgentWorkspaceIcon from "./AgentWorkspaceIcon.vue";
import AgentCardConfigurationSummary from "./AgentCardConfigurationSummary.vue";
import AgentCardActions from "./AgentCardActions.vue";
import AgentVersionStatus from "./AgentVersionStatus.vue";
import WorkspaceCard from "../workspace-card/WorkspaceCard.vue";
import WorkspaceCardHeader from "../workspace-card/WorkspaceCardHeader.vue";
import { agentDocumentationUrls } from "../../api/agent-documentation";
import { agentCliVisuals } from "../../agent-cli/visuals";
import { agentCliVersionLabel } from "../../utils/cli-environment";
import { agentConfigurationOpenAction } from "../../utils/agent-configuration-display";
import { elapsedLabel } from "../../utils/relative-time";
import { iconThemeColor } from "../../utils/icon-theme-color";
import type { AgentCliDescriptor, AgentInstallation } from "../../stores/provider-types";
import type { AgentSettingValueSummary } from "../../stores/agent-settings-types";
import type { AgentLifecycleTarget } from "../../stores/agent-lifecycle-types";
import type { AgentSessionCount } from "../../stores/agent-session-types";
import type { AgentConfigurationSnapshot } from "../../stores/agent-configuration-types";
import type { AgentPresenceTier } from "../../utils/agent-presence";
import "../../styles/modules/agent-card.css";

interface AgentBindingSummary {
  providerLabel: string;
  keyLabel: string;
  model: string;
  health: string;
  baseUrl: string;
}

const props = withDefaults(defineProps<{
  agent: AgentCliDescriptor;
  installations: AgentInstallation[];
  lifecycleTargets: AgentLifecycleTarget[];
  versionChecking?: boolean;
  versionCheckError?: string;
  counts: Record<"skill" | "mcp" | "extension", number | null>;
  inventoryReady: boolean;
  hookCount: number | null;
  historyCount?: AgentSessionCount | null;
  historyLoading?: boolean;
  historyError?: string;
  runningCount: number;
  lastActivityAt?: number | null;
  canLaunch: boolean;
  loading: boolean;
  refreshing?: boolean;
  selectedPath: string | null;
  selectedVersion: string | null;
  configurationSnapshot?: AgentConfigurationSnapshot | null;
  configurationLoading?: boolean;
  configurationError?: string;
  configurationStale?: boolean;
  modelSummary?: AgentSettingValueSummary | null;
  /// 当前 CLI 实际写入的中转站、Key 与模型；未配置时为空。
  binding?: AgentBindingSummary | null;
  /// 列表布局：保持同一套卡片 DOM，由样式把正文折成一行。
  list?: boolean;
  presenceTier?: AgentPresenceTier;
}>(), { configurationSnapshot: null, configurationLoading: false, configurationError: "", configurationStale: true, modelSummary: null, binding: null, lastActivityAt: null, list: false, presenceTier: undefined });
const emit = defineEmits<{
  assets: [category: "skill" | "mcp" | "extension"];
  hooks: [];
  installation: [];
  history: [];
  runtime: [];
  launch: [];
  openFile: [sourceId: string];
  refresh: [];
  documentation: [];
  installationGuide: [];
}>();
const iconTheme = shallowRef<{ source: string; color: string | null } | null>(null);
const cardAccent = computed(() => {
  const visual = agentCliVisuals[props.agent.kind];
  return (iconTheme.value?.source === visual.source ? iconTheme.value.color : null) ?? visual.orbitColor;
});
function readIconTheme(event: Event) {
  const icon = event.target;
  if (!(icon instanceof HTMLImageElement)) return;
  const source = agentCliVisuals[props.agent.kind].source;
  if ((icon.currentSrc || icon.src) !== new URL(source, document.baseURI).href) return;
  iconTheme.value = { source, color: iconThemeColor(icon) };
}
const visualConfigurationSource = computed(() => (props.configurationSnapshot?.sources ?? [])
  .filter((source) => source.visualSettings && source.access.kind === "ready"
    && ["edit", "create"].includes(agentConfigurationOpenAction(source) ?? ""))
  .sort((left, right) => Number(right.scope === "user") - Number(left.scope === "user")
    || Number(agentConfigurationOpenAction(right) === "edit") - Number(agentConfigurationOpenAction(left) === "edit"))[0] ?? null);
function openVisualConfiguration() {
  const source = visualConfigurationSource.value;
  if (source) emit("openFile", source.sourceId);
}
const modelLabel = computed(() => {
  const summary = props.modelSummary;
  if (!summary) return "";
  // Only a concrete model ID needs the "模型" noun. Default/unset/error
  // labels are already full sentences ("Claude 账号默认模型", "配置读取失败"),
  // so prefixing them would repeat the subject.
  return summary.state === "configured"
    ? `模型 ${summary.label}`
    : summary.label;
});
/// The chip is only actionable when a visual source can hold a model override;
/// managed or read-only installs still get the resolved label and its reason.
const modelTitle = computed(() => {
  const summary = props.modelSummary;
  if (!summary) return "";
  return [
    summary.detail,
    summary.source ? `来源：${summary.source}` : "",
    visualConfigurationSource.value
      ? "点击查看或切换默认模型"
      : "此安装的配置不能在可视化编辑器中修改",
  ].filter(Boolean).join("\n");
});
const bindingTitle = computed(() => {
  const binding = props.binding;
  if (!binding) return "";
  return [
    `中转站：${binding.providerLabel}`,
    binding.keyLabel ? `API Key：${binding.keyLabel}` : "",
    binding.model ? `模型：${binding.model}` : "模型：未绑定，沿用 Agent 默认",
    binding.health ? `测活：${binding.health}` : "",
    `地址：${binding.baseUrl}`,
  ].filter(Boolean).join("\n");
});
const installed = computed(() => props.installations.filter((installation) => installation.availability === "available"));
const currentTarget = computed(() => props.lifecycleTargets.find((target) => target.isCurrent));
const versionSummary = computed(() => {
  const currentVersion = currentTarget.value?.installation.installedVersion;
  if (currentVersion) return agentCliVersionLabel(currentVersion);
  if (props.selectedVersion) return agentCliVersionLabel(props.selectedVersion);
  if (!props.selectedPath && !props.canLaunch && installed.value.length) {
    return [...new Set(installed.value.map((installation) => installation.installedVersion
      ? agentCliVersionLabel(installation.installedVersion) : "版本未读取"))].join(" / ");
  }
  return props.selectedPath || props.canLaunch ? "版本未读取" : "";
});
const isUninstalled = computed(() =>
  props.presenceTier === "notInstalled" && !props.loading,
);
const showInstallationGuide = computed(() => props.inventoryReady && !props.installations.length
  && !props.selectedPath && !props.selectedVersion && !props.canLaunch && !props.loading);
const installationStatus = computed(() => {
  if (versionSummary.value) return null;
  if (props.installations.length) return { label: "安装不可用", action: true, warning: true };
  if (props.loading) return { label: "检测中", action: false, warning: false };
  return { label: props.inventoryReady ? "未安装" : "状态未读取", action: true, warning: false };
});
const assetInventorySupported = computed(() => props.agent.capabilities.assetInventory);
const hookInventorySupported = computed(() => props.agent.capabilities.hookInventory);
const runtimeObservationSupported = computed(() => props.agent.capabilities.runtimeObservation);
/// Integration-tier Agents expose native configuration and, where verified,
/// a launch plan. They do not publish an asset catalog or live-session
/// observation, so the card labels that boundary instead of rendering zeros.
const configurationOnly = computed(() => !assetInventorySupported.value);
/// The badge must not promise a launch entry that this Agent's capabilities
/// hide; Qoder, MothX, PenguinHarness, MiniMax Code and Raycast are
/// configuration-only.
const configurationTitle = computed(() => props.agent.capabilities.temporaryLaunch
  ? "已接入原生配置和 CLI 启动能力；Skill、MCP、插件清单与活跃会话观测暂未接入"
  : "已接入原生配置；Skill、MCP、插件清单、CLI 启动与活跃会话观测暂未接入");
const hookSummary = computed(() => !hookInventorySupported.value
  ? "该 Agent 未接入 Hook 清单"
  : props.hookCount === null ? props.loading ? "正在读取" : "数量未确认" : `已配置 ${props.hookCount} 条规则`);
const historySupported = computed(() => props.agent.capabilities.sessionHistory);
const historyUnavailable = computed(() => {
  if (!props.inventoryReady) return "安装状态尚未读取";
  // An Agent that is not installed has no native history to fail to read.
  if (!versionSummary.value && !props.installations.length && !props.selectedPath && !props.canLaunch) {
    return "Agent 未安装，暂无历史会话";
  }
  if (!historySupported.value) return "该 Agent 暂不支持会话统计";
  return "";
});
const historyErrorVisible = computed(() => !historyUnavailable.value && Boolean(props.historyError));
const historyValue = computed(() => {
  if (historyUnavailable.value) return "—";
  const count = props.historyCount;
  if (props.historyError) return "读取失败";
  return count?.total != null ? count.total : props.historyLoading ? "统计中" : "—";
});
const historySummary = computed(() => {
  if (historyUnavailable.value) return historyUnavailable.value;
  const count = props.historyCount;
  const summary = props.historyError ? `会话数量读取失败：${props.historyError}`
    : count?.total != null ? `共 ${count.total} 条历史会话` : "数量尚未读取";
  return `全部目录，${summary}${props.historyLoading ? "，正在统计" : ""}`;
});
/// `unsupported` means the installation has no release channel BalanceHub can
/// check (for example a Git checkout). The installed version is still in the
/// subtitle, so the card does not present the missing channel as a failed check.
const showVersionStatus = computed(() => Boolean(versionSummary.value)
  && currentTarget.value?.version.state !== "unsupported");
/// Sessions that already ended still answer "when did I last use this CLI",
/// so the card reports the newest observed activity it has evidence for.
/// 只有一天以内的活动值得写在卡片上：「最近活动 3 天前」既不能促成任何操作，
/// 又要读者自己换算；和卡片上的同步时间同一条规则。
const ACTIVITY_WINDOW_MS = 24 * 60 * 60 * 1000;
const activityLabel = computed(() =>
  props.lastActivityAt != null &&
  Date.now() - props.lastActivityAt <= ACTIVITY_WINDOW_MS
    ? elapsedLabel(props.lastActivityAt)
    : "",
);
const activityTitle = computed(() =>
  activityLabel.value
    ? `BalanceHub 最近观测到的 ${props.agent.label} 会话活动：${activityLabel.value}`
    : "",
);
const runningSummary = computed(() =>
  !runtimeObservationSupported.value
    ? "该 Agent 未接入活跃会话观测"
    : `共 ${props.runningCount} 个${activityLabel.value ? `，最近活动 ${activityLabel.value}` : ""}`,
);
const runtimeSummary = computed(() =>
  !runtimeObservationSupported.value
    ? "BalanceHub 尚未接入该 Agent 的活跃会话观测来源"
    : `已观测并确认的活跃会话，${runningSummary.value}；未确认状态不计入`,
);
const assetLinks = [
  { value: "skill", label: "Skill" },
  { value: "mcp", label: "MCP" },
  { value: "extension", label: "插件" },
] as const;
function assetSummary(count: number | null) {
  if (!assetInventorySupported.value) return "配置接入 · 暂无原生资源清单";
  return count === null ? props.loading ? "正在读取" : "数量未确认" : `共 ${count} 项`;
}
type Statistic = {
  key: typeof assetLinks[number]["value"] | "hook" | "history" | "activeSessions";
  label: string;
  displayLabel?: string;
  value: number | string;
  summary: string;
  title?: string;
  loading?: boolean;
  disabled?: boolean;
};
const statistics = computed<Statistic[]>(() => [
  ...assetLinks.map((link) => ({
    key: link.value,
    label: link.label,
    value: assetInventorySupported.value ? props.counts[link.value] ?? "—" : "—",
    summary: assetSummary(props.counts[link.value]),
    loading: assetInventorySupported.value && props.counts[link.value] === null && props.loading,
    disabled: !assetInventorySupported.value,
  })),
  {
    key: "hook", label: "Hook", value: hookInventorySupported.value ? props.hookCount ?? "—" : "—",
    summary: hookSummary.value,
    loading: hookInventorySupported.value && props.hookCount === null && props.loading,
    disabled: !hookInventorySupported.value,
  },
  {
    key: "history", label: "历史会话", displayLabel: "历史", value: historyValue.value,
    summary: historySummary.value, loading: props.historyLoading,
    disabled: Boolean(historyUnavailable.value),
  },
  {
    key: "activeSessions", label: "活跃会话", displayLabel: "活跃",
    value: runtimeObservationSupported.value ? props.runningCount : "—",
    summary: runningSummary.value, title: runtimeSummary.value,
    disabled: !runtimeObservationSupported.value,
  },
]);
function openStatistic(key: Statistic["key"]) {
  switch (key) {
    case "hook": emit("hooks"); break;
    case "history": emit("history"); break;
    case "activeSessions": emit("runtime"); break;
    default: emit("assets", key);
  }
}
</script>

<template>
  <WorkspaceCard class="agent-overview-card" :class="{ 'workspace-card-list': list, 'is-uninstalled': isUninstalled }" :fixed-height="false" :data-agent-kind="agent.kind" :aria-label="agent.label" :style="{ '--workspace-card-state': cardAccent }">
    <template #header>
      <WorkspaceCardHeader :title="agent.label" heading-tag="h2">
        <template #title><a class="agent-overview-name" :href="agentDocumentationUrls[agent.kind]" title="打开官方文档" :aria-label="`打开 ${agent.label} 官方文档`" @click.prevent="emit('documentation')">{{ agent.label }}</a></template>
        <template #icon>
          <AgentCliIcon :kind="agent.kind" :label="agent.label" :decorative="false" @load="readIconTheme" />
        </template>
        <template #subtitle>
          <button v-if="versionSummary" type="button" class="agent-overview-version" title="版本与路径：查看本机安装、检查更新" :aria-label="`${agent.label} 版本与路径，${versionSummary}`" @click="emit('installation')"><span>{{ versionSummary }}</span><IconDown :size="10" aria-hidden="true" /></button>
          <button v-if="modelSummary && visualConfigurationSource" type="button" class="agent-overview-model" :class="{ 'is-error': modelSummary.state === 'readError' }" :title="modelTitle" :aria-label="`${agent.label} 默认模型：${modelSummary.label}。查看或切换`" @click="openVisualConfiguration"><span>{{ modelLabel }}</span></button>
          <span v-else-if="modelSummary" class="agent-overview-model" :class="{ 'is-error': modelSummary.state === 'readError' }" :title="modelTitle">{{ modelLabel }}</span>
          <span v-if="binding" class="agent-overview-binding" :title="bindingTitle">{{ binding.providerLabel }}<template v-if="binding.keyLabel"> · {{ binding.keyLabel }}</template></span>
          <button v-if="installationStatus?.action" type="button" class="agent-overview-status" :class="{ 'is-warning': installationStatus.warning }" :aria-label="`${agent.label} 安装状态，${installationStatus.label}`" :title="showInstallationGuide ? '打开官方安装说明' : '查看版本与路径'" @click="showInstallationGuide ? emit('installationGuide') : emit('installation')">{{ installationStatus.label }}</button>
          <span v-else-if="installationStatus" class="agent-overview-status" role="status">{{ installationStatus.label }}</span>
          <span v-if="configurationOnly" class="agent-overview-status" :title="configurationTitle">配置接入</span>
          <span v-if="activityLabel" class="agent-overview-activity" role="status" :title="activityTitle">最近活动 {{ activityLabel }}</span>
        </template>
        <template v-if="showVersionStatus" #meta>
          <button type="button" class="agent-overview-status" :aria-label="`查看 ${agent.label} 当前使用安装的版本状态`" @click="emit('installation')"><AgentVersionStatus :version="currentTarget?.version ?? null" :checking="versionChecking" :error="versionCheckError" compact /></button>
        </template>
      </WorkspaceCardHeader>
    </template>
    <nav class="agent-card-statistics" :aria-label="`${agent.label} 资源与会话`">
      <button v-for="statistic in statistics" :key="statistic.key" type="button" class="agent-card-statistic"
        :class="{ 'is-running': statistic.key === 'activeSessions' && runningCount > 0, 'is-error': statistic.key === 'history' && historyErrorVisible }"
        :disabled="statistic.disabled || undefined"
        :title="statistic.title ?? `${statistic.label} · ${statistic.summary}`"
        :aria-label="`查看 ${agent.label} 的 ${statistic.label}，${statistic.summary}`"
        :aria-busy="statistic.loading || undefined" @click="openStatistic(statistic.key)">
        <span class="agent-card-statistic-label"><AgentWorkspaceIcon :page="statistic.key" :size="12" /><span>{{ statistic.displayLabel ?? statistic.label }}</span></span>
        <strong :class="{ 'is-unknown': typeof statistic.value !== 'number', 'is-text': typeof statistic.value === 'string' && statistic.value !== '—' }">{{ statistic.value }}</strong>
      </button>
    </nav>
    <AgentCardConfigurationSummary :label="agent.label" :list="list" :snapshot="configurationSnapshot" :loading="configurationLoading" :error="configurationError" :stale="configurationStale"
      @open-file="emit('openFile', $event)" @refresh="emit('refresh')" />
    <AgentCardActions :label="agent.label" :can-configure="Boolean(visualConfigurationSource)" :can-launch="canLaunch" :show-installation-guide="showInstallationGuide" :refreshing="refreshing || configurationLoading"
      @configure="openVisualConfiguration" @installation="emit('installation')" @installation-guide="emit('installationGuide')" @launch="emit('launch')"
      @refresh="emit('refresh')" />
  </WorkspaceCard>
</template>
