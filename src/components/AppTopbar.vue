<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import {
  CalendarCheck2,
  ChartLine,
  ChevronDown,
  CloudDownload,
  Ellipsis,
  Inbox,
  LoaderCircle,
  Megaphone,
  Radio,
  RefreshCw,
  Search,
  ServerPlus,
  SlidersHorizontal,
  Terminal,
  X,
} from "@lucide/vue";
import { IconGithub } from "@arco-design/web-vue/es/icon";
import type { AgentCliKind, AgentRuntimeSnapshot, CliRuntimeSnapshot } from "../stores/providers";
import type { BackgroundTask } from "../composables/useBackgroundTaskCenter";
import { formatAppVersionLabel } from "../utils/app-version";
import AgentCliIcon from "./AgentCliIcon.vue";
import BackgroundTaskIndicator from "./BackgroundTaskIndicator.vue";
import AppTopbarMenu from "./AppTopbarMenu.vue";
import { activeAgentRuntimeSessions, isConfirmedAgentRuntimeSession } from "../utils/agent-runtime";
import { useHostCapabilities } from "../composables/useHostCapabilities";
import type { AppWorkspaceView } from "../stores/agent-workspace";

const props = withDefaults(defineProps<{
  workspaceView?: AppWorkspaceView;
  agentAvailable?: boolean;
  refreshInProgress: boolean;
  globalCheckInInProgress: boolean;
  searchQuery: string;
  searchPlaceholder?: string;
  appVersion: string;
  checkingForUpdate: boolean;
  cliRuntime: CliRuntimeSnapshot;
  agentRuntimeSnapshot: AgentRuntimeSnapshot;
  announcementsLoaded: boolean;
  announcementsAvailable: boolean;
  announcementsLoading: boolean;
  announcementTotalCount: number;
  announcementUnreadCount: number;
  announcementErrorCount: number;
  inboxAttentionCount?: number;
  inboxErrorCount?: number;
  gatewayRunning?: boolean;
  gatewayPort?: number | null;
  gatewayCooldownCount?: number;
  gatewayBudgetExceeded?: boolean;
  gatewayInFlight?: number;
  gatewayTodayCostUsd?: number;
  gatewayTotalRequests?: number;
  backgroundTasks: BackgroundTask[];
  recentBackgroundTasks: BackgroundTask[];
  backgroundTaskCount: number;
  backgroundTaskAttentionCount: number;
  backgroundTaskAmbientCount: number;
}>(), {
  workspaceView: "providers",
  agentAvailable: true,
  searchPlaceholder: "搜索名称、URL、用户或模型",
  inboxAttentionCount: 0,
  inboxErrorCount: 0,
  gatewayCooldownCount: 0,
  gatewayBudgetExceeded: false,
  gatewayInFlight: 0,
  gatewayTodayCostUsd: 0,
  gatewayTotalRequests: 0,
  backgroundTaskAttentionCount: 0,
  backgroundTaskAmbientCount: 0,
});

const { commandAvailable, ensure: ensureHostCapabilities } = useHostCapabilities();
void ensureHostCapabilities();
const oauthAvailable = computed(() => commandAvailable("start_oauth_login"));
/// 自动更新由桌面更新器提供；浏览器版没有可替换的应用安装。
const updateAvailable = computed(() => commandAvailable("check_app_update"));

const emit = defineEmits<{
  add: [];
  addOauth: [];
  importOauth: [];
  checkForUpdate: [];
  openGithub: [];
  /// 卡片上的“用量趋势”只管单个中转站；这里打开的是全部站点的汇总视图。
  openUsage: [];
  refresh: [];
  checkIn: [];
  openCli: [kind: AgentCliKind];
  openAnnouncements: [];
  clearBackgroundTasks: [];
  settings: [];
  openCommandPalette: [];
  openActionInbox: [];
  openGateway: [];
  openShortcuts: [];
  startDrag: [event: MouseEvent];
  setSearchQuery: [value: string];
  setWorkspaceView: [value: AppWorkspaceView];
}>();

function updateSearchQuery(event: Event) {
  emit("setSearchQuery", (event.target as HTMLInputElement | null)?.value ?? "");
}

const searchInput = ref<HTMLInputElement | null>(null);
const isMacPlatform = typeof navigator !== "undefined" && /mac|iphone|ipad/i.test(navigator.platform || navigator.userAgent);
const commandShortcutLabel = isMacPlatform ? "⌘K" : "Ctrl K";
const gatewayShortcutLabel = isMacPlatform ? "⌘G" : "Ctrl G";
const inboxShortcutLabel = isMacPlatform ? "⌘I" : "Ctrl I";
const settingsShortcutLabel = isMacPlatform ? "⌘," : "Ctrl ,";

