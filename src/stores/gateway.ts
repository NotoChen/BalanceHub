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
} from "../api/gateway";
import { cloneGatewayConfig } from "../components/gateway/gatewayFormat";
import { providerCardTitle } from "../utils/provider-display";

export const useGatewayStore = defineStore("gateway", () => {
  const status = ref<GatewayStatus | null>(null);
  const drawerVisible = ref(false);
  const drawerInitialTab = ref<"overview" | "routing" | "analytics" | "logs">("overview");

  function setStatus(next: GatewayStatus | null) {
    status.value = next;
  }

  function openDrawer(tab: "overview" | "routing" | "analytics" | "logs" = "overview") {
    drawerInitialTab.value = tab;
    drawerVisible.value = true;
  }

  function closeDrawer() {
    drawerVisible.value = false;
  }

  async function refreshStatus() {
    if (!isGatewayAvailable()) return null;
    try {
      const next = await getGatewayStatus();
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
      const nextStatus = await saveGatewayConfig(config);
      settingsStore.settings.gateway = config;
      status.value = nextStatus;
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
      const nextStatus = await saveGatewayConfig(config);
      settingsStore.settings.gateway = config;
      status.value = nextStatus;
      Message.success(`已批量将 ${added} 个中转站加入本地网关「${targetGroup.name}」`);
      return added;
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
      return 0;
    }
  }

  async function clearAllCooldowns(): Promise<void> {
    try {
      const next = await clearGatewayCooldowns();
      status.value = next;
      Message.success("已清除全部冷却节点与粘性绑定");
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
    }
  }

  async function clearProviderCooldown(providerId: string): Promise<void> {
    try {
      const next = await clearGatewayProviderCooldown(providerId);
      status.value = next;
      Message.success("已立即解除该节点冷却");
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
    }
  }

  return {
    status,
    drawerVisible,
    drawerInitialTab,
    setStatus,
    openDrawer,
    closeDrawer,
    refreshStatus,
    providerGroupNames,
    providerCooldown,
    addProviderToDefaultGroup,
    addProvidersToDefaultGroup,
    clearAllCooldowns,
    clearProviderCooldown,
  };
});
