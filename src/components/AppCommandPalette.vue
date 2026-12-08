<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";
import {
  CalendarCheck2,
  ChartLine,
  CloudDownload,
  Compass,
  Megaphone,
  RefreshCw,
  Search,
  Server,
  ServerPlus,
  Settings,
  Terminal,
  Zap,
} from "@lucide/vue";
import type {
  AgentCliDescriptor,
  AgentCliKind,
  Provider,
} from "../stores/providers";
import {
  agentWorkspacePages,
  type AgentWorkspacePage,
  type AppWorkspaceView,
} from "../stores/agent-workspace";
import { useCliRuntimeStore } from "../stores/cli-runtime";
import { useGatewayStore } from "../stores/gateway";
import { useSettingsStore } from "../stores/settings";
import { availableCliKinds } from "../utils/cli-environment";
import {
  providerCardStatusTone,
  providerCardTitle,
  providerProtocolLabel,
} from "../utils/provider-display";
import AgentCliIcon from "./AgentCliIcon.vue";

export type CommandPaletteAction =
  | { type: "view"; view: AppWorkspaceView; page?: AgentWorkspacePage }
  | { type: "agent"; kind: AgentCliKind }
  | { type: "provider"; provider: Provider }
  | { type: "refreshAll" }
  | { type: "checkInAll" }
  | { type: "addProvider" }
  | { type: "openUsageSummary" }
  | { type: "openAnnouncements" }
  | { type: "openActionInbox" }
  | { type: "openGateway" }
  | { type: "toggleGateway" }
  | { type: "clearGatewayCooldowns" }
  | { type: "setGatewayDefaultGroup"; groupId: string }
  | { type: "openShortcuts" }
  | { type: "launchGatewayCli"; kind: AgentCliKind }
  | { type: "checkForUpdate" }
  | { type: "settings" };

interface PaletteEntry {
  id: string;
  group: string;
  label: string;
  subtitle?: string;
  badge?: string;
  badgeTone?: "ok" | "error" | "warn" | "muted";
  keywords: string;
  icon?: "action" | "nav" | "provider" | "agent" | "refresh" | "checkin" | "add" | "usage" | "notice" | "update" | "settings";
  agentKind?: AgentCliKind;
  action: CommandPaletteAction;
}

const props = defineProps<{
  visible: boolean;
  providers: Provider[];
  agents: AgentCliDescriptor[];
  agentAvailable: boolean;
}>();

const emit = defineEmits<{
  close: [];
  execute: [action: CommandPaletteAction];
}>();

const cliStore = useCliRuntimeStore();
const gatewayStore = useGatewayStore();
const settingsStore = useSettingsStore();
const inputRef = ref<HTMLInputElement | null>(null);
const listRef = ref<HTMLElement | null>(null);
const query = ref("");
const activeIndex = ref(0);

const detectedAgentKinds = computed(() => {
  const probe = cliStore.cliEnvironmentProbe;
  const set = new Set<AgentCliKind>();
  if (probe) {
    for (const kind of availableCliKinds(probe)) set.add(kind);
    for (const tool of probe.tools) {
      if (tool.available || tool.version) set.add(tool.kind);
    }
  }
  return set;
});