const gatewayPillTooltip = computed(() => {
  if (!props.gatewayRunning) {
    return `打开本地智能路由网关 (${gatewayShortcutLabel})`;
  }
  const port = props.gatewayPort ?? 18765;
  const parts: string[] = [`本地网关运行中 (:${port})`];
  if ((props.gatewayTotalRequests ?? 0) > 0 || (props.gatewayTodayCostUsd ?? 0) > 0) {
    const cost = props.gatewayTodayCostUsd ?? 0;
    parts.push(`24h $${cost.toFixed(cost >= 1 ? 2 : 4)} · 累计 ${props.gatewayTotalRequests ?? 0} 次`);
  }
  if (props.gatewayBudgetExceeded) {
    parts.push("已触发 24h 预算上限");
  }
  if ((props.gatewayCooldownCount ?? 0) > 0) {
    parts.push(`${props.gatewayCooldownCount} 个节点冷却中`);
  }
  if ((props.gatewayInFlight ?? 0) > 0) {
    parts.push(`${props.gatewayInFlight} 个在途请求`);
  }
  return `${parts.join(" · ")} (${gatewayShortcutLabel})`;
});

const gatewayPillLabel = computed(() => {
  if (!props.gatewayRunning) return "网关";
  const port = props.gatewayPort ?? 18765;
  if (props.gatewayBudgetExceeded) return `:${port} · 预算`;
  if ((props.gatewayCooldownCount ?? 0) > 0) return `:${port} · ${props.gatewayCooldownCount}冷`;
  if ((props.gatewayInFlight ?? 0) > 0) return `:${port} · ${props.gatewayInFlight}`;
  return `:${port}`;
});

/// 搜索框里按 Esc 清空筛选，空状态下再按一次离开输入框；type=search 的
/// 原生清空行为在 WebView 里并不一致，这里自己收口。
function handleSearchEscape(event: KeyboardEvent) {
  if (props.searchQuery) emit("setSearchQuery", "");
  else (event.target as HTMLInputElement | null)?.blur();
}

/// 有可见弹窗或抽屉时，查找快捷键留给当前界面，不去抢被遮住的搜索框。
function hasOpenOverlay() {
  return Array.from(
    document.querySelectorAll<HTMLElement>(".arco-modal-wrapper, .arco-drawer-wrapper"),
  ).some((node) => node.getClientRects().length > 0);
}

/// 普通可编辑控件有自己的查找/输入语义；按钮、卡片等只是「焦点停在那」，
/// 不该因此让 Cmd/Ctrl+F 失效。
function isEditableElement(element: HTMLElement | null) {
  if (!element) return false;
  if (element.isContentEditable) return true;
  if (["INPUT", "TEXTAREA", "SELECT"].includes(element.tagName)) return true;
  return Boolean(element.closest("[contenteditable='true'], [contenteditable='']"));
}

/// 桌面级全局快捷键：Cmd/Ctrl+F 或 Cmd/Ctrl+K 聚焦搜索、Cmd/Ctrl+, 打开设置、
/// Cmd/Ctrl+1/2 切换视角、Cmd/Ctrl+N 新建中转站、Esc 清空搜索。
/// 焦点在输入框、编辑器或存在可见弹窗/抽屉时不抢快捷键。
function handleGlobalShortcuts(event: KeyboardEvent) {
  const active = document.activeElement as HTMLElement | null;
  const key = event.key.toLowerCase();
  const hasModifier = event.metaKey || event.ctrlKey;

  if (!hasModifier) {
    if (
      key === "escape" &&
      props.searchQuery &&
      active !== searchInput.value &&
      !isEditableElement(active) &&
      !hasOpenOverlay()
    ) {
      event.preventDefault();
      emit("setSearchQuery", "");
    } else if (
      event.key === "?" &&
      !event.altKey &&
      !isEditableElement(active) &&
      !active?.closest(".arco-modal-wrapper, .arco-drawer-wrapper") &&
      !hasOpenOverlay()
    ) {
      event.preventDefault();
      emit("openShortcuts");
    }
    return;
  }

  if (event.altKey || event.shiftKey) return;

  if (key === "k") {
    if (active?.closest(".arco-modal-wrapper, .arco-drawer-wrapper")) return;
    if (hasOpenOverlay()) return;
    event.preventDefault();
    emit("openCommandPalette");
    return;
  }

  if (key === "f") {
    if (active === searchInput.value) {
      event.preventDefault();
      searchInput.value?.select();
      return;
    }
    // 弹窗或抽屉里可能正在编辑，查找行为留给它们自己。
    if (active?.closest(".arco-modal-wrapper, .arco-drawer-wrapper")) return;
    if (isEditableElement(active)) return;
    if (hasOpenOverlay()) return;
    event.preventDefault();
    searchInput.value?.focus();
    searchInput.value?.select();
    return;
  }

  if (active?.closest(".arco-modal-wrapper, .arco-drawer-wrapper")) return;
  if (isEditableElement(active)) return;
  if (hasOpenOverlay()) return;

  if (key === ",") {
    event.preventDefault();
    emit("settings");
  } else if (key === "i") {
    event.preventDefault();
    emit("openActionInbox");
  } else if (key === "g") {
    event.preventDefault();
    emit("openGateway");
  } else if (key === "1") {
    event.preventDefault();
    emit("setWorkspaceView", "providers");
  } else if (key === "2" && props.agentAvailable) {
    event.preventDefault();
    emit("setWorkspaceView", "agents");
  } else if (key === "n" && props.workspaceView === "providers") {
    event.preventDefault();
    emit("add");
  }
}

