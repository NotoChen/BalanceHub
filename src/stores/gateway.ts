import { defineStore } from "pinia";
import { ref } from "vue";
import { Message } from "@arco-design/web-vue";
import type {
  GatewayCooldownInfo,
  GatewayStatus,
  Provider,
} from "./provider-types";
import { useSettingsStore } from "./settings";
import {
  clearGatewayCooldowns,
  clearGatewayProviderCooldown,
  getGatewayStatus,
  isGatewayAvailable,
  saveGatewayConfig,
  startGateway,
  stopGateway,
} from "../api/gateway";
import {
  cloneGatewayConfig,
  type GatewayPreviewProtocol,
  inferPreviewProtocol,
} from "../components/gateway/gatewayFormat";
import { withTimeout } from "../utils/promise-timeout";
import { providerCardTitle } from "../utils/provider-display";

export const useGatewayStore = defineStore("gateway", () => {
  const status = ref<GatewayStatus | null>(null);
  const toggling = ref(false);
  const drawerVisible = ref(false);
  const drawerInitialTab = ref<"overview" | "routing" | "analytics" | "logs">("overview");
  const pendingRoutePreview = ref<{
    model: string;
    protocol: GatewayPreviewProtocol;
    nonce: number;
  } | null>(null);
  const pendingLogSearch = ref<{ query: string; nonce: number } | null>(null);
  let deepLinkNonce = 0;
  let statusRevision = 0;

  function setStatus(next: GatewayStatus | null) {
    statusRevision += 1;
    status.value = next;
  }

  function openDrawer(tab: "overview" | "routing" | "analytics" | "logs" = "overview") {
    drawerInitialTab.value = tab;
    drawerVisible.value = true;
  }

  function openRoutePreview(model: string, protocol?: GatewayPreviewProtocol) {
    const trimmed = model.trim();
    if (!trimmed) {
      openDrawer("routing");
      return;
    }
    pendingRoutePreview.value = {
      model: trimmed,
      protocol: protocol ?? inferPreviewProtocol(trimmed),
      nonce: ++deepLinkNonce,
    };
    openDrawer("routing");
  }

  function openNodeLogs(query: string) {
    const trimmed = query.trim();
    if (!trimmed) {
      openDrawer("logs");
      return;
    }
    pendingLogSearch.value = { query: trimmed, nonce: ++deepLinkNonce };
    openDrawer("logs");
  }

  function consumePendingRoutePreview() {
    const current = pendingRoutePreview.value;
    pendingRoutePreview.value = null;
    return current;
  }

  function consumePendingLogSearch() {
    const current = pendingLogSearch.value;
    pendingLogSearch.value = null;
    return current;
  }

  function closeDrawer() {
    drawerVisible.value = false;
  }

  async function refreshStatus() {
    if (!isGatewayAvailable()) return null;
    const rev = ++statusRevision;
    try {
      const next = await withTimeout(getGatewayStatus(), 8_000, "读取本地网关状态超时");
      if (rev !== statusRevision) return status.value;
      status.value = next;
      return next;
    } catch {
      return null;
    }
  }

  function providerGroupNames(providerId: string): string[] {
    const settingsStore = useSettingsStore();
    const groups = settingsStore.settings.gateway?.routingGroups ?? [];
    const matched: string[] = [];
    for (const group of groups) {
      if (!group.enabled) continue;
      if (group.members.some((member) => member.enabled && member.providerId === providerId)) {
        matched.push(group.name || group.id);
      }
    }
    return matched;
  }

  function providerCooldown(providerId: string): GatewayCooldownInfo | null {
    const cooldowns = status.value?.activeCooldowns ?? [];
    return cooldowns.find((item) => item.providerId === providerId) ?? null;
  }

  async function addProviderToDefaultGroup(provider: Provider): Promise<boolean> {
    const settingsStore = useSettingsStore();
    const config = cloneGatewayConfig(settingsStore.settings.gateway);
    const providerId = provider.identity.id;
    const label = providerCardTitle(provider);

    let targetGroup =
      config.routingGroups.find((group) => group.id === config.defaultGroupId) ??
      config.routingGroups[0] ??
      null;

    if (!targetGroup) {
      targetGroup = {
        id: `group-${Date.now()}`,
        name: "默认智能路由池",
        enabled: true,
        strategy: "healthFirst",
        modelPatterns: ["*"],
        members: [],
      };
      config.routingGroups.push(targetGroup);
      config.defaultGroupId = targetGroup.id;
    }

    if (targetGroup.members.some((member) => member.providerId === providerId)) {
      Message.info(`${label} 已在路由组「${targetGroup.name}」中`);
      openDrawer("routing");
      return false;
    }

    targetGroup.members.push({
      providerId,
      apiKeyLocalId: null,
      modelOverride: null,
      upstreamProtocol: "passthrough",
      weight: 1,
      maxConcurrency: 0,
      maxRpm: 0,
      enabled: true,
    });

    try {
      const nextStatus = await withTimeout(saveGatewayConfig(config), 10_000, "保存网关配置超时");
      if (nextStatus.apiKey) config.apiKey = nextStatus.apiKey;
      settingsStore.settings.gateway = config;
      setStatus(nextStatus);
      Message.success(`已将 ${label} 加入本地网关「${targetGroup.name}」`);
      return true;
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
      return false;
    }
  }

  async function addProvidersToDefaultGroup(providers: Provider[]): Promise<number> {
    const candidates = providers.filter((p) => p.runtime.enabled);
    if (candidates.length === 0) {
      Message.warning("请至少选择一个已启用的中转站");
      return 0;
    }
    const settingsStore = useSettingsStore();
    const config = cloneGatewayConfig(settingsStore.settings.gateway);

    let targetGroup =
      config.routingGroups.find((group) => group.id === config.defaultGroupId) ??
      config.routingGroups[0] ??
      null;

    if (!targetGroup) {
      targetGroup = {
        id: `group-${Date.now()}`,
        name: "默认智能路由池",
        enabled: true,
        strategy: "healthFirst",
        modelPatterns: ["*"],
        members: [],
      };
      config.routingGroups.push(targetGroup);
      config.defaultGroupId = targetGroup.id;
    }

    const existingIds = new Set(targetGroup.members.map((m) => m.providerId));
    let added = 0;
    for (const provider of candidates) {
      if (existingIds.has(provider.identity.id)) continue;
      existingIds.add(provider.identity.id);
      targetGroup.members.push({
        providerId: provider.identity.id,
        apiKeyLocalId: null,
        modelOverride: null,
        upstreamProtocol: "passthrough",
        weight: 1,
        maxConcurrency: 0,
        maxRpm: 0,
        enabled: true,
      });
      added += 1;
    }

    if (added === 0) {
      Message.info(`所选站点均已在路由组「${targetGroup.name}」中`);
      return 0;
    }

    try {
      const nextStatus = await withTimeout(saveGatewayConfig(config), 10_000, "保存网关配置超时");
      if (nextStatus.apiKey) config.apiKey = nextStatus.apiKey;
      settingsStore.settings.gateway = config;
      setStatus(nextStatus);
      Message.success(`已批量将 ${added} 个中转站加入本地网关「${targetGroup.name}」`);
      return added;
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
      return 0;
    }
  }

  async function upsertRoutingGroupFromRecommendations(
    model: string,
    rankedProviders: Provider[],
  ): Promise<boolean> {
    const candidates = rankedProviders.filter((p) => p.runtime.enabled).slice(0, 6);
    if (candidates.length === 0) {
      Message.warning("当前推荐结果中没有可加入网关的已启用中转站");
      return false;
    }

    const settingsStore = useSettingsStore();
    const config = cloneGatewayConfig(settingsStore.settings.gateway);
    const trimmedModel = model.trim();
    const slug = trimmedModel
      ? trimmedModel.toLowerCase().replace(/[^a-z0-9._-]+/g, "-").replace(/^-+|-+$/g, "")
      : "recommended-all";
    const groupId = `rec-${slug || "pool"}`;
    const groupName = trimmedModel ? `智能推荐 · ${trimmedModel}` : "智能推荐综合池";
    const modelPatterns = trimmedModel ? [trimmedModel] : ["*"];

    const members = candidates.map((provider) => ({
      providerId: provider.identity.id,
      apiKeyLocalId: null,
      modelOverride: null,
      upstreamProtocol: "passthrough" as const,
      weight: 1,
      maxConcurrency: 0,
      maxRpm: 0,
      enabled: true,
    }));

    const existingIdx = config.routingGroups.findIndex((g) => g.id === groupId);
    if (existingIdx >= 0) {
      config.routingGroups[existingIdx] = {
        ...config.routingGroups[existingIdx],
        name: groupName,
        enabled: true,
        strategy: "priority",
        modelPatterns,
        members,
      };
    } else {
      config.routingGroups.unshift({
        id: groupId,
        name: groupName,
        enabled: true,
        strategy: "priority",
        modelPatterns,
        members,
      });
    }

    try {
      const nextStatus = await withTimeout(saveGatewayConfig(config), 10_000, "保存网关配置超时");
      if (nextStatus.apiKey) config.apiKey = nextStatus.apiKey;
      settingsStore.settings.gateway = config;
      setStatus(nextStatus);
      Message.success(
        `已按推荐顺序${existingIdx >= 0 ? "更新" : "创建"}路由组「${groupName}」（${members.length} 个候选站）`,
      );
      if (trimmedModel) {
        openRoutePreview(trimmedModel);
      } else {
        openDrawer("routing");
      }
      return true;
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
      return false;
    }
  }

  async function toggleGatewayRunning(): Promise<void> {
    if (!isGatewayAvailable() || toggling.value) return;
    toggling.value = true;
    const settingsStore = useSettingsStore();
    try {
      const next = status.value?.running
        ? await withTimeout(stopGateway(), 10_000, "停止本地网关超时")
        : await withTimeout(startGateway(), 10_000, "启动本地网关超时");
      setStatus(next);
      if (settingsStore.settings.gateway) {
        settingsStore.settings.gateway.enabled = next.enabled;
        if (next.apiKey) {
          settingsStore.settings.gateway.apiKey = next.apiKey;
        }
      }
      Message.success(next.running ? `本地网关已启动 (${next.baseUrl})` : "本地网关已停止");
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
    } finally {
      toggling.value = false;
    }
  }

  async function setDefaultRoutingGroup(groupId: string): Promise<void> {
    const settingsStore = useSettingsStore();
    const config = cloneGatewayConfig(settingsStore.settings.gateway);
    const target = config.routingGroups.find((g) => g.id === groupId);
    if (!target) return;
    config.defaultGroupId = target.id;
    try {
      const next = await withTimeout(saveGatewayConfig(config), 10_000, "保存网关配置超时");
      if (next.apiKey) config.apiKey = next.apiKey;
      settingsStore.settings.gateway = config;
      setStatus(next);
      Message.success(`已将默认路由组切换为「${target.name || target.id}」`);
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
    }
  }

  async function clearAllCooldowns(): Promise<void> {
    try {
      const next = await withTimeout(clearGatewayCooldowns(), 8_000, "清除节点冷却超时");
      setStatus(next);
      Message.success("已清除全部冷却节点与粘性绑定");
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
    }
  }

  async function clearProviderCooldown(providerId: string): Promise<void> {
    try {
      const next = await withTimeout(
        clearGatewayProviderCooldown(providerId),
        8_000,
        "解除节点冷却超时",
      );
      setStatus(next);
      Message.success("已立即解除该节点冷却");
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
    }
  }

  return {
    status,
    toggling,
    drawerVisible,
    drawerInitialTab,
    pendingRoutePreview,
    pendingLogSearch,
    setStatus,
    openDrawer,
    openRoutePreview,
    openNodeLogs,
    consumePendingRoutePreview,
    consumePendingLogSearch,
    closeDrawer,
    refreshStatus,
    providerGroupNames,
    providerCooldown,
    addProviderToDefaultGroup,
    addProvidersToDefaultGroup,
    upsertRoutingGroupFromRecommendations,
    toggleGatewayRunning,
    setDefaultRoutingGroup,
    clearAllCooldowns,
    clearProviderCooldown,
  };
});