const allEntries = computed<PaletteEntry[]>(() => {
  const items: PaletteEntry[] = [
    {
      id: "action:refresh",
      group: "快捷动作",
      label: "刷新全部中转站",
      subtitle: "重新拉取余额、模型与状态",
      keywords: "refresh 刷新 同步 全部",
      icon: "refresh",
      action: { type: "refreshAll" },
    },
    {
      id: "action:checkin",
      group: "快捷动作",
      label: "一键签到",
      subtitle: "为全部支持签到的中转站执行签到",
      keywords: "checkin 签到 一键",
      icon: "checkin",
      action: { type: "checkInAll" },
    },
    {
      id: "action:add",
      group: "快捷动作",
      label: "添加中转站 / API Key",
      subtitle: "新建 NewAPI、Sub2API 或通用 API Key",
      keywords: "add new 新建 添加 中转站",
      icon: "add",
      action: { type: "addProvider" },
    },
    {
      id: "action:usage",
      group: "快捷动作",
      label: "打开用量趋势汇总",
      subtitle: "查看全部中转站消费与调用趋势",
      keywords: "usage 用量 趋势 统计",
      icon: "usage",
      action: { type: "openUsageSummary" },
    },
    {
      id: "action:gateway",
      group: "快捷动作",
      label: "打开本地智能路由网关",
      subtitle: "多协议路由组、粘性会话、统计报表与实时请求流",
      badge: gatewayStore.status?.running ? `:${gatewayStore.status.port}` : undefined,
      badgeTone: gatewayStore.status?.running ? "ok" : undefined,
      keywords: "gateway proxy router magpie 网关 路由 故障转移 代理",
      icon: "action",
      action: { type: "openGateway" },
    },
    {
      id: "action:gateway-toggle",
      group: "快捷动作",
      label: gatewayStore.status?.running ? "停止本地智能路由网关" : "一键启动本地智能路由网关",
      subtitle: gatewayStore.status?.running
        ? `当前监听 ${gatewayStore.status.baseUrl}`
        : `将启动本地多协议代理 (${settingsStore.settings.gateway?.bindHost || "127.0.0.1"}:${settingsStore.settings.gateway?.port || 18765})`,
      badge: gatewayStore.status?.running ? "运行中" : "已停止",
      badgeTone: gatewayStore.status?.running ? "ok" : "muted",
      keywords: "gateway start stop toggle 网关 启动 停止 开关",
      icon: "action",
      action: { type: "toggleGateway" },
    },
    ...((gatewayStore.status?.activeCooldowns?.length ?? 0) > 0
      ? [
          {
            id: "action:gateway-clear-cooldowns",
            group: "快捷动作",
            label: "解除全部本地网关节点冷却",
            subtitle: `立即恢复 ${gatewayStore.status?.activeCooldowns?.length ?? 0} 个处于冷却状态的节点`,
            badge: `${gatewayStore.status?.activeCooldowns?.length ?? 0} 冷却`,
            badgeTone: "warn" as const,
            keywords: "gateway cooldown unblock clear 网关 冷却 解封 恢复",
            icon: "refresh" as const,
            action: { type: "clearGatewayCooldowns" as const },
          },
        ]
      : []),
    ...(settingsStore.settings.gateway?.routingGroups ?? [])
      .filter((g) => g.enabled)
      .map((group) => {
        const isDefault = settingsStore.settings.gateway?.defaultGroupId === group.id;
        return {
          id: `gateway-group:${group.id}`,
          group: "网关路由组",
          label: `切换默认路由组：${group.name || group.id}`,
          subtitle: `规则 ${group.modelPatterns.join(", ") || "*"} · ${group.members.filter((m) => m.enabled).length} 个成员 · /g/${group.id}`,
          badge: isDefault ? "当前默认" : undefined,
          badgeTone: isDefault ? ("ok" as const) : undefined,
          keywords: `gateway group profile 路由组 切换默认 ${group.name} ${group.id} ${group.modelPatterns.join(" ")}`,
          icon: "nav" as const,
          action: { type: "setGatewayDefaultGroup" as const, groupId: group.id },
        };
      }),
    ...(props.agentAvailable
      ? [
          {
            id: "action:gateway-cli-claude",
            group: "快捷动作",
            label: "以本地网关启动 Claude Code",
            subtitle: "自动拉起本地路由网关并注入临时环境变量，支持跨协议与故障转移",
            keywords: "gateway claude code cli 网关 启动 临时终端",
            icon: "agent" as const,
            agentKind: "claudeCode" as AgentCliKind,
            action: { type: "launchGatewayCli" as const, kind: "claudeCode" as AgentCliKind },
          },
          {
            id: "action:gateway-cli-codex",
            group: "快捷动作",
            label: "以本地网关启动 Codex CLI",
            subtitle: "通过本地路由网关自动故障转移与模型别名映射运行 Codex",
            keywords: "gateway codex cli 网关 启动 临时终端",
            icon: "agent" as const,
            agentKind: "codex" as AgentCliKind,
            action: { type: "launchGatewayCli" as const, kind: "codex" as AgentCliKind },
          },
          {
            id: "action:gateway-cli-gemini",
            group: "快捷动作",
            label: "以本地网关启动 Gemini CLI",
            subtitle: "通过 Gemini 原生协议入口与自动转译共享全部中转站池",
            keywords: "gateway gemini cli 网关 启动 临时终端",
            icon: "agent" as const,
            agentKind: "gemini" as AgentCliKind,
            action: { type: "launchGatewayCli" as const, kind: "gemini" as AgentCliKind },
          },
        ]
      : []),
    {
      id: "action:inbox",
      group: "快捷动作",
      label: "打开待处理与异常中心",
      subtitle: "集中修复认证失效、补签、余额耗尽与 Agent 更新",
      keywords: "inbox issue error 异常 修复 待处理 巡检",
      icon: "action",
      action: { type: "openActionInbox" },
    },
    {
      id: "action:announcements",
      group: "快捷动作",
      label: "查看站点公告",
      subtitle: "浏览各中转站最新公告与通知",
      keywords: "announcement notice 公告",
      icon: "notice",
      action: { type: "openAnnouncements" },
    },
    {
      id: "action:settings",
      group: "快捷动作",
      label: "打开应用设置",
      subtitle: "外观、自动化、测活、代理、云同步与终端",
      keywords: "settings preference 设置 偏好 代理 浏览器 终端",
      icon: "settings",
      action: { type: "settings" },
    },
    {
      id: "action:shortcuts",
      group: "快捷动作",
      label: "查看全局快捷键速查",
      subtitle: "按 ? 随时呼出全部键盘快捷键说明",
      keywords: "shortcut hotkey keybinding help 快捷键 帮助 ?",
      icon: "action",
      action: { type: "openShortcuts" },
    },
    {
      id: "action:update",
      group: "快捷动作",
      label: "检查应用更新",
      subtitle: "检测 BalanceHub 新版本",
      keywords: "update upgrade 检查更新 升级",
      icon: "update",
      action: { type: "checkForUpdate" },
    },
    {
      id: "nav:providers",
      group: "页面导航",
      label: "中转站看板",
      subtitle: "查看全部中转站卡片与余额",
      keywords: "providers board 中转站 看板 首页",
      icon: "nav",
      action: { type: "view", view: "providers" },
    },
  ];

  if (props.agentAvailable) {
    for (const page of agentWorkspacePages) {
      if (page.value === "environments") continue;
      items.push({
        id: `nav:agent:${page.value}`,
        group: "页面导航",
        label: `Agent · ${page.label}`,
        subtitle: page.searchPlaceholder,
        keywords: `agent ${page.label} ${page.value} ${page.searchPlaceholder}`,
        icon: "nav",
        action: { type: "view", view: "agents", page: page.value },
      });
    }
  }

  for (const provider of props.providers) {
    const title = providerCardTitle(provider);
    const tone = providerCardStatusTone(provider);
    const badge = tone === "error"
      ? "异常"
      : tone === "disabled"
        ? "已停用"
        : tone === "warning"
          ? "待处理"
          : undefined;
    items.push({
      id: `provider:${provider.identity.id}`,
      group: "中转站",
      label: title,
      subtitle: [providerProtocolLabel(provider.identity.protocol), provider.identity.baseUrl]
        .filter(Boolean)
        .join(" · "),
      badge,
      badgeTone: tone === "error" ? "error" : tone === "warning" ? "warn" : "muted",
      keywords: [
        title,
        provider.identity.name,
        provider.identity.remark,
        provider.identity.baseUrl,
        provider.identity.protocol,
        providerProtocolLabel(provider.identity.protocol),
        badge,
      ]
        .filter(Boolean)
        .join(" "),
      icon: "provider",
      action: { type: "provider", provider },
    });
  }

  if (props.agentAvailable) {
    const sortedAgents = [...props.agents].sort((left, right) => {
      const leftDetected = detectedAgentKinds.value.has(left.kind) ? 1 : 0;
      const rightDetected = detectedAgentKinds.value.has(right.kind) ? 1 : 0;
      return rightDetected - leftDetected;
    });
    for (const agent of sortedAgents) {
      const detected = detectedAgentKinds.value.has(agent.kind);
      items.push({
        id: `agent:${agent.kind}`,
        group: "Agent CLI",
        label: agent.label,
        subtitle: `在 Agent 工作台查看 ${agent.label}`,
        badge: detected ? "已安装" : "未安装",
        badgeTone: detected ? "ok" : "muted",
        keywords: `agent cli ${agent.label} ${agent.kind} ${detected ? "已安装" : "未安装"}`,
        icon: "agent",
        agentKind: agent.kind,
        action: { type: "agent", kind: agent.kind },
      });
    }
  }

  return items;
});