onMounted(() => window.addEventListener("keydown", handleGlobalShortcuts));
onBeforeUnmount(() => window.removeEventListener("keydown", handleGlobalShortcuts));

const activeAgentCliSummaries = computed(() => {
  const activeInstances = activeAgentRuntimeSessions(props.agentRuntimeSnapshot).filter(isConfirmedAgentRuntimeSession);
  return props.cliRuntime.agents
    .filter((agent) => activeInstances.some((session) => session.agentKind === agent.kind))
    .map((agent) => ({
      ...agent,
      count: activeInstances.filter((session) => session.agentKind === agent.kind).length,
    }))
    .filter((agent) => agent.count > 0);
});

const activeAgentSessionCount = computed(() =>
  activeAgentCliSummaries.value.reduce((total, agent) => total + agent.count, 0),
);

const announcementTooltip = computed(() => {
  if (props.announcementsLoading) return "正在读取站点公告";
  if (props.announcementUnreadCount > 0) {
    return `站点公告：${props.announcementUnreadCount} 条未读`;
  }
  if (props.announcementErrorCount > 0) {
    return props.announcementTotalCount > 0
      ? `站点公告：${props.announcementTotalCount} 条，${props.announcementErrorCount} 个站点读取失败`
      : `站点公告：${props.announcementErrorCount} 个站点读取失败`;
  }
  if (!props.announcementsLoaded) {
    return props.announcementsAvailable
      ? "站点公告将在后台读取"
      : "没有支持站点公告的中转站";
  }
  return props.announcementTotalCount > 0
    ? `站点公告：${props.announcementTotalCount} 条`
    : "暂无站点公告";
});
</script>