const filteredEntries = computed(() => {
  const needle = query.value.trim().toLocaleLowerCase();
  if (!needle) {
    // 默认展示：全部快捷动作 + 页面导航 + 最多 8 个中转站 + 已安装 Agent
    const result: PaletteEntry[] = [];
    let providerShown = 0;
    let agentShown = 0;
    for (const entry of allEntries.value) {
      if (entry.group === "中转站") {
        if (providerShown >= 8) continue;
        providerShown += 1;
      } else if (entry.group === "Agent CLI") {
        if (entry.badgeTone !== "ok" && agentShown >= 4) continue;
        if (agentShown >= 8) continue;
        agentShown += 1;
      }
      result.push(entry);
    }
    return result;
  }

  const tokens = needle.split(/\s+/).filter(Boolean);
  return allEntries.value
    .filter((entry) => {
      const haystack = `${entry.label} ${entry.subtitle ?? ""} ${entry.keywords}`.toLocaleLowerCase();
      return tokens.every((token) => haystack.includes(token));
    })
    .slice(0, 40);
});

const groupedEntries = computed(() => {
  const groups: { name: string; entries: (PaletteEntry & { flatIndex: number })[] }[] = [];
  const indexMap = new Map<string, number>();
  filteredEntries.value.forEach((entry, flatIndex) => {
    let groupIdx = indexMap.get(entry.group);
    if (groupIdx === undefined) {
      groupIdx = groups.length;
      indexMap.set(entry.group, groupIdx);
      groups.push({ name: entry.group, entries: [] });
    }
    groups[groupIdx]!.entries.push({ ...entry, flatIndex });
  });
  return groups;
});

watch(
  () => props.visible,
  async (open) => {
    if (!open) return;
    query.value = "";
    activeIndex.value = 0;
    await nextTick();
    inputRef.value?.focus();
    inputRef.value?.select();
  },
);

watch(filteredEntries, (entries) => {
  if (activeIndex.value >= entries.length) {
    activeIndex.value = Math.max(0, entries.length - 1);
  }
});

function scrollActiveIntoView() {
  void nextTick(() => {
    const active = listRef.value?.querySelector<HTMLElement>("[data-palette-active='true']");
    active?.scrollIntoView({ block: "nearest" });
  });
}

function handleKeydown(event: KeyboardEvent) {
  const total = filteredEntries.value.length;
  if (event.key === "Escape") {
    event.preventDefault();
    emit("close");
    return;
  }
  if (!total) return;
  if (event.key === "ArrowDown") {
    event.preventDefault();
    activeIndex.value = (activeIndex.value + 1) % total;
    scrollActiveIntoView();
  } else if (event.key === "ArrowUp") {
    event.preventDefault();
    activeIndex.value = (activeIndex.value - 1 + total) % total;
    scrollActiveIntoView();
  } else if (event.key === "Enter") {
    event.preventDefault();
    const target = filteredEntries.value[activeIndex.value];
    if (target) trigger(target);
  }
}