<template>
  <header class="topbar" data-tauri-drag-region @mousedown="emit('startDrag', $event)">
    <div class="workspace-view-switch" role="group" aria-label="主面板视角" @mousedown.stop>
      <button type="button" :aria-pressed="workspaceView === 'providers'" :class="{ active: workspaceView === 'providers' }" @click="emit('setWorkspaceView', 'providers')">中转站</button>
      <button v-if="agentAvailable" type="button" :aria-pressed="workspaceView === 'agents'" :class="{ active: workspaceView === 'agents' }" @click="emit('setWorkspaceView', 'agents')">Agent</button>
    </div>
    <div class="topbar-search-cluster" @mousedown.stop>
      <label class="topbar-search-shell">
        <Search :size="16" :stroke-width="1.9" aria-hidden="true" />
        <input
          ref="searchInput"
          :value="searchQuery"
          type="search"
          :placeholder="searchPlaceholder"
          :aria-label="workspaceView === 'agents' ? searchPlaceholder : '搜索中转站名称、URL、用户信息或模型'"
          autocomplete="off"
          @input="updateSearchQuery"
          @keydown.esc.prevent.stop="handleSearchEscape"
        />
        <button
          v-if="searchQuery"
          type="button"
          class="topbar-search-clear"
          aria-label="清除搜索"
          @click="emit('setSearchQuery', '')"
        >
          <X :size="14" :stroke-width="2" />
        </button>
        <button
          v-else
          type="button"
          class="topbar-command-kbd"
          :title="`打开全局快捷命令面板 (${commandShortcutLabel})`"
          aria-label="打开全局快捷命令面板"
          @click.prevent.stop="emit('openCommandPalette')"
        >{{ commandShortcutLabel }}</button>
      </label>
    </div>

    <div class="topbar-drag-region" data-tauri-drag-region />

    <div class="topbar-actions" @mousedown.stop>
      <a-dropdown v-if="workspaceView === 'providers'" trigger="click" position="br">
        <a-button class="topbar-add-button" type="primary" aria-label="添加中转站、账号或网关">
          <template #icon><ServerPlus :size="17" :stroke-width="1.9" /></template>
          <span>添加</span><ChevronDown :size="13" />
        </a-button>
        <template #content>
          <a-doption @click="emit('add')">
            <div class="topbar-add-option">
              <strong>中转站 / API Key</strong>
              <small>NewAPI、Sub2API 或通用 API Key</small>
            </div>
          </a-doption>
          <template v-if="oauthAvailable">
            <a-doption @click="emit('addOauth')">
              <div class="topbar-add-option">
                <strong>OAuth 账号</strong>
                <small>官方订阅账号浏览器登录授权</small>
              </div>
            </a-doption>
            <a-doption @click="emit('importOauth')">
              <div class="topbar-add-option">
                <strong>导入授权文件</strong>
                <small>从本地导入已有 OAuth 凭据</small>
              </div>
            </a-doption>
          </template>
        </template>
      </a-dropdown>
      <span v-if="workspaceView === 'providers'" class="topbar-action-divider" aria-hidden="true" />
      <a-tooltip :content="workspaceView === 'agents' ? '刷新 Agent 环境与资产' : '刷新全部中转站和模型列表'">
        <a-button
          class="topbar-icon-button topbar-icon-refresh"
          :class="{ 'is-loading': refreshInProgress }"
          shape="circle"
          :aria-busy="refreshInProgress"
          :aria-label="workspaceView === 'agents' ? '刷新 Agent 工作台' : '刷新全部中转站'"
          @click="emit('refresh')"
        >
          <template #icon><RefreshCw :class="{ 'topbar-action-spin': refreshInProgress }" :size="18" :stroke-width="1.9" /></template>
        </a-button>
      </a-tooltip>
      <a-tooltip v-if="workspaceView === 'providers'" :content="globalCheckInInProgress ? '查看签到进度' : '一键签到'">
        <a-button
          class="topbar-icon-button topbar-icon-checkin"
          shape="circle"
          :class="{ 'is-loading': globalCheckInInProgress }"
          :aria-busy="globalCheckInInProgress"
          :aria-label="globalCheckInInProgress ? '查看签到进度' : '一键签到'"
          @click="emit('checkIn')"
        >
          <template #icon><CalendarCheck2 :size="20" :stroke-width="1.8" /></template>
        </a-button>
      </a-tooltip>
      <a-tooltip v-if="workspaceView === 'providers'" content="用量趋势">
        <a-button
          class="topbar-icon-button topbar-icon-usage"
          shape="circle"
          aria-label="查看用量趋势"
          @click="emit('openUsage')"
        >
          <template #icon><ChartLine :size="20" :stroke-width="1.8" /></template>
        </a-button>
      </a-tooltip>
      <BackgroundTaskIndicator
        :tasks="backgroundTasks"
        :recent-tasks="recentBackgroundTasks"
        :active-count="backgroundTaskCount"
        :attention-count="backgroundTaskAttentionCount"
        :ambient-count="backgroundTaskAmbientCount"
        @clear-recent="emit('clearBackgroundTasks')"
      />
      <template v-if="activeAgentCliSummaries.length > 0">
        <span class="topbar-action-divider" aria-hidden="true" />
        <AppTopbarMenu v-if="activeAgentCliSummaries.length > 1" :label="`查看 ${activeAgentSessionCount} 个活动会话`">
          <template #icon>
            <Terminal :size="18" :stroke-width="1.9" aria-hidden="true" />
            <span class="topbar-action-badge">{{ activeAgentSessionCount > 99 ? "99+" : activeAgentSessionCount }}</span>
          </template>
          <button
            v-for="agent in activeAgentCliSummaries"
            :key="agent.kind"
            type="button"
            role="menuitem"
            @click="emit('openCli', agent.kind)"
          >
            <AgentCliIcon :kind="agent.kind" :size="18" />
            <span>{{ agent.label }}</span>
            <small>{{ agent.count }} 个会话</small>
          </button>
        </AppTopbarMenu>
        <template v-else>
          <a-tooltip
            v-for="agent in activeAgentCliSummaries"
            :key="agent.kind"
            :content="`${agent.label}：${agent.count} 个活动会话`"
          >
            <button
              type="button"
              class="topbar-runtime-button"
              :aria-label="`查看 ${agent.label} 的 ${agent.count} 个活动会话`"
              @click="emit('openCli', agent.kind)"
            >
              <AgentCliIcon
                :kind="agent.kind"
                :size="18"
                :label="agent.label"
                :decorative="false"
              />
              <span class="topbar-action-badge">{{ agent.count > 99 ? "99+" : agent.count }}</span>
            </button>
          </a-tooltip>
        </template>
      </template>
      <span class="topbar-action-divider" aria-hidden="true" />
      <a-tooltip v-if="workspaceView === 'providers'" :content="announcementTooltip">
        <span class="topbar-action-anchor">
          <a-button
            class="topbar-icon-button topbar-icon-announcements"
            :class="{
              'is-loading': announcementsLoading,
              'has-unread': announcementUnreadCount > 0,
            }"
            shape="circle"
            :aria-busy="announcementsLoading"
            aria-label="打开站点公告"
            @click="emit('openAnnouncements')"
          >
            <template #icon>
              <LoaderCircle
                v-if="announcementsLoading"
                class="topbar-action-spin"
                :size="18"
                :stroke-width="1.9"
              />
              <Megaphone v-else :size="18" :stroke-width="1.9" />
            </template>
          </a-button>
          <span v-if="announcementUnreadCount > 0" class="topbar-action-badge">
            {{ announcementUnreadCount > 99 ? "99+" : announcementUnreadCount }}
          </span>
        </span>
      </a-tooltip>
      <a-tooltip :content="gatewayPillTooltip">
        <button
          type="button"
          class="topbar-gateway-pill"
          :class="{
            'is-running': gatewayRunning,
            'is-warn': gatewayRunning && (gatewayCooldownCount ?? 0) > 0 && !gatewayBudgetExceeded,
            'is-budget-alert': gatewayRunning && gatewayBudgetExceeded,
          }"
          aria-label="打开本地智能路由网关"
          @click="emit('openGateway')"
        >
          <span class="topbar-gateway-dot" aria-hidden="true" />
          <Radio :size="14" aria-hidden="true" />
          <span>{{ gatewayPillLabel }}</span>
        </button>
      </a-tooltip>
      <a-tooltip :content="inboxAttentionCount > 0 ? `待处理与异常中心（${inboxAttentionCount} 项待处理 · ${inboxShortcutLabel}）` : `待处理与异常中心（当前正常 · ${inboxShortcutLabel}）`">
        <span class="topbar-action-anchor">
          <a-button
            class="topbar-icon-button topbar-icon-inbox"
            :class="{
              'has-attention': inboxAttentionCount > 0,
              'has-error': inboxErrorCount > 0,
            }"
            shape="circle"
            aria-label="打开待处理与异常中心"
            @click="emit('openActionInbox')"
          >
            <template #icon><Inbox :size="18" :stroke-width="1.9" /></template>
          </a-button>
          <span
            v-if="inboxAttentionCount > 0"
            class="topbar-action-badge"
            :class="{ 'is-error': inboxErrorCount > 0 }"
          >
            {{ inboxAttentionCount > 99 ? "99+" : inboxAttentionCount }}
          </span>
        </span>
      </a-tooltip>
      <a-tooltip :content="`应用设置 (${settingsShortcutLabel})`">
        <a-button
          class="topbar-icon-button topbar-icon-settings"
          shape="circle"
          aria-label="应用设置"
          @click="emit('settings')"
        >
          <template #icon><SlidersHorizontal :size="20" :stroke-width="1.8" /></template>
        </a-button>
      </a-tooltip>
      <AppTopbarMenu label="更多应用操作" :busy="checkingForUpdate">
        <template #icon>
          <LoaderCircle v-if="checkingForUpdate" class="topbar-action-spin" :size="18" :stroke-width="1.9" aria-hidden="true" />
          <Ellipsis v-else :size="20" :stroke-width="1.9" aria-hidden="true" />
        </template>
        <button v-if="updateAvailable" type="button" role="menuitem" :disabled="checkingForUpdate" @click="emit('checkForUpdate')">
          <CloudDownload :size="17" :stroke-width="1.9" aria-hidden="true" />
          <span>{{ checkingForUpdate ? "正在检查更新" : "检查更新" }}</span>
        </button>
        <button type="button" role="menuitem" @click="emit('openGithub')">
          <IconGithub :size="17" aria-hidden="true" />
          <span>打开 GitHub 源码</span>
        </button>
        <template #footer>
          <span>BalanceHub</span>
          <span>{{ formatAppVersionLabel(appVersion) }}</span>
        </template>
      </AppTopbarMenu>
    </div>
  </header>
</template>