function trigger(entry: PaletteEntry) {
  emit("close");
  emit("execute", entry.action);
}
</script>

<template>
  <Teleport to="body">
    <div
      v-if="visible"
      class="command-palette-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="全局快捷命令面板"
      @pointerdown.self="emit('close')"
    >
      <div class="command-palette-panel" @keydown="handleKeydown">
        <div class="command-palette-input-row">
          <Search :size="17" class="command-palette-search-icon" aria-hidden="true" />
          <input
            ref="inputRef"
            v-model="query"
            type="search"
            class="command-palette-input"
            placeholder="输入中转站、Agent、页面或动作…"
            autocomplete="off"
            aria-label="搜索命令、中转站或 Agent"
          />
          <kbd class="command-palette-esc" @click="emit('close')">ESC</kbd>
        </div>

        <div ref="listRef" class="command-palette-list" role="listbox">
          <template v-if="groupedEntries.length">
            <section
              v-for="group in groupedEntries"
              :key="group.name"
              class="command-palette-group"
            >
              <header class="command-palette-group-title">{{ group.name }}</header>
              <button
                v-for="entry in group.entries"
                :key="entry.id"
                type="button"
                role="option"
                class="command-palette-item"
                :class="{ 'is-active': entry.flatIndex === activeIndex }"
                :data-palette-active="entry.flatIndex === activeIndex ? 'true' : undefined"
                :aria-selected="entry.flatIndex === activeIndex"
                @mouseenter="activeIndex = entry.flatIndex"
                @click="trigger(entry)"
              >
                <span class="command-palette-item-icon" aria-hidden="true">
                  <AgentCliIcon v-if="entry.agentKind" :kind="entry.agentKind" :size="16" />
                  <RefreshCw v-else-if="entry.icon === 'refresh'" :size="15" />
                  <CalendarCheck2 v-else-if="entry.icon === 'checkin'" :size="15" />
                  <ServerPlus v-else-if="entry.icon === 'add'" :size="15" />
                  <ChartLine v-else-if="entry.icon === 'usage'" :size="15" />
                  <Megaphone v-else-if="entry.icon === 'notice'" :size="15" />
                  <CloudDownload v-else-if="entry.icon === 'update'" :size="15" />
                  <Settings v-else-if="entry.icon === 'settings'" :size="15" />
                  <Compass v-else-if="entry.icon === 'nav'" :size="15" />
                  <Server v-else-if="entry.icon === 'provider'" :size="15" />
                  <Terminal v-else-if="entry.icon === 'agent'" :size="15" />
                  <Zap v-else :size="15" />
                </span>
                <span class="command-palette-item-copy">
                  <strong>{{ entry.label }}</strong>
                  <small v-if="entry.subtitle">{{ entry.subtitle }}</small>
                </span>
                <span
                  v-if="entry.badge"
                  class="command-palette-badge"
                  :class="`is-${entry.badgeTone ?? 'muted'}`"
                >{{ entry.badge }}</span>
              </button>
            </section>
          </template>
          <div v-else class="command-palette-empty">
            未找到匹配「{{ query }}」的命令、中转站或 Agent
          </div>
        </div>

        <footer class="command-palette-footer">
          <span><kbd>↑</kbd><kbd>↓</kbd> 选择</span>
          <span><kbd>↵</kbd> 执行</span>
          <span><kbd>ESC</kbd> 关闭</span>
        </footer>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.command-palette-backdrop {
  position: fixed;
  inset: 0;
  z-index: 1500;
  display: flex;
  justify-content: center;
  align-items: flex-start;
  padding: min(14vh, 110px) 16px 24px;
  background: rgba(15, 23, 42, 0.34);
  backdrop-filter: blur(4px);
}

.command-palette-panel {
  display: flex;
  width: min(600px, 100%);
  max-height: min(520px, calc(100vh - 140px));
  flex-direction: column;
  overflow: hidden;
  border: 1px solid var(--glass-border);
  border-radius: 14px;
  background: var(--glass-surface-strong, var(--color-bg-2));
  box-shadow: 0 24px 64px rgba(15, 23, 42, 0.28);
  color: var(--color-text-1);
}

.command-palette-input-row {
  display: flex;
  align-items: center;
  gap: 10px;
  border-bottom: 1px solid var(--color-border-2);
  padding: 12px 14px;
}

.command-palette-search-icon {
  flex: 0 0 auto;
  color: var(--color-text-3);
}

.command-palette-input {
  flex: 1;
  min-width: 0;
  border: 0;
  background: transparent;
  color: var(--color-text-1);
  font: inherit;
  font-size: 14.5px;
  outline: none;
}

.command-palette-input::placeholder {
  color: var(--color-text-3);
}

.command-palette-esc {
  flex: 0 0 auto;
  border: 1px solid var(--color-border-2);
  border-radius: 5px;
  padding: 2px 6px;
  background: var(--color-fill-1);
  color: var(--color-text-3);
  font-family: inherit;
  font-size: 10.5px;
  cursor: pointer;
}

.command-palette-list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 6px;
}

.command-palette-group + .command-palette-group {
  margin-top: 6px;
}

.command-palette-group-title {
  padding: 5px 10px 4px;
  color: var(--color-text-3);
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.02em;
}

.command-palette-item {
  display: flex;
  width: 100%;
  min-width: 0;
  align-items: center;
  gap: 10px;
  border: 0;
  border-radius: 8px;
  padding: 8px 10px;
  background: transparent;
  color: var(--color-text-1);
  font: inherit;
  text-align: left;
  cursor: pointer;
  transition: background-color 0.1s ease;
}

.command-palette-item.is-active {
  background: color-mix(in srgb, rgb(var(--arcoblue-6)) 13%, transparent);
}

.command-palette-item-icon {
  display: inline-flex;
  width: 24px;
  height: 24px;
  flex: 0 0 24px;
  align-items: center;
  justify-content: center;
  border-radius: 6px;
  background: var(--color-fill-2);
  color: var(--color-text-2);
}

.command-palette-item.is-active .command-palette-item-icon {
  background: color-mix(in srgb, rgb(var(--arcoblue-6)) 16%, transparent);
  color: rgb(var(--arcoblue-6));
}

.command-palette-item-copy {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  gap: 1px;
}

.command-palette-item-copy strong {
  overflow: hidden;
  font-size: 13px;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.command-palette-item-copy small {
  overflow: hidden;
  color: var(--color-text-3);
  font-size: 11.5px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.command-palette-badge {
  flex: 0 0 auto;
  border-radius: 999px;
  padding: 1px 7px;
  font-size: 10.5px;
  font-weight: 600;
}

.command-palette-badge.is-ok {
  background: color-mix(in srgb, rgb(var(--green-6)) 14%, transparent);
  color: rgb(var(--green-6));
}

.command-palette-badge.is-error {
  background: color-mix(in srgb, rgb(var(--red-6)) 14%, transparent);
  color: rgb(var(--red-6));
}

.command-palette-badge.is-warn {
  background: color-mix(in srgb, rgb(var(--orange-6)) 14%, transparent);
  color: rgb(var(--orange-6));
}

.command-palette-badge.is-muted {
  background: var(--color-fill-2);
  color: var(--color-text-3);
}

.command-palette-empty {
  padding: 28px 16px;
  color: var(--color-text-3);
  font-size: 13px;
  text-align: center;
}

.command-palette-footer {
  display: flex;
  align-items: center;
  gap: 14px;
  border-top: 1px solid var(--color-border-2);
  padding: 8px 14px;
  background: var(--color-fill-1);
  color: var(--color-text-3);
  font-size: 11px;
}

.command-palette-footer kbd {
  margin-right: 3px;
  border: 1px solid var(--color-border-2);
  border-radius: 4px;
  padding: 1px 5px;
  background: var(--color-bg-2);
  font-family: inherit;
  font-size: 10px;
}
</style>
